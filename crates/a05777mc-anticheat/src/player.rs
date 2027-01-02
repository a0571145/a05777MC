//! Per-player anticheat tracking state: lag-compensation AABB history, knockback queue,
//! click timings, packet balance, and violation levels.

use crate::aabb::Aabb;
use crate::checks::CheckType;
use a05777mc_types::{BlockPos, EntityId, GameMode, Location};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use uuid::Uuid;

/// Maximum age (in ms) retained in the per-player AABB position history buffer.
pub const POSITION_HISTORY_WINDOW_MS: u64 = 1000;
/// Hard cap on retained per-player AABB history samples (prevents packet-flood DDA explosion).
pub const MAX_POSITION_HISTORY: usize = 40;
/// Maximum number of click timestamps kept for CPS and variance analysis.
pub const MAX_CLICK_HISTORY: usize = 120;
/// Maximum number of `(delta_yaw, delta_pitch)` samples kept for aim analysis.
pub const MAX_YAW_HISTORY: usize = 20;
/// Maximum number of client-tick inter-click gaps kept for click-entropy analysis.
pub const MAX_CLICK_TICK_GAPS: usize = 110;
/// Maximum number of right-click timestamps / tick gaps kept for RMB bridging analysis.
pub const MAX_RMB_CLICK_HISTORY: usize = 64;
/// Maximum number of recent `(client_tick, now_ms)` placement events retained for `FastPlace-Rate`.
pub const MAX_RECENT_PLACE_EVENTS: usize = 32;
/// Maximum number of transaction-tracked combat entities retained per viewer.
pub const MAX_TRACKED_COMBAT_ENTITIES: usize = 32;
/// Maximum number of unconfirmed in-flight wire position updates per tracked combat entity.
pub const MAX_ENTITY_IN_FLIGHT_UPDATES: usize = 24;

/// Categorizes the currently active item use for 1.8.9 AutoBlock vs Consumable distinction.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ItemUseKind {
    #[default]
    None,
    Consumable,
    SwordBlock,
    Bow,
    Shield,
}

/// Sent-but-unconfirmed wire entity position update `(tx_id, target_xyz, sent_ms, is_teleport)`.
pub type EntityInFlightUpdate = (i32, (f64, f64, f64), u64, bool);

/// Per-viewer transaction-tracked combat entity geometry (`1/32` wire targets + 3-tick vanilla lerp hull).
#[derive(Clone, Debug, PartialEq)]
pub struct TrackedCombatEntity {
    pub entity_id: i32,
    /// Last transaction-confirmed wire target `(fx/32, fy/32, fz/32)`.
    pub confirmed_pos: (f64, f64, f64),
    pub confirmed_at_ms: u64,
    /// `true` once at least one transaction pong has confirmed a wire position for this entity.
    ///
    /// Initialized to `false` in [`Self::new`] so unconfirmed combat-entry / Ender Pearl clutch
    /// updates fall back to lag-compensated history until transaction confirmation arrives.
    pub has_confirmed: bool,
    /// Bounding hull of valid client-rendered feet positions during 3-tick `EntityOtherPlayerMP` lerp.
    pub interp_min: (f64, f64, f64),
    pub interp_max: (f64, f64, f64),
    /// Remaining linear interpolation steps (`0..=3`).
    pub lerp_steps: u8,
    pub last_was_teleport: bool,
    /// Sent-but-unconfirmed wire updates `(tx_id, target_xyz, sent_ms, is_teleport)`.
    pub in_flight: VecDeque<EntityInFlightUpdate>,
    pub last_updated_ms: u64,
}

impl TrackedCombatEntity {
    /// Initializes a newly tracked combat entity at `pos` with `has_confirmed == false`.
    pub fn new(
        entity_id: i32,
        pos: (f64, f64, f64),
        now_ms: u64,
        is_teleport: bool,
    ) -> Self {
        Self {
            entity_id,
            confirmed_pos: pos,
            confirmed_at_ms: now_ms,
            has_confirmed: false,
            interp_min: pos,
            interp_max: pos,
            lerp_steps: 0,
            last_was_teleport: is_teleport,
            in_flight: VecDeque::with_capacity(4),
            last_updated_ms: now_ms,
        }
    }

    /// Initializes a tracked combat entity at `pos` already marked `has_confirmed == true`
    /// (for transaction-confirmed spawns and unit tests).
    pub fn new_confirmed(
        entity_id: i32,
        pos: (f64, f64, f64),
        now_ms: u64,
        is_teleport: bool,
    ) -> Self {
        let mut ent = Self::new(entity_id, pos, now_ms, is_teleport);
        ent.has_confirmed = true;
        ent
    }
}

/// Timestamped bounding-box snapshot for lag-compensated combat checks.
#[derive(Clone, Debug, PartialEq)]
pub struct AabbSample {
    pub timestamp_ms: u64,
    pub world: Arc<str>,
    pub location: Location,
    pub aabb: Aabb,
}

/// Pending server-sent knockback awaiting client movement verification.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingKnockback {
    pub vx: f64,
    pub vy: f64,
    pub vz: f64,
    pub expected_horiz: f64,
    pub sent_at_ms: u64,
    pub ticks_elapsed: u32,
    pub max_wait_ticks: u32,
    pub max_observed_dy: f64,
    pub max_observed_horiz_proj: f64,
    pub last_observed_tick: Option<u64>,
    pub vy_blocked_by_ceiling: bool,
    pub horiz_blocked_by_wall: bool,
    pub observed_jump_reset: bool,
    pub observed_hit_slowdown: bool,
    /// True for additive `Explosion` knockbacks (`0x27`), false for replacing `EntityVelocity`.
    pub is_explosion: bool,
}

/// Pending server-sent vertical velocity impulse (`EntityVelocity` replacing or `Explosion` additive)
/// consumed strictly once by the `Fly` / `Step` check when the corresponding vertical delta arrives.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingVerticalKb {
    pub vy: f64,
    pub is_additive: bool,
    pub remaining_ticks: u32,
}

/// Pending borderline `Scaffold` placement awaiting 1-tick post-look / post-movement confirmation
/// (absorbs `Action`-before-`Move/Look` packet ordering on 180° clutch / Telly bridge flicks).
#[derive(Clone, Debug, PartialEq)]
pub struct PendingScaffoldPlace {
    pub face_aabb: Aabb,
    pub face_center: (f64, f64, f64),
    pub block_center: (f64, f64, f64),
    pub normal: (i32, i32, i32),
    pub check_face_side: bool,
    pub min_face_side: f64,
    pub placed_at_ms: u64,
}

/// Pending borderline `KillAura` FOV attack awaiting 1-tick post-look confirmation
/// (absorbs `UseEntity`-before-`Move/Look` packet ordering on legitimate 180° PvP flick-hits).
#[derive(Clone, Debug, PartialEq)]
pub struct PendingAttackFov {
    pub target_aabbs: Vec<Aabb>,
    pub attacked_at_ms: u64,
    pub pre_attack_yaw: f32,
    pub pre_attack_pitch: f32,
    pub had_ray_miss: bool,
    pub had_fov_miss: bool,
}

/// Pending borderline `BedFucker` dig start awaiting 1-tick post-look confirmation
/// (absorbs `PlayerDigging`-before-`Move/Look` packet ordering on fast flicks into 1x1 peepholes).
#[derive(Clone, Debug, PartialEq)]
pub struct PendingBedBreak {
    pub bed_pos: BlockPos,
    pub dig_started_at_ms: u64,
    pub pre_yaw: f32,
    pub pre_pitch: f32,
    pub pre_eye_pos: (f64, f64, f64),
    pub detail: String,
    pub vl: f64,
}

/// Per-player state maintained by [`crate::AnticheatEngine`].
#[derive(Clone, Debug)]
pub struct PlayerCheckData {
    pub uuid: Uuid,
    pub name: String,
    pub world: Arc<str>,
    pub protocol_version: i32,
    pub gamemode: GameMode,
    pub location: Location,
    pub prev_location: Option<Location>,
    pub velocity: (f64, f64, f64),
    pub position_history: VecDeque<AabbSample>,
    pub pending_knockbacks: VecDeque<PendingKnockback>,
    pub ping_ms: u32,
    pub has_ping_sample: bool,
    /// Monotonic counter incremented on every KeepAlive ping sample (`on_player_ping`).
    pub ping_sample_seq: u64,
    /// Most recent `ping_sample_seq` already evaluated against `PingSpoof` so a single stale
    /// KeepAlive lag spike cannot fire repeated `PingSpoof` violations across burst transactions.
    pub last_ping_spoof_sample_seq: u64,
    pub air_ticks: u32,
    pub ground_ticks: u32,
    pub last_safe_ground: Location,
    pub digging_start_ms: Option<u64>,
    pub digging_target: Option<BlockPos>,
    pub digging_block_id: Option<u16>,
    pub dig_start_client_tick: Option<u64>,
    pub haste_at_dig_start: u8,
    pub mining_fatigue_at_dig_start: u8,
    pub dig_saw_airborne: bool,
    pub dig_saw_water: bool,
    /// Number of movement ticks observed airborne during the active dig (`START`..`FINISH`).
    pub dig_airborne_ticks: u32,
    /// Total movement ticks observed during the active dig (`START`..`FINISH`).
    pub dig_total_ticks: u32,
    pub dig_accum_progress: f64,
    pub dig_start_bed_los_clear: bool,
    pub dig_start_bed_pos: Option<BlockPos>,
    pub dig_start_bed_flagged: bool,
    pub blocks_broken_this_tick: u32,
    pub last_dig_tick: u64,
    pub blocks_broken_this_client_tick: u32,
    pub last_dig_client_tick: u64,
    pub last_dig_finish_ms: u64,
    pub recent_dig_finishes_ms: VecDeque<u64>,
    pub last_cancelled_dig: Option<(BlockPos, u64)>,
    pub last_cancelled_dig_finish: Option<(BlockPos, u64)>,
    pub last_ignored_dig_start: Option<(BlockPos, u64)>,
    pub click_timestamps_ms: VecDeque<u64>,
    pub click_history: VecDeque<(u64, u64)>,
    pub move_tick_timestamps_ms: VecDeque<u64>,
    pub timer_balance_ms: f64,
    pub blink_burst_buffer: f64,
    pub timer_pause_credit_ms: f64,
    pub timer_pause_credit_expires_ms: u64,
    /// Total burst shortfall (ms) covered by `timer_pause_credit_ms` during the current contiguous burst.
    pub timer_pause_burst_covered_ms: f64,
    /// Total uncredited burst shortfall (ms) accumulated after pause credit ran out in the current burst.
    pub timer_uncredited_burst_ms: f64,
    pub last_move_packet_ms: Option<u64>,
    pub last_client_tick_end_ms: u64,
    pub last_seen_now_ms: u64,
    pub last_was_dup_posrot: bool,
    pub last_dup_posrot_ms: Option<u64>,
    pub unconfirmed_dup_posrot_ms: Option<u64>,
    pub pending_dup_posrot_ms: Option<u64>,
    pub dup_posrot_count_this_tick: u8,
    /// Timestamp & timer balance delta of the most recently billed stationary 1.17+ `PosRot`,
    /// refunded if `UseItem` arrives immediately afterward (<= 25ms).
    pub last_dup_posrot_billed_ms: u64,
    pub last_dup_posrot_billed_delta: f64,
    pub dup_posrot_refund_credit: bool,
    /// Interval (`dt_ms`) between the two most recent movement packets (for WiFi-coalescing PostPacket guard).
    pub prev_move_packet_dt_ms: u64,
    /// Timestamp of the last movement packet carrying a new position (`has_position == true`).
    pub last_position_packet_ms: u64,
    pub last_right_click_ms: u64,
    pub last_timer_violation_tick: Option<u64>,
    pub client_tick_counter: u64,
    pub has_received_movement: bool,
    pub vl_map: [f64; CheckType::COUNT],
    pub exempt_ticks: u32,
    pub movement_exempt_ticks: u32,
    pub plugin_movement_exempt_ticks: u32,
    pub flight_revoke_grace_ticks: u32,
    pub flight_revoke_tx_pending: bool,
    pub pending_teleport: Option<Location>,
    pub pending_teleport_ticks: u32,
    pub pending_teleport_from_setback: bool,
    pub post_tp_zero_vy_pending: bool,
    pub exempt: bool,
    pub alerts_enabled: bool,
    pub allow_flying: bool,
    pub is_flying: bool,
    pub recent_cancelled_place: VecDeque<(BlockPos, u64)>,
    pub recent_cancelled_breaks: VecDeque<(BlockPos, u64)>,
    pub recent_toggled_blocks: VecDeque<(BlockPos, u64)>,
    /// Deferred `1.17–1.20.6` pre-`UseItem` airborne stationary `PosRot` `Fly (Hover)` finding
    /// `(ts_ms, detail_en, detail_zh, vl_weight)` held for 1 packet so `UseItem` within `25ms`
    /// cancels it cleanly without adding VL or firing a setback.
    pub deferred_dup_hover_fly: Option<(u64, String, String, f64)>,
    /// Set once a stationary airborne `1.17–1.20.6` `PosRot` defers `Fly (Hover)` and cleared
    /// only upon receiving a genuine non-stationary move (prevents repeated hover-spam abuse).
    pub deferred_hover_used_since_real_move: bool,

