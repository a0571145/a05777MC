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
use crate::aim_ml::{
    evaluate_aim_window, AimTickSample, AIM_ML_DEFAULT_THRESHOLD, AIM_ML_FLAG_HAS_TARGET,
    AIM_ML_FLAG_IN_KB, AIM_ML_FLAG_TELEPORT_OR_FORCED, AIM_ML_FLAG_VICTIM_MOVED,
    AIM_ML_WINDOW_TICKS,
};
use crate::blocks::{is_liquid, BlockLookup};
use crate::checks::CheckType;
use crate::collision::{
    push_block_collision_boxes, segment_blocked_by_3d_boxes, BoxList, OverlayCacheLookup,
    RaycastWorldCache,
};
use crate::player::{
    AabbSample, ItemUseKind, PendingAttackFov, PlayerCheckData, MAX_CLICK_HISTORY,
    MAX_RMB_CLICK_HISTORY,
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

    fn sample_box(
        &self,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        self.inner
            .sample_box(world, min_x, min_y, min_z, dx, dy, dz, out);
        let total = dx.saturating_mul(dy).saturating_mul(dz);
        if total == 0 || out.len() < total {
            return;
        }
        for iy in 0..dy {
            let Some(y) = min_y.checked_add(iy as i32) else {
                continue;
            };
            let y_off = iy * dz;
            for iz in 0..dz {
                let Some(z) = min_z.checked_add(iz as i32) else {
                    continue;
                };
                let row_off = (y_off + iz) * dx;
                for ix in 0..dx {
                    let idx = row_off + ix;
                    if out[idx].is_air() {
                        continue;
                    }
                    let Some(x) = min_x.checked_add(ix as i32) else {
                        continue;
                    };
                    if (self.is_recent_place)(BlockPos::new(x, y, z)) {
                        out[idx] = BlockState::AIR;
                    }
                }
            }
        }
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
/// exponential decay (`r ∈ [0.40, 0.97]`) or smooth ramp-up (`r ∈ [1.03, 2.20]`) with
/// smooth ratio continuity (`|r_2 - r_1| <= 0.25`) and consistent rotation sign across
/// 4 consecutive ticks.
#[inline]
fn is_smooth_cinematic_decay(
    yaw_history: &std::collections::VecDeque<(f32, f32)>,
    cur_signed_delta: f64,
    use_yaw: bool,
) -> bool {
    let cur_abs = cur_signed_delta.abs();
    if yaw_history.len() < 3 || !(0.005..3.0).contains(&cur_abs) {
        return false;
    }
    let n = yaw_history.len();
    let get = |idx: usize| -> f64 {
        let (dy, dp) = yaw_history[idx];
        f64::from(if use_yaw { dy } else { dp })
    };
    let s0 = get(n - 3);
    let s1 = get(n - 2);
    let s2 = get(n - 1);
    let s3 = cur_signed_delta;

    let all_pos = s0 > 0.0 && s1 > 0.0 && s2 > 0.0 && s3 > 0.0;
    let all_neg = s0 < 0.0 && s1 < 0.0 && s2 < 0.0 && s3 < 0.0;
    if !all_pos && !all_neg {
        return false;
    }

    let d0 = s0.abs();
    let d1 = s1.abs();
    let d2 = s2.abs();
    let d3 = cur_abs;
    if d0 < 0.005 || d0 >= 4.0 || d1 < 0.005 || d2 < 0.005 {
        return false;
    }

    let r0 = d1 / d0;
    let r1 = d2 / d1;
    let r2 = d3 / d2;

    let smooth_decay = (0.40..=0.97).contains(&r0)
        && (0.40..=0.97).contains(&r1)
        && (0.40..=0.97).contains(&r2)
        && (r2 - r1).abs() <= 0.25
        && (r1 - r0).abs() <= 0.25;

    let smooth_ramp = (1.03..=2.20).contains(&r0)
        && (1.03..=2.20).contains(&r1)
        && (1.03..=2.20).contains(&r2)
        && (r2 - r1).abs() <= 0.25
        && (r1 - r0).abs() <= 0.25;

    smooth_decay || smooth_ramp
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

/// Result of transaction-tracked combat entity AABB reconstruction ([`collect_tx_entity_aabbs`]).
#[derive(Clone, Debug)]
pub struct TxEntityAabbs {
    /// Full transaction-confirmed (`interp_min..interp_max`) + in-flight wire AABBs.
    pub normal_aabbs: Vec<Aabb>,
    /// FairReach-clamped AABBs when transactions are stalled (`Some` iff `is_backtrack_stalled`).
    pub fair_aabbs: Option<Vec<Aabb>>,
    /// True when the attacker's transaction timeline is actively stalled (potential Backtrack/FakeLag).
    pub is_backtrack_stalled: bool,
    /// Age (ms) of the oldest unconfirmed transaction (`0` if none pending).
    pub oldest_unconfirmed_age_ms: u64,
    /// Effective FairReach max in-flight age window (ms) clamped to `[300, 750]`.
    pub fair_max_in_flight_age_ms: u64,
}

#[inline]
fn feet_hull_to_aabb(
    pmin: (f64, f64, f64),
    pmax: (f64, f64, f64),
    half_x: f64,
    height: f64,
    half_z: f64,
    pad_xz: f64,
    pad_y: f64,
) -> Aabb {
    Aabb::new(
        pmin.0.min(pmax.0) - half_x - pad_xz,
        pmin.1.min(pmax.1) - pad_y,
        pmin.2.min(pmax.2) - half_z - pad_xz,
        pmin.0.max(pmax.0) + half_x + pad_xz,
        pmin.1.max(pmax.1) + height + pad_y,
        pmin.2.max(pmax.2) + half_z + pad_xz,
    )
}

#[allow(clippy::too_many_arguments)]
fn push_tx_segment_aabbs(
    out: &mut Vec<Aabb>,
    prev: (f64, f64, f64),
    cur: (f64, f64, f64),
    is_tp: bool,
    half_x: f64,
    height: f64,
    half_z: f64,
    pad_xz: f64,
    pad_y: f64,
) {
    let dx = cur.0 - prev.0;
    let dy = cur.1 - prev.1;
    let dz = cur.2 - prev.2;
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if !is_tp && dist_sq > 1e-6 && dist_sq <= 64.0 {
        if dist_sq <= 0.64 {
            out.push(feet_hull_to_aabb(
                prev, cur, half_x, height, half_z, pad_xz, pad_y,
            ));
        } else {
            let steps = ((dist_sq.sqrt() / 0.5).ceil() as usize).clamp(2, 6);
            let mut p0 = prev;
            for s in 1..=steps {
                let t = (s as f64) / (steps as f64);
                let p1 = (prev.0 + dx * t, prev.1 + dy * t, prev.2 + dz * t);
                out.push(feet_hull_to_aabb(
                    p0, p1, half_x, height, half_z, pad_xz, pad_y,
                ));
                p0 = p1;
            }
        }
    } else {
        out.push(feet_hull_to_aabb(
            cur, cur, half_x, height, half_z, pad_xz, pad_y,
        ));
    }
}

#[inline]
fn is_tx_entity_stale_dropped(
    entity: &crate::player::TrackedCombatEntity,
    latest_center: (f64, f64, f64),
    now_ms: u64,
) -> bool {
    if !entity.in_flight.is_empty() || now_ms.saturating_sub(entity.last_updated_ms) <= 250 {
        return false;
    }
    let dx = entity.confirmed_pos.0 - latest_center.0;
    let dy = entity.confirmed_pos.1 - latest_center.1;
    let dz = entity.confirmed_pos.2 - latest_center.2;
    dx * dx + dy * dy + dz * dz > 0.36
}

/// Returns `true` when `victim_entity_id` has an active, confirmed, non-stale transaction-tracked
/// entry so [`collect_tx_entity_aabbs`] will return `Some` without falling back to
/// [`collect_lag_comp_aabbs`].
#[inline]
pub(crate) fn has_usable_tx_entity_tracking(
    player: &PlayerCheckData,
    victim_entity_id: EntityId,
    latest_aabb: Aabb,
    now_ms: u64,
) -> bool {
    if !player.tx_tracker.is_active() {
        return false;
    }
    let Some(entity) = player
        .tracked_entities
        .iter()
        .find(|e| e.entity_id == victim_entity_id.0)
    else {
        return false;
    };
    if !entity.has_confirmed {
        return false;
    }
    let latest_center = (
        (latest_aabb.min_x + latest_aabb.max_x) * 0.5,
        latest_aabb.min_y,
        (latest_aabb.min_z + latest_aabb.max_z) * 0.5,
    );
    !is_tx_entity_stale_dropped(entity, latest_center, now_ms)
}

/// Reconstructs exact transaction-tracked victim bounding boxes (`1/32` wire targets + 3-tick
/// `EntityOtherPlayerMP` interpolation hull) and, during active transaction stalls, a
/// CultAC-style `FairReach` clamped AABB set that evicts stale pre-stall backtrack ghosts.
///
/// Returns `None` when transaction synchronization is inactive, `victim_entity_id` is not
/// currently tracked or not yet transaction-confirmed (`!entity.has_confirmed`), or a dropped
/// outbound transaction left an empty `in_flight` queue with `confirmed_pos` stale `> 250ms` and
/// `> 0.6` blocks away from `latest_aabb`.
pub fn collect_tx_entity_aabbs(
    player: &PlayerCheckData,
    victim_entity_id: EntityId,
    latest_aabb: Aabb,
    now_ms: u64,
) -> Option<TxEntityAabbs> {
    if !player.tx_tracker.is_active() {
        return None;
    }
    let entity = player
        .tracked_entities
        .iter()
        .find(|e| e.entity_id == victim_entity_id.0)?;
    if !entity.has_confirmed {
        return None;
    }

    let eff_rtt = player.tx_tracker.effective_rtt_ms(player.ping_ms);
    let fair_max_in_flight_age_ms = u64::from(eff_rtt)
        .saturating_add((u64::from(eff_rtt) / 2).max(250))
        .clamp(300, 750);
    // Guard teleport FairReach against EWMA transaction-RTT inflation (e.g., after an idle burst
    // or deliberate Backtrack tx stall): a client cannot answer KeepAlive faster than its true
    // physical TCP RTT, while PingSpoof (inflated KeepAlive) stays bounded by `eff_rtt`.
    let tp_rtt = if player.has_ping_sample {
        eff_rtt.min(player.ping_ms)
    } else {
        eff_rtt
    };
    let fair_tp_in_flight_age_ms = (u64::from(tp_rtt)
        .saturating_add((u64::from(tp_rtt) / 2 + 90).min(200)))
    .clamp(95, 650);
    let latest_center = (
        (latest_aabb.min_x + latest_aabb.max_x) * 0.5,
        latest_aabb.min_y,
        (latest_aabb.min_z + latest_aabb.max_z) * 0.5,
    );

    // Stale dropped-tx safety net: if an outbound EntityPosBatch tx was dropped under channel
    // backpressure, `in_flight` stays empty while `confirmed_pos` diverges > 0.6 blocks from
    // `latest_aabb` after > 250ms. Return `None` so `check_reach_and_hitbox_tx` falls back cleanly
    // to `collect_lag_comp_aabbs` (never freezes a permanent stale ghost).
    if is_tx_entity_stale_dropped(entity, latest_center, now_ms) {
        return None;
    }

    let oldest_age = player
        .tx_tracker
        .oldest_unconfirmed_age_ms(now_ms)
        .unwrap_or(0);
    let entity_oldest_in_flight_age_ms = entity
        .in_flight
        .front()
        .map(|e| now_ms.saturating_sub(e.2))
        .unwrap_or(0);
    let severe_entity_age_ms = u64::from(eff_rtt)
        .saturating_mul(2)
        .saturating_add(300)
        .max(550);
    let normal_move_overdue = (player.tx_freeze_move_ticks >= 3
        && entity_oldest_in_flight_age_ms > fair_max_in_flight_age_ms)
        || entity_oldest_in_flight_age_ms > severe_entity_age_ms;
    let tp_overdue = entity
        .in_flight
        .iter()
        .any(|e| e.3 && now_ms.saturating_sub(e.2) > fair_tp_in_flight_age_ms);
    let entity_in_flight_overdue = normal_move_overdue || tp_overdue;
    let is_backtrack_stalled = (oldest_age
        > (u64::from(eff_rtt).saturating_mul(2).saturating_add(250)).max(450)
        && player.tx_freeze_move_ticks >= 4)
        || oldest_age >= 1_500
        || entity_in_flight_overdue;

    let half_x = ((latest_aabb.max_x - latest_aabb.min_x) * 0.5).clamp(0.1, 4.0);
    let height = (latest_aabb.max_y - latest_aabb.min_y).clamp(0.2, 8.0);
    let half_z = ((latest_aabb.max_z - latest_aabb.min_z) * 0.5).clamp(0.1, 4.0);
    let (pad_xz, pad_y) = if player.protocol_version < 107 {
        (0.03125, 0.015625)
    } else {
        (0.003, 0.003)
    };

    // 1. Normal Tx AABB Set: confirmed 3-tick lerp hull + every in-flight wire update & segment.
    let mut normal_aabbs = Vec::with_capacity(entity.in_flight.len() * 2 + 2);
    let hull_min = (
        entity
            .interp_min
            .0
            .min(entity.interp_max.0)
            .min(entity.confirmed_pos.0),
        entity
            .interp_min
            .1
            .min(entity.interp_max.1)
            .min(entity.confirmed_pos.1),
        entity
            .interp_min
            .2
            .min(entity.interp_max.2)
            .min(entity.confirmed_pos.2),
    );
    let hull_max = (
        entity
            .interp_min
            .0
            .max(entity.interp_max.0)
            .max(entity.confirmed_pos.0),
        entity
            .interp_min
            .1
            .max(entity.interp_max.1)
            .max(entity.confirmed_pos.1),
        entity
            .interp_min
            .2
            .max(entity.interp_max.2)
            .max(entity.confirmed_pos.2),
    );
    normal_aabbs.push(feet_hull_to_aabb(
        hull_min, hull_max, half_x, height, half_z, pad_xz, pad_y,
    ));

    let mut prev_pos = entity.confirmed_pos;
    for &(_tx_id, target_xyz, _sent_ms, is_tp) in &entity.in_flight {
        push_tx_segment_aabbs(
            &mut normal_aabbs,
            prev_pos,
            target_xyz,
            is_tp,
            half_x,
            height,
            half_z,
            pad_xz,
            pad_y,
        );
        prev_pos = target_xyz;
    }

    // 2. FairReach Clamped Set (built ONLY when transactions are stalled or entity in-flight
    //    updates are overdue): evicts stale pre-stall `confirmed_pos` hull and advances the oldest
    //    allowed target to the newest overdue `in_flight` entry (preserving the 3-tick vanilla
    //    lerp hull from `prev_anchor` toward `anchor_pos` on non-teleport moves, and advancing
    //    forward if older than `anchor_limit + 150ms`).
    let fair_aabbs = if is_backtrack_stalled {
        let mut fair = Vec::with_capacity(entity.in_flight.len() + 3);
        let latest_feet = latest_center;

        let anchor_idx = entity
            .in_flight
            .iter()
            .enumerate()
            .rev()
            .find(|(_, &(_, _, sent_ms, is_tp))| {
                let limit = if is_tp {
                    fair_tp_in_flight_age_ms
                } else {
                    fair_max_in_flight_age_ms
                };
                now_ms.saturating_sub(sent_ms) >= limit
            })
            .map(|(idx, _)| idx);

        if let Some(idx) = anchor_idx {
            let &(_, anchor_pos, anchor_sent_ms, anchor_is_tp) = &entity.in_flight[idx];
            let anchor_age = now_ms.saturating_sub(anchor_sent_ms);
            let anchor_limit = if anchor_is_tp {
                fair_tp_in_flight_age_ms
            } else {
                fair_max_in_flight_age_ms
            };

            let (start_pos, start_skip) = if anchor_age <= anchor_limit.saturating_add(150) {
                if !anchor_is_tp {
                    // Include the trailing 3-tick vanilla `EntityOtherPlayerMP` lerp hull from
                    // `prev_anchor` toward `anchor_pos` (eliminating the ~0.56-block geometric
                    // lag error on sprinting victims while stopping at any teleport boundary).
                    let prev_anchor = if idx > 0 {
                        let mut p = entity.in_flight[idx - 1].1;
                        let mut j = idx - 1;
                        while j > 0 && !entity.in_flight[j].3 {
                            let prev_cand = entity.in_flight[j - 1];
                            if anchor_sent_ms.saturating_sub(prev_cand.2) <= 100 {
                                p = prev_cand.1;
                                j -= 1;
                            } else {
                                break;
                            }
                        }
                        p
                    } else if anchor_sent_ms.saturating_sub(entity.confirmed_at_ms) <= 250 {
                        entity.confirmed_pos
                    } else {
                        // Sparse pre-stall `confirmed_pos`: cap trailing hull length to 3 ticks
                        // of sprint (~0.90 blocks) so stale pre-stall anchors cannot leak back.
                        let dx = entity.confirmed_pos.0 - anchor_pos.0;
                        let dy = entity.confirmed_pos.1 - anchor_pos.1;
                        let dz = entity.confirmed_pos.2 - anchor_pos.2;
                        let d = (dx * dx + dy * dy + dz * dz).sqrt();
                        if d > 0.90 {
                            let s = 0.90 / d;
                            (
                                anchor_pos.0 + dx * s,
                                anchor_pos.1 + dy * s,
                                anchor_pos.2 + dz * s,
                            )
                        } else {
                            entity.confirmed_pos
                        }
                    };
                    let lerp_t =
                        (anchor_age.saturating_sub(anchor_limit) as f64 / 150.0).clamp(0.0, 1.0);
                    let lerp_tail = (
                        prev_anchor.0 + (anchor_pos.0 - prev_anchor.0) * lerp_t,
                        prev_anchor.1 + (anchor_pos.1 - prev_anchor.1) * lerp_t,
                        prev_anchor.2 + (anchor_pos.2 - prev_anchor.2) * lerp_t,
                    );
                    push_tx_segment_aabbs(
                        &mut fair, lerp_tail, anchor_pos, false, half_x, height, half_z, pad_xz,
                        pad_y,
                    );
                } else {
                    fair.push(feet_hull_to_aabb(
                        anchor_pos, anchor_pos, half_x, height, half_z, pad_xz, pad_y,
                    ));
                }
                (anchor_pos, idx + 1)
            } else if idx + 1 < entity.in_flight.len() {
                let next_pos = entity.in_flight[idx + 1].1;
                fair.push(feet_hull_to_aabb(
                    next_pos, next_pos, half_x, height, half_z, pad_xz, pad_y,
                ));
                (next_pos, idx + 2)
            } else {
                fair.push(feet_hull_to_aabb(
                    latest_feet,
                    latest_feet,
                    half_x,
                    height,
                    half_z,
                    pad_xz,
                    pad_y,
                ));
                (latest_feet, entity.in_flight.len())
            };

            let mut cur_prev = start_pos;
            for &(_tx_id, target_xyz, _sent_ms, is_tp) in entity.in_flight.iter().skip(start_skip) {
                push_tx_segment_aabbs(
                    &mut fair, cur_prev, target_xyz, is_tp, half_x, height, half_z, pad_xz, pad_y,
                );
                cur_prev = target_xyz;
            }
        } else if !entity.in_flight.is_empty() {
            // All in-flight updates are newer than `fair_max_in_flight_age_ms`.
            let confirmed_fresh = now_ms.saturating_sub(entity.confirmed_at_ms)
                <= fair_max_in_flight_age_ms.saturating_add(150);
            let mut cur_prev = if confirmed_fresh {
                if !entity.last_was_teleport {
                    fair.push(feet_hull_to_aabb(
                        hull_min, hull_max, half_x, height, half_z, pad_xz, pad_y,
                    ));
                } else {
                    fair.push(feet_hull_to_aabb(
                        entity.confirmed_pos,
                        entity.confirmed_pos,
                        half_x,
                        height,
                        half_z,
                        pad_xz,
                        pad_y,
                    ));
                }
                entity.confirmed_pos
            } else {
                let first = entity.in_flight[0].1;
                fair.push(feet_hull_to_aabb(
                    first, first, half_x, height, half_z, pad_xz, pad_y,
                ));
                first
            };
            let skip_n = usize::from(!confirmed_fresh);
            for &(_tx_id, target_xyz, _sent_ms, is_tp) in entity.in_flight.iter().skip(skip_n) {
                push_tx_segment_aabbs(
                    &mut fair, cur_prev, target_xyz, is_tp, half_x, height, half_z, pad_xz, pad_y,
                );
                cur_prev = target_xyz;
            }
        } else if now_ms.saturating_sub(entity.confirmed_at_ms)
            <= fair_max_in_flight_age_ms.saturating_add(150)
        {
            if !entity.last_was_teleport {
                fair.push(feet_hull_to_aabb(
                    hull_min, hull_max, half_x, height, half_z, pad_xz, pad_y,
                ));
            } else {
                fair.push(feet_hull_to_aabb(
                    entity.confirmed_pos,
                    entity.confirmed_pos,
                    half_x,
                    height,
                    half_z,
                    pad_xz,
                    pad_y,
                ));
            }
        }

        fair.push(feet_hull_to_aabb(
            latest_feet,
            latest_feet,
            half_x,
            height,
            half_z,
            pad_xz,
            pad_y,
        ));
        Some(fair)
    } else {
        None
    };

    Some(TxEntityAabbs {
        normal_aabbs,
        fair_aabbs,
        is_backtrack_stalled,
        oldest_unconfirmed_age_ms: oldest_age.max(entity_oldest_in_flight_age_ms),
        fair_max_in_flight_age_ms,
    })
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
    let attacker_loc = player.location;
    analyze_rotation_packet_with_target(
        player,
        &attacker_loc,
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

#[allow(clippy::too_many_arguments)]
fn eval_gcd_axes(
    player: &mut PlayerCheckData,
    dpitch: f64,
    dyaw: f64,
    new_yaw: f32,
    prev_yaw: f32,
    pitch_eligible: bool,
    yaw_eligible: bool,
    tol_p: f64,
    pitch_buf: &[f64; MAX_AIM_PITCH_SAMPLES],
    pitch_len: usize,
) -> (GcdAxisOutcome, GcdAxisOutcome) {
    let tol_y = 8.0e-4_f64.max(32.0 * f32_ulp_f64(new_yaw.abs().max(prev_yaw.abs())));

    // 1a. Pitch quantization-residual test
    let pitch_outcome = if pitch_eligible {
        if let Some(q) = player.fitted_mouse_q {
            let res = quant_residual(dpitch, q);
            if res <= tol_p.min(q * 0.08) {
                GcdAxisOutcome::Pass
            } else if pitch_len >= 8 {
                // Allow live sensitivity changes without FP: check if a new quantum fits
                // >= 75% of the most recent 8 samples OR >= 65% of the window (requiring
                // cross-axis agreement when yaw is also changing so 2D irrational bots
                // cannot ping-pong `fitted_mouse_q` between fake pitch/yaw quanta).
                let refit = fit_mouse_quantum(
                    &pitch_buf[pitch_len - 8..pitch_len],
                    tol_p,
                    0.75,
                    true,
                )
                .or_else(|| fit_mouse_quantum(&pitch_buf[..pitch_len], tol_p, 0.65, true))
                .filter(|&(new_q, _)| {
                    !yaw_eligible || quant_residual(dyaw, new_q) <= tol_y.min(new_q * 0.08)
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
                    !pitch_eligible || quant_residual(dpitch, new_q) <= tol_p.min(new_q * 0.08)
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

    (pitch_outcome, yaw_outcome)
}

#[allow(clippy::too_many_arguments)]
fn push_and_eval_aim_ml(
    player: &mut PlayerCheckData,
    attacker_loc: &Location,
    new_yaw: f32,
    new_pitch: f32,
    signed_dyaw: f64,
    signed_dpitch: f64,
    prev_signed_dyaw: f64,
    prev_signed_dpitch: f64,
    tracked_victim: Option<(Location, Aabb)>,
    victim_lateral_moved: bool,
    findings: &mut Vec<CombatFinding>,
) {
    let mut target_yaw_err = 0.0_f32;
    let mut target_pitch_err = 0.0_f32;
    let mut flags = 0u8;

    if let Some((_vloc, vaabb)) = tracked_victim {
        let eye = eye_position_for_protocol(
            attacker_loc,
            player.sneaking,
            player.protocol_version,
        );
        let vc = vaabb.center();
        let dx = vc.0 - eye.0;
        let dy = vc.1 - eye.1;
        let dz = vc.2 - eye.2;
        let hdist = dx.hypot(dz);
        if hdist > 0.25 && hdist <= 12.0 {
            let target_yaw = (-dx).atan2(dz).to_degrees();
            let target_pitch = (-dy).atan2(hdist).to_degrees();
            target_yaw_err = wrap_angle_deg(target_yaw - f64::from(new_yaw)) as f32;
            target_pitch_err = (target_pitch - f64::from(new_pitch)) as f32;
            flags |= AIM_ML_FLAG_HAS_TARGET;
            if victim_lateral_moved {
                flags |= AIM_ML_FLAG_VICTIM_MOVED;
            }
        }
    }
    if player.kb_grace_ticks > 0 {
        flags |= AIM_ML_FLAG_IN_KB;
    }
    if player.pending_teleport.is_some() && player.pending_teleport_ticks > 0 {
        flags |= AIM_ML_FLAG_TELEPORT_OR_FORCED;
    }

    let ticks_since_attack = if player.last_attack_ms > 0 {
        player
            .client_tick_counter
            .saturating_sub(player.last_attack_client_tick)
            .min(AIM_ML_WINDOW_TICKS as u64) as u16
    } else {
        AIM_ML_WINDOW_TICKS as u16
    };

    let sample = AimTickSample {
        signed_dyaw: signed_dyaw as f32,
        signed_dpitch: signed_dpitch as f32,
        accel_yaw: (signed_dyaw - prev_signed_dyaw) as f32,
        accel_pitch: (signed_dpitch - prev_signed_dpitch) as f32,
        target_yaw_err,
        target_pitch_err,
        ticks_since_attack,
        flags,
    };

    let tick = player.client_tick_counter;
    player.aim_ml_ring.push_tick(tick, sample);
    if let Some(window) = player.aim_ml_ring.take_ready_window(tick) {
        let res = evaluate_aim_window(&window);
        if res.probability >= AIM_ML_DEFAULT_THRESHOLD {
            player.aim_ml_ring.ml_aim_buffer = (player.aim_ml_ring.ml_aim_buffer + 1.0).min(8.0);
            if player.aim_ml_ring.ml_aim_buffer >= 3.0 {
                player.aim_ml_ring.ml_aim_buffer = 1.5;
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 1.5,
                    detail_en: format!(
                        "KillAura (Aim-ML/{} p={:.3})",
                        res.dominant_signal, res.probability
                    ),
                    detail_zh: format!(
                        "AI视角异常 (Aim-ML/{} p={:.3})",
                        res.dominant_signal, res.probability
                    ),
                    force_cancel: false,
                });
            }
        } else if res.probability < 0.50 {
            player.aim_ml_ring.ml_aim_buffer = (player.aim_ml_ring.ml_aim_buffer - 0.5).max(0.0);
        }
    }
}

/// Evaluates rotation packets with the current tick's `attacker_loc` (eliminating 1-tick parallax
/// against stale `player.location`) and an optional live `tracked_victim` `(location, aabb)`
/// snapshot for active-combat `Aim-Lock`, `Aim-Track`, `Aim-Reversal`, `Aim-SnapStop`, local
/// 32-tick `Aim-ML`, and out-of-combat bridging `Scaffold (RotGCD / SnapBack)` detection alongside
/// Silent-Aim and GCD checks.
#[allow(clippy::too_many_arguments)]
pub fn analyze_rotation_packet_with_target(
    player: &mut PlayerCheckData,
    attacker_loc: &Location,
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
    let in_bridging = player.last_bridge_place_ms > 0
        && now_ms.saturating_sub(player.last_bridge_place_ms) <= 1_500
        && player.recent_bridge_places >= 3;
    let idle_rot_gap = (player.last_movement_packet_ms > 0
        && now_ms.saturating_sub(player.last_movement_packet_ms) > 120)
        || (player.has_received_movement && player.prev_move_packet_dt_ms > 120);
    let eff_tick = if player.client_tick_counter > 0 {
        player.client_tick_counter
    } else {
        (now_ms / 50).max(1)
    };

    // Guard Aim-ML and Aim-SnapStop against > 120ms movement packet gaps (e.g. 1.21.4 1Hz
    // stationary heartbeat compression).
    if idle_rot_gap && !is_dup_posrot {
        player.aim_ml_ring.mark_truncation();
        player.snap_stop_armed = false;
    }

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
    if let Some((_, _, armed_tick)) = player.scaffold_snapback_arm {
        if eff_tick > armed_tick.saturating_add(2) {
            player.scaffold_snapback_arm = None;
            player.scaffold_snapback_buffer = (player.scaffold_snapback_buffer - 0.5).max(0.0);
        }
    }

    if dyaw < 1e-6 && dpitch < 1e-6 {
        // Aim-SnapStop: a >= 45° snap tightly aligned onto the victim immediately followed
        // by an exact zero-velocity dead stop (`dyaw == 0 && dpitch == 0`) during combat.
        // Never trigger on 1.17+ duplicate PosRot packets or after idle rotation gaps (`> 120ms`).
        if !is_dup_posrot {
            let prev_dy = f64::from(player.prev_delta_yaw);
            let prev_dp = f64::from(player.prev_delta_pitch);
            if in_combat && !idle_rot_gap && player.snap_stop_armed {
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

            let mut ml_victim_moved = false;
            if in_combat {
                if let Some((_vloc, vaabb)) = tracked_victim {
                    let eye = eye_position_for_protocol(
                        attacker_loc,
                        player.sneaking,
                        player.protocol_version,
                    );
                    let vc = vaabb.center();
                    let hdist = (vc.0 - eye.0).hypot(vc.2 - eye.2);
                    if (1.2..=5.0).contains(&hdist) {
                        let cur_victim_id = player
                            .last_switch_target
                            .map_or(EntityId(0), |(id, _, _, _)| id);
                        let lat_vel = match player.prev_victim_pos {
                            Some((prev_id, px, _py, pz)) if prev_id == cur_victim_id => {
                                let vc_dx = vc.0 - px;
                                let vc_dz = vc.2 - pz;
                                let right_x = -(vc.2 - eye.2) / hdist;
                                let right_z = (vc.0 - eye.0) / hdist;
                                Some(vc_dx * right_x + vc_dz * right_z)
                            }
                            _ => None,
                        };
                        if let Some(lv) = lat_vel {
                            ml_victim_moved = lv.abs() >= 0.05;
                            if lv.abs() >= 0.10 {
                                let prev_lat = player.prev_victim_world_lat_vel;
                                if player.prev_victim_lat_vel_tick > 0
                                    && prev_lat.abs() >= 0.10
                                    && prev_lat * lv < 0.0
                                    && player.aim_reversal_buffer > 0.0
                                {
                                    player.aim_reversal_buffer =
                                        (player.aim_reversal_buffer - 0.75).max(0.0);
                                }
                                player.prev_victim_world_lat_vel = lv;
                                player.prev_victim_lat_vel_tick = eff_tick;
                            }
                        } else {
                            player.prev_victim_world_lat_vel = 0.0;
                            player.prev_victim_lat_vel_tick = 0;
                        }
                        player.prev_victim_pos = Some((cur_victim_id, vc.0, vc.1, vc.2));
                        let target_yaw = (-(vc.0 - eye.0)).atan2(vc.2 - eye.2).to_degrees();
                        player.prev_victim_bearing_yaw = Some(target_yaw);
                    } else {
                        player.prev_victim_bearing_yaw = None;
                        player.prev_victim_pos = None;
                        player.prev_target_dyaw = 0.0;
                        player.prev_target_dyaw_tick = 0;
                        player.prev_victim_world_lat_vel = 0.0;
                        player.prev_victim_lat_vel_tick = 0;
                    }
                } else {
                    player.prev_victim_bearing_yaw = None;
                    player.prev_victim_pos = None;
                    player.prev_target_dyaw = 0.0;
                    player.prev_target_dyaw_tick = 0;
                    player.prev_victim_world_lat_vel = 0.0;
                    player.prev_victim_lat_vel_tick = 0;
                }
            }

            player.prev_delta_yaw = 0.0;
            player.prev_delta_pitch = 0.0;
            push_and_eval_aim_ml(
                player,
                attacker_loc,
                new_yaw,
                new_pitch,
                0.0,
                0.0,
                prev_dy,
                prev_dp,
                tracked_victim,
                ml_victim_moved,
                &mut findings,
            );
        }
        if !in_combat {
            player.prev_victim_bearing_yaw = None;
            player.prev_victim_pos = None;
            player.prev_target_dyaw = 0.0;
            player.prev_target_dyaw_tick = 0;
            player.prev_victim_world_lat_vel = 0.0;
            player.prev_victim_lat_vel_tick = 0;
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

    // 0D. Out-of-Combat Bridging Silent Snap-Back (`Scaffold (SnapBack)`):
    //     if a >= 45° yaw turn precedes a bridge placement and snaps back within <= 2.5° yaw
    //     AND <= 1.5° pitch of the pre-turn heading in 1–2 ticks, buffer and flag CheckType::Scaffold
    //     at >= 3.0. Allows looking straight down (`|pitch| >= 85°`) on the intermediate place tick
    //     and Vanilla 1.8.9 `C08`-before-`C03` tick ordering (`last_bridge_place_tick + 1 >= armed_tick`).
    if in_combat {
        player.scaffold_snapback_arm = None;
    } else if !is_dup_posrot {
        let mut scaffold_sb_matched = false;
        if let Some((pre_turn_yaw, pre_turn_pitch, armed_tick)) = player.scaffold_snapback_arm {
            if pre_turn_pitch.abs() < 85.0 && new_pitch.abs() < 85.0 {
                let dt_ticks = eff_tick.saturating_sub(armed_tick);
                let placed_in_window = player.last_bridge_place_ms > 0
                    && now_ms.saturating_sub(player.last_bridge_place_ms) <= 250
                    && ((player.last_bridge_place_tick > 0
                        && player.last_bridge_place_tick.saturating_add(1) >= armed_tick
                        && player.last_bridge_place_tick <= eff_tick)
                        || (player.last_bridge_place_tick == 0
                            && now_ms.saturating_sub(player.last_bridge_place_ms) <= 150));
                if (1..=2).contains(&dt_ticks) && dyaw >= 45.0 && placed_in_window {
                    let back_err =
                        wrap_angle_deg(f64::from(new_yaw) - f64::from(pre_turn_yaw)).abs();
                    let pitch_back_err = (f64::from(new_pitch) - f64::from(pre_turn_pitch)).abs();
                    if back_err <= 2.5 && pitch_back_err <= 1.5 {
                        player.scaffold_snapback_arm = None;
                        scaffold_sb_matched = true;
                        player.scaffold_snapback_buffer =
                            (player.scaffold_snapback_buffer + 1.0).min(8.0);
                        if player.scaffold_snapback_buffer >= 3.0 {
                            player.scaffold_snapback_buffer = 1.5;
                            findings.push(CombatFinding {
                                check: CheckType::Scaffold,
                                vl: 2.0,
                                detail_en: format!(
                                    "Scaffold (SnapBack): silent bridging snap-back dyaw={dyaw:.1}° err={back_err:.1}° pitch_err={pitch_back_err:.1}°"
                                ),
                                detail_zh: format!(
                                    "自动搭路静默回正 (Scaffold SnapBack 转角={dyaw:.1}° 误差={back_err:.1}° 俯仰差={pitch_back_err:.1}°)"
                                ),
                                force_cancel: false,
                            });
                        }
                    }
                }
            }
        }
        if !scaffold_sb_matched
            && player.scaffold_snapback_arm.is_none()
            && prev_pitch.abs() < 85.0
            && dyaw >= 45.0
        {
            player.scaffold_snapback_arm = Some((prev_yaw, prev_pitch, eff_tick));
        }
    }

    // 1. Quantization-Residual Mouse Sensitivity Analysis (`Aim-GCD` & `Scaffold (RotGCD)`)
    //    Replaces pairwise Euclidean `x % y` (which amplifies multi-frame 144–600 FPS `f32`
    //    rounding noise by Bézout's identity) with direct quantization residuals
    //    `|delta - round(delta / Q) * Q|`. Never accumulates `bad_gcd_buffer` out of combat,
    //    and adds at most `+1.0` total per movement tick across pitch/yaw.
    if !is_dup_posrot && !idle_rot_gap {
        let unclamped_pitch = new_pitch.abs() < 85.0 && prev_pitch.abs() < 85.0;
        let safe_yaw_mag = new_yaw.abs() < 512.0 && prev_yaw.abs() < 512.0;

        let raw_smooth_pitch =
            is_smooth_cinematic_decay(&player.yaw_history, signed_dpitch, false);
        let raw_smooth_yaw = is_smooth_cinematic_decay(&player.yaw_history, signed_dyaw, true);

        if !in_combat && !in_bridging {
            if raw_smooth_yaw || raw_smooth_pitch {
                player.cinematic_pre_combat_ticks =
                    player.cinematic_pre_combat_ticks.saturating_add(1).min(40);
            } else {
                player.cinematic_pre_combat_ticks =
                    player.cinematic_pre_combat_ticks.saturating_sub(1);
            }
        } else if in_bridging && !(raw_smooth_yaw || raw_smooth_pitch) {
            player.cinematic_pre_combat_ticks =
                player.cinematic_pre_combat_ticks.saturating_sub(1);
        }

        // Reject cinematic exemption for exponential-smoothing AimAssist converging onto a tracked
        // combat target when smooth cinematic motion was NOT observed prior to combat (< 6 ticks).
        let mut reject_cinematic_for_target = false;
        if in_combat && player.cinematic_pre_combat_ticks < 6 {
            if let Some((_vloc, vaabb)) = tracked_victim {
                let eye = eye_position_for_protocol(
                    attacker_loc,
                    player.sneaking,
                    player.protocol_version,
                );
                let vc = vaabb.center();
                let hdist = (vc.0 - eye.0).hypot(vc.2 - eye.2);
                if hdist > 0.5 {
                    let target_yaw = (-(vc.0 - eye.0)).atan2(vc.2 - eye.2).to_degrees();
                    let new_yaw_err = wrap_angle_deg(target_yaw - f64::from(new_yaw));
                    let prev_yaw_err = wrap_angle_deg(target_yaw - f64::from(prev_yaw));
                    let converging = new_yaw_err.abs() < prev_yaw_err.abs()
                        && prev_yaw_err.abs() <= 35.0
                        && signed_dyaw * prev_yaw_err > 0.0;
                    if new_yaw_err.abs() <= 2.5 || converging {
                        reject_cinematic_for_target = true;
                    }
                }
            }
        }
        let reject_cinematic_for_bridging = in_bridging && player.cinematic_pre_combat_ticks < 6;

        let smooth_pitch =
            raw_smooth_pitch && !reject_cinematic_for_target && !reject_cinematic_for_bridging;
        let smooth_yaw =
            raw_smooth_yaw && !reject_cinematic_for_target && !reject_cinematic_for_bridging;

        let pitch_eligible = unclamped_pitch && !smooth_pitch && dpitch > 0.03 && dpitch < 12.0;
        let yaw_eligible = safe_yaw_mag && !smooth_yaw && dyaw > 0.05 && dyaw < 15.0;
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
            // Never accumulate `bad_gcd_buffer` out of combat.
            player.bad_gcd_buffer = (player.bad_gcd_buffer - 0.5).max(0.0);

            if in_bridging {
                // Out-of-combat bridging quantization check (`Scaffold (RotGCD)`) using its own
                // dedicated `scaffold_rot_gcd_buffer`.
                let (pitch_outcome, yaw_outcome) = eval_gcd_axes(
                    player,
                    dpitch,
                    dyaw,
                    new_yaw,
                    prev_yaw,
                    pitch_eligible,
                    yaw_eligible,
                    tol_p,
                    &pitch_buf,
                    pitch_len,
                );
                let combined_fail = match (pitch_outcome, yaw_outcome) {
                    (GcdAxisOutcome::Fail(axis, res, d), _) => Some((axis, res, d)),
                    (_, GcdAxisOutcome::Fail(axis, res, d)) => Some((axis, res, d)),
                    _ => None,
                };
                if let Some((axis, res, delta_val)) = combined_fail {
                    player.scaffold_rot_gcd_buffer =
                        (player.scaffold_rot_gcd_buffer + 1.0).min(12.0);
                    if player.scaffold_rot_gcd_buffer >= 8.0 {
                        player.scaffold_rot_gcd_buffer = 4.5;
                        findings.push(CombatFinding {
                            check: CheckType::Scaffold,
                            vl: 2.0,
                            detail_en: format!(
                                "Scaffold (RotGCD): non-quantized bridging rotation ({axis}) res={res:.6} delta={delta_val:.4}"
                            ),
                            detail_zh: format!(
                                "自动搭路非鼠标量化视角 (Scaffold RotGCD {axis}) 残差={res:.6} delta={delta_val:.4}"
                            ),
                            force_cancel: false,
                        });
                    }
                } else if matches!(pitch_outcome, GcdAxisOutcome::Pass)
                    || matches!(yaw_outcome, GcdAxisOutcome::Pass)
                {
                    player.scaffold_rot_gcd_buffer =
                        (player.scaffold_rot_gcd_buffer - 0.75).max(0.0);
                }
            } else {
                // Silently track live sensitivity changes out of combat and decay scaffold buffer.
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
                player.scaffold_rot_gcd_buffer = (player.scaffold_rot_gcd_buffer - 0.5).max(0.0);
            }
        } else {
            let (pitch_outcome, yaw_outcome) = eval_gcd_axes(
                player,
                dpitch,
                dyaw,
                new_yaw,
                prev_yaw,
                pitch_eligible,
                yaw_eligible,
                tol_p,
                &pitch_buf,
                pitch_len,
            );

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

    // 3. Target-Aware Zero-Lag `Aim-Lock`, Offset-Invariant `Aim-Track`, Sub-Human `Aim-Reversal`,
    //    and `Aim-SnapStop` (skipped on 1.17+ duplicate PosRot)
    let mut ml_victim_lateral_moved = false;
    if in_combat && !is_dup_posrot {
        if let Some((_vloc, vaabb)) = tracked_victim {
            let eye = eye_position_for_protocol(
                attacker_loc,
                player.sneaking,
                player.protocol_version,
            );
            let vc = vaabb.center();
            let hdist = (vc.0 - eye.0).hypot(vc.2 - eye.2);

            if player.snap_stop_armed {
                if !idle_rot_gap && dyaw < 0.04 && dpitch < 0.04 {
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
            player.snap_stop_armed = !idle_rot_gap && ang_jump >= 45.0 && tight_target_align;

            if (1.2..=5.0).contains(&hdist) {
                let cur_victim_id = player
                    .last_switch_target
                    .map_or(EntityId(0), |(id, _, _, _)| id);
                let dir_x = (vc.0 - eye.0) / hdist;
                let dir_z = (vc.2 - eye.2) / hdist;
                // Unit horizontal perpendicular vector (`right`) to `eye -> vc`.
                let right_x = -dir_z;
                let right_z = dir_x;
                let victim_world_lat_vel = match player.prev_victim_pos {
                    Some((prev_id, px, _py, pz)) if prev_id == cur_victim_id => {
                        let vc_dx = vc.0 - px;
                        let vc_dz = vc.2 - pz;
                        Some(vc_dx * right_x + vc_dz * right_z)
                    }
                    _ => None,
                };
                let same_victim_pos = victim_world_lat_vel.is_some();
                let lat_vel = victim_world_lat_vel.unwrap_or(0.0);
                let victim_lateral_moved = same_victim_pos && lat_vel.abs() >= 0.05;
                ml_victim_lateral_moved = victim_lateral_moved;
                player.prev_victim_pos = Some((cur_victim_id, vc.0, vc.1, vc.2));

                // Check whether the attacker reversed horizontal strafe direction (A <-> D switch).
                let (prev_atk_dx, prev_atk_dz) = if let Some(pl) = player.prev_location {
                    let pdx = player.location.x - pl.x;
                    let pdz = player.location.z - pl.z;
                    if pdx * pdx + pdz * pdz > 1e-8 {
                        (pdx, pdz)
                    } else {
                        (player.velocity.0, player.velocity.2)
                    }
                } else {
                    (player.velocity.0, player.velocity.2)
                };
                let atk_dx = attacker_loc.x - player.location.x;
                let atk_dz = attacker_loc.z - player.location.z;
                let attacker_reversed = (prev_atk_dx * atk_dx + prev_atk_dz * atk_dz) < -1e-4;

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

                            // 3b. Offset-Invariant `Aim-Track`: requires victim world-space lateral
                            //     speed >= 0.10 b/t and tight vel_err <= 0.30° (strictly negative
                            //     expected drift for any human σ >= 0.45°/tick).
                            if lat_vel.abs() >= 0.10 && target_dyaw.abs() >= 1.5 {
                                let on_hitbox = look_hits_aabb_expanded(
                                    eye, new_yaw, new_pitch, &vaabb, 0.10,
                                );
                                let same_sign = signed_dyaw * target_dyaw > 0.0;

                                if on_hitbox && same_sign && vel_err <= 0.30 {
                                    player.aim_track_buffer =
                                        (player.aim_track_buffer + 1.0).min(30.0);
                                    let n_hist = (player.aim_track_buffer.floor() as usize)
                                        .min(player.yaw_history.len() + 1)
                                        .max(1);
                                    let mut window_sum = dyaw;
                                    for &(hy, _) in player
                                        .yaw_history
                                        .iter()
                                        .rev()
                                        .take(n_hist.saturating_sub(1))
                                    {
                                        window_sum += f64::from(hy).abs();
                                    }
                                    let tracked_angle = if player.aim_track_buffer
                                        <= (player.yaw_history.len() + 1) as f64
                                    {
                                        window_sum
                                    } else {
                                        (window_sum / (n_hist as f64)) * player.aim_track_buffer
                                    };
                                    if player.aim_track_buffer >= 14.0 && tracked_angle >= 35.0 {
                                        player.aim_track_buffer = 7.0;
                                        findings.push(CombatFinding {
                                            check: CheckType::KillAura,
                                            vl: 2.0,
                                            detail_en: format!(
                                                "KillAura (Aim-Track): offset-invariant velocity match vel_err={vel_err:.2}° angle={tracked_angle:.1}°"
                                            ),
                                            detail_zh: format!(
                                                "偏移无关等速跟瞄 (Aim-Track 速度差={vel_err:.2}° 追踪角={tracked_angle:.1}°)"
                                            ),
                                            force_cancel: false,
                                        });
                                    }
                                } else if !on_hitbox || !same_sign || vel_err > 0.80 {
                                    player.aim_track_buffer =
                                        (player.aim_track_buffer - 1.25).max(0.0);
                                } else {
                                    player.aim_track_buffer =
                                        (player.aim_track_buffer - 0.75).max(0.0);
                                }
                            }
                        }

                        // 3c. Sub-human world-space lateral `Aim-Reversal` (`<= 2` ticks reaction):
                        //     strictly gated on victim's own world-space lateral velocity flipping
                        //     sign (`>= +0.10` <-> `<= -0.10` b/t), attacker NOT reversing strafe,
                        //     and tight `vel_err <= 0.8°`. Decays -0.75 on any non-matching victim
                        //     reversal so human reaction delays cannot ratchet.
                        let prev_lat = player.prev_victim_world_lat_vel;
                        let victim_world_reversed = player.prev_victim_lat_vel_tick > 0
                            && eff_tick.saturating_sub(player.prev_victim_lat_vel_tick) <= 2
                            && prev_lat.abs() >= 0.10
                            && lat_vel.abs() >= 0.10
                            && prev_lat * lat_vel < 0.0;
                        let victim_world_slow_reversed = player.prev_victim_lat_vel_tick > 0
                            && eff_tick.saturating_sub(player.prev_victim_lat_vel_tick) > 2
                            && prev_lat.abs() >= 0.10
                            && lat_vel.abs() >= 0.10
                            && prev_lat * lat_vel < 0.0;

                        if victim_world_reversed && !attacker_reversed {
                            let mut aim_reversal_matched = false;
                            let ptd = f64::from(player.prev_target_dyaw);
                            let bearing_reversed = player.prev_target_dyaw_tick > 0
                                && eff_tick.saturating_sub(player.prev_target_dyaw_tick) <= 2
                                && ptd.abs() >= 1.5
                                && target_dyaw.abs() >= 1.5
                                && target_dyaw.abs() <= 35.0
                                && ptd * target_dyaw < 0.0;
                            if bearing_reversed {
                                let on_hitbox = look_hits_aabb_expanded(
                                    eye, new_yaw, new_pitch, &vaabb, 0.10,
                                );
                                let same_sign = signed_dyaw * target_dyaw > 0.0;
                                let vel_err = (signed_dyaw - target_dyaw).abs();
                                let mut player_was_old_dir =
                                    prev_signed_dyaw * ptd > 0.0 && prev_signed_dyaw.abs() >= 0.8;
                                if !player_was_old_dir {
                                    for &(hy, _) in player.yaw_history.iter().rev().take(2) {
                                        let h = f64::from(hy);
                                        if h * ptd > 0.0 && h.abs() >= 0.8 {
                                            player_was_old_dir = true;
                                            break;
                                        }
                                    }
                                }
                                if on_hitbox && same_sign && player_was_old_dir && vel_err <= 0.8 {
                                    aim_reversal_matched = true;
                                    player.aim_reversal_buffer =
                                        (player.aim_reversal_buffer + 2.5).min(12.0);
                                    if player.aim_reversal_buffer >= 7.5 {
                                        player.aim_reversal_buffer = 4.0;
                                        findings.push(CombatFinding {
                                            check: CheckType::KillAura,
                                            vl: 2.5,
                                            detail_en: format!(
                                                "KillAura (Aim-Reversal): sub-human lateral reversal ({ptd:.1}° -> {target_dyaw:.1}°)"
                                            ),
                                            detail_zh: format!(
                                                "非人类瞬时反向跟瞄 (Aim-Reversal {ptd:.1}° -> {target_dyaw:.1}°)"
                                            ),
                                            force_cancel: false,
                                        });
                                    }
                                }
                            }
                            if !aim_reversal_matched && player.aim_reversal_buffer > 0.0 {
                                player.aim_reversal_buffer =
                                    (player.aim_reversal_buffer - 0.75).max(0.0);
                            }
                        } else if victim_world_slow_reversed && player.aim_reversal_buffer > 0.0 {
                            player.aim_reversal_buffer =
                                (player.aim_reversal_buffer - 0.75).max(0.0);
                        }

                        if lat_vel.abs() >= 0.10 {
                            player.prev_victim_world_lat_vel = lat_vel;
                            player.prev_victim_lat_vel_tick = eff_tick;
                        }
                        if victim_lateral_moved
                            && target_dyaw.abs() >= 1.5
                            && target_dyaw.abs() <= 35.0
                        {
                            player.prev_target_dyaw = target_dyaw as f32;
                            player.prev_target_dyaw_tick = eff_tick;
                        }
                    }
                } else {
                    player.prev_target_dyaw = 0.0;
                    player.prev_target_dyaw_tick = 0;
                    player.prev_victim_world_lat_vel = 0.0;
                    player.prev_victim_lat_vel_tick = 0;
                }
                player.prev_victim_bearing_yaw = Some(target_yaw);
            } else {
                player.prev_victim_bearing_yaw = None;
                player.prev_victim_pos = None;
                player.prev_target_dyaw = 0.0;
                player.prev_target_dyaw_tick = 0;
                player.prev_victim_world_lat_vel = 0.0;
                player.prev_victim_lat_vel_tick = 0;
            }
        } else {
            player.snap_stop_armed = false;
            player.prev_victim_bearing_yaw = None;
            player.prev_victim_pos = None;
            player.prev_target_dyaw = 0.0;
            player.prev_target_dyaw_tick = 0;
            player.prev_victim_world_lat_vel = 0.0;
            player.prev_victim_lat_vel_tick = 0;
        }
    } else if !is_dup_posrot {
        player.snap_stop_armed = false;
        player.prev_victim_bearing_yaw = None;
        player.prev_victim_pos = None;
        player.prev_target_dyaw = 0.0;
        player.prev_target_dyaw_tick = 0;
        player.prev_victim_world_lat_vel = 0.0;
        player.prev_victim_lat_vel_tick = 0;
    }

    if !is_dup_posrot {
        if dyaw > 1e-6 {
            player.prev_delta_yaw = signed_dyaw as f32;
        }
        if dpitch > 1e-6 {
            player.prev_delta_pitch = signed_dpitch as f32;
        }
        player.push_yaw_sample(signed_dyaw as f32, signed_dpitch as f32);
        push_and_eval_aim_ml(
            player,
            attacker_loc,
            new_yaw,
            new_pitch,
            signed_dyaw,
            signed_dpitch,
            prev_signed_dyaw,
            prev_signed_dpitch,
            tracked_victim,
            ml_victim_lateral_moved,
            &mut findings,
        );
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
    check_reach_and_hitbox_tx(
        player,
        None,
        victim_aabbs,
        latest_aabb,
        blocks,
        world,
        now_ms,
    )
}

/// Transaction-tracked melee `Reach`, `FairReach` (anti-Backtrack/FakeLag), and `Hitbox` evaluator.
///
/// When `victim_entity_id` is `Some(vid)` and `vid` is tracked in `player.tracked_entities` with
/// active transaction synchronization, evaluates against the exact `1/32` wire + 3-tick lerp
/// bounding boxes with a tightened **`3.01`** survival reach cap (`5.25` Creative) and enforces
/// CultAC-style `FairReach` clamping (plus a `4.25`-block live-distance hard cap) whenever the
/// attacker's transaction timeline is stalled.
///
/// Falls back transparently to `victim_aabbs` + `latest_aabb` (`3.05` tx-active / `3.18 + ping`
/// inactive) when `victim_entity_id` is `None` or untracked.
#[allow(clippy::too_many_arguments)]
pub fn check_reach_and_hitbox_tx(
    player: &mut PlayerCheckData,
    victim_entity_id: Option<EntityId>,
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

    let tx_data =
        victim_entity_id.and_then(|vid| collect_tx_entity_aabbs(player, vid, latest_aabb, now_ms));
    let active_aabbs: &[Aabb] = match tx_data.as_ref() {
        Some(td) => &td.normal_aabbs,
        None => victim_aabbs,
    };

    let mut min_dist = f64::INFINITY;
    for aabb in std::iter::once(&latest_aabb).chain(active_aabbs.iter()) {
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
    } else if tx_data.is_some() {
        3.01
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

    // Metric 1: Closest-point distance Reach & FairReach anti-Backtrack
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

        // FairReach check: passed unclamped confirmed box ONLY while transactions are stalled?
        if let Some(ref td) = tx_data {
            if td.is_backtrack_stalled {
                let mut fair_min_dist = f64::INFINITY;
                if let Some(ref fair_boxes) = td.fair_aabbs {
                    for aabb in fair_boxes.iter() {
                        let expanded = aabb.expanded(reach_exp, reach_exp, reach_exp);
                        for &eye in eyes.as_slice() {
                            let d = expanded.distance_to_point(eye.0, eye.1, eye.2);
                            if d < fair_min_dist {
                                fair_min_dist = d;
                            }
                        }
                    }
                }
                let live_expanded = latest_aabb.expanded(reach_exp, reach_exp, reach_exp);
                let mut live_min_dist = f64::INFINITY;
                for &eye in eyes.as_slice() {
                    let d = live_expanded.distance_to_point(eye.0, eye.1, eye.2);
                    if d < live_min_dist {
                        live_min_dist = d;
                    }
                }
                if live_min_dist < fair_min_dist {
                    fair_min_dist = live_min_dist;
                }

                let hard_live_cap_failed = !is_creative && live_min_dist > 4.25;
                if fair_min_dist > max_reach || hard_live_cap_failed {
                    let reported_dist = if hard_live_cap_failed {
                        fair_min_dist.max(live_min_dist)
                    } else {
                        fair_min_dist
                    };
                    let oldest_age = td.oldest_unconfirmed_age_ms;
                    player.backtrack_buffer = (player.backtrack_buffer + 1.0).min(8.0);
                    if reported_dist > max_reach + 0.40 || player.backtrack_buffer >= 1.5 {
                        if player.backtrack_buffer >= 1.5 {
                            player.backtrack_buffer = 1.0;
                        }
                        findings.push(CombatFinding {
                            check: CheckType::Reach,
                            vl: 2.0,
                            detail_en: format!(
                                "FairReach: Backtrack/FakeLag reach={reported_dist:.3} (tx_stall={oldest_age}ms)"
                            ),
                            detail_zh: format!(
                                "反回溯/假延迟 (FairReach) 距离={reported_dist:.3} (事务卡顿={oldest_age}ms)"
                            ),
                            force_cancel: true,
                        });
                    } else {
                        // Immediately cancel the unfair backtracked hit while buffering VL.
                        findings.push(CombatFinding {
                            check: CheckType::Reach,
                            vl: 0.0,
                            detail_en: format!(
                                "FairReach: Backtrack/FakeLag cancel reach={reported_dist:.3} (tx_stall={oldest_age}ms)"
                            ),
                            detail_zh: format!(
                                "反回溯拦截 (FairReach) 距离={reported_dist:.3} (事务卡顿={oldest_age}ms)"
                            ),
                            force_cancel: true,
                        });
                    }
                }
            } else if player.backtrack_buffer > 0.0 {
                player.backtrack_buffer = (player.backtrack_buffer - 0.35).max(0.0);
            }
        } else if player.backtrack_buffer > 0.0 {
            player.backtrack_buffer = (player.backtrack_buffer - 0.35).max(0.0);
        }
    }

    // Metric 2: Exact Eye-Ray-to-AABB Hitbox Check
    if min_dist > 0.85 {
        let (looks_buf, looks_len) = candidate_look_vectors(player, now_ms);
        let looks = &looks_buf[..looks_len];
        let ray_max_t = (min_dist + 2.0).clamp(8.0, 64.0);
        let hitbox_slack = hitbox_slack_for_protocol(player.protocol_version);

        let mut ray_hit = false;
        'ray_loop: for (idx, aabb) in std::iter::once(&latest_aabb)
            .chain(active_aabbs.iter().rev())
            .enumerate()
        {
            if idx > 0 && !is_historical_aabb_within_melee_range(aabb, &eyes, player.gamemode) {
                continue;
            }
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
            record_pending_attack_fov(player, active_aabbs, latest_aabb, &eyes, now_ms, true, false);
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

/// Returns `true` if a historical lag-comp / tx-tracked victim AABB lies within plausible melee
/// range of at least one candidate attacker eye (`4.25` blocks Survival / `6.25` blocks Creative),
/// preventing distant pre-teleport ghosts from granting free Hitbox / KillAura FOV passes.
#[inline]
fn is_historical_aabb_within_melee_range(
    aabb: &Aabb,
    eyes: &EyeList,
    gamemode: GameMode,
) -> bool {
    let max_range = if matches!(gamemode, GameMode::Creative | GameMode::Spectator) {
        6.25
    } else {
        4.25
    };
    eyes.as_slice()
        .iter()
        .any(|&(ex, ey, ez)| aabb.distance_to_point(ex, ey, ez) <= max_range)
}

fn record_pending_attack_fov(
    player: &mut PlayerCheckData,
    victim_aabbs: &[Aabb],
    latest_aabb: Aabb,
    eyes: &EyeList,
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
    for aabb in victim_aabbs {
        if is_historical_aabb_within_melee_range(aabb, eyes, player.gamemode) {
            pending_boxes.push(*aabb);
        }
    }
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

    // 1b. 3-Tier AutoBlock (AB-1 item/sword-block overlap, AB-2 1.8.9 same-tick RELEASE->Attack,
    //     AB-3 robotic 1-tick sword-block cadence) and InvAttack (with RTT + 200ms grace).
    let is_creative_or_spec = matches!(player.gamemode, GameMode::Creative | GameMode::Spectator);
    let is_1_8_sword_block =
        player.protocol_version < 107 && player.last_use_kind == ItemUseKind::SwordBlock;
    let ab1_overlap = if is_1_8_sword_block {
        (player.has_received_movement && player.client_tick_counter >= player.last_use_start_tick)
            || player.client_tick_counter > player.last_use_start_tick
            || (player.client_tick_counter == 0
                && player.using_item_since_ms > 0
                && now_ms.saturating_sub(player.using_item_since_ms) >= 50)
    } else {
        player.using_item_since_ms > 0 && now_ms.saturating_sub(player.using_item_since_ms) >= 120
    };
    if !is_creative_or_spec && player.using_item && ab1_overlap {
        player.autoblock_buffer = (player.autoblock_buffer + 1.0).min(8.0);
        if player.autoblock_buffer >= 2.0 {
            player.autoblock_buffer = 1.0;
            let elapsed = now_ms.saturating_sub(player.using_item_since_ms);
            findings.push(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.5,
                detail_en: if is_1_8_sword_block {
                    format!(
                        "KillAura (AutoBlock): attacked entity while sword-blocking ({elapsed}ms)"
                    )
                } else {
                    format!("AutoBlock: attacked entity while using item ({elapsed}ms)")
                },
                detail_zh: format!("使用物品/格挡同时攻击 (AutoBlock, 持续={elapsed}ms)"),
                force_cancel: true,
            });
        }
    } else if player.autoblock_buffer > 0.0 {
        player.autoblock_buffer = (player.autoblock_buffer - 0.5).max(0.0);
    }

    // AB-2: Vanilla 1.8.9 `if/else` impossibility — `RELEASE_USE_ITEM -> Attack` on same tick.
    let same_tick_ab2_dup = player.client_tick_counter > 0
        && player.last_attack_for_reblock_tick == player.client_tick_counter
        && player.last_attack_ms > 0
        && now_ms.saturating_sub(player.last_attack_ms) < 45;
    if !is_creative_or_spec
        && player.protocol_version < 107
        && player.has_received_movement
        && player.timer_stall_grace_ticks == 0
        && player.timer_pause_credit_ms < 50.0
        && player.last_use_release_ms > 0
    {
        if player.last_use_release_tick == player.client_tick_counter
            && now_ms.saturating_sub(player.last_use_release_ms) < 45
        {
            if !same_tick_ab2_dup {
                player.autoblock_same_tick_buf = (player.autoblock_same_tick_buf + 1.0).min(8.0);
                if player.autoblock_same_tick_buf >= 3.0 {
                    player.autoblock_same_tick_buf = 1.5;
                    let rel_dt = now_ms.saturating_sub(player.last_use_release_ms);
                    findings.push(CombatFinding {
                        check: CheckType::KillAura,
                        vl: 2.5,
                        detail_en: format!(
                            "KillAura (AutoBlock-SameTick): attacked on same tick as RELEASE_USE_ITEM ({rel_dt}ms)"
                        ),
                        detail_zh: format!(
                            "同Tick取消格挡并攻击 (AutoBlock-SameTick, {rel_dt}ms)"
                        ),
                        force_cancel: true,
                    });
                }
            }
        } else if player.client_tick_counter > player.last_use_release_tick
            && player.autoblock_same_tick_buf > 0.0
        {
            player.autoblock_same_tick_buf = (player.autoblock_same_tick_buf - 0.5).max(0.0);
        }
    }

    // AB-3 bookkeeping: break robotic reblock streak if prior attack did not reblock on same tick
    // or after > 1.5s combat pause, then arm current tick for `record_autoblock_reblock`.
    if dt_since_last_attack > 1_500
        || (player.last_attack_for_reblock_tick > 0
            && player.client_tick_counter > player.last_attack_for_reblock_tick)
    {
        player.autoblock_cycle_gaps.clear();
    }
    player.last_attack_for_reblock_tick = player.client_tick_counter;
    if let Some(cadence_finding) = evaluate_autoblock_cadence(player) {
        findings.push(cadence_finding);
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

        'fov_loop: for (idx, aabb) in std::iter::once(&latest_aabb)
            .chain(victim_aabbs.iter().rev())
            .enumerate()
        {
            if idx > 0 && !is_historical_aabb_within_melee_range(aabb, &eyes, player.gamemode) {
                continue;
            }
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
            record_pending_attack_fov(player, victim_aabbs, latest_aabb, &eyes, now_ms, false, true);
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
    let target_switched = player
        .last_switch_target
        .is_some_and(|(prev_id, _, _, _)| prev_id != victim_entity_id);
    player.aim_ml_ring.mark_pending_attack(target_switched);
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

    // 5. 3D Multi-Box Wall Occlusion (skips overlapping bodies `<= 0.8`), with per-tick dedup
    //    gated strictly on `has_received_movement && client_tick_counter > 0`.
    if min_center_dist > 0.8 {
        let can_dedup = player.has_received_movement && player.client_tick_counter > 0;
        let cached_occluded = if can_dedup {
            player.last_wall_occ_check.and_then(
                |(prev_tick, prev_vid, prev_ms, prev_sneak, prev_occ)| {
                    if prev_tick == player.client_tick_counter
                        && prev_vid == victim_entity_id
                        && prev_sneak == player.sneaking
                        && now_ms.saturating_sub(prev_ms) < 45
                    {
                        Some(prev_occ)
                    } else {
                        None
                    }
                },
            )
        } else {
            None
        };

        if let Some(prev_occ) = cached_occluded {
            // Same-tick duplicate attack: never double-increment `killaura_wall_buffer` (prevents
            // butterfly double-click instant FP) and never double-decay it (prevents 1-tick spam
            // buffer-wipe bypass). Only return `force_cancel` if occluded and buffer >= 1.8.
            if prev_occ && player.killaura_wall_buffer >= 1.8 {
                findings.push(CombatFinding {
                    check: CheckType::KillAura,
                    vl: 0.0,
                    detail_en: "Attacked target through solid obstacle/wall (same-tick cancel)"
                        .to_string(),
                    detail_zh: "隔实体墙体攻击目标 (同Tick拦截)".to_string(),
                    force_cancel: true,
                });
            }
        } else {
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

            let occ = is_attack_occluded_3d(
                &eyes,
                victim_aabbs,
                latest_aabb,
                occ_blocks,
                world,
                player.protocol_version,
            );
            if can_dedup {
                player.last_wall_occ_check = Some((
                    player.client_tick_counter,
                    victim_entity_id,
                    now_ms,
                    player.sneaking,
                    occ,
                ));
            }

            if occ {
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
    }

    // Advance look/attack state so one legitimate turn + steady clicks never flags Snap.
    player.prev_tick_angles = Some((player.location.yaw, player.location.pitch, now_ms));
    player.last_attack_angles = Some((player.location.yaw, player.location.pitch));
    player.last_attack_tick = current_tick;
    player.last_attack_client_tick = player.client_tick_counter;
    player.last_attack_ms = now_ms;

    findings
}

/// Records a 1.8.9 `SwordBlock` start following a combat attack (called by `engine.rs` when
/// `SwordBlock` starts on `client_tick_counter == last_attack_for_reblock_tick`) and evaluates
/// AB-3 robotic 1-tick sword-block cadence (`AutoBlock-Cadence`).
pub fn record_autoblock_reblock(
    player: &mut PlayerCheckData,
    now_ms: u64,
) -> Option<CombatFinding> {
    if matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
        || player.protocol_version >= 107
        || player.timer_stall_grace_ticks > 0
        || player.timer_pause_credit_ms >= 50.0
    {
        return None;
    }
    if player.last_attack_for_reblock_tick == 0 || player.last_use_release_tick == 0 {
        return None;
    }

    let reblock_same_tick = player.client_tick_counter == player.last_attack_for_reblock_tick
        && (player.last_attack_ms == 0 || now_ms.saturating_sub(player.last_attack_ms) < 45);
    let rel_to_atk = player
        .last_attack_for_reblock_tick
        .saturating_sub(player.last_use_release_tick)
        .min(u16::MAX as u64) as u16;
    let hold_ticks = player.last_use_hold_ticks;

    // Consume `last_attack_for_reblock_tick` so duplicate same-tick BlockPlace packets cannot double-push.
    player.last_attack_for_reblock_tick = 0;

    while player.autoblock_cycle_gaps.len() >= 12 {
        player.autoblock_cycle_gaps.pop_front();
    }
    player
        .autoblock_cycle_gaps
        .push_back((hold_ticks, rel_to_atk, reblock_same_tick));

    evaluate_autoblock_cadence(player)
}

/// Evaluates `player.autoblock_cycle_gaps` for AB-3 robotic 1.8.9 1-tick AutoBlock cadence.
fn evaluate_autoblock_cadence(player: &mut PlayerCheckData) -> Option<CombatFinding> {
    if matches!(player.gamemode, GameMode::Creative | GameMode::Spectator)
        || player.protocol_version >= 107
        || player.autoblock_cycle_gaps.len() < 10
    {
        return None;
    }

    let start = player.autoblock_cycle_gaps.len() - 10;
    let mut holds = [0.0_f64; 10];
    let mut sum = 0.0_f64;
    for (idx, &(hold_ticks, rel_to_atk, reblock_same_tick)) in player
        .autoblock_cycle_gaps
        .iter()
        .skip(start)
        .enumerate()
    {
        if rel_to_atk > 1 || !reblock_same_tick || hold_ticks > 1 {
            return None;
        }
        let h = f64::from(hold_ticks);
        holds[idx] = h;
        sum += h;
    }

    let mean = sum / 10.0;
    let var = holds.iter().map(|&h| (h - mean) * (h - mean)).sum::<f64>() / 10.0;
    let std_dev = var.sqrt();
    if std_dev < 0.25 {
        player.autoblock_cycle_gaps.clear();
        player.autoblock_cadence_buf = (player.autoblock_cadence_buf + 1.0).min(8.0);
        if player.autoblock_cadence_buf >= 2.0 {
            player.autoblock_cadence_buf = 0.0;
            return Some(CombatFinding {
                check: CheckType::KillAura,
                vl: 2.0,
                detail_en: format!(
                    "KillAura (AutoBlock-Cadence): robotic 1-tick sword-block cadence (cycles=10, hold_std={std_dev:.3})"
                ),
                detail_zh: format!(
                    "机械1Tick自动格挡节律 (AutoBlock-Cadence, 10周期, 持盾标准差={std_dev:.3})"
                ),
                force_cancel: false,
            });
        }
    }
    None
}

/// Checks whether ALL candidate attacker eyes are occluded from ALL deduplicated victim AABBs
/// using exact 3D multi-box DDA traversal ([`segment_blocked_by_3d_boxes`]) backed by a
/// single-sample stack [`RaycastWorldCache`] (`<= 4` chunk locks total, zero heap allocations).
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

    const MAX_OCCLUSION_BOX_RANGE: f64 = 6.0;
    let in_melee_range = |aabb: &Aabb| {
        eyes.as_slice()
            .iter()
            .any(|&(ex, ey, ez)| aabb.distance_to_point(ex, ey, ez) <= MAX_OCCLUSION_BOX_RANGE)
    };

    // Stack-cluster up to `MAX_OCCLUSION_AABBS` distinct in-range AABBs (`latest_aabb` first,
    // newest-first), skipping any out-of-reach historical box (`> 6.0` blocks from every candidate
    // eye) so a pre-teleport ghost cannot grant open-air LOS or blow up `RaycastWorldCache`.
    let mut clustered = [latest_aabb; MAX_OCCLUSION_AABBS];
    let mut clustered_len = usize::from(in_melee_range(&latest_aabb));
    for aabb in victim_aabbs.iter().rev() {
        if clustered_len >= MAX_OCCLUSION_AABBS {
            break;
        }
        if !in_melee_range(aabb) {
            continue;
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
    if clustered_len == 0 {
        clustered[0] = latest_aabb;
        clustered_len = 1;
    }
    let boxes = &clustered[..clustered_len];

    // Compute union bounding box of `eyes` and clustered victim `boxes` expanded by 1.0 block
    // margin (plus Pass 3's 0.08/0.05 peek offset), then sample ONCE into the 3 KB stack cache.
    let mut min_xf = f64::INFINITY;
    let mut min_yf = f64::INFINITY;
    let mut min_zf = f64::INFINITY;
    let mut max_xf = f64::NEG_INFINITY;
    let mut max_yf = f64::NEG_INFINITY;
    let mut max_zf = f64::NEG_INFINITY;
    for &(ex, ey, ez) in eyes.as_slice() {
        min_xf = min_xf.min(ex);
        min_yf = min_yf.min(ey);
        min_zf = min_zf.min(ez);
        max_xf = max_xf.max(ex);
        max_yf = max_yf.max(ey);
        max_zf = max_zf.max(ez);
    }
    for b in boxes {
        min_xf = min_xf.min(b.min_x - 0.08);
        min_yf = min_yf.min(b.min_y - 0.05);
        min_zf = min_zf.min(b.min_z - 0.08);
        max_xf = max_xf.max(b.max_x + 0.08);
        max_yf = max_yf.max(b.max_y + 0.05);
        max_zf = max_zf.max(b.max_z + 0.08);
    }

    let cache = if min_xf.is_finite()
        && min_yf.is_finite()
        && min_zf.is_finite()
        && max_xf.is_finite()
        && max_yf.is_finite()
        && max_zf.is_finite()
    {
        let min_x = (min_xf - 1.0).floor() as i32;
        let min_y = (min_yf - 1.0).floor() as i32;
        let min_z = (min_zf - 1.0).floor() as i32;
        let max_x = (max_xf + 1.0).floor() as i32;
        let max_y = (max_yf + 1.0).floor() as i32;
        let max_z = (max_zf + 1.0).floor() as i32;
        RaycastWorldCache::sample_bounds(blocks, world, min_x, min_y, min_z, max_x, max_y, max_z)
    } else {
        RaycastWorldCache::empty()
    };
    let lookup = OverlayCacheLookup {
        cache: &cache,
        fallback: blocks,
    };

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
                if !segment_blocked_by_3d_boxes(eye, pt, None, &lookup, world, protocol) {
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
                            if !segment_blocked_by_3d_boxes(eye, pt, None, &lookup, world, protocol)
                            {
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
                if !segment_blocked_by_3d_boxes(eye, pt, None, &lookup, world, protocol) {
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
/// `click_history`, and `click_tick_gaps`, increments `total_click_count`, then evaluates all
/// 4 LMB `AutoClicker` detectors.
pub fn record_click_and_check(
    player: &mut PlayerCheckData,
    now_ms: u64,
    max_ping_for_strict_checks_ms: u32,
) -> Vec<CombatFinding> {
    let client_tick = player.client_tick_counter;
    player.total_click_count = player.total_click_count.saturating_add(1);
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

/// Evaluates all 4 independent LMB `AutoClicker` detectors on `player`'s recorded click stream:
/// 1. **Client-Tick CPS & Buffered Wall CPS** (`client_tick_cps > 22` or buffered `wall_cps > 26`
///    via `wall_cps_buffer >= 3.0`, respecting `pause_credit_active` & TCP micro-stalls, zero FP
///    on 16–20 CPS human butterfly clicking).
/// 2. **Sub-millisecond Zero-Variance Bot** (last 45 timestamps, `>= 18` intervals,
///    `20ms <= mean < 150ms`, `std_dev < 1.5ms`, NOT bypassed by spoofed high ping).
/// 3. **Zero-Entropy Constant-Tick Bot** (last 40 tick gaps, `>= 28` contiguous gaps with
///    `0.5 <= mean_gap <= 3.0`, `entropy < 0.15 bits` or `>= 95%` identical gaps with `H < 0.25`).
/// 4. **50/100-Click Statistical Suite** (evaluated every 25 clicks once `total_click_count >= 50`
///    on stack `[f64; 100]`): `UniformRandomizer`, `TickPattern`, `DuplicateBuckets`, and
///    `DoubleClickMacro`.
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

    // Precompute contiguous client-tick gap statistics on the stack over the last 40 gaps
    // (preserving exact invariance for Detectors #2 and #3 with MAX_CLICK_TICK_GAPS = 110).
    const SHORT_CLICK_WINDOW: usize = 45;
    const SHORT_GAP_WINDOW: usize = 40;
    let tick_stats = compute_tick_gap_entropy_window(&player.click_tick_gaps, SHORT_GAP_WINDOW);

    // 2. Sub-millisecond Zero-Variance Bot (sliced to last 45 timestamps)
    let mut variance_flagged = false;
    let eff_rtt = player.tx_tracker.effective_rtt_ms(player.ping_ms);
    let ping_ok = !player.has_ping_sample || eff_rtt <= max_ping_for_strict_checks_ms;
    let tick_gaps_robotic = tick_stats.total >= 18
        && tick_stats.mean_gap >= 0.5
        && tick_stats.mean_gap <= 3.0
        && tick_stats.dominant_ratio >= 0.90;

    let mut stationary_const_bot: Option<(f64, f64, usize)> = None;

    if player.timer_stall_grace_ticks == 0 {
        let mut intervals_buf = [0.0_f64; SHORT_CLICK_WINDOW];
        let mut interval_len = 0usize;
        let mut prev_ts: Option<u64> = None;
        for &ts in player.click_timestamps_ms.iter().rev().take(SHORT_CLICK_WINDOW) {
            if let Some(p) = prev_ts {
                let dt = p.saturating_sub(ts);
                if dt > 500 {
                    break;
                }
                if dt <= 250 && interval_len < SHORT_CLICK_WINDOW {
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
            let trimmed_std_dev = ((sum_sq - max1 - max2).max(0.0) / (n - 2.0)).sqrt();

            let mut trimmed_4_std_dev = f64::INFINITY;
            let mut within_2_5_ratio = 0.0_f64;
            if interval_len >= 20 {
                let mut sorted_buf = [0.0_f64; SHORT_CLICK_WINDOW];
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

                if interval_len >= 28
                    && player.protocol_version >= 107
                    && player.has_received_movement
                    && tick_stats.mean_gap < 0.5
                    && (60.0..=140.0).contains(&mean)
                    && trimmed_4_std_dev < 1.5
                    && std_dev < 15.0
                {
                    // Compute Shannon entropy (bits) across 50ms-quantized bins (0, 50, 100, 150,
                    // 200, 250ms) so low-ping 1.21.4 ~10 CPS humans stay 0 FP while exact constant
                    // bots still flag.
                    let mut bin_counts = [0u32; 6];
                    for &dt in intervals {
                        let bin = (((dt + 25.0) / 50.0).floor() as usize).min(5);
                        bin_counts[bin] += 1;
                    }
                    let mut entropy_50ms_bins = 0.0_f64;
                    for &c in &bin_counts {
                        if c > 0 {
                            let p = f64::from(c) / n;
                            entropy_50ms_bins -= p * p.log2();
                        }
                    }
                    if std_dev < 2.5 || entropy_50ms_bins < 0.15 {
                        stationary_const_bot = Some((mean, trimmed_4_std_dev, interval_len));
                    }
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

    // 4. 50/100-Click Long-Window Statistical Suite (evaluated every 25 clicks once n >= 50
    //    using stack `[f64; 100]` buffers, zero heap allocations).
    if player.timer_stall_grace_ticks == 0
        && player.total_click_count >= 50
        && player
            .total_click_count
            .saturating_sub(player.last_stat_eval_clicks)
            >= 25
    {
        player.last_stat_eval_clicks = player.total_click_count;

        let mut long_iv = [0.0_f64; 100];
        let mut long_n = 0usize;
        let mut prev_ts: Option<u64> = None;
        for &ts in player.click_timestamps_ms.iter().rev() {
            if let Some(p) = prev_ts {
                let dt = p.saturating_sub(ts);
                if dt > 500 {
                    break;
                }
                if dt <= 250 {
                    if long_n >= 100 {
                        break;
                    }
                    long_iv[long_n] = dt as f64;
                    long_n += 1;
                }
            }
            prev_ts = Some(ts);
        }
        let intervals_long = &long_iv[..long_n];
        let long_mean = if long_n > 0 {
            intervals_long.iter().sum::<f64>() / (long_n as f64)
        } else {
            0.0
        };

        // 4a. UniformRandomizer (catches 12–18 CPS ±15ms Ghost autoclickers)
        let mut uniform_rand_detail: Option<(String, String)> = None;
        if long_n >= 80 && ping_ok && !pause_credit_active && (48.0..=100.0).contains(&long_mean) {
            let nf = long_n as f64;
            let mut m2 = 0.0_f64;
            let mut m3 = 0.0_f64;
            let mut m4 = 0.0_f64;
            for &dt in intervals_long {
                let d = dt - long_mean;
                let d2 = d * d;
                m2 += d2;
                m3 += d2 * d;
                m4 += d2 * d2;
            }
            m2 /= nf;
            m3 /= nf;
            m4 /= nf;
            let std_dev = m2.sqrt();
            if (3.0..=22.0).contains(&std_dev) {
                let skewness = m3 / (std_dev * std_dev * std_dev);
                let excess_kurtosis = (m4 / (m2 * m2)) - 3.0;
                let outlier_thresh = 2.5 * std_dev;
                let outliers = intervals_long
                    .iter()
                    .filter(|&&dt| (dt - long_mean).abs() > outlier_thresh)
                    .count();
                let outlier_ratio = (outliers as f64) / nf;
                let central_count = intervals_long
                    .iter()
                    .filter(|&&dt| (dt - long_mean).abs() <= 0.5 * std_dev)
                    .count();
                let central_density = (central_count as f64) / nf;
                let mut cov1 = 0.0_f64;
                for i in 0..(long_n - 1) {
                    cov1 += (intervals_long[i] - long_mean) * (intervals_long[i + 1] - long_mean);
                }
                let long_r1 = if m2 > 1e-9 {
                    (cov1 / ((long_n - 1) as f64)) / m2
                } else {
                    0.0
                };
                if (-1.45..=-0.95).contains(&excess_kurtosis)
                    && skewness.abs() < 0.20
                    && outlier_ratio < 0.01
                    && central_density >= 0.20
                    && long_r1 > -0.35
                {
                    uniform_rand_detail = Some((
                        format!(
                            "UniformRandomizer: flat click distribution mean={long_mean:.1}ms std={std_dev:.2}ms kurt={excess_kurtosis:.2} skew={skewness:.2} (n={long_n})"
                        ),
                        format!(
                            "均匀随机连点器 (UniformRandomizer) 均值={long_mean:.1}ms 标准差={std_dev:.2}ms 峰度={excess_kurtosis:.2}"
                        ),
                    ));
                }
            }
        }

        // 4b. TickPattern (ping-spoof immune, catches alternating [1,2,1,2] 13.3 CPS bots)
        let mut tick_buf = [0u16; 100];
        let mut tick_n = 0usize;
        for &gap in player.click_tick_gaps.iter().rev() {
            if gap > MAX_CONTIGUOUS_CLICK_GAP_TICKS || tick_n >= 100 {
                break;
            }
            tick_buf[tick_n] = gap;
            tick_n += 1;
        }
        let mut tick_pattern_detail: Option<(String, String)> = None;
        if tick_n >= 100 {
            let mut sum_g = 0u64;
            let mut outliers = 0usize;
            let mut counts = [0u32; (MAX_CONTIGUOUS_CLICK_GAP_TICKS as usize) + 1];
            for &g in &tick_buf[..tick_n] {
                sum_g += u64::from(g);
                if g >= 4 {
                    outliers += 1;
                }
                counts[g as usize] += 1;
            }
            let mean_gap = (sum_g as f64) / (tick_n as f64);
            if (0.8..=2.2).contains(&mean_gap) && outliers == 0 {
                let mut var_sum = 0.0_f64;
                for &g in &tick_buf[..tick_n] {
                    let d = f64::from(g) - mean_gap;
                    var_sum += d * d;
                }
                let tick_var = var_sum / (tick_n as f64);
                let tick_std = tick_var.sqrt();

                let mut top1 = 0u32;
                let mut top2 = 0u32;
                for &c in &counts {
                    if c >= top1 {
                        top2 = top1;
                        top1 = c;
                    } else if c > top2 {
                        top2 = c;
                    }
                }
                let duplicate_ratio = f64::from(top1 + top2) / (tick_n as f64);

                let mut cov_num = 0.0_f64;
                for i in 0..(tick_n - 1) {
                    cov_num += (f64::from(tick_buf[i]) - mean_gap)
                        * (f64::from(tick_buf[i + 1]) - mean_gap);
                }
                let r1 = if tick_var > 1e-9 {
                    (cov_num / ((tick_n - 1) as f64)) / tick_var
                } else {
                    0.0
                };

                // Note: exact `[1,2,1,2,...]` has `tick_std = sqrt(0.25) = 0.50` and `r1 = -1.0`.
                if tick_std <= 0.55 && duplicate_ratio >= 0.96 && r1 < -0.85 {
                    tick_pattern_detail = Some((
                        format!(
                            "TickPattern: alternating robotic tick cadence mean={mean_gap:.2} std={tick_std:.2} r1={r1:.2} dup={duplicate_ratio:.2}"
                        ),
                        format!(
                            "交替节律连点机器人 (TickPattern) 均值={mean_gap:.2}tick 自相关={r1:.2} 集中度={:.0}%",
                            duplicate_ratio * 100.0
                        ),
                    ));
                }
            }
        }

        if let Some((detail_en, detail_zh)) = tick_pattern_detail.or(uniform_rand_detail) {
            player.autoclicker_stat_buffer = (player.autoclicker_stat_buffer + 1.0).min(8.0);
            if player.autoclicker_stat_buffer >= 2.0 {
                if can_emit_autoclicker_vl(player, now_ms) {
                    player.autoclicker_stat_buffer = 0.0;
                    player.last_autoclicker_vl_ms = now_ms;
                    findings.push(CombatFinding {
                        check: CheckType::AutoClicker,
                        vl: 2.0,
                        detail_en,
                        detail_zh,
                        force_cancel: false,
                    });
                } else {
                    player.autoclicker_stat_buffer = player.autoclicker_stat_buffer.min(2.0);
                }
            }
        } else if (long_n >= 80 || tick_n >= 100) && player.autoclicker_stat_buffer > 0.0 {
            player.autoclicker_stat_buffer = (player.autoclicker_stat_buffer - 0.5).max(0.0);
        }

        // 4c. DuplicateBuckets (n >= 60, mean ∈ [45, 130]ms, unique 1ms buckets <= 5)
        if long_n >= 60 && !pause_credit_active && (45.0..=130.0).contains(&long_mean) {
            let mut bucket_seen = [false; 251];
            let mut unique_buckets = 0usize;
            let mut quant_50_count = 0usize;
            for &dt in intervals_long {
                let b = (dt.round() as usize).min(250);
                if !bucket_seen[b] {
                    bucket_seen[b] = true;
                    unique_buckets += 1;
                }
                let m50 = b % 50;
                if m50 <= 2 || m50 >= 48 {
                    quant_50_count += 1;
                }
            }
            let mostly_50ms_quantized = (quant_50_count as f64) >= (long_n as f64) * 0.80;
            if unique_buckets <= 5 && !mostly_50ms_quantized {
                player.autoclicker_dup_buffer = (player.autoclicker_dup_buffer + 1.0).min(8.0);
                if player.autoclicker_dup_buffer >= 2.0 {
                    if can_emit_autoclicker_vl(player, now_ms) {
                        player.autoclicker_dup_buffer = 0.0;
                        player.last_autoclicker_vl_ms = now_ms;
                        findings.push(CombatFinding {
                            check: CheckType::AutoClicker,
                            vl: 2.0,
                            detail_en: format!(
                                "DuplicateBuckets: only {unique_buckets} distinct 1ms click buckets (n={long_n}, mean={long_mean:.1}ms)"
                            ),
                            detail_zh: format!(
                                "极少离散点击桶 (DuplicateBuckets) 桶数={unique_buckets} 均值={long_mean:.1}ms"
                            ),
                            force_cancel: false,
                        });
                    } else {
                        player.autoclicker_dup_buffer = player.autoclicker_dup_buffer.min(2.0);
                    }
                }
            } else if player.autoclicker_dup_buffer > 0.0 {
                player.autoclicker_dup_buffer = (player.autoclicker_dup_buffer - 0.5).max(0.0);
            }
        }

        // 4d. DoubleClickMacro (>= 15 double-click pairs in [2..=20]ms with intra_pair_std < 1.0ms)
        if long_n >= 50 && !pause_credit_active {
            let mut pair_dts = [0.0_f64; 100];
            let mut pair_n = 0usize;
            for &dt in intervals_long {
                if (2.0..=20.0).contains(&dt) {
                    pair_dts[pair_n] = dt;
                    pair_n += 1;
                }
            }
            if pair_n >= 15 {
                let p_mean = pair_dts[..pair_n].iter().sum::<f64>() / (pair_n as f64);
                let p_var = pair_dts[..pair_n]
                    .iter()
                    .map(|&d| (d - p_mean) * (d - p_mean))
                    .sum::<f64>()
                    / (pair_n as f64);
                let p_std = p_var.sqrt();
                if p_std < 1.0 {
                    player.autoclicker_doubleclick_buffer =
                        (player.autoclicker_doubleclick_buffer + 1.0).min(8.0);
                    if player.autoclicker_doubleclick_buffer >= 2.0 {
                        if can_emit_autoclicker_vl(player, now_ms) {
                            player.autoclicker_doubleclick_buffer = 0.0;
                            player.last_autoclicker_vl_ms = now_ms;
                            findings.push(CombatFinding {
                                check: CheckType::AutoClicker,
                                vl: 2.0,
                                detail_en: format!(
                                    "DoubleClickMacro: {pair_n} uniform double-click pairs mean={p_mean:.1}ms std={p_std:.2}ms"
                                ),
                                detail_zh: format!(
                                    "机械双击宏 (DoubleClickMacro) 次数={pair_n} 间隔={p_mean:.1}ms 标准差={p_std:.2}ms"
                                ),
                                force_cancel: false,
                            });
                        } else {
                            player.autoclicker_doubleclick_buffer =
                                player.autoclicker_doubleclick_buffer.min(2.0);
                        }
                    }
                } else if player.autoclicker_doubleclick_buffer > 0.0 {
                    player.autoclicker_doubleclick_buffer =
                        (player.autoclicker_doubleclick_buffer - 0.5).max(0.0);
                }
            } else if player.autoclicker_doubleclick_buffer > 0.0 {
                player.autoclicker_doubleclick_buffer =
                    (player.autoclicker_doubleclick_buffer - 0.5).max(0.0);
            }
        }
    }

    findings
}

/// Detector #5: Right-Click (RMB) Bridging / Block-Place AutoClicker detector.
///
/// - Strictly excludes vanilla hold-RMB 4-tick auto-repeat (`mean_gap >= 3.5 || mean_ms >= 175.0`)
///   from variance and entropy checks so holding right-click never false-flags.
/// - Checks trimmed-4 variance (`< 1.5ms` for `n >= 24`) and Shannon entropy (`H < 0.15` for
///   `n >= 32`) strictly within `mean_gap ∈ [0.5, 3.2] && mean_ms ∈ [25.0, 165.0]`.
/// - Enforces a sustained `> 35` client-tick RMB CPS cap across `>= 3` consecutive seconds
///   (`rmb_autoclicker_buffer >= 5.0`), leaving legit drag-click bursts 0 FP.
pub fn check_rmb_autoclicker(player: &mut PlayerCheckData, now_ms: u64) -> Vec<CombatFinding> {
    let mut findings = Vec::new();
    if player
        .rmb_click_timestamps_ms
        .back()
        .is_some_and(|&last_ts| now_ms < last_ts)
    {
        return findings;
    }

    let client_tick = player.client_tick_counter;
    let had_prior = !player.rmb_click_timestamps_ms.is_empty();
    player.rmb_click_timestamps_ms.push_back(now_ms);
    while player.rmb_click_timestamps_ms.len() > MAX_RMB_CLICK_HISTORY {
        player.rmb_click_timestamps_ms.pop_front();
    }

    if player.has_received_movement || client_tick > 0 {
        if had_prior {
            let gap = client_tick
                .saturating_sub(player.last_rmb_click_tick)
                .min(u16::MAX as u64) as u16;
            while player.rmb_click_tick_gaps.len() >= MAX_RMB_CLICK_HISTORY {
                player.rmb_click_tick_gaps.pop_front();
            }
            player.rmb_click_tick_gaps.push_back(gap);
        }
        player.last_rmb_click_tick = client_tick;
    }

    if player.timer_stall_grace_ticks > 0 {
        return findings;
    }

    let pause_credit_active = player.timer_pause_credit_ms > 0.0
        || (player.timer_pause_credit_expires_ms > 0
            && now_ms <= player.timer_pause_credit_expires_ms);

    // Compute contiguous RMB intervals on stack (keep `0 < dt <= 300ms`: skip same-ms `dt == 0`
    // ONLY for variance while retaining full timestamps/tick gaps for CPS & entropy).
    let mut rmb_iv = [0.0_f64; MAX_RMB_CLICK_HISTORY];
    let mut rmb_iv_len = 0usize;
    let mut prev_ts: Option<u64> = None;
    for &ts in player.rmb_click_timestamps_ms.iter().rev() {
        if let Some(p) = prev_ts {
            let dt = p.saturating_sub(ts);
            if dt > 500 {
                break;
            }
            if dt > 0 && dt <= 300 && rmb_iv_len < MAX_RMB_CLICK_HISTORY {
                rmb_iv[rmb_iv_len] = dt as f64;
                rmb_iv_len += 1;
            }
        }
        prev_ts = Some(ts);
    }
    let rmb_intervals = &rmb_iv[..rmb_iv_len];
    let rmb_mean_ms = if rmb_iv_len > 0 {
        rmb_intervals.iter().sum::<f64>() / (rmb_iv_len as f64)
    } else {
        0.0
    };

    let rmb_tick_stats =
        compute_tick_gap_entropy_window(&player.rmb_click_tick_gaps, MAX_RMB_CLICK_HISTORY);

    // Sustained > 35 client-tick RMB CPS cap across >= 3 consecutive seconds.
    let wall_rmb_cutoff = now_ms.saturating_sub(1000);
    let wall_rmb_cps = player
        .rmb_click_timestamps_ms
        .iter()
        .filter(|&&ts| ts > wall_rmb_cutoff)
        .count();
    let rmb_tick_cps = if player.has_received_movement && !player.rmb_click_tick_gaps.is_empty() {
        let mut tick_span = 0u32;
        let mut count = 1usize;
        for &g in player.rmb_click_tick_gaps.iter().rev() {
            tick_span = tick_span.saturating_add(u32::from(g));
            if tick_span >= 20 {
                break;
            }
            count += 1;
        }
        count = count.min(player.rmb_click_timestamps_ms.len());
        // Guard against sparse 1.9+ movement windows inflating client-tick CPS.
        let oldest_idx = player.rmb_click_timestamps_ms.len().saturating_sub(count);
        let wall_span_ok = player
            .rmb_click_timestamps_ms
            .get(oldest_idx)
            .is_some_and(|&ts| now_ms.saturating_sub(ts) <= 1_400);
        if wall_span_ok {
            count
        } else {
            count.min(wall_rmb_cps)
        }
    } else if !pause_credit_active {
        wall_rmb_cps
    } else {
        0
    };

    // CRITICAL 0-FP GUARD: strictly exclude vanilla hold-RMB 4-tick auto-repeat (200ms constant).
    let is_vanilla_hold_repeat = (rmb_tick_stats.total >= 4 && rmb_tick_stats.mean_gap >= 3.5)
        || (rmb_iv_len >= 4 && rmb_mean_ms >= 175.0);

    let mut rmb_bot_detail: Option<(String, String, f64)> = None;
    if !is_vanilla_hold_repeat {
        let tick_band_ok =
            rmb_tick_stats.total == 0 || (0.5..=3.2).contains(&rmb_tick_stats.mean_gap);
        let ms_band_ok = (25.0..=165.0).contains(&rmb_mean_ms);
        let rmb_mod50 = rmb_mean_ms % 50.0;
        let rmb_near_50_multiple = rmb_mod50 <= 5.0 || rmb_mod50 >= 45.0;

        // 5a. RMB Trimmed-4 Variance Check (`n >= 24`, `trimmed_4_std_dev < 1.5ms`, excluding 50ms multiples)
        if tick_band_ok
            && ms_band_ok
            && !rmb_near_50_multiple
            && !pause_credit_active
            && rmb_iv_len >= 24
        {
            let mut sorted_buf = [0.0_f64; MAX_RMB_CLICK_HISTORY];
            sorted_buf[..rmb_iv_len].copy_from_slice(rmb_intervals);
            let sorted = &mut sorted_buf[..rmb_iv_len];
            sorted.sort_unstable_by(f64::total_cmp);
            let core = &sorted[2..rmb_iv_len - 2];
            let core_n = core.len() as f64;
            let core_mean = core.iter().sum::<f64>() / core_n;
            let core_var = core
                .iter()
                .map(|&d| (d - core_mean) * (d - core_mean))
                .sum::<f64>()
                / core_n;
            let trimmed_4_std = core_var.sqrt();
            let raw_var = rmb_intervals
                .iter()
                .map(|&d| (d - rmb_mean_ms) * (d - rmb_mean_ms))
                .sum::<f64>()
                / (rmb_iv_len as f64);
            let raw_std = raw_var.sqrt();
            if trimmed_4_std < 1.5 && raw_std < 15.0 {
                rmb_bot_detail = Some((
                    format!(
                        "AutoClicker (RMB-Variance): uniform right-click mean={rmb_mean_ms:.1}ms trimmed_std={trimmed_4_std:.2}ms (n={rmb_iv_len})"
                    ),
                    format!(
                        "右键规律连点 (RMB-Variance) 均值={rmb_mean_ms:.1}ms 标准差={trimmed_4_std:.2}ms"
                    ),
                    1.7,
                ));
            }
        }

        // 5b. RMB Shannon Entropy Check (`n >= 32`, `H < 0.15 bits`)
        if rmb_bot_detail.is_none()
            && rmb_tick_stats.total >= 32
            && (0.5..=3.2).contains(&rmb_tick_stats.mean_gap)
            && ms_band_ok
            && rmb_tick_stats.entropy_bits < 0.15
        {
            rmb_bot_detail = Some((
                format!(
                    "AutoClicker (RMB-Entropy): constant-tick right-click bot H={:.3}bits mean_gap={:.2} (n={})",
                    rmb_tick_stats.entropy_bits, rmb_tick_stats.mean_gap, rmb_tick_stats.total
                ),
                format!(
                    "右键恒定Tick连点 (RMB-Entropy) 熵={:.3}bit 均值={:.2}tick",
                    rmb_tick_stats.entropy_bits, rmb_tick_stats.mean_gap
                ),
                1.7,
            ));
        }
    }

    // 5c. Sustained RMB CPS > 35 across >= 3 consecutive seconds (~70+ clicks past 1s fill -> +0.07/click >= 5.0)
    if rmb_bot_detail.is_none() && rmb_tick_cps > 35 {
        rmb_bot_detail = Some((
            format!("AutoClicker (RMB-CPS): sustained right-click rate CPS={rmb_tick_cps}"),
            format!("右键持续超高频率连点 (RMB-CPS) CPS={rmb_tick_cps}"),
            0.07,
        ));
    }

    if let Some((detail_en, detail_zh, inc)) = rmb_bot_detail {
        player.rmb_autoclicker_buffer = (player.rmb_autoclicker_buffer + inc).min(10.0);
        if player.rmb_autoclicker_buffer >= 5.0 {
            if can_emit_autoclicker_vl(player, now_ms) {
                player.rmb_autoclicker_buffer = 2.0;
                player.last_autoclicker_vl_ms = now_ms;
                findings.push(CombatFinding {
                    check: CheckType::AutoClicker,
                    vl: 2.0,
                    detail_en,
                    detail_zh,
                    force_cancel: false,
                });
            } else {
                player.rmb_autoclicker_buffer = player.rmb_autoclicker_buffer.min(5.0);
            }
        }
    } else if player.rmb_autoclicker_buffer > 0.0 {
        player.rmb_autoclicker_buffer = (player.rmb_autoclicker_buffer - 0.5).max(0.0);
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
/// recent contiguous burst (up to `40` gaps, `gap <= 10` ticks) using a stack histogram.
#[cfg_attr(not(test), allow(dead_code))]
fn compute_tick_gap_entropy(gaps: &std::collections::VecDeque<u16>) -> TickGapEntropyStats {
    compute_tick_gap_entropy_window(gaps, 40)
}

/// Computes exact Shannon entropy (bits), mean tick gap, and dominant-gap ratio over up to
/// `max_len` most recent contiguous gaps (`gap <= 10` ticks) using a stack histogram (zero allocs).
fn compute_tick_gap_entropy_window(
    gaps: &std::collections::VecDeque<u16>,
    max_len: usize,
) -> TickGapEntropyStats {
    let mut counts = [0u32; (MAX_CONTIGUOUS_CLICK_GAP_TICKS as usize) + 1];
    let mut total = 0usize;
    let mut sum_gaps = 0u64;

    for &gap in gaps.iter().rev().take(max_len) {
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
        for i in 0..32u64 {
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
        let ss_loc = ss.location;
        let _ = analyze_rotation_packet_with_target(
            &mut ss,
            &ss_loc,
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
            let strafer_loc = strafer.location;
            let f = analyze_rotation_packet_with_target(
                &mut strafer,
                &strafer_loc,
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
            let locker_loc = locker.location;
            let f = analyze_rotation_packet_with_target(
                &mut locker,
                &locker_loc,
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

    #[test]
    fn raycast_world_cache_single_sample_and_per_tick_wall_occlusion_dedup() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingWallLookup {
            blocks: HashMap<BlockPos, BlockState>,
            sample_box_calls: AtomicUsize,
            get_block_calls: AtomicUsize,
        }

        impl BlockLookup for CountingWallLookup {
            fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
                self.get_block_calls.fetch_add(1, Ordering::Relaxed);
                self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
            }

            fn sample_box(
                &self,
                _world: &str,
                min_x: i32,
                min_y: i32,
                min_z: i32,
                dx: usize,
                dy: usize,
                dz: usize,
                out: &mut [BlockState],
            ) {
                self.sample_box_calls.fetch_add(1, Ordering::Relaxed);
                for iy in 0..dy {
                    let y = min_y + iy as i32;
                    for iz in 0..dz {
                        let z = min_z + iz as i32;
                        let row = (iy * dz + iz) * dx;
                        for ix in 0..dx {
                            let x = min_x + ix as i32;
                            out[row + ix] = self
                                .blocks
                                .get(&BlockPos::new(x, y, z))
                                .copied()
                                .unwrap_or(BlockState::AIR);
                        }
                    }
                }
            }
        }

        let mut wall = HashMap::new();
        for x in -2..=2 {
            for y in 64..=66 {
                wall.insert(BlockPos::new(x, y, 2), BlockState::new(block::STONE, 0));
            }
        }
        let lookup = CountingWallLookup {
            blocks: wall,
            sample_box_calls: AtomicUsize::new(0),
            get_block_calls: AtomicUsize::new(0),
        };

        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        p.has_received_movement = true;
        p.client_tick_counter = 10;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 3.3, 180.0, 0.0, true));

        // 1. First occluded attack samples the 3 KB stack cache ONCE with ZERO fallback get_block calls
        //    during DDA traversal (candidate_attack_eyes only checks protocol >= 393/477, not 1.8.9).
        let _ = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &lookup,
            "world",
            None,
            1_000,
            10,
        );
        assert_eq!(lookup.sample_box_calls.load(Ordering::Relaxed), 1);
        assert_eq!(lookup.get_block_calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            p.last_wall_occ_check,
            Some((10, EntityId(700), 1_000, false, true))
        );
        assert!((p.killaura_wall_buffer - 1.0).abs() < 1e-9);

        // 2. Duplicate same-tick attack (< 45ms, same sneak state) reuses cached `occluded == true`
        //    with ZERO extra sample_box and MUST NOT double-increment `killaura_wall_buffer`
        //    (prevents butterfly double-click instant FP!).
        let f2 = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &lookup,
            "world",
            None,
            1_010,
            10,
        );
        assert_eq!(lookup.sample_box_calls.load(Ordering::Relaxed), 1);
        assert!(
            (p.killaura_wall_buffer - 1.0).abs() < 1e-9,
            "same-tick duplicate attack must NOT double-increment killaura_wall_buffer: {}",
            p.killaura_wall_buffer
        );
        assert!(
            f2.iter().all(|x| !x.detail_en.contains("obstacle/wall")),
            "same-tick butterfly duplicate below 1.8 buffer must stay 0 FP: {f2:?}"
        );

        // 2b. If buffer is already >= 1.8, same-tick cached occluded attack still returns force_cancel.
        p.killaura_wall_buffer = 1.9;
        let f2_cancel = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &lookup,
            "world",
            None,
            1_020,
            10,
        );
        assert_eq!(lookup.sample_box_calls.load(Ordering::Relaxed), 1);
        assert!(
            f2_cancel
                .iter()
                .any(|x| x.check == CheckType::KillAura && x.force_cancel && x.vl == 0.0),
            "cached occluded hit with buffer >= 1.8 must still force_cancel without double VL: {f2_cancel:?}"
        );
        p.killaura_wall_buffer = 1.0;

        // 3. Next client tick re-casts once (sample_box_calls increments from 1 -> 2) and flags on 2nd tick.
        p.client_tick_counter = 11;
        let f3 = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &lookup,
            "world",
            None,
            1_055,
            11,
        );
        assert_eq!(lookup.sample_box_calls.load(Ordering::Relaxed), 2);
        assert!(
            f3.iter()
                .any(|x| x.check == CheckType::KillAura && x.force_cancel && x.vl >= 2.0),
            "2nd distinct tick through solid wall must emit 2.0 VL + force_cancel: {f3:?}"
        );

        // 4. Mid-tick sneak toggle invalidates cache key `(tick, vid, ms, sneaking, occ)` -> re-casts!
        p.sneaking = true;
        let _ = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &lookup,
            "world",
            None,
            1_065,
            11,
        );
        assert_eq!(
            lookup.sample_box_calls.load(Ordering::Relaxed),
            3,
            "sneak toggle mid-tick must bypass wall occlusion cache"
        );

        // 5. Same-tick duplicate clear-LOS attack must NOT double-decay `killaura_wall_buffer`!
        let open_world = EmptyBlockLookup;
        p.sneaking = false;
        p.client_tick_counter = 12;
        p.killaura_wall_buffer = 1.0;
        let _ = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &open_world,
            "world",
            None,
            1_105,
            12,
        );
        assert!((p.killaura_wall_buffer - 0.75).abs() < 1e-9);
        let _ = check_killaura_attack(
            &mut p,
            EntityId(700),
            &[victim],
            victim,
            &open_world,
            "world",
            None,
            1_115,
            12,
        );
        assert!(
            (p.killaura_wall_buffer - 0.75).abs() < 1e-9,
            "same-tick duplicate clear attack must NOT double-decay wall buffer: {}",
            p.killaura_wall_buffer
        );
    }

    #[test]
    fn fair_reach_catches_tx_stall_backtrack_and_allows_legit_150ms_pvp() {
        use crate::player::TrackedCombatEntity;

        let empty = EmptyBlockLookup;

        // 1. Blatant Backtrack during >= 1.5s transaction stall -> caught immediately + force_cancel!
        let mut cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut cheater, 40);
        // Freeze transactions starting at t = 1_000 (oldest_age at t = 2_600 is 1_600ms >= 1_500ms).
        let _ = cheater.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut tracked = TrackedCombatEntity::new_confirmed(77, (0.5, 64.0, 2.5), 1_000, false);
        tracked.in_flight.push_back((-2, (0.5, 64.0, 4.5), 1_800, false));
        tracked.in_flight.push_back((-3, (0.5, 64.0, 5.5), 2_100, false));
        tracked.in_flight.push_back((-4, (0.5, 64.0, 6.2), 2_400, false));
        tracked.in_flight.push_back((-5, (0.5, 64.0, 6.6), 2_550, false));
        cheater.tracked_entities.push(tracked);

        let latest_far = Aabb::from_player_location(&Location::new(0.5, 64.0, 6.6, 180.0, 0.0, true));
        let f_bt = check_reach_and_hitbox_tx(
            &mut cheater,
            Some(EntityId(77)),
            &[latest_far],
            latest_far,
            &empty,
            "world",
            2_600,
        );
        assert!(
            f_bt.iter().any(|x| {
                x.check == CheckType::Reach
                    && x.force_cancel
                    && x.vl >= 2.0
                    && x.detail_en.contains("FairReach")
            }),
            "1.6s stalled Backtrack must flag FairReach + force_cancel immediately: {f_bt:?}"
        );

        // 2. Subtle stalled Backtrack (`fair_min_dist ~3.09 <= 3.41`, `live_min_dist ~3.57 <= 4.25`,
        //    `tx_freeze_move_ticks = 6`, `oldest_age = 600ms`) -> Hit #1 cancels silently, Hit #2 emits 2.0 VL!
        let mut subtle = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut subtle, 30);
        subtle.tx_freeze_move_ticks = 6;
        let _ = subtle.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut sub_ent = TrackedCombatEntity::new_confirmed(78, (0.5, 64.0, 2.8), 1_000, false);
        sub_ent.in_flight.push_back((-2, (0.5, 64.0, 3.5), 1_100, false));
        sub_ent.in_flight.push_back((-3, (0.5, 64.0, 4.1), 1_170, false));
        sub_ent.in_flight.push_back((-4, (0.5, 64.0, 4.5), 1_550, false));
        subtle.tracked_entities.push(sub_ent);

        let sub_latest = Aabb::from_player_location(&Location::new(0.5, 64.0, 4.5, 180.0, 0.0, true));
        let s1 = check_reach_and_hitbox_tx(
            &mut subtle,
            Some(EntityId(78)),
            &[sub_latest],
            sub_latest,
            &empty,
            "world",
            1_600,
        );
        assert!(
            s1.iter().any(|x| x.check == CheckType::Reach && x.force_cancel && x.vl == 0.0),
            "1st subtle stalled Backtrack hit must force_cancel with 0 VL while buffering: {s1:?}"
        );
        assert!((subtle.backtrack_buffer - 1.0).abs() < 1e-9);
        let s2 = check_reach_and_hitbox_tx(
            &mut subtle,
            Some(EntityId(78)),
            &[sub_latest],
            sub_latest,
            &empty,
            "world",
            1_620,
        );
        assert!(
            s2.iter().any(|x| {
                x.check == CheckType::Reach
                    && x.force_cancel
                    && (x.vl - 2.0).abs() < 1e-9
                    && x.detail_en.contains("FairReach")
            }),
            "2nd subtle stalled Backtrack hit must emit 2.0 VL FairReach + force_cancel: {s2:?}"
        );

        // 3. Legit 150ms PvP player (NO tx stall) hitting confirmed position while live moved to z=4.0 -> 0 FP!
        let mut legit = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut legit, 150);
        legit.backtrack_buffer = 0.70;
        let _ = legit.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut legit_ent = TrackedCombatEntity::new_confirmed(79, (0.5, 64.0, 3.0), 1_000, false);
        legit_ent.in_flight.push_back((-2, (0.5, 64.0, 3.5), 1_050, false));
        legit_ent.in_flight.push_back((-3, (0.5, 64.0, 4.0), 1_100, false));
        legit.tracked_entities.push(legit_ent);

        let legit_latest =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 4.0, 180.0, 0.0, true));
        let f_legit = check_reach_and_hitbox_tx(
            &mut legit,
            Some(EntityId(79)),
            &[legit_latest],
            legit_latest,
            &empty,
            "world",
            1_150,
        );
        assert!(
            f_legit.is_empty(),
            "legit 150ms PvP hit must stay 0 FP: {f_legit:?}"
        );
        assert!(
            (legit.backtrack_buffer - 0.35).abs() < 1e-9,
            "clean un-stalled hit must decay backtrack_buffer by -0.35, got {}",
            legit.backtrack_buffer
        );
    }

    #[test]
    fn autoblock_3_tier_catches_packet_autoblock_and_legit_blockhit_zero_fp() {
        let empty = EmptyBlockLookup;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        // 1. AB-1: 1.8.9 SwordBlock overlap tightened to >= 1 tick (50ms < 120ms) -> CAUGHT + force_cancel!
        let mut ab1 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        ab1.protocol_version = 47;
        ab1.has_received_movement = true;
        ab1.using_item = true;
        ab1.last_use_kind = ItemUseKind::SwordBlock;
        ab1.last_use_start_tick = 10;
        ab1.using_item_since_ms = 1_000;
        ab1.client_tick_counter = 11;
        let _ = check_killaura_attack(
            &mut ab1,
            EntityId(801),
            &[victim],
            victim,
            &empty,
            "world",
            None,
            1_050,
            11,
        );
        ab1.client_tick_counter = 12;
        let f_ab1 = check_killaura_attack(
            &mut ab1,
            EntityId(801),
            &[victim],
            victim,
            &empty,
            "world",
            None,
            1_100,
            12,
        );
        assert!(
            f_ab1.iter().any(|x| {
                x.check == CheckType::KillAura && x.force_cancel && x.detail_en.contains("AutoBlock")
            }),
            "1.8.9 SwordBlock overlap at 50-100ms must flag AB-1 AutoBlock: {f_ab1:?}"
        );

        // 2. AB-2: 1.8.9 same-tick `RELEASE_USE_ITEM -> Attack` -> CAUGHT at 3rd cycle!
        let mut ab2 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        ab2.protocol_version = 47;
        ab2.has_received_movement = true;
        let mut ab2_flagged = false;
        for cycle in 0..3u64 {
            let tick = 20 + cycle * 2;
            let now = 2_000 + cycle * 100;
            ab2.client_tick_counter = tick;
            ab2.last_use_release_tick = tick;
            ab2.last_use_release_ms = now;
            let f = check_killaura_attack(
                &mut ab2,
                EntityId(802),
                &[victim],
                victim,
                &empty,
                "world",
                None,
                now + 5,
                tick,
            );
            if f.iter().any(|x| {
                x.check == CheckType::KillAura
                    && x.force_cancel
                    && x.detail_en.contains("AutoBlock-SameTick")
            }) {
                ab2_flagged = true;
            }
        }
        assert!(
            ab2_flagged,
            "3 cycles of 1.8.9 same-tick RELEASE->Attack must trigger AutoBlock-SameTick"
        );

        // 3. AB-3: 1.8.9 robotic 1-tick sword-block cadence (10 cycles builds cadence_buf to 1.0
        //    with 0 VL; 20 consecutive cycles reaches cadence_buf >= 2.0 -> CAUGHT & resets to 0.0!)
        let mut ab3 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        ab3.protocol_version = 47;
        ab3.has_received_movement = true;
        let mut ab3_flagged = false;
        let mut tick = 10u64;
        let mut now = 3_000u64;
        for cycle in 0..20 {
            // Release after exact 1-tick hold.
            tick += 1;
            now += 50;
            ab3.using_item = false;
            ab3.last_use_release_tick = tick;
            ab3.last_use_release_ms = now;
            ab3.last_use_hold_ticks = 1;

            // Attack 1 tick later (`rel_to_atk = 1`, evades AB-2!).
            tick += 1;
            now += 50;
            ab3.client_tick_counter = tick;
            let f_atk = check_killaura_attack(
                &mut ab3,
                EntityId(803),
                &[victim],
                victim,
                &empty,
                "world",
                None,
                now,
                tick,
            );
            assert!(
                f_atk.iter().all(|x| !x.detail_en.contains("AutoBlock-SameTick")),
                "1-tick post-release attack must not trigger AB-2: {f_atk:?}"
            );

            // Reblock on the exact same tick (`reblock_same_tick = true`).
            ab3.using_item = true;
            ab3.last_use_kind = ItemUseKind::SwordBlock;
            ab3.last_use_start_tick = tick;
            ab3.using_item_since_ms = now + 4;
            if let Some(f_cad) = record_autoblock_reblock(&mut ab3, now + 4) {
                if f_cad.check == CheckType::KillAura
                    && f_cad.detail_en.contains("AutoBlock-Cadence")
                {
                    assert!(
                        cycle >= 19,
                        "AB-3 must wait for 2nd buffered 10-cycle streak (cycle={cycle})"
                    );
                    ab3_flagged = true;
                }
            }
            if cycle == 9 {
                assert!(
                    (ab3.autoblock_cadence_buf - 1.0).abs() < 1e-9,
                    "1st 10-cycle streak must only buffer autoblock_cadence_buf=1.0, got {}",
                    ab3.autoblock_cadence_buf
                );
            }
        }
        assert!(
            ab3_flagged,
            "20 consecutive 1-tick robotic sword-block cycles must trigger AutoBlock-Cadence"
        );
        assert!(
            ab3.autoblock_cycle_gaps.is_empty() && ab3.autoblock_cadence_buf.abs() < 1e-9,
            "cycle buffer and autoblock_cadence_buf must reset to 0 after flagging AutoBlock-Cadence"
        );

        // 4. Legit 1.8.9 block-hitting (`Attack -> BlockPlace` same tick, varied 2–4 tick holds,
        //    release before next attack) -> 0 FP across 12 cycles!
        let mut legit = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        legit.protocol_version = 47;
        legit.has_received_movement = true;
        let hold_pattern = [3u16, 2, 4, 2, 3, 5, 2, 3, 4, 2, 3, 2];
        let mut ltick = 10u64;
        let mut lnow = 5_000u64;
        for &hold in &hold_pattern {
            ltick += 1;
            lnow += 50;
            legit.client_tick_counter = ltick;
            legit.using_item = false;
            let fa = check_killaura_attack(
                &mut legit,
                EntityId(804),
                &[victim],
                victim,
                &empty,
                "world",
                None,
                lnow,
                ltick,
            );
            assert!(fa.is_empty(), "legit block-hit attack false-flagged: {fa:?}");

            // Same-tick SwordBlock right after Attack (vanilla 1.8.9 block-hit!).
            legit.using_item = true;
            legit.last_use_kind = ItemUseKind::SwordBlock;
            legit.last_use_start_tick = ltick;
            legit.using_item_since_ms = lnow + 5;
            let fc = record_autoblock_reblock(&mut legit, lnow + 5);
            assert!(fc.is_none(), "legit block-hit reblock false-flagged: {fc:?}");

            // Hold for 2–5 ticks, then release cleanly before the next attack.
            ltick += u64::from(hold);
            lnow += u64::from(hold) * 50;
            legit.using_item = false;
            legit.last_use_release_tick = ltick;
            legit.last_use_release_ms = lnow;
            legit.last_use_hold_ticks = hold;
        }
    }

    #[test]
    fn exponential_aimassist_not_exempted_by_cinematic_and_aim_track_reversal_scaffold_rot() {
        // 1. Exponential-smoothing AimAssist (`r = 0.81`) converging onto a tracked victim with
        //    `cinematic_pre_combat_ticks == 0` MUST NOT be exempted by cinematic filter -> Aim-GCD!
        let mut aa = make_player(Location::new(0.5, 64.0, 0.5, -13.7, 0.0, true));
        aa.fitted_mouse_q = Some(0.15);
        let vic_loc = Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true);
        let vic_aabb = Aabb::from_player_location(&vic_loc);
        let mut yaw = -13.7_f32;
        let mut aa_flagged = false;
        for i in 0..16u64 {
            let now = 1_000 + i * 50;
            aa.client_tick_counter = i + 1;
            aa.last_attack_ms = now;
            let ny = yaw + (0.0 - yaw) * 0.19;
            let aa_loc = aa.location;
            let f = analyze_rotation_packet_with_target(
                &mut aa,
                &aa_loc,
                yaw,
                0.0,
                ny,
                0.0,
                now,
                Some((vic_loc, vic_aabb)),
            );
            if f.iter()
                .any(|x| x.check == CheckType::KillAura && x.detail_en.contains("Aim-GCD"))
            {
                aa_flagged = true;
            }
            yaw = ny;
        }
        assert!(
            aa_flagged,
            "exponential AimAssist converging on tracked victim must NOT be exempted by cinematic filter"
        );

        // 2. Same exponential decay WITH pre-combat cinematic ticks (`>= 6`) stays 0 Aim-GCD FP!
        let mut cin = make_player(Location::new(0.5, 64.0, 0.5, -13.7, 0.0, true));
        cin.fitted_mouse_q = Some(0.15);
        cin.cinematic_pre_combat_ticks = 8;
        let mut cyaw = -13.7_f32;
        for i in 0..16u64 {
            let now = 3_000 + i * 50;
            cin.client_tick_counter = i + 1;
            cin.last_attack_ms = now;
            let ny = cyaw + (0.0 - cyaw) * 0.19;
            let cin_loc = cin.location;
            let f = analyze_rotation_packet_with_target(
                &mut cin,
                &cin_loc,
                cyaw,
                0.0,
                ny,
                0.0,
                now,
                Some((vic_loc, vic_aabb)),
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-GCD")),
                "legit pre-combat cinematic camera must remain exempt: {f:?}"
            );
            cyaw = ny;
        }

        // 3. Offset-invariant `Aim-Track` (`3°` off center -> evades Aim-Lock's 0.75° cone, caught by Aim-Track!)
        let mut tracker = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        tracker.last_switch_target = Some((EntityId(901), vic_aabb, 1, 5_000));
        let mut ty_prev = 0.0_f32;
        let mut track_flagged = false;
        for step in 0..18u64 {
            let now = 5_050 + step * 50;
            tracker.client_tick_counter = step + 1;
            tracker.last_attack_ms = now;
            let mv_loc = Location::new(-2.0 + (step as f64) * 0.25, 64.0, 3.0, 180.0, 0.0, true);
            let mv_aabb = Aabb::from_player_location(&mv_loc);
            let vc = mv_aabb.center();
            // Intentionally aim 3.0° offset from center (still inside expanded hitbox, outside Aim-Lock!)
            let exact_ty = (-(vc.0 - 0.5)).atan2(vc.2 - 0.5).to_degrees() as f32;
            let aim_y = exact_ty + 3.0;
            if step == 0 {
                ty_prev = aim_y;
            }
            let tracker_loc = tracker.location;
            let f = analyze_rotation_packet_with_target(
                &mut tracker,
                &tracker_loc,
                ty_prev,
                14.0,
                aim_y,
                14.0,
                now,
                Some((mv_loc, mv_aabb)),
            );
            if f.iter().any(|x| x.detail_en.contains("Aim-Track")) {
                track_flagged = true;
            }
            ty_prev = aim_y;
        }
        assert!(track_flagged, "offset-invariant 3°-offset tracker must trigger Aim-Track");

        // 4. Sub-human `Aim-Reversal` (instant 1-tick lateral reversals on zig-zagging victim -> CAUGHT!)
        let mut rev = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        rev.last_switch_target = Some((EntityId(902), vic_aabb, 1, 7_000));
        let xs = [0.0_f64, 0.25, 0.50, 0.25, 0.0, 0.25, 0.50, 0.25, 0.0, 0.25];
        let mut ry_prev = 0.0_f32;
        let mut rev_flagged = false;
        for (idx, &vx) in xs.iter().enumerate() {
            let now = 7_050 + (idx as u64) * 50;
            rev.client_tick_counter = (idx as u64) + 1;
            rev.last_attack_ms = now;
            let mv_loc = Location::new(0.5 + vx, 64.0, 3.0, 180.0, 0.0, true);
            let mv_aabb = Aabb::from_player_location(&mv_loc);
            let vc = mv_aabb.center();
            let ty = (-(vc.0 - 0.5)).atan2(vc.2 - 0.5).to_degrees() as f32;
            if idx == 0 {
                ry_prev = ty;
            }
            let rev_loc = rev.location;
            let f = analyze_rotation_packet_with_target(
                &mut rev,
                &rev_loc,
                ry_prev,
                14.0,
                ty,
                14.0,
                now,
                Some((mv_loc, mv_aabb)),
            );
            if f.iter().any(|x| x.detail_en.contains("Aim-Reversal")) {
                rev_flagged = true;
            }
            ry_prev = ty;
        }
        assert!(rev_flagged, "instant 1-tick lateral reversals must trigger Aim-Reversal");

        // 5. Out-of-combat bridging `Scaffold (RotGCD)` flags CheckType::Scaffold without touching `bad_gcd_buffer`!
        let mut scaf = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        scaf.recent_bridge_places = 4;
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
        let mut sy = 0.0_f32;
        let mut sp = 70.0_f32;
        let mut scaf_gcd_flagged = false;
        for i in 0..22usize {
            let now = 10_000 + (i as u64) * 50;
            scaf.last_bridge_place_ms = now;
            let ny = sy + irrationals[(i + 2) % irrationals.len()] * 1.41;
            let sign = if i % 2 == 0 { 1.0 } else { -1.0 };
            let np = (sp + sign * irrationals[i % irrationals.len()]).clamp(60.0, 82.0);
            let f = analyze_rotation_packet(&mut scaf, sy, sp, ny, np, now);
            assert_eq!(
                scaf.bad_gcd_buffer, 0.0,
                "out-of-combat bridging GCD must NEVER touch bad_gcd_buffer"
            );
            if f.iter()
                .any(|x| x.check == CheckType::Scaffold && x.detail_en.contains("RotGCD"))
            {
                scaf_gcd_flagged = true;
                break;
            }
            sy = ny;
            sp = np;
        }
        assert!(scaf_gcd_flagged, "irrational bridging rotations must flag Scaffold (RotGCD)");

        // 6. Out-of-combat bridging `Scaffold (SnapBack)` (`>= 45°` turn + place + snap back in 1 tick, 3x)!
        let mut sb = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        let mut sb_flagged = false;
        for round in 0..3u64 {
            let t0 = 20_000 + round * 400;
            let tick0 = 10 + round * 6;
            sb.client_tick_counter = tick0;
            let _ = analyze_rotation_packet(&mut sb, 0.0, 75.0, 135.0, 75.0, t0);
            sb.last_bridge_place_ms = t0 + 10;
            sb.last_bridge_place_tick = tick0;
            sb.client_tick_counter = tick0 + 1;
            let f = analyze_rotation_packet(&mut sb, 135.0, 75.0, 0.5, 75.0, t0 + 50);
            if f.iter()
                .any(|x| x.check == CheckType::Scaffold && x.detail_en.contains("SnapBack"))
            {
                sb_flagged = true;
            }
        }
        assert!(sb_flagged, "repeated 1-tick bridging snap-backs must flag Scaffold (SnapBack)");
    }

    #[test]
    fn aim_ml_32_tick_ring_integration_marks_attack_and_evaluates_windows() {
        let empty = EmptyBlockLookup;
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        p.has_received_movement = true;
        let vic_loc = Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true);
        let vic_aabb = Aabb::from_player_location(&vic_loc);

        // Drive 36 ticks of realistic quantized human tracking with an attack at tick 18:
        // must populate AimWindowRing, trigger evaluation at tick 34 (18 + 16), and yield 0 Aim-ML FP.
        let mut yaw = -6.0_f32;
        let mut pitch = 8.0_f32;
        let steps_px: [i32; 8] = [4, 6, 3, -2, -4, 2, 5, -3];
        for tick in 1..=38u64 {
            let now = 1_000 + tick * 50;
            p.client_tick_counter = tick;
            if tick == 18 {
                let _ = check_killaura_attack(
                    &mut p,
                    EntityId(950),
                    &[vic_aabb],
                    vic_aabb,
                    &empty,
                    "world",
                    None,
                    now,
                    tick,
                );
                assert_eq!(p.aim_ml_ring.pending_eval_tick(), Some(34));
            }
            let dy = (steps_px[(tick as usize) % steps_px.len()] as f32) * 0.15;
            let dp = if tick % 2 == 0 { 0.15_f32 } else { -0.15_f32 };
            let ny = yaw + dy;
            let np = pitch + dp;
            p.location.yaw = ny;
            p.location.pitch = np;
            let p_loc = p.location;
            let f = analyze_rotation_packet_with_target(
                &mut p,
                &p_loc,
                yaw,
                pitch,
                ny,
                np,
                now,
                Some((vic_loc, vic_aabb)),
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-ML")),
                "clean human tracking must stay 0 Aim-ML FP at tick={tick}: {f:?}"
            );
            yaw = ny;
            pitch = np;
        }
        assert!(
            p.aim_ml_ring.last_eval_tick() >= 34,
            "AimWindowRing must evaluate attack-centered 32-tick window at atk+16"
        );
    }

    #[test]
    fn autoclicker_long_window_stats_and_rmb_bridging_with_zero_fp_guards() {
        // 1. Uniform ±15ms 15 CPS randomizer (`mean=67ms`, `std=9.2ms`, `γ₂=-1.21`, `|γ₁|=0`, `r1≈+0.11`) -> UniformRandomizer!
        let mut unif = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        unif.has_received_movement = true;
        let mut t = 1_000u64;
        let mut unif_flagged = false;
        let unif_perm: [u64; 16] = [1, 4, 12, 15, 7, 3, 11, 14, 6, 2, 10, 13, 5, 0, 8, 9];
        for i in 0..135usize {
            let slot = unif_perm[i % unif_perm.len()];
            let dt = 52 + slot * 2; // uniform over [52..=82]ms
            t += dt;
            unif.client_tick_counter = (t - 1_000) / 50 + 1;
            unif.last_move_packet_ms = Some(t);
            let f = record_click_and_check(&mut unif, t, 250);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("UniformRandomizer"))
            {
                unif_flagged = true;
                break;
            }
        }
        assert!(unif_flagged, "±15ms 15 CPS uniform randomizer must trigger UniformRandomizer");

        // 2. `[1, 2, 1, 2]` alternating 13.3 CPS bot at spoofed 400ms ping -> TickPattern!
        let mut alt = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        alt.has_received_movement = true;
        alt.ping_ms = 400;
        alt.has_ping_sample = true;
        let mut alt_tick = 1u64;
        let mut alt_t = 5_000u64;
        let mut alt_flagged = false;
        for i in 0..160u64 {
            let gap = if i % 2 == 0 { 1u64 } else { 2u64 };
            let jitter = (i % 7) as i64 - 3; // +/-3ms jitter so unique_buckets > 5
            alt_tick += gap;
            alt_t = alt_t.saturating_add(gap * 50).saturating_add_signed(jitter);
            alt.client_tick_counter = alt_tick;
            alt.last_move_packet_ms = Some(alt_t);
            let f = record_click_and_check(&mut alt, alt_t, 250);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("TickPattern"))
            {
                alt_flagged = true;
                break;
            }
        }
        assert!(
            alt_flagged,
            "[1,2,1,2] alternating 13.3 CPS bot at 400ms ping must trigger TickPattern"
        );

        // 3. Synthetic DoubleClickMacro (`12ms` constant intra-pair spacing) -> DoubleClickMacro!
        let mut dcm = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        dcm.has_received_movement = true;
        let mut dcm_t = 10_000u64;
        let mut dcm_flagged = false;
        let inter_pair = [96u64, 118, 134, 105, 142, 112, 128, 99, 138, 121];
        for pair in 0..65usize {
            // Click 1 of pair
            dcm.client_tick_counter = (dcm_t - 10_000) / 50 + 1;
            dcm.last_move_packet_ms = Some(dcm_t);
            let f1 = record_click_and_check(&mut dcm, dcm_t, 250);
            // Click 2 of pair: robotic 12ms spacing!
            dcm_t += 12;
            dcm.client_tick_counter = (dcm_t - 10_000) / 50 + 1;
            dcm.last_move_packet_ms = Some(dcm_t);
            let f2 = record_click_and_check(&mut dcm, dcm_t, 250);
            if f1.iter().chain(f2.iter()).any(|x| {
                x.check == CheckType::AutoClicker && x.detail_en.contains("DoubleClickMacro")
            }) {
                dcm_flagged = true;
                break;
            }
            dcm_t += inter_pair[pair % inter_pair.len()];
        }
        assert!(dcm_flagged, "synthetic 12ms double-click macro must trigger DoubleClickMacro");

        // 4. Legit Model O varied butterfly double-clicking (`3..19ms` bounce jitter, 130 clicks) -> 0 FP!
        let mut legit_bf = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        legit_bf.has_received_movement = true;
        let bounce_dts = [3u64, 16, 7, 19, 5, 13, 10, 18, 4, 15, 8, 17, 6, 14];
        let bf_inter = [84u64, 145, 92, 168, 78, 126, 109, 195, 88, 137];
        let mut bf_t = 20_000u64;
        for pair in 0..65usize {
            legit_bf.client_tick_counter = (bf_t - 20_000) / 50 + 1;
            legit_bf.last_move_packet_ms = Some(bf_t);
            let f1 = record_click_and_check(&mut legit_bf, bf_t, 250);
            assert!(f1.is_empty(), "legit butterfly pair={pair} click 1 false-flagged: {f1:?}");
            bf_t += bounce_dts[pair % bounce_dts.len()];
            legit_bf.client_tick_counter = (bf_t - 20_000) / 50 + 1;
            legit_bf.last_move_packet_ms = Some(bf_t);
            let f2 = record_click_and_check(&mut legit_bf, bf_t, 250);
            assert!(f2.is_empty(), "legit butterfly pair={pair} click 2 false-flagged: {f2:?}");
            bf_t += bf_inter[pair % bf_inter.len()];
        }

        // 5. Legit human right-skewed jitter clicking (130 clicks, ~12 CPS with natural pauses) -> 0 FP!
        let mut jitter = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        jitter.has_received_movement = true;
        let human_dts = [
            58u64, 71, 64, 83, 112, 61, 76, 94, 55, 69, 135, 66, 79, 88, 62, 74, 148, 59, 82, 97,
        ];
        let mut jt = 30_000u64;
        for i in 0..130usize {
            jt += human_dts[i % human_dts.len()] + ((i as u64 * 3) % 7);
            jitter.client_tick_counter = (jt - 30_000) / 50 + 1;
            jitter.last_move_packet_ms = Some(jt);
            let f = record_click_and_check(&mut jitter, jt, 250);
            assert!(f.is_empty(), "legit jitter click #{i} false-flagged: {f:?}");
        }

        // 6. RMB AutoClicker: Vanilla 4-tick hold-RMB (`200ms` constant for 60 clicks) -> 0 FP!
        let mut hold_rmb = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        hold_rmb.has_received_movement = true;
        for i in 0..60u64 {
            let now = 40_000 + i * 200;
            hold_rmb.client_tick_counter = i * 4 + 1;
            let f = check_rmb_autoclicker(&mut hold_rmb, now);
            assert!(
                f.is_empty(),
                "vanilla 4-tick hold-RMB (200ms constant) MUST NEVER false-flag at i={i}: {f:?}"
            );
        }

        // 7. RMB AutoClicker: Legit 1.0s 42 CPS drag-click burst -> 0 FP!
        let mut drag = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        drag.has_received_movement = true;
        let drag_dts = [16u64, 28, 19, 34, 15, 25, 31, 18, 22, 29];
        let mut dt_acc = 50_000u64;
        for i in 0..42usize {
            dt_acc += drag_dts[i % drag_dts.len()];
            drag.client_tick_counter = (dt_acc - 50_000) / 50 + 1;
            let f = check_rmb_autoclicker(&mut drag, dt_acc);
            assert!(f.is_empty(), "legit 1.0s 42 CPS drag-click burst false-flagged: {f:?}");
        }

        // 8. RMB AutoClicker: Fast 65ms constant RMB bot -> CAUGHT (RMB-Variance)!
        let mut rmb_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        rmb_bot.has_received_movement = true;
        let mut rmb_var_flagged = false;
        for i in 0..36u64 {
            let now = 60_000 + i * 65;
            rmb_bot.client_tick_counter = (i * 65) / 50 + 1;
            let f = check_rmb_autoclicker(&mut rmb_bot, now);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("RMB-Variance"))
            {
                rmb_var_flagged = true;
                break;
            }
        }
        assert!(rmb_var_flagged, "65ms constant RMB bot must trigger AutoClicker (RMB-Variance)");

        // 9. RMB AutoClicker: Fast 2-tick (100ms +/- 5ms) constant-tick RMB bot -> CAUGHT (RMB-Entropy)!
        let mut rmb_ent = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        rmb_ent.has_received_movement = true;
        let mut rmb_ent_flagged = false;
        let mut rmb_ent_t = 70_000u64;
        for i in 0..42u64 {
            let jitter = ((i % 5) as i64 - 2) * 3; // -6..+6ms so trimmed_4_std > 1.5ms
            rmb_ent_t = rmb_ent_t.saturating_add(100).saturating_add_signed(jitter);
            rmb_ent.client_tick_counter = i * 2 + 1;
            let f = check_rmb_autoclicker(&mut rmb_ent, rmb_ent_t);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("RMB-Entropy"))
            {
                rmb_ent_flagged = true;
                break;
            }
        }
        assert!(
            rmb_ent_flagged,
            "2-tick constant-gap RMB bot must trigger AutoClicker (RMB-Entropy)"
        );

        // 10. RMB AutoClicker: Sustained 40 CPS randomized RMB bot across > 3s -> CAUGHT (RMB-CPS)!
        let mut rmb_cps = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        rmb_cps.has_received_movement = true;
        let mut rmb_cps_flagged = false;
        let mut rc_t = 80_000u64;
        let jitter_40 = [15u64, 34, 18, 31, 14, 36, 20, 29]; // mean ~24.6ms (~40.6 CPS), high std!
        for i in 0..135usize {
            rc_t += jitter_40[i % jitter_40.len()];
            rmb_cps.client_tick_counter = (rc_t - 80_000) / 50 + 1;
            let f = check_rmb_autoclicker(&mut rmb_cps, rc_t);
            if f.iter()
                .any(|x| x.check == CheckType::AutoClicker && x.detail_en.contains("RMB-CPS"))
            {
                rmb_cps_flagged = true;
                break;
            }
        }
        assert!(
            rmb_cps_flagged,
            "sustained >35 CPS RMB bot over >3s must trigger AutoClicker (RMB-CPS)"
        );
    }

    #[test]
    fn fair_reach_low_ping_overdue_teleport_in_flight_clamps_to_destination() {
        use crate::player::TrackedCombatEntity;

        let empty = EmptyBlockLookup;

        // 1. Low-ping (2ms RTT) attacker: victim was confirmed at (0.5, 4.0, 0.5), then server
        //    teleported victim 3.75 blocks away to (0.5, 4.0, 4.25). Attacker holds the teleport
        //    tx for 110ms (> 95ms teleport FairReach limit for 2ms RTT, even though < 300ms
        //    normal limit and tx_freeze_move_ticks == 0) and attacks at 3.35-block reach!
        let mut atk = make_player(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut atk, 2);
        let tp_tx = atk.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut ent = TrackedCombatEntity::new_confirmed(91, (0.5, 4.0, 0.5), 1_000, false);
        ent.in_flight
            .push_back((tp_tx, (0.5, 4.0, 4.25), 1_000, true));
        atk.tracked_entities.push(ent);

        let latest_tp =
            Aabb::from_player_location(&Location::new(0.5, 4.0, 4.25, 180.0, 0.0, true));

        let td = collect_tx_entity_aabbs(&atk, EntityId(91), latest_tp, 1_110)
            .expect("tracked entity must return Some");
        assert!(
            td.is_backtrack_stalled,
            "2ms RTT unconfirmed teleport aged 110ms (> 95ms) must engage FairReach stall clamping"
        );
        assert_eq!(td.fair_max_in_flight_age_ms, 300);
        let fair_boxes = td
            .fair_aabbs
            .as_ref()
            .expect("stalled FairReach must populate fair_aabbs");
        assert!(
            fair_boxes.iter().all(|b| b.min_z > 3.5),
            "fair_aabbs must evict stale pre-teleport confirmed_pos (z=0.5) and clamp to z=4.25: {fair_boxes:?}"
        );

        // Hit #1 at age=110ms cancels immediately; Hit #2 at age=160ms emits 2.0 VL FairReach!
        let f1 = check_reach_and_hitbox_tx(
            &mut atk,
            Some(EntityId(91)),
            &[latest_tp],
            latest_tp,
            &empty,
            "world",
            1_110,
        );
        assert!(
            f1.iter().any(|x| {
                x.check == CheckType::Reach
                    && x.force_cancel
                    && x.detail_en.contains("FairReach")
            }),
            "1st hit on overdue pre-teleport ghost must cancel via FairReach: {f1:?}"
        );
        let f2 = check_reach_and_hitbox_tx(
            &mut atk,
            Some(EntityId(91)),
            &[latest_tp],
            latest_tp,
            &empty,
            "world",
            1_160,
        );
        assert!(
            f2.iter().any(|x| {
                x.check == CheckType::Reach
                    && x.force_cancel
                    && x.vl >= 2.0
                    && x.detail_en.contains("FairReach")
            }),
            "2nd hit on overdue pre-teleport ghost must flag FairReach with VL >= 2.0: {f2:?}"
        );

        // 2. 0-FP control: legit 150ms RTT player with unconfirmed teleport aged 220ms
        //    (<= 150 + 165 = 315ms) must NOT be clamped or flagged.
        let mut legit = make_player(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut legit, 150);
        let legit_tp_tx = legit.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut legit_ent = TrackedCombatEntity::new_confirmed(92, (0.5, 4.0, 2.5), 1_000, false);
        legit_ent
            .in_flight
            .push_back((legit_tp_tx, (0.5, 4.0, 4.25), 1_000, true));
        legit.tracked_entities.push(legit_ent);

        let td_legit = collect_tx_entity_aabbs(&legit, EntityId(92), latest_tp, 1_220)
            .expect("legit tracked entity must return Some");
        assert!(
            !td_legit.is_backtrack_stalled,
            "legit 150ms RTT teleport aged 220ms (<= 315ms) must stay unstalled"
        );
        let f_legit = check_reach_and_hitbox_tx(
            &mut legit,
            Some(EntityId(92)),
            &[latest_tp],
            latest_tp,
            &empty,
            "world",
            1_220,
        );
        assert!(
            f_legit.is_empty(),
            "legit 150ms RTT player hitting pre-teleport within 315ms must stay 0 FP: {f_legit:?}"
        );

        // 3. Tx-EWMA inflation guard: attacker with 40ms physical KeepAlive ping whose
        //    `smoothed_tx_rtt_ms` inflated to 235ms (e.g., idle burst or Backtrack tx stall)
        //    must still clamp an overdue teleport at age=230ms (> 40 + 110 = 150ms).
        let mut inflated = make_player(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut inflated, 235);
        inflated.has_ping_sample = true;
        inflated.ping_ms = 40;
        let inf_tp_tx = inflated
            .tx_tracker
            .send_and_record(1_000, TxEvent::PingMarker);
        let mut inf_ent = TrackedCombatEntity::new_confirmed(93, (0.5, 4.0, 0.5), 1_000, false);
        inf_ent
            .in_flight
            .push_back((inf_tp_tx, (0.5, 4.0, 4.25), 1_000, true));
        inflated.tracked_entities.push(inf_ent);

        let td_inf = collect_tx_entity_aabbs(&inflated, EntityId(93), latest_tp, 1_230)
            .expect("tx-inflated tracked entity must return Some");
        assert!(
            td_inf.is_backtrack_stalled,
            "40ms physical ping with inflated 235ms tx EWMA must clamp overdue teleport at 230ms (> 150ms)"
        );
    }

    #[test]
    fn collect_tx_entity_aabbs_returns_none_for_stale_dropped_tx_far_from_latest() {
        use crate::player::TrackedCombatEntity;

        let mut p = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut p, 20);

        // Empty `in_flight` (simulating a dropped outbound EntityPosBatch under channel backpressure),
        // confirmed at z = 0.5 at t = 1_000.
        let ent = TrackedCombatEntity::new_confirmed(95, (0.5, 64.0, 0.5), 1_000, false);
        p.tracked_entities.push(ent);

        let latest_1b =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 1.5, 180.0, 0.0, true));
        let latest_stationary =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 0.9, 180.0, 0.0, true));

        // Within `250ms` (age = 100ms <= 250ms): still tracked.
        assert!(
            collect_tx_entity_aabbs(&p, EntityId(95), latest_1b, 1_100).is_some(),
            "fresh entry within 250ms must stay tracked"
        );

        // Stale (age = 260ms > 250ms) AND > 0.6 blocks away (dist = 1.0, dist_sq = 1.0 > 0.36):
        // must return `None` for clean `collect_lag_comp_aabbs` fallback!
        assert!(
            collect_tx_entity_aabbs(&p, EntityId(95), latest_1b, 1_260).is_none(),
            "stale empty in_flight > 0.6 blocks from latest_aabb must return None"
        );
        assert!(
            !has_usable_tx_entity_tracking(&p, EntityId(95), latest_1b, 1_260),
            "has_usable_tx_entity_tracking must also fall back for stale dropped-tx ghost"
        );

        // Stationary / nearby entity (dist = 0.4 <= 0.6 blocks): remains tracked even after 260ms.
        assert!(
            collect_tx_entity_aabbs(&p, EntityId(95), latest_stationary, 1_260).is_some(),
            "entity within 0.6 blocks of latest_aabb must stay tracked"
        );
    }

    #[test]
    fn wall_occlusion_ignores_stale_historical_box_20_blocks_away_in_open_air() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct BoundedCacheLookup {
            blocks: HashMap<BlockPos, BlockState>,
            sample_box_calls: AtomicUsize,
            get_block_calls: AtomicUsize,
        }

        impl BlockLookup for BoundedCacheLookup {
            fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
                self.get_block_calls.fetch_add(1, Ordering::Relaxed);
                self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
            }

            fn sample_box(
                &self,
                _world: &str,
                min_x: i32,
                min_y: i32,
                min_z: i32,
                dx: usize,
                dy: usize,
                dz: usize,
                out: &mut [BlockState],
            ) {
                self.sample_box_calls.fetch_add(1, Ordering::Relaxed);
                for iy in 0..dy {
                    let y = min_y + iy as i32;
                    for iz in 0..dz {
                        let z = min_z + iz as i32;
                        let row = (iy * dz + iz) * dx;
                        for ix in 0..dx {
                            let x = min_x + ix as i32;
                            out[row + ix] = self
                                .blocks
                                .get(&BlockPos::new(x, y, z))
                                .copied()
                                .unwrap_or(BlockState::AIR);
                        }
                    }
                }
            }
        }

        // Solid stone wall at x = 10 ([10.0, 11.0]), spanning y = 63..=67 and z = 17..=24.
        let mut wall = HashMap::new();
        for y in 63..=67 {
            for z in 17..=24 {
                wall.insert(BlockPos::new(10, y, z), BlockState::new(block::STONE, 0));
            }
        }
        let lookup = BoundedCacheLookup {
            blocks: wall,
            sample_box_calls: AtomicUsize::new(0),
            get_block_calls: AtomicUsize::new(0),
        };

        // Attacker standing in front of wall at x = 9.5 (eye at y = 65.62).
        let mut eyes = EyeList::new();
        eyes.push_unique((9.5, 65.62, 20.5));

        // Victim standing 1.4 blocks behind the solid wall (x = 12.4 vs wall back face 11.0).
        let victim_behind_wall =
            Aabb::from_player_location(&Location::new(12.4, 64.0, 20.5, 90.0, 0.0, true));
        // Stale pre-teleport historical box ~20 blocks away in open air on the attacker's side.
        let stale_open_air =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true));

        let occluded = is_attack_occluded_3d(
            &eyes,
            &[stale_open_air, victim_behind_wall],
            victim_behind_wall,
            &lookup,
            "world",
            47,
        );
        assert!(
            occluded,
            "victim 1.4 blocks behind solid wall must remain occluded despite stale 20-block-away open-air historical box"
        );
        assert_eq!(
            lookup.sample_box_calls.load(Ordering::Relaxed),
            1,
            "excluding out-of-range box must keep RaycastWorldCache within a single bounded sample_box"
        );
        assert_eq!(
            lookup.get_block_calls.load(Ordering::Relaxed),
            0,
            "bounded RaycastWorldCache must avoid fallback get_block calls"
        );

        // Fallback when ALL boxes exceed 6.0 blocks: must still test `latest_aabb` (behind wall),
        // NOT the 20-block-away open-air historical box.
        let far_victim_behind_wall =
            Aabb::from_player_location(&Location::new(18.0, 64.0, 20.5, 90.0, 0.0, true));
        assert!(
            is_attack_occluded_3d(
                &eyes,
                &[stale_open_air, far_victim_behind_wall],
                far_victim_behind_wall,
                &lookup,
                "world",
                47,
            ),
            "when all boxes exceed 6.0 blocks, occlusion must fall back to latest_aabb behind the wall"
        );
    }

    #[test]
    fn fair_reach_unconfirmed_entry_hk_relay_jitter_and_sprint_lerp_hull() {
        use crate::player::TrackedCombatEntity;

        let empty = EmptyBlockLookup;

        // 1. Unconfirmed `TrackedCombatEntity::new` (`has_confirmed == false`, e.g., Ender Pearl
        //    / first combat-entry RTT) MUST return `None` / `false` and fall back cleanly!
        let mut pearl = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut pearl, 80);
        let unconfirmed = TrackedCombatEntity::new(110, (0.5, 64.0, 2.5), 1_000, true);
        assert!(!unconfirmed.has_confirmed);
        pearl.tracked_entities.push(unconfirmed);
        let latest_2_5 =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));
        assert!(
            collect_tx_entity_aabbs(&pearl, EntityId(110), latest_2_5, 1_050).is_none(),
            "unconfirmed TrackedCombatEntity must return None to fall back to lag-comp"
        );
        assert!(
            !has_usable_tx_entity_tracking(&pearl, EntityId(110), latest_2_5, 1_050),
            "has_usable_tx_entity_tracking must return false for unconfirmed entry"
        );

        // 2. HK TCP L4 relay (180ms RTT + 260ms transient jitter spike => in_flight age 440ms,
        //    `tx_freeze_move_ticks == 1 < 3`, `440 <= severe 660ms`): 0 FairReach FP!
        let mut hk = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut hk, 180);
        hk.tx_freeze_move_ticks = 1;
        let _ = hk.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut hk_ent = TrackedCombatEntity::new_confirmed(111, (0.5, 64.0, 3.0), 1_000, false);
        hk_ent.in_flight.push_back((-2, (0.5, 64.0, 3.6), 1_000, false));
        hk_ent.in_flight.push_back((-3, (0.5, 64.0, 4.1), 1_250, false));
        hk.tracked_entities.push(hk_ent);

        let hk_latest =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 4.1, 180.0, 0.0, true));
        let td_hk = collect_tx_entity_aabbs(&hk, EntityId(111), hk_latest, 1_440)
            .expect("confirmed HK relay entity must return Some");
        assert_eq!(td_hk.fair_max_in_flight_age_ms, 430);
        assert!(
            !td_hk.is_backtrack_stalled,
            "single transient 260ms jitter spike over 180ms HK relay (age=440ms, freeze_ticks=1) must NOT engage FairReach"
        );
        let f_hk = check_reach_and_hitbox_tx(
            &mut hk,
            Some(EntityId(111)),
            &[hk_latest],
            hk_latest,
            &empty,
            "world",
            1_440,
        );
        assert!(
            f_hk.is_empty(),
            "HK relay 180ms RTT + 260ms jitter spike must stay 0 FairReach FP: {f_hk:?}"
        );

        // 3. Sprinting victim (`0.28 b/tick` along +Z) when FairReach engages: `fair_aabbs` MUST
        //    preserve the ~0.56-block trailing 3-tick vanilla lerp hull behind `anchor_pos`!
        let mut spr = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        activate_tx_rtt(&mut spr, 100); // fair_max = 350ms
        spr.tx_freeze_move_ticks = 3;
        let _ = spr.tx_tracker.send_and_record(1_000, TxEvent::PingMarker);
        let mut spr_ent = TrackedCombatEntity::new_confirmed(112, (0.5, 64.0, 3.00), 1_000, false);
        // 20Hz sprinting updates (+0.28 b/tick): at now=1_460, idx=2 (t=1_100, z=3.84) has
        // age=360ms >= 350ms (`anchor_idx = 2`), with `prev_anchor` 2 ticks earlier at z=3.28!
        spr_ent.in_flight.push_back((-2, (0.5, 64.0, 3.28), 1_000, false));
        spr_ent.in_flight.push_back((-3, (0.5, 64.0, 3.56), 1_050, false));
        spr_ent.in_flight.push_back((-4, (0.5, 64.0, 3.84), 1_100, false));
        spr_ent.in_flight.push_back((-5, (0.5, 64.0, 4.12), 1_150, false));
        spr.tracked_entities.push(spr_ent);

        let spr_latest =
            Aabb::from_player_location(&Location::new(0.5, 64.0, 4.12, 180.0, 0.0, true));
        let td_spr = collect_tx_entity_aabbs(&spr, EntityId(112), spr_latest, 1_460)
            .expect("confirmed sprinting entity must return Some");
        assert!(td_spr.is_backtrack_stalled);
        let fair_boxes = td_spr
            .fair_aabbs
            .as_ref()
            .expect("stalled sprinting entity must build fair_aabbs");
        let min_fair_z = fair_boxes
            .iter()
            .map(|b| b.min_z)
            .fold(f64::INFINITY, f64::min);
        // Without the trailing 3-tick lerp hull, min_z would be ~3.51 (3.84 - 0.33125);
        // with the lerp hull from z=3.28 toward z=3.84 (t=10/150), min_z reaches ~2.98!
        assert!(
            min_fair_z < 3.05,
            "fair_aabbs must include the 3-tick trailing lerp hull behind anchor_pos (z=3.84), got min_z={min_fair_z:.3}"
        );
    }

    #[test]
    fn autoblock_ab1_catches_same_tick_c08_swordblock_before_c02_attack() {
        let empty = EmptyBlockLookup;
        let victim = Aabb::from_player_location(&Location::new(0.5, 64.0, 2.5, 180.0, 0.0, true));

        let mut cheater = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        cheater.protocol_version = 47;
        cheater.has_received_movement = true;
        let mut caught = false;
        for cycle in 0..2u64 {
            let tick = 10 + cycle;
            let now = 2_000 + cycle * 50;
            cheater.client_tick_counter = tick;
            // Cheater sends `C08(SwordBlock)` BEFORE `C02(Attack)` on the exact same tick!
            cheater.using_item = true;
            cheater.last_use_kind = ItemUseKind::SwordBlock;
            cheater.last_use_start_tick = tick;
            cheater.using_item_since_ms = now;
            let f = check_killaura_attack(
                &mut cheater,
                EntityId(120),
                &[victim],
                victim,
                &empty,
                "world",
                None,
                now + 2,
                tick,
            );
            if f.iter().any(|x| {
                x.check == CheckType::KillAura && x.force_cancel && x.detail_en.contains("AutoBlock")
            }) {
                caught = true;
            }
        }
        assert!(
            caught,
            "same-tick 1.8.9 C08(SwordBlock) -> C02(Attack) must be caught by AB-1"
        );
    }

    #[test]
    fn aim_track_noisy_human_and_aim_reversal_self_strafe_zero_fp_and_cinematic_hardening() {
        let vic_loc0 = Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true);
        let vic_aabb0 = Aabb::from_player_location(&vic_loc0);

        // 1. Legit noisy human tracking (`σ ≈ 0.80°/tick` around true bearing on moving victim,
        //    mixing occasional tight matches with realistic human velocity noise) -> 0 Aim-Track FP!
        let mut human = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        human.last_switch_target = Some((EntityId(130), vic_aabb0, 1, 1_000));
        let noise_deg: [f64; 16] = [
            0.00, 0.15, -0.05, 0.90, -0.20, 0.05, 0.65, -0.20,
            -0.10, -1.30, -0.75, -0.55, -1.45, -0.40, -0.85, -1.10,
        ];
        let mut prev_y = 0.0_f32;
        for step in 0..48usize {
            let now = 1_050 + (step as u64) * 50;
            human.client_tick_counter = (step as u64) + 1;
            human.last_attack_ms = now;
            let vx = -2.0 + ((step % 16) as f64) * 0.25;
            let mv_loc = Location::new(vx, 64.0, 3.0, 180.0, 0.0, true);
            let mv_aabb = Aabb::from_player_location(&mv_loc);
            let vc = mv_aabb.center();
            let exact_ty = (-(vc.0 - 0.5)).atan2(vc.2 - 0.5).to_degrees();
            let ny = (exact_ty + noise_deg[step % noise_deg.len()]) as f32;
            if step == 0 {
                prev_y = ny;
            }
            let h_loc = human.location;
            let f = analyze_rotation_packet_with_target(
                &mut human,
                &h_loc,
                prev_y,
                14.0,
                ny,
                14.0,
                now,
                Some((mv_loc, mv_aabb)),
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-Track")),
                "legit σ=0.80°/tick noisy human tracking must stay 0 Aim-Track FP at step={step}: {f:?}"
            );
            prev_y = ny;
        }

        // 2. Legit self-strafe A/D switch (attacker alternates left/right while victim either
        //    reverses simultaneously OR moves steadily in one direction) -> 0 Aim-Reversal FP!
        let mut strafer = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        strafer.last_switch_target = Some((EntityId(131), vic_aabb0, 1, 5_000));
        let atk_xs = [0.5_f64, 0.72, 0.94, 0.72, 0.50, 0.72, 0.94, 0.72, 0.50, 0.72];
        let vic_xs = [0.5_f64, 0.62, 0.74, 0.62, 0.50, 0.62, 0.74, 0.62, 0.50, 0.62];
        let mut sy_prev = 0.0_f32;
        for idx in 0..atk_xs.len() {
            let now = 5_050 + (idx as u64) * 50;
            strafer.client_tick_counter = (idx as u64) + 1;
            strafer.last_attack_ms = now;
            let next_atk_loc = Location::new(atk_xs[idx], 64.0, 0.5, 0.0, 0.0, true);
            let mv_loc = Location::new(vic_xs[idx], 64.0, 3.0, 180.0, 0.0, true);
            let mv_aabb = Aabb::from_player_location(&mv_loc);
            let vc = mv_aabb.center();
            let ty = (-(vc.0 - next_atk_loc.x))
                .atan2(vc.2 - next_atk_loc.z)
                .to_degrees() as f32;
            if idx == 0 {
                sy_prev = ty;
            }
            let f = analyze_rotation_packet_with_target(
                &mut strafer,
                &next_atk_loc,
                sy_prev,
                14.0,
                ty,
                14.0,
                now,
                Some((mv_loc, mv_aabb)),
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-Reversal")),
                "legit attacker A/D strafe switch must stay 0 Aim-Reversal FP at idx={idx}: {f:?}"
            );
            strafer.prev_location = Some(strafer.location);
            strafer.location = next_atk_loc;
            sy_prev = ty;
        }
        assert_eq!(
            strafer.aim_reversal_buffer, 0.0,
            "attacker A/D strafe switches must never accumulate aim_reversal_buffer"
        );

        // 2b. Attacker A/D switch while victim moves steadily (+0.10 b/t, NO world-space reversal):
        //     bearing flips purely due to attacker strafe -> 0 Aim-Reversal FP!
        let mut strafer2 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        strafer2.last_switch_target = Some((EntityId(132), vic_aabb0, 1, 8_000));
        let atk2_xs = [0.5_f64, 0.78, 1.06, 0.78, 0.50, 0.78, 1.06, 0.78, 0.50, 0.78];
        let mut s2_prev = 0.0_f32;
        for (idx, &ax) in atk2_xs.iter().enumerate() {
            let now = 8_050 + (idx as u64) * 50;
            strafer2.client_tick_counter = (idx as u64) + 1;
            strafer2.last_attack_ms = now;
            let next_atk_loc = Location::new(ax, 64.0, 0.5, 0.0, 0.0, true);
            let mv_loc = Location::new(0.2 + (idx as f64) * 0.10, 64.0, 3.0, 180.0, 0.0, true);
            let mv_aabb = Aabb::from_player_location(&mv_loc);
            let vc = mv_aabb.center();
            let ty = (-(vc.0 - next_atk_loc.x))
                .atan2(vc.2 - next_atk_loc.z)
                .to_degrees() as f32;
            if idx == 0 {
                s2_prev = ty;
            }
            let f = analyze_rotation_packet_with_target(
                &mut strafer2,
                &next_atk_loc,
                s2_prev,
                14.0,
                ty,
                14.0,
                now,
                Some((mv_loc, mv_aabb)),
            );
            assert!(
                f.iter().all(|x| !x.detail_en.contains("Aim-Reversal")),
                "steady-victim attacker A/D switch must stay 0 Aim-Reversal FP at idx={idx}: {f:?}"
            );
            strafer2.prev_location = Some(strafer2.location);
            strafer2.location = next_atk_loc;
            s2_prev = ty;
        }
        assert_eq!(strafer2.aim_reversal_buffer, 0.0);

        // 3. `cinematic_pre_combat_ticks` decays on ANY non-smooth tick (even `< 3.0°`) AND
        //    bridging does NOT grant cinematic exemption when `cinematic_pre_combat_ticks < 6`!
        let mut cin_farm = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true));
        cin_farm.cinematic_pre_combat_ticks = 4;
        cin_farm.client_tick_counter = 1;
        // Small non-smooth mouse step (0.9° < 3.0°) must still decay `cinematic_pre_combat_ticks`!
        let _ = analyze_rotation_packet(&mut cin_farm, 0.0, 20.0, 0.9, 20.3, 1_000);
        assert_eq!(
            cin_farm.cinematic_pre_combat_ticks, 3,
            "non-smooth < 3° tick out of combat must decay cinematic_pre_combat_ticks"
        );

        // Exponential-smoothing Scaffold bot during `in_bridging` (`cinematic_pre_combat_ticks == 0`)
        // must NOT receive cinematic exemption and must flag `Scaffold (RotGCD)`!
        let mut scaf_exp = make_player(Location::new(0.5, 64.0, 0.5, -13.7, 75.0, true));
        scaf_exp.fitted_mouse_q = Some(0.15);
        scaf_exp.recent_bridge_places = 4;
        let mut sy = -13.7_f32;
        let mut scaf_exp_flagged = false;
        for i in 0..16u64 {
            let now = 2_000 + i * 50;
            scaf_exp.client_tick_counter = i + 1;
            scaf_exp.last_bridge_place_ms = now;
            let ny = sy + (0.0 - sy) * 0.19;
            let f = analyze_rotation_packet(&mut scaf_exp, sy, 75.0, ny, 75.0, now);
            if f.iter()
                .any(|x| x.check == CheckType::Scaffold && x.detail_en.contains("RotGCD"))
            {
                scaf_exp_flagged = true;
            }
            sy = ny;
        }
        assert!(
            scaf_exp_flagged,
            "exponential-smoothing Scaffold bot during bridging must NOT be exempted by cinematic filter"
        );
    }

    #[test]
    fn autoclicker_hardening_zero_fp_and_40_cps_same_ms_rmb_caught() {
        // 1. Legit bimodal butterfly clicking (`42ms / 78ms ± 5ms`, 140 clicks) -> 0 AutoClicker FP!
        let mut bf = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        bf.has_received_movement = true;
        let jitter5: [i64; 10] = [-4, 3, -1, 5, -3, 2, -5, 4, -2, 1];
        let mut t = 1_000u64;
        for i in 0..140usize {
            let base = if i % 2 == 0 { 42i64 } else { 78i64 };
            let dt = (base + jitter5[i % jitter5.len()]) as u64;
            t += dt;
            bf.client_tick_counter = (t - 1_000) / 50 + 1;
            bf.last_move_packet_ms = Some(t);
            let f = record_click_and_check(&mut bf, t, 250);
            assert!(
                f.is_empty(),
                "legit bimodal butterfly clicking (42/78 ± 5ms) must stay 0 AutoClicker FP at i={i}: {f:?}"
            );
        }

        // 2. Legit 13.3 CPS human (`75ms ± 8ms` bell-shaped jitter, 160 clicks) -> 0 TickPattern / AutoClicker FP!
        let mut c13 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        c13.has_received_movement = true;
        let jitter8: [i64; 16] = [-4, 2, -7, 6, -1, 3, -12, 9, -2, 4, -5, 1, 14, -3, 0, -5];
        let mut t13 = 20_000u64;
        for i in 0..160usize {
            let dt = (75i64 + jitter8[i % jitter8.len()]) as u64;
            t13 += dt;
            c13.client_tick_counter = (t13 - 20_000) / 50 + 1;
            c13.last_move_packet_ms = Some(t13);
            let f = record_click_and_check(&mut c13, t13, 250);
            assert!(
                f.is_empty(),
                "legit 13.3 CPS (75 ± 8ms) must stay 0 AutoClicker FP at i={i}: {f:?}"
            );
        }

        // 3. Low-ping (15ms) 1.8.9 50ms-quantized clicks (`50 / 100 / 150ms`) -> 0 DuplicateBuckets FP!
        let mut q18 = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        q18.protocol_version = 47;
        q18.has_received_movement = true;
        activate_tx_rtt(&mut q18, 15);
        let q50_dts: [u64; 10] = [50, 100, 50, 100, 150, 50, 100, 50, 150, 100];
        let mut tq = 40_000u64;
        for i in 0..120usize {
            tq += q50_dts[i % q50_dts.len()];
            q18.client_tick_counter = (tq - 40_000) / 50 + 1;
            q18.last_move_packet_ms = Some(tq);
            let f = record_click_and_check(&mut q18, tq, 250);
            assert!(
                f.is_empty(),
                "low-ping 1.8.9 50ms-quantized clicks must stay 0 DuplicateBuckets FP at i={i}: {f:?}"
            );
        }

        // 4. Low-ping 1.21.4 stationary ~10 CPS human (`26x 100ms + 1x 50ms + 1x 150ms`) -> 0 ConstantTickBot FP!
        let mut st_human = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        st_human.protocol_version = 769;
        st_human.has_received_movement = true;
        activate_tx_rtt(&mut st_human, 15);
        let mut ts = 60_000u64;
        for i in 0..42u64 {
            if i % 10 == 0 {
                st_human.client_tick_counter += 1;
                st_human.last_move_packet_ms = Some(ts);
            }
            let f = record_click_and_check(&mut st_human, ts, 250);
            assert!(
                f.is_empty(),
                "low-ping 1.21.4 stationary 10-CPS human must stay 0 ConstantTickBot FP at i={i}: {f:?}"
            );
            let step = match i % 28 {
                7 => 50,
                19 => 150,
                _ => 100,
            };
            ts += step;
        }

        // 5. Legit 1.8.9 ~18-20 CPS 50ms-quantized bridging (mean ≈ 50ms with occasional same-tick
        //    double & 2-tick gap -> exercises `!rmb_near_50_multiple` guard) -> 0 RMB FP!
        let mut bridge = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        bridge.protocol_version = 47;
        bridge.has_received_movement = true;
        let bridge_pattern: [u64; 12] = [50, 50, 0, 50, 50, 50, 50, 50, 0, 50, 100, 50];
        let mut tb = 80_000u64;
        for i in 0..64usize {
            tb += bridge_pattern[i % bridge_pattern.len()];
            bridge.client_tick_counter = (tb - 80_000) / 50 + 1;
            let f = check_rmb_autoclicker(&mut bridge, tb);
            assert!(
                f.is_empty(),
                "legit 1.8.9 18-CPS 50ms-quantized bridging must stay 0 RMB AutoClicker FP at i={i}: {f:?}"
            );
        }

        // 6. 40-CPS same-ms RMB burst bot (2 packets at identical `now_ms` every 50ms tick) -> CAUGHT by RMB-CPS!
        let mut burst_bot = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 75.0, true));
        burst_bot.protocol_version = 47;
        burst_bot.has_received_movement = true;
        let mut rmb_burst_caught = false;
        for tick in 1..=70u64 {
            let now = 100_000 + tick * 50;
            burst_bot.client_tick_counter = tick;
            let f1 = check_rmb_autoclicker(&mut burst_bot, now);
            let f2 = check_rmb_autoclicker(&mut burst_bot, now);
            if f1.iter().chain(f2.iter()).any(|x| {
                x.check == CheckType::AutoClicker && x.detail_en.contains("RMB-CPS")
            }) {
                rmb_burst_caught = true;
                break;
            }
        }
        assert!(
            rmb_burst_caught,
            "40-CPS same-ms RMB burst bot (2 packets/tick at identical now_ms) must be caught by RMB-CPS"
        );
    }

    #[test]
    fn aim_snap_stop_1_21_4_stationary_1hz_heartbeat_zero_fp_and_truncates_aim_ml() {
        let mut p = make_player(Location::new(0.5, 64.0, 0.5, -55.0, 0.0, true));
        p.protocol_version = 769;
        p.has_received_movement = true;
        let vic_loc = Location::new(0.5, 64.0, 3.0, 180.0, 0.0, true);
        let vic_aabb = Aabb::from_player_location(&vic_loc);
        let p_loc = p.location;

        for round in 0..5u64 {
            let t_flick = 1_000 + round * 1_500;
            p.client_tick_counter = round * 2 + 1;
            p.last_attack_ms = t_flick;
            p.last_movement_packet_ms = t_flick.saturating_sub(50);
            p.prev_move_packet_dt_ms = 50;
            // Legit fast >= 45° flick onto victim -> arms `snap_stop_armed = true`.
            let f_flick = analyze_rotation_packet_with_target(
                &mut p,
                &p_loc,
                -55.0,
                0.0,
                0.0,
                14.0,
                t_flick,
                Some((vic_loc, vic_aabb)),
            );
            assert!(f_flick.is_empty());
            assert!(p.snap_stop_armed);
            p.aim_ml_ring.mark_pending_attack(false);

            // 1.21.4 stationary 1Hz heartbeat 1000ms later (`idle_rot_gap == true`, `dyaw=0, dpitch=0`):
            // MUST clear `snap_stop_armed`, stay 0 `Aim-SnapStop` FP, and truncate `aim_ml_ring`!
            let t_hb = t_flick + 1_000;
            p.client_tick_counter = round * 2 + 2;
            p.last_movement_packet_ms = t_flick;
            p.prev_move_packet_dt_ms = 1_000;
            let f_hb = analyze_rotation_packet_with_target(
                &mut p,
                &p_loc,
                0.0,
                14.0,
                0.0,
                14.0,
                t_hb,
                Some((vic_loc, vic_aabb)),
            );
            assert!(
                f_hb.iter().all(|x| !x.detail_en.contains("Aim-SnapStop")),
                "1.21.4 1Hz stationary heartbeat after flick must stay 0 Aim-SnapStop FP: {f_hb:?}"
            );
            assert!(!p.snap_stop_armed);
            assert_eq!(p.snap_stop_buffer, 0.0);
            assert_eq!(
                p.aim_ml_ring.pending_eval_tick(),
                None,
                "idle_rot_gap > 120ms must call aim_ml_ring.mark_truncation()"
            );
        }
    }

    #[test]
    fn scaffold_snapback_telly_pitch_change_zero_fp_and_86_deg_pitch_down_caught() {
        // 1. Telly/clutch yaw-only return WITH pitch change (`20° -> 78° -> 35°`, pitch_err=15° > 1.5°) -> 0 FP!
        let mut telly = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true));
        for round in 0..5u64 {
            let t0 = 1_000 + round * 400;
            let tick0 = 10 + round * 6;
            telly.client_tick_counter = tick0;
            let _ = analyze_rotation_packet(&mut telly, 0.0, 20.0, 135.0, 78.0, t0);
            telly.last_bridge_place_ms = t0 + 5;
            telly.last_bridge_place_tick = tick0;
            telly.client_tick_counter = tick0 + 1;
            let f = analyze_rotation_packet(&mut telly, 135.0, 78.0, 0.5, 35.0, t0 + 50);
            assert!(
                f.iter().all(|x| !x.detail_en.contains("SnapBack")),
                "Telly yaw-only return with pitch change must stay 0 Scaffold (SnapBack) FP: {f:?}"
            );
        }
        assert_eq!(telly.scaffold_snapback_buffer, 0.0);

        // 2. Pitch-down `86°` Scaffold snap-back (`20° -> 86° -> 20.4°`) with Vanilla 1.8.9
        //    `C08`-before-`C03` tick ordering (`last_bridge_place_tick == armed_tick - 1`) -> CAUGHT!
        let mut scaf = make_player(Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true));
        let mut caught = false;
        for round in 0..3u64 {
            let t0 = 10_000 + round * 400;
            let tick0 = 20 + round * 6;
            // C08 arrives BEFORE C03 on tick `tick0`, so `last_bridge_place_tick == tick0 - 1`.
            scaf.last_bridge_place_ms = t0.saturating_sub(5);
            scaf.last_bridge_place_tick = tick0 - 1;
            scaf.client_tick_counter = tick0;
            // Turn-in looks straight down at `pitch = 86°` (>= 85°) — must STILL arm!
            let _ = analyze_rotation_packet(&mut scaf, 0.0, 20.0, 135.0, 86.0, t0);
            assert!(
                scaf.scaffold_snapback_arm.is_some(),
                "looking down to 86° on intermediate place tick must still arm scaffold_snapback_arm"
            );
            scaf.client_tick_counter = tick0 + 1;
            let f = analyze_rotation_packet(&mut scaf, 135.0, 86.0, 0.5, 20.4, t0 + 50);
            if f.iter()
                .any(|x| x.check == CheckType::Scaffold && x.detail_en.contains("SnapBack"))
            {
                caught = true;
            }
        }
        assert!(
            caught,
            "pitch-down 86° Scaffold snap-back with 1.8.9 C08-before-C03 ordering must be caught"
        );
    }

    #[test]
    fn distant_pre_teleport_ghost_cannot_bypass_killaura_fov_or_post_look() {
        let world = EmptyBlockLookup;
        // Attacker faces North-ish (yaw=160°); live victim is 2.0b South (+Z, 160° behind attacker),
        // while a stale pre-teleport ghost sits 7.1b ahead inside the attacker's 65° FOV cone.
        let atk_loc = Location::new(0.5, 4.0, 16.5, 160.0, 0.0, true);
        let mut p = make_player(atk_loc);
        p.has_received_movement = true;
        p.client_tick_counter = 10;

        let latest_aabb = Aabb::from_player_location(&Location::new(0.5, 4.0, 18.5, 180.0, 0.0, true));
        let distant_ghost =
            Aabb::from_player_location(&Location::new(4.35, 4.0, 10.5, 90.0, 0.0, true));
        let hist = [distant_ghost, latest_aabb];

        // Hit 1: distant ghost must NOT pass FOV or get recorded into `pending_attack_fov`.
        let _ = check_reach_and_hitbox(&mut p, &hist, latest_aabb, &world, "world", 1_000);
        let f1 = check_killaura_attack(
            &mut p,
            EntityId(2),
            &hist,
            latest_aabb,
            &world,
            "world",
            None,
            1_000,
            20,
        );
        assert!(f1.is_empty(), "1st hit buffers FOV before emitting: {f1:?}");
        assert!(
            p.killaura_fov_buffer >= 1.0,
            "distant pre-teleport ghost must not suppress KillAura FOV buffer"
        );
        assert!(
            p.pending_attack_fov
                .as_ref()
                .is_some_and(|pf| !pf.target_aabbs.contains(&distant_ghost)),
            "distant pre-teleport ghost must be excluded from pending_attack_fov"
        );

        // Next tick PosLook still facing 160° away must NOT refund `killaura_fov_buffer`.
        p.client_tick_counter = 11;
        let _ = resolve_pending_attack_look(&mut p, &atk_loc, "world", &world, 1_050);
        assert!(
            p.killaura_fov_buffer >= 1.0,
            "post-look facing distant pre-teleport ghost must not refund KillAura FOV buffer"
        );

        // Hit 2: flags blatant backwards KillAura FOV with `force_cancel = true`.
        let _ = check_reach_and_hitbox(&mut p, &hist, latest_aabb, &world, "world", 1_100);
        let f2 = check_killaura_attack(
            &mut p,
            EntityId(2),
            &hist,
            latest_aabb,
            &world,
            "world",
            None,
            1_100,
            22,
        );
        assert!(
            f2.iter().any(|x| x.check == CheckType::KillAura && x.force_cancel),
            "2nd backwards hit must flag & cancel KillAura FOV despite distant pre-teleport ghost: {f2:?}"
        );
    }
}
