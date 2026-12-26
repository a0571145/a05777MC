//! Clean-room pure-Rust 32-tick attack-centered local AimAssist / KillAura neural
//! classifier (`AGPL-3.0-only`).
//!
//! Designed for zero-allocation hot-path evaluation (`< 20 µs` on stack) with zero
//! external dependencies (`std`-only):
//! - Fixed 48-tick ring buffer ([`AimWindowRing`]) capturing exact `[atk-15 ..= atk+16]`
//!   32-tick windows centered on combat hits, throttled to at most one evaluation per
//!   16 client ticks and guarded against teleport / forced-rotation truncation.
//! - Hybrid temporal-kinematic neural architecture ([`LocalAimModel`]):
//!   `Conv1d(8 -> 16, k=3)` -> `ReLU` -> `Conv1d(16 -> 16, k=3)` -> `ReLU` ->
//!   `GlobalAvgPool(16) + GlobalMaxPool(16)` (32 temporal features) concatenated with
//!   12 sign-invariant kinematic summary features (44 total) -> `Linear(44 -> 16)` ->
//!   `ReLU` -> `Linear(16 -> 1)` -> `Sigmoid`.
//! - Calibrated offline against realistic human PvP motor dynamics (800-DPI tracking,
//!   minimum-jerk fast flick + overshoot, low-DPI smooth arm sweeps, stationary
//!   strafe-aiming, jitter-clicking, and cinematic camera pans) and modern cheats
//!   (including GCD-fixed exponential AimAssist, constant-velocity KillAura lock,
//!   snap-on-attack + freeze, sub-human 1-tick lateral reversals, and silent snap-return).

use std::sync::OnceLock;

/// Number of ticks in each attack-centered evaluation window (`[atk-15 ..= atk+16]`).
pub const AIM_ML_WINDOW_TICKS: usize = 32;
/// Fixed ring-buffer capacity retaining recent ticks for delayed window extraction.
pub const AIM_ML_RING_CAP: usize = 48;
/// Number of normalized per-tick input channels fed into the temporal `Conv1d` tower.
pub const AIM_ML_FEATURES: usize = 8;

/// Sample was affected by a server teleport, respawn, setback, or forced rotation.
pub const AIM_ML_FLAG_TELEPORT_OR_FORCED: u8 = 1 << 0;
/// Player was actively under knockback impulse on this tick.
pub const AIM_ML_FLAG_IN_KB: u8 = 1 << 1;
/// An attack hit connected on this tick.
pub const AIM_ML_FLAG_HIT_CONNECTED: u8 = 1 << 2;
/// Combat target entity switched on this tick.
pub const AIM_ML_FLAG_TARGET_SWITCHED: u8 = 1 << 3;
/// Valid combat target bearing error was available on this tick.
pub const AIM_ML_FLAG_HAS_TARGET: u8 = 1 << 4;
/// Combat target entity moved horizontally in world space on this tick.
pub const AIM_ML_FLAG_VICTIM_MOVED: u8 = 1 << 5;

/// Default cheat-probability threshold for flagging ML aim anomalies.
pub const AIM_ML_DEFAULT_THRESHOLD: f32 = 0.90;

/// Minimum number of target-tracked ticks (`AIM_ML_FLAG_HAS_TARGET`) required in a
/// 32-tick window before evaluation is permitted.
const MIN_TARGET_TICKS: usize = 12;
/// Minimum number of non-KB ticks where the combat target actually moved in world space
/// (`AIM_ML_FLAG_VICTIM_MOVED`) before non-snap-return AimAssist scores can exceed the floor cap.
const MIN_VICTIM_MOVED_TICKS: u8 = 6;
/// Post-attack lookahead ticks appended after an attack tick (`[atk-15 ..= atk+16]`).
const POST_ATTACK_LOOKAHEAD: u64 = 16;
/// Minimum tick spacing between consecutive window evaluations.
const EVAL_THROTTLE_TICKS: u64 = 16;

const CONV1_OUT: usize = 16;
const CONV2_OUT: usize = 16;
const KIN_FEATURES: usize = 12;
const FC1_IN: usize = CONV2_OUT * 2 + KIN_FEATURES; // 44
const FC1_OUT: usize = 16;

/// Precomputed `exp(-(t as f32) / 5.0)` for `t in 0..=32` (avoids 32 `expf` calls per window).
const ATTACK_PROX_LUT: [f32; AIM_ML_WINDOW_TICKS + 1] = [
    1.0, 0.8187308, 0.670_32, 0.5488116, 0.449_329, 0.3678794, 0.3011942, 0.246_597,
    0.2018965, 0.1652989, 0.1353353, 0.1108032, 0.0907180, 0.0742736, 0.0608101, 0.0497871,
    0.0407622, 0.0333733, 0.0273237, 0.0223708, 0.0183156, 0.0149956, 0.0122773, 0.0100518,
    0.0082297, 0.0067379, 0.0055166, 0.0045166, 0.0036979, 0.0030276, 0.0024788, 0.0020294,
    0.0016616,
];

/// Single-tick rotation and target-tracking observation stored in [`AimWindowRing`].
///
/// Sign convention:
/// - `signed_dyaw = wrap_angle_deg(cur_yaw - prev_yaw)`
/// - `signed_dpitch = cur_pitch - prev_pitch`
/// - `target_yaw_err = wrap_angle_deg(target_yaw - cur_yaw)` (shortest signed degrees
///   from player crosshair to victim center; positive means rotating `+yaw` approaches
///   the victim; `0.0` when [`AIM_ML_FLAG_HAS_TARGET`] is unset)
/// - `target_pitch_err = target_pitch - cur_pitch` (`0.0` when no target)
#[derive(Copy, Clone, Debug, Default)]
pub struct AimTickSample {
    /// Raw signed yaw delta in degrees (`wrap_deg(yaw - prev_yaw)`).
    pub signed_dyaw: f32,
    /// Raw signed pitch delta in degrees (`pitch - prev_pitch`).
    pub signed_dpitch: f32,
    /// Yaw angular acceleration in deg/tick² (`dyaw - prev_dyaw`).
    pub accel_yaw: f32,
    /// Pitch angular acceleration in deg/tick² (`dpitch - prev_dpitch`).
    pub accel_pitch: f32,
    /// Signed shortest yaw angle in degrees to victim center (`0.0` if no target).
    pub target_yaw_err: f32,
    /// Signed pitch angle in degrees to victim center (`0.0` if no target).
    pub target_pitch_err: f32,
    /// Ticks elapsed since most recent attack hit (saturated at `32`).
    pub ticks_since_attack: u16,
    /// Bitmask of `AIM_ML_FLAG_*` state bits.
    pub flags: u8,
}

/// Inline, zero-allocation 48-tick ring buffer managing attack-centered 32-tick windows
/// and per-player ML violation buffer state.
#[derive(Clone, Debug)]
pub struct AimWindowRing {
    samples: [AimTickSample; AIM_ML_RING_CAP],
    slot_ticks: [u64; AIM_ML_RING_CAP],
    head: usize,
    len: usize,
    last_tick: u64,
    pending_eval_tick: Option<u64>,
    last_eval_tick: u64,
    has_evaluated: bool,
    pending_attack_flags: u8,
    pending_attack_arm: bool,
    truncate_next: bool,
    /// Persistent per-player ML aim suspicion buffer for multi-window confirmation.
    pub ml_aim_buffer: f64,
}

impl Default for AimWindowRing {
    fn default() -> Self {
        Self::new()
    }
}

impl AimWindowRing {
    /// Creates an empty [`AimWindowRing`] with zeroed samples and zero buffer.
    pub fn new() -> Self {
        Self {
            samples: [AimTickSample::default(); AIM_ML_RING_CAP],
            slot_ticks: [0; AIM_ML_RING_CAP],
            head: 0,
            len: 0,
            last_tick: 0,
            pending_eval_tick: None,
            last_eval_tick: 0,
            has_evaluated: false,
            pending_attack_flags: 0,
            pending_attack_arm: false,
            truncate_next: false,
            ml_aim_buffer: 0.0,
        }
    }

    /// Clears the sample window cleanly on teleport, respawn, or world transfer.
    ///
    /// Preserves [`Self::ml_aim_buffer`] so repeated cheaters cannot clear accumulated
    /// suspicion by respawning or teleporting, while guaranteeing no partial pre-teleport
    /// window can be evaluated until 32 fresh ticks are recorded.
    pub fn reset(&mut self) {
        self.samples = [AimTickSample::default(); AIM_ML_RING_CAP];
        self.slot_ticks = [0; AIM_ML_RING_CAP];
        self.head = 0;
        self.len = 0;
        self.last_tick = 0;
        self.pending_eval_tick = None;
        self.last_eval_tick = 0;
        self.has_evaluated = false;
        self.pending_attack_flags = 0;
        self.pending_attack_arm = false;
        self.truncate_next = false;
    }

    /// Marks the latest recorded sample (if any) and the next incoming tick with
    /// [`AIM_ML_FLAG_TELEPORT_OR_FORCED`] and cancels any armed pending evaluation so
    /// teleports or forced rotations never cause false positives.
    pub fn mark_truncation(&mut self) {
        if self.len > 0 {
            let latest = (self.head + AIM_ML_RING_CAP - 1) % AIM_ML_RING_CAP;
            self.samples[latest].flags |= AIM_ML_FLAG_TELEPORT_OR_FORCED;
        }
        self.truncate_next = true;
        self.pending_eval_tick = None;
        self.pending_attack_flags = 0;
        self.pending_attack_arm = false;
    }

    /// Pushes one client tick's [`AimTickSample`] into the 48-tick ring buffer.
    ///
    /// If `client_tick == self.last_tick` (e.g., 1.17+ `dup_posrot_followup` within the same
    /// client tick), the latest ring slot is overwritten in-place instead of double-pushing,
    /// preserving any `HIT_CONNECTED`, `TARGET_SWITCHED`, or `TELEPORT_OR_FORCED` flags already
    /// stamped on that tick.
    pub fn push_tick(&mut self, client_tick: u64, mut sample: AimTickSample) {
        sample.ticks_since_attack = sample.ticks_since_attack.min(AIM_ML_WINDOW_TICKS as u16);

        if self.len > 0 && client_tick == self.last_tick {
            let latest = (self.head + AIM_ML_RING_CAP - 1) % AIM_ML_RING_CAP;
            let preserved = self.samples[latest].flags
                & (AIM_ML_FLAG_HIT_CONNECTED
                    | AIM_ML_FLAG_TARGET_SWITCHED
                    | AIM_ML_FLAG_TELEPORT_OR_FORCED);
            sample.flags |= preserved;
            if (sample.flags & AIM_ML_FLAG_HIT_CONNECTED) != 0 {
                sample.ticks_since_attack = 0;
            }
            self.samples[latest] = sample;
            self.slot_ticks[latest] = client_tick;
            return;
        }

        if self.truncate_next {
            sample.flags |= AIM_ML_FLAG_TELEPORT_OR_FORCED;
            self.truncate_next = false;
        }
        if self.pending_attack_flags != 0 {
            sample.ticks_since_attack = 0;
            sample.flags |= self.pending_attack_flags;
            self.pending_attack_flags = 0;
            if self.pending_attack_arm {
                self.pending_attack_arm = false;
                let mut target = client_tick.saturating_add(POST_ATTACK_LOOKAHEAD);
                if self.has_evaluated {
                    target = target.max(self.last_eval_tick.saturating_add(EVAL_THROTTLE_TICKS));
                }
                self.pending_eval_tick = Some(target);
            }
        }
        self.samples[self.head] = sample;
        self.slot_ticks[self.head] = client_tick;
        self.head = (self.head + 1) % AIM_ML_RING_CAP;
        if self.len < AIM_ML_RING_CAP {
            self.len += 1;
        }
        self.last_tick = client_tick;
    }

    /// Queues a combat attack for the **next** incoming client tick's `push_tick`.
    ///
    /// Matches Vanilla `1.8.9–1.21.4` packet ordering where `C02 Attack` arrives *before*
    /// `C03 Move(T)` (while `client_tick_counter == last_tick == T - 1`), ensuring
    /// [`AIM_ML_FLAG_HIT_CONNECTED`] / [`AIM_ML_FLAG_TARGET_SWITCHED`] and
    /// `ticks_since_attack = 0` are stamped onto tick `T` rather than retroactively
    /// corrupting tick `T - 1`.
    pub fn mark_pending_attack(&mut self, target_switched: bool) {
        let mut atk_flags = AIM_ML_FLAG_HIT_CONNECTED;
        if target_switched {
            atk_flags |= AIM_ML_FLAG_TARGET_SWITCHED;
        }
        self.pending_attack_flags |= atk_flags;

        if self.pending_eval_tick.is_none() {
            self.pending_attack_arm = true;
            if self.len > 0 {
                let next_tick = self.last_tick.saturating_add(1);
                let mut target = next_tick.saturating_add(POST_ATTACK_LOOKAHEAD);
                if self.has_evaluated {
                    target = target.max(self.last_eval_tick.saturating_add(EVAL_THROTTLE_TICKS));
                }
                self.pending_eval_tick = Some(target);
            }
        }
    }

    /// Records a combat attack at `client_tick`, stamping `ticks_since_attack = 0` and
    /// [`AIM_ML_FLAG_HIT_CONNECTED`] (plus [`AIM_ML_FLAG_TARGET_SWITCHED`] when
    /// `target_switched` is true), and arms `pending_eval_tick = Some(client_tick + 16)`
    /// if not already armed (throttled to at most one evaluation every 16 ticks).
    ///
    /// Supports both packet orders: calling `mark_attack` after `push_tick(client_tick)`
    /// updates the current slot in-place; calling `mark_attack(next_tick, ...)` when
    /// `next_tick > last_tick` (or calling [`Self::mark_pending_attack`]) queues the hit
    /// flags onto the immediately following `push_tick`.
    pub fn mark_attack(&mut self, client_tick: u64, target_switched: bool) {
        let mut atk_flags = AIM_ML_FLAG_HIT_CONNECTED;
        if target_switched {
            atk_flags |= AIM_ML_FLAG_TARGET_SWITCHED;
        }
        if self.len > 0 && self.last_tick == client_tick {
            let latest = (self.head + AIM_ML_RING_CAP - 1) % AIM_ML_RING_CAP;
            self.samples[latest].ticks_since_attack = 0;
            self.samples[latest].flags |= atk_flags;
        } else {
            self.pending_attack_flags |= atk_flags;
        }

        if self.pending_eval_tick.is_none() {
            self.pending_attack_arm = false;
            let mut target = client_tick.saturating_add(POST_ATTACK_LOOKAHEAD);
            if self.has_evaluated {
                target = target.max(self.last_eval_tick.saturating_add(EVAL_THROTTLE_TICKS));
            }
            self.pending_eval_tick = Some(target);
        }
    }

