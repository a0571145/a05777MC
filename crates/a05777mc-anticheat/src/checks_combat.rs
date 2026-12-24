//! Clean-room combat, aim, and autoclicker checks (`AGPL-3.0-only`).
//!
//! Provides high-precision, low-allocation detectors for:
//! - **Rotation & Mouse Quantization Analysis** (`analyze_rotation_packet`): quantization-residual
//!   testing against vanilla Minecraft mouse quanta (`(s * 0.6 + 0.2)^3 * 1.2`) without pairwise
//!   Euclidean error amplification, constant linear aimbot detection, and Silent-Aim snap-back /
//!   exit-snap / V-return / target-lock checks.
//! - **Transaction-Aware Raycast Reach & Hitbox** (`compute_lag_comp_window_ms`,
//!   `collect_lag_comp_aabbs`, `check_reach_and_hitbox`): transaction-RTT lag compensation
//!   with single `prev_before` stationary-victim preservation, closest-point Reach with immediate
//!   blatant first-hit cancellation, and protocol-aware eye-ray-to-AABB Hitbox expansion detection
//!   with 1-tick post-look refund.
//! - **KillAura Suite** (`check_killaura_attack`, `resolve_pending_attack_look`, `on_arm_swing`):
//!   tightened 3D FOV envelope, head-snap detection, ping-spoof-immune client-tick MultiAura,
//!   exact 3D multi-box DDA wall occlusion (closed doors, slabs, stairs, chests, glass, walls,
//!   0.5-block bunker slits), and NoSwing verification.
//! - **Entropy & Client-Tick AutoClicker** (`record_click_and_check`, `record_swing_and_check`,
//!   `check_autoclicker`): client-tick + buffered wall-clock CPS caps, sub-millisecond zero-variance
//!   bot detection, and Shannon-entropy constant-tick bot detection immune to ping spoofing and
//!   50ms-multiple quantization bypasses.

use crate::aabb::{eye_position, look_vector, Aabb};
use crate::blocks::{is_liquid, BlockLookup};
use crate::checks::CheckType;
use crate::collision::{push_block_collision_boxes, segment_blocked_by_3d_boxes, BoxList};
use crate::player::{
    AabbSample, PendingAttackFov, PlayerCheckData, MAX_CLICK_HISTORY,
};
use a05777mc_types::{BlockPos, BlockState, EntityId, GameMode, Location};

/// Cosine of `65°` used as the tightened KillAura FOV angular envelope.
const COS_65_DEG: f64 = 0.422_618_261_740_699_44;
/// Euclidean float GCD stopping threshold (`2.5e-4`) retained for [`gcd_f64`].
const GCD_STOP_EPS: f64 = 2.5e-4;
/// Maximum Euclidean GCD iterations (guards against pathological subnormal floats).
const GCD_MAX_ITERS: usize = 64;
/// Minimum plausible mouse quantum (degrees/pixel) accepted by quantization-residual testing
/// (vanilla 0% sensitivity is `0.0096°`).
const MIN_MOUSE_QUANTUM: f64 = 0.008;
/// Maximum plausible mouse quantum (degrees/pixel) accepted by quantization-residual testing
/// (vanilla 200% sensitivity is `0.6144°`; allows custom `options.txt` sensitivities up to `1.2°`).
const MAX_MOUSE_QUANTUM: f64 = 1.2;
/// Maximum rolling pitch samples retained for quantization-residual fitting.
const MAX_AIM_PITCH_SAMPLES: usize = 24;
/// Maximum active combat window (ms) for emitting passive rotation checks (`Aim-Constant`, `Aim-Lock`, `Aim-SnapStop`).
const ROTATION_COMBAT_WINDOW_MS: u64 = 2_000;
/// Active combat window (ms) for accumulating `Aim-GCD` quantization residuals.
const AIM_GCD_COMBAT_WINDOW_MS: u64 = 4_000;
/// Maximum post-attack window (ms) for 1-tick post-look refund (`UseEntity` before `PosLook`).
const PENDING_ATTACK_LOOK_WINDOW_MS: u64 = 160;
/// Maximum stack capacity for deduplicated candidate attacker eye positions.
const MAX_CANDIDATE_EYES: usize = 12;
/// Maximum stack capacity for deduplicated victim AABBs tested in 3D wall occlusion.
const MAX_OCCLUSION_AABBS: usize = 8;
/// Hard cap on distinct attacked entity records retained within a single client tick
/// (prevents O(N²) MultiAura check DoS on spoofed packet floods).
const MAX_ATTACKS_PER_CLIENT_TICK: usize = 16;
/// Maximum inter-click gap (in client ticks, `500ms`) included in a contiguous click burst.
const MAX_CONTIGUOUS_CLICK_GAP_TICKS: u16 = 10;
/// Minimum contiguous `click_tick_gaps` required for Shannon-entropy constant-tick bot detection.
const MIN_ENTROPY_GAPS: usize = 28;
/// Cooldown (ms) between consecutive `AutoClicker` VL emissions.
const AUTOCLICKER_VL_COOLDOWN_MS: u64 = 500;

/// Normalized combat/aim/autoclicker finding emitted to the anticheat engine.
#[derive(Debug, Clone, PartialEq)]
pub struct CombatFinding {
    pub check: CheckType,
    pub vl: f64,
    pub detail_en: String,
    pub detail_zh: String,
    pub force_cancel: bool,
}

/// Stack-allocated fixed-capacity list of deduplicated 3D eye coordinates (zero heap allocations).
#[derive(Clone, Debug)]
struct EyeList {
    eyes: [(f64, f64, f64); MAX_CANDIDATE_EYES],
    len: usize,
}

impl EyeList {
    #[inline]
    const fn new() -> Self {
        Self {
            eyes: [(0.0, 0.0, 0.0); MAX_CANDIDATE_EYES],
            len: 0,
        }
    }

    #[inline]
    fn push_unique(&mut self, eye: (f64, f64, f64)) {
        if !eye.0.is_finite() || !eye.1.is_finite() || !eye.2.is_finite() {
            return;
        }
        if self.len >= MAX_CANDIDATE_EYES {
            return;
        }
        for existing in &self.eyes[..self.len] {
            if (existing.0 - eye.0).abs() < 1e-6
                && (existing.1 - eye.1).abs() < 1e-6
                && (existing.2 - eye.2).abs() < 1e-6
            {
                return;
            }
        }
        self.eyes[self.len] = eye;
        self.len += 1;
    }

    #[inline]
    fn as_slice(&self) -> &[(f64, f64, f64)] {
        &self.eyes[..self.len]
    }

    #[inline]
    const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// Zero-allocation [`BlockLookup`] adapter that treats recently placed blocks as [`BlockState::AIR`]
/// during 3D multi-box DDA wall occlusion checks (protecting defenders/attackers from network-race
/// wall placements without holding external locks across world queries).
struct RecentPlaceFilteredLookup<'a> {
    inner: &'a dyn BlockLookup,
    is_recent_place: &'a (dyn Fn(BlockPos) -> bool + Send + Sync),
}

impl BlockLookup for RecentPlaceFilteredLookup<'_> {
    #[inline]
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        if (self.is_recent_place)(pos) {
            BlockState::AIR
        } else {
            self.inner.get_block(world, pos)
        }
    }

    #[inline]
    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.inner.is_chunk_loaded(world, pos)
    }

    #[inline]
    fn is_chunk_server_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.inner.is_chunk_server_loaded(world, pos)
    }

    #[inline]
    fn is_solid(&self, state: BlockState) -> bool {
        self.inner.is_solid(state)
    }
}

/// Wraps an angle delta in degrees into `[-180.0, 180.0)`.
///
/// Returns `0.0` for non-finite inputs.
#[inline]
pub fn wrap_angle_deg(mut deg: f64) -> f64 {
    if !deg.is_finite() {
        return 0.0;
    }
    deg %= 360.0;
    if deg >= 180.0 {
        deg -= 360.0;
    } else if deg < -180.0 {
        deg += 360.0;
    }
    deg
}

/// Computes the Euclidean floating-point GCD of `a` and `b` using a `2.5e-4`
/// remainder floor to absorb `f32` Minecraft pitch quantization error.
#[inline]
pub fn gcd_f64(a: f64, b: f64) -> f64 {
    gcd_f64_eps(a, b, GCD_STOP_EPS)
}

/// Computes the Euclidean floating-point GCD of `a` and `b` using an explicit `stop_eps` floor.
#[inline]
fn gcd_f64_eps(a: f64, b: f64, stop_eps: f64) -> f64 {
    if !a.is_finite() || !b.is_finite() {
        return 0.0;
    }
    let eps = stop_eps.max(1e-6);
    let mut x = a.abs();
    let mut y = b.abs();
    if x < y {
        std::mem::swap(&mut x, &mut y);
    }
    for _ in 0..GCD_MAX_ITERS {
        if y <= eps {
            return x;
        }
        let rem = x % y;
        x = y;
        y = rem;
    }
    x
}

/// Returns the IEEE-754 `f32` ULP spacing at `val` as an `f64` (minimum `f32::EPSILON`).
#[inline]
fn f32_ulp_f64(val: f32) -> f64 {
    let a = val.abs();
    if !a.is_finite() || a <= 1.0 {
        f64::from(f32::EPSILON)
    } else {
        let next = f32::from_bits(a.to_bits() + 1);
        f64::from(next) - f64::from(a)
    }
}

/// Direct quantization residual `|delta - round(delta / q) * q|` (zero Bézout amplification).
#[inline]
fn quant_residual(delta: f64, q: f64) -> f64 {
    if !delta.is_finite() || !q.is_finite() || q <= 0.0 {
        return f64::INFINITY;
    }
    let k = (delta / q).round().max(1.0);
    (delta - k * q).abs()
}

/// Vanilla Minecraft sensitivity quantum `Q(s) = (s * 0.6 + 0.2)^3 * 1.2`.
#[inline]
fn vanilla_mouse_quantum(sens: f64) -> f64 {
    let f = sens * 0.6 + 0.2;
    f * f * f * 1.2
}

/// Evaluates candidate mouse quantum `q` against `samples`, returning `(inlier_count, median_residual)`.
#[inline]
fn eval_quantum_candidate(
    samples: &[f64],
    q: f64,
    base_tol: f64,
    res_buf: &mut [f64; MAX_AIM_PITCH_SAMPLES],
) -> (usize, f64) {
    // Cap effective tolerance at `5%` of `q` so tiny quanta (`~0.008°`) cannot absorb >10%
    // of uniform irrational aimbot deltas when `base_tol` is wider (e.g. yaw).
    let eff_tol = base_tol.min(q * 0.05);
    let mut inliers = 0usize;
    for &s in samples {
        let r = quant_residual(s, q);
        if r <= eff_tol {
            res_buf[inliers] = r;
            inliers += 1;
        }
    }
    if inliers == 0 {
        return (0, f64::INFINITY);
    }
    for i in 1..inliers {
        let key = res_buf[i];
        let mut j = i;
        while j > 0 && res_buf[j - 1] > key {
            res_buf[j] = res_buf[j - 1];
            j -= 1;
        }
        res_buf[j] = key;
    }
    let median = if inliers % 2 == 1 {
        res_buf[inliers / 2]
    } else {
        0.5 * (res_buf[inliers / 2 - 1] + res_buf[inliers / 2])
    };
    (inliers, median)
}

/// Searches candidate mouse quanta (`0.008 <= q <= 1.2`) generated from vanilla slider steps
/// `s = 0..=200` (`Q(s / 200.0)`) and `sample / k` (`k = 1..=64`), returning the least-squares
/// refined `(q, inliers)` if at least `min_inlier_ratio` of `samples` are inliers.
fn fit_mouse_quantum(
    samples: &[f64],
    base_tol: f64,
    min_inlier_ratio: f64,
    require_last_inlier: bool,
) -> Option<(f64, usize)> {
    let n = samples.len();
    if n == 0 || n > MAX_AIM_PITCH_SAMPLES {
        return None;
    }
    let min_inliers = ((n as f64) * min_inlier_ratio).ceil() as usize;
    let last_sample = samples[n - 1];
    let mut res_buf = [0.0_f64; MAX_AIM_PITCH_SAMPLES];

    let mut best_q = 0.0_f64;
    let mut best_inliers = 0usize;
    let mut best_norm_med = f64::INFINITY;

    let mut test_cand = |q: f64| {
        if !(MIN_MOUSE_QUANTUM..=MAX_MOUSE_QUANTUM).contains(&q) {
            return;
        }
        let eff_tol = base_tol.min(q * 0.05);
        if require_last_inlier && quant_residual(last_sample, q) > eff_tol {
            return;
        }
        let (inliers, med) = eval_quantum_candidate(samples, q, base_tol, &mut res_buf);
        if inliers < min_inliers {
            return;
        }
        // Prefer highest inliers, then smallest normalized median residual (`med / q`),
        // then largest `q` so the fundamental quantum always beats sub-harmonics (`q / 2`, ...).
        let norm_med = med / q;
        let better = inliers > best_inliers
            || (inliers == best_inliers && norm_med + 1e-9 < best_norm_med)
            || (inliers == best_inliers
                && (norm_med - best_norm_med).abs() <= 1e-9
                && q > best_q);
        if better {
            best_q = q;
            best_inliers = inliers;
            best_norm_med = norm_med;
        }
    };

    // 1. Vanilla slider steps `s = 0..=200` (covers 0%..=200% sensitivity in 0.005 increments).
    for s_step in 0..=200u32 {
        test_cand(vanilla_mouse_quantum(f64::from(s_step) / 200.0));
    }

    // 2. Sample divisors `seed / k` (`k = 1..=64`) from up to 6 seeds (3 smallest + 3 most recent).
    let mut seeds = [0.0_f64; 6];
    let mut seeds_len = 0usize;
    let mut push_seed = |val: f64| {
        if seeds_len >= 6 || !val.is_finite() || val <= 0.0 {
            return;
        }
        for &ex in &seeds[..seeds_len] {
            if (ex - val).abs() < 1e-6 {
                return;
            }
        }
        seeds[seeds_len] = val;
        seeds_len += 1;
    };

    let mut sorted_samples = [0.0_f64; MAX_AIM_PITCH_SAMPLES];
    sorted_samples[..n].copy_from_slice(samples);
    sorted_samples[..n].sort_unstable_by(f64::total_cmp);
    for &s in sorted_samples[..n].iter().take(3) {
        push_seed(s);
    }
    for &s in samples.iter().rev().take(3) {
        push_seed(s);
    }

    for &seed in &seeds[..seeds_len] {
        // Below `0.03°`, Step 1's `0..=200` vanilla slider table already covers `0%..15%`
        // sensitivity densely (`~0.0006°` spacing). Capping custom divisors at `k <= 16` and
        // `q >= 0.03` preserves custom `options.txt` sensitivities while preventing arbitrary
        // Fibonacci subharmonics (`k = 21, 34`) from fitting irrational float aimbots.
        for k in 1..=16u32 {
            let q = seed / f64::from(k);
            if q < 0.03 {
                break;
            }
            if q <= MAX_MOUSE_QUANTUM {
                test_cand(q);
            }
        }
    }

    if best_inliers < min_inliers || best_q <= 0.0 {
        return None;
    }

    // Least-squares refinement on inliers: `Q = sum(s_i * round(s_i / Q)) / sum(round(s_i / Q)^2)`.
    let eff_tol = base_tol.min(best_q * 0.05);
    let mut num = 0.0_f64;
    let mut den = 0.0_f64;
    for &s in samples {
        if quant_residual(s, best_q) <= eff_tol {
            let k = (s / best_q).round();
            if k >= 1.0 {
                num += s * k;
                den += k * k;
            }
        }
    }
    let refined_q = if den > 0.0 {
        let rq = num / den;
        if (MIN_MOUSE_QUANTUM..=MAX_MOUSE_QUANTUM).contains(&rq) {
            let (ref_inliers, _) = eval_quantum_candidate(samples, rq, base_tol, &mut res_buf);
            let ref_last_ok = !require_last_inlier
                || quant_residual(last_sample, rq) <= base_tol.min(rq * 0.05);
            if ref_inliers >= best_inliers && ref_last_ok {
                best_inliers = ref_inliers;
                rq
            } else {
                best_q
            }
        } else {
            best_q
        }
    } else {
        best_q
    };

    Some((refined_q, best_inliers))
}

/// Detects smooth cinematic camera / Optifine zoom / spyglass `SmoothDouble` low-pass
/// exponential decay tails (4 consecutive monotonically shrinking small deltas on an axis).
#[inline]
fn is_smooth_cinematic_decay(
    yaw_history: &std::collections::VecDeque<(f32, f32)>,
    cur_delta: f64,
    use_yaw: bool,
) -> bool {
    if yaw_history.len() < 3 || !(0.005..3.0).contains(&cur_delta) {
        return false;
    }
    let n = yaw_history.len();
    let get = |idx: usize| -> f64 {
        let (dy, dp) = yaw_history[idx];
        f64::from(if use_yaw { dy } else { dp }).abs()
    };
    let d0 = get(n - 3);
    let d1 = get(n - 2);
    let d2 = get(n - 1);
    let d3 = cur_delta;
    d0 < 4.0
        && d1 >= d0 * 0.35
        && d1 <= d0 * 0.97
        && d2 >= d1 * 0.35
        && d2 <= d1 * 0.97
        && d3 >= d2 * 0.35
        && d3 <= d2 * 0.97
}

/// Protocol-aware Hitbox raycast slack: `0.18` on 1.8.9 (`protocol < 107`, accounting for vanilla's
/// `+0.10` collision border + wire quantization/lerp slack) and `0.12` on 1.9+ (`protocol >= 107`).
#[inline]
const fn hitbox_slack_for_protocol(protocol_version: i32) -> f64 {
    if protocol_version < 107 {
        0.18
    } else {
        0.12
    }
}

/// Computes the exact 3D angular distance in degrees `[0.0, 180.0]` between two `(yaw, pitch)` pairs.
#[inline]
fn angular_distance_deg(yaw1: f32, pitch1: f32, yaw2: f32, pitch2: f32) -> f64 {
    let v1 = look_vector(yaw1, pitch1);
    let v2 = look_vector(yaw2, pitch2);
    let dot = (v1.0 * v2.0 + v1.1 * v2.1 + v1.2 * v2.2).clamp(-1.0, 1.0);
    dot.acos().to_degrees()
}

/// Returns `true` if the eye ray for `(yaw, pitch)` intersects `aabb` expanded by `slack`.
#[inline]
fn look_hits_aabb_expanded(
    eye: (f64, f64, f64),
    yaw: f32,
    pitch: f32,
    aabb: &Aabb,
    slack: f64,
) -> bool {
    let look = look_vector(yaw, pitch);
    aabb.expanded(slack, slack, slack)
        .ray_distance(eye, look, 8.0)
        .is_some()
}

/// Computes the transaction-RTT-aware lag-compensation window (in ms) for melee checks:
/// `(attacker_eff_rtt_ms + victim_eff_rtt_ms / 2 + 200).min(max_lag_comp_ms.max(200))`.
#[inline]
pub fn compute_lag_comp_window_ms(
    attacker_eff_rtt_ms: u32,
    victim_eff_rtt_ms: u32,
    max_lag_comp_ms: u64,
) -> u64 {
    let cap = max_lag_comp_ms.max(200);
    let raw = u64::from(attacker_eff_rtt_ms)
        .saturating_add(u64::from(victim_eff_rtt_ms) / 2)
        .saturating_add(200);
    raw.min(cap)
}

/// Snapshots valid historical victim [`Aabb`]s within `[now_ms - window_ms ..= now_ms]` in `world`,
/// plus at most ONE immediately preceding `prev_before` sample right before the window boundary
/// (capped to `min(window_ms + 450, max(max_lag_comp_ms, 600))` ms age so stationary-then-moved
/// victims stay zero-FP without enabling unverified multi-second backtrack).
///
/// Sub-step interpolates between nearby consecutive samples (`0.04 < dist_sq <= 64.0`) and skips
/// teleport jumps (`dist_sq > 64.0`).
pub fn collect_lag_comp_aabbs(
    victim: &PlayerCheckData,
    world: &str,
    now_ms: u64,
    window_ms: u64,
    max_lag_comp_ms: u64,
    fallback_aabb: Aabb,
) -> Vec<Aabb> {
    let eff_window = window_ms.min(max_lag_comp_ms.max(200));
    let min_ts = now_ms.saturating_sub(eff_window);
    let prev_before_max_age = eff_window
        .saturating_add(450)
        .min(max_lag_comp_ms.max(600));
    let prev_before_cutoff = now_ms.saturating_sub(prev_before_max_age);

    let prev_before = victim.position_history.iter().rev().find(|s| {
        s.timestamp_ms < min_ts
            && s.timestamp_ms >= prev_before_cutoff
            && s.world.as_ref() == world
    });

    let mut matched: Vec<&AabbSample> = Vec::with_capacity(victim.position_history.len());
    if let Some(prev) = prev_before {
        matched.push(prev);
    }
    matched.extend(
        victim
            .position_history
            .iter()
            .filter(|s| s.timestamp_ms >= min_ts && s.world.as_ref() == world),
    );

    let mut out = Vec::with_capacity(matched.len().max(1));
    for (idx, sample) in matched.iter().enumerate() {
        if idx > 0 {
            let prev = matched[idx - 1];
            let dist_sq = prev.location.distance_squared(&sample.location);
            if dist_sq > 0.04 && dist_sq <= 64.0 {
                let steps = ((dist_sq.sqrt() / 0.2).ceil() as usize).clamp(2, 8);
                for step in 1..steps {
                    let t = (step as f64) / (steps as f64);
                    out.push(lerp_aabb(&prev.aabb, &sample.aabb, t));
                }
            }
        }
        out.push(sample.aabb);
    }

    if out.is_empty() {
        out.push(fallback_aabb);
    }
    out
}

#[inline]
fn lerp_aabb(a: &Aabb, b: &Aabb, t: f64) -> Aabb {
    Aabb::new(
        a.min_x + (b.min_x - a.min_x) * t,
        a.min_y + (b.min_y - a.min_y) * t,
        a.min_z + (b.min_z - a.min_z) * t,
        a.max_x + (b.max_x - a.max_x) * t,
        a.max_y + (b.max_y - a.max_y) * t,
        a.max_z + (b.max_z - a.max_z) * t,
    )
}

#[inline]
fn eye_position_for_protocol(
    loc: &Location,
    sneaking: bool,
    protocol_version: i32,
) -> (f64, f64, f64) {
    if sneaking && protocol_version >= 477 {
        (loc.x, loc.y + 1.27, loc.z)
    } else {
        eye_position(loc, sneaking)
    }
}