    // Additional physics/combat context
    pub sprinting: bool,
    pub last_sprinted_tick: u64,
    pub sneaking: bool,
    pub sneak_ticks: u32,
    pub prev_sneaking_changed_ms: u64,
    pub prev_horiz_speed: f64,
    pub prev_horiz_disp: f64,
    pub prev_supported_last: bool,
    pub was_just_landed: bool,
    pub air_ice_ticks: u8,
    pub prev_ceiling: bool,
    pub speed_amplifier: u8,
    pub jump_amplifier: u8,
    pub slowness_amplifier: u8,
    pub haste_amplifier: u8,
    pub mining_fatigue_amplifier: u8,
    pub levitation_amplifier: u8,
    pub slow_falling_amplifier: u8,
    pub speed_ticks: u32,
    pub jump_ticks: u32,
    pub slowness_ticks: u32,
    pub haste_ticks: u32,
    pub fatigue_ticks: u32,
    pub levitation_ticks: u32,
    pub slow_falling_ticks: u32,
    pub mining_fatigue_active_after_ms: u64,
    pub slowness_active_after_ms: u64,
    pub pending_speed_downgrade: Option<(u8, u32)>,
    pub pending_jump_downgrade: Option<(u8, u32)>,
    pub pending_haste_downgrade: Option<(u8, u32)>,
    /// Previous Speed amplifier retained during 1-RTT arrival/expiry dual-state transition windows.
    pub speed_amp_prev: u8,
    /// Client tick through which `{speed_amplifier, speed_amp_prev}` dual-state search stays active.
    pub speed_transition_until_tick: u64,
    /// Previous Slowness amplifier retained during 1-RTT arrival/expiry dual-state transition windows.
    pub slowness_amp_prev: u8,
    /// Client tick through which `{slowness_amplifier, slowness_amp_prev}` dual-state search stays active.
    pub slowness_transition_until_tick: u64,
    pub kb_grace_ticks: u32,
    pub kb_horiz_allowance: f64,
    pub kb_vy_allowance: f64,
    pub kb_envelope_wait_ticks: u32,
    pub kb_impulse_applied: bool,
    pub pending_vertical_kbs: VecDeque<PendingVerticalKb>,
    pub prev_tick_in_liquid: bool,
    pub prev_tick_liquid_vy: f64,
    pub prev_tick_fly_potion: bool,
    pub prev_tick_fly_potion_vy: f64,
    pub prev_tick_unloaded_chunk: bool,
    pub prev_tick_unloaded_vy: f64,
    pub prev_tick_edge_landed: bool,
    pub prev_was_high_speed_graze: bool,
    pub skipped_apex_dy: f64,
    pub skipped_apex_ticks: u8,
    pub ice_ticks: u32,
    pub slime_grace_ticks: u32,
    pub noground_ticks: u32,
    pub step_up_accum: f64,
    pub step_up_ticks: u32,
    pub last_step_up_ms: u64,
    pub attacks_this_client_tick: Vec<(EntityId, Aabb)>,
    pub same_tick_attack_count: u8,
    pub was_sprinting_on_attack: bool,
    pub last_attack_tick: u64,
    pub last_attack_ms: u64,
    pub last_attack_angles: Option<(f32, f32)>,
    pub prev_tick_angles: Option<(f32, f32, u64)>,
    pub last_vl_decay_tick: u64,
    pub timer_stall_grace_ticks: u32,
    pub last_timer_server_tick: u64,
    pub timer_packets_this_tick: u32,

    // Sensitivity buffers preventing single-tick jitter false positives
    pub fly_buffer: f64,
    pub speed_buffer: f64,
    pub nofall_buffer: f64,
    pub phase_buffer: f64,
    pub reach_buffer: f64,
    pub killaura_buffer: f64,
    pub killaura_fov_buffer: f64,
    pub last_killaura_fov_counted_tick: u64,
    pub killaura_wall_buffer: f64,
    pub killaura_multi_buffer: f64,
    pub autoclicker_buffer: f64,
    pub wall_cps_buffer: f64,
    pub last_autoclicker_vl_ms: u64,
    pub fastbreak_buffer: f64,
    pub scaffold_angle_buffer: f64,
    pub pending_scaffold_place: Option<PendingScaffoldPlace>,
    pub pending_scaffold_places: VecDeque<PendingScaffoldPlace>,
    pub pending_attack_fov: Option<PendingAttackFov>,
    pub pending_bed_break: Option<PendingBedBreak>,
    pub pre_setback_kinematics: Option<((f64, f64, f64), f64, f64)>,
    pub predicted_vy: f64,
    /// Consecutive airborne ticks spent relying on a recently cancelled ghost block (reset on real ground).
    pub ghost_air_ticks: u8,
    /// Upward movement ticks consumed atop cancelled ghost blocks since last real ground contact.
    pub ghost_up_ticks: u8,

    // Grim-style 3D movement prediction state
    pub pred_vx: f64,
    pub pred_vy: f64,
    pub pred_vz: f64,
    pub pred_initialized: bool,
    pub pred_prev_sprinting: bool,
    pub pred_was_on_ground: bool,
    pub pred_collided_horizontally: bool,
    pub pred_collided_ground: bool,
    pub pred_was_in_water: bool,
    pub pred_was_in_lava: bool,
    pub pred_was_in_web: bool,
    pub pred_was_in_ladder: bool,
    /// True if the previous grounded tick was supported by Ice / Packed Ice (1.20+ overhang drag).
    pub pred_was_on_ice: bool,
    /// Unclipped pre-collision `vy` from the tick the player impacted ground (for exact Bed/Slime bounce).
    pub last_pre_col_vy: f64,
    /// Set `true` in `check_attack` and consumed on the next movement tick (fixes pre-move attack tick off-by-one).
    pub pending_attack_slowdown: bool,
    /// Strict `KeepSprint` enforcement flag: set only when attacking a player while sprinting
    /// or with a Knockback-enchanted weapon (`kb_ench > 0`).
    pub must_attack_slow: bool,
    /// Set `true` when `apply_sneak_edge_clamp` clamps horizontal displacement on a sneak edge.
    pub pred_sneak_clamped: bool,
    /// Remaining ticks of 1.9+ nearby entity-collision push allowance (NPCs / crowded PvP).
    pub entity_push_hint_ticks: u8,
    /// True immediately after a `!has_position` movement packet due to vanilla's `< 0.03` position-skip optimization.
    pub pred_uncertainty_003: bool,
    pub prev_packet_had_no_position: bool,
    /// Previous tick's effective pose height (`1.8` / `1.65` / `1.5` / `0.6`) for `Phase` transitions.
    pub prev_pose_height: f64,
    /// Accumulated horizontal prediction residual buffer for micro-speed cheats (decoupled from vertical).
    pub pred_horiz_offset_buffer: f64,
    /// Accumulated vertical prediction residual buffer for micro-fly/glide cheats (decoupled from horizontal).
    pub pred_vert_offset_buffer: f64,
    /// Dedicated buffer for `Speed (AirStrafe)` (triggers at `>= 2.0`, drains `-1.0`, decays `-0.5`).
    pub air_strafe_buffer: f64,
    /// Strict AntiKB prediction residual buffer.
    pub velocity_pred_buffer: f64,
    /// Exact `on_ground != predicted_ground` buffer.
    pub ground_spoof_buffer: f64,
    pub omni_sprint_buffer: f64,
    pub noslow_buffer: f64,
    pub noslow_proto_buffer: f64,
    pub keepsprint_buffer: f64,