    /// Extracts the exact 32-tick window `[atk-15 ..= atk+16]` once `client_tick` reaches
    /// the armed evaluation tick, provided at least 32 ticks exist, none carry
    /// [`AIM_ML_FLAG_TELEPORT_OR_FORCED`], and at least 12 carry [`AIM_ML_FLAG_HAS_TARGET`].
    pub fn take_ready_window(
        &mut self,
        client_tick: u64,
    ) -> Option<[AimTickSample; AIM_ML_WINDOW_TICKS]> {
        let target_tick = self.pending_eval_tick?;
        if client_tick < target_tick {
            return None;
        }
        self.pending_eval_tick = None;

        if self.len < AIM_ML_WINDOW_TICKS {
            return None;
        }

        // Align window end to `target_tick` if extra ticks were pushed before polling.
        let mut end_back = 0usize;
        if self.last_tick > target_tick {
            let max_back = self.len - AIM_ML_WINDOW_TICKS;
            while end_back < max_back {
                let slot = (self.head + AIM_ML_RING_CAP - 1 - end_back) % AIM_ML_RING_CAP;
                if self.slot_ticks[slot] <= target_tick {
                    break;
                }
                end_back += 1;
            }
        }

        let start =
            (self.head + AIM_ML_RING_CAP - end_back - AIM_ML_WINDOW_TICKS) % AIM_ML_RING_CAP;
        let mut window = [AimTickSample::default(); AIM_ML_WINDOW_TICKS];
        let mut target_ticks = 0usize;
        for (i, dst) in window.iter_mut().enumerate() {
            let s = self.samples[(start + i) % AIM_ML_RING_CAP];
            if (s.flags & AIM_ML_FLAG_TELEPORT_OR_FORCED) != 0 {
                return None;
            }
            if (s.flags & AIM_ML_FLAG_HAS_TARGET) != 0 {
                target_ticks += 1;
            }
            *dst = s;
        }

        if target_ticks < MIN_TARGET_TICKS {
            return None;
        }

        self.last_eval_tick = client_tick;
        self.has_evaluated = true;
        Some(window)
    }

    /// Returns the number of samples currently stored in the ring (`0..=48`).
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if no ticks are stored in the ring.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Returns the client tick of the most recently pushed sample (`0` if empty).
    #[inline]
    pub fn last_tick(&self) -> u64 {
        self.last_tick
    }

    /// Returns the currently armed evaluation tick, if any.
    #[inline]
    pub fn pending_eval_tick(&self) -> Option<u64> {
        self.pending_eval_tick
    }

    /// Returns the client tick of the most recent completed window evaluation (`0` if none).
    #[inline]
    pub fn last_eval_tick(&self) -> u64 {
        self.last_eval_tick
    }
}

/// Output of [`LocalAimModel::evaluate`] / [`evaluate_aim_window`].
#[derive(Clone, Debug)]
pub struct AimInferenceResult {
    /// Calibrated cheat probability in `0.0..=1.0`.
    pub probability: f32,
    /// Human-readable dominant detection mechanism (`"SmoothConvergence"`, `"SnapLock"`,
    /// `"SubHumanReversal"`, `"NeuralComposite"`, or `"Clean"`).
    pub dominant_signal: &'static str,
    /// Count of samples in the 32-tick window with [`AIM_ML_FLAG_HAS_TARGET`] set.
    pub active_target_ticks: u8,
}

/// Stack-allocated, zero-heap-allocation local AimAssist / KillAura neural classifier.
///
/// Forward pass architecture:
/// 1. `Conv1d(in=8, out=16, kernel=3, pad=1)` -> `ReLU`
/// 2. `Conv1d(in=16, out=16, kernel=3, pad=1)` -> `ReLU`
/// 3. `GlobalAvgPool(16)` + `GlobalMaxPool(16)` = `32` temporal neural features
/// 4. Concatenated with `12` sign-invariant kinematic summary features = `44` features
/// 5. `Linear(44 -> 16)` -> `ReLU` -> `Linear(16 -> 1)` -> `Sigmoid`
///
/// Weight layout uses `[out_ch][kernel_pos][in_ch]` so innermost dot products are
/// contiguous `8`-wide / `16`-wide `f32` vectors for optimal SIMD auto-vectorization.
#[derive(Clone, Debug)]
pub struct LocalAimModel {
    conv1_w: [[[f32; AIM_ML_FEATURES]; 3]; CONV1_OUT],
    conv1_b: [f32; CONV1_OUT],
    conv2_w: [[[f32; CONV1_OUT]; 3]; CONV2_OUT],
    conv2_b: [f32; CONV2_OUT],
    fc1_w: [[f32; FC1_IN]; FC1_OUT],
    fc1_b: [f32; FC1_OUT],
    fc2_w: [f32; FC1_OUT],
    fc2_b: f32,
}

impl Default for LocalAimModel {
    fn default() -> Self {
        Self::new_calibrated()
    }
}

impl LocalAimModel {
    /// Constructs a [`LocalAimModel`] loaded with the calibrated static `f32` weights.
    pub fn new_calibrated() -> Self {
        Self {
            conv1_w: CONV1_W,
            conv1_b: CONV1_B,
            conv2_w: CONV2_W,
            conv2_b: CONV2_B,
            fc1_w: FC1_W,
            fc1_b: FC1_B,
            fc2_w: FC2_W,
            fc2_b: FC2_B,
        }
    }

    /// Evaluates a 32-tick attack-centered window with zero heap allocations.
    ///
    /// Immediately returns `probability = 0.0` (`"Clean"`) if the window contains any
    /// [`AIM_ML_FLAG_TELEPORT_OR_FORCED`] sample, fewer than `12` target-tracked ticks,
    /// or negligible rotational motion (stationary camera). Enforces a deterministic
    /// kinematic floor guard capping probability `<= 0.22` (`"Clean"`) when fewer than `6`
    /// non-KB ticks observe [`AIM_ML_FLAG_VICTIM_MOVED`] and no blatant out-and-back silent
    /// snap-return occurred.
    pub fn evaluate(&self, window: &[AimTickSample; AIM_ML_WINDOW_TICKS]) -> AimInferenceResult {
        let mut active_target_ticks: u8 = 0;
        let mut active_victim_moved_ticks: u8 = 0;
        let mut total_rot = 0.0_f32;
        let mut max_rot = 0.0_f32;

        for s in window {
            if (s.flags & AIM_ML_FLAG_TELEPORT_OR_FORCED) != 0 {
                return AimInferenceResult {
                    probability: 0.0,
                    dominant_signal: "Clean",
                    active_target_ticks,
                };
            }
            if (s.flags & AIM_ML_FLAG_HAS_TARGET) != 0 {
                active_target_ticks = active_target_ticks.saturating_add(1);
                if (s.flags & AIM_ML_FLAG_VICTIM_MOVED) != 0
                    && (s.flags & AIM_ML_FLAG_IN_KB) == 0
                {
                    active_victim_moved_ticks = active_victim_moved_ticks.saturating_add(1);
                }
            }
            let dy = sanitize(s.signed_dyaw);
            let dp = sanitize(s.signed_dpitch);
            let mag = fast_hypot(dy, dp);
            total_rot += mag;
            if mag > max_rot {
                max_rot = mag;
            }
        }

        if usize::from(active_target_ticks) < MIN_TARGET_TICKS
            || total_rot < 2.5
            || max_rot < 0.25
        {
            return AimInferenceResult {
                probability: 0.0,
                dominant_signal: "Clean",
                active_target_ticks,
            };
        }

        let x_pad = extract_temporal_features_padded(window);
        let (kin, has_blatant_snap_return) = extract_kinematic_features(window);
        let mut probability = self.forward_stack(&x_pad, &kin);
        if active_victim_moved_ticks < MIN_VICTIM_MOVED_TICKS && !has_blatant_snap_return {
            probability = (probability * 0.25).min(0.22);
        }
        let dominant_signal = classify_dominant_signal(probability, &kin);

        AimInferenceResult {
            probability,
            dominant_signal,
            active_target_ticks,
        }
    }

    #[inline]
    fn forward_stack(
        &self,
        x_pad: &[[f32; AIM_ML_FEATURES]; AIM_ML_WINDOW_TICKS + 2],
        kin: &[f32; KIN_FEATURES],
    ) -> f32 {
        // Layer 1: branchless zero-padded Conv1d(8 -> 16, k=3) + ReLU
        let mut h1_pad = [[0.0_f32; CONV1_OUT]; AIM_ML_WINDOW_TICKS + 2];
        for t in 0..AIM_ML_WINDOW_TICKS {
            let x0 = &x_pad[t];
            let x1 = &x_pad[t + 1];
            let x2 = &x_pad[t + 2];
            let dst = &mut h1_pad[t + 1];
            for o in 0..CONV1_OUT {
                let w0 = &self.conv1_w[o][0];
                let w1 = &self.conv1_w[o][1];
                let w2 = &self.conv1_w[o][2];
                let mut acc = self.conv1_b[o];
                for i in 0..AIM_ML_FEATURES {
                    acc += w0[i] * x0[i] + w1[i] * x1[i] + w2[i] * x2[i];
                }
                dst[o] = if acc > 0.0 { acc } else { 0.0 };
            }
        }

        // Layer 2: branchless zero-padded Conv1d(16 -> 16, k=3) + ReLU fused with
        // GlobalAvgPool(16) + GlobalMaxPool(16) (ReLU guarantees non-negative activations).
        let mut sum_pool = [0.0_f32; CONV2_OUT];
        let mut max_pool = [0.0_f32; CONV2_OUT];
        for t in 0..AIM_ML_WINDOW_TICKS {
            let r0 = &h1_pad[t];
            let r1 = &h1_pad[t + 1];
            let r2 = &h1_pad[t + 2];
            for o in 0..CONV2_OUT {
                let w0 = &self.conv2_w[o][0];
                let w1 = &self.conv2_w[o][1];
                let w2 = &self.conv2_w[o][2];
                let mut acc = self.conv2_b[o];
                for i in 0..CONV1_OUT {
                    acc += w0[i] * r0[i] + w1[i] * r1[i] + w2[i] * r2[i];
                }
                let v = if acc > 0.0 { acc } else { 0.0 };
                sum_pool[o] += v;
                if v > max_pool[o] {
                    max_pool[o] = v;
                }
            }
        }

        // Concatenate pooled temporal features (32) + kinematic summaries (12) = 44
        let mut feat = [0.0_f32; FC1_IN];
        const INV_T: f32 = 1.0 / (AIM_ML_WINDOW_TICKS as f32);
        for c in 0..CONV2_OUT {
            feat[c] = sum_pool[c] * INV_T;
            feat[CONV2_OUT + c] = max_pool[c];
        }
        feat[(CONV2_OUT * 2)..FC1_IN].copy_from_slice(kin);

        // Layers 3 & 4: Linear(44 -> 16) -> ReLU -> Linear(16 -> 1) -> Sigmoid
        let mut logit = self.fc2_b;
        for o in 0..FC1_OUT {
            let w = &self.fc1_w[o];
            let mut acc = self.fc1_b[o];
            for i in 0..FC1_IN {
                acc += w[i] * feat[i];
            }
            if acc > 0.0 {
                logit += self.fc2_w[o] * acc;
            }
        }
        1.0 / (1.0 + (-logit.clamp(-30.0, 30.0)).exp())
    }
}

static DEFAULT_AIM_MODEL: OnceLock<LocalAimModel> = OnceLock::new();

/// Returns a reference to the lazily initialized global default [`LocalAimModel`].
#[inline]
pub fn default_aim_model() -> &'static LocalAimModel {
    DEFAULT_AIM_MODEL.get_or_init(LocalAimModel::new_calibrated)
}

/// Convenience entry point evaluating a 32-tick window with [`default_aim_model`].
#[inline]
pub fn evaluate_aim_window(
    window: &[AimTickSample; AIM_ML_WINDOW_TICKS],
) -> AimInferenceResult {
    default_aim_model().evaluate(window)
}

#[inline]
fn sanitize(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-360.0, 360.0)
    } else {
        0.0
    }
}

#[inline]
fn fast_hypot(a: f32, b: f32) -> f32 {
    (a * a + b * b).sqrt()
}

#[inline]
fn wrap_deg(mut d: f32) -> f32 {
    while d > 180.0 {
        d -= 360.0;
    }
    while d < -180.0 {
        d += 360.0;
    }
    d
}

#[inline]
fn classify_dominant_signal(probability: f32, kin: &[f32; KIN_FEATURES]) -> &'static str {
    if probability < 0.50 {
        return "Clean";
    }
    let smooth = kin[0].max(kin[11]); // conv_monotonicity / gcd_independent_smoothness
    let snap = kin[1].max(kin[7]); // snap_freeze_score / target_switch_snap
    let rev = kin[3]; // reversal_lag_score

    if snap >= 0.45 && snap >= rev && snap >= smooth * 0.90 {
        "SnapLock"
    } else if rev >= 0.45 && rev >= smooth * 0.95 {
        "SubHumanReversal"
    } else if smooth >= 0.45 {
        "SmoothConvergence"
    } else {
        "NeuralComposite"
    }
}

fn extract_temporal_features_padded(
    window: &[AimTickSample; AIM_ML_WINDOW_TICKS],
) -> [[f32; AIM_ML_FEATURES]; AIM_ML_WINDOW_TICKS + 2] {
    let mut x = [[0.0_f32; AIM_ML_FEATURES]; AIM_ML_WINDOW_TICKS + 2];
    for t in 0..AIM_ML_WINDOW_TICKS {
        let s = window[t];
        let has_target = (s.flags & AIM_ML_FLAG_HAS_TARGET) != 0;
        let has_hit = (s.flags & AIM_ML_FLAG_HIT_CONNECTED) != 0;
        let victim_moved = (s.flags & AIM_ML_FLAG_VICTIM_MOVED) != 0;
        let in_kb = (s.flags & AIM_ML_FLAG_IN_KB) != 0;
        let dy = sanitize(s.signed_dyaw);
        let dp = sanitize(s.signed_dpitch);
        let ay = sanitize(s.accel_yaw);
        let ap = sanitize(s.accel_pitch);
        let ey = if has_target {
            wrap_deg(sanitize(s.target_yaw_err))
        } else {
            0.0
        };
        let ep = if has_target {
            sanitize(s.target_pitch_err)
        } else {
            0.0
        };
        let attack_prox = if has_hit {
            1.0
        } else {
            ATTACK_PROX_LUT[usize::from(s.ticks_since_attack.min(AIM_ML_WINDOW_TICKS as u16))]
        };
        let speed_vs_err = if has_target && victim_moved && !in_kb {
            ((dy.abs() / 15.0).min(2.5) - (ey.abs() / 15.0).min(2.5)).clamp(-2.5, 2.5)
        } else {
            -1.0
        };

        let dst = &mut x[t + 1];
        dst[0] = (dy / 25.0).clamp(-3.0, 3.0);
        dst[1] = (dp / 15.0).clamp(-3.0, 3.0);
        dst[2] = (ay / 20.0).clamp(-3.0, 3.0);
        dst[3] = (ap / 12.0).clamp(-3.0, 3.0);
        dst[4] = (ey / 25.0).clamp(-3.0, 3.0);
        dst[5] = (ep / 15.0).clamp(-3.0, 3.0);
        dst[6] = attack_prox;
        dst[7] = speed_vs_err;
    }
    x
}