/// Returns `true` if any exact 3D collision box overlaps the vertical band `[y_lo, y_hi]`
/// around `loc`'s `0.6x0.6` horizontal footprint (zero heap allocations).
fn has_solid_in_band(
    world: &str,
    loc: &Location,
    y_lo: f64,
    y_hi: f64,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let band = Aabb::new(
        loc.x - 0.3,
        loc.y + y_lo,
        loc.z - 0.3,
        loc.x + 0.3,
        loc.y + y_hi,
        loc.z + 0.3,
    );
    let min_bx = band.min_x.floor() as i32;
    let max_bx = band.max_x.floor() as i32;
    let min_by = band.min_y.floor() as i32;
    let max_by = band.max_y.floor() as i32;
    let min_bz = band.min_z.floor() as i32;
    let max_bz = band.max_z.floor() as i32;
    let get_neighbor = |np: BlockPos| blocks.get_block(world, np);
    let mut box_list = BoxList::new();

    for by in min_by..=max_by {
        for bz in min_bz..=max_bz {
            for bx in min_bx..=max_bx {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state.is_air() {
                    continue;
                }
                box_list.clear();
                push_block_collision_boxes(pos, state, protocol_version, get_neighbor, &mut box_list);
                for b in box_list.as_slice() {
                    if band.intersects(b) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Returns `true` if the player footprint at `loc` overlaps water or lava.
fn is_in_liquid_at(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    let min_bx = (loc.x - 0.3).floor() as i32;
    let max_bx = (loc.x + 0.3).floor() as i32;
    let min_by = loc.y.floor() as i32;
    let max_by = (loc.y + 1.0).floor() as i32;
    let min_bz = (loc.z - 0.3).floor() as i32;
    let max_bz = (loc.z + 0.3).floor() as i32;
    for by in min_by..=max_by {
        for bz in min_bz..=max_bz {
            for bx in min_bx..=max_bx {
                if is_liquid(blocks.get_block(world, BlockPos::new(bx, by, bz))) {
                    return true;
                }
            }
        }
    }
    false
}

/// Builds deduplicated stack-allocated candidate attacker eye positions from `player.location`
/// and `player.prev_location` using exact protocol sneak/crouch/crawl eye heights
/// (`1.62` / `1.54` / `1.27` / `0.40`), without forward velocity extrapolation.
fn candidate_attack_eyes(
    player: &PlayerCheckData,
    world: &str,
    blocks: &dyn BlockLookup,
    now_ms: u64,
) -> EyeList {
    let mut eyes = EyeList::new();
    let recent_sneak_toggle = now_ms.saturating_sub(player.prev_sneaking_changed_ms) <= 250;
    let distinct_prev = player.prev_location.as_ref().filter(|prev| {
        let d2 = player.location.distance_squared(prev);
        d2 > 1e-9 && d2 <= 4.0
    });

    for cand in [Some(&player.location), distinct_prev].into_iter().flatten() {
        push_protocol_eyes_for_loc(
            &mut eyes,
            cand,
            player.sneaking,
            recent_sneak_toggle,
            player.protocol_version,
            world,
            blocks,
        );
    }
    eyes
}

fn push_protocol_eyes_for_loc(
    eyes: &mut EyeList,
    loc: &Location,
    sneaking: bool,
    recent_sneak_toggle: bool,
    protocol_version: i32,
    world: &str,
    blocks: &dyn BlockLookup,
) {
    eyes.push_unique(eye_position_for_protocol(loc, sneaking, protocol_version));
    if protocol_version >= 477 {
        if recent_sneak_toggle {
            eyes.push_unique((loc.x, loc.y + 1.62, loc.z));
            eyes.push_unique((loc.x, loc.y + 1.27, loc.z));
        } else if !sneaking
            && has_solid_in_band(world, loc, 1.50, 1.80, protocol_version, blocks)
        {
            eyes.push_unique((loc.x, loc.y + 1.27, loc.z));
        }
    } else if recent_sneak_toggle {
        eyes.push_unique((loc.x, loc.y + 1.54, loc.z));
        eyes.push_unique((loc.x, loc.y + 1.62, loc.z));
    }

    if protocol_version >= 393 {
        let in_water = is_in_liquid_at(world, loc, blocks);
        let crawling_114 = protocol_version >= 477
            && has_solid_in_band(world, loc, 0.60, 1.50, protocol_version, blocks);
        if in_water || crawling_114 {
            eyes.push_unique((loc.x, loc.y + 0.40, loc.z));
        }
    }
}

#[inline]
fn look_dot_to_point(
    eye: (f64, f64, f64),
    look: (f64, f64, f64),
    target: (f64, f64, f64),
) -> f64 {
    let dx = target.0 - eye.0;
    let dy = target.1 - eye.1;
    let dz = target.2 - eye.2;
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len < 1e-6 {
        1.0
    } else {
        (look.0 * dx + look.1 * dy + look.2 * dz) / len
    }
}

/// Evaluates rotation packets (`(prev_yaw, prev_pitch) -> (new_yaw, new_pitch)`) for
/// Silent-Aim snap-back / exit-snap / V-return, quantization-residual mouse analysis (`Aim-GCD`),
/// constant linear rotation (`Aim-Constant`), and target tracking lock.
///
/// Convenience wrapper calling [`analyze_rotation_packet_with_target`] with `tracked_victim = None`.
pub fn analyze_rotation_packet(
    player: &mut PlayerCheckData,
    prev_yaw: f32,
    prev_pitch: f32,
    new_yaw: f32,
    new_pitch: f32,
    now_ms: u64,
) -> Vec<CombatFinding> {
    analyze_rotation_packet_with_target(
        player,
        prev_yaw,
        prev_pitch,
        new_yaw,
        new_pitch,
        now_ms,
        None,
    )
}

#[derive(Copy, Clone, Debug)]
enum GcdAxisOutcome {
    Skip,
    Pass,
    Fail(&'static str, f64, f64),
}

/// Evaluates rotation packets with an optional live `tracked_victim` `(location, aabb)` snapshot
/// for active-combat `Aim-Lock` and `Aim-SnapStop` detection alongside Silent-Aim and GCD checks.
pub fn analyze_rotation_packet_with_target(
    player: &mut PlayerCheckData,
    prev_yaw: f32,
    prev_pitch: f32,
    new_yaw: f32,
    new_pitch: f32,
    now_ms: u64,
    tracked_victim: Option<(Location, Aabb)>,
) -> Vec<CombatFinding> {
    let mut findings = Vec::new();
    if !prev_yaw.is_finite()
        || !prev_pitch.is_finite()
        || !new_yaw.is_finite()
        || !new_pitch.is_finite()
    {
        return findings;
    }

    if player.recent_rotations_len == 0 {
        player.push_recent_rotation(
            prev_yaw,
            prev_pitch,
            player.client_tick_counter.saturating_sub(1),
        );
    }

    let signed_dyaw = wrap_angle_deg(f64::from(new_yaw) - f64::from(prev_yaw));
    let dyaw = signed_dyaw.abs();
    let signed_dpitch = f64::from(new_pitch) - f64::from(prev_pitch);
    let dpitch = signed_dpitch.abs();
    let is_dup_posrot = player.last_was_dup_posrot;
    let in_combat = player.last_attack_ms > 0
        && now_ms.saturating_sub(player.last_attack_ms) <= ROTATION_COMBAT_WINDOW_MS;
    let in_gcd_combat = player.last_attack_ms > 0
        && now_ms.saturating_sub(player.last_attack_ms) <= AIM_GCD_COMBAT_WINDOW_MS;
    let idle_rot_gap = (player.last_movement_packet_ms > 0
        && now_ms.saturating_sub(player.last_movement_packet_ms) > 120)
        || (player.has_received_movement && player.prev_move_packet_dt_ms > 120);

    // Expire stale snap/return windows even on zero-rotation ticks.
    if player.recent_attack_snap_tick > 0
        && player.client_tick_counter > player.recent_attack_snap_tick.saturating_add(3)
    {
        player.recent_attack_snap_tick = 0;
        if player.snap_back_buffer > 0.0 {
            player.snap_back_buffer = (player.snap_back_buffer - 0.5).max(0.0);
        }
    }
    if let Some((_, _, armed_tick, last_atk_tick)) = player.combat_entry_snap {
        if player.client_tick_counter > last_atk_tick.saturating_add(25)
            || player.client_tick_counter > armed_tick.saturating_add(100)
        {
            player.combat_entry_snap = None;
        }
    }
    if let Some((_, _, _, _, _, atk_tick, _)) = player.pending_v_return {
        if player.client_tick_counter > atk_tick.saturating_add(3) {
            player.pending_v_return = None;
            player.silent_v_return_buffer = (player.silent_v_return_buffer - 0.5).max(0.0);
        }
    }

    if dyaw < 1e-6 && dpitch < 1e-6 {
        // Aim-SnapStop: a >= 45° snap tightly aligned onto the victim immediately followed
        // by an exact zero-velocity dead stop (`dyaw == 0 && dpitch == 0`) during combat.
        // Never trigger on 1.17+ duplicate PosRot packets (which legitimately carry zero delta).
        if !is_dup_posrot {
            if in_combat && player.snap_stop_armed {
                player.snap_stop_armed = false;
                player.snap_stop_buffer = (player.snap_stop_buffer + 1.0).min(8.0);
                if player.snap_stop_buffer >= 3.0 {
                    player.snap_stop_buffer = 1.5;
                    findings.push(CombatFinding {
                        check: CheckType::KillAura,
                        vl: 2.5,
                        detail_en: "Aim-SnapStop: instant target snap followed by zero-inertia dead stop"
                            .to_string(),
                        detail_zh: "瞬转锁敌急停 (Aim-SnapStop)".to_string(),
                        force_cancel: false,
                    });
                }
            } else {
                player.snap_stop_armed = false;
            }
            player.prev_delta_yaw = 0.0;
            player.prev_delta_pitch = 0.0;
        }
        if !in_combat {
            player.prev_victim_bearing_yaw = None;
            player.prev_victim_pos = None;
        }
        player.push_recent_rotation(new_yaw, new_pitch, player.client_tick_counter);
        return findings;
    }

    let ang_jump = angular_distance_deg(prev_yaw, prev_pitch, new_yaw, new_pitch);
    if ang_jump >= 25.0 {
        player.last_rot_snap_tick = player.client_tick_counter.max(1);
        player.last_rot_snap_ms = now_ms;
        player.last_rot_snap_prev_yaw = prev_yaw;
        player.last_rot_snap_prev_pitch = prev_pitch;
        player.last_rot_snap_angle = ang_jump as f32;
    }

    if idle_rot_gap && !is_dup_posrot {
        player.prev_delta_yaw = 0.0;
        player.prev_delta_pitch = 0.0;
    }

    let prev_signed_dyaw = f64::from(player.prev_delta_yaw);
    let prev_signed_dpitch = f64::from(player.prev_delta_pitch);

    // 0A. Silent-Aim Snap-Back detection (both `PosLook->Attack->PosLook` AND `Attack->PosLook->PosLook`):
    //     excludes pitch-clamped turns (`|pitch| >= 85°`). Instant flag ONLY on tight 1–2 tick
    //     >= 60° snap-backs (`back_err <= 5°`); wider cones (`<= 12°` within 3 ticks) or side-angle
    //     snap-backs buffer via `snap_back_buffer >= 1.85` (kept separate from `snap_aim_buffer`).
    let mut snap_back_matched = false;
    if player.recent_attack_snap_tick > 0 && ang_jump >= 25.0 {
        let pitch_clamped = prev_pitch.abs() >= 85.0
            || new_pitch.abs() >= 85.0
            || player.recent_attack_snap_prev_pitch.abs() >= 85.0;
        if !pitch_clamped {
            let dt_ticks = player
                .client_tick_counter
                .saturating_sub(player.recent_attack_snap_tick);
            let back_err = angular_distance_deg(
                new_yaw,
                new_pitch,
                player.recent_attack_snap_prev_yaw,
                player.recent_attack_snap_prev_pitch,
            );
            let snap_in = f64::from(player.recent_attack_snap_angle).max(25.0);
            if dt_ticks <= 2 && snap_in >= 60.0 && ang_jump >= 60.0 && back_err <= 5.0 {
                player.recent_attack_snap_tick = 0;
                player.pending_v_return = None;
                player.combat_entry_snap = None;
                snap_back_matched = true;
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 3.5,
                    detail_en: format!(
                        "SilentSnapBack: instant snap-back jump={ang_jump:.1}° back_err={back_err:.1}°"
                    ),
                    detail_zh: format!(
                        "静默回正瞬转自瞄 (SilentSnapBack) 回转={ang_jump:.1}° 误差={back_err:.1}°"
                    ),
                    force_cancel: false,
                });
            } else if (dt_ticks <= 3 && snap_in >= 60.0 && ang_jump >= 60.0 && back_err <= 12.0)
                || (dt_ticks <= 2 && snap_in >= 25.0 && ang_jump >= 25.0 && back_err <= 5.0)
            {
                player.recent_attack_snap_tick = 0;
                player.pending_v_return = None;
                player.combat_entry_snap = None;
                snap_back_matched = true;
                player.snap_back_buffer = (player.snap_back_buffer + 1.0).min(8.0);
                if player.snap_back_buffer >= 1.85 {
                    player.snap_back_buffer = 1.1;
                    findings.push(CombatFinding {
                        check: CheckType::KillAura,
                        vl: 3.0,
                        detail_en: format!(
                            "SilentSnapBack: repeated snap-back jump={ang_jump:.1}° back_err={back_err:.1}°"
                        ),
                        detail_zh: format!(
                            "重复静默回正自瞄 (SilentSnapBack) 回转={ang_jump:.1}° 误差={back_err:.1}°"
                        ),
                        force_cancel: false,
                    });
                }
            }
        }
    }

    // 0B. Continuous Silent-Aim Exit Snap-Back (`SilentExitSnap`):
    //     excludes pitch-clamped headings (`|pre_p| >= 85°`). Instant flag ONLY for blatant >= 90°
    //     exact camera restore (`yaw_err <= 1.0° && pitch_err <= 0.5° && elapsed <= 60 ticks`);
    //     looser restores (`yaw_err <= 2.5° && pitch_err <= 1.2° && elapsed <= 100 ticks`) buffer
    //     via `snap_back_buffer >= 1.85`.
    if !snap_back_matched {
        if let Some((pre_y, pre_p, armed_tick, _last_atk_tick)) = player.combat_entry_snap {
            let pitch_clamped =
                pre_p.abs() >= 85.0 || prev_pitch.abs() >= 85.0 || new_pitch.abs() >= 85.0;
            let elapsed_ticks = player.client_tick_counter.saturating_sub(armed_tick);
            if !pitch_clamped && ang_jump >= 40.0 && elapsed_ticks > 0 && elapsed_ticks <= 100 {
                let yaw_err = wrap_angle_deg(f64::from(new_yaw) - f64::from(pre_y)).abs();
                let pitch_err = (f64::from(new_pitch) - f64::from(pre_p)).abs();
                if ang_jump >= 90.0 && yaw_err <= 1.0 && pitch_err <= 0.5 && elapsed_ticks <= 60 {
                    player.combat_entry_snap = None;
                    snap_back_matched = true;
                    findings.push(CombatFinding {
                        check: CheckType::KillAura,
                        vl: 3.0,
                        detail_en: format!(
                            "SilentExitSnap: continuous silent release jump={ang_jump:.1}° yaw_err={yaw_err:.1}° pitch_err={pitch_err:.1}°"
                        ),
                        detail_zh: format!(
                            "持续静默旋转退出回正 (SilentExitSnap) 回转={ang_jump:.1}° 误差=({yaw_err:.1}°,{pitch_err:.1}°)"
                        ),
                        force_cancel: false,
                    });
                } else if yaw_err <= 2.5 && pitch_err <= 1.2 {
                    player.combat_entry_snap = None;
                    snap_back_matched = true;
                    player.snap_back_buffer = (player.snap_back_buffer + 1.0).min(8.0);
                    if player.snap_back_buffer >= 1.85 {
                        player.snap_back_buffer = 1.1;
                        findings.push(CombatFinding {
                            check: CheckType::KillAura,
                            vl: 2.5,
                            detail_en: format!(
                                "SilentExitSnap: repeated exit snap-back jump={ang_jump:.1}° yaw_err={yaw_err:.1}°"
                            ),
                            detail_zh: format!(
                                "重复静默退出回正 (SilentExitSnap) 回转={ang_jump:.1}° 误差={yaw_err:.1}°"
                            ),
                            force_cancel: false,
                        });
                    }
                }
            }
        }
    }

    // Decay `snap_back_buffer` on normal mid-sized turns (`10° <= ang_jump < 25°`) outside a
    // pending pre-move attack, never on a potential `>= 25°` snap-IN that arms `last_rot_snap_tick`
    // (unmatched snaps instead decay when `recent_attack_snap_tick` expires after 3 ticks).
    if !snap_back_matched
        && !is_dup_posrot
        && (10.0..25.0).contains(&ang_jump)
        && player.pending_attack_fov.is_none()
        && player.snap_back_buffer > 0.0
    {
        player.snap_back_buffer = (player.snap_back_buffer - 0.5).max(0.0);
    }

    // 0C. Multi-Tick Smooth Silent-Aim V-Return (`SilentVReturn`):
    //     detects 1–3 tick smooth turn-in + attack + tight (`<= 6.0°`) return to pre-turn anchor,
    //     excluding clamped `|pitch| >= 85°` from verbatim pitch restore.
    let mut v_return_matched = false;
    if !snap_back_matched {
        if let Some((ay, ap, atky, atkp, swing_in, atk_tick, atk_eid)) = player.pending_v_return {
            let dt_ticks = player.client_tick_counter.saturating_sub(atk_tick);
            if (1..=3).contains(&dt_ticks) {
                let dist_from_atk = angular_distance_deg(new_yaw, new_pitch, atky, atkp);
                let dist_to_anchor = angular_distance_deg(new_yaw, new_pitch, ay, ap);
                if dist_from_atk >= 40.0 && dist_to_anchor <= 6.0 {
                    player.pending_v_return = None;
                    let unclamped_v_pitch =
                        ap.abs() < 85.0 && new_pitch.abs() < 85.0 && atkp.abs() < 85.0;
                    let exact_pitch_restore = unclamped_v_pitch
                        && (f64::from(new_pitch) - f64::from(ap)).abs() <= 0.8
                        && (f64::from(atkp) - f64::from(ap)).abs() >= 8.0;
                    let same_target = player.last_v_return_entity == Some(atk_eid);
                    let fast_repeat = player.last_v_return_ms > 0
                        && now_ms.saturating_sub(player.last_v_return_ms) <= 2_500;
                    player.last_v_return_ms = now_ms;
                    player.last_v_return_entity = Some(atk_eid);
                    let inc = if exact_pitch_restore {
                        1.2
                    } else if same_target && fast_repeat {
                        1.0
                    } else {
                        0.0
                    };
                    if inc > 0.0 {
                        v_return_matched = true;
                        player.silent_v_return_buffer =
                            (player.silent_v_return_buffer + inc).min(8.0);
                    }
                    if player.silent_v_return_buffer >= 3.0 {
                        player.silent_v_return_buffer = 1.5;
                        findings.push(CombatFinding {
                            check: CheckType::KillAura,
                            vl: 3.0,
                            detail_en: format!(
                                "SilentVReturn: repeated smooth silent turn-and-return swing={swing_in:.1}° back_err={dist_to_anchor:.1}°"
                            ),
                            detail_zh: format!(
                                "平滑静默回正自瞄 (SilentVReturn) 转角={swing_in:.1}° 回正误差={dist_to_anchor:.1}°"
                            ),
                            force_cancel: false,
                        });
                    }
                }
            }
        }
    }

    if !v_return_matched
        && !is_dup_posrot
        && ang_jump >= 15.0
        && player.silent_v_return_buffer > 0.0
    {
        player.silent_v_return_buffer = (player.silent_v_return_buffer - 0.5).max(0.0);
    }

    // 1. Quantization-Residual Mouse Sensitivity Analysis (`Aim-GCD`)
    //    Replaces pairwise Euclidean `x % y` (which amplifies multi-frame 144–600 FPS `f32`
    //    rounding noise by Bézout's identity) with direct quantization residuals
    //    `|delta - round(delta / Q) * Q|`. Never accumulates `bad_gcd_buffer` out of combat,
    //    and adds at most `+1.0` total per movement tick across pitch/yaw.
    if !is_dup_posrot && !idle_rot_gap {
        let unclamped_pitch = new_pitch.abs() < 85.0 && prev_pitch.abs() < 85.0;
        let safe_yaw_mag = new_yaw.abs() < 512.0 && prev_yaw.abs() < 512.0;
        let smooth_pitch = is_smooth_cinematic_decay(&player.yaw_history, dpitch, false);
        let smooth_yaw = is_smooth_cinematic_decay(&player.yaw_history, dyaw, true);

        let pitch_eligible = unclamped_pitch && !smooth_pitch && dpitch > 0.03 && dpitch < 12.0;
        let tol_p = 4.0e-4_f64.max(16.0 * f32_ulp_f64(new_pitch.abs().max(prev_pitch.abs())));

        // Collect small unclamped pitch deltas and silently calibrate `fitted_mouse_q` even out of combat.
        let mut pitch_buf = [0.0_f64; MAX_AIM_PITCH_SAMPLES];
        let mut pitch_len = 0usize;
        if pitch_eligible {
            while player.aim_pitch_samples.len() >= MAX_AIM_PITCH_SAMPLES {
                player.aim_pitch_samples.pop_front();
            }
            player.aim_pitch_samples.push_back(dpitch);
            for &s in &player.aim_pitch_samples {
                if pitch_len < MAX_AIM_PITCH_SAMPLES {
                    pitch_buf[pitch_len] = s;
                    pitch_len += 1;
                }
            }
            if player.fitted_mouse_q.is_none() && pitch_len >= 6 {
                if let Some((q, _)) =
                    fit_mouse_quantum(&pitch_buf[..pitch_len], tol_p, 0.75, false)
                {
                    player.fitted_mouse_q = Some(q);
                    player.estimated_gcd = q;
                }
            }
        }

        if !in_gcd_combat {
            // Silently track live sensitivity changes out of combat and decay buffer.
            if pitch_eligible && pitch_len >= 8 {
                if let Some(q) = player.fitted_mouse_q {
                    if quant_residual(dpitch, q) > tol_p.min(q * 0.08) {
                        if let Some((new_q, _)) = fit_mouse_quantum(
                            &pitch_buf[pitch_len - 8..pitch_len],
                            tol_p,
                            0.75,
                            true,
                        ) {
                            player.fitted_mouse_q = Some(new_q);
                            player.estimated_gcd = new_q;
                        }
                    }
                }
            }
            player.bad_gcd_buffer = (player.bad_gcd_buffer - 0.5).max(0.0);
        } else {
            let yaw_eligible = safe_yaw_mag && !smooth_yaw && dyaw > 0.05 && dyaw < 15.0;
            let tol_y = 8.0e-4_f64.max(32.0 * f32_ulp_f64(new_yaw.abs().max(prev_yaw.abs())));

            // 1a. Pitch quantization-residual test
            let pitch_outcome = if pitch_eligible {
                if let Some(q) = player.fitted_mouse_q {
                    let res = quant_residual(dpitch, q);
                    if res <= tol_p.min(q * 0.08) {
                        GcdAxisOutcome::Pass
                    } else if pitch_len >= 8 {
                        // Allow live mid-combat sensitivity changes without FP: check if a new
                        // quantum fits >= 75% of the most recent 8 samples OR >= 65% of the window
                        // (requiring cross-axis agreement when yaw is also changing so 2D irrational
                        // aimbots cannot ping-pong `fitted_mouse_q` between fake pitch/yaw quanta).
                        let refit = fit_mouse_quantum(
                            &pitch_buf[pitch_len - 8..pitch_len],
                            tol_p,
                            0.75,
                            true,
                        )
                        .or_else(|| {
                            fit_mouse_quantum(&pitch_buf[..pitch_len], tol_p, 0.65, true)
                        })
                        .filter(|&(new_q, _)| {
                            !yaw_eligible
                                || quant_residual(dyaw, new_q) <= tol_y.min(new_q * 0.08)
                        });
                        if let Some((new_q, _)) = refit {
                            player.fitted_mouse_q = Some(new_q);
                            player.estimated_gcd = new_q;
                            GcdAxisOutcome::Pass
                        } else {
                            GcdAxisOutcome::Fail("pitch", res, dpitch)
                        }
                    } else {
                        GcdAxisOutcome::Skip
                    }
                } else if pitch_len >= 8 {
                    if let Some((q, inliers)) =
                        fit_mouse_quantum(&pitch_buf[..pitch_len], tol_p, 0.65, false)
                    {
                        if (inliers as f64) >= (pitch_len as f64) * 0.75 {
                            player.fitted_mouse_q = Some(q);
                            player.estimated_gcd = q;
                        }
                        GcdAxisOutcome::Pass
                    } else {
                        GcdAxisOutcome::Fail("pitch", 0.0, dpitch)
                    }
                } else {
                    GcdAxisOutcome::Skip
                }
            } else {
                GcdAxisOutcome::Skip
            };

            // 1b. Yaw quantization-residual test (catches flat-ground pure-yaw irrational aimbots
            //     while remaining 0 FP across 144–600 FPS real-client yaw ULP drift).
            let yaw_outcome = if yaw_eligible {
                let mut yaw_buf = [0.0_f64; MAX_AIM_PITCH_SAMPLES];
                let mut yaw_len = 0usize;
                for &(hy, _) in &player.yaw_history {
                    let y = f64::from(hy).abs();
                    if y > 0.05 && y < 15.0 && yaw_len + 1 < MAX_AIM_PITCH_SAMPLES {
                        yaw_buf[yaw_len] = y;
                        yaw_len += 1;
                    }
                }
                yaw_buf[yaw_len] = dyaw;
                yaw_len += 1;

                if let Some(q) = player.fitted_mouse_q {
                    let res = quant_residual(dyaw, q);
                    if res <= tol_y.min(q * 0.08) {
                        GcdAxisOutcome::Pass
                    } else if yaw_len >= 8 {
                        let refit = fit_mouse_quantum(
                            &yaw_buf[yaw_len - 8..yaw_len],
                            tol_y,
                            0.75,
                            true,
                        )
                        .or_else(|| fit_mouse_quantum(&yaw_buf[..yaw_len], tol_y, 0.65, true))
                        .filter(|&(new_q, _)| {
                            !pitch_eligible
                                || quant_residual(dpitch, new_q) <= tol_p.min(new_q * 0.08)
                        });
                        if let Some((new_q, _)) = refit {
                            player.fitted_mouse_q = Some(new_q);
                            player.estimated_gcd = new_q;
                            GcdAxisOutcome::Pass
                        } else {
                            GcdAxisOutcome::Fail("yaw", res, dyaw)
                        }
                    } else {
                        GcdAxisOutcome::Skip
                    }
                } else if yaw_len >= 8 {
                    if fit_mouse_quantum(&yaw_buf[..yaw_len], tol_y, 0.65, false).is_some() {
                        GcdAxisOutcome::Pass
                    } else {
                        GcdAxisOutcome::Fail("yaw", 0.0, dyaw)
                    }
                } else {
                    GcdAxisOutcome::Skip
                }
            } else {
                GcdAxisOutcome::Skip
            };

            // Combine axes: AT MOST `+1.0` total per movement tick!
            let combined_fail = match (pitch_outcome, yaw_outcome) {
                (GcdAxisOutcome::Fail(axis, res, d), _) => Some((axis, res, d)),
                (_, GcdAxisOutcome::Fail(axis, res, d)) => Some((axis, res, d)),
                _ => None,
            };
            if let Some((axis, res, delta_val)) = combined_fail {
                player.bad_gcd_buffer = (player.bad_gcd_buffer + 1.0).min(12.0);
                if player.bad_gcd_buffer >= 8.0 {
                    player.bad_gcd_buffer = 4.5;
                    findings.push(CombatFinding {
                        check: CheckType::KillAura,
                        vl: 2.5,
                        detail_en: format!(
                            "Aim-GCD: non-quantized float rotation ({axis}) res={res:.6} delta={delta_val:.4}"
                        ),
                        detail_zh: format!(
                            "非鼠标量化视角旋转 (Aim-GCD {axis}) 残差={res:.6} delta={delta_val:.4}"
                        ),
                        force_cancel: false,
                    });
                }
            } else if matches!(pitch_outcome, GcdAxisOutcome::Pass)
                || matches!(yaw_outcome, GcdAxisOutcome::Pass)
            {
                player.bad_gcd_buffer = (player.bad_gcd_buffer - 0.75).max(0.0);
            }
        }
    }

    // 2. Constant Linear Aimbot detection (uses signed deltas so direction flips never false-flag)
    //    (a) Dual-axis constant rotation (`dyaw >= 1.45 && dpitch >= 0.45`, closing exact 1.5/0.5 bypass), OR
    //    (b) Single-axis constant horizontal yaw rotation in combat (`dyaw >= 1.45`,
    //        `|signed_dyaw - prev_signed_dyaw| < 0.015`, `dpitch < 0.01`) sustained across `>= 12` ticks.
    let dual_axis_constant = !is_dup_posrot
        && !idle_rot_gap
        && dyaw >= 1.45
        && (signed_dyaw - prev_signed_dyaw).abs() < 1e-3
        && dpitch >= 0.45
        && (signed_dpitch - prev_signed_dpitch).abs() < 1e-3;
    let single_axis_yaw_constant = !is_dup_posrot
        && !idle_rot_gap
        && in_combat
        && (1.45..=30.0).contains(&dyaw)
        && (signed_dyaw - prev_signed_dyaw).abs() < 0.015
        && dpitch < 0.01;
    if dual_axis_constant {
        player.constant_aim_buffer = (player.constant_aim_buffer + 1.0).min(8.0);
        if player.constant_aim_buffer >= 5.0 && in_combat {
            player.constant_aim_buffer = 2.5;
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.0,
                detail_en: format!(
                    "Aim-Constant: linear rotation dyaw={dyaw:.4} dpitch={dpitch:.4}"
                ),
                detail_zh: format!(
                    "线性恒速自瞄 (Aim-Constant) dyaw={dyaw:.4} dpitch={dpitch:.4}"
                ),
                force_cancel: false,
            });
        }
    } else if single_axis_yaw_constant {
        player.constant_aim_buffer = (player.constant_aim_buffer + 0.44).min(8.0);
        if player.constant_aim_buffer >= 5.0 {
            player.constant_aim_buffer = 2.5;
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.0,
                detail_en: format!(
                    "Aim-Constant: single-axis constant yaw dyaw={dyaw:.4} dpitch={dpitch:.4}"
                ),
                detail_zh: format!(
                    "单轴恒速水平自瞄 (Aim-Constant) dyaw={dyaw:.4} dpitch={dpitch:.4}"
                ),
                force_cancel: false,
            });
        }
    } else if !is_dup_posrot && player.constant_aim_buffer > 0.0 {
        player.constant_aim_buffer = (player.constant_aim_buffer - 0.5).max(0.0);
    }

    // 3. Target-Aware Zero-Lag `Aim-Lock` & `Aim-SnapStop` (skipped on 1.17+ duplicate PosRot)
    if in_combat && !is_dup_posrot {
        if let Some((_vloc, vaabb)) = tracked_victim {
            let eye = eye_position_for_protocol(
                &player.location,
                player.sneaking,
                player.protocol_version,
            );
            let vc = vaabb.center();
            let hdist = (vc.0 - eye.0).hypot(vc.2 - eye.2);

            if player.snap_stop_armed {
                if dyaw < 0.04 && dpitch < 0.04 {
                    player.snap_stop_buffer = (player.snap_stop_buffer + 1.0).min(8.0);
                    if player.snap_stop_buffer >= 3.0 {
                        player.snap_stop_buffer = 1.5;
                        findings.push(CombatFinding {
                            check: CheckType::KillAura,
                            vl: 2.5,
                            detail_en: format!(
                                "Aim-SnapStop: instant target snap followed by dead stop (dyaw={dyaw:.4})"
                            ),
                            detail_zh: format!("瞬转锁敌急停 (Aim-SnapStop dyaw={dyaw:.4})"),
                            force_cancel: false,
                        });
                    }
                } else {
                    // Normal human deceleration after a snap decays `snap_stop_buffer`.
                    player.snap_stop_buffer = (player.snap_stop_buffer - 0.5).max(0.0);
                }
            }
            let head_pt = (vc.0, (vaabb.min_y + 1.55).min(vaabb.max_y), vc.2);
            let look_now = look_vector(new_yaw, new_pitch);
            let torso_ang = look_dot_to_point(eye, look_now, vc)
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees();
            let head_ang = look_dot_to_point(eye, look_now, head_pt)
                .clamp(-1.0, 1.0)
                .acos()
                .to_degrees();
            let tight_target_align = hdist > 1.2 && torso_ang.min(head_ang) <= 3.0;
            player.snap_stop_armed = ang_jump >= 45.0 && tight_target_align;

            if (1.2..=5.0).contains(&hdist) {
                let cur_victim_id = player
                    .last_switch_target
                    .map_or(EntityId(0), |(id, _, _, _)| id);
                let victim_lateral_moved = match player.prev_victim_pos {
                    Some((prev_id, px, _py, pz)) if prev_id == cur_victim_id => {
                        let dvx = vc.0 - px;
                        let dvz = vc.2 - pz;
                        let dir_x = (vc.0 - eye.0) / hdist;
                        let dir_z = (vc.2 - eye.2) / hdist;
                        // Perpendicular component of victim movement relative to eye->victim line of sight.
                        let lateral = (dir_x * dvz - dir_z * dvx).abs();
                        lateral >= 0.05
                    }
                    _ => false,
                };
                let same_victim_pos = player
                    .prev_victim_pos
                    .is_some_and(|(prev_id, _, _, _)| prev_id == cur_victim_id);
                player.prev_victim_pos = Some((cur_victim_id, vc.0, vc.1, vc.2));

                let target_yaw = (-(vc.0 - eye.0)).atan2(vc.2 - eye.2).to_degrees();
                if same_victim_pos {
                    if let Some(prev_tyaw) = player.prev_victim_bearing_yaw {
                        let target_dyaw = wrap_angle_deg(target_yaw - prev_tyaw);
                        if victim_lateral_moved
                            && target_dyaw.abs() >= 1.2
                            && target_dyaw.abs() <= 35.0
                        {
                            let yaw_err = wrap_angle_deg(f64::from(new_yaw) - target_yaw).abs();
                            let vel_err = (signed_dyaw - target_dyaw).abs();
                            if yaw_err <= 0.75 && vel_err <= 0.35 {
                                player.aim_lock_buffer = (player.aim_lock_buffer + 1.0).min(18.0);
                                player.aim_lock_total_angle =
                                    (player.aim_lock_total_angle + target_dyaw.abs()).min(180.0);
                                if player.aim_lock_buffer >= 10.0
                                    && player.aim_lock_total_angle >= 22.0
                                {
                                    player.aim_lock_buffer = 5.0;
                                    player.aim_lock_total_angle = 10.0;
                                    findings.push(CombatFinding {
                                        check: CheckType::KillAura,
                                        vl: 2.5,
                                        detail_en: format!(
                                            "Aim-Lock: zero-lag target tracking err={yaw_err:.2}° vel_err={vel_err:.2}°"
                                        ),
                                        detail_zh: format!(
                                            "零延迟锁敌追踪 (Aim-Lock 误差={yaw_err:.2}° 速度差={vel_err:.2}°)"
                                        ),
                                        force_cancel: false,
                                    });
                                }
                            } else if yaw_err > 1.5 || vel_err > 0.8 {
                                player.aim_lock_buffer = (player.aim_lock_buffer - 0.35).max(0.0);
                                if player.aim_lock_buffer == 0.0 {
                                    player.aim_lock_total_angle = 0.0;
                                }
                            } else if player.aim_lock_buffer > 0.0 {
                                // Eliminate dead-zone ratchet between match and fast-decay thresholds.
                                player.aim_lock_buffer = (player.aim_lock_buffer - 0.10).max(0.0);
                                if player.aim_lock_buffer == 0.0 {
                                    player.aim_lock_total_angle = 0.0;
                                }
                            }
                        }
                    }
                }
                player.prev_victim_bearing_yaw = Some(target_yaw);
            } else {
                player.prev_victim_bearing_yaw = None;
                player.prev_victim_pos = None;
            }
        } else {
            player.snap_stop_armed = false;
            player.prev_victim_bearing_yaw = None;
            player.prev_victim_pos = None;
        }
    } else if !is_dup_posrot {
        player.snap_stop_armed = false;
        player.prev_victim_bearing_yaw = None;
        player.prev_victim_pos = None;
    }

    if !is_dup_posrot {
        if dyaw > 1e-6 {
            player.prev_delta_yaw = signed_dyaw as f32;
        }
        if dpitch > 1e-6 {
            player.prev_delta_pitch = signed_dpitch as f32;
        }
        player.push_yaw_sample(dyaw as f32, dpitch as f32);
    }
    player.push_recent_rotation(new_yaw, new_pitch, player.client_tick_counter);

    findings
}