    // Action / item / inventory / packet-order state
    pub using_item: bool,
    pub using_item_since_ms: u64,
    /// Timestamp (ms) of the most recent item-use termination (both explicit release and consume/clear)
    /// for 1-RTT post-consume `EntityStatus(9)` `0.2x` grace.
    pub last_use_end_ms: u64,
    /// Grace deadline (ms) granted when player food crosses `20 -> 19` to prevent client-side
    /// `food == 20` right-click desync NoSlow storms.
    pub food_eat_grace_until_ms: u64,
    pub last_using_item_is_consumable: bool,
    pub last_held_slot: Option<i16>,
    pub dup_slot_buffer: f64,
    pub pending_server_slot_change: bool,
    pub last_swing_ms: u64,
    pub swing_since_last_attack: bool,
    pub no_swing_buffer: f64,
    pub open_window_id: Option<u8>,
    pub open_window_since_ms: u64,
    pub inv_move_buffer: f64,
    /// Client tick on which `inv_move_buffer` was last incremented (per-tick dedup).
    pub last_inv_move_client_tick: u64,
    pub last_movement_packet_ms: u64,
    pub saw_movement_this_tick: bool,
    pub post_packet_buffer: f64,
    pub pending_post_action_ms: Option<u64>,
    pub pending_post_action_tick: u64,
    /// Client tick on which `post_packet_buffer` was last incremented (per-tick dedup).
    pub last_post_counted_client_tick: u64,
    /// Last timestamp a `TransactionFreeze` violation was emitted (rate limit).
    pub last_tx_freeze_alert_ms: u64,
    /// Client tick of the most recent attack (for KeepSprint `0.6x` hit slowdown verification).
    pub last_attack_client_tick: u64,
    /// Track recent large rotation snap BEFORE an attack arrives (`PosLook` -> `UseEntity`).
    pub last_rot_snap_tick: u64,
    pub last_rot_snap_ms: u64,
    pub last_rot_snap_prev_yaw: f32,
    pub last_rot_snap_prev_pitch: f32,
    pub last_rot_snap_angle: f32,
    /// Track recent snap-to-target (`>= 25°`) for Silent-Aim snap-and-snap-back detection.
    pub recent_attack_snap_tick: u64,
    pub recent_attack_snap_prev_yaw: f32,
    pub recent_attack_snap_prev_pitch: f32,
    pub recent_attack_snap_angle: f32,
    /// Pre-combat camera heading stored when a `>= 35°` snap enters combat, catching
    /// continuous Silent-Aim exit snap-back (`SilentExitSnap`) after multi-tick fights.
    pub combat_entry_snap: Option<(f32, f32, u64, u64)>,
    /// Multi-tick smooth Silent-Aim V-return tracking:
    /// `(anchor_yaw, anchor_pitch, atk_yaw, atk_pitch, swing_in_deg, atk_tick, victim_entity_id)`.
    pub pending_v_return: Option<(f32, f32, f32, f32, f32, u64, EntityId)>,
    /// Fixed 8-slot ring buffer of recent `(yaw, pitch, client_tick)` samples (zero alloc).
    pub recent_rotations: [(f32, f32, u64); 8],
    pub recent_rotations_head: u8,
    pub recent_rotations_len: u8,
    /// Buffers for Silent-Aim / SwitchAura / Aim-Lock / AutoBlock / SilentStrafe detectors.
    pub snap_back_buffer: f64,
    pub post_look_desync_buffer: f64,
    pub silent_v_return_buffer: f64,
    pub last_v_return_ms: u64,
    pub last_v_return_entity: Option<EntityId>,
    pub aim_lock_buffer: f64,
    pub aim_lock_total_angle: f64,
    pub prev_victim_bearing_yaw: Option<f64>,
    pub prev_victim_pos: Option<(EntityId, f64, f64, f64)>,
    pub snap_stop_armed: bool,
    pub snap_stop_buffer: f64,
    pub last_switch_target: Option<(EntityId, Aabb, u64, u64)>,
    pub switch_aura_buffer: f64,
    pub autoblock_buffer: f64,
    pub inv_attack_buffer: f64,
    pub silent_strafe_buffer: f64,
    /// Timestamp of the last `KillAura` VL emission (prevents clean-hit decay from wiping rotation VLs).
    pub last_killaura_vl_ms: u64,
    /// Suppresses outgoing attacks until `now_ms >= killaura_suppress_until_ms` when a movement/rotation
    /// `KillAura` subcheck reaches `setback_vl` (avoids rubberbanding movement into `pending_teleport`).
    pub killaura_suppress_until_ms: u64,

    // Rotation GCD & aim analysis state
    pub prev_delta_yaw: f32,
    pub prev_delta_pitch: f32,
    pub estimated_gcd: f64,
    pub aim_pitch_samples: VecDeque<f64>,
    pub fitted_mouse_q: Option<f64>,
    pub bad_gcd_buffer: f64,
    pub constant_aim_buffer: f64,
    pub snap_aim_buffer: f64,
    /// Bounded sliding window (max [`MAX_YAW_HISTORY`] = 20) of `(delta_yaw, delta_pitch)` samples.
    pub yaw_history: VecDeque<(f32, f32)>,

    // Click entropy & autoclicker state
    /// Client-tick gaps between consecutive clicks (bounded to [`MAX_CLICK_TICK_GAPS`] = 110),
    /// immune to wall-clock jitter and high ping.
    pub click_tick_gaps: VecDeque<u16>,
    pub last_click_client_tick: Option<u64>,
    pub click_consistency_buffer: f64,

    // Grim-style transaction synchronization state
    pub tx_tracker: crate::transaction::TransactionTracker,
    /// Transaction-confirmed knockbacks with exact client-side arrival windows.
    pub confirmed_kbs: VecDeque<PendingKnockback>,
    /// Recently consumed unconfirmed knockbacks (`(vx, vy, vz, now_ms)`, max 8) so a
    /// subsequent `TransactionPong` for the same velocity does not re-queue a duplicate
    /// into `confirmed_kbs`.
    pub recently_consumed_kbs: VecDeque<(f64, f64, f64, u64)>,
    /// Recently expired knockbacks retained for 4 movement ticks `(kb, remaining_ticks)` (max 8)
    /// so late KB arrival never cascades into false `Fly` + `Speed` violations.
    pub recently_expired_kbs: VecDeque<(PendingKnockback, u8)>,

    // Transaction / FairReach / Freeze / Lazy Decay
    pub last_decayed_tick: u64,
    /// `true` when any VL or sensitivity buffer is non-zero (O(1) clean-player skip in `catch_up_decay_slow`).
    pub has_active_decay_state: bool,
    pub pending_teleport_tx_confirmed: bool,
    pub tx_freeze_move_ticks: u32,
    pub last_tx_freeze_soft_alert_ms: u64,
    /// Timestamp (ms) of the most recent valid KeepAlive reply (cross-check for downstream TCP RTO
    /// vs selective `TransactionFreeze`).
    pub last_keepalive_pong_ms: u64,
    /// Bounded to [`MAX_TRACKED_COMBAT_ENTITIES`] (`32`); cleared on world change/respawn.
    pub tracked_entities: Vec<TrackedCombatEntity>,
    pub backtrack_buffer: f64,

    // Velocity / KeepSprint / 0.6x Rule
    pub attack_kb_enchant_level: u8,

    // Raycast per-tick dedup
    /// Tuple `(client_tick, target_id, cached_ms, sneaking, occluded)`.
    pub last_wall_occ_check: Option<(u64, EntityId, u64, bool, bool)>,
    /// Tuple `(client_tick, cached_ms, sneaking, pos, status)` — caches `FullySealed` ONLY.
    pub last_bed_occ_check: Option<(u64, u64, bool, BlockPos, u8)>,

    // AutoBlock 3-Tier (1.8.9 1-2 tick cadence)
    pub last_use_start_tick: u64,
    pub last_use_release_tick: u64,
    pub last_use_release_ms: u64,
    pub last_use_kind: ItemUseKind,
    pub last_use_hold_ticks: u16,
    pub autoblock_same_tick_buf: f64,
    /// Bounded to 12 entries: `(hold_ticks, rel_to_atk_ticks, reblock_same_tick)`.
    pub autoblock_cycle_gaps: VecDeque<(u16, u16, bool)>,
    pub autoblock_cadence_buf: f64,
    pub last_attack_for_reblock_tick: u64,

    // Aim / Cinematic / Bridging Rotation / Local ML Aim
    pub cinematic_pre_combat_ticks: u16,
    pub aim_track_buffer: f64,
    pub aim_reversal_buffer: f64,
    pub prev_target_dyaw: f32,
    pub prev_target_dyaw_tick: u64,
    /// Signed world-space victim lateral velocity (blocks/tick) for `Aim-Reversal`.
    pub prev_victim_world_lat_vel: f64,
    /// Client tick when [`Self::prev_victim_world_lat_vel`] was recorded.
    pub prev_victim_lat_vel_tick: u64,
    pub last_bridge_place_ms: u64,
    pub last_bridge_place_tick: u64,
    pub recent_bridge_places: u8,
    pub scaffold_rot_gcd_buffer: f64,
    /// Armed bridging snap-back `(prev_yaw, prev_pitch, eff_tick)`.
    pub scaffold_snapback_arm: Option<(f32, f32, u64)>,
    pub scaffold_snapback_buffer: f64,
    pub aim_ml_ring: crate::aim_ml::AimWindowRing,

    // AutoClicker Long-Window + RMB Bridging
    pub total_click_count: u64,
    pub last_stat_eval_clicks: u64,
    pub autoclicker_stat_buffer: f64,
    pub autoclicker_dup_buffer: f64,
    pub autoclicker_doubleclick_buffer: f64,
    /// Bounded to [`MAX_RMB_CLICK_HISTORY`].
    pub rmb_click_timestamps_ms: VecDeque<u64>,
    /// Bounded to [`MAX_RMB_CLICK_HISTORY`].
    pub rmb_click_tick_gaps: VecDeque<u16>,
    pub last_rmb_click_tick: u64,
    pub rmb_autoclicker_buffer: f64,

    // World (BedWars Defense Shell + FastPlace + Tower + SafeWalk/Eagle)
    pub dig_start_defense_pos: Option<BlockPos>,
    pub dig_start_defense_los_clear: bool,
    pub dig_start_defense_flagged: bool,
    pub places_this_client_tick: u8,
    pub last_place_client_tick: u64,
    /// Client tick on which `fastplace_buffer` was last incremented (per-tick dedup).
    pub last_fastplace_counted_tick: u64,
    /// Bounded to [`MAX_RECENT_PLACE_EVENTS`] (`32`) recent `(client_tick, now_ms)` placement
    /// events for wall-clock-verified `FastPlace-Rate`.
    pub recent_place_events: VecDeque<(u64, u64)>,
    pub fastplace_buffer: f64,
    pub tower_last_pos: Option<BlockPos>,
    pub tower_streak: u8,
    pub tower_start_tick: u64,
    pub tower_start_ms: u64,
    /// Player Y coordinate at the start of the current tower streak.
    pub tower_start_y: f64,
    pub tower_buffer: f64,
    pub last_sneak_start_tick: u64,
    /// Bounded to 16 `(pre_place_sneak_ticks, post_place_unsneak_ticks)` samples.
    pub eagle_samples: VecDeque<(u8, u8)>,
    pub eagle_buffer: f64,
    pub safewalk_edge_streak: u8,
    pub safewalk_buffer: f64,

    // NoSlow Short-Window Cycle
    pub noslow_cycle_buffer: f64,
    pub use_pulse_kept_sprint: bool,
    pub use_pulse_move_ticks: u16,
    pub use_pulse_max_horiz: f64,
}