fn extract_kinematic_features(
    window: &[AimTickSample; AIM_ML_WINDOW_TICKS],
) -> ([f32; KIN_FEATURES], bool) {
    let mut dy = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut dp = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut ey = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut ep = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut has_t = [false; AIM_ML_WINDOW_TICKS];
    let mut switched = [false; AIM_ML_WINDOW_TICKS];
    let mut hit = [false; AIM_ML_WINDOW_TICKS];
    let mut victim_moved = [false; AIM_ML_WINDOW_TICKS];
    let mut in_kb = [false; AIM_ML_WINDOW_TICKS];

    for t in 0..AIM_ML_WINDOW_TICKS {
        let s = window[t];
        dy[t] = sanitize(s.signed_dyaw);
        dp[t] = sanitize(s.signed_dpitch);
        has_t[t] = (s.flags & AIM_ML_FLAG_HAS_TARGET) != 0;
        switched[t] = (s.flags & AIM_ML_FLAG_TARGET_SWITCHED) != 0;
        hit[t] = (s.flags & AIM_ML_FLAG_HIT_CONNECTED) != 0;
        victim_moved[t] = (s.flags & AIM_ML_FLAG_VICTIM_MOVED) != 0;
        in_kb[t] = (s.flags & AIM_ML_FLAG_IN_KB) != 0;
        if has_t[t] {
            ey[t] = wrap_deg(sanitize(s.target_yaw_err));
            ep[t] = sanitize(s.target_pitch_err);
        }
    }

    // Reconstruct victim angular velocity: target_dy[t] = wrap_deg(dy[t] + (ey[t] - ey[t-1])).
    // Strictly gated on AIM_ML_FLAG_VICTIM_MOVED and !AIM_ML_FLAG_IN_KB so circle-strafing
    // around a stationary/AFK opponent or taking knockback cannot inflate moving-target signals.
    let mut target_dy = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut target_dy_valid = [false; AIM_ML_WINDOW_TICKS];
    for t in 1..AIM_ML_WINDOW_TICKS {
        if has_t[t]
            && has_t[t - 1]
            && !switched[t]
            && victim_moved[t]
            && !in_kb[t]
            && !in_kb[t - 1]
        {
            target_dy[t] = wrap_deg(dy[t] + (ey[t] - ey[t - 1]));
            target_dy_valid[t] = true;
        }
    }

    let mut atk_idx = 15usize;
    let mut best_dist = usize::MAX;
    for (t, &is_hit) in hit.iter().enumerate() {
        if is_hit {
            let d = t.abs_diff(15);
            if d < best_dist {
                best_dist = d;
                atk_idx = t;
            }
        }
    }

    // 1. conv_monotonicity, 10. pitch_yaw_coupling & 12a. exponential proportional fit accumulators
    // Strictly gated on moving target (!in_kb && victim_moved).
    let mut active_approach = 0usize;
    let mut mono_no_over = 0usize;
    let mut r_cur_vals = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut r_cur_n = 0usize;
    let mut r_prev_vals = [0.0_f32; AIM_ML_WINDOW_TICKS];
    let mut r_prev_n = 0usize;

    let mut sum_xy_cur = 0.0_f32;
    let mut sum_xx_cur = 0.0_f32;
    let mut n_fit_cur = 0usize;
    let mut sum_xy_prev = 0.0_f32;
    let mut sum_xx_prev = 0.0_f32;
    let mut n_fit_prev = 0usize;

    let mut py_match = 0usize;
    let mut py_total = 0usize;

    for t in 1..AIM_ML_WINDOW_TICKS {
        if !has_t[t]
            || !has_t[t - 1]
            || switched[t]
            || !victim_moved[t]
            || in_kb[t]
            || in_kb[t - 1]
        {
            continue;
        }
        let pre_err = wrap_deg(ey[t] + dy[t]);
        let prev_err = ey[t - 1];
        let active_cur = pre_err.abs() >= 1.2
            && dy[t].abs() >= 0.20
            && (pre_err.abs() < 8.0 || dy[t].abs() >= 0.55);
        if active_cur {
            active_approach += 1;
            let same_dir = dy[t] * pre_err > 0.0;
            let no_over = ey[t] * pre_err >= -0.05 && ey[t].abs() < pre_err.abs();
            if same_dir && no_over {
                mono_no_over += 1;
                let rc = dy[t] / pre_err;
                if rc > 0.05 && rc < 0.95 {
                    r_cur_vals[r_cur_n] = rc;
                    r_cur_n += 1;
                }
            }
            if same_dir {
                sum_xy_cur += dy[t] * pre_err;
                sum_xx_cur += pre_err * pre_err;
                n_fit_cur += 1;
            }
        }
        let active_prev = prev_err.abs() >= 1.2
            && dy[t].abs() >= 0.20
            && (prev_err.abs() < 8.0 || dy[t].abs() >= 0.55);
        if active_prev {
            let same_dir = dy[t] * prev_err > 0.0;
            let no_over = ey[t] * prev_err >= -0.05 && ey[t].abs() < prev_err.abs();
            if same_dir && no_over {
                let rp = dy[t] / prev_err;
                if rp > 0.05 && rp < 0.95 {
                    r_prev_vals[r_prev_n] = rp;
                    r_prev_n += 1;
                }
            }
            if same_dir {
                sum_xy_prev += dy[t] * prev_err;
                sum_xx_prev += prev_err * prev_err;
                n_fit_prev += 1;
            }
        }

        let pre_ep = ep[t] + dp[t];
        if pre_err.abs() >= 1.5
            && pre_ep.abs() >= 1.0
            && dy[t].abs() >= 0.25
            && dp[t].abs() >= 0.12
        {
            let ry = dy[t] / pre_err;
            let rp = dp[t] / pre_ep;
            if ry > 0.05 && ry < 0.96 && rp > 0.05 && rp < 0.96 {
                py_total += 1;
                if (ry - rp).abs() <= 0.12 {
                    py_match += 1;
                }
            }
        }
    }

    let ratio_constancy = |vals: &[f32], n: usize| -> f32 {
        if n < 5 {
            return 0.0;
        }
        let mut mean = 0.0_f32;
        for &v in &vals[..n] {
            mean += v;
        }
        mean /= n as f32;
        let mut var = 0.0_f32;
        for &v in &vals[..n] {
            let d = v - mean;
            var += d * d;
        }
        let std = (var / (n as f32)).sqrt();
        let cv = std / (mean.abs() + 1e-4);
        let count_weight = ((n as f32) / 8.0).min(1.0);
        (1.0 - (cv / 0.32).min(1.0)) * count_weight
    };

    let rc_best = ratio_constancy(&r_cur_vals, r_cur_n).max(ratio_constancy(&r_prev_vals, r_prev_n));
    let mono_frac = if active_approach >= 4 {
        (mono_no_over as f32) / (active_approach as f32)
    } else {
        0.0
    };
    let approach_weight = ((active_approach as f32) / 7.0).min(1.0);
    let conv_monotonicity =
        (mono_frac * (0.20 + 0.80 * rc_best) * approach_weight).clamp(0.0, 1.0);

    // 5. human_overshoot_rate (significant zero-crossing sign tracker)
    let mut overshoots = 0usize;
    let mut cross_active = 0usize;
    let mut last_sig_sign: i8 = 0;
    for t in 0..AIM_ML_WINDOW_TICKS {
        if !has_t[t] || switched[t] || ey[t].abs() >= 60.0 {
            last_sig_sign = 0;
            continue;
        }
        if ey[t].abs() >= 0.5 || dy[t].abs() >= 0.5 {
            cross_active += 1;
        }
        if ey[t].abs() >= 0.55 {
            let cur_sign: i8 = if ey[t] > 0.0 { 1 } else { -1 };
            if last_sig_sign != 0 && cur_sign != last_sig_sign && dy[t].abs() < 25.0 {
                overshoots += 1;
            }
            last_sig_sign = cur_sign;
        }
    }
    let human_overshoot_rate = if cross_active >= 4 {
        ((overshoots as f32) / 2.5).min(1.0)
    } else {
        0.0
    };

    // 2. snap_freeze_score (moving target only; excludes KB ticks)
    let mut snap_freeze_score = 0.0_f32;
    let mut dual_axis_snap_freeze = 0.0_f32;
    for t in 1..(AIM_ML_WINDOW_TICKS - 1) {
        if !has_t[t] || !victim_moved[t] || in_kb[t] || in_kb[t + 1] {
            continue;
        }
        let imp = fast_hypot(dy[t], dp[t]);
        let pre_err_mag = fast_hypot(wrap_deg(ey[t] + dy[t]), ep[t] + dp[t]);
        let post_err_mag = fast_hypot(ey[t], ep[t]);
        let imp2 = if t >= 2 && (dy[t] * dy[t - 1] > 0.0) && !in_kb[t - 1] {
            fast_hypot(dy[t] + dy[t - 1], dp[t] + dp[t - 1])
        } else {
            imp
        };
        let eff_imp = imp.max(imp2);
        let near_atk =
            t.abs_diff(atk_idx) <= 5 || hit[t] || (t + 1 < AIM_ML_WINDOW_TICKS && hit[t + 1]);
        if eff_imp >= 12.0 && pre_err_mag >= 10.0 && post_err_mag <= 3.0 {
            let next_spd = fast_hypot(dy[t + 1], dp[t + 1]);
            let imp_f = ((eff_imp - 10.0) / 18.0).clamp(0.0, 1.0);
            let freeze_f = (1.0 - (next_spd / 0.50)).clamp(0.0, 1.0);
            let err_f = (1.0 - (post_err_mag / 3.2)).clamp(0.0, 1.0);
            let atk_bonus = if near_atk { 1.0 } else { 0.75 };
            let score = imp_f * freeze_f * err_f * atk_bonus;
            if score > snap_freeze_score {
                snap_freeze_score = score;
            }
            if dy[t].abs() >= 8.0
                && dp[t].abs() >= 2.0
                && dy[t + 1].abs() <= 0.3
                && dp[t + 1].abs() <= 0.3
            {
                dual_axis_snap_freeze = dual_axis_snap_freeze.max(score);
            }
        }
    }

    // 3. lock_density (moving-target tight tracking)
    let mut moving_target_ticks = 0usize;
    let mut locked_ticks = 0.0_f32;
    for t in 1..AIM_ML_WINDOW_TICKS {
        if !target_dy_valid[t] {
            continue;
        }
        if target_dy[t].abs() >= 1.1 {
            moving_target_ticks += 1;
            let err_a = ey[t].abs();
            let vel_err = (dy[t] - target_dy[t]).abs();
            if dy[t].abs() >= 0.7 && err_a <= 1.8 && vel_err <= 1.1 {
                let e_score = (1.0 - (err_a / 1.8)).clamp(0.0, 1.0);
                let v_score = (1.0 - (vel_err / 1.1)).clamp(0.0, 1.0);
                locked_ticks += (e_score * v_score).sqrt();
            }
        }
    }
    let lock_density = if moving_target_ticks >= 4 {
        let frac = locked_ticks / (moving_target_ticks as f32);
        let weight = ((moving_target_ticks as f32) / 8.0).min(1.0);
        (frac * weight).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 4. reversal_lag_score (sub-human 0-1 tick lateral direction reversals)
    let mut rev_score_sum = 0.0_f32;
    let mut rev_count = 0usize;
    let mut t = 3usize;
    while t + 3 < AIM_ML_WINDOW_TICKS {
        if target_dy_valid[t - 2]
            && target_dy_valid[t - 1]
            && target_dy_valid[t]
            && target_dy_valid[t + 1]
            && target_dy_valid[t + 2]
        {
            let prev_td = 0.5 * (target_dy[t - 2] + target_dy[t - 1]);
            let next_td = 0.5 * (target_dy[t] + target_dy[t + 1]);
            let prev_consistent = target_dy[t - 2] * target_dy[t - 1] > 0.0;
            let next_consistent = target_dy[t] * target_dy[t + 1] > 0.0;
            if prev_consistent
                && next_consistent
                && (prev_td * next_td < 0.0)
                && prev_td.abs() >= 1.4
                && next_td.abs() >= 1.4
            {
                let was_tracking_old = (dy[t - 1] * prev_td > 0.0 || dy[t - 2] * prev_td > 0.0)
                    && ey[t - 1].abs() <= 4.5
                    && ey[t - 2].abs() <= 5.5;
                if was_tracking_old {
                    rev_count += 1;
                    let mut lag: Option<usize> = None;
                    for k in 0..=4 {
                        let idx = t + k;
                        if idx + 1 >= AIM_ML_WINDOW_TICKS {
                            break;
                        }
                        let follows_now = dy[idx] * next_td > 0.0 && dy[idx].abs() >= 0.7;
                        let follows_next = dy[idx + 1] * next_td > 0.0 && dy[idx + 1].abs() >= 0.6;
                        let tight_err = ey[idx].abs() <= 6.5 && ey[idx + 1].abs() <= 5.5;
                        if follows_now && follows_next && tight_err {
                            lag = Some(k);
                            break;
                        }
                    }
                    let s = match lag {
                        Some(0) => 1.0,
                        Some(1) => 0.92,
                        Some(2) => 0.20,
                        _ => 0.0,
                    };
                    rev_score_sum += s;
                    t += 3;
                    continue;
                }
            }
        }
        t += 1;
    }
    let reversal_lag_score = if rev_count > 0 {
        let mean_s = rev_score_sum / (rev_count as f32);
        let boost = if rev_count >= 2 { 1.0 } else { 0.88 };
        (mean_s * boost).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 6. human_micro_jitter (irregular fine-motor residual around smooth velocity)
    let mut resid_abs_sum = 0.0_f32;
    let mut resid_n = 0usize;
    let mut resid_flips = 0usize;
    let mut prev_resid = 0.0_f32;
    let mut has_prev_resid = false;
    for i in 1..(AIM_ML_WINDOW_TICKS - 1) {
        if !has_t[i] {
            has_prev_resid = false;
            continue;
        }
        if dy[i].abs() > 14.0 || dy[i - 1].abs() > 14.0 || dy[i + 1].abs() > 14.0 {
            has_prev_resid = false;
            continue;
        }
        let r_y = dy[i] - 0.5 * (dy[i - 1] + dy[i + 1]);
        let r_p = dp[i] - 0.5 * (dp[i - 1] + dp[i + 1]);
        resid_abs_sum += fast_hypot(r_y, r_p);
        resid_n += 1;
        if has_prev_resid
            && prev_resid.abs() >= 0.08
            && r_y.abs() >= 0.08
            && (prev_resid * r_y < 0.0)
        {
            resid_flips += 1;
        }
        prev_resid = r_y;
        has_prev_resid = true;
    }
    let human_micro_jitter = if resid_n >= 6 {
        let mean_r = resid_abs_sum / (resid_n as f32);
        let flip_rate = (resid_flips as f32) / ((resid_n - 1) as f32);
        let amp = (mean_r / 1.1).clamp(0.0, 1.0);
        let above_gcd = ((mean_r - 0.09) / 0.35).clamp(0.0, 1.0);
        (amp * above_gcd * (0.35 + 0.65 * (flip_rate / 0.55).min(1.0))).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 7. jerk_entropy_proxy (normalized Shannon entropy over 8 log-spaced jerk bins)
    let mut bins = [0u32; 8];
    let mut jerk_n = 0u32;
    for i in 2..AIM_ML_WINDOW_TICKS {
        if !has_t[i] {
            continue;
        }
        let jy = (dy[i] - 2.0 * dy[i - 1] + dy[i - 2]).abs();
        let jp = (dp[i] - 2.0 * dp[i - 1] + dp[i - 2]).abs();
        let j = jy + jp;
        let b = if j < 0.12 {
            0
        } else if j < 0.35 {
            1
        } else if j < 0.85 {
            2
        } else if j < 2.0 {
            3
        } else if j < 4.5 {
            4
        } else if j < 10.0 {
            5
        } else if j < 24.0 {
            6
        } else {
            7
        };
        bins[b] += 1;
        jerk_n += 1;
    }
    let jerk_entropy_proxy = if jerk_n >= 6 {
        let mut h = 0.0_f32;
        let inv_n = 1.0 / (jerk_n as f32);
        for &c in &bins {
            if c > 0 {
                let p = (c as f32) * inv_n;
                h -= p * p.ln();
            }
        }
        (h / (8.0_f32).ln()).clamp(0.0, 1.0)
    } else {
        0.5
    };

    // 8. target_switch_snap (silent snap-and-return + blatant 1-tick SwitchAura snap)
    let mut snap_return_score = 0.0_f32;
    let mut target_switch_snap = 0.0_f32;
    for i in 1..(AIM_ML_WINDOW_TICKS - 1) {
        if in_kb[i] {
            continue;
        }
        for out_len in 1..=2usize {
            if i + 1 < out_len {
                continue;
            }
            let start = i + 1 - out_len;
            if out_len == 2 && (dy[start] * dy[i] <= 0.0 || in_kb[start]) {
                continue;
            }
            let out_y = if out_len == 1 {
                dy[i]
            } else {
                dy[start] + dy[i]
            };
            let out_p = if out_len == 1 {
                dp[i]
            } else {
                dp[start] + dp[i]
            };
            let out_mag = fast_hypot(out_y, out_p);
            if out_mag < 12.0 || !has_t[i] || ey[i].abs() > 5.0 {
                continue;
            }
            for hold in 0..=1usize {
                let r_start = i + 1 + hold;
                if r_start >= AIM_ML_WINDOW_TICKS {
                    continue;
                }
                let mut ret_y = 0.0_f32;
                let mut ret_p = 0.0_f32;
                for r_len in 1..=2usize {
                    let r_end = r_start + r_len - 1;
                    if r_end >= AIM_ML_WINDOW_TICKS || in_kb[r_end] {
                        break;
                    }
                    ret_y += dy[r_end];
                    ret_p += dp[r_end];
                    if out_y * ret_y < 0.0 {
                        let cancel_ratio = ret_y.abs() / (out_y.abs() + 1e-4);
                        let net_frac =
                            fast_hypot(out_y + ret_y, out_p + ret_p) / (out_mag + 1e-4);
                        let post_err_jump = if has_t[r_end] {
                            ey[r_end].abs()
                        } else {
                            out_mag
                        };
                        if cancel_ratio >= 0.70 && net_frac <= 0.35 && post_err_jump >= 10.0 {
                            let mag_f = ((out_mag - 10.0) / 22.0).clamp(0.0, 1.0);
                            let sym_f = (1.0 - (net_frac / 0.38)).clamp(0.0, 1.0);
                            let score = (0.35 + 0.65 * mag_f) * (0.4 + 0.6 * sym_f);
                            if score > snap_return_score {
                                snap_return_score = score;
                            }
                            if score > target_switch_snap {
                                target_switch_snap = score;
                            }
                        }
                    }
                }
            }
        }

        if switched[i] && has_t[i] && victim_moved[i] && !in_kb[i] {
            let imp = fast_hypot(dy[i], dp[i]);
            let isolated_1tick = dy[i - 1] * dy[i] <= 0.0 || dy[i - 1].abs() <= 3.5;
            if isolated_1tick && imp >= 30.0 && ey[i].abs() <= 1.5 {
                let next_ok = i + 1 < AIM_ML_WINDOW_TICKS
                    && has_t[i + 1]
                    && ey[i + 1].abs() <= 1.5
                    && (!target_dy_valid[i + 1] || (dy[i + 1] - target_dy[i + 1]).abs() <= 0.8);
                if next_ok {
                    let score = (((imp - 26.0) / 25.0).clamp(0.0, 1.0)
                        * (1.0 - ey[i].abs() / 1.8).clamp(0.0, 1.0))
                    .clamp(0.0, 1.0);
                    if score > target_switch_snap {
                        target_switch_snap = score;
                    }
                }
            }
        }
    }
    let has_blatant_snap_return = snap_return_score >= 0.55;

    // 9. post_hit_tracking_tightness (strictly gated on target_dy_valid)
    let post_start = atk_idx.max(1);
    let post_end = (atk_idx + 10).min(AIM_ML_WINDOW_TICKS - 1);
    let mut post_err_sum = 0.0_f32;
    let mut post_td_sum = 0.0_f32;
    let mut post_dy_sum = 0.0_f32;
    let mut post_n = 0usize;
    for i in post_start..=post_end {
        if target_dy_valid[i] {
            post_err_sum += ey[i].abs();
            post_dy_sum += dy[i].abs();
            post_td_sum += target_dy[i].abs();
            post_n += 1;
        }
    }
    let post_hit_tracking_tightness = if post_n >= 4 {
        let mean_e = post_err_sum / (post_n as f32);
        let mean_td = post_td_sum / (post_n as f32);
        let mean_dy = post_dy_sum / (post_n as f32);
        let tight = (1.0 - (mean_e / 4.5)).clamp(0.0, 1.0);
        let moving_act =
            ((mean_td / 1.5).clamp(0.0, 1.0) * (mean_dy / 1.0).clamp(0.0, 1.0)).sqrt();
        (tight * moving_act).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 10. pitch_yaw_coupling
    let py_ratio_score = if py_total >= 4 {
        ((py_match as f32) / (py_total as f32)) * ((py_total as f32) / 6.0).min(1.0)
    } else {
        0.0
    };
    let pitch_yaw_coupling = py_ratio_score.max(dual_axis_snap_freeze).clamp(0.0, 1.0);

    // 11. active_move_ratio
    let mut target_ticks = 0usize;
    let mut active_rot_ticks = 0usize;
    let mut td_sum = 0.0_f32;
    let mut td_n = 0usize;
    for i in 0..AIM_ML_WINDOW_TICKS {
        if has_t[i] {
            target_ticks += 1;
            if fast_hypot(dy[i], dp[i]) >= 0.35 {
                active_rot_ticks += 1;
            }
            if target_dy_valid[i] {
                td_sum += target_dy[i].abs();
                td_n += 1;
            }
        }
    }
    let rot_frac = if target_ticks > 0 {
        (active_rot_ticks as f32) / (target_ticks as f32)
    } else {
        0.0
    };
    let mean_td_all = if td_n > 0 {
        td_sum / (td_n as f32)
    } else {
        0.0
    };
    let active_move_ratio =
        (rot_frac * (0.4 + 0.6 * (mean_td_all / 2.5).clamp(0.0, 1.0))).clamp(0.0, 1.0);

    // 12. gcd_independent_smoothness (proportional exp R^2 + velocity-lock R^2, moving target only)
    let compute_exp_r2 = |use_prev: bool, k_num: f32, k_den: f32, n_fit: usize| -> f32 {
        if n_fit < 5 || k_den < 10.0 {
            return 0.0;
        }
        let k = k_num / k_den;
        if !(0.05..=0.92).contains(&k) {
            return 0.0;
        }
        let mut mean_y = 0.0_f32;
        let mut cnt = 0usize;
        for i in 1..AIM_ML_WINDOW_TICKS {
            if !has_t[i]
                || !has_t[i - 1]
                || switched[i]
                || !victim_moved[i]
                || in_kb[i]
                || in_kb[i - 1]
            {
                continue;
            }
            let x_ref = if use_prev {
                ey[i - 1]
            } else {
                wrap_deg(ey[i] + dy[i])
            };
            let active = x_ref.abs() >= 1.2
                && dy[i].abs() >= 0.20
                && (x_ref.abs() < 8.0 || dy[i].abs() >= 0.55)
                && dy[i] * x_ref > 0.0;
            if active {
                mean_y += dy[i];
                cnt += 1;
            }
        }
        if cnt < 5 {
            return 0.0;
        }
        mean_y /= cnt as f32;
        let mut ss_res = 0.0_f32;
        let mut ss_tot = 0.0_f32;
        let mut ss_zero = 0.0_f32;
        for i in 1..AIM_ML_WINDOW_TICKS {
            if !has_t[i]
                || !has_t[i - 1]
                || switched[i]
                || !victim_moved[i]
                || in_kb[i]
                || in_kb[i - 1]
            {
                continue;
            }
            let x_ref = if use_prev {
                ey[i - 1]
            } else {
                wrap_deg(ey[i] + dy[i])
            };
            let active = x_ref.abs() >= 1.2
                && dy[i].abs() >= 0.20
                && (x_ref.abs() < 8.0 || dy[i].abs() >= 0.55)
                && dy[i] * x_ref > 0.0;
            if active {
                let r = dy[i] - k * x_ref;
                ss_res += r * r;
                let d = dy[i] - mean_y;
                ss_tot += d * d;
                ss_zero += dy[i] * dy[i];
            }
        }
        let r2_var = if ss_tot > 0.8 {
            (1.0 - ss_res / ss_tot).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let r2_zero = if ss_zero > 0.8 {
            (1.0 - ss_res / ss_zero).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let weight = ((cnt as f32) / 7.0).min(1.0);
        let raw = r2_var.min(r2_zero) * mono_frac * weight;
        raw * (1.0 - 0.75 * human_overshoot_rate)
    };

    let r2_exp = compute_exp_r2(false, sum_xy_cur, sum_xx_cur, n_fit_cur)
        .max(compute_exp_r2(true, sum_xy_prev, sum_xx_prev, n_fit_prev));

    let mut vel_ss_res = 0.0_f32;
    let mut vel_ss_zero = 0.0_f32;
    let mut vel_n = 0usize;
    let mut vel_tight_sum = 0.0_f32;
    for i in 1..AIM_ML_WINDOW_TICKS {
        if !target_dy_valid[i] {
            continue;
        }
        if target_dy[i].abs() >= 1.2 && ey[i].abs() <= 2.0 {
            let r = dy[i] - target_dy[i];
            vel_ss_res += r * r;
            vel_ss_zero += target_dy[i] * target_dy[i];
            vel_tight_sum += (1.0 - ey[i].abs() / 2.0).clamp(0.0, 1.0);
            vel_n += 1;
        }
    }
    let r2_vel = if vel_n >= 6 && vel_ss_zero > 10.0 {
        let fit = (1.0 - vel_ss_res / vel_ss_zero).clamp(0.0, 1.0);
        let tight = vel_tight_sum / (vel_n as f32);
        let weight = ((vel_n as f32) / 10.0).min(1.0);
        (fit * tight * weight * (1.0 - 0.65 * human_overshoot_rate)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let gcd_independent_smoothness = r2_exp.max(r2_vel).clamp(0.0, 1.0);

    (
        [
            conv_monotonicity,
            snap_freeze_score,
            lock_density,
            reversal_lag_score,
            human_overshoot_rate,
            human_micro_jitter,
            jerk_entropy_proxy,
            target_switch_snap,
            post_hit_tracking_tightness,
            pitch_yaw_coupling,
            active_move_ratio,
            gcd_independent_smoothness,
        ],
        has_blatant_snap_return,
    )
}

// ---------------------------------------------------------------------------
// Offline-calibrated neural weights (Conv1d 8->16 k=3, Conv1d 16->16 k=3,
// Linear 44->16, Linear 16->1; 1,921 parameters total, ~7.7 KiB static).
// ---------------------------------------------------------------------------

#[rustfmt::skip]
const CONV1_W: [[[f32; AIM_ML_FEATURES]; 3]; CONV1_OUT] = [
    [
        [0.58530, -0.04835, 0.26256, 0.00636, -0.01509, -0.03862, -0.00777, -0.04917],
        [0.47281, -0.04483, 0.04282, -0.00059, -0.17754, -0.04562, -0.02329, -0.01812],
        [0.54558, -0.08899, -0.02417, -0.06093, -0.33244, -0.04134, -0.09790, -0.13718],
    ],
    [
        [0.19101, -0.04726, 0.00716, -0.10286, 0.34410, -0.04364, -0.09092, 0.02298],
        [0.58564, -0.05254, 0.24347, 0.02893, 0.14645, 0.01682, 0.17479, 0.16953],
        [0.18479, 0.08766, -0.51793, 0.18640, 0.09070, -0.03095, 0.04272, 0.04276],
    ],
    [
        [0.17539, -0.00481, -0.09011, 0.01105, -0.19426, -0.07371, -0.15236, -0.32919],
        [0.16580, 0.01922, -0.11625, 0.03161, 0.19569, -0.09580, -0.13717, -0.48776],
        [0.14775, 0.03493, -0.01773, 0.01548, 0.00366, -0.07773, -0.12500, 0.05836],
    ],
    [
        [-0.09952, 0.23328, 0.00074, 0.24390, 0.08049, -0.11287, -0.01991, 0.07732],
        [-0.15103, -0.18407, 0.13323, -0.55775, -0.32561, 0.05854, -0.02992, -0.04556],
        [-0.32250, 0.00067, -0.23115, 0.22218, -0.15226, 0.09115, -0.04114, -0.00498],
    ],
    [
        [-0.17983, -0.02896, 0.42258, -0.08768, 0.14035, -0.00111, 0.01919, 0.28110],
        [-0.41706, -0.02413, -0.25876, -0.00011, 0.26789, 0.03668, -0.16435, 0.17860],
        [-0.45202, -0.00392, -0.02040, 0.02410, 0.46902, 0.01846, -0.15172, 0.16591],
    ],
    [
        [0.13885, -0.03335, 0.06695, -0.04535, -0.03421, -0.05361, 0.10622, 0.10017],
        [0.37117, -0.06396, 0.03772, -0.03210, 0.09115, -0.10030, -0.29529, -0.30132],
        [0.30029, -0.07211, 0.05346, -0.01925, -0.10651, -0.06828, 0.20461, -0.23057],
    ],
    [
        [-0.13223, -0.03221, 0.32858, 0.01821, 0.39436, 0.01191, 0.27745, -0.12147],
        [-0.06109, 0.04605, 0.00442, 0.09308, 0.09914, 0.02844, 0.30973, 0.29068],
        [-0.09610, 0.01172, -0.14779, -0.04766, -0.18500, 0.00228, 0.41319, 0.00030],
    ],
    [
        [-0.49662, -0.01285, -0.25297, -0.17647, -0.53772, -0.20464, 0.17437, -0.40863],
        [-0.42047, -0.04928, -0.01423, -0.05380, -0.14864, -0.12690, -0.04126, 0.12595],
        [-0.40026, -0.05206, 0.00364, 0.00389, 0.17415, -0.06126, 0.01007, 0.26148],
    ],
    [
        [-0.13514, -0.01188, -0.08220, -0.06853, -0.00960, 0.01986, 0.13527, 0.41984],
        [0.17580, -0.08734, 0.47745, -0.08821, 0.01360, 0.08819, 0.13107, 0.23870],
        [0.12042, 0.11439, -0.04889, 0.29493, -0.09018, -0.01545, 0.06909, 0.01925],
    ],
    [
        [-0.22144, 0.11816, -0.13043, 0.24325, -0.42368, -0.09209, -0.10831, 0.01166],
        [-0.46409, -0.08888, -0.21203, -0.29860, -0.14961, 0.05579, 0.01491, 0.32225],
        [-0.01687, -0.02413, 0.49906, 0.08997, 0.02776, 0.14355, 0.22871, 0.13682],
    ],
    [
        [0.49970, -0.03778, 0.27744, -0.04405, 0.05346, 0.07475, 0.20314, -0.07229],
        [0.38530, 0.04446, -0.24318, 0.10643, -0.10207, 0.02028, -0.20416, -0.09098],
        [0.08046, -0.03084, -0.36489, -0.11252, -0.15032, 0.04562, 0.06256, 0.23139],
    ],
    [
        [0.07460, -0.00131, 0.13146, 0.00441, -0.05104, 0.08183, 0.13420, 0.38837],
        [0.08315, 0.00970, -0.03501, 0.01470, -0.00573, 0.08765, 0.20087, 0.04825],
        [0.02204, 0.04326, -0.03460, 0.04214, 0.02495, 0.06633, -0.04519, 0.13700],
    ],
    [
        [-0.60669, 0.00128, -0.33428, -0.09453, 0.11211, -0.10900, 0.14316, -0.71124],
        [-0.31193, -0.07452, 0.21904, -0.08275, 0.25392, -0.03925, 0.23844, -0.40954],
        [-0.03611, -0.09851, 0.14545, -0.05214, -0.05891, 0.08505, -0.25332, -0.15726],
    ],
    [
        [0.05000, 0.01083, 0.01956, 0.02542, 0.34902, -0.04841, -0.09165, -0.43937],
        [0.04925, -0.01622, 0.08687, -0.03700, -0.03071, 0.01246, -0.12386, 0.20717],
        [-0.00745, 0.00982, -0.08731, 0.03084, 0.06674, 0.00601, -0.06783, -0.19183],
    ],
    [
        [0.30930, -0.00515, -0.04722, -0.03147, 0.24763, 0.00281, 0.02812, 0.11384],
        [0.37441, -0.02021, -0.15512, -0.01857, 0.22271, 0.00260, -0.04472, 0.11599],
        [0.12231, 0.02237, -0.27070, 0.05460, 0.32401, -0.00412, -0.03849, -0.07525],
    ],
    [
        [0.04776, -0.01129, 0.00725, -0.01674, 0.28702, -0.02919, 0.05438, -0.15751],
        [0.02749, -0.02067, 0.01481, -0.00990, 0.00938, -0.01257, 0.12048, -0.18327],
        [0.10768, -0.02297, 0.11261, -0.00489, 0.01582, 0.01703, -0.04820, 0.24928],
    ],
];

#[rustfmt::skip]
const CONV1_B: [f32; CONV1_OUT] = [
    0.09270, 0.05348, -0.23501, 0.05242, 0.18556, 0.10127, 0.47359, 0.05403,
    0.21626, 0.08722, 0.16049, 0.21655, 0.14084, 0.08202, 0.16457, -0.01658,
];

#[rustfmt::skip]
const CONV2_W: [[[f32; CONV1_OUT]; 3]; CONV2_OUT] = [
    [
        [0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000],
        [0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, -0.00002, 0.00000, 0.00000, 0.00000],
        [0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, -0.00002, 0.00000, 0.00000, 0.00000],
    ],
    [
        [0.02868, -0.01204, -0.00587, -0.01133, 0.01155, 0.03258, 0.03300, -0.00026, 0.01055, -0.00926, 0.00327, 0.00677, -0.00579, -0.00014, 0.00652, 0.01075],
        [0.02609, 0.01780, -0.00434, -0.02571, 0.00670, 0.00760, 0.04321, 0.00488, 0.00297, 0.00328, 0.00278, 0.00169, -0.00291, 0.00257, 0.00046, 0.01117],
        [0.02986, 0.00549, -0.00454, -0.00599, -0.00462, 0.00848, 0.07214, 0.01716, 0.02195, -0.00631, 0.01401, 0.01219, 0.01496, -0.00028, 0.00010, 0.00666],
    ],
    [
        [-0.40025, 0.29036, -0.09419, 0.20223, -0.06457, -0.31000, 0.34070, -0.34712, 0.29419, -0.29921, 0.20013, 0.10844, -0.26039, -0.03162, -0.00904, -0.14031],
        [-0.23583, -0.18974, -0.18289, 0.21291, 0.20001, -0.22686, 0.29712, -0.64465, -0.51032, 0.01008, 0.12925, -0.00044, -0.66680, -0.06996, -0.17100, -0.10939],
        [-0.32606, 0.03753, -0.11659, 0.53948, -0.22512, -0.20297, -0.25396, 0.59365, 0.14915, 0.54733, -0.50877, -0.15490, 0.37786, -0.18581, -0.08069, 0.00547],
    ],
    [
        [-0.12036, -0.20854, -0.24518, -0.04056, 0.37815, 0.13450, 0.21173, -0.12997, -0.17741, -0.28909, -0.22381, -0.18827, 0.38393, 0.07646, -0.00958, -0.04370],
        [0.07373, -0.28404, -0.14641, -0.02804, 0.21136, 0.08461, 0.27023, -0.10214, -0.29727, -0.27703, -0.15837, -0.20864, 0.16192, -0.12927, -0.17003, 0.22258],
        [-0.00163, 0.56100, -0.15895, 0.01752, 0.14283, -0.05609, 0.18663, -0.02125, -0.04940, -0.02439, -0.09145, -0.20565, 0.28773, 0.25303, -0.09009, 0.07894],
    ],
    [
        [-0.05576, -0.01813, -0.02384, 0.00654, -0.09908, -0.15782, -0.19380, 0.06002, 0.02504, 0.06203, 0.04423, 0.03660, -0.34589, -0.13758, -0.13825, -0.07368],
        [-0.00092, 0.26111, 0.08176, 0.13660, -0.06392, 0.51359, -0.20527, -0.02037, -0.03507, 0.10114, -0.01542, 0.03839, 0.06947, -0.22010, 0.32001, -0.11135],
        [0.10100, 0.39363, 0.26297, 0.07424, -0.17985, 0.06576, 0.12622, 0.22849, 0.03672, 0.11867, 0.26273, -0.05357, 0.06394, 0.19660, 0.34865, 0.23050],
    ],
    [
        [0.00324, -0.02029, 0.00538, 0.00091, -0.02669, -0.00637, -0.03101, -0.00521, -0.02376, -0.02189, 0.01596, -0.01375, 0.05390, 0.01480, -0.02989, -0.00364],
        [-0.03714, 0.01211, -0.01682, 0.02415, -0.02692, -0.01660, -0.02425, 0.01195, 0.00501, 0.01661, -0.00593, -0.01813, -0.04923, 0.01166, -0.00606, -0.06881],
        [-0.08291, 0.06167, -0.00634, 0.00347, -0.00328, -0.02670, 0.06835, -0.02299, -0.03101, -0.01020, 0.01030, 0.00233, -0.03656, 0.01902, 0.01362, -0.00587],
    ],
    [
        [0.00238, -0.00055, -0.00403, -0.00036, 0.00522, -0.00949, -0.01651, 0.00387, -0.00479, -0.00941, 0.00040, 0.00080, -0.01994, -0.01021, -0.00782, 0.00560],
        [0.01361, 0.00604, -0.00668, -0.00607, 0.01729, -0.00443, 0.00610, 0.01019, 0.01088, 0.01275, 0.00400, 0.00201, -0.01513, 0.00377, 0.00184, -0.00191],
        [0.02092, -0.00863, -0.00673, -0.00545, 0.00553, 0.00667, 0.00130, 0.00074, 0.01108, 0.00372, 0.00681, 0.00988, -0.01292, -0.00511, -0.00102, -0.00508],
    ],
    [
        [-0.00844, -0.05394, 0.01958, 0.01931, -0.04316, -0.01898, -0.05492, -0.00071, -0.04442, -0.06180, 0.00659, -0.03775, 0.07198, 0.01797, -0.04013, -0.01327],
        [-0.06629, 0.04534, -0.01143, 0.04403, -0.07517, 0.02460, 0.06236, -0.00190, -0.06332, 0.05742, 0.02476, -0.03619, -0.05549, 0.07959, 0.00895, -0.04236],
        [-0.12534, 0.04638, -0.01263, 0.11484, 0.05235, -0.04776, 0.04266, -0.06097, 0.06666, 0.04159, -0.11150, 0.10598, -0.00694, -0.02198, -0.00309, -0.00192],
    ],
    [
        [-0.02183, 0.03642, 0.00906, 0.04591, -0.01078, 0.02560, -0.03090, -0.01169, 0.03661, 0.02392, -0.00725, 0.01125, -0.01906, -0.03069, 0.02309, -0.02038],
        [0.01728, 0.06832, 0.00990, 0.00696, -0.00703, 0.00202, 0.03804, -0.01982, -0.00836, -0.02287, 0.05560, 0.00675, -0.02717, 0.02332, 0.03731, 0.00435],
        [-0.01687, 0.00802, -0.00311, 0.00976, 0.00764, -0.01014, -0.01206, -0.00795, -0.03188, 0.01798, 0.01557, 0.00185, -0.01795, 0.01017, 0.01300, 0.00071],
    ],
    [
        [-0.00904, 0.00694, 0.03460, 0.00462, -0.01035, 0.01071, -0.00900, 0.01008, -0.00041, 0.02016, -0.01244, 0.00039, 0.01165, 0.00069, -0.00072, -0.01766],
        [0.02492, 0.04485, -0.00054, -0.00113, -0.01317, 0.01167, -0.02235, 0.00537, 0.00188, 0.00459, -0.01485, -0.00038, 0.07997, -0.04159, -0.00613, 0.00394],
        [0.02487, 0.00541, -0.02009, -0.00291, 0.00326, 0.01406, -0.01023, 0.01049, -0.00094, 0.00327, 0.01269, 0.00131, 0.03177, -0.01378, -0.00512, 0.01334],
    ],
    [
        [-0.16200, 0.16805, -0.03001, 0.46534, -0.31837, -0.10642, 0.29316, 0.02279, -0.11020, 0.39926, -0.15001, 0.08366, -0.24705, 0.18514, -0.01228, -0.16852],
        [-0.40117, 0.17298, -0.02981, 0.15735, 0.36736, -0.11392, 0.01672, -0.23000, 0.09072, -0.03508, -0.17965, -0.05819, 0.09002, -0.12437, -0.03669, 0.05246],
        [0.16160, 0.16721, -0.04815, 0.19524, -0.13385, -0.04828, 0.21501, -0.05016, -0.10986, 0.17866, 0.25853, 0.09204, -0.00630, -0.09522, -0.04661, 0.02044],
    ],
    [
        [0.00742, -0.01516, -0.02015, -0.00424, 0.02163, 0.01057, 0.01975, -0.00585, 0.01087, -0.00701, -0.01086, 0.00405, -0.01500, -0.00769, 0.00422, -0.01274],
        [-0.00341, -0.02678, -0.02466, -0.01493, 0.01477, -0.00112, -0.00030, -0.01640, -0.01052, -0.02426, -0.00936, -0.01659, 0.00985, 0.00203, -0.01637, -0.01114],
        [-0.00881, -0.03102, -0.00562, -0.00726, 0.01683, 0.01203, 0.01181, -0.03270, -0.02013, -0.01799, -0.01287, -0.01194, 0.04187, 0.00842, -0.02295, -0.00872],
    ],
    [
        [0.00561, -0.06442, -0.03785, -0.01478, 0.04829, 0.00021, 0.24247, 0.07168, -0.00189, -0.07274, -0.05610, -0.00084, 0.04196, -0.01749, -0.01095, -0.00329],
        [0.02553, -0.05491, -0.03438, -0.05263, 0.04532, 0.04265, 0.13525, 0.03345, -0.03452, -0.01063, -0.02018, -0.02088, 0.08047, -0.03625, -0.04846, -0.00470],
        [0.04848, -0.04974, -0.03017, -0.00181, 0.02893, 0.01125, 0.17119, 0.02692, 0.00414, 0.00118, -0.04287, -0.02199, 0.04008, 0.00556, -0.07260, -0.00115],
    ],
    [
        [0.31927, -0.26168, 0.09878, 0.03416, -0.08863, 0.12030, 0.16291, 0.03728, -0.12520, -0.14990, 0.04107, -0.12308, 0.12582, 0.01097, -0.28524, 0.00482],
        [0.28150, 0.02469, -0.09065, 0.07631, -0.06379, 0.15743, 0.06061, -0.11706, -0.13528, -0.03672, -0.05600, -0.18427, 0.04690, -0.06409, -0.19266, 0.01174],
        [0.33436, -0.11166, -0.21771, 0.25912, -0.10267, 0.13289, -0.00150, 0.30489, -0.02447, -0.19641, 0.50679, -0.09575, 0.09068, -0.09925, -0.16773, -0.03751],
    ],
    [
        [0.03760, -0.17456, -0.22795, -0.04854, 0.20833, 0.12081, 0.15530, -0.10872, 0.00383, -0.07904, -0.05335, -0.04580, 0.10837, 0.06079, 0.01661, -0.02778],
        [-0.04838, -0.19395, -0.06888, -0.08061, 0.12653, -0.08158, -0.02086, -0.19412, -0.06653, -0.24034, -0.10036, -0.06389, 0.23276, 0.04630, -0.07812, -0.06359],
        [0.02073, -0.24448, 0.10508, -0.04024, 0.00956, 0.12317, 0.05877, -0.17792, -0.11744, -0.12853, -0.11267, -0.04747, 0.35534, 0.04353, -0.17391, 0.04046],
    ],
    [
        [-0.05589, -0.06994, 0.00744, 0.14287, -0.17804, 0.19269, -0.20738, -0.14809, -0.01011, -0.11305, -0.22076, -0.00144, 0.28990, 0.10529, 0.08095, 0.02122],
        [-0.09063, -0.08390, 0.39024, -0.04984, -0.03141, 0.11764, -0.15819, 0.15720, -0.00956, -0.08334, 0.03805, -0.03606, 0.49571, -0.10105, -0.09991, 0.16540],
        [-0.19431, -0.24950, -0.23992, -0.07128, -0.03296, -0.13054, -0.27395, -0.30114, -0.06791, -0.17586, -0.20790, -0.00210, -0.53597, -0.36277, -0.16113, -0.15929],
    ],
];

#[rustfmt::skip]
const CONV2_B: [f32; CONV2_OUT] = [
    -0.18611, 0.15567, 0.06695, 0.20051, -0.10955, 0.03749, 0.12902, -0.07201,
    -0.01033, -0.15275, -0.14346, 0.15229, 0.29067, 0.10463, 0.00160, -0.29467,
];

#[rustfmt::skip]
const FC1_W: [[f32; FC1_IN]; FC1_OUT] = [
    [
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
    ],
    [
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
    ],
    [
        0.00000, 0.00622, -0.02294, 0.00756, -0.02368, 0.00053, 0.00401, -0.00196, -0.00222, -0.00442, -0.01277,
        0.00505, 0.02643, 0.01265, -0.02769, -0.00748, 0.00042, 0.01752, -0.37783, 0.29840, -0.17660, -0.02643,
        0.01270, -0.06247, -0.02809, -0.01061, -0.19488, 0.02084, 0.07540, 0.22149, 0.12205, -0.23739, -0.12541,
        -0.07042, -0.02133, -0.07899, 0.05658, 0.04268, 0.06791, -0.03759, -0.04263, -0.07936, 0.10871, -0.15763,
    ],
    [
        0.00025, 0.01537, 0.04860, 0.12077, 0.04727, -0.00028, 0.00313, 0.00383, 0.00613, 0.00941, 0.03665,
        0.00567, 0.00404, 0.05509, 0.14386, 0.01437, -0.00848, 0.03654, 0.78281, -0.31501, 0.16439, 0.05881,
        -0.00080, 0.12514, 0.05340, 0.02750, 0.51967, -0.01895, -0.09109, -0.10071, -0.07788, 0.41577, 0.26625,
        0.13112, 0.06220, 0.17043, -0.08220, -0.03973, -0.08065, 0.07172, 0.10598, 0.16828, -0.16944, 0.32647,
    ],
    [
        0.00000, 0.03394, 0.03993, -0.19526, 0.02794, -0.00058, 0.02418, -0.00075, 0.01266, -0.00293, 0.05356,
        0.00534, 0.03770, -0.11548, -0.12612, -0.00152, -0.00018, 0.07738, 0.26671, -0.45089, 0.65165, -0.00035,
        -0.00551, -0.01989, 0.03221, -0.00967, 0.01418, -0.03044, 0.12413, -0.50944, -0.51759, -0.06070, 0.77590,
        0.00000, 0.06978, 0.24402, 0.05982, -0.24623, -0.11542, 0.00039, 0.17628, 0.22788, 0.43667, 0.72645,
    ],
    [
        0.00018, 0.01434, -0.04659, 0.07451, -0.03616, 0.00091, 0.00830, -0.00370, -0.00473, -0.00879, -0.02635,
        0.01153, 0.07023, 0.02875, -0.08479, -0.01413, 0.00337, 0.06066, -0.69401, 0.48607, -0.33401, -0.05773,
        0.02529, -0.11819, -0.04913, -0.00847, -0.33187, 0.05318, 0.17587, 0.39344, 0.12529, -0.45535, -0.25561,
        -0.13639, -0.04422, -0.16251, 0.13062, 0.08954, 0.15707, -0.07318, -0.08887, -0.15777, 0.26559, -0.32599,
    ],
    [
        -0.00119, 0.01116, -0.05176, -0.04730, -0.04043, 0.00106, 0.01113, -0.00422, -0.00485, -0.01023, -0.02720,
        0.01366, 0.07627, 0.04332, -0.07460, -0.01611, 0.03603, 0.13019, -0.73240, 0.54048, -0.41224, -0.06826,
        0.03962, -0.13529, -0.06440, -0.05949, -0.41497, 0.05350, 0.23711, 0.43880, 0.42909, -0.57811, -0.28552,
        -0.15841, -0.04627, -0.17808, 0.14353, 0.10251, 0.23998, -0.08283, -0.09465, -0.17930, 0.31331, -0.36391,
    ],
    [
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
    ],
    [
        0.00019, 0.01230, 0.04484, -0.00495, 0.04293, -0.00028, 0.00281, 0.00352, 0.00550, 0.00834, 0.03409,
        0.00398, 0.00799, 0.04740, 0.05838, 0.01293, 0.00047, 0.00014, 0.60338, -0.28501, 0.38961, 0.05275,
        -0.00580, 0.11431, 0.04520, 0.04179, 0.43196, -0.02255, -0.02825, -0.25204, -0.04763, 0.49653, 0.25427,
        0.12018, 0.05733, 0.15733, -0.06976, -0.03940, -0.08336, 0.06599, 0.09722, 0.15434, -0.14451, 0.30399,
    ],
    [
        0.00009, 0.01252, 0.04750, 0.06768, 0.04633, -0.00028, 0.00304, 0.00375, 0.00575, 0.00919, 0.03624,
        0.00455, 0.00540, 0.04636, 0.10048, 0.01377, -0.00495, -0.00939, 0.72748, -0.17803, 0.31999, 0.05597,
        -0.00595, 0.11941, 0.05889, 0.03154, 0.46654, -0.02124, -0.03395, -0.28176, -0.27877, 0.51661, 0.26179,
        0.12691, 0.06072, 0.16650, -0.07082, -0.03960, -0.07569, 0.06979, 0.10311, 0.16422, -0.14900, 0.31853,
    ],
    [
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
        0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000, 0.00000,
    ],
    [
        0.00000, 0.00533, -0.02551, 0.02201, -0.02534, 0.00052, 0.00351, -0.00210, -0.00258, -0.00471, -0.01524,
        0.00476, 0.02638, 0.01341, -0.03160, -0.00798, -0.00039, 0.01869, -0.41484, 0.29499, -0.20065, -0.02872,
        0.01281, -0.06706, -0.03064, -0.00919, -0.20168, 0.02168, 0.07278, 0.21050, 0.15555, -0.25865, -0.13666,
        -0.07540, -0.02564, -0.08857, 0.05898, 0.04354, 0.07007, -0.03993, -0.04921, -0.08529, 0.11271, -0.17197,
    ],
    [
        0.00004, 0.01100, -0.03179, 0.11217, -0.02724, 0.00072, 0.00522, -0.00248, -0.00324, -0.00574, -0.01886,
        0.00875, 0.05015, 0.02128, -0.04686, -0.00942, 0.00171, 0.03089, -0.46265, 0.19860, -0.18713, -0.03690,
        0.02183, -0.08246, -0.02336, -0.00686, -0.19811, 0.03458, 0.16074, 0.25636, 0.19839, -0.36170, -0.18507,
        -0.08643, -0.03211, -0.11359, 0.08653, 0.05935, 0.11562, -0.05063, -0.06392, -0.10188, 0.16897, -0.23130,
    ],
    [
        0.00000, 0.00646, -0.02027, 0.03561, -0.02005, 0.00051, 0.00364, -0.00169, -0.00194, -0.00365, -0.01130,
        0.00489, 0.02663, 0.01671, -0.01662, -0.00651, 0.00045, 0.01891, -0.34692, 0.20490, -0.16997, -0.02272,
        0.01179, -0.05395, -0.02672, -0.00784, -0.16436, 0.01916, 0.07084, 0.16287, 0.13338, -0.19109, -0.11028,
        -0.06155, -0.02019, -0.07137, 0.05182, 0.03897, 0.06184, -0.03162, -0.03892, -0.06908, 0.09547, -0.13961,
    ],
    [
        0.00000, 0.00586, -0.02950, -0.00132, -0.02839, 0.00056, 0.00391, -0.00240, -0.00305, -0.00543, -0.01777,
        0.00538, 0.03075, 0.01519, -0.03180, -0.00910, 0.00004, 0.02122, -0.48409, 0.43365, -0.19381, -0.03351,
        0.01454, -0.07705, -0.03172, -0.01414, -0.24006, 0.02497, 0.09654, 0.21424, 0.14064, -0.32871, -0.15657,
        -0.08573, -0.02968, -0.10222, 0.06780, 0.04937, 0.08114, -0.04627, -0.05706, -0.09744, 0.13157, -0.19773,
    ],
    [
        0.00000, 0.00828, 0.02876, 0.06194, 0.03067, -0.00028, 0.00195, 0.00226, 0.00348, 0.00520, 0.02176,
        0.00297, 0.00669, 0.01563, 0.04690, 0.00855, 0.00582, 0.00131, 0.42136, -0.21488, 0.25841, 0.03184,
        -0.00564, 0.07139, 0.03726, 0.00757, 0.27578, -0.01209, -0.02267, -0.12047, -0.12357, 0.26796, 0.15944,
        0.07698, 0.03684, 0.10145, -0.04234, -0.02548, -0.04112, 0.04220, 0.06232, 0.09691, -0.07527, 0.19264,
    ],
];

#[rustfmt::skip]
const FC1_B: [f32; FC1_OUT] = [
    -0.07536, -0.02532, 0.34123, -0.02234, 0.51334, 0.53995, 0.46576, -0.05206,
    0.09333, 0.03891, 0.00006, 0.44799, 0.38356, 0.34785, 0.47149, 0.05113,
];

#[rustfmt::skip]
const FC2_W: [f32; FC1_OUT] = [
    0.00014, 0.00000, -0.67392, 1.22763, 1.72453, -1.37004, -1.55886, 0.00000,
    1.13366, 1.20207, 0.00000, -0.72376, -0.93330, -0.59481, -0.83352, 0.72818,
];

const FC2_B: f32 = -0.20772;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    struct TestRng(u64);
    impl TestRng {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0.max(1);
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn f32(&mut self) -> f32 {
            ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
        }
        fn range(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * self.f32()
        }
        fn usize_range(&mut self, lo: usize, hi: usize) -> usize {
            lo + (self.next_u64() as usize) % (hi - lo + 1)
        }
        fn sign(&mut self) -> f32 {
            if (self.next_u64() & 1) == 0 {
                1.0
            } else {
                -1.0
            }
        }
        fn normal(&mut self) -> f32 {
            let u1 = self.f32().max(1e-6);
            let u2 = self.f32();
            (-2.0 * u1.ln()).sqrt() * (std::f32::consts::TAU * u2).cos()
        }
    }

    fn quantize_gcd(v: f32, gcd: f32) -> f32 {
        (v / gcd).round() * gcd
    }

    #[allow(clippy::too_many_arguments)]
    fn build_window_ex(
        py: &[f32; AIM_ML_WINDOW_TICKS + 1],
        pp: &[f32; AIM_ML_WINDOW_TICKS + 1],
        ty: &[f32; AIM_ML_WINDOW_TICKS + 1],
        tp: &[f32; AIM_ML_WINDOW_TICKS + 1],
        atk_ticks: &[usize],
        has_target: &[bool; AIM_ML_WINDOW_TICKS],
        victim_moved: &[bool; AIM_ML_WINDOW_TICKS],
        switched_ticks: &[usize],
        in_kb: &[bool; AIM_ML_WINDOW_TICKS],
    ) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut w = [AimTickSample::default(); AIM_ML_WINDOW_TICKS];
        let mut prev_dy = 0.0_f32;
        let mut prev_dp = 0.0_f32;
        let mut last_atk: Option<usize> = None;

        for t in 0..AIM_ML_WINDOW_TICKS {
            let dy = wrap_deg(py[t + 1] - py[t]);
            let dp = pp[t + 1] - pp[t];
            let ay = if t == 0 { 0.0 } else { dy - prev_dy };
            let ap = if t == 0 { 0.0 } else { dp - prev_dp };
            prev_dy = dy;
            prev_dp = dp;

            let is_hit = atk_ticks.contains(&t);
            if is_hit {
                last_atk = Some(t);
            }
            let ticks_since_attack = match last_atk {
                Some(a) => (t - a).min(AIM_ML_WINDOW_TICKS) as u16,
                None => AIM_ML_WINDOW_TICKS as u16,
            };
            let mut flags = 0u8;
            if has_target[t] {
                flags |= AIM_ML_FLAG_HAS_TARGET;
            }
            if victim_moved[t] {
                flags |= AIM_ML_FLAG_VICTIM_MOVED;
            }
            if is_hit {
                flags |= AIM_ML_FLAG_HIT_CONNECTED;
            }
            if switched_ticks.contains(&t) {
                flags |= AIM_ML_FLAG_TARGET_SWITCHED;
            }
            if in_kb[t] {
                flags |= AIM_ML_FLAG_IN_KB;
            }
            w[t] = AimTickSample {
                signed_dyaw: dy,
                signed_dpitch: dp,
                accel_yaw: ay,
                accel_pitch: ap,
                target_yaw_err: if has_target[t] {
                    wrap_deg(ty[t + 1] - py[t + 1])
                } else {
                    0.0
                },
                target_pitch_err: if has_target[t] {
                    tp[t + 1] - pp[t + 1]
                } else {
                    0.0
                },
                ticks_since_attack,
                flags,
            };
        }
        w
    }

    fn build_window(
        py: &[f32; AIM_ML_WINDOW_TICKS + 1],
        pp: &[f32; AIM_ML_WINDOW_TICKS + 1],
        ty: &[f32; AIM_ML_WINDOW_TICKS + 1],
        tp: &[f32; AIM_ML_WINDOW_TICKS + 1],
        atk_ticks: &[usize],
        has_target: &[bool; AIM_ML_WINDOW_TICKS],
        victim_moved: bool,
    ) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        build_window_ex(
            py,
            pp,
            ty,
            tp,
            atk_ticks,
            has_target,
            &[victim_moved; AIM_ML_WINDOW_TICKS],
            &[],
            &[false; AIM_ML_WINDOW_TICKS],
        )
    }

    // --- 6 Original Legit Human PvP Profiles ---

    fn profile_human_normal_800dpi(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = 0.15_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];

        let mut dir = 1.0_f32;
        for t in 1..=32 {
            if t == 11 || t == 22 {
                dir = -dir;
            }
            ty[t] = ty[t - 1] + dir * (3.1 + 0.8 * ((t as f32) * 0.25).sin());
            tp[t] = 2.2 * ((t as f32) * 0.22).sin();
        }
        py[0] = -3.5;
        pp[0] = 1.2;
        let mut vy = 0.0_f32;
        let mut vp = 0.0_f32;
        for t in 1usize..=32 {
            let obs = t.saturating_sub(4); // 200ms human visual-motor reaction lag
            vy = 0.56 * vy + 0.25 * (ty[obs] - py[t - 1]) + rng.normal() * 0.55;
            vp = 0.50 * vp + 0.22 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.35;
            py[t] = py[t - 1] + quantize_gcd(vy, gcd);
            pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_human_fast_flick_overshoot(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = 0.14_f32;
        let mut ty = [34.0_f32; 33];
        let mut tp = [-5.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 0..=32 {
            ty[t] += 0.35 * (t as f32);
            tp[t] += 0.5 * ((t as f32) * 0.2).sin();
        }
        let flick_start = 11usize;
        let flick_dur = 4usize;
        let mut vy = 0.0_f32;
        let mut vp = 0.0_f32;
        for t in 1usize..=32 {
            if t < flick_start {
                vy = 0.6 * vy + rng.normal() * 0.35;
                vp = 0.6 * vp + rng.normal() * 0.20;
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
            } else if t < flick_start + flick_dur {
                let tau = ((t - flick_start + 1) as f32) / (flick_dur as f32);
                let s = 10.0 * tau.powi(3) - 15.0 * tau.powi(4) + 6.0 * tau.powi(5);
                let goal_y = ty[t] + 4.2; // natural overshoot past target center
                let goal_p = tp[t] - 1.5;
                let sy = (goal_y * s - py[t - 1]) + rng.normal() * 0.45;
                let sp = (goal_p * s - pp[t - 1]) + rng.normal() * 0.25;
                vy = sy;
                vp = sp;
                py[t] = py[t - 1] + quantize_gcd(sy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(sp, gcd);
            } else {
                let obs = t.saturating_sub(2);
                vy = 0.45 * vy + 0.25 * (ty[obs] - py[t - 1]) + rng.normal() * 0.45;
                vp = 0.45 * vp + 0.20 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.28;
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
            }
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_human_low_dpi_smooth(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = 0.08_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];

        let mut dir = 1.0_f32;
        for t in 1..=32 {
            if t == 17 {
                dir = -dir;
            }
            ty[t] = ty[t - 1] + dir * 2.4;
            tp[t] = 1.5 * ((t as f32) * 0.14).sin();
        }
        py[0] = -4.5;
        let mut vy = 1.2_f32;
        let mut vp = 0.0_f32;
        for t in 1usize..=32 {
            let obs = t.saturating_sub(4);
            vy = 0.70 * vy + 0.16 * (ty[obs] - py[t - 1]) + rng.normal() * 0.20;
            vp = 0.70 * vp + 0.14 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.12;
            py[t] = py[t - 1] + quantize_gcd(vy, gcd);
            pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_human_strafe_stationary(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = 0.15_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 0..=32 {
            ty[t] = 1.8 * ((t as f32) * 0.20).sin();
            tp[t] = 0.4 * ((t as f32) * 0.15).cos();
        }
        for t in 1..=32 {
            let dy = if t % 3 == 0 {
                quantize_gcd(rng.normal() * 0.30, gcd)
            } else {
                0.0
            };
            py[t] = py[t - 1] + dy;
            pp[t] = pp[t - 1];
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], false)
    }

    fn profile_human_jitter_click(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = 0.18_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        let mut dir = 1.0_f32;
        for t in 1..=32 {
            if t == 14 {
                dir = -dir;
            }
            ty[t] = ty[t - 1] + dir * 2.8;
            tp[t] = 1.4 * ((t as f32) * 0.22).sin();
        }
        let mut vy = 0.0_f32;
        let mut vp = 0.0_f32;
        let mut alt = 1.0_f32;
        for t in 1usize..=32 {
            alt = -alt;
            let obs = t.saturating_sub(3);
            vy = 0.35 * vy + 0.26 * (ty[obs] - py[t - 1]) + alt * 1.4 + rng.normal() * 1.2;
            vp = 0.35 * vp + 0.20 * (tp[obs] - pp[t - 1]) + alt * 0.9 + rng.normal() * 0.8;
            py[t] = py[t - 1] + quantize_gcd(vy, gcd);
            pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[11, 15, 19], &[true; 32], true)
    }

    fn profile_human_cinematic_pan() -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut ty = [36.0_f32; 33];
        let tp = [1.5_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 0..=32 {
            py[t] = 2.4 * (t as f32);
            pp[t] = 0.1 * (t as f32);
            ty[t] = 36.0 + 0.2 * ((t as f32) - 15.0);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    // --- Adversarial Hard-Negative Legit Human PvP Profiles ---

    fn profile_human_circle_strafe_stationary(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = rng.range(0.08, 0.18);
        let sigma = rng.range(0.20, 0.70);
        let ang_rate = rng.sign() * rng.range(2.2, 4.8);
        let flip_dir = if rng.f32() < 0.30 {
            Some(rng.usize_range(12, 22))
        } else {
            None
        };
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        let mut rate = ang_rate;
        for t in 1..=32 {
            if flip_dir == Some(t) {
                rate = -rate;
            }
            ty[t] = ty[t - 1] + rate * (1.0 + 0.10 * ((t as f32) * 0.2).sin());
            tp[t] = 0.8 * ((t as f32) * 0.15).sin();
        }
        py[0] = ty[0] + rng.normal() * 0.6;
        pp[0] = tp[0];
        for t in 1..=32 {
            let dy = (ty[t] - py[t - 1]) * rng.range(0.80, 1.0) + rng.normal() * sigma;
            let dp = (tp[t] - pp[t - 1]) * 0.5 + rng.normal() * (sigma * 0.4);
            py[t] = py[t - 1] + quantize_gcd(dy, gcd);
            pp[t] = pp[t - 1] + quantize_gcd(dp, gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], false)
    }

    fn profile_human_flick_stop_stationary(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = rng.range(0.08, 0.18);
        let off_y = rng.sign() * rng.range(14.0, 35.0);
        let off_p = rng.range(-6.0, 6.0);
        let flick_t = rng.usize_range(13, 15);
        let ty = [off_y; 33];
        let tp = [off_p; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 1..=32 {
            if t < flick_t {
                py[t] = py[t - 1];
                pp[t] = pp[t - 1];
            } else if t == flick_t {
                py[t] = py[t - 1] + quantize_gcd((ty[t] + rng.normal() * 0.5) - py[t - 1], gcd);
                pp[t] = pp[t - 1] + quantize_gcd((tp[t] + rng.normal() * 0.3) - pp[t - 1], gcd);
            } else {
                py[t] = py[t - 1];
                pp[t] = pp[t - 1];
            }
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], false)
    }

    fn profile_human_fitts_smooth_stationary(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = rng.range(0.08, 0.16);
        let off_y = rng.sign() * rng.range(15.0, 40.0);
        let off_p = rng.range(-7.0, 7.0);
        let start_t = rng.usize_range(4, 9);
        let dur = rng.usize_range(6, 14);
        let mode = rng.usize_range(0, 2);
        let exp_r = rng.range(0.68, 0.82);
        let ty = [off_y; 33];
        let tp = [off_p; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 1..=32 {
            if t < start_t {
                py[t] = py[t - 1];
                pp[t] = pp[t - 1];
            } else if t < start_t + dur {
                if mode == 0 {
                    let tau = ((t - start_t + 1) as f32) / (dur as f32);
                    let s = 10.0 * tau.powi(3) - 15.0 * tau.powi(4) + 6.0 * tau.powi(5);
                    py[t] = py[t - 1] + quantize_gcd(off_y * s - py[t - 1], gcd);
                    pp[t] = pp[t - 1] + quantize_gcd(off_p * s - pp[t - 1], gcd);
                } else if mode == 1 {
                    py[t] = py[t - 1]
                        + quantize_gcd((1.0 - exp_r) * (off_y - py[t - 1]) + rng.normal() * 0.12, gcd);
                    pp[t] = pp[t - 1] + quantize_gcd((1.0 - exp_r) * (off_p - pp[t - 1]), gcd);
                } else {
                    let tau = ((t - start_t + 1) as f32) / (dur as f32);
                    let s = 1.0 - (1.0 - tau).powf(2.2);
                    py[t] = py[t - 1] + quantize_gcd(off_y * s - py[t - 1], gcd);
                    pp[t] = pp[t - 1] + quantize_gcd(off_p * s - pp[t - 1], gcd);
                }
            } else {
                py[t] = py[t - 1];
                pp[t] = pp[t - 1];
            }
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], false)
    }

    fn profile_human_bedwars_2v1_switch(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = rng.range(0.08, 0.18);
        let sw_t = 15usize;
        let jump_y = rng.sign() * rng.range(26.0, 65.0);
        let jump_p = rng.range(-6.0, 6.0);
        let spd_a = rng.sign() * rng.range(1.4, 3.0);
        let spd_b = rng.sign() * rng.range(1.4, 3.0);
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 0..=32 {
            if t <= sw_t {
                ty[t] = spd_a * (t as f32);
                tp[t] = 1.0 * ((t as f32) * 0.2).sin();
            } else {
                ty[t] = spd_a * (sw_t as f32) + jump_y + spd_b * ((t - sw_t) as f32);
                tp[t] = jump_p + 1.0 * ((t as f32) * 0.2).cos();
            }
        }
        let b_goal_y = spd_a * (sw_t as f32) + jump_y;
        let mut vy = spd_a;
        let mut vp = 0.0_f32;
        for t in 1usize..=32 {
            if t < 13 {
                let obs = t.saturating_sub(3);
                vy = 0.52 * vy + 0.25 * (ty[obs] - py[t - 1]) + rng.normal() * 0.50;
                vp = 0.50 * vp + 0.20 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.28;
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
            } else if t <= 16 {
                let tau = ((t - 12) as f32) / 4.0;
                let s = 10.0 * tau.powi(3) - 15.0 * tau.powi(4) + 6.0 * tau.powi(5);
                let goal = py[12] + (b_goal_y - py[12]) * s;
                let goal_p = pp[12] + (jump_p - pp[12]) * s;
                vy = (goal - py[t - 1]) + rng.normal() * 0.50;
                vp = (goal_p - pp[t - 1]) + rng.normal() * 0.25;
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
            } else {
                let obs = t.saturating_sub(3).max(16);
                vy = 0.50 * vy + 0.25 * (ty[obs] - py[t - 1]) + rng.normal() * 0.50;
                vp = 0.50 * vp + 0.20 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.28;
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
            }
        }
        build_window_ex(
            &py,
            &pp,
            &ty,
            &tp,
            &[10, sw_t],
            &[true; 32],
            &[true; 32],
            &[sw_t],
            &[false; 32],
        )
    }

    fn profile_human_high_dpi(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = rng.range(0.025, 0.06);
        let spd = rng.range(2.2, 4.2);
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        let mut dir = rng.sign();
        for t in 1..=32 {
            if t == 11 || t == 22 {
                dir = -dir;
            }
            ty[t] = ty[t - 1] + dir * spd;
            tp[t] = 2.0 * ((t as f32) * 0.24).sin();
        }
        let mut vy = 0.0_f32;
        let mut vp = 0.0_f32;
        for t in 1usize..=32 {
            let obs = t.saturating_sub(3);
            vy = 0.40 * vy + 0.32 * (ty[obs] - py[t - 1]) + rng.normal() * 0.90;
            vp = 0.40 * vp + 0.25 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.55;
            py[t] = py[t - 1] + quantize_gcd(vy, gcd);
            pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_human_trackpad_linear(seed: u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let mut rng = TestRng(seed);
        let gcd = rng.range(0.05, 0.12);
        let moving = (seed & 1) == 0;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        if moving {
            let mut dir = rng.sign();
            let vspd = rng.range(1.8, 3.0);
            for t in 1..=32 {
                if t == 17 {
                    dir = -dir;
                }
                ty[t] = ty[t - 1] + dir * vspd;
                tp[t] = 0.8 * ((t as f32) * 0.12).sin();
            }
            let mut vy = dir * 1.4;
            let mut vp = 0.0_f32;
            for t in 1usize..=32 {
                let obs = t.saturating_sub(4);
                vy = 0.78 * vy + 0.13 * (ty[obs] - py[t - 1]) + rng.normal() * 0.09;
                vp = 0.78 * vp + 0.10 * (tp[obs] - pp[t - 1]) + rng.normal() * 0.05;
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(vp, gcd);
            }
            build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
        } else {
            let off = rng.sign() * rng.range(20.0, 38.0);
            let swipe_spd = rng.range(1.8, 3.4);
            for t in 0..=32 {
                ty[t] = off;
                tp[t] = 1.5;
            }
            let mut vy = 0.0_f32;
            for t in 1..=32 {
                if t >= 5 {
                    let rem = ty[t] - py[t - 1];
                    vy = if rem.abs() > 2.5 {
                        0.75 * vy + 0.25 * (rem.signum() * swipe_spd)
                    } else {
                        vy * 0.45
                    } + rng.normal() * 0.07;
                }
                py[t] = py[t - 1] + quantize_gcd(vy, gcd);
                pp[t] = pp[t - 1] + quantize_gcd(0.12 * (tp[t] - pp[t - 1]), gcd);
            }
            build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], false)
        }
    }

    // --- 5 Modern Cheat Profiles (including GCD-Fixed Ghost AimAssist) ---

    fn profile_cheat_gcd_exp_aimassist_r072() -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let gcd = 0.15_f32;
        let r = 0.72_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 0..=32 {
            ty[t] = 32.0 + 0.9 * (t as f32);
            tp[t] = 8.0;
        }
        for t in 1..=32 {
            let ey = ty[t] - py[t - 1];
            let ep = tp[t] - pp[t - 1];
            py[t] = py[t - 1] + quantize_gcd((1.0 - r) * ey, gcd);
            pp[t] = pp[t - 1] + quantize_gcd((1.0 - r) * ep, gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_cheat_const_vel_lock() -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let gcd = 0.12_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        ty[0] = 20.0;
        let mut dir = 1.0_f32;
        for t in 1..=32 {
            if t == 18 {
                dir = -dir;
            }
            ty[t] = ty[t - 1] + dir * 3.6;
            tp[t] = 1.5 * ((t as f32) * 0.15).sin();
            let ey = ty[t] - py[t - 1];
            let ep = tp[t] - pp[t - 1];
            py[t] = py[t - 1] + quantize_gcd(ey.clamp(-9.0, 9.0), gcd);
            pp[t] = pp[t - 1] + quantize_gcd(ep.clamp(-5.0, 5.0), gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_cheat_snap_freeze() -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let gcd = 0.15_f32;
        let mut ty = [0.0_f32; 33];
        let mut tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        for t in 0..=32 {
            // Moving target actively traversing during combat
            ty[t] = 38.0 + 1.4 * ((t as f32) - 15.0);
            tp[t] = 7.0 + 0.3 * ((t as f32) * 0.2).sin();
        }
        for t in 1..=32 {
            if t < 15 {
                py[t] = py[t - 1] + quantize_gcd(0.30 * ((t as f32).sin()), gcd);
                pp[t] = pp[t - 1];
            } else if t == 15 {
                py[t] = py[t - 1] + quantize_gcd(ty[t] - py[t - 1], gcd);
                pp[t] = pp[t - 1] + quantize_gcd(tp[t] - pp[t - 1], gcd);
            } else if t <= 18 {
                // Instant freeze (< 0.25 deg) right after snap onto moving victim
                py[t] = py[t - 1];
                pp[t] = pp[t - 1];
            } else {
                py[t] = py[t - 1] + quantize_gcd(0.30 * ((t as f32).cos()), gcd);
                pp[t] = pp[t - 1];
            }
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_cheat_subhuman_reversal() -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let gcd = 0.15_f32;
        let mut ty = [0.0_f32; 33];
        let tp = [0.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let pp = [0.0_f32; 33];
        let mut dir = 1.0_f32;
        for t in 1usize..=32 {
            if t == 9 || t == 17 || t == 24 {
                dir = -dir;
            }
            ty[t] = ty[t - 1] + dir * 4.0;
            let obs = t.saturating_sub(1); // 1-tick (50ms) sub-human reversal reaction
            py[t] = py[t - 1] + quantize_gcd(ty[obs] - py[t - 1], gcd);
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], true)
    }

    fn profile_cheat_silent_snap_return(victim_moved: bool) -> [AimTickSample; AIM_ML_WINDOW_TICKS] {
        let gcd = 0.15_f32;
        let mut ty = [48.0_f32; 33];
        let tp = [6.0_f32; 33];
        let mut py = [0.0_f32; 33];
        let mut pp = [0.0_f32; 33];
        if victim_moved {
            for (t, dst) in ty.iter_mut().enumerate() {
                *dst = 48.0 + 1.2 * ((t as f32) - 15.0);
            }
        }
        for t in 1..=32 {
            if t == 15 {
                py[t] = quantize_gcd(ty[t], gcd);
                pp[t] = quantize_gcd(tp[t], gcd);
            } else {
                py[t] = 0.0;
                pp[t] = 0.0;
            }
        }
        build_window(&py, &pp, &ty, &tp, &[15], &[true; 32], victim_moved)
    }

    #[test]
    fn legit_human_pvp_profiles_score_well_below_030() {
        let profiles: [(&str, [AimTickSample; AIM_ML_WINDOW_TICKS]); 6] = [
            ("Normal 800-DPI tracking", profile_human_normal_800dpi(0x1001)),
            ("Fast flick + overshoot", profile_human_fast_flick_overshoot(0x1002)),
            ("Low-DPI smooth sweep", profile_human_low_dpi_smooth(0x1003)),
            ("Strafe-aim stationary", profile_human_strafe_stationary(0x1004)),
            ("Chaotic jitter-click", profile_human_jitter_click(0x1005)),
            ("Cinematic slow pan", profile_human_cinematic_pan()),
        ];

        for (name, window) in &profiles {
            let res = evaluate_aim_window(window);
            assert!(
                res.probability < 0.30,
                "Legit human profile '{name}' scored {:.4} (expected < 0.30, signal={})",
                res.probability,
                res.dominant_signal
            );
            assert_eq!(res.dominant_signal, "Clean", "Expected Clean for '{name}'");
            assert_eq!(res.active_target_ticks, 32);
        }
    }

    #[test]
    fn adversarial_legit_profiles_zero_fp_across_50_seeds() {
        type ProfileFn = fn(u64) -> [AimTickSample; AIM_ML_WINDOW_TICKS];
        let suite: [(&str, ProfileFn); 6] = [
            ("Circle-strafe stationary (sigma 0.20..0.70)", profile_human_circle_strafe_stationary),
            ("1-tick flick+stop stationary (14..35 deg)", profile_human_flick_stop_stationary),
            ("Smooth Fitts stationary (15..40 deg)", profile_human_fitts_smooth_stationary),
            ("2v1 BedWars target switching (moving)", profile_human_bedwars_2v1_switch),
            ("High-DPI snappy tracking (moving)", profile_human_high_dpi),
            ("Trackpad smooth linear swipe", profile_human_trackpad_linear),
        ];

        for (idx, (name, gen)) in suite.iter().enumerate() {
            for s in 0..50u64 {
                let seed = 0x2000 + (idx as u64) * 256 + s * 13 + 1;
                let win = gen(seed);
                let res = evaluate_aim_window(&win);
                assert!(
                    res.probability < 0.30,
                    "Adversarial legit '{name}' seed={seed:#x} scored {:.4} (expected < 0.30, signal={})",
                    res.probability,
                    res.dominant_signal
                );
                assert_eq!(
                    res.dominant_signal, "Clean",
                    "Expected Clean for adversarial legit '{name}' seed={seed:#x}"
                );
            }
        }
    }

    #[test]
    fn modern_cheat_profiles_score_at_least_092() {
        let profiles: [(&str, [AimTickSample; AIM_ML_WINDOW_TICKS]); 6] = [
            ("GCD-fixed Exp AimAssist r=0.72", profile_cheat_gcd_exp_aimassist_r072()),
            ("Constant-velocity KillAura lock", profile_cheat_const_vel_lock()),
            ("Snap-on-attack + freeze (moving)", profile_cheat_snap_freeze()),
            ("Sub-human 1-tick lateral reversal", profile_cheat_subhuman_reversal()),
            ("Silent snap-and-return (moving)", profile_cheat_silent_snap_return(true)),
            ("Silent snap-and-return (stationary)", profile_cheat_silent_snap_return(false)),
        ];

        for (name, window) in &profiles {
            let res = evaluate_aim_window(window);
            assert!(
                res.probability >= 0.92,
                "Cheat profile '{name}' scored {:.4} (expected >= 0.92, signal={})",
                res.probability,
                res.dominant_signal
            );
            assert!(
                res.probability >= AIM_ML_DEFAULT_THRESHOLD,
                "Cheat profile '{name}' below default threshold"
            );
            assert_ne!(res.dominant_signal, "Clean");

            // Verify left/right mirror symmetry on all cheat profiles
            let mut mirrored = *window;
            for s in &mut mirrored {
                s.signed_dyaw = -s.signed_dyaw;
                s.accel_yaw = -s.accel_yaw;
                s.target_yaw_err = -s.target_yaw_err;
            }
            let m_res = evaluate_aim_window(&mirrored);
            assert!(
                m_res.probability >= 0.92,
                "Mirrored '{name}' scored {:.4} (< 0.92)",
                m_res.probability
            );
        }
    }

    #[test]
    fn stationary_floor_guard_kb_exclusion_and_wrap180() {
        // 1. Deterministic kinematic floor guard: even a cheat trajectory with < 6 victim_moved
        // ticks (and no blatant snap-return) must be damped <= 0.25 / Clean.
        let mut stat_exp = profile_cheat_gcd_exp_aimassist_r072();
        for (i, s) in stat_exp.iter_mut().enumerate() {
            if i >= 5 {
                s.flags &= !AIM_ML_FLAG_VICTIM_MOVED;
            }
        }
        let stat_res = evaluate_aim_window(&stat_exp);
        assert!(
            stat_res.probability <= 0.25,
            "Stationary-target floor guard failed: got {:.4}",
            stat_res.probability
        );
        assert_eq!(stat_res.dominant_signal, "Clean");

        // 2. AIM_ML_FLAG_IN_KB excludes ticks from target_dy_valid and snap_freeze_score
        let mut kb_snap = profile_cheat_snap_freeze();
        kb_snap[14].flags |= AIM_ML_FLAG_IN_KB;
        kb_snap[15].flags |= AIM_ML_FLAG_IN_KB;
        let (kb_kin, _) = extract_kinematic_features(&kb_snap);
        assert_eq!(
            kb_kin[1], 0.0,
            "snap_freeze_score must be 0.0 when snap tick has AIM_ML_FLAG_IN_KB"
        );

        let mut kb_lock = profile_cheat_const_vel_lock();
        for s in &mut kb_lock {
            s.flags |= AIM_ML_FLAG_IN_KB;
        }
        let (kb_lock_kin, _) = extract_kinematic_features(&kb_lock);
        assert_eq!(kb_lock_kin[2], 0.0, "lock_density must exclude AIM_ML_FLAG_IN_KB");
        assert_eq!(kb_lock_kin[3], 0.0, "reversal_lag_score must exclude AIM_ML_FLAG_IN_KB");
        assert_eq!(
            kb_lock_kin[8], 0.0,
            "post_hit_tracking_tightness must exclude AIM_ML_FLAG_IN_KB"
        );

        // 3. +/-180 deg yaw wraparound: pre_err wrapping prevents sign flips near +/-180 deg
        let mut ty_c = [0.0_f32; 33];
        let tp_c = [8.0_f32; 33];
        let mut py_c = [0.0_f32; 33];
        let mut pp_c = [0.0_f32; 33];
        for (t, dst) in ty_c.iter_mut().enumerate() {
            *dst = wrap_deg(170.0 + 0.9 * (t as f32));
        }
        py_c[0] = 138.0;
        for t in 1..=32 {
            let ey = wrap_deg(ty_c[t] - py_c[t - 1]);
            let ep = tp_c[t] - pp_c[t - 1];
            py_c[t] = wrap_deg(py_c[t - 1] + quantize_gcd(0.28 * ey, 0.15));
            pp_c[t] = pp_c[t - 1] + quantize_gcd(0.28 * ep, 0.15);
        }
        let wrap_cheat = build_window(&py_c, &pp_c, &ty_c, &tp_c, &[15], &[true; 32], true);
        let wc_res = evaluate_aim_window(&wrap_cheat);
        assert!(
            wc_res.probability >= 0.92,
            "+/-180 wrap GCD AimAssist scored {:.4} (< 0.92)",
            wc_res.probability
        );

        let mut rng = TestRng(0x80001);
        let mut ty_l = [0.0_f32; 33];
        let tp_l = [0.0_f32; 33];
        let mut py_l = [0.0_f32; 33];
        let pp_l = [0.0_f32; 33];
        for (t, dst) in ty_l.iter_mut().enumerate() {
            *dst = wrap_deg(165.0 + 1.5 * (t as f32));
        }
        py_l[0] = 162.0;
        let mut vy = 1.5_f32;
        for t in 1usize..=32 {
            let obs = t.saturating_sub(3);
            vy = 0.55 * vy + 0.25 * wrap_deg(ty_l[obs] - py_l[t - 1]) + rng.normal() * 0.50;
            py_l[t] = wrap_deg(py_l[t - 1] + quantize_gcd(vy, 0.15));
        }
        let wrap_legit = build_window(&py_l, &pp_l, &ty_l, &tp_l, &[15], &[true; 32], true);
        let wl_res = evaluate_aim_window(&wrap_legit);
        assert!(
            wl_res.probability < 0.30,
            "+/-180 wrap legit human scored {:.4} (>= 0.30)",
            wl_res.probability
        );
    }

    #[test]
    fn edge_cases_return_clean_low_probability() {
        // 1. Teleport / forced-rotation flag inside window -> 0.0 / Clean
        let mut tp_win = profile_cheat_snap_freeze();
        tp_win[10].flags |= AIM_ML_FLAG_TELEPORT_OR_FORCED;
        let tp_res = evaluate_aim_window(&tp_win);
        assert!(tp_res.probability <= 0.05);
        assert_eq!(tp_res.dominant_signal, "Clean");

        // 2. Fewer than 12 target-tracked ticks -> 0.0 / Clean
        let mut sparse_win = profile_cheat_const_vel_lock();
        for s in sparse_win.iter_mut().skip(11) {
            s.flags &= !AIM_ML_FLAG_HAS_TARGET;
        }
        let sp_res = evaluate_aim_window(&sparse_win);
        assert!(sp_res.probability <= 0.05);
        assert_eq!(sp_res.active_target_ticks, 11);
        assert_eq!(sp_res.dominant_signal, "Clean");

        // 3. Stationary target + zero rotation -> 0.0 / Clean
        let mut zero_win = [AimTickSample::default(); AIM_ML_WINDOW_TICKS];
        for s in &mut zero_win {
            s.flags = AIM_ML_FLAG_HAS_TARGET;
            s.target_yaw_err = 0.25;
            s.ticks_since_attack = 10;
        }
        zero_win[15].flags |= AIM_ML_FLAG_HIT_CONNECTED;
        zero_win[15].ticks_since_attack = 0;
        let z_res = evaluate_aim_window(&zero_win);
        assert!(z_res.probability <= 0.05);
        assert_eq!(z_res.dominant_signal, "Clean");

        // 4. NaN / Inf inputs do not panic or produce NaN probability
        let mut nan_win = profile_human_normal_800dpi(0x7777);
        nan_win[5].signed_dyaw = f32::NAN;
        nan_win[6].target_yaw_err = f32::INFINITY;
        nan_win[7].accel_yaw = f32::NEG_INFINITY;
        nan_win[8].flags |= AIM_ML_FLAG_IN_KB;
        let nan_res = evaluate_aim_window(&nan_win);
        assert!(nan_res.probability.is_finite());
        assert!((0.0..=1.0).contains(&nan_res.probability));
    }

    #[test]
    fn aim_window_ring_centering_throttling_and_truncation() {
        let mut ring = AimWindowRing::default();
        assert!(ring.is_empty());
        assert_eq!(ring.len(), 0);
        assert_eq!(ring.last_tick(), 0);
        assert_eq!(ring.last_eval_tick(), 0);
        assert_eq!(ring.pending_eval_tick(), None);

        // Push ticks 1..=32, attacking at tick 16 -> expects exact window [1..=32] at tick 32
        for tick in 1u64..=32 {
            let s = AimTickSample {
                signed_dyaw: tick as f32,
                ticks_since_attack: 99, // should saturate at 32
                flags: AIM_ML_FLAG_HAS_TARGET,
                ..Default::default()
            };
            ring.push_tick(tick, s);
            if tick == 16 {
                ring.mark_attack(tick, true);
                assert_eq!(ring.pending_eval_tick(), Some(32));
            }
            if tick == 20 {
                // Second attack while armed must not push back pending_eval_tick
                ring.mark_attack(tick, false);
                assert_eq!(ring.pending_eval_tick(), Some(32));
            }
            if tick < 32 {
                assert!(ring.take_ready_window(tick).is_none());
            }
        }
        assert_eq!(ring.len(), 32);
        assert_eq!(ring.last_tick(), 32);

        let win = ring.take_ready_window(32).expect("window should be ready at tick 32");
        assert_eq!(ring.last_eval_tick(), 32);
        assert_eq!(ring.pending_eval_tick(), None);
        // Verify exact [atk-15 ..= atk+16] = [1..=32]
        assert_eq!(win[0].signed_dyaw, 1.0);
        assert_eq!(win[0].ticks_since_attack, 32); // saturated
        assert_eq!(win[15].signed_dyaw, 16.0);
        assert_eq!(win[15].ticks_since_attack, 0);
        assert_ne!(win[15].flags & AIM_ML_FLAG_HIT_CONNECTED, 0);
        assert_ne!(win[15].flags & AIM_ML_FLAG_TARGET_SWITCHED, 0);
        assert_eq!(win[31].signed_dyaw, 32.0);

        // Verify attack-before-push packet ordering & ring wrap-around past 48 ticks
        ring.mark_attack(33, false);
        assert_eq!(ring.pending_eval_tick(), Some(49));
        for tick in 33u64..=52 {
            ring.push_tick(
                tick,
                AimTickSample {
                    signed_dyaw: tick as f32,
                    flags: AIM_ML_FLAG_HAS_TARGET,
                    ..Default::default()
                },
            );
        }
        assert_eq!(ring.len(), AIM_ML_RING_CAP);
        // Even if polled 3 ticks late (tick 52), alignment still recovers exact [18..=49]
        let late_win = ring
            .take_ready_window(52)
            .expect("late-polled window should align to target_tick 49");
        assert_eq!(late_win[0].signed_dyaw, 18.0);
        assert_eq!(late_win[15].signed_dyaw, 33.0);
        assert_ne!(late_win[15].flags & AIM_ML_FLAG_HIT_CONNECTED, 0);
        assert_eq!(late_win[31].signed_dyaw, 49.0);

        // Verify mark_truncation rejects tainted window
        ring.mark_truncation();
        ring.mark_attack(53, false);
        for tick in 53u64..=69 {
            ring.push_tick(
                tick,
                AimTickSample {
                    signed_dyaw: 1.0,
                    flags: AIM_ML_FLAG_HAS_TARGET,
                    ..Default::default()
                },
            );
        }
        assert!(ring.take_ready_window(69).is_none());

        // Verify reset clears ring cleanly while preserving ml_aim_buffer
        ring.ml_aim_buffer = 3.5;
        ring.reset();
        assert!(ring.is_empty());
        assert_eq!(ring.ml_aim_buffer, 3.5);
        assert_eq!(ring.pending_eval_tick(), None);
    }

    #[test]
    fn aim_window_ring_pending_attack_and_dup_posrot_overwrite() {
        let mut ring = AimWindowRing::new();
        // Vanilla 1.8.9-1.21.4 packet order:
        // Tick 1..=15 pushed (Victim A), then C02 Attack arrives BEFORE C03 Move(16) (Victim B)
        for tick in 1u64..=15 {
            ring.push_tick(
                tick,
                AimTickSample {
                    signed_dyaw: tick as f32,
                    ticks_since_attack: 20,
                    flags: AIM_ML_FLAG_HAS_TARGET | AIM_ML_FLAG_VICTIM_MOVED,
                    ..Default::default()
                },
            );
        }
        // Duplicate PosRot on tick 15 must overwrite in-place instead of double-pushing!
        ring.push_tick(
            15,
            AimTickSample {
                signed_dyaw: 15.5,
                ticks_since_attack: 20,
                flags: AIM_ML_FLAG_HAS_TARGET | AIM_ML_FLAG_VICTIM_MOVED,
                ..Default::default()
            },
        );
        assert_eq!(ring.len(), 15, "dup_posrot_followup must not double-push");
        assert_eq!(ring.last_tick(), 15);

        // C02 Attack for tick 16 arrives while client_tick_counter == last_tick == 15
        ring.mark_pending_attack(true);
        assert_eq!(ring.pending_eval_tick(), Some(32));

        // Duplicate PosRot still on tick 15 before tick 16 must NOT consume pending attack!
        ring.push_tick(
            15,
            AimTickSample {
                signed_dyaw: 15.75,
                ticks_since_attack: 20,
                flags: AIM_ML_FLAG_HAS_TARGET | AIM_ML_FLAG_VICTIM_MOVED,
                ..Default::default()
            },
        );
        assert_eq!(ring.len(), 15);

        // Now C03 Move(16) arrives for Victim B: receives HIT_CONNECTED | TARGET_SWITCHED
        ring.push_tick(
            16,
            AimTickSample {
                signed_dyaw: 16.0,
                ticks_since_attack: 20,
                flags: AIM_ML_FLAG_HAS_TARGET | AIM_ML_FLAG_VICTIM_MOVED,
                ..Default::default()
            },
        );
        assert_eq!(ring.len(), 16);

        // Duplicate PosRot on tick 16 overwrites dyaw but MUST preserve HIT_CONNECTED | TARGET_SWITCHED
        ring.push_tick(
            16,
            AimTickSample {
                signed_dyaw: 16.25,
                ticks_since_attack: 20,
                flags: AIM_ML_FLAG_HAS_TARGET | AIM_ML_FLAG_VICTIM_MOVED,
                ..Default::default()
            },
        );
        assert_eq!(ring.len(), 16, "dup_posrot_followup on attack tick must overwrite in-place");

        for tick in 17u64..=32 {
            ring.push_tick(
                tick,
                AimTickSample {
                    signed_dyaw: tick as f32,
                    ticks_since_attack: (tick - 16) as u16,
                    flags: AIM_ML_FLAG_HAS_TARGET | AIM_ML_FLAG_VICTIM_MOVED,
                    ..Default::default()
                },
            );
        }
        assert_eq!(ring.len(), 32);
        let win = ring.take_ready_window(32).expect("window must be ready at tick 32");
        // Tick 15 (slot 14, Victim A) was NOT tainted by tick 16's attack and has latest dup value
        assert_eq!(win[14].signed_dyaw, 15.75);
        assert_eq!(win[14].flags & AIM_ML_FLAG_HIT_CONNECTED, 0);
        assert_eq!(win[14].flags & AIM_ML_FLAG_TARGET_SWITCHED, 0);
        // Tick 16 (slot 15, Victim B) carries exact HIT_CONNECTED | TARGET_SWITCHED & ticks_since_attack=0
        assert_eq!(win[15].signed_dyaw, 16.25);
        assert_eq!(win[15].ticks_since_attack, 0);
        assert_ne!(win[15].flags & AIM_ML_FLAG_HIT_CONNECTED, 0);
        assert_ne!(win[15].flags & AIM_ML_FLAG_TARGET_SWITCHED, 0);
    }

    #[test]
    fn default_model_and_stack_inference_sanity() {
        let model = LocalAimModel::default();
        let singleton = default_aim_model();
        let win = profile_cheat_gcd_exp_aimassist_r072();
        let r1 = model.evaluate(&win);
        let r2 = singleton.evaluate(&win);
        assert_eq!(r1.probability, r2.probability);
        assert_eq!(r1.dominant_signal, "SmoothConvergence");

        // Lightweight latency check (informative in release; always runs quickly in debug)
        let t0 = Instant::now();
        let mut acc = 0.0_f32;
        for _ in 0..200 {
            acc += singleton.evaluate(&win).probability;
        }
        let elapsed = t0.elapsed();
        assert!(acc > 180.0);
        assert!(elapsed.as_secs_f64() < 5.0);
    }
}