/// Builds up to 3 candidate look vectors (current look, recent `prev_tick_angles`, and distinct
/// `prev_location` look) on the stack without allocating.
#[inline]
fn candidate_look_vectors(
    player: &PlayerCheckData,
    now_ms: u64,
) -> ([(f64, f64, f64); 3], usize) {
    let mut looks = [(0.0, 0.0, 0.0); 3];
    let mut len = 0usize;

    let push = |looks: &mut [(f64, f64, f64); 3], len: &mut usize, v: (f64, f64, f64)| {
        if *len >= 3 {
            return;
        }
        for existing in &looks[..*len] {
            if (existing.0 - v.0).abs() < 1e-6
                && (existing.1 - v.1).abs() < 1e-6
                && (existing.2 - v.2).abs() < 1e-6
            {
                return;
            }
        }
        looks[*len] = v;
        *len += 1;
    };

    push(
        &mut looks,
        &mut len,
        look_vector(player.location.yaw, player.location.pitch),
    );
    // Only include previous-tick look angles for smooth mouse jitter (< 35°); a >= 35°
    // snap away (typical of Silent-Aim snap-back) must NEVER cover up an off-angle attack!
    if let Some((py, pp, ts)) = player.prev_tick_angles {
        if now_ms >= ts
            && now_ms - ts <= 150
            && angular_distance_deg(py, pp, player.location.yaw, player.location.pitch) < 35.0
        {
            push(&mut looks, &mut len, look_vector(py, pp));
        }
    }
    if let Some(prev_loc) = player.prev_location {
        if ((prev_loc.yaw - player.location.yaw).abs() > 1e-4
            || (prev_loc.pitch - player.location.pitch).abs() > 1e-4)
            && angular_distance_deg(
                prev_loc.yaw,
                prev_loc.pitch,
                player.location.yaw,
                player.location.pitch,
            ) < 35.0
        {
            push(&mut looks, &mut len, look_vector(prev_loc.yaw, prev_loc.pitch));
        }
    }

    (looks, len)
}

/// Evaluates melee attack distance (`Reach`) and exact eye-ray-to-AABB intersection (`Hitbox`)
/// against `victim_aabbs` + `latest_aabb`.
///
/// Should be called BEFORE [`check_killaura_attack`] updates `player.prev_tick_angles`.
/// Uses `player.reach_buffer` for distance Reach and `player.killaura_buffer` for Hitbox ray misses
/// (with 1-tick post-look refund via [`PendingAttackFov`]).
pub fn check_reach_and_hitbox(
    player: &mut PlayerCheckData,
    victim_aabbs: &[Aabb],
    latest_aabb: Aabb,
    blocks: &dyn BlockLookup,
    world: &str,
    now_ms: u64,
) -> Vec<CombatFinding> {
    let mut findings = Vec::new();
    if player.pending_teleport.is_some() && player.pending_teleport_ticks > 0 {
        return findings;
    }

    let eyes = candidate_attack_eyes(player, world, blocks, now_ms);
    if eyes.is_empty() {
        return findings;
    }

    // Vanilla 1.8.9 hitbox expansion is +0.10; 1.9+ (`protocol >= 107`) removed the +0.10
    // attack border (leaving only +0.02 tight float/interpolation slack when tx lag-comp is active).
    // Add +0.03 when the previous tick omitted position due to 1.9+ <0.03 skip uncertainty.
    let base_reach_exp = if player.protocol_version >= 107 && player.tx_tracker.is_active() {
        0.02
    } else {
        0.10
    };
    let reach_exp = base_reach_exp + if player.pred_uncertainty_003 { 0.03 } else { 0.0 };

    let mut min_dist = f64::INFINITY;
    for aabb in std::iter::once(&latest_aabb).chain(victim_aabbs.iter()) {
        let expanded = aabb.expanded(reach_exp, reach_exp, reach_exp);
        for &eye in eyes.as_slice() {
            let d = expanded.distance_to_point(eye.0, eye.1, eye.2);
            if d < min_dist {
                min_dist = d;
            }
        }
    }

    let is_creative = matches!(player.gamemode, GameMode::Creative | GameMode::Spectator);
    let max_reach = if is_creative {
        5.25
    } else if player.tx_tracker.is_active() {
        3.05
    } else {
        let ping_margin = if player.has_ping_sample {
            let eff_rtt = player.tx_tracker.effective_rtt_ms(player.ping_ms);
            ((f64::from(eff_rtt) / 1000.0) * 0.25).min(0.12)
        } else {
            0.0
        };
        3.18 + ping_margin
    };

    // Metric 1: Closest-point distance Reach
    if min_dist > max_reach {
        if min_dist > max_reach + 0.50 {
            player.reach_buffer = 0.0;
            findings.push(CombatFinding {
                check: CheckType::Reach,
                vl: 4.0,
                detail_en: format!("Blatant attack reach={min_dist:.3} > max={max_reach:.3}"),
                detail_zh: format!("极端超距攻击={min_dist:.3} > 上限={max_reach:.3}"),
                force_cancel: true,
            });
        } else if min_dist > max_reach + 0.25 {
            player.reach_buffer = 0.0;
            findings.push(CombatFinding {
                check: CheckType::Reach,
                vl: 2.0,
                detail_en: format!("Attack reach={min_dist:.3} > max={max_reach:.3}"),
                detail_zh: format!("攻击距离={min_dist:.3} > 上限={max_reach:.3}"),
                force_cancel: true,
            });
        } else {
            player.reach_buffer += 1.0;
            if player.reach_buffer >= 1.8 {
                player.reach_buffer = 1.15;
                findings.push(CombatFinding {
                    check: CheckType::Reach,
                    vl: 2.0,
                    detail_en: format!("Attack reach={min_dist:.3} > max={max_reach:.3}"),
                    detail_zh: format!("攻击距离={min_dist:.3} > 上限={max_reach:.3}"),
                    force_cancel: true,
                });
            }
        }
    } else {
        player.reach_buffer = (player.reach_buffer - 0.5).max(0.0);
    }

    // Metric 2: Exact Eye-Ray-to-AABB Hitbox Check
    if min_dist > 0.85 {
        let (looks_buf, looks_len) = candidate_look_vectors(player, now_ms);
        let looks = &looks_buf[..looks_len];
        let ray_max_t = (min_dist + 2.0).clamp(8.0, 64.0);
        let hitbox_slack = hitbox_slack_for_protocol(player.protocol_version);

        let mut ray_hit = false;
        'ray_loop: for aabb in std::iter::once(&latest_aabb).chain(victim_aabbs.iter().rev()) {
            let hitbox = aabb.expanded(hitbox_slack, hitbox_slack, hitbox_slack);
            for &eye in eyes.as_slice() {
                for &look in looks {
                    if hitbox.ray_distance(eye, look, ray_max_t).is_some() {
                        ray_hit = true;
                        break 'ray_loop;
                    }
                }
            }
        }

        if !ray_hit {
            // Deduplicate same-tick butterfly double-clicks before `PosLook` using
            // `last_killaura_fov_counted_tick` (at most `+1.0` per client tick).
            let same_tick_ray_dup = player.has_received_movement
                && player.last_killaura_fov_counted_tick == player.client_tick_counter
                && player.pending_attack_fov.as_ref().is_some_and(|p| {
                    p.had_ray_miss && now_ms.saturating_sub(p.attacked_at_ms) < 45
                });
            if !same_tick_ray_dup {
                player.killaura_buffer += 1.0;
                player.last_killaura_fov_counted_tick = player.client_tick_counter;
            }
            record_pending_attack_fov(player, victim_aabbs, latest_aabb, now_ms, true, false);
            if !same_tick_ray_dup && player.killaura_buffer >= 1.8 {
                player.killaura_buffer = 1.15;
                findings.push(CombatFinding {
                    check: CheckType::Reach,
                    vl: 2.0,
                    detail_en: format!(
                        "Hitbox: eye ray missed target hitbox (dist={min_dist:.2})"
                    ),
                    detail_zh: format!(
                        "碰撞箱扩大/静默瞄准 (Hitbox) 视线未命中目标 距离={min_dist:.2}"
                    ),
                    force_cancel: true,
                });
            }
        } else {
            player.killaura_buffer = (player.killaura_buffer - 0.5).max(0.0);
        }
    } else {
        player.killaura_buffer = (player.killaura_buffer - 0.5).max(0.0);
    }

    findings
}

fn record_pending_attack_fov(
    player: &mut PlayerCheckData,
    victim_aabbs: &[Aabb],
    latest_aabb: Aabb,
    now_ms: u64,
    had_ray_miss: bool,
    had_fov_miss: bool,
) {
    let (prev_ray, prev_fov, orig_ts, orig_yaw, orig_pitch) = player
        .pending_attack_fov
        .as_ref()
        .filter(|p| now_ms >= p.attacked_at_ms && now_ms - p.attacked_at_ms < 45)
        .map_or(
            (false, false, now_ms, player.location.yaw, player.location.pitch),
            |p| {
                (
                    p.had_ray_miss,
                    p.had_fov_miss,
                    p.attacked_at_ms,
                    p.pre_attack_yaw,
                    p.pre_attack_pitch,
                )
            },
        );
    let mut pending_boxes = Vec::with_capacity(victim_aabbs.len() + 1);
    pending_boxes.extend_from_slice(victim_aabbs);
    if !pending_boxes.contains(&latest_aabb) {
        pending_boxes.push(latest_aabb);
    }
    player.pending_attack_fov = Some(PendingAttackFov {
        target_aabbs: pending_boxes,
        attacked_at_ms: orig_ts,
        pre_attack_yaw: orig_yaw,
        pre_attack_pitch: orig_pitch,
        had_ray_miss: prev_ray || had_ray_miss,
        had_fov_miss: prev_fov || had_fov_miss,
    });
}