impl PlayerCheckData {
    /// Initializes fresh tracking state for a joining player.
    pub fn new(
        uuid: Uuid,
        name: String,
        world: String,
        location: Location,
        gamemode: GameMode,
    ) -> Self {
        let world: Arc<str> = Arc::from(world);
        let mut position_history = VecDeque::with_capacity(32);
        position_history.push_back(AabbSample {
            timestamp_ms: 0,
            world: Arc::clone(&world),
            location,
            aabb: Aabb::from_player_location(&location),
        });
        let allow_flying = matches!(gamemode, GameMode::Creative | GameMode::Spectator);

        Self {
            uuid,
            name,
            world,
            protocol_version: 47,
            gamemode,
            location,
            prev_location: None,
            velocity: (0.0, 0.0, 0.0),
            position_history,
            pending_knockbacks: VecDeque::new(),
            ping_ms: 0,
            has_ping_sample: false,
            ping_sample_seq: 0,
            last_ping_spoof_sample_seq: 0,
            air_ticks: 0,
            ground_ticks: 0,
            last_safe_ground: location,
            digging_start_ms: None,
            digging_target: None,
            digging_block_id: None,
            dig_start_client_tick: None,
            haste_at_dig_start: 0,
            mining_fatigue_at_dig_start: 0,
            dig_saw_airborne: false,
            dig_saw_water: false,
            dig_airborne_ticks: 0,
            dig_total_ticks: 0,
            dig_accum_progress: 0.0,
            dig_start_bed_los_clear: false,
            dig_start_bed_pos: None,
            dig_start_bed_flagged: false,
            blocks_broken_this_tick: 0,
            last_dig_tick: 0,
            blocks_broken_this_client_tick: 0,
            last_dig_client_tick: 0,
            last_dig_finish_ms: 0,
            recent_dig_finishes_ms: VecDeque::with_capacity(16),
            last_cancelled_dig: None,
            last_cancelled_dig_finish: None,
            last_ignored_dig_start: None,
            click_timestamps_ms: VecDeque::with_capacity(MAX_CLICK_HISTORY),
            click_history: VecDeque::with_capacity(MAX_CLICK_HISTORY),
            move_tick_timestamps_ms: VecDeque::with_capacity(22),
            timer_balance_ms: -150.0,
            blink_burst_buffer: 0.0,
            timer_pause_credit_ms: 0.0,
            timer_pause_credit_expires_ms: 0,
            timer_pause_burst_covered_ms: 0.0,
            timer_uncredited_burst_ms: 0.0,
            last_move_packet_ms: None,
            last_client_tick_end_ms: 0,
            last_seen_now_ms: 0,
            last_was_dup_posrot: false,
            last_dup_posrot_ms: None,
            unconfirmed_dup_posrot_ms: None,
            pending_dup_posrot_ms: None,
            dup_posrot_count_this_tick: 0,
            last_dup_posrot_billed_ms: 0,
            last_dup_posrot_billed_delta: 0.0,
            dup_posrot_refund_credit: false,
            prev_move_packet_dt_ms: 50,
            last_position_packet_ms: 0,
            last_right_click_ms: 0,
            last_timer_violation_tick: None,
            client_tick_counter: 0,
            has_received_movement: false,
            vl_map: [0.0; CheckType::COUNT],
            exempt_ticks: 5,
            movement_exempt_ticks: 0,
            plugin_movement_exempt_ticks: 0,
            flight_revoke_grace_ticks: 0,
            flight_revoke_tx_pending: false,
            pending_teleport: None,
            pending_teleport_ticks: 0,
            pending_teleport_from_setback: false,
            post_tp_zero_vy_pending: false,
            exempt: false,
            alerts_enabled: false,
            allow_flying,
            is_flying: false,
            recent_cancelled_place: VecDeque::with_capacity(16),
            recent_cancelled_breaks: VecDeque::with_capacity(16),
            recent_toggled_blocks: VecDeque::with_capacity(16),
            deferred_dup_hover_fly: None,
            deferred_hover_used_since_real_move: false,
            sprinting: false,
            last_sprinted_tick: 0,
            sneaking: false,
            sneak_ticks: 0,
            prev_sneaking_changed_ms: 0,
            prev_horiz_speed: 0.0,
            prev_horiz_disp: 0.0,
            prev_supported_last: false,
            was_just_landed: false,
            air_ice_ticks: 0,
            prev_ceiling: false,
            speed_amplifier: 0,
            jump_amplifier: 0,
            slowness_amplifier: 0,
            haste_amplifier: 0,
            mining_fatigue_amplifier: 0,
            levitation_amplifier: 0,
            slow_falling_amplifier: 0,
            speed_ticks: 0,
            jump_ticks: 0,
            slowness_ticks: 0,
            haste_ticks: 0,
            fatigue_ticks: 0,
            levitation_ticks: 0,
            slow_falling_ticks: 0,
            mining_fatigue_active_after_ms: 0,
            slowness_active_after_ms: 0,
            pending_speed_downgrade: None,
            pending_jump_downgrade: None,
            pending_haste_downgrade: None,
            speed_amp_prev: 0,
            speed_transition_until_tick: 0,
            slowness_amp_prev: 0,
            slowness_transition_until_tick: 0,
            kb_grace_ticks: 0,
            kb_horiz_allowance: 0.0,
            kb_vy_allowance: 0.0,
            kb_envelope_wait_ticks: 0,
            kb_impulse_applied: false,
            pending_vertical_kbs: VecDeque::with_capacity(6),
            prev_tick_in_liquid: false,
            prev_tick_liquid_vy: 0.0,
            prev_tick_fly_potion: false,
            prev_tick_fly_potion_vy: 0.0,
            prev_tick_unloaded_chunk: false,
            prev_tick_unloaded_vy: 0.0,
            prev_tick_edge_landed: false,
            prev_was_high_speed_graze: false,
            skipped_apex_dy: 0.0,
            skipped_apex_ticks: 0,
            ice_ticks: 0,
            slime_grace_ticks: 0,
            noground_ticks: 0,
            step_up_accum: 0.0,
            step_up_ticks: 0,
            last_step_up_ms: 0,
            attacks_this_client_tick: Vec::new(),
            same_tick_attack_count: 0,
            was_sprinting_on_attack: false,
            last_attack_tick: 0,
            last_attack_ms: 0,
            last_attack_angles: None,
            prev_tick_angles: None,
            last_vl_decay_tick: 0,
            timer_stall_grace_ticks: 0,
            last_timer_server_tick: 0,
            timer_packets_this_tick: 0,
            fly_buffer: 0.0,
            speed_buffer: 0.0,
            nofall_buffer: 0.0,
            phase_buffer: 0.0,
            reach_buffer: 0.0,
            killaura_buffer: 0.0,
            killaura_fov_buffer: 0.0,
            last_killaura_fov_counted_tick: u64::MAX,
            killaura_wall_buffer: 0.0,
            killaura_multi_buffer: 0.0,
            autoclicker_buffer: 0.0,
            wall_cps_buffer: 0.0,
            last_autoclicker_vl_ms: 0,
            fastbreak_buffer: 0.0,
            scaffold_angle_buffer: 0.0,
            pending_scaffold_place: None,
            pending_scaffold_places: VecDeque::with_capacity(4),
            pending_attack_fov: None,
            pending_bed_break: None,
            pre_setback_kinematics: None,
            predicted_vy: 0.0,
            ghost_air_ticks: 0,
            ghost_up_ticks: 0,
            pred_vx: 0.0,
            pred_vy: 0.0,
            pred_vz: 0.0,
            pred_initialized: false,
            pred_prev_sprinting: false,
            pred_was_on_ground: location.on_ground,
            pred_collided_horizontally: false,
            pred_collided_ground: location.on_ground,
            pred_was_in_water: false,
            pred_was_in_lava: false,
            pred_was_in_web: false,
            pred_was_in_ladder: false,
            pred_was_on_ice: false,
            last_pre_col_vy: 0.0,
            pending_attack_slowdown: false,
            must_attack_slow: false,
            pred_sneak_clamped: false,
            entity_push_hint_ticks: 0,
            pred_uncertainty_003: false,
            prev_packet_had_no_position: false,
            prev_pose_height: crate::aabb::PLAYER_HEIGHT,
            pred_horiz_offset_buffer: 0.0,
            pred_vert_offset_buffer: 0.0,
            air_strafe_buffer: 0.0,
            velocity_pred_buffer: 0.0,
            ground_spoof_buffer: 0.0,
            omni_sprint_buffer: 0.0,
            noslow_buffer: 0.0,
            noslow_proto_buffer: 0.0,
            keepsprint_buffer: 0.0,
            using_item: false,
            using_item_since_ms: 0,
            last_use_end_ms: 0,
            food_eat_grace_until_ms: 0,
            last_using_item_is_consumable: false,
            last_held_slot: None,
            dup_slot_buffer: 0.0,
            pending_server_slot_change: false,
            last_swing_ms: 0,
            swing_since_last_attack: false,
            no_swing_buffer: 0.0,
            open_window_id: None,
            open_window_since_ms: 0,
            inv_move_buffer: 0.0,
            last_inv_move_client_tick: 0,
            last_movement_packet_ms: 0,
            saw_movement_this_tick: false,
            post_packet_buffer: 0.0,
            pending_post_action_ms: None,
            pending_post_action_tick: 0,
            last_post_counted_client_tick: 0,
            last_tx_freeze_alert_ms: 0,
            last_attack_client_tick: 0,
            last_rot_snap_tick: 0,
            last_rot_snap_ms: 0,
            last_rot_snap_prev_yaw: 0.0,
            last_rot_snap_prev_pitch: 0.0,
            last_rot_snap_angle: 0.0,
            recent_attack_snap_tick: 0,
            recent_attack_snap_prev_yaw: 0.0,
            recent_attack_snap_prev_pitch: 0.0,
            recent_attack_snap_angle: 0.0,
            combat_entry_snap: None,
            pending_v_return: None,
            recent_rotations: [(0.0, 0.0, 0); 8],
            recent_rotations_head: 0,
            recent_rotations_len: 0,
            snap_back_buffer: 0.0,
            post_look_desync_buffer: 0.0,
            silent_v_return_buffer: 0.0,
            last_v_return_ms: 0,
            last_v_return_entity: None,
            aim_lock_buffer: 0.0,
            aim_lock_total_angle: 0.0,
            prev_victim_bearing_yaw: None,
            prev_victim_pos: None,
            snap_stop_armed: false,
            snap_stop_buffer: 0.0,
            last_switch_target: None,
            switch_aura_buffer: 0.0,
            autoblock_buffer: 0.0,
            inv_attack_buffer: 0.0,
            silent_strafe_buffer: 0.0,
            last_killaura_vl_ms: 0,
            killaura_suppress_until_ms: 0,
            prev_delta_yaw: 0.0,
            prev_delta_pitch: 0.0,
            estimated_gcd: 0.0,
            aim_pitch_samples: VecDeque::with_capacity(24),
            fitted_mouse_q: None,
            bad_gcd_buffer: 0.0,
            constant_aim_buffer: 0.0,
            snap_aim_buffer: 0.0,
            yaw_history: VecDeque::with_capacity(MAX_YAW_HISTORY),
            click_tick_gaps: VecDeque::with_capacity(MAX_CLICK_TICK_GAPS),
            last_click_client_tick: None,
            click_consistency_buffer: 0.0,
            tx_tracker: crate::transaction::TransactionTracker::new(),
            confirmed_kbs: VecDeque::with_capacity(8),
            recently_consumed_kbs: VecDeque::with_capacity(8),
            recently_expired_kbs: VecDeque::with_capacity(8),
            last_decayed_tick: 0,
            has_active_decay_state: false,
            pending_teleport_tx_confirmed: false,
            tx_freeze_move_ticks: 0,
            last_tx_freeze_soft_alert_ms: 0,
            last_keepalive_pong_ms: 0,
            tracked_entities: Vec::new(),
            backtrack_buffer: 0.0,
            attack_kb_enchant_level: 0,
            last_wall_occ_check: None,
            last_bed_occ_check: None,
            last_use_start_tick: 0,
            last_use_release_tick: 0,
            last_use_release_ms: 0,
            last_use_kind: ItemUseKind::None,
            last_use_hold_ticks: 0,
            autoblock_same_tick_buf: 0.0,
            autoblock_cycle_gaps: VecDeque::with_capacity(12),
            autoblock_cadence_buf: 0.0,
            last_attack_for_reblock_tick: 0,
            cinematic_pre_combat_ticks: 0,
            aim_track_buffer: 0.0,
            aim_reversal_buffer: 0.0,
            prev_target_dyaw: 0.0,
            prev_target_dyaw_tick: 0,
            prev_victim_world_lat_vel: 0.0,
            prev_victim_lat_vel_tick: 0,
            last_bridge_place_ms: 0,
            last_bridge_place_tick: 0,
            recent_bridge_places: 0,
            scaffold_rot_gcd_buffer: 0.0,
            scaffold_snapback_arm: None,
            scaffold_snapback_buffer: 0.0,
            aim_ml_ring: crate::aim_ml::AimWindowRing::new(),
            total_click_count: 0,
            last_stat_eval_clicks: 0,
            autoclicker_stat_buffer: 0.0,
            autoclicker_dup_buffer: 0.0,
            autoclicker_doubleclick_buffer: 0.0,
            rmb_click_timestamps_ms: VecDeque::with_capacity(MAX_RMB_CLICK_HISTORY),
            rmb_click_tick_gaps: VecDeque::with_capacity(MAX_RMB_CLICK_HISTORY),
            last_rmb_click_tick: 0,
            rmb_autoclicker_buffer: 0.0,
            dig_start_defense_pos: None,
            dig_start_defense_los_clear: false,
            dig_start_defense_flagged: false,
            places_this_client_tick: 0,
            last_place_client_tick: 0,
            last_fastplace_counted_tick: 0,
            recent_place_events: VecDeque::with_capacity(MAX_RECENT_PLACE_EVENTS),
            fastplace_buffer: 0.0,
            tower_last_pos: None,
            tower_streak: 0,
            tower_start_tick: 0,
            tower_start_ms: 0,
            tower_start_y: 0.0,
            tower_buffer: 0.0,
            last_sneak_start_tick: 0,
            eagle_samples: VecDeque::with_capacity(16),
            eagle_buffer: 0.0,
            safewalk_edge_streak: 0,
            safewalk_buffer: 0.0,
            noslow_cycle_buffer: 0.0,
            use_pulse_kept_sprint: false,
            use_pulse_move_ticks: 0,
            use_pulse_max_horiz: 0.0,
        }
    }

