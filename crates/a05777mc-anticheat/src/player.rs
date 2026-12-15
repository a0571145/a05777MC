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
pub const MAX_CLICK_HISTORY: usize = 45;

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
    pub timer_pause_credit_ms: f64,
    pub timer_pause_credit_expires_ms: u64,
    pub last_move_packet_ms: Option<u64>,
    pub last_seen_now_ms: u64,
    pub last_was_dup_posrot: bool,
    pub last_dup_posrot_ms: Option<u64>,
    pub unconfirmed_dup_posrot_ms: Option<u64>,
    pub dup_posrot_count_this_tick: u8,
    pub last_right_click_ms: u64,
    pub last_timer_violation_tick: Option<u64>,
    pub client_tick_counter: u64,
    pub has_received_movement: bool,
    pub vl_map: [f64; CheckType::COUNT],
    pub exempt_ticks: u32,
    pub movement_exempt_ticks: u32,
    pub plugin_movement_exempt_ticks: u32,
    pub flight_revoke_grace_ticks: u32,
    pub pending_teleport: Option<Location>,
    pub pending_teleport_ticks: u32,
    pub post_tp_zero_vy_pending: bool,
    pub exempt: bool,
    pub alerts_enabled: bool,
    pub allow_flying: bool,
    pub is_flying: bool,
    pub recent_cancelled_place: VecDeque<(BlockPos, u64)>,

    // Additional physics/combat context
    pub sprinting: bool,
    pub sneaking: bool,
    pub sneak_ticks: u32,
    pub prev_sneaking_changed_ms: u64,
    pub prev_horiz_speed: f64,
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
    pub killaura_wall_buffer: f64,
    pub killaura_multi_buffer: f64,
    pub autoclicker_buffer: f64,
    pub last_autoclicker_vl_ms: u64,
    pub fastbreak_buffer: f64,
    pub scaffold_angle_buffer: f64,
    pub pending_scaffold_place: Option<PendingScaffoldPlace>,
    pub pending_attack_fov: Option<PendingAttackFov>,
    pub pre_setback_kinematics: Option<((f64, f64, f64), f64, f64)>,
    pub predicted_vy: f64,
    /// Consecutive airborne ticks spent relying on a recently cancelled ghost block (reset on real ground).
    pub ghost_air_ticks: u8,
    /// Upward movement ticks consumed atop cancelled ghost blocks since last real ground contact.
    pub ghost_up_ticks: u8,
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
            timer_balance_ms: 0.0,
            timer_pause_credit_ms: 0.0,
            timer_pause_credit_expires_ms: 0,
            last_move_packet_ms: None,
            last_seen_now_ms: 0,
            last_was_dup_posrot: false,
            last_dup_posrot_ms: None,
            unconfirmed_dup_posrot_ms: None,
            dup_posrot_count_this_tick: 0,
            last_right_click_ms: 0,
            last_timer_violation_tick: None,
            client_tick_counter: 0,
            has_received_movement: false,
            vl_map: [0.0; CheckType::COUNT],
            exempt_ticks: 5,
            movement_exempt_ticks: 0,
            plugin_movement_exempt_ticks: 0,
            flight_revoke_grace_ticks: 0,
            pending_teleport: None,
            pending_teleport_ticks: 0,
            post_tp_zero_vy_pending: false,
            exempt: false,
            alerts_enabled: false,
            allow_flying,
            is_flying: false,
            recent_cancelled_place: VecDeque::with_capacity(16),
            sprinting: false,
            sneaking: false,
            sneak_ticks: 0,
            prev_sneaking_changed_ms: 0,
            prev_horiz_speed: 0.0,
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
            killaura_wall_buffer: 0.0,
            killaura_multi_buffer: 0.0,
            autoclicker_buffer: 0.0,
            last_autoclicker_vl_ms: 0,
            fastbreak_buffer: 0.0,
            scaffold_angle_buffer: 0.0,
            pending_scaffold_place: None,
            pending_attack_fov: None,
            pre_setback_kinematics: None,
            predicted_vy: 0.0,
            ghost_air_ticks: 0,
            ghost_up_ticks: 0,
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

    /// Clears transient movement/combat/digging buffers after a server teleport, setback, or respawn.
    pub fn reset_on_teleport(&mut self, world: &str, location: Location) {
        if self.world.as_ref() != world {
            self.world = Arc::<str>::from(world);
            // Clear lag-compensation history on cross-world transitions so attacks from the old
            // world cannot match stale AABBs; same-world teleports/setbacks retain 1-RTT samples
            // (aabbs_in_window filters by world and skips interpolation when dist_sq > 64.0).
            self.position_history.clear();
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
        self.post_tp_zero_vy_pending = true;
        self.fly_buffer = 0.0;
        self.speed_buffer = 0.0;
        self.nofall_buffer = 0.0;
        self.phase_buffer = 0.0;
        self.timer_balance_ms = self.timer_balance_ms.min(-150.0);
        self.timer_pause_credit_ms = 0.0;
        self.timer_pause_credit_expires_ms = 0;
        self.last_was_dup_posrot = false;
        self.last_dup_posrot_ms = None;
        self.unconfirmed_dup_posrot_ms = None;
        self.dup_posrot_count_this_tick = 0;
        self.predicted_vy = 0.0;
        self.prev_horiz_speed = 0.0;
        self.prev_supported_last = false;
        self.was_just_landed = false;
        self.air_ice_ticks = 0;
        self.prev_ceiling = false;
        self.recent_cancelled_place.clear();
        self.pending_scaffold_place = None;
        self.pending_attack_fov = None;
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
        self.last_attack_angles = None;
        self.prev_tick_angles = None;
    }
}