/// Evaluates melee attacks against the full `KillAura` suite:
/// - **MultiAura / SwitchAura** (client-tick based, immune to ping spoofing; runs even during `pending_teleport`)
/// - **NoSwing** (active whenever the server forwards `Animation` packets; runs even during `pending_teleport`)
/// - **FOV / Backwards Aim** (tightened `65°` envelope with 1-tick post-look refund)
/// - **Head Snap** (true 3D `snap_angle > 65°` landing within `2.5°` of target center)
/// - **3D Multi-Box Wall Occlusion** (exact 3D block boxes via [`segment_blocked_by_3d_boxes`],
///   closing the inside-block `eyes.is_empty()` bypass, supporting 0.5-block slits, and honoring
///   recent-place exemptions)
#[allow(clippy::too_many_arguments)]
pub fn check_killaura_attack(
    player: &mut PlayerCheckData,
    victim_entity_id: EntityId,
    victim_aabbs: &[Aabb],
    latest_aabb: Aabb,
    blocks: &dyn BlockLookup,
    world: &str,
    is_recent_place: Option<&(dyn Fn(BlockPos) -> bool + Send + Sync)>,
    now_ms: u64,
    current_tick: u64,
) -> Vec<CombatFinding> {
    let mut findings = Vec::new();

    // 1. MultiAura / SwitchAura (position-independent & NEVER disabled at high/spoofed ping)
    let dt_since_last_attack = if player.last_attack_ms > 0 {
        now_ms.saturating_sub(player.last_attack_ms)
    } else {
        u64::MAX
    };
    let same_client_tick = player.last_attack_ms > 0
        && dt_since_last_attack < 45
        && player.client_tick_counter == player.last_attack_client_tick;

    if !same_client_tick {
        player.attacks_this_client_tick.clear();
    }

    let mut multi_flagged = false;
    if player.timer_stall_grace_ticks == 0 && !player.attacks_this_client_tick.is_empty() {
        let latest_center = latest_aabb.center();
        let distinct_separated = player
            .attacks_this_client_tick
            .iter()
            .any(|(prev_id, prev_box)| {
                if *prev_id == victim_entity_id {
                    return false;
                }
                if prev_box.expanded(0.35, 0.20, 0.35).intersects(&latest_aabb) {
                    return false;
                }
                let pc = prev_box.center();
                let dx = latest_center.0 - pc.0;
                let dy = latest_center.1 - pc.1;
                let dz = latest_center.2 - pc.2;
                dx * dx + dy * dy + dz * dz > 1.44 // distance > 1.2
            });

        if distinct_separated && (player.has_received_movement || dt_since_last_attack < 40) {
            multi_flagged = true;
            player.killaura_multi_buffer += 1.0;
            if player.killaura_multi_buffer >= 2.0 {
                player.killaura_multi_buffer = 1.0;
                let count = player.attacks_this_client_tick.len() + 1;
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 2.5,
                    detail_en: format!(
                        "Multi-target attack in single client tick ({count} entities, tick={current_tick})"
                    ),
                    detail_zh: format!(
                        "单Tick攻击多个目标 ({count} 个实体，tick={current_tick})"
                    ),
                    force_cancel: false,
                });
            }
        }
    }

    if !multi_flagged
        && player.killaura_multi_buffer > 0.0
        && (dt_since_last_attack >= 250
            || player.client_tick_counter > player.last_attack_client_tick.saturating_add(2))
    {
        player.killaura_multi_buffer = (player.killaura_multi_buffer - 0.25).max(0.0);
    }

    if player.attacks_this_client_tick.len() < MAX_ATTACKS_PER_CLIENT_TICK
        && !player
            .attacks_this_client_tick
            .iter()
            .any(|(id, _)| *id == victim_entity_id)
    {
        player
            .attacks_this_client_tick
            .push((victim_entity_id, latest_aabb));
    }

    if let Some((_, _, _, ref mut last_atk_tick)) = player.combat_entry_snap {
        *last_atk_tick = player.client_tick_counter.max(1);
    }

    // 1b. AutoBlock (attacking while actively using an item: eating/drinking/bow/sword-block)
    //     and InvAttack (attacking while a container window is open, with RTT + 200ms grace).
    if !matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
        && player.using_item
        && player.using_item_since_ms > 0
        && now_ms.saturating_sub(player.using_item_since_ms) >= 120
    {
        player.autoblock_buffer = (player.autoblock_buffer + 1.0).min(8.0);
        if player.autoblock_buffer >= 2.0 {
            player.autoblock_buffer = 1.0;
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.5,
                detail_en: format!(
                    "AutoBlock: attacked entity while using item ({}ms)",
                    now_ms.saturating_sub(player.using_item_since_ms)
                ),
                detail_zh: format!(
                    "使用物品/格挡同时攻击 (AutoBlock, 持续={}ms)",
                    now_ms.saturating_sub(player.using_item_since_ms)
                ),
                force_cancel: true,
            });
        }
    } else if player.autoblock_buffer > 0.0 {
        player.autoblock_buffer = (player.autoblock_buffer - 0.5).max(0.0);
    }

    if player.open_window_id.is_some() {
        let rtt_grace_ms =
            u64::from(player.tx_tracker.effective_rtt_ms(player.ping_ms)).saturating_add(200);
        if now_ms.saturating_sub(player.open_window_since_ms) > rtt_grace_ms {
            player.inv_attack_buffer = (player.inv_attack_buffer + 1.0).min(8.0);
            if player.inv_attack_buffer >= 2.0 {
                player.inv_attack_buffer = 1.0;
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 2.5,
                    detail_en: "InvAttack: attacked entity while container window is open"
                        .to_string(),
                    detail_zh: "打开容器界面时攻击目标 (InvAttack)".to_string(),
                    force_cancel: true,
                });
            }
        }
    } else if player.inv_attack_buffer > 0.0 {
        player.inv_attack_buffer = (player.inv_attack_buffer - 0.5).max(0.0);
    }

    // 2. NoSwing:
    //    - When `last_swing_ms > 0`: fast check (flags at >= 3 attacks without swing).
    //    - When `last_swing_ms == 0` on an active live connection (`tx_tracker.is_active()`):
    //      fresh-login bypass guard (flags once >= 6 consecutive attacks arrive with ZERO
    //      Animation packets ever sent, while keeping offline unit harnesses 0 FP).
    if player.last_swing_ms > 0 {
        if !player.swing_since_last_attack {
            player.no_swing_buffer += 1.0;
            if player.no_swing_buffer >= 3.0 {
                player.no_swing_buffer = 1.5;
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 2.0,
                    detail_en: "NoSwing: repeated attacks without arm swing animation".to_string(),
                    detail_zh: "无挥手攻击 (NoSwing)".to_string(),
                    force_cancel: false,
                });
            }
        } else {
            player.no_swing_buffer = (player.no_swing_buffer - 0.5).max(0.0);
        }
        player.swing_since_last_attack = false;
    } else if player.tx_tracker.is_active() {
        player.no_swing_buffer += 1.0;
        if player.no_swing_buffer >= 5.8 {
            player.no_swing_buffer = 4.0;
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.0,
                detail_en: "NoSwing: repeated attacks without ever sending arm swing animation"
                    .to_string(),
                detail_zh: "无挥手攻击 (NoSwing 未发送过挥手动作)".to_string(),
                force_cancel: false,
            });
        }
    }

    // Skip position/look-dependent checks while awaiting a server teleport confirmation.
    if player.pending_teleport.is_some() && player.pending_teleport_ticks > 0 {
        player.last_attack_tick = current_tick;
        player.last_attack_client_tick = player.client_tick_counter;
        player.last_attack_ms = now_ms;
        return findings;
    }

    let eyes = candidate_attack_eyes(player, world, blocks, now_ms);
    let primary_eye =
        eye_position_for_protocol(&player.location, player.sneaking, player.protocol_version);
    let look = look_vector(player.location.yaw, player.location.pitch);

    let mut min_center_dist_sq = f64::INFINITY;
    for aabb in std::iter::once(&latest_aabb).chain(victim_aabbs.iter()) {
        let c = aabb.center();
        let dx = c.0 - primary_eye.0;
        let dy = c.1 - primary_eye.1;
        let dz = c.2 - primary_eye.2;
        let d2 = dx * dx + dy * dy + dz * dz;
        if d2 < min_center_dist_sq {
            min_center_dist_sq = d2;
        }
    }
    let min_center_dist = min_center_dist_sq.sqrt();

    // 3. FOV / Backwards Aim (only skips interior overlap <= 0.65)
    let mut fov_exceeded = false;
    let mut best_angle_deg = 0.0_f64;
    if min_center_dist > 0.65 {
        let (looks_buf, looks_len) = candidate_look_vectors(player, now_ms);
        let looks = &looks_buf[..looks_len];
        let mut best_dot = -1.0_f64;

        'fov_loop: for aabb in std::iter::once(&latest_aabb).chain(victim_aabbs.iter().rev()) {
            let expanded = aabb.expanded(0.25, 0.20, 0.25);
            for &cand_eye in eyes.as_slice() {
                if expanded.contains_point(cand_eye.0, cand_eye.1, cand_eye.2) {
                    best_dot = 1.0;
                    break 'fov_loop;
                }
                let closest = expanded.closest_point(cand_eye.0, cand_eye.1, cand_eye.2);
                for &cand_look in looks {
                    if expanded.ray_intersects(cand_eye, cand_look, 8.0) {
                        best_dot = 1.0;
                        break 'fov_loop;
                    }
                    best_dot = best_dot.max(look_dot_to_point(cand_eye, cand_look, closest));
                    if best_dot >= COS_65_DEG {
                        break 'fov_loop;
                    }
                    for pt in expanded.corners_and_face_centers() {
                        best_dot = best_dot.max(look_dot_to_point(cand_eye, cand_look, pt));
                        if best_dot >= COS_65_DEG {
                            break 'fov_loop;
                        }
                    }
                }
            }
        }

        if best_dot < COS_65_DEG {
            best_angle_deg = best_dot.clamp(-1.0, 1.0).acos().to_degrees();
            fov_exceeded = best_angle_deg > 65.0;
        }
    }

    if fov_exceeded {
        let (trigger_fov, fov_vl, cancel_fov) = if !player.has_received_movement {
            if min_center_dist < 1.8 {
                player.killaura_fov_buffer += 1.0;
                if player.killaura_fov_buffer >= 1.8 {
                    player.killaura_fov_buffer = 1.0;
                    (true, 2.0, false)
                } else {
                    (false, 0.0, false)
                }
            } else {
                (true, 2.0, false)
            }
        } else {
            let same_tick_fov_dup =
                player.last_killaura_fov_counted_tick == player.client_tick_counter
                    && player.pending_attack_fov.as_ref().is_some_and(|p| {
                        p.had_fov_miss && now_ms.saturating_sub(p.attacked_at_ms) < 45
                    });
            if !same_tick_fov_dup {
                player.killaura_fov_buffer += 1.0;
                player.last_killaura_fov_counted_tick = player.client_tick_counter;
            }
            record_pending_attack_fov(player, victim_aabbs, latest_aabb, now_ms, false, true);
            if !same_tick_fov_dup && player.killaura_fov_buffer >= 1.8 {
                player.killaura_fov_buffer = 1.0;
                let blatant_backwards = best_angle_deg > 110.0 && min_center_dist >= 1.5;
                if blatant_backwards {
                    (true, 3.0, true)
                } else {
                    (true, 2.0, false)
                }
            } else {
                (false, 0.0, false)
            }
        };

        if trigger_fov {
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: fov_vl,
                detail_en: format!("Excessive attack FOV={best_angle_deg:.1}° > 65°"),
                detail_zh: format!("视角偏差过大 FOV={best_angle_deg:.1}° > 65°"),
                force_cancel: cancel_fov,
            });
        }
    } else {
        player.killaura_fov_buffer = (player.killaura_fov_buffer - 0.5).max(0.0);
    }

    // 3b. Multi-Tick SwitchAura (inhuman >= 75° switches across separated targets within <= 2 ticks / 110ms)
    if let Some((prev_id, prev_box, prev_ctick, prev_ms)) = player.last_switch_target {
        if prev_id != victim_entity_id {
            let dt_ticks = player.client_tick_counter.saturating_sub(prev_ctick);
            let dt_ms = now_ms.saturating_sub(prev_ms);
            if (1..=2).contains(&dt_ticks) && dt_ms <= 110 {
                let pc = prev_box.center();
                let lc = latest_aabb.center();
                let sep_sq = (lc.0 - pc.0).powi(2) + (lc.1 - pc.1).powi(2) + (lc.2 - pc.2).powi(2);
                let v1 = (pc.0 - primary_eye.0, pc.1 - primary_eye.1, pc.2 - primary_eye.2);
                let v2 = (lc.0 - primary_eye.0, lc.1 - primary_eye.1, lc.2 - primary_eye.2);
                let n1 = (v1.0 * v1.0 + v1.1 * v1.1 + v1.2 * v1.2).sqrt();
                let n2 = (v2.0 * v2.0 + v2.1 * v2.1 + v2.2 * v2.2).sqrt();
                let cos_sep = if n1 > 1e-4 && n2 > 1e-4 {
                    (v1.0 * v2.0 + v1.1 * v2.1 + v1.2 * v2.2) / (n1 * n2)
                } else {
                    1.0
                };
                let sep_deg = cos_sep.clamp(-1.0, 1.0).acos().to_degrees();
                if sep_sq > 2.25 && sep_deg >= 75.0 {
                    player.switch_aura_buffer = (player.switch_aura_buffer + 1.0).min(8.0);
                    if player.switch_aura_buffer >= 3.5 {
                        player.switch_aura_buffer = 2.0;
                        findings.push(CombatFinding {
                            check: CheckType::KillAura,
                            vl: 2.5,
                            detail_en: format!(
                                "SwitchAura: rapid multi-target switch ({sep_deg:.1}° in {dt_ticks} ticks)"
                            ),
                            detail_zh: format!(
                                "高速切换目标攻击 (SwitchAura, {dt_ticks}tick切换{sep_deg:.1}°)"
                            ),
                            force_cancel: false,
                        });
                    }
                } else if player.switch_aura_buffer > 0.0 {
                    player.switch_aura_buffer = (player.switch_aura_buffer - 0.35).max(0.0);
                }
            } else if dt_ms > 250 && player.switch_aura_buffer > 0.0 {
                player.switch_aura_buffer = (player.switch_aura_buffer - 0.5).max(0.0);
            }
        } else if player.switch_aura_buffer > 0.0 {
            // Always decay on consecutive same-target hits regardless of `dt_ms`.
            player.switch_aura_buffer = (player.switch_aura_buffer - 0.35).max(0.0);
        }
    }
    player.last_switch_target = Some((
        victim_entity_id,
        latest_aabb,
        player.client_tick_counter,
        now_ms,
    ));

    // 4. Head Snap (true 3D angle > 65° & tight center alignment < 2.5°),
    //    Silent-Aim Snap-Back arming, and Smooth V-Return arming.
    let latest_center = latest_aabb.center();
    let head_center = (
        latest_center.0,
        (latest_aabb.min_y + 1.55).min(latest_aabb.max_y),
        latest_center.2,
    );
    let to_center = (
        latest_center.0 - primary_eye.0,
        latest_center.1 - primary_eye.1,
        latest_center.2 - primary_eye.2,
    );
    let latest_center_dist =
        (to_center.0 * to_center.0 + to_center.1 * to_center.1 + to_center.2 * to_center.2).sqrt();
    let used_rot_snap = player.last_rot_snap_tick > 0
        && player.client_tick_counter <= player.last_rot_snap_tick.saturating_add(1)
        && now_ms.saturating_sub(player.last_rot_snap_ms) <= 150;
    let recent_ref_angles = if used_rot_snap {
        Some((player.last_rot_snap_prev_yaw, player.last_rot_snap_prev_pitch))
    } else {
        player
            .prev_tick_angles
            .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 150)
            .map(|(y, p, _)| (y, p))
            .or_else(|| {
                player
                    .last_attack_angles
                    .filter(|_| {
                        player.last_attack_ms > 0 && now_ms.saturating_sub(player.last_attack_ms) <= 150
                    })
            })
    };
    if used_rot_snap {
        // Consume the single rotation snap so steady follow-up hits in the same/next tick
        // never double-count the same legitimate turn as a second HeadSnap!
        player.last_rot_snap_tick = 0;
    }

    let ray_on_victim = look_hits_aabb_expanded(
        primary_eye,
        player.location.yaw,
        player.location.pitch,
        &latest_aabb,
        0.25,
    );
    let mut snap_triggered = false;
    if latest_center_dist > 1.0 {
        let torso_angle = look_dot_to_point(primary_eye, look, latest_center)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        let head_angle = look_dot_to_point(primary_eye, look, head_center)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        let best_target_angle = torso_angle.min(head_angle);

        if let Some((prev_yaw, prev_pitch)) = recent_ref_angles {
            // Use true 3D angular distance (no `.max(dyaw)` vertical-pole amplification).
            let snap_angle = angular_distance_deg(
                prev_yaw,
                prev_pitch,
                player.location.yaw,
                player.location.pitch,
            );
            let unclamped_snap_pitch =
                prev_pitch.abs() < 85.0 && player.location.pitch.abs() < 85.0;

            if unclamped_snap_pitch
                && snap_angle >= 25.0
                && (ray_on_victim || best_target_angle < 5.0)
            {
                player.recent_attack_snap_tick = player.client_tick_counter.max(1);
                player.recent_attack_snap_prev_yaw = prev_yaw;
                player.recent_attack_snap_prev_pitch = prev_pitch;
                player.recent_attack_snap_angle = snap_angle as f32;
                if snap_angle >= 35.0 && player.combat_entry_snap.is_none() {
                    let cur_t = player.client_tick_counter.max(1);
                    player.combat_entry_snap = Some((prev_yaw, prev_pitch, cur_t, cur_t));
                }
            }
            if snap_angle > 65.0 && best_target_angle < 2.5 {
                snap_triggered = true;
                player.snap_aim_buffer += 1.0;
                if player.snap_aim_buffer >= 3.0 {
                    player.snap_aim_buffer = 1.5;
                    findings.push(CombatFinding {
                        check: CheckType::KillAura,
                        vl: 2.5,
                        detail_en: format!(
                            "Instant head snap angle={snap_angle:.1}° err={best_target_angle:.2}°"
                        ),
                        detail_zh: format!(
                            "瞬时转头锁敌 转角={snap_angle:.1}° 误差={best_target_angle:.2}°"
                        ),
                        force_cancel: false,
                    });
                }
            }
        }

        // Arm multi-tick Smooth V-Return detector from recent 1..=6 tick unclamped pre-turn anchor.
        if player.location.pitch.abs() < 85.0
            && (ray_on_victim || best_target_angle < 10.0)
            && player.recent_rotations_len > 0
        {
            let cur_tick = player.client_tick_counter;
            let mut best_anchor: Option<(f32, f32, f64)> = None;
            for &(ay, ap, atick) in &player.recent_rotations[..usize::from(player.recent_rotations_len)]
            {
                if ap.abs() < 85.0 && atick < cur_tick && cur_tick - atick <= 6 {
                    let swing = angular_distance_deg(
                        ay,
                        ap,
                        player.location.yaw,
                        player.location.pitch,
                    );
                    if swing >= 45.0
                        && !look_hits_aabb_expanded(primary_eye, ay, ap, &latest_aabb, 0.35)
                        && best_anchor.is_none_or(|(_, _, prev_sw)| swing > prev_sw)
                    {
                        best_anchor = Some((ay, ap, swing));
                    }
                }
            }
            if let Some((ay, ap, swing)) = best_anchor {
                player.pending_v_return = Some((
                    ay,
                    ap,
                    player.location.yaw,
                    player.location.pitch,
                    swing as f32,
                    cur_tick.max(1),
                    victim_entity_id,
                ));
            }
        }
    }
    if !snap_triggered && player.snap_aim_buffer > 0.0 {
        player.snap_aim_buffer = (player.snap_aim_buffer - 0.15).max(0.0);
    }

    // 5. 3D Multi-Box Wall Occlusion (skips overlapping bodies `<= 0.8`)
    if min_center_dist > 0.8 {
        let filtered_lookup;
        let occ_blocks: &dyn BlockLookup = match is_recent_place {
            Some(pred) => {
                filtered_lookup = RecentPlaceFilteredLookup {
                    inner: blocks,
                    is_recent_place: pred,
                };
                &filtered_lookup
            }
            None => blocks,
        };

        let occluded = is_attack_occluded_3d(
            &eyes,
            victim_aabbs,
            latest_aabb,
            occ_blocks,
            world,
            player.protocol_version,
        );

        if occluded {
            player.killaura_wall_buffer += 1.0;
            if player.killaura_wall_buffer >= 1.8 {
                player.killaura_wall_buffer = 1.15;
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 2.0,
                    detail_en: "Attacked target through solid obstacle/wall".to_string(),
                    detail_zh: "隔实体墙体攻击目标".to_string(),
                    force_cancel: true,
                });
            }
        } else if player.killaura_wall_buffer > 0.0 {
            player.killaura_wall_buffer = (player.killaura_wall_buffer - 0.25).max(0.0);
        }
    }

    // Advance look/attack state so one legitimate turn + steady clicks never flags Snap.
    player.prev_tick_angles = Some((player.location.yaw, player.location.pitch, now_ms));
    player.last_attack_angles = Some((player.location.yaw, player.location.pitch));
    player.last_attack_tick = current_tick;
    player.last_attack_client_tick = player.client_tick_counter;
    player.last_attack_ms = now_ms;

    findings
}

/// Checks whether ALL candidate attacker eyes are occluded from ALL deduplicated victim AABBs
/// using exact 3D multi-box DDA traversal ([`segment_blocked_by_3d_boxes`]).
///
/// Closes the legacy `eyes.is_empty()` bypass: if every candidate eye lies inside a solid block
/// (or no eyes exist), returns `true` (occluded) rather than falsely returning clear.
fn is_attack_occluded_3d(
    eyes: &EyeList,
    victim_aabbs: &[Aabb],
    latest_aabb: Aabb,
    blocks: &dyn BlockLookup,
    world: &str,
    protocol: i32,
) -> bool {
    if eyes.is_empty() {
        return true;
    }

    // Stack-cluster up to `MAX_OCCLUSION_AABBS` distinct AABBs (`latest_aabb` first, newest-first).
    let mut clustered = [latest_aabb; MAX_OCCLUSION_AABBS];
    let mut clustered_len = 1usize;
    for aabb in victim_aabbs.iter().rev() {
        if clustered_len >= MAX_OCCLUSION_AABBS {
            break;
        }
        let c = aabb.center();
        let distinct = clustered[..clustered_len].iter().all(|ex| {
            let ec = ex.center();
            let dx = c.0 - ec.0;
            let dy = c.1 - ec.1;
            let dz = c.2 - ec.2;
            dx * dx + dy * dy + dz * dz >= 0.0625 // >= 0.25 blocks apart
        });
        if distinct {
            clustered[clustered_len] = *aabb;
            clustered_len += 1;
        }
    }
    let boxes = &clustered[..clustered_len];

    // Pass 1 (Coarse): 5 interior representative points per AABB (fast short-circuit for visible targets).
    for aabb in boxes {
        let (cx, _, cz) = aabb.center();
        let h = (aabb.max_y - aabb.min_y).max(0.0);
        let mid_y = aabb.min_y + h * 0.50;
        let coarse_pts = [
            (cx, mid_y, cz),
            (cx, aabb.min_y + h * 0.88, cz),
            (cx, aabb.min_y + h * 0.15, cz),
            (aabb.min_x, mid_y, cz),
            (aabb.max_x, mid_y, cz),
        ];
        for &eye in eyes.as_slice() {
            for &pt in &coarse_pts {
                if !segment_blocked_by_3d_boxes(eye, pt, None, blocks, world, protocol) {
                    return false;
                }
            }
        }
    }

    // Pass 2 (Slit band): horizontal bunker slit samples at `min_y + 1.20` and `min_y + 1.35`
    // (covers 0.5-block BedWars full-block `[0..1]` + top-slab `[1.5..2]` slits without allocs).
    for aabb in boxes {
        let (cx, _, cz) = aabb.center();
        let h = (aabb.max_y - aabb.min_y).max(0.0);
        if h > 1.0 {
            for &offset in &[1.20_f64, 1.35_f64] {
                let sy = aabb.min_y + offset;
                if sy < aabb.max_y {
                    let slit_pts = [
                        (cx, sy, cz),
                        (aabb.min_x, sy, cz),
                        (aabb.max_x, sy, cz),
                        (cx, sy, aabb.min_z),
                        (cx, sy, aabb.max_z),
                    ];
                    for &eye in eyes.as_slice() {
                        for &pt in &slit_pts {
                            if !segment_blocked_by_3d_boxes(eye, pt, None, blocks, world, protocol) {
                                return false;
                            }
                        }
                    }
                }
            }
        }
    }

    // Pass 3 (Fine): all 14 corners + face centers of unexpanded & slightly expanded (`+0.08/+0.05`) AABBs.
    for aabb in boxes {
        let exact_pts = aabb.corners_and_face_centers();
        let peek_pts = aabb.expanded(0.08, 0.05, 0.08).corners_and_face_centers();
        for &eye in eyes.as_slice() {
            for &pt in exact_pts.iter().chain(peek_pts.iter()) {
                if !segment_blocked_by_3d_boxes(eye, pt, None, blocks, world, protocol) {
                    return false;
                }
            }
        }
    }

    true
}

/// Resolves a pending 1-tick post-look confirmation ([`PendingAttackFov`]) when a movement/look
/// packet arrives within `160ms` of a borderline FOV or Hitbox miss.
///
/// - Protects vanilla `1.8.9–1.20.4` `UseEntity`-before-`PosLook` flick-hits by always refunding
///   `killaura_buffer` / `killaura_fov_buffer` whenever the post-look resolves cleanly ON target
///   (never flagging `SilentLookDesync` solely because `PosLook` arrived after `UseEntity`).
/// - Arms `recent_attack_snap` / `combat_entry_snap` / `pending_v_return` when the post-attack
///   `PosLook` turned `>= 25°` onto target so any Silent-Aim snap-back on the next tick is caught.
/// - Increments `post_look_desync_buffer` ONLY when the post-look angle STILL misses the target
///   (off-target attack + off-target/snapped-away post-look).
pub fn resolve_pending_attack_look(
    player: &mut PlayerCheckData,
    to: &Location,
    world: &str,
    blocks: &dyn BlockLookup,
    now_ms: u64,
) -> Vec<CombatFinding> {
    let mut findings = Vec::new();
    let Some(pending) = player.pending_attack_fov.take() else {
        return findings;
    };
    if now_ms < pending.attacked_at_ms
        || now_ms - pending.attacked_at_ms > PENDING_ATTACK_LOOK_WINDOW_MS
    {
        return findings;
    }

    let look = look_vector(to.yaw, to.pitch);
    let mut eyes = EyeList::new();
    push_protocol_eyes_for_loc(
        &mut eyes,
        to,
        player.sneaking,
        true,
        player.protocol_version,
        world,
        blocks,
    );

    let mut ray_confirmed = false;
    let mut fov_confirmed = false;
    let hitbox_slack = hitbox_slack_for_protocol(player.protocol_version);

    for aabb in &pending.target_aabbs {
        if !ray_confirmed {
            let hitbox = aabb.expanded(hitbox_slack, hitbox_slack, hitbox_slack);
            for &eye in eyes.as_slice() {
                if hitbox.ray_distance(eye, look, 8.0).is_some() {
                    ray_confirmed = true;
                    fov_confirmed = true;
                    break;
                }
            }
        }
        if !fov_confirmed {
            let expanded = aabb.expanded(0.25, 0.20, 0.25);
            for &eye in eyes.as_slice() {
                if expanded.contains_point(eye.0, eye.1, eye.2)
                    || expanded.ray_intersects(eye, look, 8.0)
                {
                    fov_confirmed = true;
                    break;
                }
                let closest = expanded.closest_point(eye.0, eye.1, eye.2);
                if look_dot_to_point(eye, look, closest) >= COS_65_DEG {
                    fov_confirmed = true;
                    break;
                }
                for pt in expanded.corners_and_face_centers() {
                    if look_dot_to_point(eye, look, pt) >= COS_65_DEG {
                        fov_confirmed = true;
                        break;
                    }
                }
                if fov_confirmed {
                    break;
                }
            }
        }
        if ray_confirmed && fov_confirmed {
            break;
        }
    }

    let snap_angle = angular_distance_deg(
        pending.pre_attack_yaw,
        pending.pre_attack_pitch,
        to.yaw,
        to.pitch,
    );

    if ray_confirmed || fov_confirmed {
        // Post-look resolved cleanly ON target: arm snap-back detectors for 1.8.9–1.20.4
        // `UseEntity -> PosLook(target) -> PosLook(orig)` Silent-Aim, always refund the
        // pre-move Hitbox/FOV miss buffers, and decay `post_look_desync_buffer`.
        let unclamped_pitch = pending.pre_attack_pitch.abs() < 85.0 && to.pitch.abs() < 85.0;
        if unclamped_pitch && snap_angle >= 25.0 {
            let cur_t = player.client_tick_counter.max(1);
            player.recent_attack_snap_tick = cur_t;
            player.recent_attack_snap_prev_yaw = pending.pre_attack_yaw;
            player.recent_attack_snap_prev_pitch = pending.pre_attack_pitch;
            player.recent_attack_snap_angle = snap_angle as f32;
            if snap_angle >= 35.0 && player.combat_entry_snap.is_none() {
                player.combat_entry_snap =
                    Some((pending.pre_attack_yaw, pending.pre_attack_pitch, cur_t, cur_t));
            }
            if snap_angle >= 45.0 {
                let last_eid = player
                    .last_switch_target
                    .map_or(EntityId(0), |(id, _, _, _)| id);
                player.pending_v_return = Some((
                    pending.pre_attack_yaw,
                    pending.pre_attack_pitch,
                    to.yaw,
                    to.pitch,
                    snap_angle as f32,
                    cur_t,
                    last_eid,
                ));
            }
        }

        if ray_confirmed && pending.had_ray_miss {
            player.killaura_buffer = (player.killaura_buffer - 1.0).max(0.0);
        }
        if fov_confirmed && pending.had_fov_miss {
            player.killaura_fov_buffer = (player.killaura_fov_buffer - 1.0).max(0.0);
        }
        player.post_look_desync_buffer = (player.post_look_desync_buffer - 0.5).max(0.0);
    } else {
        // Post-look arrived within the tick window and STILL missed the target completely
        // (off-target attack + off-target/snapped-away post-look).
        player.post_look_desync_buffer = (player.post_look_desync_buffer + 1.0).min(8.0);
        if player.post_look_desync_buffer >= 3.0 {
            player.post_look_desync_buffer = 1.5;
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.5,
                detail_en: format!(
                    "SilentLookDesync: post-attack look remained off-target (angle={snap_angle:.1}°)"
                ),
                detail_zh: format!(
                    "静默攻击后视角仍偏离目标 (SilentLookDesync 转角={snap_angle:.1}°)"
                ),
                force_cancel: true,
            });
        }
    }

    findings
}