    /// Returns the current VL for `check`.
    #[inline]
    pub fn vl(&self, check: CheckType) -> f64 {
        self.vl_map[check.index()]
    }

    /// Materializes a [`HashMap`] snapshot of all non-zero VLs (for admin commands/API callers).
    pub fn vl_map_snapshot(&self) -> HashMap<CheckType, f64> {
        let mut out = HashMap::new();
        for check in CheckType::ALL {
            let v = self.vl_map[check.index()];
            if v > 0.0 {
                out.insert(check, v);
            }
        }
        out
    }

    /// Zeroes all violation levels for this player.
    #[inline]
    pub fn clear_vl(&mut self) {
        self.vl_map = [0.0; CheckType::COUNT];
    }

    /// Appends a timestamped AABB snapshot and evicts entries older than `1000ms`.
    pub fn push_position_sample(&mut self, world: &str, location: Location, now_ms: u64) {
        self.push_position_sample_with_window(world, location, now_ms, POSITION_HISTORY_WINDOW_MS);
    }

    /// Appends a timestamped AABB snapshot and evicts entries older than `max(1000ms, window_ms)`.
    ///
    /// Coalesces consecutive identical `(world, x, y, z)` samples in-place and caps total retained
    /// samples at [`MAX_POSITION_HISTORY`] to prevent packet floods from blowing up lag-compensated
    /// combat checks.
    pub fn push_position_sample_with_window(
        &mut self,
        world: &str,
        location: Location,
        now_ms: u64,
        window_ms: u64,
    ) {
        let coalesced = if let Some(last) = self.position_history.back_mut() {
            if last.world.as_ref() == world
                && now_ms >= last.timestamp_ms
                && (last.location.x - location.x).abs() < 1e-9
                && (last.location.y - location.y).abs() < 1e-9
                && (last.location.z - location.z).abs() < 1e-9
            {
                last.timestamp_ms = now_ms;
                last.location = location;
                true
            } else {
                false
            }
        } else {
            false
        };

        if !coalesced {
            let world_arc = if self.world.as_ref() == world {
                Arc::clone(&self.world)
            } else {
                Arc::<str>::from(world)
            };
            self.position_history.push_back(AabbSample {
                timestamp_ms: now_ms,
                world: world_arc,
                location,
                aabb: Aabb::from_player_location(&location),
            });
        }

        let retention = POSITION_HISTORY_WINDOW_MS.max(window_ms);
        let cutoff = now_ms.saturating_sub(retention);
        while self.position_history.len() > 1 {
            if let Some(front) = self.position_history.front() {
                if front.timestamp_ms < cutoff {
                    self.position_history.pop_front();
                    continue;
                }
            }
            break;
        }
        while self.position_history.len() > MAX_POSITION_HISTORY {
            self.position_history.pop_front();
        }
    }

    /// Returns all AABB snapshots within `[now_ms - window_ms ..= now_ms]` in `world`
    /// plus the immediately preceding sample before `min_ts` (bounded to `window_ms + 250ms`)
    /// in the same `world`, with sub-step interpolation between nearby consecutive samples
    /// (skipping teleports with `dist_sq > 64.0`), falling back to the player's current AABB
    /// if none match in `world`.
    pub fn aabbs_in_window(&self, world: Option<&str>, now_ms: u64, window_ms: u64) -> Vec<Aabb> {
        let min_ts = now_ms.saturating_sub(window_ms);
        let prev_before_cutoff = now_ms.saturating_sub(window_ms.saturating_add(250));
        let prev_before = self.position_history.iter().rev().find(|s| {
            s.timestamp_ms < min_ts
                && s.timestamp_ms >= prev_before_cutoff
                && world.map(|w| s.world.as_ref() == w).unwrap_or(true)
        });
        let mut matched: Vec<&AabbSample> = Vec::with_capacity(self.position_history.len());
        if let Some(prev) = prev_before {
            matched.push(prev);
        }
        matched.extend(self.position_history.iter().filter(|s| {
            s.timestamp_ms >= min_ts && world.map(|w| s.world.as_ref() == w).unwrap_or(true)
        }));

        let mut out = Vec::with_capacity(matched.len());
        for (idx, sample) in matched.iter().enumerate() {
            if idx > 0 {
                let prev = matched[idx - 1];
                if prev.world == sample.world {
                    let dist_sq = prev.location.distance_squared(&sample.location);
                    if dist_sq > 0.16 && dist_sq <= 64.0 {
                        let steps = ((dist_sq.sqrt() / 0.4).ceil() as usize).clamp(2, 8);
                        for step in 1..steps {
                            let t = (step as f64) / (steps as f64);
                            let interp = Location::new(
                                prev.location.x + (sample.location.x - prev.location.x) * t,
                                prev.location.y + (sample.location.y - prev.location.y) * t,
                                prev.location.z + (sample.location.z - prev.location.z) * t,
                                sample.location.yaw,
                                sample.location.pitch,
                                sample.location.on_ground,
                            );
                            out.push(Aabb::from_player_location(&interp));
                        }
                    }
                }
            }
            out.push(sample.aabb);
        }

        if out.is_empty() && world.map(|w| self.world.as_ref() == w).unwrap_or(true) {
            out.push(Aabb::from_player_location(&self.location));
        }
        out
    }

    /// Appends a `(delta_yaw, delta_pitch)` sample to `yaw_history`, keeping at most
    /// [`MAX_YAW_HISTORY`] recent samples.
    #[inline]
    pub fn push_yaw_sample(&mut self, delta_yaw: f32, delta_pitch: f32) {
        while self.yaw_history.len() >= MAX_YAW_HISTORY {
            self.yaw_history.pop_front();
        }
        self.yaw_history.push_back((delta_yaw, delta_pitch));
    }

    /// Pushes `(yaw, pitch, client_tick)` into the fixed 8-slot zero-allocation ring buffer.
    #[inline]
    pub fn push_recent_rotation(&mut self, yaw: f32, pitch: f32, tick: u64) {
        let idx = usize::from(self.recent_rotations_head);
        self.recent_rotations[idx] = (yaw, pitch, tick);
        self.recent_rotations_head = ((idx + 1) & 7) as u8;
        if self.recent_rotations_len < 8 {
            self.recent_rotations_len += 1;
        }
    }

    /// Records a click at `client_tick` and appends the inter-click tick gap to
    /// `click_tick_gaps`, keeping at most [`MAX_CLICK_TICK_GAPS`] recent gaps.
    #[inline]
    pub fn push_click_tick_gap(&mut self, client_tick: u64) {
        if let Some(prev_tick) = self.last_click_client_tick {
            let gap = client_tick.saturating_sub(prev_tick).min(u16::MAX as u64) as u16;
            while self.click_tick_gaps.len() >= MAX_CLICK_TICK_GAPS {
                self.click_tick_gaps.pop_front();
            }
            self.click_tick_gaps.push_back(gap);
        }
        self.last_click_client_tick = Some(client_tick);
    }

    /// Clears transient movement/combat/digging buffers after a server teleport, setback, or respawn.
    pub fn reset_on_teleport(&mut self, world: &str, location: Location) {
        let world_changed = self.world.as_ref() != world;
        if world_changed {
            self.world = Arc::<str>::from(world);
            // Clear lag-compensation history on cross-world transitions so attacks from the old
            // world cannot match stale AABBs; same-world teleports/setbacks retain 1-RTT samples
            // (aabbs_in_window filters by world and skips interpolation when dist_sq > 64.0).
            self.position_history.clear();
            self.tx_tracker.clear_on_world_or_respawn();
            self.flight_revoke_tx_pending = false;
            self.open_window_id = None;
            self.open_window_since_ms = 0;
            self.last_held_slot = None;
            self.pending_server_slot_change = false;
            self.tracked_entities.clear();
            self.aim_ml_ring.reset();
            // Cross-world transfer (`Respawn`) instantiates a fresh client `EntityPlayerSP`/`LocalPlayer`,
            // clearing sneaking and sprinting state.
            self.sneaking = false;
            self.sneak_ticks = 0;
            self.sprinting = false;
            self.last_sprinted_tick = 0;
        } else {
            // Same-world teleport/setback cancels any pre-teleport velocity on the client;
            // neutralize in-flight Velocity tx events without breaking tx ID ordering or RTT.
            self.tx_tracker.invalidate_pending_velocities();
            self.aim_ml_ring.mark_truncation();
        }
        self.prev_location = Some(location);
        self.location = location;
        self.velocity = (0.0, 0.0, 0.0);
        self.air_ticks = 0;
        self.ground_ticks = 0;
        self.last_safe_ground = location;
        self.digging_start_ms = None;
        self.digging_target = None;
        self.digging_block_id = None;
        self.dig_start_client_tick = None;
        self.haste_at_dig_start = 0;
        self.mining_fatigue_at_dig_start = 0;
        self.dig_saw_airborne = false;
        self.dig_saw_water = false;
        self.dig_airborne_ticks = 0;
        self.dig_total_ticks = 0;
        self.dig_accum_progress = 0.0;
        self.dig_start_bed_los_clear = false;
        self.dig_start_bed_pos = None;
        self.dig_start_bed_flagged = false;
        self.last_cancelled_dig = None;
        self.last_cancelled_dig_finish = None;
        self.last_ignored_dig_start = None;
        self.recent_dig_finishes_ms.clear();
        self.movement_exempt_ticks = self.movement_exempt_ticks.max(10);
        self.pending_teleport = Some(location);
        self.pending_teleport_ticks = 10;
        self.pending_teleport_from_setback = false;
        self.post_tp_zero_vy_pending = true;
        self.deferred_dup_hover_fly = None;
        self.deferred_hover_used_since_real_move = false;
        self.fly_buffer = 0.0;
        self.speed_buffer = 0.0;
        self.nofall_buffer = 0.0;
        self.phase_buffer = 0.0;
        self.timer_balance_ms = self.timer_balance_ms.min(-150.0);
        self.blink_burst_buffer = 0.0;
        self.timer_pause_burst_covered_ms = 0.0;
        self.timer_uncredited_burst_ms = 0.0;
        self.last_client_tick_end_ms = 0;
        self.last_was_dup_posrot = false;
        self.last_dup_posrot_ms = None;
        self.unconfirmed_dup_posrot_ms = None;
        self.pending_dup_posrot_ms = None;
        self.dup_posrot_count_this_tick = 0;
        self.predicted_vy = 0.0;
        self.prev_horiz_speed = 0.0;
        self.prev_horiz_disp = 0.0;
        self.last_sprinted_tick = 0;
        self.prev_supported_last = false;
        self.was_just_landed = false;
        self.air_ice_ticks = 0;
        self.prev_ceiling = false;
        self.recent_cancelled_place.clear();
        self.recent_cancelled_breaks.clear();
        self.recent_toggled_blocks.clear();
        self.pending_scaffold_place = None;
        self.pending_scaffold_places.clear();
        self.pending_attack_fov = None;
        self.pending_bed_break = None;
        self.pre_setback_kinematics = None;
        self.move_tick_timestamps_ms.clear();
        self.click_history.clear();
        self.pending_knockbacks.clear();
        self.kb_grace_ticks = 0;
        self.kb_horiz_allowance = 0.0;
        self.kb_vy_allowance = 0.0;
        self.kb_envelope_wait_ticks = 0;
        self.kb_impulse_applied = false;
        self.pending_vertical_kbs.clear();
        self.prev_tick_in_liquid = false;
        self.prev_tick_liquid_vy = 0.0;
        self.prev_tick_fly_potion = false;
        self.prev_tick_fly_potion_vy = 0.0;
        self.prev_tick_unloaded_chunk = false;
        self.prev_tick_unloaded_vy = 0.0;
        self.prev_tick_edge_landed = false;
        self.prev_was_high_speed_graze = false;
        self.skipped_apex_dy = 0.0;
        self.skipped_apex_ticks = 0;
        self.ice_ticks = 0;
        self.slime_grace_ticks = 0;
        self.noground_ticks = 0;
        self.step_up_accum = 0.0;
        self.step_up_ticks = 0;
        self.last_step_up_ms = 0;
        self.attacks_this_client_tick.clear();
        self.same_tick_attack_count = 0;
        self.was_sprinting_on_attack = false;
        self.wall_cps_buffer = 0.0;
        self.last_attack_angles = None;
        self.prev_tick_angles = None;

        // Reset Grim-style movement prediction & transient teleport-sensitive buffers
        self.pred_vx = 0.0;
        self.pred_vy = 0.0;
        self.pred_vz = 0.0;
        self.pred_initialized = false;
        self.pred_prev_sprinting = false;
        self.pred_was_on_ground = location.on_ground;
        self.pred_collided_horizontally = false;
        self.pred_collided_ground = location.on_ground;
        self.pred_was_in_water = false;
        self.pred_was_in_lava = false;
        self.pred_was_in_web = false;
        self.pred_was_in_ladder = false;
        self.pred_was_on_ice = false;
        self.last_pre_col_vy = 0.0;
        self.pending_attack_slowdown = false;
        self.must_attack_slow = false;
        self.pred_sneak_clamped = false;
        self.entity_push_hint_ticks = 0;
        self.ghost_air_ticks = 0;
        self.ghost_up_ticks = 0;
        self.last_dup_posrot_billed_ms = 0;
        self.last_dup_posrot_billed_delta = 0.0;
        self.dup_posrot_refund_credit = false;
        self.prev_move_packet_dt_ms = 50;
        self.last_rot_snap_tick = 0;
        self.last_rot_snap_ms = 0;
        self.last_rot_snap_angle = 0.0;
        self.recent_attack_snap_tick = 0;
        self.recent_attack_snap_angle = 0.0;
        self.combat_entry_snap = None;
        self.pending_v_return = None;
        self.recent_rotations = [(0.0, 0.0, 0); 8];
        self.recent_rotations_head = 0;
        self.recent_rotations_len = 0;
        self.snap_back_buffer = 0.0;
        self.post_look_desync_buffer = 0.0;
        self.silent_v_return_buffer = 0.0;
        self.last_v_return_entity = None;
        self.aim_lock_buffer = 0.0;
        self.aim_lock_total_angle = 0.0;
        self.prev_victim_bearing_yaw = None;
        self.prev_victim_pos = None;
        self.snap_stop_armed = false;
        self.snap_stop_buffer = 0.0;
        self.last_switch_target = None;
        self.switch_aura_buffer = 0.0;
        self.autoblock_buffer = 0.0;
        self.inv_attack_buffer = 0.0;
        self.silent_strafe_buffer = 0.0;
        self.pred_uncertainty_003 = false;
        self.prev_packet_had_no_position = false;
        self.prev_pose_height = crate::aabb::PLAYER_HEIGHT;
        self.pred_horiz_offset_buffer = 0.0;
        self.pred_vert_offset_buffer = 0.0;
        self.air_strafe_buffer = 0.0;
        self.velocity_pred_buffer = 0.0;
        self.ground_spoof_buffer = 0.0;
        self.omni_sprint_buffer = 0.0;
        self.noslow_buffer = 0.0;
        self.noslow_proto_buffer = 0.0;
        self.keepsprint_buffer = 0.0;

        // Reset transient action/inventory/packet-order/aim/click/KB-sync state
        self.using_item = false;
        self.using_item_since_ms = 0;
        self.last_use_end_ms = 0;
        self.food_eat_grace_until_ms = 0;
        self.last_using_item_is_consumable = false;
        self.dup_slot_buffer = 0.0;
        self.inv_move_buffer = 0.0;
        self.saw_movement_this_tick = false;
        self.post_packet_buffer = 0.0;
        self.pending_post_action_ms = None;
        self.pending_post_action_tick = 0;
        self.prev_delta_yaw = 0.0;
        self.prev_delta_pitch = 0.0;
        self.snap_aim_buffer = 0.0;
        self.yaw_history.clear();
        self.click_tick_gaps.clear();
        self.last_click_client_tick = None;
        self.confirmed_kbs.clear();
        self.recently_consumed_kbs.clear();
        self.recently_expired_kbs.clear();

        // Reset transient Wave 3 tracking / combat / world / NoSlow state
        self.pending_teleport_tx_confirmed = false;
        self.tx_freeze_move_ticks = 0;
        self.backtrack_buffer = 0.0;
        self.attack_kb_enchant_level = 0;
        self.last_wall_occ_check = None;
        self.last_bed_occ_check = None;
        self.last_use_kind = ItemUseKind::None;
        self.last_use_hold_ticks = 0;
        self.autoblock_cycle_gaps.clear();
        self.prev_target_dyaw = 0.0;
        self.prev_target_dyaw_tick = 0;
        self.prev_victim_world_lat_vel = 0.0;
        self.prev_victim_lat_vel_tick = 0;
        self.recent_bridge_places = 0;
        self.scaffold_snapback_arm = None;
        self.dig_start_defense_pos = None;
        self.dig_start_defense_los_clear = false;
        self.dig_start_defense_flagged = false;
        self.places_this_client_tick = 0;
        self.last_fastplace_counted_tick = 0;
        self.recent_place_events.clear();
        self.tower_last_pos = None;
        self.tower_streak = 0;
        self.tower_start_tick = 0;
        self.tower_start_ms = 0;
        self.tower_start_y = 0.0;
        self.eagle_samples.clear();
        self.safewalk_edge_streak = 0;
        self.noslow_cycle_buffer = 0.0;
        self.use_pulse_kept_sprint = false;
        self.use_pulse_move_ticks = 0;
        self.use_pulse_max_horiz = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::{ConfirmedTxEvents, TxEvent, TxPongAnomaly};

    #[test]
    fn new_and_bounded_history_helpers() {
        let loc = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut data = PlayerCheckData::new(
            Uuid::nil(),
            "Steve".to_string(),
            "world".to_string(),
            loc,
            GameMode::Survival,
        );

        assert!((data.timer_balance_ms - (-150.0)).abs() < 1e-9);
        assert_eq!(data.blink_burst_buffer, 0.0);
        assert_eq!(data.pending_dup_posrot_ms, None);
        assert!(!data.dup_posrot_refund_credit);
        assert_eq!(data.pending_post_action_ms, None);
        assert_eq!(data.pending_post_action_tick, 0);
        assert_eq!(data.dup_slot_buffer, 0.0);
        assert!(!data.pending_server_slot_change);
        assert_eq!(data.open_window_since_ms, 0);
        assert_eq!(data.noslow_proto_buffer, 0.0);
        assert!(data.aim_pitch_samples.is_empty());
        assert_eq!(data.fitted_mouse_q, None);
        assert_eq!(data.last_killaura_fov_counted_tick, u64::MAX);
        assert_eq!(data.wall_cps_buffer, 0.0);
        assert!(!data.was_sprinting_on_attack);
        assert_eq!(data.same_tick_attack_count, 0);
        assert!(!data.pred_prev_sprinting);
        assert!(!data.flight_revoke_tx_pending);
        assert_eq!(data.dig_accum_progress, 0.0);
        assert!(data.pending_scaffold_places.is_empty());
        assert_eq!(data.pending_bed_break, None);
        assert!(!data.prev_packet_had_no_position);
        assert_eq!(data.prev_horiz_disp, 0.0);
        assert!(!data.last_using_item_is_consumable);
        assert_eq!(data.prev_victim_pos, None);
        assert_eq!(data.last_sprinted_tick, 0);
        assert!(!data.pred_initialized);
        assert!(data.pred_was_on_ground);
        assert!(data.pred_collided_ground);
        assert!(!data.tx_tracker.is_active());
        assert!(data.confirmed_kbs.is_empty());
        assert!(data.recently_consumed_kbs.is_empty());
        assert!(data.yaw_history.is_empty());
        assert!(data.click_tick_gaps.is_empty());
        assert_eq!(data.last_decayed_tick, 0);
        assert!(!data.has_active_decay_state);
        assert!(!data.pending_teleport_tx_confirmed);
        assert_eq!(data.tx_freeze_move_ticks, 0);
        assert_eq!(data.last_tx_freeze_soft_alert_ms, 0);
        assert_eq!(data.last_keepalive_pong_ms, 0);
        assert!(data.tracked_entities.is_empty());
        assert_eq!(data.backtrack_buffer, 0.0);
        assert_eq!(data.attack_kb_enchant_level, 0);
        assert!(!data.must_attack_slow);
        assert!(!data.pred_sneak_clamped);
        assert_eq!(data.last_wall_occ_check, None);
        assert_eq!(data.last_bed_occ_check, None);
        assert_eq!(data.last_use_kind, ItemUseKind::None);
        assert_eq!(data.last_use_hold_ticks, 0);
        assert!(data.autoblock_cycle_gaps.is_empty());
        assert_eq!(data.prev_victim_world_lat_vel, 0.0);
        assert_eq!(data.prev_victim_lat_vel_tick, 0);
        assert_eq!(data.recent_bridge_places, 0);
        assert_eq!(data.scaffold_snapback_arm, None);
        assert!(data.aim_ml_ring.is_empty());
        assert_eq!(data.total_click_count, 0);
        assert!(data.rmb_click_timestamps_ms.is_empty());
        assert!(data.rmb_click_tick_gaps.is_empty());
        assert_eq!(data.dig_start_defense_pos, None);
        assert!(!data.dig_start_defense_los_clear);
        assert!(!data.dig_start_defense_flagged);
        assert_eq!(data.places_this_client_tick, 0);
        assert_eq!(data.last_fastplace_counted_tick, 0);
        assert!(data.recent_place_events.is_empty());
        assert_eq!(data.tower_last_pos, None);
        assert_eq!(data.tower_streak, 0);
        assert_eq!(data.tower_start_y, 0.0);
        assert!(data.eagle_samples.is_empty());
        assert_eq!(data.safewalk_edge_streak, 0);
        assert_eq!(data.noslow_cycle_buffer, 0.0);
        assert!(!data.use_pulse_kept_sprint);
        assert_eq!(data.use_pulse_move_ticks, 0);
        assert_eq!(data.use_pulse_max_horiz, 0.0);

        let tracked = TrackedCombatEntity::new(42, (1.0, 64.0, -2.5), 1000, true);
        assert_eq!(tracked.entity_id, 42);
        assert_eq!(tracked.confirmed_pos, (1.0, 64.0, -2.5));
        assert!(!tracked.has_confirmed);
        assert_eq!(tracked.interp_min, (1.0, 64.0, -2.5));
        assert_eq!(tracked.interp_max, (1.0, 64.0, -2.5));
        assert_eq!(tracked.lerp_steps, 0);
        assert!(tracked.last_was_teleport);
        assert!(tracked.in_flight.is_empty());

        let confirmed = TrackedCombatEntity::new_confirmed(43, (2.0, 65.0, -1.5), 1100, false);
        assert_eq!(confirmed.entity_id, 43);
        assert_eq!(confirmed.confirmed_pos, (2.0, 65.0, -1.5));
        assert!(confirmed.has_confirmed);
        assert!(!confirmed.last_was_teleport);
        assert!(confirmed.in_flight.is_empty());

        for i in 0..30 {
            data.push_yaw_sample(i as f32, -(i as f32));
        }
        assert_eq!(data.yaw_history.len(), MAX_YAW_HISTORY);
        assert_eq!(data.yaw_history.front(), Some(&(10.0, -10.0)));
        assert_eq!(data.yaw_history.back(), Some(&(29.0, -29.0)));

        let click_iters = MAX_CLICK_TICK_GAPS as u64 + 10;
        for i in 0..click_iters {
            data.push_click_tick_gap(100 + i * 2);
        }
        assert_eq!(data.click_tick_gaps.len(), MAX_CLICK_TICK_GAPS);
        assert!(data.click_tick_gaps.iter().all(|&g| g == 2));
        assert_eq!(data.last_click_client_tick, Some(100 + (click_iters - 1) * 2));
    }

    #[test]
    fn reset_on_teleport_resets_prediction_and_handles_world_transitions() {
        let loc = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let mut data = PlayerCheckData::new(
            Uuid::nil(),
            "Alex".to_string(),
            "world".to_string(),
            loc,
            GameMode::Survival,
        );

        // Populate prediction, combat, aim, click, and transaction states.
        data.pred_vx = 0.28;
        data.pred_vy = 0.42;
        data.pred_vz = -0.15;
        data.pred_initialized = true;
        data.pred_collided_horizontally = true;
        data.pred_was_in_water = true;
        data.pred_uncertainty_003 = true;
        data.pred_horiz_offset_buffer = 1.5;
        data.pred_vert_offset_buffer = 1.2;
        data.air_strafe_buffer = 1.5;
        data.velocity_pred_buffer = 2.0;
        data.ground_spoof_buffer = 1.0;
        data.omni_sprint_buffer = 1.2;
        data.noslow_buffer = 0.8;
        data.keepsprint_buffer = 0.9;
        data.using_item = true;
        data.using_item_since_ms = 5000;
        data.last_using_item_is_consumable = true;
        data.last_held_slot = Some(3);
        data.dup_slot_buffer = 1.5;
        data.pending_server_slot_change = true;
        data.open_window_id = Some(2);
        data.open_window_since_ms = 4900;
        data.inv_move_buffer = 1.5;
        data.saw_movement_this_tick = true;
        data.post_packet_buffer = 1.0;
        data.pending_post_action_ms = Some(5010);
        data.pending_post_action_tick = 42;
        data.blink_burst_buffer = 2.0;
        data.pending_dup_posrot_ms = Some(5020);
        data.dup_posrot_refund_credit = true;
        data.noslow_proto_buffer = 1.25;
        data.aim_pitch_samples.push_back(0.15);
        data.fitted_mouse_q = Some(0.15);
        data.wall_cps_buffer = 1.75;
        data.was_sprinting_on_attack = true;
        data.same_tick_attack_count = 2;
        data.pred_prev_sprinting = true;
        data.flight_revoke_tx_pending = true;
        data.dig_accum_progress = 0.65;
        data.pending_scaffold_places.push_back(PendingScaffoldPlace {
            face_aabb: Aabb::from_player_location(&loc),
            face_center: (0.5, 64.0, 0.5),
            block_center: (0.5, 63.5, 0.5),
            normal: (0, 1, 0),
            check_face_side: true,
            min_face_side: 0.0,
            placed_at_ms: 5000,
        });
        data.pending_bed_break = Some(PendingBedBreak {
            bed_pos: BlockPos::new(1, 64, 1),
            dig_started_at_ms: 5000,
            pre_yaw: 0.0,
            pre_pitch: 0.0,
            pre_eye_pos: (0.5, 65.62, 0.5),
            detail: "peephole".to_string(),
            vl: 1.0,
        });
        data.prev_packet_had_no_position = true;
        data.prev_horiz_disp = 0.25;
        data.prev_victim_pos = Some((EntityId(7), 2.0, 64.0, 2.0));
        data.last_sprinted_tick = 88;
        data.prev_delta_yaw = 12.5;
        data.prev_delta_pitch = -4.2;
        data.estimated_gcd = 0.15;
        data.snap_aim_buffer = 2.0;
        data.push_yaw_sample(5.0, 1.0);
        data.push_click_tick_gap(10);
        data.push_click_tick_gap(12);
        data.confirmed_kbs.push_back(PendingKnockback {
            vx: 0.4,
            vy: 0.4,
            vz: 0.0,
            expected_horiz: 0.4,
            sent_at_ms: 5000,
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
        data.recently_consumed_kbs
            .push_back((0.4, 0.4, 0.0, 5000));
        data.pending_teleport_tx_confirmed = true;
        data.tx_freeze_move_ticks = 9;
        data.last_keepalive_pong_ms = 4950;
        data.has_active_decay_state = true;
        data.tracked_entities
            .push(TrackedCombatEntity::new(99, (3.0, 64.0, 3.0), 5000, false));
        data.backtrack_buffer = 1.5;
        data.attack_kb_enchant_level = 2;
        data.must_attack_slow = true;
        data.pred_sneak_clamped = true;
        data.last_wall_occ_check = Some((10, EntityId(99), 5000, false, true));
        data.last_bed_occ_check = Some((10, 5000, false, BlockPos::new(1, 64, 1), 0));
        data.last_use_kind = ItemUseKind::SwordBlock;
        data.last_use_hold_ticks = 2;
        data.autoblock_cycle_gaps.push_back((1, 1, true));
        data.prev_target_dyaw = 4.5;
        data.prev_target_dyaw_tick = 10;
        data.prev_victim_world_lat_vel = 0.22;
        data.prev_victim_lat_vel_tick = 10;
        data.recent_bridge_places = 5;
        data.scaffold_snapback_arm = Some((45.0, 75.0, 10));
        data.aim_ml_ring
            .push_tick(10, crate::aim_ml::AimTickSample::default());
        data.aim_ml_ring.mark_attack(10, false);
        data.aim_ml_ring.ml_aim_buffer = 1.25;
        data.dig_start_defense_pos = Some(BlockPos::new(2, 64, 2));
        data.dig_start_defense_los_clear = true;
        data.dig_start_defense_flagged = true;
        data.places_this_client_tick = 3;
        data.last_fastplace_counted_tick = 10;
        data.recent_place_events.push_back((10, 5000));
        data.tower_last_pos = Some(BlockPos::new(0, 65, 0));
        data.tower_streak = 4;
        data.tower_start_tick = 6;
        data.tower_start_ms = 4800;
        data.tower_start_y = 64.0;
        data.eagle_samples.push_back((1, 1));
        data.safewalk_edge_streak = 3;
        data.noslow_cycle_buffer = 1.1;
        data.use_pulse_kept_sprint = true;
        data.use_pulse_move_ticks = 4;
        data.use_pulse_max_horiz = 0.28;
        data.sneaking = true;
        data.sneak_ticks = 14;
        data.sprinting = true;

        let init_tx = data.tx_tracker.send_and_record(1000, TxEvent::PingMarker);
        let _ = data.tx_tracker.on_pong(init_tx, 1050, 50);
        let vel_tx = data.tx_tracker.send_and_record(
            1100,
            TxEvent::Velocity {
                vx: 0.3,
                vy: 0.4,
                vz: 0.0,
                is_explosion: false,
                grace_ticks: 10,
            },
        );
        let potion_tx = data.tx_tracker.send_and_record(
            1110,
            TxEvent::PotionAdd {
                effect_id: 1,
                amplifier: 0,
                duration_ticks: 200,
            },
        );

        // Same-world teleport resets kinematics/buffers & confirmed_kbs, neutralizes stale
        // pre-teleport Velocity tx events, and preserves held slot, estimated_gcd,
        // open_window_id, and non-Velocity same-world transaction payloads (e.g. PotionAdd).
        let same_world_dest = Location::new(20.5, 70.0, 20.5, 90.0, 0.0, false);
        data.reset_on_teleport("world", same_world_dest);
        assert_eq!((data.pred_vx, data.pred_vy, data.pred_vz), (0.0, 0.0, 0.0));
        assert!(!data.pred_initialized);
        assert!(!data.pred_was_on_ground);
        assert!(!data.pred_collided_ground);
        assert!(!data.pred_collided_horizontally);
        assert!(!data.pred_was_in_water);
        assert!(!data.pred_uncertainty_003);
        assert_eq!(data.pred_horiz_offset_buffer, 0.0);
        assert_eq!(data.pred_vert_offset_buffer, 0.0);
        assert_eq!(data.air_strafe_buffer, 0.0);
        assert_eq!(data.velocity_pred_buffer, 0.0);
        assert_eq!(data.ground_spoof_buffer, 0.0);
        assert_eq!(data.omni_sprint_buffer, 0.0);
        assert_eq!(data.noslow_buffer, 0.0);
        assert_eq!(data.keepsprint_buffer, 0.0);
        assert!(!data.using_item);
        assert_eq!(data.using_item_since_ms, 0);
        assert!(!data.last_using_item_is_consumable);
        assert_eq!(data.last_held_slot, Some(3));
        assert_eq!(data.dup_slot_buffer, 0.0);
        assert!(data.pending_server_slot_change);
        assert_eq!(data.open_window_id, Some(2));
        assert_eq!(data.open_window_since_ms, 4900);
        assert_eq!(data.inv_move_buffer, 0.0);
        assert!(!data.saw_movement_this_tick);
        assert_eq!(data.post_packet_buffer, 0.0);
        assert_eq!(data.pending_post_action_ms, None);
        assert_eq!(data.pending_post_action_tick, 0);
        assert_eq!(data.blink_burst_buffer, 0.0);
        assert_eq!(data.pending_dup_posrot_ms, None);
        assert!(!data.dup_posrot_refund_credit);
        assert_eq!(data.noslow_proto_buffer, 0.0);
        assert_eq!(data.aim_pitch_samples.len(), 1);
        assert_eq!(data.fitted_mouse_q, Some(0.15));
        assert_eq!(data.wall_cps_buffer, 0.0);
        assert!(!data.was_sprinting_on_attack);
        assert_eq!(data.same_tick_attack_count, 0);
        assert!(!data.pred_prev_sprinting);
        assert!(data.flight_revoke_tx_pending);
        assert_eq!(data.dig_accum_progress, 0.0);
        assert!(data.pending_scaffold_places.is_empty());
        assert_eq!(data.pending_bed_break, None);
        assert!(!data.prev_packet_had_no_position);
        assert_eq!(data.prev_horiz_disp, 0.0);
        assert_eq!(data.prev_victim_pos, None);
        assert_eq!(data.last_sprinted_tick, 0);
        assert_eq!(data.prev_delta_yaw, 0.0);
        assert_eq!(data.prev_delta_pitch, 0.0);
        assert!((data.estimated_gcd - 0.15).abs() < 1e-9);
        assert_eq!(data.snap_aim_buffer, 0.0);
        assert!(data.yaw_history.is_empty());
        assert!(data.click_tick_gaps.is_empty());
        assert_eq!(data.last_click_client_tick, None);
        assert!(data.confirmed_kbs.is_empty());
        assert!(data.recently_consumed_kbs.is_empty());
        assert!(!data.pending_teleport_tx_confirmed);
        assert_eq!(data.tx_freeze_move_ticks, 0);
        assert_eq!(data.last_keepalive_pong_ms, 4950);
        assert!(data.has_active_decay_state);
        assert_eq!(data.tracked_entities.len(), 1);
        assert_eq!(data.backtrack_buffer, 0.0);
        assert_eq!(data.attack_kb_enchant_level, 0);
        assert!(!data.must_attack_slow);
        assert!(!data.pred_sneak_clamped);
        assert_eq!(data.last_wall_occ_check, None);
        assert_eq!(data.last_bed_occ_check, None);
        assert_eq!(data.last_use_kind, ItemUseKind::None);
        assert_eq!(data.last_use_hold_ticks, 0);
        assert!(data.autoblock_cycle_gaps.is_empty());
        assert_eq!(data.prev_target_dyaw, 0.0);
        assert_eq!(data.prev_target_dyaw_tick, 0);
        assert_eq!(data.prev_victim_world_lat_vel, 0.0);
        assert_eq!(data.prev_victim_lat_vel_tick, 0);
        assert_eq!(data.recent_bridge_places, 0);
        assert_eq!(data.scaffold_snapback_arm, None);
        assert_eq!(data.aim_ml_ring.len(), 1);
        assert_eq!(data.aim_ml_ring.pending_eval_tick(), None);
        assert!((data.aim_ml_ring.ml_aim_buffer - 1.25).abs() < 1e-9);
        assert_eq!(data.dig_start_defense_pos, None);
        assert!(!data.dig_start_defense_los_clear);
        assert!(!data.dig_start_defense_flagged);
        assert_eq!(data.places_this_client_tick, 0);
        assert_eq!(data.last_fastplace_counted_tick, 0);
        assert!(data.recent_place_events.is_empty());
        assert_eq!(data.tower_last_pos, None);
        assert_eq!(data.tower_streak, 0);
        assert_eq!(data.tower_start_tick, 0);
        assert_eq!(data.tower_start_ms, 0);
        assert_eq!(data.tower_start_y, 0.0);
        assert!(data.eagle_samples.is_empty());
        assert_eq!(data.safewalk_edge_streak, 0);
        assert_eq!(data.noslow_cycle_buffer, 0.0);
        assert!(!data.use_pulse_kept_sprint);
        assert_eq!(data.use_pulse_move_ticks, 0);
        assert_eq!(data.use_pulse_max_horiz, 0.0);
        // Same-world teleport does not respawn EntityPlayerSP, preserving held sneaking/sprinting state.
        assert!(data.sneaking);
        assert_eq!(data.sneak_ticks, 14);
        assert!(data.sprinting);
        assert!(matches!(
            data.tx_tracker.pending.front().map(|t| &t.event),
            Some(TxEvent::PingMarker)
        ));
        assert!(matches!(
            data.tx_tracker.pending.back().map(|t| &t.event),
            Some(TxEvent::PotionAdd { .. })
        ));

        // Cross-world teleport strips ALL remaining non-marker tx events, closes open window,
        // clears tracked combat entities & ML aim ring window, clears sneaking/sprinting to match
        // vanilla client `Respawn` fresh `EntityPlayerSP`/`LocalPlayer`, and preserves transaction
        // activity + smoothed RTT.
        data.last_sprinted_tick = 99;
        let other_world_dest = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        data.reset_on_teleport("arena_1", other_world_dest);
        assert!(!data.sneaking);
        assert_eq!(data.sneak_ticks, 0);
        assert!(!data.sprinting);
        assert_eq!(data.last_sprinted_tick, 0);
        assert_eq!(data.open_window_id, None);
        assert_eq!(data.open_window_since_ms, 0);
        assert_eq!(data.last_held_slot, None);
        assert!(!data.pending_server_slot_change);
        assert!(!data.flight_revoke_tx_pending);
        assert!(data.tracked_entities.is_empty());
        assert!(data.aim_ml_ring.is_empty());
        assert!((data.aim_ml_ring.ml_aim_buffer - 1.25).abs() < 1e-9);
        assert!(data.tx_tracker.is_active());
        assert_eq!(data.tx_tracker.smoothed_tx_rtt_ms, 50);
        let pong1 = data.tx_tracker.on_pong(vel_tx, 1150, 50);
        assert_eq!(pong1.anomaly, TxPongAnomaly::None);
        assert_eq!(
            pong1.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        );
        let pong2 = data.tx_tracker.on_pong(potion_tx, 1160, 50);
        assert_eq!(pong2.anomaly, TxPongAnomaly::None);
        assert_eq!(
            pong2.confirmed_events,
            ConfirmedTxEvents::One(TxEvent::PingMarker)
        );
    }

    #[test]
    fn tracked_combat_entity_defaults_unconfirmed_until_explicitly_confirmed() {
        let unconfirmed = TrackedCombatEntity::new(7, (10.5, 64.0, -3.25), 2_000, false);
        assert_eq!(unconfirmed.entity_id, 7);
        assert!(!unconfirmed.has_confirmed);
        assert_eq!(unconfirmed.confirmed_pos, (10.5, 64.0, -3.25));
        assert_eq!(unconfirmed.confirmed_at_ms, 2_000);
        assert_eq!(unconfirmed.last_updated_ms, 2_000);
        assert!(!unconfirmed.last_was_teleport);

        let tp_unconfirmed = TrackedCombatEntity::new(8, (25.0, 70.0, 12.0), 2_050, true);
        assert!(!tp_unconfirmed.has_confirmed);
        assert!(tp_unconfirmed.last_was_teleport);

        let confirmed = TrackedCombatEntity::new_confirmed(9, (1.0, 64.0, 2.0), 2_100, false);
        assert_eq!(confirmed.entity_id, 9);
        assert!(confirmed.has_confirmed);
        assert_eq!(confirmed.confirmed_pos, (1.0, 64.0, 2.0));
        assert_eq!(confirmed.interp_min, (1.0, 64.0, 2.0));
        assert_eq!(confirmed.interp_max, (1.0, 64.0, 2.0));
        assert_eq!(confirmed.lerp_steps, 0);
        assert!(!confirmed.last_was_teleport);
    }
}