/// Records an inbound arm swing (`Animation`) packet for `NoSwing` tracking without running
/// click-rate checks.
#[inline]
pub fn on_arm_swing(player: &mut PlayerCheckData, now_ms: u64) {
    player.last_swing_ms = now_ms;
    player.swing_since_last_attack = true;
    player.no_swing_buffer = (player.no_swing_buffer - 0.5).max(0.0);
}

/// Records an inbound arm swing (`Animation`) packet for both `NoSwing` tracking and
/// `AutoClicker` click analysis, deduplicating paired `UseEntity(Attack)` + `Animation` packets
/// received within `35ms` (`abs_diff <= 1` client tick) so a single click is never double-counted.
pub fn record_swing_and_check(
    player: &mut PlayerCheckData,
    now_ms: u64,
    max_ping_for_strict_checks_ms: u32,
) -> Vec<CombatFinding> {
    let paired_with_recent_attack = player.last_attack_ms > 0
        && now_ms.saturating_sub(player.last_attack_ms) <= 35
        && player
            .client_tick_counter
            .abs_diff(player.last_attack_client_tick)
            <= 1
        && player.last_swing_ms < player.last_attack_ms;
    on_arm_swing(player, now_ms);
    if paired_with_recent_attack {
        Vec::new()
    } else {
        record_click_and_check(player, now_ms, max_ping_for_strict_checks_ms)
    }
}

/// Records a click (from `UseEntity(Attack)` or `Animation`) into `click_timestamps_ms`,
/// `click_history`, and `click_tick_gaps`, then evaluates all 3 `AutoClicker` detectors.
pub fn record_click_and_check(
    player: &mut PlayerCheckData,
    now_ms: u64,
    max_ping_for_strict_checks_ms: u32,
) -> Vec<CombatFinding> {
    let client_tick = player.client_tick_counter;
    player.click_timestamps_ms.push_back(now_ms);
    while player.click_timestamps_ms.len() > MAX_CLICK_HISTORY {
        player.click_timestamps_ms.pop_front();
    }

    player.click_history.push_back((client_tick, now_ms));
    while player.click_history.len() > MAX_CLICK_HISTORY {
        player.click_history.pop_front();
    }

    // Only track client-tick inter-click gaps when the client tick stream is actually live.
    if player.has_received_movement || client_tick > 0 {
        player.push_click_tick_gap(client_tick);
    }

    check_autoclicker(player, now_ms, max_ping_for_strict_checks_ms)
}

/// Evaluates all 3 independent `AutoClicker` detectors on `player`'s recorded click stream:
/// 1. **Client-Tick CPS & Buffered Wall CPS** (`client_tick_cps > 22` or buffered `wall_cps > 26`
///    via `wall_cps_buffer >= 3.0`, respecting `pause_credit_active` & TCP micro-stalls, zero FP
///    on 16–20 CPS human butterfly clicking).
/// 2. **Sub-millisecond Zero-Variance Bot** (`>= 18` intervals, `20ms <= mean < 150ms`,
///    `std_dev < 1.5ms`, NOT bypassed by spoofed high ping when client-tick gaps are constant).
/// 3. **Zero-Entropy Constant-Tick Bot** (`>= 28` contiguous `click_tick_gaps` with
///    `0.5 <= mean_gap <= 3.0`, `entropy < 0.15 bits` or `>= 95%` identical gaps with `H < 0.25`,
///    closing the 50ms/100ms `near_50_multiple` bypass and immune to ping spoofing).
pub fn check_autoclicker(
    player: &mut PlayerCheckData,
    now_ms: u64,
    max_ping_for_strict_checks_ms: u32,
) -> Vec<CombatFinding> {
    let mut findings = Vec::new();
    let client_tick = player.client_tick_counter;

    // 1. Client-Tick CPS & Buffered Wall-Clock CPS
    let cps_cutoff = now_ms.saturating_sub(1000);
    let wall_cps = player
        .click_timestamps_ms
        .iter()
        .filter(|&&ts| ts > cps_cutoff)
        .count();

    let movement_active = player.has_received_movement
        && player
            .last_move_packet_ms
            .is_some_and(|m| now_ms.saturating_sub(m) <= 250);

    let client_tick_cps = if movement_active {
        let tick_cutoff = client_tick.saturating_sub(20);
        let ts_guard = now_ms.saturating_sub(2000);
        let mut tick_cps = 0usize;
        let mut oldest_click_ts = now_ms;
        for &(t, ts) in &player.click_history {
            if t > tick_cutoff && ts > ts_guard {
                tick_cps += 1;
                oldest_click_ts = oldest_click_ts.min(ts);
            }
        }
        let sparse_1_9_window = player.protocol_version >= 107
            && (now_ms.saturating_sub(oldest_click_ts) > 1150
                || player
                    .move_tick_timestamps_ms
                    .front()
                    .is_some_and(|&front| {
                        let span = now_ms.saturating_sub(front);
                        if player.move_tick_timestamps_ms.len() >= 20 {
                            span > 1150
                        } else {
                            player.move_tick_timestamps_ms.len() >= 2
                                && span > (player.move_tick_timestamps_ms.len() as u64) * 65
                        }
                    }));
        if sparse_1_9_window {
            tick_cps.min(wall_cps)
        } else {
            tick_cps
        }
    } else {
        wall_cps
    };

    let pause_credit_active = player.timer_pause_credit_ms > 0.0
        || (player.timer_pause_credit_expires_ms > 0
            && now_ms <= player.timer_pause_credit_expires_ms);
    let wall_cps_exceeded = !pause_credit_active && wall_cps > 26;

    if player.timer_stall_grace_ticks == 0 && wall_cps_exceeded {
        player.wall_cps_buffer = (player.wall_cps_buffer + 1.0).min(8.0);
    } else if player.wall_cps_buffer > 0.0 {
        player.wall_cps_buffer = (player.wall_cps_buffer - 0.5).max(0.0);
    }

    let wall_cps_triggered = player.timer_stall_grace_ticks == 0
        && wall_cps_exceeded
        && player.wall_cps_buffer >= 3.0;

    if player.timer_stall_grace_ticks == 0 && (client_tick_cps > 22 || wall_cps_triggered) {
        let reported_cps = if wall_cps_triggered {
            client_tick_cps.max(wall_cps)
        } else {
            client_tick_cps
        };
        if wall_cps_triggered && client_tick_cps <= 22 {
            if can_emit_autoclicker_vl(player, now_ms) {
                player.wall_cps_buffer = 1.0;
                player.last_autoclicker_vl_ms = now_ms;
                findings.push(CombatFinding {
                    check: CheckType::AutoClicker,
                    vl: 1.5,
                    detail_en: format!("Excessive click rate CPS={reported_cps}"),
                    detail_zh: format!("点击频率过高 CPS={reported_cps}"),
                    force_cancel: false,
                });
            } else {
                player.wall_cps_buffer = player.wall_cps_buffer.min(3.0);
            }
            return findings;
        }
        player.autoclicker_buffer += 1.0;
        if player.autoclicker_buffer >= 2.0 {
            if can_emit_autoclicker_vl(player, now_ms) {
                player.autoclicker_buffer = 0.0;
                if wall_cps_triggered {
                    player.wall_cps_buffer = 1.0;
                }
                player.last_autoclicker_vl_ms = now_ms;
                findings.push(CombatFinding {
                    check: CheckType::AutoClicker,
                    vl: 1.5,
                    detail_en: format!("Excessive click rate CPS={reported_cps}"),
                    detail_zh: format!("点击频率过高 CPS={reported_cps}"),
                    force_cancel: false,
                });
            } else {
                player.autoclicker_buffer = player.autoclicker_buffer.min(2.0);
            }
        }
        return findings;
    }

    // Precompute contiguous client-tick gap statistics on the stack (used by Detectors #2 and #3).
    let tick_stats = compute_tick_gap_entropy(&player.click_tick_gaps);

    // 2. Sub-millisecond Zero-Variance Bot (immune to spoofed/high ping and single-packet TCP jitter)
    let mut variance_flagged = false;
    let eff_rtt = player.tx_tracker.effective_rtt_ms(player.ping_ms);
    let ping_ok = !player.has_ping_sample || eff_rtt <= max_ping_for_strict_checks_ms;
    let tick_gaps_robotic = tick_stats.total >= 18
        && tick_stats.mean_gap >= 0.5
        && tick_stats.mean_gap <= 3.0
        && tick_stats.dominant_ratio >= 0.90;

    let mut stationary_const_bot: Option<(f64, f64, usize)> = None;

    if player.timer_stall_grace_ticks == 0 {
        let mut intervals_buf = [0.0_f64; MAX_CLICK_HISTORY];
        let mut interval_len = 0usize;
        let mut prev_ts: Option<u64> = None;
        for &ts in player.click_timestamps_ms.iter().rev() {
            if let Some(p) = prev_ts {
                let dt = p.saturating_sub(ts);
                if dt > 500 {
                    break;
                }
                if dt <= 250 && interval_len < MAX_CLICK_HISTORY {
                    intervals_buf[interval_len] = dt as f64;
                    interval_len += 1;
                }
            }
            prev_ts = Some(ts);
        }
        let intervals = &intervals_buf[..interval_len];
        if intervals.len() >= 18 {
            let n = intervals.len() as f64;
            let mean = intervals.iter().sum::<f64>() / n;
            let mut sum_sq = 0.0_f64;
            let mut max1 = 0.0_f64;
            let mut max2 = 0.0_f64;
            for &d in intervals {
                let sq = (d - mean) * (d - mean);
                sum_sq += sq;
                if sq >= max1 {
                    max2 = max1;
                    max1 = sq;
                } else if sq > max2 {
                    max2 = sq;
                }
            }
            let std_dev = (sum_sq / n).sqrt();
            // Trimmed std_dev drops the 2 largest outlier deviations so a single OS/TCP scheduling
            // hiccup (e.g. +6ms/-6ms pair) cannot mask a constant-interval autoclicker, while
            // human clicking (whose trimmed std_dev remains >= 6-15ms) never false-flags.
            let trimmed_std_dev = ((sum_sq - max1 - max2).max(0.0) / (n - 2.0)).sqrt();

            // Stack-sorted robust statistics for >= 20 intervals: trims top-2 AND bottom-2 outliers
            // so injected decoy hiccups (e.g. +/-28ms every 18 clicks) cannot defeat uniform
            // detection, and also detects stationary 1.9+ 1Hz-movement 100ms bots.
            let mut trimmed_4_std_dev = f64::INFINITY;
            let mut within_2_5_ratio = 0.0_f64;
            if interval_len >= 20 {
                let mut sorted_buf = [0.0_f64; MAX_CLICK_HISTORY];
                sorted_buf[..interval_len].copy_from_slice(intervals);
                let sorted = &mut sorted_buf[..interval_len];
                sorted.sort_unstable_by(f64::total_cmp);
                let core = &sorted[2..interval_len - 2];
                let core_n = core.len() as f64;
                let core_mean = core.iter().sum::<f64>() / core_n;
                let core_sum_sq: f64 = core
                    .iter()
                    .map(|&d| {
                        let diff = d - core_mean;
                        diff * diff
                    })
                    .sum();
                trimmed_4_std_dev = (core_sum_sq / core_n).sqrt();
                let median = sorted[interval_len / 2];
                let within_2_5 = sorted
                    .iter()
                    .filter(|&&d| (d - median).abs() <= 2.5)
                    .count();
                within_2_5_ratio = (within_2_5 as f64) / n;

                if player.protocol_version >= 107
                    && player.has_received_movement
                    && tick_stats.mean_gap < 0.5
                    && (60.0..=140.0).contains(&mean)
                    && trimmed_4_std_dev < 1.5
                    && std_dev < 15.0
                {
                    stationary_const_bot = Some((mean, trimmed_4_std_dev, interval_len));
                }
            }

            let mod50 = mean % 50.0;
            let near_50_multiple = mod50 <= 5.0 || mod50 >= 45.0;
            let decoy_outlier_uniform = interval_len >= 20
                && trimmed_4_std_dev < 1.2
                && within_2_5_ratio >= 0.85
                && std_dev < 15.0;

            let uniform_match = if ping_ok || tick_gaps_robotic {
                std_dev < 1.5 || (trimmed_std_dev < 1.5 && std_dev < 4.5) || decoy_outlier_uniform
            } else {
                // High-ping players experience *more* jitter, never < 1.2ms robotic precision.
                std_dev < 1.2 || (trimmed_std_dev < 1.2 && std_dev < 3.0) || decoy_outlier_uniform
            };

            if (20.0..150.0).contains(&mean) && uniform_match && !near_50_multiple {
                variance_flagged = true;
                player.autoclicker_buffer += 1.0;
                if player.autoclicker_buffer >= 2.0 {
                    if can_emit_autoclicker_vl(player, now_ms) {
                        player.autoclicker_buffer = 0.0;
                        player.last_autoclicker_vl_ms = now_ms;
                        findings.push(CombatFinding {
                            check: CheckType::AutoClicker,
                            vl: 1.5,
                            detail_en: format!(
                                "Suspiciously uniform click intervals mean={mean:.1}ms stddev={std_dev:.2}ms"
                            ),
                            detail_zh: format!(
                                "点击间隔过于规律 均值={mean:.1}ms 标准差={std_dev:.2}ms"
                            ),
                            force_cancel: false,
                        });
                    } else {
                        player.autoclicker_buffer = player.autoclicker_buffer.min(2.0);
                    }
                }
            }
        }
    }

    if !variance_flagged {
        player.autoclicker_buffer = (player.autoclicker_buffer - 0.5).max(0.0);
    }

    // 3. Zero-Entropy Constant-Tick Bot (closes BOTH the 50ms/100ms `near_50_multiple` bypass
    //    AND stationary 1.9+ 1Hz-movement 100ms bots where `mean_gap < 0.5`!)
    let zero_entropy_tick_bot = player.timer_stall_grace_ticks == 0
        && tick_stats.total >= MIN_ENTROPY_GAPS
        && (0.5..=3.0).contains(&tick_stats.mean_gap)
        && (tick_stats.entropy_bits < 0.15
            || (tick_stats.dominant_ratio >= 0.95 && tick_stats.entropy_bits < 0.25));
    if player.timer_stall_grace_ticks == 0
        && (zero_entropy_tick_bot || stationary_const_bot.is_some())
    {
        player.click_consistency_buffer += 1.0;
        if player.click_consistency_buffer >= 2.0 {
            if can_emit_autoclicker_vl(player, now_ms) {
                player.click_consistency_buffer = 0.0;
                player.last_autoclicker_vl_ms = now_ms;
                let (detail_en, detail_zh) = if zero_entropy_tick_bot {
                    (
                        format!(
                            "ConstantTickBot: zero-entropy tick gaps H={:.3}bits ratio={:.2} mean_gap={:.2} (n={})",
                            tick_stats.entropy_bits,
                            tick_stats.dominant_ratio,
                            tick_stats.mean_gap,
                            tick_stats.total
                        ),
                        format!(
                            "恒定Tick连点机器人 (ConstantTickBot) 熵={:.3}bit 占比={:.0}% 平均间隔={:.2}tick",
                            tick_stats.entropy_bits,
                            tick_stats.dominant_ratio * 100.0,
                            tick_stats.mean_gap
                        ),
                    )
                } else {
                    let (s_mean, s_trim_std, s_n) =
                        stationary_const_bot.unwrap_or((0.0, 0.0, 0));
                    (
                        format!(
                            "ConstantTickBot: stationary uniform intervals mean={s_mean:.1}ms trimmed_std={s_trim_std:.2}ms (n={s_n})"
                        ),
                        format!(
                            "静止恒定间隔连点机器人 (ConstantTickBot) 均值={s_mean:.1}ms 去极值标准差={s_trim_std:.2}ms"
                        ),
                    )
                };
                findings.push(CombatFinding {
                    check: CheckType::AutoClicker,
                    vl: 2.5,
                    detail_en,
                    detail_zh,
                    force_cancel: false,
                });
            } else {
                player.click_consistency_buffer = player.click_consistency_buffer.min(2.0);
            }
        }
    } else if player.click_consistency_buffer > 0.0
        && (tick_stats.entropy_bits >= 0.25 || tick_stats.mean_gap < 0.5)
    {
        player.click_consistency_buffer = (player.click_consistency_buffer - 0.5).max(0.0);
    }

    findings
}

#[inline]
fn can_emit_autoclicker_vl(player: &PlayerCheckData, now_ms: u64) -> bool {
    player.last_autoclicker_vl_ms == 0
        || now_ms.saturating_sub(player.last_autoclicker_vl_ms) >= AUTOCLICKER_VL_COOLDOWN_MS
}

#[derive(Copy, Clone, Debug, Default)]
struct TickGapEntropyStats {
    total: usize,
    mean_gap: f64,
    entropy_bits: f64,
    dominant_ratio: f64,
}

/// Computes exact Shannon entropy (bits), mean tick gap, and dominant-gap ratio over the most
/// recent contiguous burst in `gaps` (`gap <= 10` ticks) using a stack histogram (zero allocations).
fn compute_tick_gap_entropy(gaps: &std::collections::VecDeque<u16>) -> TickGapEntropyStats {
    let mut counts = [0u32; (MAX_CONTIGUOUS_CLICK_GAP_TICKS as usize) + 1];
    let mut total = 0usize;
    let mut sum_gaps = 0u64;

    for &gap in gaps.iter().rev() {
        if gap > MAX_CONTIGUOUS_CLICK_GAP_TICKS {
            break;
        }
        counts[gap as usize] += 1;
        total += 1;
        sum_gaps += u64::from(gap);
    }

    if total == 0 {
        return TickGapEntropyStats::default();
    }

    let n = total as f64;
    let mut entropy = 0.0_f64;
    let mut max_count = 0u32;
    for &c in &counts {
        if c > 0 {
            if c > max_count {
                max_count = c;
            }
            let p = f64::from(c) / n;
            entropy -= p * p.log2();
        }
    }

    TickGapEntropyStats {
        total,
        mean_gap: (sum_gaps as f64) / n,
        entropy_bits: entropy.max(0.0),
        dominant_ratio: f64::from(max_count) / n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::{ClosureBlockLookup, EmptyBlockLookup};
    use crate::transaction::TxEvent;
    use a05777mc_world::block;
    use std::collections::HashMap;
    use uuid::Uuid;

    fn make_player(loc: Location) -> PlayerCheckData {
        let mut p = PlayerCheckData::new(
            Uuid::nil(),
            "Tester".to_string(),
            "world".to_string(),
            loc,
            GameMode::Survival,
        );
        p.exempt_ticks = 0;
        p
    }

    fn activate_tx_rtt(player: &mut PlayerCheckData, rtt_ms: u64) {
        let id = player.tx_tracker.send_and_record(100, TxEvent::PingMarker);
        let _ = player.tx_tracker.on_pong(id, 100 + rtt_ms, rtt_ms as u32);
    }

    fn map_world(blocks: HashMap<BlockPos, BlockState>) -> impl BlockLookup {
        ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
        })
    }

    // ------------------------------------------------------------------------
    // Zero-False-Positive Tests (Legitimate PvP 1.8.9–26.4.1+)
    // ------------------------------------------------------------------------

    #[test]
    fn legit_2_95_block_melee_zero_fp() {
        let world = EmptyBlockLookup;
        let mut attacker = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut attacker, 30);

        // Victim AABB edge at z = 3.55 -> expanded (+0.10) edge = 3.45 -> dist = 2.95 blocks!
        let victim_loc = Location::new(0.5, 64.0, 3.85, 180.0, 0.0, true);
        let victim_aabb = Aabb::from_player_location(&victim_loc);

        for i in 0..6u64 {
            let now = 1000 + i * 500;
            attacker.client_tick_counter = i * 10;
            on_arm_swing(&mut attacker, now);
            let r = check_reach_and_hitbox(
                &mut attacker,
                &[victim_aabb],
                victim_aabb,
                &world,
                "world",
                now,
            );
            assert!(r.is_empty(), "legit 2.95-block melee flagged Reach/Hitbox: {r:?}");
            let k = check_killaura_attack(
                &mut attacker,
                EntityId(2),
                &[victim_aabb],
                victim_aabb,
                &world,
                "world",
                None,
                now,
                i * 10,
            );
            assert!(k.is_empty(), "legit 2.95-block melee flagged KillAura: {k:?}");
        }
    }

    #[test]
    fn legit_lag_compensated_prev_before_hit_zero_fp() {
        let world = EmptyBlockLookup;
        let mut attacker = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut victim = make_player(Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true));

        // Victim stood at z=3.0 at t=100, then moved away to z=4.8 at t=600.
        victim.push_position_sample("world", Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true), 100);
        victim.push_position_sample("world", Location::new(0.5, 64.0, 4.8, 180.0, 0.0, true), 600);

        let window_ms = compute_lag_comp_window_ms(
            attacker.tx_tracker.effective_rtt_ms(attacker.ping_ms),
            victim.tx_tracker.effective_rtt_ms(victim.ping_ms),
            500,
        );
        let latest = Aabb::from_player_location(&Location::new(0.5, 64.0, 4.8, 180.0, 0.0, true));
        let aabbs = collect_lag_comp_aabbs(&victim, "world", 650, window_ms, 500, latest);

        let findings = check_reach_and_hitbox(&mut attacker, &aabbs, latest, &world, "world", 650);
        assert!(
            findings.is_empty(),
            "prev_before stationary-then-moved hit must be 0 FP: {findings:?}"
        );
    }

    #[test]
    fn legit_16_cps_butterfly_clicking_zero_fp() {
        let mut player = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        player.has_received_movement = true;

        // Pattern [2, 0, 1, 0, 1] clicks per 5 ticks (250ms) = 16 CPS over 10 cycles (40 clicks!)
        let pattern = [2usize, 0, 1, 0, 1];
        let mut now_ms = 1_000u64;
        for cycle in 0..10u64 {
            for &clicks_in_tick in &pattern {
                player.client_tick_counter += 1;
                player.last_move_packet_ms = Some(now_ms);
                for c in 0..clicks_in_tick {
                    let ts = now_ms + (c as u64) * 3;
                    let findings = record_click_and_check(&mut player, ts, 250);
                    assert!(
                        findings.is_empty(),
                        "16 CPS butterfly clicking false-flagged at cycle={cycle}: {findings:?}"
                    );
                }
                now_ms += if cycle % 2 == 0 { 50 } else { 52 };
            }
        }
        let stats = compute_tick_gap_entropy(&player.click_tick_gaps);
        assert!(
            stats.entropy_bits >= 0.85,
            "human butterfly click entropy should be high (>= 0.85 bits), got {:.3}",
            stats.entropy_bits
        );
    }

    #[test]
    fn legit_90_deg_flick_and_steady_hits_plus_post_look_refund_zero_fp() {
        let world = EmptyBlockLookup;
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true));
        p.has_received_movement = true;

        // 1. Single 90° turn onto target center + 4 steady hits -> 0 Snap FP
        p.prev_tick_angles = Some((-90.0, 0.0, 950));
        p.location = Location::new(0.5, 64.0, 0.5, 0.0, 19.8, true);
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        for i in 0..4u64 {
            let now = 1000 + i * 55;
            p.client_tick_counter = i + 1;
            let k = check_killaura_attack(
                &mut p,
                EntityId(10),
                &[victim],
                victim,
                &world,
                "world",
                None,
                now,
                i + 1,
            );
            assert!(
                k.is_empty(),
                "steady click #{i} after single 90° turn false-flagged: {k:?}"
            );
        }

        // 2. Genuine one-time 1.8.9 attack-before-look 180° flick refunded by post-look within 75ms,
        //    followed by steady hits facing the opponent -> 0 FP!
        let now = 3000u64;
        p.client_tick_counter += 1;
        p.location = Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true); // pre-flick look away
        p.prev_tick_angles = Some((180.0, 0.0, now - 50));
        let r = check_reach_and_hitbox(&mut p, &[victim], victim, &world, "world", now);
        let k = check_killaura_attack(
            &mut p,
            EntityId(10),
            &[victim],
            victim,
            &world,
            "world",
            None,
            now,
            10,
        );
        assert!(r.is_empty() && k.is_empty(), "single pre-flick flagged: {r:?} {k:?}");
        // 15ms later, look packet arrives facing victim!
        let post_loc = Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true);
        let post_f = resolve_pending_attack_look(&mut p, &post_loc, "world", &world, now + 15);
        assert!(post_f.is_empty(), "single legit 180° flick must not flag: {post_f:?}");
        assert_eq!(p.killaura_buffer, 0.0, "post-look should refund hitbox buffer on single flick");
        assert_eq!(p.killaura_fov_buffer, 0.0, "post-look should refund FOV buffer on single flick");
        // Staying facing victim for follow-up hits produces 0 FP
        p.location = post_loc;
        for follow in 1..=3u64 {
            let f_now = now + follow * 100;
            p.client_tick_counter += 2;
            let rf = check_reach_and_hitbox(&mut p, &[victim], victim, &world, "world", f_now);
            let kf = check_killaura_attack(
                &mut p,
                EntityId(10),
                &[victim],
                victim,
                &world,
                "world",
                None,
                f_now,
                10 + follow * 2,
            );
            assert!(rf.is_empty() && kf.is_empty(), "follow-up hit #{follow} flagged: {rf:?} {kf:?}");
        }
    }

    #[test]
    fn legit_vanilla_mouse_gcd_steps_zero_fp() {
        // Test across vanilla sensitivities 0%, 50%, 100%, 150% (including sensitivity change mid-fight!)
        let mut player = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        player.last_attack_ms = 1_000;

        let mut yaw = 0.0_f32;
        let mut pitch = 5.0_f32;
        let pixel_steps: [(i32, i32); 12] = [
            (7, 3),
            (-5, 5),
            (11, -4),
            (-9, 6),
            (4, -7),
            (8, 2),
            (-6, 9),
            (13, -5),
            (-3, 4),
            (6, -8),
            (10, 3),
            (-7, -6),
        ];

        let mut now_ms = 1_050u64;
        for &sens in &[0.0_f64, 0.5_f64, 1.0_f64, 1.5_f64] {
            let f = sens * 0.6 + 0.2;
            let quantum = f * f * f * 1.2;
            for &(dx_px, dy_px) in &pixel_steps {
                let prev_yaw = yaw;
                let prev_pitch = pitch;
                yaw += (f64::from(dx_px) * quantum) as f32;
                pitch = (f64::from(pitch) + f64::from(dy_px) * quantum).clamp(-89.0, 89.0) as f32;
                let findings =
                    analyze_rotation_packet(&mut player, prev_yaw, prev_pitch, yaw, pitch, now_ms);
                assert!(
                    findings.is_empty(),
                    "legit mouse sens={sens} (q={quantum:.5}) false-flagged: {findings:?}"
                );
                now_ms += 50;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Cheat Detection Tests (Every Audit Bypass Closed!)
    // ------------------------------------------------------------------------

    #[test]
    fn catches_3_25_block_reach_and_blatant_first_hit_cancel() {
        let world = EmptyBlockLookup;
        let mut cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut cheater, 30);
        // Even with spoofed 500ms KeepAlive ping, tx_tracker keeps cap tight at 3.05!
        cheater.ping_ms = 500;
        cheater.has_ping_sample = true;

        // Victim AABB edge at z = 3.85 -> expanded (+0.10) edge = 3.75 -> dist = 3.25 blocks!
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 4.15, 180.0, 0.0, true));
        let h1 = check_reach_and_hitbox(&mut cheater, &[victim], victim, &world, "world", 1000);
        let h2 = check_reach_and_hitbox(&mut cheater, &[victim], victim, &world, "world", 1500);
        assert!(
            h1.iter().chain(h2.iter()).any(|f| f.check == CheckType::Reach),
            "3.25-block Reach must be caught: h1={h1:?} h2={h2:?}"
        );

        // 10-block blatant first-hit melee MUST cancel immediately on Hit #1!
        let mut blatant = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let far_victim =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 10.5, 180.0, 0.0, true));
        let f = check_reach_and_hitbox(&mut blatant, &[far_victim], far_victim, &world, "world", 1000);
        assert!(
            f.iter()
                .any(|x| x.check == CheckType::Reach && x.force_cancel && x.vl >= 4.0),
            "10-block melee must force_cancel on hit #1: {f:?}"
        );
    }

    #[test]
    fn catches_hitbox_expansion_aiming_20_deg_beside_victim() {
        let world = EmptyBlockLookup;
        // Victim straight ahead at (0.5, 64.0, 3.0) (2.5 blocks away); attacker aims 20° to the side!
        let mut cheater = make_player(Location::new(0.5, 64.0, 0.5, 20.0, 0.0, true));
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true));

        let h1 = check_reach_and_hitbox(&mut cheater, &[victim], victim, &world, "world", 1000);
        assert!(h1.is_empty(), "first miss should buffer with pending post-look");
        let h2 = check_reach_and_hitbox(&mut cheater, &[victim], victim, &world, "world", 1500);
        assert!(
            h2.iter()
                .any(|f| f.check == CheckType::Reach && f.detail_en.contains("Hitbox")),
            "persistent 20° Hitbox expansion miss must flag Reach(Hitbox): {h2:?}"
        );
    }

    #[test]
    fn catches_bad_gcd_float_aimbot_and_constant_linear_aimbot() {
        // 1. Bad-GCD non-quantized float aimbot smoother (18 ticks in combat)
        let mut gcd_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        gcd_bot.last_attack_ms = 1_000;
        let raw_dpitches = [
            0.731_429_f32,
            1.192_847,
            0.518_391,
            0.847_213,
            1.319_482,
            0.629_174,
            0.913_652,
            1.074_289,
            0.483_917,
            0.791_263,
            1.142_857,
            0.618_034,
            std::f32::consts::SQRT_2,
            0.866_025,
            1.271_828,
            0.583_216,
            0.931_416,
            1.087_654,
        ];
        let mut pitch = -15.0_f32;
        let mut yaw = 0.0_f32;
        let mut gcd_flagged = false;
        for (idx, &dp) in raw_dpitches.iter().enumerate() {
            let prev_y = yaw;
            let prev_p = pitch;
            yaw += 1.7 + (idx as f32) * 0.13;
            pitch += dp;
            let f = analyze_rotation_packet(
                &mut gcd_bot,
                prev_y,
                prev_p,
                yaw,
                pitch,
                1_050 + (idx as u64) * 50,
            );
            if f.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("Aim-GCD"))
            {
                gcd_flagged = true;
            }
        }
        assert!(gcd_flagged, "non-quantized float aimbot must trigger Aim-GCD");

        // 2. Constant linear aimbot
        let mut lin_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        lin_bot.last_attack_ms = 2_000;
        let mut y = 0.0_f32;
        let mut p = 0.0_f32;
        let mut lin_flagged = false;
        for i in 0..8u64 {
            let py = y;
            let pp = p;
            y += 3.25;
            p += 1.15;
            let f = analyze_rotation_packet(&mut lin_bot, py, pp, y, p, 2_050 + i * 50);
            if f.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("Aim-Constant"))
            {
                lin_flagged = true;
            }
        }
        assert!(lin_flagged, "constant linear aimbot must trigger Aim-Constant");
    }

    #[test]
    fn catches_backwards_killaura_and_multiaura_at_spoofed_400ms_ping() {
        let world = EmptyBlockLookup;

        // 1. Backwards KillAura (160° away)
        let mut back = make_player(Location::new(0.5, 64.0, 0.5, 160.0, 0.0, true));
        back.has_received_movement = true;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        let _ = check_killaura_attack(&mut back, EntityId(1), &[victim], victim, &world, "world", None, 1000, 1);
        let f2 = check_killaura_attack(&mut back, EntityId(1), &[victim], victim, &world, "world", None, 1200, 5);
        assert!(
            f2.iter().any(|x| x.check == CheckType::KillAura && x.force_cancel),
            "backwards KillAura must flag & cancel on 2nd hit: {f2:?}"
        );

        // 2. MultiAura at spoofed 400ms ping MUST STILL FLAG with "多个目标"
        let mut ma = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        ma.has_received_movement = true;
        ma.ping_ms = 400;
        ma.has_ping_sample = true;
        let vic_a = Aabb::from_player_location(&Location::new(-1.0, 64.0, 2.5, 180.0, 0.0, true));
        let vic_b = Aabb::from_player_location(&Location::new(2.0, 64.0, 2.5, 180.0, 0.0, true));

        let mut ma_finding = None;
        for round in 0..3u64 {
            ma.client_tick_counter = round + 1;
            ma.attacks_this_client_tick.clear();
            let base = 2_000 + round * 100;
            let _ = check_killaura_attack(
                &mut ma,
                EntityId(10),
                &[vic_a],
                vic_a,
                &world,
                "world",
                None,
                base,
                round + 1,
            );
            let f = check_killaura_attack(
                &mut ma,
                EntityId(11),
                &[vic_b],
                vic_b,
                &world,
                "world",
                None,
                base + 5,
                round + 1,
            );
            if let Some(hit) = f.into_iter().find(|x| x.check == CheckType::KillAura) {
                ma_finding = Some(hit);
            }
        }
        let ma_hit = ma_finding.expect("MultiAura at 400ms ping must flag KillAura");
        assert!(
            ma_hit.detail_zh.contains("多个目标"),
            "MultiAura detail_zh must contain '多个目标', got: {}",
            ma_hit.detail_zh
        );
    }

    #[test]
    fn catches_wall_attack_through_closed_door_stone_wall_and_inside_block() {
        // 1. Attack through closed wooden door at (0, 64, 1) + (0, 65, 1) (closed North/-Z edge)
        let mut door_map = HashMap::new();
        door_map.insert(BlockPos::new(0, 64, 1), BlockState::new(block::WOODEN_DOOR, 1)); // lower: facing North (-Z), closed
        door_map.insert(BlockPos::new(0, 65, 1), BlockState::new(block::WOODEN_DOOR, 8)); // upper
        let door_world = map_world(door_map);

        let mut door_cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let door_victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 1.7, 180.0, 0.0, true));
        let _ = check_killaura_attack(
            &mut door_cheater,
            EntityId(20),
            &[door_victim],
            door_victim,
            &door_world,
            "world",
            None,
            1000,
            1,
        );
        let door_f = check_killaura_attack(
            &mut door_cheater,
            EntityId(20),
            &[door_victim],
            door_victim,
            &door_world,
            "world",
            None,
            1100,
            3,
        );
        assert!(
            door_f
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_zh.contains("墙体")),
            "attack through closed door must flag KillAura with '墙体': {door_f:?}"
        );

        // 2. Attack through solid stone wall (with recent-place grace check!)
        let mut stone_map = HashMap::new();
        for x in -2..=2 {
            for y in 64..=66 {
                stone_map.insert(BlockPos::new(x, y, 2), BlockState::new(block::STONE, 0));
            }
        }
        let stone_world = map_world(stone_map);
        let stone_victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 3.3, 180.0, 0.0, true));

        // 2a. Recently placed wall is exempt (0 FP)
        let mut recent_p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let recent_fn = |pos: BlockPos| pos.z == 2;
        for i in 0..3u64 {
            let f = check_killaura_attack(
                &mut recent_p,
                EntityId(21),
                &[stone_victim],
                stone_victim,
                &stone_world,
                "world",
                Some(&recent_fn),
                2000 + i * 100,
                i + 1,
            );
            assert!(f.is_empty(), "recently placed wall must stay 0 FP: {f:?}");
        }

        // 2b. Solid stone wall without recent placement flags with "墙体"
        let mut wall_cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let _ = check_killaura_attack(
            &mut wall_cheater,
            EntityId(21),
            &[stone_victim],
            stone_victim,
            &stone_world,
            "world",
            None,
            3000,
            1,
        );
        let wall_f = check_killaura_attack(
            &mut wall_cheater,
            EntityId(21),
            &[stone_victim],
            stone_victim,
            &stone_world,
            "world",
            None,
            3100,
            3,
        );
        assert!(
            wall_f
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_zh.contains("墙体")),
            "attack through stone wall must flag KillAura with '墙体': {wall_f:?}"
        );

        // 3. Inside-block attacker (closes legacy `eyes.is_empty()` bypass!)
        let mut inside_map = HashMap::new();
        inside_map.insert(BlockPos::new(0, 65, 0), BlockState::new(block::STONE, 0));
        let inside_world = map_world(inside_map);
        let mut inside_cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let target = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        let _ = check_killaura_attack(
            &mut inside_cheater,
            EntityId(22),
            &[target],
            target,
            &inside_world,
            "world",
            None,
            4000,
            1,
        );
        let inside_f = check_killaura_attack(
            &mut inside_cheater,
            EntityId(22),
            &[target],
            target,
            &inside_world,
            "world",
            None,
            4100,
            3,
        );
        assert!(
            inside_f
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_zh.contains("墙体")),
            "attacker with all eyes inside solid block must NOT bypass wall occlusion: {inside_f:?}"
        );
    }

    #[test]
    fn catches_no_swing_and_stays_zero_fp_without_swings() {
        let world = EmptyBlockLookup;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        // 1. Unit tests not forwarding Animation (`last_swing_ms == 0`) -> 0 FP
        let mut no_anim_harness = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 0..5u64 {
            let f = check_killaura_attack(
                &mut no_anim_harness,
                EntityId(30),
                &[victim],
                victim,
                &world,
                "world",
                None,
                1000 + i * 200,
                i + 1,
            );
            assert!(f.is_empty(), "NoSwing must stay 0 FP when last_swing_ms == 0: {f:?}");
        }

        // 2. Server forwarding swings (`last_swing_ms > 0`), cheater stops swinging -> CAUGHT!
        let mut cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        on_arm_swing(&mut cheater, 900);
        cheater.swing_since_last_attack = false;
        let mut flagged = false;
        for i in 0..4u64 {
            let f = check_killaura_attack(
                &mut cheater,
                EntityId(31),
                &[victim],
                victim,
                &world,
                "world",
                None,
                1000 + i * 200,
                i + 1,
            );
            if f.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("NoSwing"))
            {
                flagged = true;
            }
        }
        assert!(flagged, "NoSwing cheater must trigger KillAura(NoSwing)");
    }

    #[test]
    fn catches_26_cps_flood_60ms_zero_variance_and_100ms_constant_tick_bot() {
        // 1. 26+ CPS click flood (via wall CPS & client-tick CPS)
        let mut flood = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        flood.has_received_movement = true;
        let mut flood_flagged = false;
        for i in 0..30u64 {
            let now = 1_000 + i * 32;
            if i % 2 == 0 {
                flood.client_tick_counter += 1;
                flood.last_move_packet_ms = Some(now);
            }
            let f = record_click_and_check(&mut flood, now, 250);
            if f.iter().any(|x| x.check == CheckType::AutoClicker) {
                flood_flagged = true;
            }
        }
        assert!(flood_flagged, "26+ CPS flood must flag AutoClicker");

        // 2. 60ms zero-variance non-50ms bot
        let mut bot60 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut bot60_flagged = false;
        for i in 0..24u64 {
            let f = record_click_and_check(&mut bot60, 2_000 + i * 60, 250);
            if f.iter().any(|x| x.check == CheckType::AutoClicker) {
                bot60_flagged = true;
            }
        }
        assert!(bot60_flagged, "60ms zero-variance bot must flag AutoClicker");

        // 3. 100ms constant-tick robotic autoclicker ([2, 2, 2, ...] at spoofed 400ms ping!)
        //    Closes the old `near_50_multiple` AND `ping > 250ms` bypasses!
        let mut bot100 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        bot100.has_received_movement = true;
        bot100.ping_ms = 400;
        bot100.has_ping_sample = true;
        let mut bot100_flagged = false;
        let mut constant_tick_detected = false;
        for i in 0..34u64 {
            let now = 5_000 + i * 100;
            bot100.client_tick_counter = i * 2 + 1;
            bot100.last_move_packet_ms = Some(now);
            let f = record_click_and_check(&mut bot100, now, 250);
            for x in f {
                if x.check == CheckType::AutoClicker {
                    bot100_flagged = true;
                    if x.detail_en.contains("ConstantTickBot") {
                        constant_tick_detected = true;
                    }
                }
            }
        }
        assert!(
            bot100_flagged && constant_tick_detected,
            "100ms constant-tick robotic autoclicker at 400ms ping must trigger ConstantTickBot"
        );
    }

    #[test]
    fn swing_click_deduplication_and_air_swing_autoclicker() {
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        p.has_received_movement = true;

        // 1. Paired Attack + Swing within 5ms on same tick must NOT double-count 15 CPS as 30 CPS
        let mut now = 1_000u64;
        for i in 0..30u64 {
            p.client_tick_counter = i + 1;
            p.last_move_packet_ms = Some(now);
            if i % 4 != 0 {
                // 15 CPS attack followed immediately by 1.9+ swing animation
                let f1 = record_click_and_check(&mut p, now, 250);
                p.last_attack_ms = now;
                p.last_attack_client_tick = p.client_tick_counter;
                let f2 = record_swing_and_check(&mut p, now + 2, 250);
                assert!(
                    f1.is_empty() && f2.is_empty(),
                    "paired Attack+Swing at 15 CPS false-flagged: {f1:?} {f2:?}"
                );
            }
            now += 50;
        }

        // 2. Pure air-swing 30 CPS autoclicker (Animation without UseEntity) IS caught!
        let mut air_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        air_bot.has_received_movement = true;
        let mut caught = false;
        for i in 0..30u64 {
            let ts = 10_000 + i * 30;
            if i % 2 == 0 {
                air_bot.client_tick_counter += 1;
                air_bot.last_move_packet_ms = Some(ts);
            }
            let f = record_swing_and_check(&mut air_bot, ts, 250);
            if f.iter().any(|x| x.check == CheckType::AutoClicker) {
                caught = true;
            }
        }
        assert!(caught, "air-swing 30 CPS autoclicker must be caught via record_swing_and_check");
    }

    #[test]
    fn catches_snap_aimbot_glass_wall_and_20_cps_constant_tick_bot_with_slab_and_open_door_zero_fp()
    {
        // 1. Repeated head-snap (>55° directly onto target center) MUST flag KillAura Snap
        let empty = EmptyBlockLookup;
        let mut snapper = make_player(Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true));
        snapper.has_received_movement = true;
        let vic = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        let mut snap_flagged = false;
        for round in 0..3u64 {
            let now = 1_000 + round * 100;
            snapper.client_tick_counter = round + 1;
            // Start looking 75° away, then snap directly to exact target center (yaw=0.0, pitch=19.8)
            snapper.prev_tick_angles = Some((-75.0, 0.0, now - 40));
            snapper.location = Location::new(0.5, 64.0, 0.5, 0.0, 19.8, true);
            let f = check_killaura_attack(
                &mut snapper,
                EntityId(70),
                &[vic],
                vic,
                &empty,
                "world",
                None,
                now,
                round + 1,
            );
            if f.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("snap"))
            {
                snap_flagged = true;
            }
        }
        assert!(snap_flagged, "repeated >55° snaps onto target center must trigger KillAura Snap");

        // 2. Open wooden door & bottom stone slab stay 0 FP, while full Glass wall is CAUGHT!
        let mut open_door_map = HashMap::new();
        // Open North-facing wooden door (`meta = 1 | 4 = 5`): panel swings to East/West edge, center clear
        open_door_map.insert(BlockPos::new(0, 64, 1), BlockState::new(block::WOODEN_DOOR, 5));
        open_door_map.insert(BlockPos::new(0, 65, 1), BlockState::new(block::WOODEN_DOOR, 8));
        let open_door_world = map_world(open_door_map);
        let mut p_open = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let close_vic = Aabb::from_player_location(&Location::new(0.5, 64.0, 1.8, 180.0, 0.0, true));
        for i in 0..3u64 {
            let f = check_killaura_attack(
                &mut p_open,
                EntityId(71),
                &[close_vic],
                close_vic,
                &open_door_world,
                "world",
                None,
                2_000 + i * 100,
                i + 1,
            );
            assert!(f.is_empty(), "attacking through open doorway must be 0 FP: {f:?}");
        }

        let mut slab_map = HashMap::new();
        slab_map.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE_SLAB, 0)); // bottom slab [64.0..64.5]
        let slab_world = map_world(slab_map);
        let mut p_slab = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 0..3u64 {
            let f = check_killaura_attack(
                &mut p_slab,
                EntityId(72),
                &[vic],
                vic,
                &slab_world,
                "world",
                None,
                3_000 + i * 100,
                i + 1,
            );
            assert!(f.is_empty(), "attacking over a bottom slab must be 0 FP: {f:?}");
        }

        let mut glass_map = HashMap::new();
        for x in -2..=2 {
            for y in 64..=66 {
                glass_map.insert(BlockPos::new(x, y, 1), BlockState::new(block::GLASS, 0));
            }
        }
        let glass_world = map_world(glass_map);
        let mut p_glass = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let _ = check_killaura_attack(&mut p_glass, EntityId(73), &[vic], vic, &glass_world, "world", None, 4000, 1);
        let f_glass = check_killaura_attack(&mut p_glass, EntityId(73), &[vic], vic, &glass_world, "world", None, 4100, 3);
        assert!(
            f_glass
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_zh.contains("墙体")),
            "attack through solid glass wall must flag KillAura with '墙体': {f_glass:?}"
        );

        // 3. 20 CPS robotic constant-tick bot (`[1, 1, 1, ...]`, 50ms interval) -> ConstantTickBot!
        let mut bot20 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        bot20.has_received_movement = true;
        let mut caught_20 = false;
        for i in 0..34u64 {
            let now = 6_000 + i * 50;
            bot20.client_tick_counter = i + 1;
            bot20.last_move_packet_ms = Some(now);
            let f = record_click_and_check(&mut bot20, now, 250);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("ConstantTickBot"))
            {
                caught_20 = true;
            }
        }
        assert!(caught_20, "20 CPS constant-tick bot ([1, 1, 1, ...]) must trigger ConstantTickBot");

        // 4. Backtrack denial: moving victim with tx_tracker RTT=30ms cannot be hit from 450ms ago!
        let mut bt_attacker = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut bt_attacker, 30);
        bt_attacker.ping_ms = 500; // spoofed KeepAlive ping!
        bt_attacker.has_ping_sample = true;

        let mut moving_vic = make_player(Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        for step in 0..12u64 {
            let z = 2.5 + (step as f64) * 0.30; // moves from z=2.5 to z=5.8 over 550ms
            moving_vic.push_position_sample(
                "world",
                Location::new(0.5, 64.0, z, 180.0, 0.0, true),
                1000 + step * 50,
            );
        }
        let win = compute_lag_comp_window_ms(
            bt_attacker.tx_tracker.effective_rtt_ms(bt_attacker.ping_ms),
            0,
            500,
        );
        assert_eq!(win, 230, "tx_tracker RTT=30ms must cap lag-comp window at 230ms despite 500ms spoofed ping");
        let latest_far = Aabb::from_player_location(&Location::new(0.5, 64.0, 5.8, 180.0, 0.0, true));
        let hist = collect_lag_comp_aabbs(&moving_vic, "world", 1550, win, 500, latest_far);
        // Oldest valid sample is at t=1300 (prev_before min_ts=1320) -> z = 4.3 -> dist = 3.40 > 3.05!
        let bt1 = check_reach_and_hitbox(&mut bt_attacker, &hist, latest_far, &empty, "world", 1550);
        let bt2 = check_reach_and_hitbox(&mut bt_attacker, &hist, latest_far, &empty, "world", 1550);
        assert!(
            bt1.iter().chain(bt2.iter()).any(|x| x.check == CheckType::Reach),
            "ping-spoofed backtrack beyond tx-RTT window must flag Reach: bt1={bt1:?} bt2={bt2:?}"
        );
    }

    #[test]
    fn attacks_this_client_tick_capped_at_16_and_fresh_login_no_swing_caught() {
        let world = EmptyBlockLookup;
        // 1. Same-tick entity flood caps `attacks_this_client_tick` at 16 entries (O(1) bounded).
        let mut flood = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        flood.has_received_movement = true;
        flood.client_tick_counter = 10;
        for id in 1..=30i32 {
            let vic = Aabb::from_player_location(&Location::new(
                0.5 + (id as f64) * 0.01,
                64.0,
                2.0,
                180.0,
                0.0,
                true,
            ));
            let _ = check_killaura_attack(
                &mut flood,
                EntityId(id),
                &[vic],
                vic,
                &world,
                "world",
                None,
                1000,
                10,
            );
        }
        assert_eq!(
            flood.attacks_this_client_tick.len(),
            MAX_ATTACKS_PER_CLIENT_TICK,
            "attacks_this_client_tick must be capped at 16"
        );

        // 2. Fresh-login NoSwing (`last_swing_ms == 0` on active tx session): 5 hits -> 0 FP, 6th -> FLAGS!
        let mut fresh = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut fresh, 25);
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        for i in 0..5u64 {
            let f = check_killaura_attack(
                &mut fresh,
                EntityId(40),
                &[victim],
                victim,
                &world,
                "world",
                None,
                2000 + i * 120,
                i + 1,
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("NoSwing")),
                "<=5 fresh-login attacks without Animation must stay 0 FP: {f:?}"
            );
        }
        let f6 = check_killaura_attack(
            &mut fresh,
            EntityId(40),
            &[victim],
            victim,
            &world,
            "world",
            None,
            2600,
            6,
        );
        assert!(
            f6.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("NoSwing")),
            "6th fresh-login attack with zero Animation packets must flag NoSwing: {f6:?}"
        );
    }

    #[test]
    fn silent_snap_back_head_level_and_3_5_deg_offset_caught_with_legit_flick_zero_fp() {
        let world = EmptyBlockLookup;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        // 1. Head-level Silent-Aim: 180° -> 0° (pitch=0°) -> Attack -> 180° next tick -> SilentSnapBack!
        let mut head_silent = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        head_silent.has_received_movement = true;
        head_silent.client_tick_counter = 20;
        head_silent.prev_tick_angles = Some((180.0, 0.0, 1000));
        let _ = check_killaura_attack(
            &mut head_silent,
            EntityId(50),
            &[victim],
            victim,
            &world,
            "world",
            None,
            1050,
            20,
        );
        assert_eq!(head_silent.recent_attack_snap_tick, 20);
        head_silent.client_tick_counter = 21;
        let f_back = analyze_rotation_packet(&mut head_silent, 0.0, 0.0, 180.0, 0.0, 1100);
        assert!(
            f_back
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("SilentSnapBack")),
            "head-level 180->0->Attack->180 must flag SilentSnapBack: {f_back:?}"
        );

        // 2. 3.5°-offset Silent-Aim snap-back: 180° -> 3.5° (pitch=0°) -> Attack -> 180° -> SilentSnapBack!
        let mut off_silent = make_player(Location::new(0.5, 64.0, 0.5, 3.5, 0.0, true));
        off_silent.has_received_movement = true;
        off_silent.client_tick_counter = 30;
        off_silent.prev_tick_angles = Some((180.0, 0.0, 2000));
        let _ = check_killaura_attack(
            &mut off_silent,
            EntityId(51),
            &[victim],
            victim,
            &world,
            "world",
            None,
            2050,
            30,
        );
        off_silent.client_tick_counter = 31;
        let f_off = analyze_rotation_packet(&mut off_silent, 3.5, 0.0, 180.0, 0.0, 2100);
        assert!(
            f_off
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("SilentSnapBack")),
            "3.5°-offset Silent-Aim snap-back must flag SilentSnapBack: {f_off:?}"
        );

        // 3. Legitimate 180° flick that STAYS facing the opponent -> 0 SilentSnapBack FP!
        let mut legit = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        legit.has_received_movement = true;
        legit.client_tick_counter = 40;
        legit.prev_tick_angles = Some((180.0, 0.0, 3000));
        let _ = check_killaura_attack(
            &mut legit,
            EntityId(52),
            &[victim],
            victim,
            &world,
            "world",
            None,
            3050,
            40,
        );
        for step in 1..=5u64 {
            legit.client_tick_counter = 40 + step;
            let f = analyze_rotation_packet(
                &mut legit,
                (step as f32) * 2.0,
                0.0,
                (step as f32) * 2.0 + 3.0,
                1.0,
                3050 + step * 50,
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("SilentSnapBack")),
                "legit flick staying on target must never flag SilentSnapBack: {f:?}"
            );
        }
    }

    #[test]
    fn aim_constant_catches_boundary_dual_axis_and_single_axis_yaw() {
        // 1. Exact boundary dual-axis (+1.5° yaw, +0.5° pitch per tick) -> CAUGHT!
        let mut dual = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        dual.last_attack_ms = 1000;
        let mut yaw = 0.0_f32;
        let mut pitch = 0.0_f32;
        let mut dual_flagged = false;
        for i in 0..10u64 {
            let ny = yaw + 1.5;
            let np = pitch + 0.5;
            let f = analyze_rotation_packet(&mut dual, yaw, pitch, ny, np, 1050 + i * 50);
            if f.iter().any(|x| x.detail_en.contains("Aim-Constant")) {
                dual_flagged = true;
                break;
            }
            yaw = ny;
            pitch = np;
        }
        assert!(dual_flagged, "exact +1.5°/+0.5° dual-axis constant aim must flag Aim-Constant");

        // 2. Single-axis constant yaw (+1.5°/tick, dpitch=0.0) in combat -> CAUGHT by tick 13!
        let mut single = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        single.last_attack_ms = 2000;
        let mut syaw = 0.0_f32;
        let mut single_flagged = false;
        for i in 0..16u64 {
            let ny = syaw + 1.5;
            let f = analyze_rotation_packet(&mut single, syaw, 0.0, ny, 0.0, 2050 + i * 50);
            if f.iter().any(|x| x.detail_en.contains("Aim-Constant")) {
                single_flagged = true;
                break;
            }
            syaw = ny;
        }
        assert!(single_flagged, "single-axis +1.5°/tick constant yaw in combat must flag Aim-Constant");
    }

    #[test]
    fn autoclicker_catches_stationary_1_9_100ms_and_15_cps_decoy_outlier() {
        // 1. Stationary 1.9+ 100ms bot (1Hz movement -> mean_gap ~0.1 < 0.5, near_50_multiple=true) -> CAUGHT!
        let mut stat100 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        stat100.protocol_version = 769;
        stat100.has_received_movement = true;
        let mut t = 1_000u64;
        let mut stat_caught = false;
        for i in 0..28u64 {
            if i % 10 == 0 {
                stat100.client_tick_counter += 1;
                stat100.last_move_packet_ms = Some(t);
            }
            let f = record_click_and_check(&mut stat100, t, 250);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("ConstantTickBot"))
            {
                stat_caught = true;
                break;
            }
            t += 100;
        }
        assert!(
            stat_caught,
            "stationary 1.9+ 100ms bot (mean_gap < 0.5) must trigger ConstantTickBot"
        );

        // 2. 15 CPS (67ms) bot injecting +/-28ms decoy outliers every 18 clicks -> CAUGHT!
        let mut decoy = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        decoy.has_received_movement = true;
        let mut dt_acc = 5_000u64;
        let mut decoy_caught = false;
        for i in 0..38u64 {
            decoy.client_tick_counter = (dt_acc - 5_000) / 50 + 1;
            decoy.last_move_packet_ms = Some(dt_acc);
            let f = record_click_and_check(&mut decoy, dt_acc, 250);
            if f.iter().any(|x| x.check == CheckType::AutoClicker) {
                decoy_caught = true;
                break;
            }
            let step = if i % 18 == 8 {
                95
            } else if i % 18 == 9 {
                39
            } else {
                67
            };
            dt_acc += step;
        }
        assert!(
            decoy_caught,
            "15 CPS 67ms bot with +/-28ms decoy outliers must trigger AutoClicker"
        );
    }

    #[test]
    fn reach_1_9_plus_3_10_hitbox_14_deg_and_immediate_force_cancel_with_1_15_reset() {
        let world = EmptyBlockLookup;

        // 1. 1.9+ (`protocol = 774`) 3.10b raw-AABB Reach with active transactions -> CAUGHT + force_cancel!
        let mut p19 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        p19.protocol_version = 774;
        activate_tx_rtt(&mut p19, 25);
        // Victim center at z = 0.5 + 3.10 + 0.30 = 3.90 -> raw AABB min_z = 3.60 -> raw dist = 3.10.
        // With 1.9+ border 0.02: expanded dist = 3.08 > 3.05!
        let vic_310 = Aabb::from_player_location(&Location::new(0.5, 64.0, 3.90, 180.0, 0.0, true));
        let f1 = check_reach_and_hitbox(&mut p19, &[vic_310], vic_310, &world, "world", 1000);
        assert!(f1.is_empty(), "1st borderline 3.10b hit should buffer cleanly");
        let f2 = check_reach_and_hitbox(&mut p19, &[vic_310], vic_310, &world, "world", 1100);
        assert!(
            f2.iter().any(|x| x.check == CheckType::Reach && x.force_cancel),
            "2nd 1.9+ 3.10b Reach hit must flag and force_cancel immediately: {f2:?}"
        );
        assert!(
            (p19.reach_buffer - 1.15).abs() < 1e-6,
            "reach_buffer must reset to 1.15 on flag so next hit catches despite tick decay"
        );
        // Simulate 4 ticks of -0.02/tick engine decay (-0.08 -> 1.07); 3rd hit hits 2.07 >= 1.8!
        p19.reach_buffer -= 0.08;
        let f3 = check_reach_and_hitbox(&mut p19, &[vic_310], vic_310, &world, "world", 1300);
        assert!(
            f3.iter().any(|x| x.check == CheckType::Reach && x.force_cancel),
            "3rd consecutive 3.10b hit must also flag + force_cancel: {f3:?}"
        );

        // 2. Hitbox 14° off-center @ 2.2b with active transactions (slack=0.12) -> CAUGHT + force_cancel!
        let mut hb = make_player(Location::new(0.5, 64.0, 0.5, 14.0, 0.0, true));
        hb.protocol_version = 774;
        activate_tx_rtt(&mut hb, 25);
        let vic_22 = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.7, 180.0, 0.0, true));
        let h1 = check_reach_and_hitbox(&mut hb, &[vic_22], vic_22, &world, "world", 2000);
        assert!(h1.is_empty(), "1st Hitbox miss buffers for 1-tick post-look refund");
        hb.killaura_buffer -= 0.08;
        let h2 = check_reach_and_hitbox(&mut hb, &[vic_22], vic_22, &world, "world", 2200);
        assert!(
            h2.iter()
                .any(|x| x.check == CheckType::Reach && x.detail_en.contains("Hitbox") && x.force_cancel),
            "14° off-center @ 2.2b Hitbox must flag and force_cancel on hit #2: {h2:?}"
        );

        // 3. KillAura(Wall) sets force_cancel=true and resets buffer to 1.15 on flag.
        let mut wall_map = HashMap::new();
        for x in -1..=1 {
            for y in 64..=66 {
                wall_map.insert(BlockPos::new(x, y, 1), BlockState::new(block::STONE, 0));
            }
        }
        let wall_world = map_world(wall_map);
        let mut w = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let _ = check_killaura_attack(&mut w, EntityId(60), &[vic_22], vic_22, &wall_world, "world", None, 3000, 1);
        w.killaura_wall_buffer -= 0.02;
        let wf2 = check_killaura_attack(&mut w, EntityId(60), &[vic_22], vic_22, &wall_world, "world", None, 3100, 3);
        assert!(
            wf2.iter().any(|x| x.check == CheckType::KillAura && x.force_cancel),
            "KillAura(Wall) hit #2 must flag + force_cancel immediately: {wf2:?}"
        );
        assert!((w.killaura_wall_buffer - 1.15).abs() < 1e-6);
    }

    // ------------------------------------------------------------------------
    // Real-Client Combat False-Positive Regression Suite (C1/C4/C5/C7/H1-H9/M1/M3)
    // ------------------------------------------------------------------------

    #[test]
    fn real_high_fps_f32_mouse_simulation_zero_aim_gcd_fp() {
        // Deterministic LCG for reproducible multi-frame pixel streams (zero external deps).
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_i32 = |lo: i32, hi: i32| -> i32 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            let span = (hi - lo + 1) as u64;
            lo + ((seed >> 33) % span) as i32
        };

        // 1. Test 240 FPS (12 frames/tick) and 500 FPS (25 frames/tick) multi-frame `f32`
        //    accumulation across MC sensitivities 10%, 50% (0.15°), 73%, 100%, 150%, 200%
        //    (covering both internal `s` and MC UI `pct/200` conventions, and both 1.8.9 & 1.13+
        //    `Entity.turn` float math).
        let sens_cases: &[(&str, f64)] = &[
            ("10%-ui", 0.05),
            ("10%-raw", 0.10),
            ("50%-default-0.15deg", 0.50),
            ("73%-ui", 0.365),
            ("73%-raw", 0.73),
            ("100%-raw", 1.00),
            ("150%-ui", 0.75),
            ("150%-custom", 1.50),
            ("200%-ui", 1.00),
        ];

        for &(label, sens) in sens_cases {
            for &(frames_per_tick, modern_entity_turn) in &[(12usize, false), (25usize, true)] {
                let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
                p.has_received_movement = true;
                let mut yaw: f32 = 180.0; // non-zero yaw for realistic `f32` ULP noise!
                let mut pitch: f32 = 12.0;

                for tick in 0..100u64 {
                    let now = 1_000 + tick * 50;
                    p.client_tick_counter = tick + 1;
                    p.last_attack_ms = now; // continuously in active combat!
                    let prev_yaw = yaw;
                    let prev_pitch = pitch;

                    for _frame in 0..frames_per_tick {
                        let dx_px = next_i32(-3, 4);
                        let dy_px = next_i32(-2, 2);
                        if modern_entity_turn {
                            // Vanilla 1.13+ MouseHandler.turnPlayer + Entity.turn
                            let d = sens * 0.6 + 0.2;
                            let e = d * d * d * 8.0;
                            let g = (f64::from(dx_px) * e) as f32 * 0.15_f32;
                            let f = (f64::from(dy_px) * e) as f32 * 0.15_f32;
                            yaw += g;
                            pitch = (pitch + f).clamp(-80.0, 80.0);
                        } else {
                            // Vanilla 1.8.9 EntityRenderer + Entity.setAngles
                            let f = (sens as f32) * 0.6_f32 + 0.2_f32;
                            let f1 = f * f * f * 8.0_f32;
                            let f2 = (dx_px as f32) * f1;
                            let f3 = (dy_px as f32) * f1;
                            yaw = (f64::from(yaw) + f64::from(f2) * 0.15_f64) as f32;
                            pitch = ((f64::from(pitch) - f64::from(f3) * 0.15_f64) as f32)
                                .clamp(-80.0, 80.0);
                        }
                    }

                    let findings =
                        analyze_rotation_packet(&mut p, prev_yaw, prev_pitch, yaw, pitch, now);
                    assert!(
                        findings.iter().all(|x| !x.detail_en.contains("Aim-GCD")),
                        "real client {label} ({frames_per_tick}f/tick modern={modern_entity_turn}) false-flagged Aim-GCD at tick={tick}: {findings:?}"
                    );
                }
            }
        }

        // 2. Exact real-user 50% sensitivity (0.15°) kick trace deltas:
        //    5.7000 (38px), 4.0500 (27px), 15.4500 (103px), 1.2000 (8px), 0.3000 (2px), 19.2000 (128px)
        //    accumulated across 20 frames/tick (400 FPS) in f32 at yaw=215°!
        let mut user = make_player(Location::new(0.5, 64.0, 0.5, 215.0, 5.0, true));
        user.has_received_movement = true;
        let exact_px_deltas: [i32; 6] = [38, 27, 103, 8, 2, 128];
        let mut uyaw: f32 = 215.0;
        let mut upitch: f32 = 5.0;
        for cycle in 0..8usize {
            for (idx, &total_px) in exact_px_deltas.iter().enumerate() {
                let tick = (cycle * exact_px_deltas.len() + idx) as u64 + 1;
                let now = 2_000 + tick * 50;
                user.client_tick_counter = tick;
                user.last_attack_ms = now;
                let py = uyaw;
                let pp = upitch;
                let sign = if (cycle + idx) % 2 == 0 { 1 } else { -1 };
                // Split `total_px` across 20 render frames using exact 1.13+ `Entity.turn` `0.15F`
                let base_per_frame = total_px / 20;
                let rem = total_px % 20;
                for frame in 0..20 {
                    let step_px = base_per_frame + i32::from(frame < rem);
                    let d_deg = (f64::from(step_px * sign)) as f32 * 0.15_f32;
                    uyaw += d_deg;
                    if total_px <= 38 {
                        upitch = (upitch + d_deg).clamp(-75.0, 75.0);
                    }
                }
                let f = analyze_rotation_packet(&mut user, py, pp, uyaw, upitch, now);
                assert!(
                    f.iter().all(|x| !x.detail_en.contains("Aim-GCD")),
                    "exact 0.15° user trace delta px={total_px} false-flagged Aim-GCD: {f:?}"
                );
            }
        }
        assert_eq!(user.bad_gcd_buffer, 0.0, "clean 0.15° trace must end with 0 bad_gcd_buffer");

        // 3. Out-of-combat non-quantized deltas NEVER pre-charge `bad_gcd_buffer`, and
        //    cinematic / Optifine zoom smooth exponential decay stays 0 FP in combat!
        let mut ooc = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut py = 0.0_f32;
        let mut pp = 0.0_f32;
        for i in 0..20u64 {
            let ny = py + 1.137_192 + (i as f32) * 0.071;
            let np = pp + 0.618_034 + ((i % 3) as f32) * 0.213;
            let f = analyze_rotation_packet(&mut ooc, py, pp, ny, np, 10_000 + i * 50);
            assert!(f.is_empty(), "out-of-combat rotation must never flag: {f:?}");
            assert_eq!(ooc.bad_gcd_buffer, 0.0, "bad_gcd_buffer must stay 0.0 out of combat");
            py = ny;
            pp = np;
        }

        let mut zoom = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        zoom.fitted_mouse_q = Some(0.15);
        let mut zy = 0.0_f32;
        let mut zp = 0.0_f32;
        let mut d_step = 2.4_f32;
        for i in 0..16u64 {
            let now = 20_000 + i * 50;
            zoom.last_attack_ms = now;
            let ny = zy + d_step;
            let np = zp + d_step * 0.7;
            let f = analyze_rotation_packet(&mut zoom, zy, zp, ny, np, now);
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-GCD")),
                "cinematic/Optifine zoom smooth decay false-flagged Aim-GCD: {f:?}"
            );
            zy = ny;
            zp = np;
            d_step *= 0.82;
        }
    }

    #[test]
    fn catches_irrational_killaura_3d_and_flat_ground_pure_yaw_aim_gcd() {
        // 1. 3D irrational pitch + yaw KillAura aimbot -> MUST flag Aim-GCD
        let mut bot3d = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let irrationals: [f32; 8] = [
            std::f32::consts::SQRT_2,
            0.732_051,
            1.637_034,
            0.913_652,
            1.271_828,
            0.583_215,
            std::f32::consts::FRAC_PI_3,
            0.847_214,
        ];
        let mut y = 0.0_f32;
        let mut p = -10.0_f32;
        let mut flagged_3d = false;
        for i in 0..22usize {
            let now = 1_000 + (i as u64) * 50;
            bot3d.last_attack_ms = now;
            let ny = y + irrationals[(i + 3) % irrationals.len()] * 1.37;
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let np = p + sign * irrationals[i % irrationals.len()];
            let f = analyze_rotation_packet(&mut bot3d, y, p, ny, np, now);
            if f.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("Aim-GCD"))
            {
                flagged_3d = true;
                break;
            }
            y = ny;
            p = np;
        }
        assert!(flagged_3d, "3D irrational pitch+yaw KillAura must flag Aim-GCD");

        // 2. Flat-ground PURE-YAW irrational KillAura (`dpitch == 0.0`, `fitted_mouse_q == None`) -> MUST flag!
        let mut bot_yaw = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(bot_yaw.fitted_mouse_q.is_none());
        let yaw_irrationals: [f32; 10] = [
            2.414_214,
            1.732_051,
            std::f32::consts::PI,
            1.637_034,
            2.731_828,
            1.234_568,
            4.319_482,
            0.917_382,
            2.189_341,
            1.543_211,
        ];
        let mut fy = 0.0_f32;
        let mut flagged_pure_yaw = false;
        for i in 0..24usize {
            let now = 5_000 + (i as u64) * 50;
            bot_yaw.last_attack_ms = now;
            let ny = fy + yaw_irrationals[i % yaw_irrationals.len()] * (1.0 + ((i / 10) as f32) * 0.17);
            let f = analyze_rotation_packet(&mut bot_yaw, fy, 0.0, ny, 0.0, now);
            if f.iter().any(|x| {
                x.check == CheckType::KillAura
                    && x.detail_en.contains("Aim-GCD")
                    && x.detail_en.contains("(yaw)")
            }) {
                flagged_pure_yaw = true;
                break;
            }
            fy = ny;
        }
        assert!(
            flagged_pure_yaw,
            "flat-ground pure-yaw irrational KillAura (dpitch=0, fitted_mouse_q=None) must flag Aim-GCD(yaw)"
        );

        // 3. Calibrated player (`fitted_mouse_q = Some(0.15)`) switching on pure-yaw irrational bot -> MUST flag!
        let mut bot_yaw_cal = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        bot_yaw_cal.fitted_mouse_q = Some(0.15);
        let mut cy = 0.0_f32;
        let mut flagged_cal_yaw = false;
        for i in 0..24usize {
            let now = 8_000 + (i as u64) * 50;
            bot_yaw_cal.last_attack_ms = now;
            let ny = cy + yaw_irrationals[i % yaw_irrationals.len()] * (1.0 + ((i / 10) as f32) * 0.19);
            let f = analyze_rotation_packet(&mut bot_yaw_cal, cy, 0.0, ny, 0.0, now);
            if f.iter().any(|x| {
                x.check == CheckType::KillAura
                    && x.detail_en.contains("Aim-GCD")
                    && x.detail_en.contains("(yaw)")
            }) {
                flagged_cal_yaw = true;
                break;
            }
            cy = ny;
        }
        assert!(
            flagged_cal_yaw,
            "calibrated player toggling pure-yaw irrational KillAura must flag Aim-GCD(yaw)"
        );
    }

    #[test]
    fn pre_move_flick_staying_on_target_and_butterfly_double_click_zero_fp() {
        let world = EmptyBlockLookup;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        // 1. Repeated 1.8.9 `UseEntity`-before-`PosLook` flick-hits (`45°` each, resolving cleanly ON
        //    target within 140ms — exercising the widened 160ms post-look window!) -> 0 SilentLookDesync!
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 45.0, 0.0, true));
        p.has_received_movement = true;
        for flick in 0..6u64 {
            let now = 1_000 + flick * 600;
            let cur_tick = flick * 12 + 1;
            p.client_tick_counter = cur_tick;
            p.location = Location::new(0.5, 64.0, 0.5, 45.0, 0.0, true); // pre-flick heading
            p.prev_tick_angles = Some((45.0, 0.0, now - 50));
            let r = check_reach_and_hitbox(&mut p, &[victim], victim, &world, "world", now);
            let k = check_killaura_attack(
                &mut p,
                EntityId(80),
                &[victim],
                victim,
                &world,
                "world",
                None,
                now,
                cur_tick,
            );
            assert!(r.is_empty() && k.is_empty(), "pre-move flick #{flick} flagged: {r:?} {k:?}");
            // Post-look arrives 120ms later (inside widened 160ms window) cleanly ON target!
            p.client_tick_counter += 1;
            let on_target = Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true);
            let post = resolve_pending_attack_look(&mut p, &on_target, "world", &world, now + 120);
            assert!(
                post.is_empty(),
                "1.8.9 pre-move flick #{flick} resolving cleanly ON target must NEVER flag SilentLookDesync: {post:?}"
            );
            assert_eq!(p.killaura_buffer, 0.0, "Hitbox buffer must refund on clean post-look");
            assert_eq!(p.killaura_fov_buffer, 0.0, "FOV buffer must refund on clean post-look");
            assert_eq!(p.post_look_desync_buffer, 0.0, "post_look_desync_buffer must stay 0 on clean post-look");
        }

        // 2. Same-tick butterfly double-click before `PosLook` (2 attacks 3ms apart on same
        //    `client_tick_counter`): MUST NOT jump 0 -> 2.0 >= 1.8 and false-cancel!
        let mut bf = make_player(Location::new(0.5, 64.0, 0.5, 160.0, 0.0, true));
        bf.has_received_movement = true;
        bf.client_tick_counter = 50;
        bf.prev_tick_angles = Some((160.0, 0.0, 9_950));
        // Click 1 at t=10_000
        let r1 = check_reach_and_hitbox(&mut bf, &[victim], victim, &world, "world", 10_000);
        let k1 = check_killaura_attack(
            &mut bf,
            EntityId(81),
            &[victim],
            victim,
            &world,
            "world",
            None,
            10_000,
            50,
        );
        // Click 2 at t=10_003 (same client_tick_counter = 50, before PosLook!)
        let r2 = check_reach_and_hitbox(&mut bf, &[victim], victim, &world, "world", 10_003);
        let k2 = check_killaura_attack(
            &mut bf,
            EntityId(81),
            &[victim],
            victim,
            &world,
            "world",
            None,
            10_003,
            50,
        );
        assert!(
            r1.is_empty() && k1.is_empty() && r2.is_empty() && k2.is_empty(),
            "same-tick butterfly double-click before PosLook must NOT premature-cancel: r1={r1:?} k1={k1:?} r2={r2:?} k2={k2:?}"
        );
        assert!((bf.killaura_buffer - 1.0).abs() < 1e-6);
        assert!((bf.killaura_fov_buffer - 1.0).abs() < 1e-6);
        // Post-look arrives 20ms later facing target -> refunds both cleanly to 0.0!
        let post_bf = resolve_pending_attack_look(
            &mut bf,
            &Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true),
            "world",
            &world,
            10_020,
        );
        assert!(post_bf.is_empty(), "butterfly post-look refund must be 0 FP: {post_bf:?}");
        assert_eq!(bf.killaura_buffer, 0.0);
        assert_eq!(bf.killaura_fov_buffer, 0.0);

        // 3. True SilentLookDesync (post-look STILL misses target off-angle 3 times) -> CAUGHT!
        let mut desync = make_player(Location::new(0.5, 64.0, 0.5, 160.0, 0.0, true));
        desync.has_received_movement = true;
        let mut desync_flagged = false;
        for round in 0..3u64 {
            let now = 20_000 + round * 200;
            let cur_tick = round * 4 + 1;
            desync.client_tick_counter = cur_tick;
            let _ = check_reach_and_hitbox(&mut desync, &[victim], victim, &world, "world", now);
            let _ = check_killaura_attack(
                &mut desync,
                EntityId(82),
                &[victim],
                victim,
                &world,
                "world",
                None,
                now,
                cur_tick,
            );
            // Post-look STILL aims 150° away from victim!
            let post = resolve_pending_attack_look(
                &mut desync,
                &Location::new(0.5, 64.0, 0.5, 150.0, 0.0, true),
                "world",
                &world,
                now + 20,
            );
            if post.iter().any(|x| x.detail_en.contains("SilentLookDesync")) {
                desync_flagged = true;
            }
        }
        assert!(
            desync_flagged,
            "repeated off-target attacks whose post-look STILL misses must flag SilentLookDesync"
        );
    }

    #[test]
    fn bedwars_bridge_whip_hit_zero_fp_and_1_tick_silent_snap_back_caught() {
        let world = EmptyBlockLookup;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        // 1. BedWars bridge whip-hit: 70° turn -> hit -> return within 15° 4 ticks later (repeated 3x)
        //    -> MUST stay 0 SilentSnapBack / SilentExitSnap / SilentVReturn FP!
        let mut whip = make_player(Location::new(0.5, 64.0, 0.5, 70.0, 0.0, true));
        whip.has_received_movement = true;
        for round in 0..3u64 {
            let base_tick = round * 20 + 10;
            let base_ms = 1_000 + round * 1_000;
            whip.client_tick_counter = base_tick;
            whip.prev_tick_angles = Some((70.0, 0.0, base_ms - 50));
            whip.location = Location::new(0.5, 64.0, 0.5, 0.0, 5.0, true);
            let f_turn = analyze_rotation_packet(&mut whip, 70.0, 0.0, 0.0, 5.0, base_ms);
            let f_atk = check_killaura_attack(
                &mut whip,
                EntityId(90),
                &[victim],
                victim,
                &world,
                "world",
                None,
                base_ms,
                base_tick,
            );
            // Smooth 4-tick return back to 56° (14° away from 70°, within 15° cone!)
            whip.client_tick_counter = base_tick + 4;
            let f_ret = analyze_rotation_packet(&mut whip, 0.0, 5.0, 56.0, 2.0, base_ms + 200);
            for f in f_turn.iter().chain(f_atk.iter()).chain(f_ret.iter()) {
                assert!(
                    !f.detail_en.contains("SilentSnapBack")
                        && !f.detail_en.contains("SilentExitSnap")
                        && !f.detail_en.contains("SilentVReturn"),
                    "BedWars bridge whip-hit round={round} false-flagged: {f:?}"
                );
            }
        }

        // 2. Pitch-clamped bridge clutch (`pitch = 89°` -> flick up `65°` -> hit -> snap back to `89°`)
        //    -> MUST stay 0 SilentSnapBack / SilentExitSnap / SilentVReturn FP!
        let mut clutch = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 89.0, true));
        clutch.has_received_movement = true;
        clutch.client_tick_counter = 20;
        clutch.prev_tick_angles = Some((0.0, 89.0, 5_000));
        clutch.location = Location::new(0.5, 64.0, 0.5, 0.0, 18.0, true);
        let _ = check_killaura_attack(
            &mut clutch,
            EntityId(91),
            &[victim],
            victim,
            &world,
            "world",
            None,
            5_050,
            20,
        );
        clutch.client_tick_counter = 21;
        let f_clutch = analyze_rotation_packet(&mut clutch, 0.0, 18.0, 0.0, 89.0, 5_100);
        assert!(
            f_clutch.iter().all(|x| !x.detail_en.contains("Silent")),
            "pitch-clamped bridge clutch must stay 0 Silent FP: {f_clutch:?}"
        );

        // 3. Real 1-tick Silent-Aim snap-back (`90°` -> hit -> exact return `0.5°` next tick) -> CAUGHT!
        let mut silent = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 5.0, true));
        silent.has_received_movement = true;
        silent.client_tick_counter = 30;
        silent.prev_tick_angles = Some((90.0, 5.0, 8_000));
        let _ = check_killaura_attack(
            &mut silent,
            EntityId(92),
            &[victim],
            victim,
            &world,
            "world",
            None,
            8_050,
            30,
        );
        silent.client_tick_counter = 31;
        let f_silent = analyze_rotation_packet(&mut silent, 0.0, 5.0, 89.5, 5.0, 8_100);
        assert!(
            f_silent
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("SilentSnapBack")),
            "1-tick 90° Silent-Aim exact snap-back (err=0.5°) must immediately flag SilentSnapBack: {f_silent:?}"
        );

        // 4. Real blatant SilentExitSnap (`110°` exact camera restore after 20 ticks) -> CAUGHT!
        let mut exit_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 5.0, true));
        exit_bot.has_received_movement = true;
        exit_bot.client_tick_counter = 50;
        exit_bot.prev_tick_angles = Some((110.0, 5.0, 10_000));
        let _ = check_killaura_attack(
            &mut exit_bot,
            EntityId(93),
            &[victim],
            victim,
            &world,
            "world",
            None,
            10_050,
            50,
        );
        exit_bot.client_tick_counter = 70;
        let f_exit = analyze_rotation_packet(&mut exit_bot, 0.0, 5.0, 109.8, 5.1, 11_050);
        assert!(
            f_exit
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("SilentExitSnap")),
            "blatant 110° exact SilentExitSnap must flag: {f_exit:?}"
        );
    }

    #[test]
    fn combat_fp_fixes_c7_h1_h3_h5_h6_h7_h9_m1_m3_verified() {
        let empty = EmptyBlockLookup;

        // C7: Protocol-aware hitbox_slack (1.8.9 = 0.18, 1.9+ = 0.12) & 0.25b AABB interpolation
        assert!((hitbox_slack_for_protocol(47) - 0.18).abs() < 1e-9);
        assert!((hitbox_slack_for_protocol(765) - 0.12).abs() < 1e-9);
        let mut mover = make_player(Location::new(0.5, 64.0, 2.0, 0.0, 0.0, true));
        mover.push_position_sample("world", Location::new(0.5, 64.0, 2.0, 0.0, 0.0, true), 1_000);
        mover.push_position_sample("world", Location::new(0.5, 64.0, 2.25, 0.0, 0.0, true), 1_050);
        let interp_boxes = collect_lag_comp_aabbs(
            &mover,
            "world",
            1_050,
            200,
            500,
            Aabb::from_player_location(&Location::new(0.5, 64.0, 2.25, 0.0, 0.0, true)),
        );
        assert!(
            interp_boxes.len() >= 3,
            "0.25-block step (dist_sq=0.0625 > 0.04) must emit interpolated midpoint AABB, got {}",
            interp_boxes.len()
        );

        // H1: Aim-SnapStop ignores 1.17+ dup_posrot and decays -0.5 on normal deceleration
        let mut ss = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        ss.last_attack_ms = 1_000;
        ss.snap_stop_armed = true;
        ss.snap_stop_buffer = 2.0;
        ss.last_was_dup_posrot = true;
        let f_dup = analyze_rotation_packet(&mut ss, 0.0, 0.0, 0.0, 0.0, 1_010);
        assert!(f_dup.is_empty() && (ss.snap_stop_buffer - 2.0).abs() < 1e-6);
        ss.last_was_dup_posrot = false;
        let vic_loc = Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true);
        let vic_aabb = Aabb::from_player_location(&vic_loc);
        let _ = analyze_rotation_packet_with_target(
            &mut ss,
            0.0,
            0.0,
            2.0,
            0.5,
            1_050,
            Some((vic_loc, vic_aabb)),
        );
        assert!(
            (ss.snap_stop_buffer - 1.5).abs() < 1e-6,
            "normal deceleration after snap must decay snap_stop_buffer by -0.5, got {}",
            ss.snap_stop_buffer
        );

        // H3: HeadSnap uses true 3D snap_angle (no vertical pole dyaw amplification) and drops ray_on_victim
        let mut pole = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 78.0, true));
        pole.has_received_movement = true;
        pole.prev_tick_angles = Some((-65.0, 78.0, 1_950));
        let below_vic = Aabb::from_player_location(&Location::new(0.5, 61.5, 0.9, 0.0, 0.0, true));
        for i in 0..4u64 {
            pole.client_tick_counter = i + 1;
            pole.prev_tick_angles = Some((-65.0, 78.0, 2_000 + i * 100 - 50));
            let f = check_killaura_attack(
                &mut pole,
                EntityId(101),
                &[below_vic],
                below_vic,
                &empty,
                "world",
                None,
                2_000 + i * 100,
                i + 1,
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("head snap")),
                "vertical pole dyaw=65° (true 3D angle ~13°) must never flag HeadSnap: {f:?}"
            );
        }

        // H5: Aim-Lock ignores attacker self-strafe around stationary victim, catches real lateral tracking
        let mut strafer = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        strafer.last_switch_target = Some((EntityId(102), vic_aabb, 1, 1_000));
        let mut prev_yaw = 0.0_f32;
        for step in 0..16u64 {
            let now = 1_050 + step * 50;
            strafer.last_attack_ms = now;
            // Attacker strafes laterally along X while victim stands completely still at (0.5, 64.0, 2.5)!
            strafer.location.x = 0.5 + (step as f64) * 0.20;
            let vc = vic_aabb.center();
            let ty = (-(vc.0 - strafer.location.x)).atan2(vc.2 - strafer.location.z).to_degrees() as f32;
            let f = analyze_rotation_packet_with_target(
                &mut strafer,
                prev_yaw,
                0.0,
                ty,
                0.0,
                now,
                Some((vic_loc, vic_aabb)),
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-Lock")),
                "attacker self-strafe on stationary victim must NOT trigger Aim-Lock: {f:?}"
            );
            assert_eq!(strafer.aim_lock_buffer, 0.0);
            prev_yaw = ty;
        }
        // Real Aim-Lock tracking a laterally moving victim MUST flag!
        let mut locker = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        locker.last_switch_target = Some((EntityId(103), vic_aabb, 1, 5_000));
        let mut ly = 0.0_f32;
        let mut lock_flagged = false;
        for step in 0..16u64 {
            let now = 5_050 + step * 50;
            locker.last_attack_ms = now;
            let mv_loc = Location::new(-1.5 + (step as f64) * 0.22, 64.0, 3.0, 180.0, 0.0, true);
            let mv_aabb = Aabb::from_player_location(&mv_loc);
            let vc = mv_aabb.center();
            let ty = (-(vc.0 - 0.5)).atan2(vc.2 - 0.5).to_degrees() as f32;
            let f = analyze_rotation_packet_with_target(
                &mut locker,
                ly,
                0.0,
                ty,
                0.0,
                now,
                Some((mv_loc, mv_aabb)),
            );
            if f.iter().any(|x| x.detail_en.contains("Aim-Lock")) {
                lock_flagged = true;
            }
            ly = ty;
        }
        assert!(lock_flagged, "zero-lag Aim-Lock on laterally moving victim must flag");

        // H6: SwitchAura allows legit 45° 3-tick 2v1 sweep and decays on same-target hits, catches 90° 1-tick bot
        let mut sweep = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let left_45 = Aabb::from_player_location(&Location::new(-0.6, 64.0, 2.5, 180.0, 0.0, true));
        let right_45 = Aabb::from_player_location(&Location::new(1.6, 64.0, 2.5, 180.0, 0.0, true));
        for i in 0..8u64 {
            let now = 1_000 + i * 150;
            let cur_tick = i * 3 + 1;
            sweep.client_tick_counter = cur_tick;
            let (eid, bx, yaw) = if i % 2 == 0 {
                (EntityId(201), left_45, 25.0_f32)
            } else {
                (EntityId(202), right_45, -25.0_f32)
            };
            sweep.location.yaw = yaw;
            let f = check_killaura_attack(
                &mut sweep,
                eid,
                &[bx],
                bx,
                &empty,
                "world",
                None,
                now,
                cur_tick,
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("SwitchAura")),
                "legit 2v1 45° 3-tick sweep must not flag SwitchAura: {f:?}"
            );
        }
        let mut sw_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let front_vic = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        let side_vic = Aabb::from_player_location(&Location::new(2.5, 64.0, 0.5, 90.0, 0.0, true));
        let mut sw_flagged = false;
        for i in 0..6u64 {
            let now = 2_000 + i * 50;
            let cur_tick = i + 1;
            sw_bot.client_tick_counter = cur_tick;
            let (eid, bx, yaw) = if i % 2 == 0 {
                (EntityId(210), front_vic, 0.0_f32)
            } else {
                (EntityId(211), side_vic, -90.0_f32)
            };
            sw_bot.location.yaw = yaw;
            let f = check_killaura_attack(
                &mut sw_bot,
                eid,
                &[bx],
                bx,
                &empty,
                "world",
                None,
                now,
                cur_tick,
            );
            if f.iter().any(|x| x.detail_en.contains("SwitchAura")) {
                sw_flagged = true;
            }
        }
        assert!(sw_flagged, "inhuman 90° 1-tick SwitchAura must flag");

        // H7: InvAttack honors `effective_rtt_ms + 200ms` grace after `open_window_since_ms`
        let mut inv = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut inv, 100);
        inv.open_window_id = Some(1);
        inv.open_window_since_ms = 1_000;
        // Within 100 + 200 = 300ms grace -> 0 InvAttack FP!
        for t in [1_100u64, 1_200, 1_280] {
            let f = check_killaura_attack(
                &mut inv,
                EntityId(300),
                &[vic_aabb],
                vic_aabb,
                &empty,
                "world",
                None,
                t,
                t / 50,
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("InvAttack")),
                "in-flight attack within RTT+200ms of OpenWindow must not flag InvAttack: {f:?}"
            );
        }
        // Past RTT + 200ms grace -> CAUGHT!
        let _ = check_killaura_attack(&mut inv, EntityId(300), &[vic_aabb], vic_aabb, &empty, "world", None, 1_400, 28);
        let f_inv = check_killaura_attack(&mut inv, EntityId(300), &[vic_aabb], vic_aabb, &empty, "world", None, 1_500, 30);
        assert!(
            f_inv.iter().any(|x| x.detail_en.contains("InvAttack")),
            "attacks past RTT+200ms after OpenWindow must flag InvAttack: {f_inv:?}"
        );

        // H9: AutoClicker swing-attack pairing within 35ms / abs_diff <= 1 tick + buffered wall_cps > 26
        let mut pair = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        pair.has_received_movement = true;
        pair.client_tick_counter = 10;
        pair.last_move_packet_ms = Some(1_000);
        let _ = record_click_and_check(&mut pair, 1_000, 250);
        pair.last_attack_ms = 1_000;
        pair.last_attack_client_tick = 10;
        // Movement tick increments by 1 and Animation arrives 30ms later -> still paired (1 click total)!
        pair.client_tick_counter = 11;
        let _ = record_swing_and_check(&mut pair, 1_030, 250);
        assert_eq!(pair.click_timestamps_ms.len(), 1, "swing within 35ms and abs_diff<=1 tick must deduplicate");

        let mut stall = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        stall.has_received_movement = true;
        stall.client_tick_counter = 100;
        stall.last_move_packet_ms = Some(2_000);
        // Simulate 26 clicks spread across ticks 60..90 so client_tick_cps <= 22, then 2 micro-stall clicks
        for i in 0..26u64 {
            stall.click_timestamps_ms.push_back(1_200 + i * 25);
        }
        let s1 = record_click_and_check(&mut stall, 2_000, 250); // wall_cps = 27 -> wall_cps_buffer = 1.0
        let s2 = record_click_and_check(&mut stall, 2_005, 250); // wall_cps = 28 -> wall_cps_buffer = 2.0
        assert!(
            s1.is_empty() && s2.is_empty(),
            "brief 2-click wall_cps micro-stall must buffer (<3.0) without FP: s1={s1:?} s2={s2:?}"
        );
        let s3 = record_click_and_check(&mut stall, 2_010, 250); // wall_cps = 29 -> wall_cps_buffer = 3.0 -> FLAGS!
        assert!(
            s3.iter().any(|x| x.check == CheckType::AutoClicker),
            "sustained 3rd wall_cps > 26 breach must flag AutoClicker: {s3:?}"
        );

        // M1: Wall Occlusion 0.5-block BedWars bunker slit (full block y=64 + top slab y=65 [65.5..66.0]) -> 0 FP!
        let mut slit_map = HashMap::new();
        for x in -1..=1 {
            slit_map.insert(BlockPos::new(x, 64, 1), BlockState::new(block::STONE, 0));
            // Top stone slab (`meta = 8`) occupies [65.5..66.0], leaving [65.0..65.5] open!
            slit_map.insert(BlockPos::new(x, 65, 1), BlockState::new(block::STONE_SLAB, 8));
        }
        let slit_world = map_world(slit_map);
        let mut bunker_p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let bunker_vic = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.2, 180.0, 0.0, true));
        for i in 0..4u64 {
            let f = check_killaura_attack(
                &mut bunker_p,
                EntityId(400),
                &[bunker_vic],
                bunker_vic,
                &slit_world,
                "world",
                None,
                1_000 + i * 100,
                i + 1,
            );
            assert!(
                f.is_empty(),
                "attacking through 0.5-block BedWars bunker slit must stay 0 Wall FP: {f:?}"
            );
        }

        // M3: Aim-Constant compares signed_dyaw so alternating +1.5° / -1.5° sign flips never false-flag!
        let mut flip = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut fyaw = 0.0_f32;
        for i in 0..24u64 {
            let now = 1_000 + i * 50;
            flip.last_attack_ms = now;
            let step = if i % 2 == 0 { 1.5_f32 } else { -1.5_f32 };
            let ny = fyaw + step;
            let f = analyze_rotation_packet(&mut flip, fyaw, 0.0, ny, 0.0, now);
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-Constant")),
                "alternating +1.5°/-1.5° sign flip must never flag Aim-Constant: {f:?}"
            );
            fyaw = ny;
        }
    }

    #[test]
    fn snap_back_buffer_no_self_decay_on_side_silent_aim_and_decays_on_normal_turns() {
        let world = EmptyBlockLookup;
        // Victim at (2.0, 64.0, 2.0) -> ~-45° yaw from attacker at (0.5, 64.0, 0.5).
        let victim = Aabb::from_player_location(&Location::new(2.0, 64.0, 2.0, 135.0, 0.0, true));

        // 1. 45° side-angle pre-move Silent-Aim (`UseEntity -> PosLook(-41°, 26°) -> PosLook(0°, 0°)`):
        //    snap-IN must NOT self-decay `snap_back_buffer`, so rounds 1..=5 flag every single cycle
        //    even with `0.06` passive tick_decay between rounds!
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        p.has_received_movement = true;
        let mut flags = 0usize;
        let mut t = 1_000_u64;
        let mut tick = 10_u64;
        for _ in 0..6 {
            // Simulate 3 server ticks of `0.02/tick` passive decay between attacks.
            p.snap_back_buffer = (p.snap_back_buffer - 0.06).max(0.0);

            let _ = check_reach_and_hitbox(&mut p, &[victim], victim, &world, "world", t);
            let _ = check_killaura_attack(
                &mut p,
                EntityId(501),
                &[victim],
                victim,
                &world,
                "world",
                None,
                t,
                tick,
            );
            assert!(p.pending_attack_fov.is_some());

            // 10ms later: snap-IN to (-41°, 26°) (`ang_jump = 47.3°`) BEFORE `resolve_pending_attack_look`.
            t += 10;
            tick += 1;
            p.client_tick_counter = tick;
            let buf_before_snap_in = p.snap_back_buffer;
            let _ = analyze_rotation_packet(&mut p, 0.0, 0.0, -41.0, 26.0, t);
            assert!(
                (p.snap_back_buffer - buf_before_snap_in).abs() < 1e-9,
                "Silent-Aim snap-IN must not self-decay snap_back_buffer ({buf_before_snap_in} -> {})",
                p.snap_back_buffer
            );
            let loc_snap = Location::new(0.5, 64.0, 0.5, -41.0, 26.0, true);
            let _ = resolve_pending_attack_look(&mut p, &loc_snap, "world", &world, t);
            p.location = loc_snap;
            assert!(p.recent_attack_snap_tick > 0);

            // Next tick (+50ms): snap back to (0°, 0°).
            t += 50;
            tick += 1;
            p.client_tick_counter = tick;
            let f_back = analyze_rotation_packet(&mut p, -41.0, 26.0, 0.0, 0.0, t);
            p.location = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
            if f_back
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("SilentSnapBack"))
            {
                flags += 1;
            }
            t += 70;
        }
        assert_eq!(
            flags, 5,
            "6 rounds of 45° side-angle Silent-Aim must flag 5 times (rounds 1..=5, 15.0 VL)"
        );

        // 2. Mid-sized normal turn (`15°`, `pending_attack_fov == None`) decays `snap_back_buffer` by `-0.5`.
        let mut normal = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        normal.has_received_movement = true;
        normal.snap_back_buffer = 1.0;
        normal.client_tick_counter = 20;
        let _ = analyze_rotation_packet(&mut normal, 0.0, 0.0, 15.0, 0.0, 2_000);
        assert!(
            (normal.snap_back_buffer - 0.5).abs() < 1e-9,
            "mid-sized normal turn (15°) must decay snap_back_buffer by 0.5, got {}",
            normal.snap_back_buffer
        );

        // 3. Unmatched armed `recent_attack_snap_tick` expiring after > 3 ticks decays `snap_back_buffer` by `-0.5`.
        normal.recent_attack_snap_tick = 20;
        normal.client_tick_counter = 24;
        let _ = analyze_rotation_packet(&mut normal, 15.0, 0.0, 15.0, 0.0, 2_200);
        assert_eq!(normal.recent_attack_snap_tick, 0);
        assert!(
            normal.snap_back_buffer.abs() < 1e-9,
            "expired recent_attack_snap_tick (> 3 ticks) must decay snap_back_buffer to 0.0, got {}",
            normal.snap_back_buffer
        );
    }
}
