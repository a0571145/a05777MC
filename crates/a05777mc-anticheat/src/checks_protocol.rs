//! Production-grade Timer, Blink, and Protocol/BadPackets checks (`AGPL-3.0-only`).
//!
//! Clean-room Rust implementation inspired by vanilla Minecraft tick/protocol semantics:
//!
//! - Exact `50.0ms` vanilla client-tick balance bucket with bounded GC-freeze/WiFi pause credit
//!   (`1900ms` idle / `900ms` combat-bridging cap) and gentle `+0.4ms` steady-tick clock-skew leak
//!   (protects `+0.5%` fast clocks while catching `>= 1.03x` Timer cheats and blocking Blink
//!   balance-banking).
//! - 1.17+ (`protocol >= 755`) right-click duplicate `PosRot` filter supporting both same-tick
//!   (`Move -> PosRot`) and inverted start-of-tick (`PosRot -> UseItem -> Move`) vanilla timings
//!   with zero Timer balance drift while still catching stationary 1.17+ Timer cheats.
//! - Blink / freeze-burst detector catching unpaused packet floods (`>= 25` packets in `100ms`),
//!   unpaused moving bursts (`>= 20` position packets in `100ms`), paused moving bursts (`>= 55`
//!   idle / `>= 28` combat-bridging), instant oversized freeze bursts (`> 3000ms`), and repeated
//!   medium freeze bursts (`700..=3000ms` buffered at `>= 1.9`).
//! - Protocol sanity checks: movement NaN/Inf/bounds/pitch, hotbar slot bounds & buffered
//!   `DuplicateSlot`, Survival flight-ability spoofing, self-attack, version-aware digging
//!   status/face validation, block-place face & Shulker-aware cursor validation, transaction pong
//!   anomalies (`UnknownOrDuplicateId`, `OutOfOrder`, `PingSpoof`, `UnacceptedTransaction`),
//!   `ClickWindow` bounds & active-input `InventoryMove`, `1.8.9–1.20.4` deferred next-move
//!   `PostPacket` validation (with `1.13+` LWJGL3 `ClickWindow` and `1.17+` right-click
//!   `PlayerBlockPlacement`/`UseEntityInteract` exemptions), and `NoSlow-SprintUse` /
//!   `NoSlow-SprintStart` / `NoSlow-PacketCycle` protocol enforcement.

use crate::checks::{dig_status, CheckType};
use crate::player::{ItemUseKind, PlayerCheckData};
use crate::transaction::TxPongAnomaly;
use a05777mc_types::{GameMode, Location, ServerLanguage};
use std::collections::VecDeque;
use uuid::Uuid;

/// Exact vanilla Minecraft client tick duration in milliseconds (`20 TPS`).
pub const TIMER_TICK_MS: f64 = 50.0;
/// Initial Timer balance assigned on the first movement packet after join or teleport.
pub const TIMER_INITIAL_BALANCE_MS: f64 = -150.0;
/// Tight lower clamp on `timer_balance_ms` preventing slow-timer-then-burst Blink banking.
pub const TIMER_BALANCE_MIN_MS: f64 = -350.0;
/// Upper clamp on `timer_balance_ms`.
pub const TIMER_BALANCE_MAX_MS: f64 = 500.0;
/// Positive balance threshold (ms) that emits a [`CheckType::Timer`] violation.
pub const TIMER_TRIGGER_BALANCE_MS: f64 = 220.0;
/// Balance drained (ms) each time [`CheckType::Timer`] triggers.
pub const TIMER_DRAIN_MS: f64 = 140.0;
/// Minimum inter-packet silence (ms) recognized as a client GC freeze or network stall.
pub const TIMER_PAUSE_GAP_MS: u64 = 150;
/// Hard cap on accumulated GC-freeze / WiFi-RTO / TCP-relay pause credit (ms) while idle / lobby /
/// post-teleport, blocking multi-second Blink banking while preserving HK TCP-relay tolerance.
pub const TIMER_MAX_PAUSE_CREDIT_MS: f64 = 1900.0;
/// Tighter pause credit cap (ms) enforced during active combat, bridging, or knockback windows
/// so combat Blink stalls cannot bank > 900ms of catch-up bursts.
pub const TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS: f64 = 900.0;
/// Maximum uncredited RTT-drop spillover (ms) tolerated at the tail of a pause-covered burst
/// before Blink's unpaused packet-count check engages (`timer_balance_ms` still charges every ms).
const BLINK_PAUSE_TAIL_JITTER_MS: f64 = 150.0;
/// Lifetime (ms) of pause credit after the post-freeze packet arrives.
pub const TIMER_PAUSE_CREDIT_TTL_MS: u64 = 3000;
/// Gentle unused pause-credit decay (ms) on steady normal ticks (`40..=75ms`) so a brief stall
/// cannot grant multi-second immunity to `PostPacket` or `AutoClicker`, without wiping credit
/// on slow jittered relay ticks (`76..149ms`).
const TIMER_PAUSE_CREDIT_STEADY_DRAIN_MS: f64 = 20.0;
/// Gentle positive balance leak (ms) applied on steady ticks (`45..=55ms`) to absorb harmless
/// `+0.5%` hardware clock skew without hiding `>= 1.03x` Timer cheats.
const TIMER_CLOCK_SKEW_LEAK_MS: f64 = 0.4;

/// First protocol version (`1.13`) with LWJGL3 render-frame input polling and underwater swimming.
pub const PROTO_1_13: i32 = 393;
/// Minimum protocol version (`1.17`) where vanilla emits a synthetic `PosRot` immediately before
/// right-click `UseItem` / `BlockPlace` / `UseEntityInteract` (enabling the duplicate `PosRot`
/// Timer filter and exempting `PlayerBlockPlacement` / `UseEntityInteract` from legacy `PostPacket`).
pub const PROTO_1_17: i32 = 755;
/// First protocol version (`1.20.5`) where vanilla packet ordering changed (`PostPacket` exempt).
pub const PROTO_1_20_5: i32 = 766;
/// First protocol version (`1.21.11` / `26.1+`) supporting [`dig_status::STAB`].
pub const PROTO_1_21_11: i32 = 774;

/// Maximum recency window (ms) for a right-click to authorize a 1.17+ duplicate `PosRot`.
const DUP_POSROT_RIGHT_CLICK_WINDOW_MS: u64 = 150;
/// Maximum window (ms) for pending/billed 1.17+ duplicate `PosRot` confirmation by `UseItem`.
const DUP_POSROT_CONFIRM_WINDOW_MS: u64 = 120;
/// Maximum delta (ms) from a pending 1.17+ duplicate `PosRot` to the following real `Move`.
const DUP_POSROT_FOLLOWUP_MAX_MS: u64 = 25;
/// Maximum inter-packet delta (ms) for a 1.17+ packet to be classified as same-tick duplicate.
const DUP_POSROT_SAME_TICK_MAX_MS: u64 = 45;
/// Maximum number of skipped 1.17+ duplicate `PosRot` packets per real client tick.
const DUP_POSROT_MAX_PER_TICK: u8 = 4;

/// Sliding window (ms) for unpaused Blink burst detection.
pub const BLINK_WINDOW_MS: u64 = 100;
/// Packet count inside [`BLINK_WINDOW_MS`] without pause credit that triggers Blink.
pub const BLINK_MAX_PACKETS_IN_WINDOW: usize = 25;
/// Position-bearing packet count inside [`BLINK_WINDOW_MS`] without pause credit that triggers Blink.
pub const BLINK_MAX_MOVING_PACKETS_IN_WINDOW: usize = 20;
/// Position-bearing packet count inside [`BLINK_WINDOW_MS`] that triggers Blink even under idle pause credit.
const BLINK_MAX_PAUSED_MOVING_PACKETS_IN_WINDOW: usize = 55;
/// Tighter paused moving packet cap inside [`BLINK_WINDOW_MS`] enforced during active combat/bridging/KB.
const BLINK_ACTIVE_MAX_PAUSED_MOVING_PKTS: usize = 28;
/// Accumulated excess burst tick-time (ms) triggering instant zero-buffer Blink detection.
pub const BLINK_MAX_BURST_EXCESS_MS: f64 = 3000.0;
/// Lower bound (ms) of medium uncredited burst excess tracked in `blink_burst_buffer` (requires repeated bursts).
const BLINK_SOFT_BURST_EXCESS_MS: f64 = 700.0;
/// Accumulated `blink_burst_buffer` threshold triggering `Timer (Blink)` on repeated uncredited freezes.
const BLINK_BURST_TRIGGER_BUFFER: f64 = 1.9;
/// Per-clean-tick decay applied to `blink_burst_buffer` once outside a soft burst window.
const BLINK_BURST_CLEAN_TICK_DECAY: f64 = 0.025;
/// Maximum number of timestamps retained in `move_tick_timestamps_ms` during bursts.
const MAX_BURST_TIMESTAMPS: usize = 80;
/// Normal steady-state retention length in `move_tick_timestamps_ms` (preserves 20-tick span).
const NORMAL_TICK_TIMESTAMPS: usize = 21;

/// Maximum finite world coordinate magnitude along X/Z axes.
const MAX_HORIZ_COORD: f64 = 30_000_000.0;
/// Maximum finite world coordinate magnitude along Y axis.
const MAX_VERT_COORD: f64 = 10_000.0;
/// Maximum finite yaw magnitude before f32 precision collapse.
const MAX_ABS_YAW: f32 = 10_000_000.0;
/// Maximum valid absolute pitch (degrees) with small floating-point tolerance.
const MAX_ABS_PITCH: f32 = 90.001;

/// Accumulated `dup_slot_buffer` threshold triggering `BadPackets (DuplicateSlot)`.
const DUP_SLOT_TRIGGER_BUFFER: f64 = 3.0;
/// Reset value for `dup_slot_buffer` after emitting `BadPackets (DuplicateSlot)`.
const DUP_SLOT_RESET_BUFFER: f64 = 1.5;

/// Minimum horizontal speed (blocks/tick) required for grounded `InventoryMove`.
const INV_MOVE_MIN_SPEED: f64 = 0.15;
/// Passive ground deceleration factor (`0.546` vanilla + safety margin -> `0.60`) that active
/// grounded `InventoryMove` must exceed (`cur > prev * 0.60 + 0.015`).
const INV_MOVE_DECEL_FACTOR: f64 = 0.60;
/// Additive margin above passive ground friction decay for active grounded `InventoryMove`.
const INV_MOVE_DECEL_MARGIN: f64 = 0.015;
/// Maximum age (ms) of the last position packet before horizontal speed is treated as stale (`0.0`).
const INV_MOVE_STALE_POS_MS: u64 = 180;
/// Accumulated `inv_move_buffer` threshold triggering `BadPackets (InventoryMove)`.
const INV_MOVE_TRIGGER_BUFFER: f64 = 3.0;
/// Maximum delta (ms) after a movement packet classified as a candidate `PostPacket` sample.
const POST_PACKET_MAX_DELTA_MS: u64 = 10;
/// Maximum preceding movement packet interval (ms) allowed to record a candidate `PostPacket` sample
/// (guards against WiFi / TCP coalescing bursts after a delayed packet).
const POST_PACKET_MAX_PREV_DT_MS: u64 = 75;
/// Minimum gap (ms) from a candidate post-move action to the NEXT movement packet proving the
/// action belonged after tick `T` rather than before a coalesced tick `T+1`.
const POST_PACKET_MIN_NEXT_MOVE_GAP_MS: u64 = 35;
/// Accumulated `post_packet_buffer` threshold triggering `BadPackets (PostPacket)`.
const POST_PACKET_TRIGGER_BUFFER: f64 = 5.0;
/// Amount drained from `post_packet_buffer` when `BadPackets (PostPacket)` fires.
const POST_PACKET_DRAIN: f64 = 2.5;
/// Minimum item-use duration (ms) before sprinting while using an item flags `NoSlow-SprintUse`.
const NOSLOW_MIN_USE_MS: u64 = 150;
/// Vanilla consumable item use duration in ticks (`32` ticks = `1600ms`).
const NOSLOW_CONSUMABLE_TICKS: u64 = 32;
/// Accumulated `noslow_proto_buffer` threshold triggering `Speed (NoSlow-SprintUse)`.
const NOSLOW_TRIGGER_BUFFER: f64 = 3.0;
/// Minimum item-use duration (ms) before a `StartSprinting` packet flags `NoSlow-SprintStart`.
const NOSLOW_SPRINT_START_MIN_USE_MS: u64 = 50;
/// Accumulated `noslow_cycle_buffer` threshold triggering `Speed (NoSlow-SprintStart)`.
const NOSLOW_SPRINT_START_TRIGGER_BUFFER: f64 = 2.0;
/// Reset value for `noslow_cycle_buffer` after emitting `Speed (NoSlow-SprintStart)`.
const NOSLOW_SPRINT_START_RESET_BUFFER: f64 = 1.0;
/// Minimum item-use pulse duration (ms) classified as a short-window `NoSlow-PacketCycle`.
const NOSLOW_CYCLE_MIN_USE_MS: u64 = 40;
/// Maximum item-use pulse duration (ms) classified as a short-window `NoSlow-PacketCycle`.
const NOSLOW_CYCLE_MAX_USE_MS: u64 = 220;
/// Minimum horizontal speed (blocks/tick) during a sprint-maintained item-use pulse to count as `NoSlow-PacketCycle`.
const NOSLOW_CYCLE_MIN_HORIZ_SPEED: f64 = 0.18;
/// Accumulated `noslow_cycle_buffer` threshold triggering `Speed (NoSlow-PacketCycle)`.
const NOSLOW_CYCLE_TRIGGER_BUFFER: f64 = 4.0;
/// Amount drained from `noslow_cycle_buffer` when `Speed (NoSlow-PacketCycle)` fires.
const NOSLOW_CYCLE_DRAIN: f64 = 2.0;
/// Minimum non-sprinting item-use duration (ms) that decays `noslow_cycle_buffer`.
const NOSLOW_CYCLE_DECAY_MIN_USE_MS: u64 = 50;

/// Normalized finding produced by protocol, Timer, Blink, or packet-order checks.
#[derive(Debug, Clone, PartialEq)]
pub struct ProtocolFinding {
    pub check: CheckType,
    pub vl: f64,
    pub detail_en: String,
    pub detail_zh: String,
    pub force_cancel: bool,
}

impl ProtocolFinding {
    /// Returns the localized human-readable detail string for `lang`.
    #[inline]
    pub fn localized_detail(&self, lang: ServerLanguage) -> &str {
        match lang {
            ServerLanguage::Zh => &self.detail_zh,
            ServerLanguage::En => &self.detail_en,
        }
    }
}

/// Confirms a `1.17+` right-click interaction (`UseItem` / `BlockPlace`) for the duplicate
/// `PosRot` Timer filter.
///
/// - Refreshes `player.last_right_click_ms` and re-arms unconfirmed pre-`UseItem` skips.
/// - Refunds any stationary duplicate `PosRot` balance delta billed within the preceding `120ms`.
/// - If `player.pending_dup_posrot_ms` was recorded within `120ms` (vanilla `1.17–1.20.6`
///   start-of-tick `PosRot -> UseItem -> Move` ordering), arms `player.dup_posrot_refund_credit`
///   so the immediately following real `Move` (`< 25ms`) credits back `TIMER_TICK_MS`.
/// - When a synthetic pre-`UseItem` `PosRot` is confirmed (`has_pending` or recently billed dup),
///   clears `saw_movement_this_tick` and `pending_post_action_ms` so subsequent in-tick
///   `sendPosition()` packets (`EntityAction`, `PlayerDigging`, `Animation`, etc.) on
///   `1.17–1.20.4` are never falsely flagged as `PostPacket`.
#[inline]
pub fn confirm_dup_posrot_use_item(player: &mut PlayerCheckData, now_ms: u64) {
    player.last_right_click_ms = player.last_right_click_ms.max(now_ms);
    player.unconfirmed_dup_posrot_ms = None;
    player.last_dup_posrot_ms = None;

    let has_pending = player
        .pending_dup_posrot_ms
        .is_some_and(|ts| now_ms.saturating_sub(ts) <= DUP_POSROT_CONFIRM_WINDOW_MS);
    let had_billed = player.last_dup_posrot_billed_ms > 0
        && now_ms.saturating_sub(player.last_dup_posrot_billed_ms) <= DUP_POSROT_CONFIRM_WINDOW_MS;

    if had_billed && player.last_dup_posrot_billed_delta > 0.0 {
        player.timer_balance_ms = (player.timer_balance_ms - player.last_dup_posrot_billed_delta)
            .max(TIMER_INITIAL_BALANCE_MS);
        player.last_dup_posrot_billed_ms = 0;
        if !has_pending {
            player.last_dup_posrot_billed_delta = 0.0;
        }
    }

    if has_pending {
        player.dup_posrot_refund_credit = true;
    }

    if has_pending || had_billed {
        player.saw_movement_this_tick = false;
        player.pending_post_action_ms = None;
    }
}

/// Returns `true` when the incoming movement packet at `now_ms` qualifies as a confirmed
/// `< 25ms` real-`Move` follow-up after a `1.17–1.20.6` start-of-tick stationary `PosRot`
/// (`PosRot(same_xyz) -> UseItem -> Move`).
#[inline]
pub fn is_confirmed_dup_posrot_followup(player: &PlayerCheckData, now_ms: u64) -> bool {
    let Some(pending_ms) = player.pending_dup_posrot_ms else {
        return false;
    };
    let within_followup = now_ms.saturating_sub(pending_ms) < DUP_POSROT_FOLLOWUP_MAX_MS;
    let confirmed = player.dup_posrot_refund_credit
        || (player.last_right_click_ms > 0
            && now_ms.saturating_sub(player.last_right_click_ms) <= DUP_POSROT_CONFIRM_WINDOW_MS);
    within_followup && confirmed
}

/// Evaluates exact-`50.0ms` bounded balance-bucket Timer and Blink burst detection.
///
/// Updates `player.last_move_packet_ms`, `player.timer_balance_ms`,
/// `player.blink_burst_buffer`, `player.timer_pause_credit_ms`,
/// `player.timer_pause_credit_expires_ms`, `player.last_was_dup_posrot`,
/// `player.pending_dup_posrot_ms`, `player.dup_posrot_refund_credit`,
/// `player.dup_posrot_count_this_tick`, and `player.move_tick_timestamps_ms`.
///
/// - On `protocol >= 755` (`1.17+`), handles BOTH same-tick (`Move -> PosRot`) and inverted
///   start-of-tick (`PosRot -> UseItem -> Move`) duplicate `PosRot` orderings with zero Timer
///   balance drift while still catching stationary 1.17+ Timer cheats.
/// - On normal 20 TPS play, this function performs zero heap allocations.
pub fn check_timer(
    player: &mut PlayerCheckData,
    now_ms: u64,
    has_position: bool,
    same_xyz_as_prev: bool,
    protocol: i32,
) -> Option<ProtocolFinding> {
    let airborne_117 = protocol >= PROTO_1_17 && !player.location.on_ground;
    let is_117_to_1206 = (PROTO_1_17..=PROTO_1_20_5).contains(&protocol);
    let dup_elapsed_cap_ms = if airborne_117 {
        65
    } else {
        DUP_POSROT_SAME_TICK_MAX_MS
    };
    let is_same_tick_stationary_pos = has_position
        && same_xyz_as_prev
        && player
            .last_move_packet_ms
            .is_some_and(|last| now_ms.saturating_sub(last) < dup_elapsed_cap_ms);

    // 1. 1.17+ right-click duplicate PosRot filter (same-tick ordering `Move -> PosRot`):
    //    - Up to 4 skips per real client tick when backed by a recent right-click.
    //    - At most 1 unconfirmed pre-UseItem skip per 1000ms on BOTH grounded and airborne
    //      1.17–1.20.6 packets, plus airborne 1.21+ packets (immediately re-armed when
    //      `confirm_dup_posrot_use_item` / `record_right_click` arrives).
    if protocol >= PROTO_1_17 && is_same_tick_stationary_pos {
        let confirmed_right_click = player.last_right_click_ms > 0
            && now_ms.saturating_sub(player.last_right_click_ms) <= DUP_POSROT_RIGHT_CLICK_WINDOW_MS;
        let can_skip_unconfirmed = !confirmed_right_click
            && (is_117_to_1206 || airborne_117)
            && player.dup_posrot_count_this_tick == 0
            && player
                .unconfirmed_dup_posrot_ms
                .is_none_or(|ts| now_ms.saturating_sub(ts) >= 1_000);
        let max_skips = if confirmed_right_click {
            DUP_POSROT_MAX_PER_TICK
        } else if can_skip_unconfirmed {
            1
        } else {
            0
        };
        if player.dup_posrot_count_this_tick < max_skips {
            if !confirmed_right_click {
                player.unconfirmed_dup_posrot_ms = Some(now_ms);
                player.last_dup_posrot_ms = Some(now_ms);
            }
            player.last_was_dup_posrot = true;
            player.dup_posrot_count_this_tick = player.dup_posrot_count_this_tick.saturating_add(1);
            return None;
        }
    }

    player.last_was_dup_posrot = false;
    // Only reset the per-tick duplicate counter once a genuine new tick (or moved packet) arrives,
    // so flooding >4 stationary PosRot packets after a right-click cannot re-arm the skip budget.
    if !is_same_tick_stationary_pos {
        player.dup_posrot_count_this_tick = 0;
    }
    player.last_dup_posrot_ms = None;
    if has_position {
        player.last_position_packet_ms = now_ms;
    }

    // 2. First packet after join initializes `last_move_packet_ms` while preserving existing
    //    `timer_balance_ms` (`0.0` on fresh join, `-150.0` after `reset_on_teleport`).
    let Some(last_ms) = player.last_move_packet_ms else {
        push_move_timestamp(&mut player.move_tick_timestamps_ms, now_ms);
        player.last_move_packet_ms = Some(now_ms);
        player.prev_move_packet_dt_ms = 50;
        player.last_dup_posrot_billed_ms = 0;
        player.last_dup_posrot_billed_delta = 0.0;
        player.pending_dup_posrot_ms = None;
        player.dup_posrot_refund_credit = false;
        return None;
    };

    let elapsed = now_ms.saturating_sub(last_ms);

    // Check whether this real `Move` immediately follows a confirmed start-of-tick 1.17+
    // duplicate `PosRot` (`PosRot(same_xyz) -> UseItem -> Move` within < 25ms).
    let dup_posrot_credited = is_confirmed_dup_posrot_followup(player, now_ms);
    let already_refunded_dup = if dup_posrot_credited && player.last_dup_posrot_billed_ms == 0 {
        player.last_dup_posrot_billed_delta.clamp(0.0, TIMER_TICK_MS)
    } else {
        0.0
    };
    player.pending_dup_posrot_ms = None;
    player.dup_posrot_refund_credit = false;

    // Inspect prior burst excess BEFORE pushing `now_ms` for rising-edge soft-Blink tracking.
    let prev_burst_excess_ms = if elapsed >= TIMER_PAUSE_GAP_MS || dup_posrot_credited {
        0.0
    } else {
        inspect_blink_window(&player.move_tick_timestamps_ms, last_ms).1
    };

    // Record timestamp for Blink burst inspection (coalescing credited dup PosRot + Move pair
    // into a single real-tick entry so repeated right-clicking never inflates Blink counts).
    if dup_posrot_credited {
        if let Some(back) = player.move_tick_timestamps_ms.back_mut() {
            *back = now_ms;
        } else {
            push_move_timestamp(&mut player.move_tick_timestamps_ms, now_ms);
        }
        player.prev_move_packet_dt_ms = player.prev_move_packet_dt_ms.saturating_add(elapsed);
    } else {
        push_move_timestamp(&mut player.move_tick_timestamps_ms, now_ms);
        player.prev_move_packet_dt_ms = elapsed;
    }
    player.last_move_packet_ms = Some(now_ms);

    // Expire stale pause credit before evaluating this tick.
    if now_ms > player.timer_pause_credit_expires_ms {
        player.timer_pause_credit_ms = 0.0;
        player.timer_pause_credit_expires_ms = 0;
    }

    // Contextual Blink tightening: keep 1900ms / 55-pkt tolerance for idle/lobby/post-TP TCP relay
    // stalls, while tightening pause credit to 900ms and paused moving bursts to 28 pkts during
    // active combat, bridging, or knockback windows.
    let combat_or_bridging =
        (player.last_attack_ms > 0 && now_ms.saturating_sub(player.last_attack_ms) <= 3_500)
            || (player.last_bridge_place_ms > 0
                && now_ms.saturating_sub(player.last_bridge_place_ms) <= 2_500)
            || player.kb_grace_ticks > 0
            || !player.pending_knockbacks.is_empty();
    let pause_cap = if combat_or_bridging {
        TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS
    } else {
        TIMER_MAX_PAUSE_CREDIT_MS
    };
    let paused_moving_cap = if combat_or_bridging {
        BLINK_ACTIVE_MAX_PAUSED_MOVING_PKTS
    } else {
        BLINK_MAX_PAUSED_MOVING_PACKETS_IN_WINDOW
    };
    // Clamp pre-banked idle credit when entering combat/bridging, without retroactively
    // destroying legitimately earned pause credit while an idle burst is already draining.
    if combat_or_bridging
        && player.timer_pause_burst_covered_ms == 0.0
        && player.timer_pause_credit_ms > pause_cap
    {
        player.timer_pause_credit_ms = pause_cap;
    }

    let mut pause_credit_covered = false;
    let prev_balance = player.timer_balance_ms;
    let prev_uncredited_burst_ms = player.timer_uncredited_burst_ms;

    // 3. Exact 50.0ms vanilla baseline with bounded non-double-dipping pause credit,
    //    inverted 1.17+ duplicate PosRot refund credit, and +0.4ms steady clock-skew leak.
    if dup_posrot_credited {
        let credit = (TIMER_TICK_MS - already_refunded_dup).max(0.0);
        let delta = TIMER_TICK_MS - (elapsed as f64) - credit;
        player.timer_balance_ms =
            (player.timer_balance_ms + delta).clamp(TIMER_BALANCE_MIN_MS, TIMER_BALANCE_MAX_MS);
    } else if elapsed >= TIMER_PAUSE_GAP_MS {
        let credit = ((elapsed - 50) as f64).min(pause_cap);
        player.timer_pause_credit_ms = (player.timer_pause_credit_ms + credit).min(pause_cap);
        player.timer_pause_credit_expires_ms = now_ms.saturating_add(TIMER_PAUSE_CREDIT_TTL_MS);
        player.timer_pause_burst_covered_ms = 0.0;
        player.timer_uncredited_burst_ms = 0.0;
        // Clamp balance change on the pause gap strictly to 0.0 (no double-dipping!).
    } else if now_ms <= player.timer_pause_credit_expires_ms
        && player.timer_pause_credit_ms > 0.0
        && elapsed < 50
    {
        let shortfall = (50 - elapsed) as f64;
        let used = shortfall.min(player.timer_pause_credit_ms);
        player.timer_pause_credit_ms = (player.timer_pause_credit_ms - used).max(0.0);
        if player.timer_pause_credit_ms == 0.0 {
            player.timer_pause_credit_expires_ms = 0;
        }
        let rem_delta = shortfall - used;
        player.timer_pause_burst_covered_ms += used;
        player.timer_uncredited_burst_ms += rem_delta;
        pause_credit_covered = rem_delta <= 1e-9;
        player.timer_balance_ms =
            (player.timer_balance_ms + rem_delta).clamp(TIMER_BALANCE_MIN_MS, TIMER_BALANCE_MAX_MS);
    } else {
        let delta = TIMER_TICK_MS - (elapsed as f64);
        player.timer_balance_ms =
            (player.timer_balance_ms + delta).clamp(TIMER_BALANCE_MIN_MS, TIMER_BALANCE_MAX_MS);
        if elapsed < 40 && delta > 0.0 {
            player.timer_uncredited_burst_ms += delta;
        }
        // Gentle positive leak on normal steady ticks (`45..=55ms`) so `+0.5%` hardware clock
        // skew never creeps to `220ms`, while `>= 1.03x` Timer (`+1.5ms/tick`) still triggers.
        if (45..=55).contains(&elapsed) && player.timer_balance_ms > 0.0 {
            player.timer_balance_ms =
                (player.timer_balance_ms - TIMER_CLOCK_SKEW_LEAK_MS).max(0.0);
        }
        // Gently drain unused pause credit on steady normal ticks (`40..=75ms`) so a brief stall
        // cannot grant multi-second immunity to `PostPacket` or `AutoClicker`, without wiping
        // earned credit by full `elapsed` or draining on slow/jittered relay ticks (`76..149ms`).
        if (40..=POST_PACKET_MAX_PREV_DT_MS).contains(&elapsed) && player.timer_pause_credit_ms > 0.0 {
            player.timer_pause_credit_ms =
                (player.timer_pause_credit_ms - TIMER_PAUSE_CREDIT_STEADY_DRAIN_MS).max(0.0);
            if player.timer_pause_credit_ms == 0.0 {
                player.timer_pause_credit_expires_ms = 0;
            }
        }
    }

    // Track 1.17+ stationary duplicate PosRot candidates (both same-tick billed deltas and
    // inverted start-of-tick `elapsed <= 120ms` packets) so `confirm_dup_posrot_use_item` can
    // refund or arm the `< 25ms` follow-up Move credit.
    let billed_delta = (player.timer_balance_ms - prev_balance).max(0.0);
    if !dup_posrot_credited && protocol >= PROTO_1_17 && is_same_tick_stationary_pos && billed_delta > 0.0 {
        player.last_dup_posrot_billed_ms = now_ms;
        player.last_dup_posrot_billed_delta = billed_delta;
    } else {
        player.last_dup_posrot_billed_ms = 0;
        player.last_dup_posrot_billed_delta = 0.0;
    }
    if !dup_posrot_credited
        && protocol >= PROTO_1_17
        && has_position
        && same_xyz_as_prev
        && elapsed <= DUP_POSROT_CONFIRM_WINDOW_MS
    {
        player.pending_dup_posrot_ms = Some(now_ms);
    }

    // 4. Blink / freeze-burst detector:
    //    (a) >= 25 movement packets in 100ms without pause credit covering the burst, OR
    //    (b) > 3000ms accumulated excess burst tick-time (instant trigger), OR
    //    (c) repeated uncredited (`!pause_covers`) 700..=3000ms burst episodes (`blink_burst_buffer >= 1.9`), OR
    //    (d) moving burst: >= 20 position packets in 100ms when unpaused (no pause coverage), or
    //        >= `paused_moving_cap` (55 idle / 28 combat-bridging; or `>= 20` with
    //        `blink_burst_buffer >= 1.9`) when backed by pause credit (prevents a single 1150ms
    //        HK TCP-relay RTO stall during combat from firing zero-buffer Blink while still
    //        catching repeated combat Blinks and single >= 28-pkt combat Blinks immediately).
    let (count_100ms, burst_excess_ms) =
        inspect_blink_window(&player.move_tick_timestamps_ms, now_ms);
    if !dup_posrot_credited
        && (40..TIMER_PAUSE_GAP_MS).contains(&elapsed)
        && count_100ms < BLINK_MAX_MOVING_PACKETS_IN_WINDOW
    {
        player.timer_pause_burst_covered_ms = 0.0;
        player.timer_uncredited_burst_ms = 0.0;
    }
    let pause_tail_grace = player.timer_pause_burst_covered_ms > 0.0
        && player.timer_uncredited_burst_ms <= BLINK_PAUSE_TAIL_JITTER_MS;
    let pause_covers = pause_credit_covered
        || pause_tail_grace
        || (player.timer_pause_credit_ms > 0.0 && now_ms <= player.timer_pause_credit_expires_ms);
    let in_burst_tick = !dup_posrot_credited && elapsed < 35;
    let crossed_pause_tail = player.timer_pause_burst_covered_ms > 0.0
        && prev_uncredited_burst_ms <= BLINK_PAUSE_TAIL_JITTER_MS
        && player.timer_uncredited_burst_ms > BLINK_PAUSE_TAIL_JITTER_MS;
    let crossed_soft_blink = in_burst_tick
        && !pause_covers
        && count_100ms >= 4
        && (BLINK_SOFT_BURST_EXCESS_MS..=BLINK_MAX_BURST_EXCESS_MS).contains(&burst_excess_ms)
        && (prev_burst_excess_ms < BLINK_SOFT_BURST_EXCESS_MS || crossed_pause_tail);
    if crossed_soft_blink {
        player.blink_burst_buffer = (player.blink_burst_buffer + 1.0).min(10.0);
    } else if (40..TIMER_PAUSE_GAP_MS).contains(&elapsed)
        && burst_excess_ms < BLINK_SOFT_BURST_EXCESS_MS
        && player.blink_burst_buffer > 0.0
    {
        player.blink_burst_buffer =
            (player.blink_burst_buffer - BLINK_BURST_CLEAN_TICK_DECAY).max(0.0);
    }

    let unpaused_burst =
        in_burst_tick && count_100ms >= BLINK_MAX_PACKETS_IN_WINDOW && !pause_covers;
    let oversized_burst = in_burst_tick && burst_excess_ms > BLINK_MAX_BURST_EXCESS_MS;
    let soft_blink_triggered =
        crossed_soft_blink && player.blink_burst_buffer >= BLINK_BURST_TRIGGER_BUFFER;
    let pause_backed = pause_covers || player.timer_pause_burst_covered_ms > 0.0;
    let moving_burst = in_burst_tick
        && has_position
        && if pause_backed {
            count_100ms >= paused_moving_cap
                || (count_100ms >= BLINK_MAX_MOVING_PACKETS_IN_WINDOW
                    && player.blink_burst_buffer >= BLINK_BURST_TRIGGER_BUFFER)
        } else {
            count_100ms >= BLINK_MAX_MOVING_PACKETS_IN_WINDOW
        };
    if unpaused_burst || oversized_burst || soft_blink_triggered || moving_burst {
        player.move_tick_timestamps_ms.clear();
        player.move_tick_timestamps_ms.push_back(now_ms);
        player.timer_pause_credit_ms = 0.0;
        player.timer_pause_credit_expires_ms = 0;
        player.timer_pause_burst_covered_ms = 0.0;
        player.timer_uncredited_burst_ms = 0.0;
        player.blink_burst_buffer = 0.0;
        if player.timer_balance_ms >= TIMER_TRIGGER_BALANCE_MS {
            player.timer_balance_ms = (player.timer_balance_ms - TIMER_DRAIN_MS).min(80.0);
        }
        return Some(ProtocolFinding {
            check: CheckType::Timer,
            vl: 3.0,
            detail_en: format!(
                "Blink freeze-burst detected (pkts_100ms={count_100ms}, burst_excess={burst_excess_ms:.0}ms)"
            ),
            detail_zh: format!(
                "疑似瞬移/冻结爆发 Blink (100ms发包={count_100ms}, 爆发累计={burst_excess_ms:.0}ms)"
            ),
            force_cancel: false,
        });
    }

    // 5. Exact-50ms balance bucket trigger (catches sustained 1.03x+ Timer cleanly).
    if player.timer_balance_ms >= TIMER_TRIGGER_BALANCE_MS {
        let observed_balance = player.timer_balance_ms;
        player.timer_balance_ms -= TIMER_DRAIN_MS;
        return Some(ProtocolFinding {
            check: CheckType::Timer,
            vl: 2.0,
            detail_en: format!(
                "Sustained abnormal packet rate (balance={observed_balance:.1}ms)"
            ),
            detail_zh: format!("持续发包速率异常 (时间余额={observed_balance:.1}ms)"),
            force_cancel: false,
        });
    }

    None
}

/// Validates movement coordinates and rotation angles against NaN/Inf, out-of-bounds,
/// and illegal pitch (`|pitch| > 90.001`).
#[inline]
pub fn check_movement_bad_packets(loc: &Location) -> Option<ProtocolFinding> {
    if !loc.x.is_finite()
        || !loc.y.is_finite()
        || !loc.z.is_finite()
        || !loc.yaw.is_finite()
        || !loc.pitch.is_finite()
        || loc.x.abs() > MAX_HORIZ_COORD
        || loc.z.abs() > MAX_HORIZ_COORD
        || loc.y.abs() > MAX_VERT_COORD
        || loc.yaw.abs() > MAX_ABS_YAW
    {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!(
                "Invalid movement coordinates or rotation ({:.2}, {:.2}, {:.2}, yaw={:.2}, pitch={:.2})",
                loc.x, loc.y, loc.z, loc.yaw, loc.pitch
            ),
            detail_zh: format!(
                "非法移动坐标或俯仰角 ({:.2}, {:.2}, {:.2}, pitch={:.2})",
                loc.x, loc.y, loc.z, loc.pitch
            ),
            force_cancel: true,
        });
    }

    if loc.pitch.abs() > MAX_ABS_PITCH {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!("Invalid pitch angle (pitch={:.2})", loc.pitch),
            detail_zh: format!("非法俯仰角 (pitch={:.2})", loc.pitch),
            force_cancel: true,
        });
    }

    None
}

/// Validates hotbar slot selection (`HeldItemChange`) for out-of-range slots and buffered
/// `DuplicateSlot` detection (ignoring duplicates while a server slot change is pending).
#[inline]
pub fn check_held_slot_bad_packets(
    player: &mut PlayerCheckData,
    slot: i16,
) -> Option<ProtocolFinding> {
    if !(0..=8).contains(&slot) {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!("Invalid hotbar slot={slot}"),
            detail_zh: format!("非法快捷栏槽位 slot={slot}"),
            force_cancel: true,
        });
    }

    if player.last_held_slot == Some(slot) {
        if player.pending_server_slot_change {
            return None;
        }
        player.dup_slot_buffer = (player.dup_slot_buffer + 1.0).min(10.0);
        if player.dup_slot_buffer >= DUP_SLOT_TRIGGER_BUFFER {
            player.dup_slot_buffer = DUP_SLOT_RESET_BUFFER;
            return Some(ProtocolFinding {
                check: CheckType::BadPackets,
                vl: 1.0,
                detail_en: format!("Duplicate hotbar slot packet (DuplicateSlot slot={slot})"),
                detail_zh: format!("重复发送相同快捷栏槽位包 (DuplicateSlot slot={slot})"),
                force_cancel: false,
            });
        }
        return None;
    }

    player.last_held_slot = Some(slot);
    player.dup_slot_buffer = (player.dup_slot_buffer - 0.5).max(0.0);
    None
}

/// Validates client `PlayerAbilities` flight requests against server-granted `allow_flying`.
#[inline]
pub fn check_flight_ability_bad_packets(
    allow_flying: bool,
    requested_flying: bool,
) -> Option<ProtocolFinding> {
    if requested_flying && !allow_flying {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: "Spoofed flying ability without flight permission".to_string(),
            detail_zh: "未获飞行许可却伪造飞行能力状态".to_string(),
            force_cancel: true,
        });
    }
    None
}

/// Rejects self-targeting `UseEntity(Attack)` packets regardless of PvP settings.
#[inline]
pub fn check_self_attack_bad_packets(
    attacker_uuid: Uuid,
    victim_uuid: Option<Uuid>,
) -> Option<ProtocolFinding> {
    if victim_uuid == Some(attacker_uuid) {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: "Attempted to attack self".to_string(),
            detail_zh: "尝试攻击自己".to_string(),
            force_cancel: true,
        });
    }
    None
}

/// Validates `PlayerDigging` status and block face against protocol-version bounds.
///
/// Allows `status 0..=6` on `protocol < 774` (preserving `1.9+` offhand swap and proxy
/// compatibility) and `0..=7` (`STAB`) on `protocol >= 774`. Block-mining statuses (`0..=2`)
/// must carry a valid cardinal face (`0..=5`).
#[inline]
pub fn check_dig_bad_packets(status: u8, face: u8, protocol: i32) -> Option<ProtocolFinding> {
    let max_status = if protocol >= PROTO_1_21_11 {
        dig_status::STAB
    } else {
        dig_status::SWAP_ITEM_WITH_OFFHAND
    };

    if status > max_status || (status <= dig_status::FINISH && face > 5) {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!("Invalid digging packet status={status} face={face}"),
            detail_zh: format!("非法挖掘包 status={status} face={face}"),
            force_cancel: true,
        });
    }

    None
}

/// Validates `PlayerBlockPlacement` face (`0..=5` or `255` for air-use) and optional
/// click cursor coordinates (`cx`/`cz` in `[-0.01, 1.01]`, `cy` in `[-0.01, 1.51]` to allow
/// opening/open Shulker Boxes whose hitbox reaches `1.5` blocks on `1.11–26.4.1`).
#[inline]
pub fn check_place_face_and_cursor_bad_packets(
    face: u8,
    cursor: Option<(f32, f32, f32)>,
) -> Option<ProtocolFinding> {
    if face > 5 && face != 255 {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!("Invalid block place face={face}"),
            detail_zh: format!("非法放置朝向 face={face}"),
            force_cancel: true,
        });
    }

    if let Some((cx, cy, cz)) = cursor {
        let is_bad_xz = |v: f32| !v.is_finite() || !(-0.01..=1.01).contains(&v);
        let is_bad_y = !cy.is_finite() || !(-0.01..=1.51).contains(&cy);
        if is_bad_xz(cx) || is_bad_y || is_bad_xz(cz) {
            return Some(ProtocolFinding {
                check: CheckType::BadPackets,
                vl: 2.0,
                detail_en: format!("Invalid block place cursor ({cx:.3}, {cy:.3}, {cz:.3})"),
                detail_zh: format!("非法方块放置点击坐标 ({cx:.3}, {cy:.3}, {cz:.3})"),
                force_cancel: true,
            });
        }
    }

    None
}

/// Translates [`TxPongAnomaly`] diagnostics from [`crate::transaction::TransactionTracker`]
/// into structured `BadPackets` findings.
#[inline]
pub fn check_transaction_anomaly(anomaly: &TxPongAnomaly) -> Option<ProtocolFinding> {
    match *anomaly {
        TxPongAnomaly::None => None,
        TxPongAnomaly::UnknownOrDuplicateId(id) => Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 1.5,
            detail_en: format!("Invalid or duplicate transaction pong (id={id})"),
            detail_zh: format!("无效或重复的事务回包 (id={id})"),
            force_cancel: false,
        }),
        TxPongAnomaly::OutOfOrder { expected_min, got } => Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!(
                "Out-of-order transaction pong (expected={expected_min}, got={got})"
            ),
            detail_zh: format!("事务回包乱序 (预期={expected_min}, 实际={got})"),
            force_cancel: false,
        }),
        TxPongAnomaly::PingSpoof {
            keepalive_ms,
            tx_rtt_ms,
        } => Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!(
                "PingSpoof detected (KeepAlive={keepalive_ms}ms vs Transaction RTT={tx_rtt_ms}ms)"
            ),
            detail_zh: format!(
                "疑似伪造延迟 PingSpoof (KeepAlive={keepalive_ms}ms vs 事务RTT={tx_rtt_ms}ms)"
            ),
            force_cancel: false,
        }),
        TxPongAnomaly::UnacceptedTransaction(id) => Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!("Unaccepted transaction pong (id={id}, accepted=false)"),
            detail_zh: format!("事务确认包被客户端拒绝 (id={id}, accepted=false)"),
            force_cancel: false,
        }),
    }
}

/// Validates `ClickWindow` protocol bounds and detects `InventoryMove` (clicking container or
/// inventory slots while sprinting or applying active WASD movement without knockback,
/// open-window latency grace, or slippery/liquid inertia).
pub fn check_inventory_click_bad_packets(
    player: &mut PlayerCheckData,
    window_id: u8,
    slot: i16,
    button: i8,
    mode: i8,
    now_ms: u64,
) -> Option<ProtocolFinding> {
    if !(0..=6).contains(&mode) || (slot < -1 && slot != -999) {
        return Some(ProtocolFinding {
            check: CheckType::BadPackets,
            vl: 2.0,
            detail_en: format!(
                "Invalid inventory click packet (window={window_id} slot={slot} button={button} mode={mode})"
            ),
            detail_zh: format!(
                "非法背包点击包 (window={window_id} slot={slot} button={button} mode={mode})"
            ),
            force_cancel: true,
        });
    }

    let taking_kb = player.kb_grace_ticks > 0
        || !player.pending_knockbacks.is_empty()
        || !player.confirmed_kbs.is_empty();
    let open_grace_ms =
        (player.tx_tracker.effective_rtt_ms(player.ping_ms) as u64 + 150).max(200);
    let in_open_window_grace = player.open_window_since_ms > 0
        && now_ms.saturating_sub(player.open_window_since_ms) < open_grace_ms;
    let slippery_or_liquid = player.ice_ticks > 0
        || player.air_ice_ticks > 0
        || player.pred_was_on_ice
        || player.pred_was_in_water
        || player.pred_was_in_lava;

    let last_pos_ts = player
        .last_position_packet_ms
        .max(player.last_movement_packet_ms);
    let last_pos_age = if last_pos_ts > 0 {
        now_ms.saturating_sub(last_pos_ts)
    } else if let Some(last) = player.last_move_packet_ms {
        now_ms.saturating_sub(last)
    } else {
        0
    };
    let cur_horiz = if last_pos_age > INV_MOVE_STALE_POS_MS {
        0.0
    } else {
        player.velocity.0.hypot(player.velocity.2)
    };
    // Require active non-decelerating grounded input (`cur > prev * 0.60 + 0.015`): normal
    // sprint or Speed-II key release decays by `0.546x` per tick, whereas active `InventoryMove`
    // holds or accelerates speed. Passive mid-air coasting (`!on_ground && !sprinting`) is also
    // ignored.
    let active_grounded_move = player.location.on_ground
        && cur_horiz > INV_MOVE_MIN_SPEED
        && cur_horiz > player.prev_horiz_speed * INV_MOVE_DECEL_FACTOR + INV_MOVE_DECEL_MARGIN;

    if slot != -999
        && !taking_kb
        && !in_open_window_grace
        && !slippery_or_liquid
        && (player.sprinting || active_grounded_move)
    {
        // Strict per-tick dedup: accumulate `inv_move_buffer` at most once per client tick.
        if player.client_tick_counter > 0
            && player.last_inv_move_client_tick == player.client_tick_counter
        {
            return None;
        }
        player.last_inv_move_client_tick = player.client_tick_counter;
        player.inv_move_buffer = (player.inv_move_buffer + 1.0).min(10.0);
        if player.inv_move_buffer >= INV_MOVE_TRIGGER_BUFFER {
            player.inv_move_buffer = (player.inv_move_buffer - 1.0).max(0.0);
            return Some(ProtocolFinding {
                check: CheckType::BadPackets,
                vl: 2.0,
                detail_en: format!(
                    "InventoryMove detected (window={window_id} slot={slot} sprint={} speed={cur_horiz:.3})",
                    player.sprinting
                ),
                detail_zh: format!(
                    "背包移动异常 InventoryMove (window={window_id} slot={slot} 疾跑={} 速度={cur_horiz:.3})",
                    player.sprinting
                ),
                force_cancel: true,
            });
        }
    } else {
        player.inv_move_buffer = (player.inv_move_buffer - 0.5).max(0.0);
    }

    None
}

/// Records candidate `1.8.9–1.20.4` (`protocol < 766`) `PostPacket` action-after-movement
/// anomalies for confirmation on the subsequent movement packet via
/// [`resolve_pending_post_packet_on_move`].
///
/// Vanilla `1.8.9–1.20.4` clients send action packets (`UseEntity`, `EntityAction`,
/// `HeldItemChange`, `Animation`, `PlayerDigging`, plus `< 1.17` `PlayerBlockPlacement` and
/// `UseEntityInteract`, and `< 1.13` `ClickWindow`) *before* the tick's movement packet:
/// - `ClickWindow` is exempt on `1.13+` (`protocol >= 393`) where LWJGL3 `glfwPollEvents()` runs
///   on render frames legitimately after `tick()`.
/// - `PlayerBlockPlacement` and `UseEntityInteract` are exempt on `1.17+` (`protocol >= 755`)
///   because vanilla `1.17–1.20.4` `useItem` emits a synthetic `PosRot` immediately before
///   right-click placement / entity interaction.
/// - `PlayerDigging` and `EntityAction` remain enforced across all `< 1.20.5` (`< 766`) clients.
///
/// Deferring buffer increment until the next `Move` arrives eliminates frame-hitch
/// (`elapsedTicks >= 2`) and WiFi TCP-coalescing false positives.
pub fn check_post_packet(
    player: &mut PlayerCheckData,
    now_ms: u64,
    protocol: i32,
    packet_name: &'static str,
) -> Option<ProtocolFinding> {
    if protocol >= PROTO_1_20_5 || player.protocol_version >= PROTO_1_20_5 {
        return None;
    }
    if packet_name == "ClickWindow"
        && (protocol >= PROTO_1_13 || player.protocol_version >= PROTO_1_13)
    {
        return None;
    }
    if matches!(packet_name, "PlayerBlockPlacement" | "UseEntityInteract")
        && (protocol >= PROTO_1_17 || player.protocol_version >= PROTO_1_17)
    {
        return None;
    }

    // Do not accumulate PostPacket during an active GC-freeze/lag catch-up burst where
    // adjacent ticks legitimately arrive within milliseconds of each other over TCP.
    let in_pause_catchup =
        player.timer_pause_credit_ms > 0.0 && now_ms <= player.timer_pause_credit_expires_ms;
    if in_pause_catchup {
        return None;
    }

    let dt = now_ms.saturating_sub(player.last_movement_packet_ms);
    if player.saw_movement_this_tick && dt <= POST_PACKET_MAX_DELTA_MS {
        // WiFi / TCP coalescing guard: only consider when the preceding movement packet arrived on
        // a normal interval (<= 75ms), not right after a delayed/coalesced gap.
        if player.prev_move_packet_dt_ms > POST_PACKET_MAX_PREV_DT_MS {
            return None;
        }
        // Per-tick dedup: capture at most one pending post-move action per client tick, awaiting
        // next-Move confirmation (`gap_to_next_move >= 35ms`).
        if player.pending_post_action_ms.is_none()
            && (player.client_tick_counter == 0
                || player.last_post_counted_client_tick != player.client_tick_counter)
        {
            player.pending_post_action_ms = Some(now_ms);
            player.pending_post_action_tick = player.client_tick_counter;
        }
    } else {
        player.saw_movement_this_tick = false;
        player.post_packet_buffer = (player.post_packet_buffer - 0.5).max(0.0);
    }

    None
}

/// Resolves a pending `PostPacket` candidate when the NEXT movement packet arrives at `now_ms`.
///
/// - If `gap_to_next_move >= 35ms`, confirms the action was genuinely sent right after tick `T`'s
///   `Move` (not at the start of a coalesced tick `T+1`), increments `post_packet_buffer` once
///   per `pending_post_action_tick`, and emits `BadPackets (PostPacket)` at `>= 5.0`.
/// - If `gap_to_next_move < 35ms`, treats the sequence as a legitimate frame hitch
///   (`elapsedTicks >= 2`) or TCP coalescing burst, decays `post_packet_buffer` by `0.5`, and
///   emits nothing.
pub fn resolve_pending_post_packet_on_move(
    player: &mut PlayerCheckData,
    now_ms: u64,
) -> Option<ProtocolFinding> {
    let Some(action_ms) = player.pending_post_action_ms.take() else {
        // Decay buffer gently on clean movement ticks with no post-move action so occasional
        // sparse packets across long play sessions never accumulate indefinitely, while sustained
        // PostPacket cheats (every tick or every 2–3 ticks) still trigger cleanly.
        if player.post_packet_buffer > 0.0 {
            player.post_packet_buffer = (player.post_packet_buffer - 0.15).max(0.0);
        }
        return None;
    };
    if player.protocol_version >= PROTO_1_20_5 {
        return None;
    }

    let in_pause_catchup =
        player.timer_pause_credit_ms > 0.0 && now_ms <= player.timer_pause_credit_expires_ms;
    if in_pause_catchup {
        return None;
    }

    let gap_to_next_move = now_ms.saturating_sub(action_ms);
    if gap_to_next_move >= POST_PACKET_MIN_NEXT_MOVE_GAP_MS {
        if player.pending_post_action_tick > 0
            && player.last_post_counted_client_tick == player.pending_post_action_tick
        {
            return None;
        }
        player.last_post_counted_client_tick = player.pending_post_action_tick;
        player.post_packet_buffer = (player.post_packet_buffer + 1.0).min(16.0);
        if player.post_packet_buffer >= POST_PACKET_TRIGGER_BUFFER {
            player.post_packet_buffer = (player.post_packet_buffer - POST_PACKET_DRAIN).max(0.0);
            return Some(ProtocolFinding {
                check: CheckType::BadPackets,
                vl: 1.5,
                detail_en: format!(
                    "Post-movement packet order anomaly (PostPacket, next_move_gap={gap_to_next_move}ms)"
                ),
                detail_zh: format!(
                    "动作发包顺序异常 (PostPacket, 距下一次移动={gap_to_next_move}ms)"
                ),
                force_cancel: false,
            });
        }
    } else {
        player.post_packet_buffer = (player.post_packet_buffer - 0.5).max(0.0);
    }

    None
}

/// Returns `true` on protocol versions where vanilla strictly cancels active sprint when
/// using an item (`< 1.14` and `1.21.4`; excludes `1.14–1.21.3` MC-152728 & `1.21.5+` 25w04a revert).
#[inline]
fn protocol_cancels_sprint_on_item_use(protocol: i32) -> bool {
    protocol < 477 || protocol == 769
}

/// Detects protocol-level `NoSlow-SprintUse`: maintaining sprint state while continuously
/// using an item (eating, drinking, drawing a bow, blocking) for `>= 150ms`.
///
/// Active only on protocol versions where vanilla strictly cancels sprint on item use
/// (`< 1.14` and `1.21.4`; returns `None` on `1.14–1.21.3` MC-152728 and `1.21.5+` 25w04a
/// revert where vanilla clients keep `sprinting == true` while slowed to `0.2x`).
/// Uses `player.noslow_proto_buffer` independently of prediction's `noslow_buffer`, exempts
/// `1.13+` underwater swimming (`START_SPRINTING` required to hold swim pose), and exempts
/// the RTT-adjusted 32-tick consume-end transition for consumables.
pub fn check_noslow_protocol(
    player: &mut PlayerCheckData,
    now_ms: u64,
) -> Option<ProtocolFinding> {
    if !protocol_cancels_sprint_on_item_use(player.protocol_version) {
        return None;
    }

    let use_duration_ms = now_ms.saturating_sub(player.using_item_since_ms);
    let underwater_113_swim =
        player.protocol_version >= PROTO_1_13 && player.pred_was_in_water;
    let consumable_finish_grace = if player.last_using_item_is_consumable {
        let rtt_margin =
            (player.tx_tracker.effective_rtt_ms(player.ping_ms) as u64).saturating_add(150);
        let finish_cutoff_ms = (NOSLOW_CONSUMABLE_TICKS * 50u64).saturating_sub(rtt_margin);
        use_duration_ms >= finish_cutoff_ms
    } else {
        false
    };

    if player.using_item
        && player.sprinting
        && use_duration_ms >= NOSLOW_MIN_USE_MS
        && !underwater_113_swim
        && !consumable_finish_grace
    {
        player.noslow_proto_buffer = (player.noslow_proto_buffer + 1.0).min(10.0);
        if player.noslow_proto_buffer >= NOSLOW_TRIGGER_BUFFER {
            player.noslow_proto_buffer = (player.noslow_proto_buffer - 1.5).max(0.0);
            return Some(ProtocolFinding {
                check: CheckType::Speed,
                vl: 2.0,
                detail_en: format!(
                    "NoSlow-SprintUse: sprinting while using item ({use_duration_ms}ms)"
                ),
                detail_zh: format!(
                    "使用物品时持续疾跑 (NoSlow-SprintUse, 持续={use_duration_ms}ms)"
                ),
                force_cancel: false,
            });
        }
    } else {
        player.noslow_proto_buffer = (player.noslow_proto_buffer - 0.5).max(0.0);
    }

    None
}

/// Detects protocol-level `NoSlow-SprintStart`: receiving `EntityAction(StartSprinting)` while
/// the player is actively using an item (`player.using_item`).
///
/// Vanilla clients cannot initiate sprint while using an item except during `1.13+` underwater
/// swimming, Creative/Spectator/flying states, the first `< 50ms` packet-ordering boundary, or
/// the RTT-adjusted `>= 1500ms` 32-tick consumable finish transition.
pub fn check_noslow_sprint_start(
    player: &mut PlayerCheckData,
    now_ms: u64,
    underwater_113_swim: bool,
) -> Option<ProtocolFinding> {
    if !player.using_item
        || player.exempt
        || player.exempt_ticks > 0
        || player.timer_stall_grace_ticks > 0
    {
        return None;
    }
    let is_creative_or_spectator =
        player.is_flying || matches!(player.gamemode, GameMode::Creative | GameMode::Spectator);
    let is_underwater_113 =
        underwater_113_swim || (player.protocol_version >= PROTO_1_13 && player.pred_was_in_water);
    if is_underwater_113 || is_creative_or_spectator {
        return None;
    }

    let use_dur = now_ms.saturating_sub(player.using_item_since_ms);
    if use_dur < NOSLOW_SPRINT_START_MIN_USE_MS {
        return None;
    }

    let is_consumable =
        player.last_use_kind == ItemUseKind::Consumable || player.last_using_item_is_consumable;
    if is_consumable {
        let rtt_margin =
            (player.tx_tracker.effective_rtt_ms(player.ping_ms) as u64).saturating_add(100);
        let finish_cutoff_ms = (NOSLOW_CONSUMABLE_TICKS * 50u64).saturating_sub(rtt_margin);
        if use_dur >= finish_cutoff_ms {
            return None;
        }
    }

    player.noslow_cycle_buffer = (player.noslow_cycle_buffer + 1.0).min(10.0);
    if player.noslow_cycle_buffer >= NOSLOW_SPRINT_START_TRIGGER_BUFFER {
        player.noslow_cycle_buffer = NOSLOW_SPRINT_START_RESET_BUFFER;
        return Some(ProtocolFinding {
            check: CheckType::Speed,
            vl: 2.0,
            detail_en: format!(
                "Speed (NoSlow-SprintStart): started sprinting while using item ({use_dur}ms)"
            ),
            detail_zh: format!(
                "使用物品期间重新疾跑 (NoSlow-SprintStart, 持续={use_dur}ms)"
            ),
            force_cancel: false,
        });
    }

    None
}

/// Detects short-window `NoSlow-PacketCycle` when an item-use pulse ends (`set_using_item(false)`),
/// catching hacked clients that rapidly toggle item use every 1–4 ticks (`40..=220ms`) while
/// maintaining sprint and horizontal speed `> 0.18` blocks/tick to evade the `150ms` sustained
/// `NoSlow-SprintUse` gate.
///
/// Active only on protocol versions where vanilla strictly cancels sprint on item use
/// (`< 1.14` and `1.21.4`; returns `None` on `1.14–1.21.3` MC-152728 and `1.21.5+` 25w04a revert).
/// Must be called from `set_using_item(false)` BEFORE resetting `player.using_item`,
/// `player.using_item_since_ms`, and `player.use_pulse_*`.
pub fn check_noslow_packet_cycle_on_release(
    player: &mut PlayerCheckData,
    now_ms: u64,
    underwater_113_swim: bool,
) -> Option<ProtocolFinding> {
    if !protocol_cancels_sprint_on_item_use(player.protocol_version) {
        return None;
    }
    if !player.using_item
        || player.exempt
        || player.exempt_ticks > 0
        || player.timer_stall_grace_ticks > 0
    {
        return None;
    }
    let is_creative_or_spectator =
        player.is_flying || matches!(player.gamemode, GameMode::Creative | GameMode::Spectator);
    let is_underwater_113 =
        underwater_113_swim || (player.protocol_version >= PROTO_1_13 && player.pred_was_in_water);
    let use_dur = now_ms.saturating_sub(player.using_item_since_ms);

    if !is_underwater_113
        && !is_creative_or_spectator
        && player.use_pulse_kept_sprint
        && player.use_pulse_move_ticks >= 1
        && player.use_pulse_max_horiz > NOSLOW_CYCLE_MIN_HORIZ_SPEED
        && (NOSLOW_CYCLE_MIN_USE_MS..=NOSLOW_CYCLE_MAX_USE_MS).contains(&use_dur)
    {
        player.noslow_cycle_buffer = (player.noslow_cycle_buffer + 1.0).min(10.0);
        if player.noslow_cycle_buffer >= NOSLOW_CYCLE_TRIGGER_BUFFER {
            player.noslow_cycle_buffer = (player.noslow_cycle_buffer - NOSLOW_CYCLE_DRAIN).max(0.0);
            return Some(ProtocolFinding {
                check: CheckType::Speed,
                vl: 2.0,
                detail_en: format!(
                    "Speed (NoSlow-PacketCycle): rapid sprint item-use pulse ({use_dur}ms, ticks={}, speed={:.3})",
                    player.use_pulse_move_ticks, player.use_pulse_max_horiz
                ),
                detail_zh: format!(
                    "高频使用物品保疾跑循环 (NoSlow-PacketCycle, 持续={use_dur}ms, ticks={}, 速度={:.3})",
                    player.use_pulse_move_ticks, player.use_pulse_max_horiz
                ),
                force_cancel: false,
            });
        }
    } else if !player.use_pulse_kept_sprint && use_dur >= NOSLOW_CYCLE_DECAY_MIN_USE_MS {
        player.noslow_cycle_buffer = (player.noslow_cycle_buffer - 0.5).max(0.0);
    }

    None
}

/// Appends `now_ms` to the player's bounded movement timestamp deque.
///
/// Retains up to [`NORMAL_TICK_TIMESTAMPS`] entries during normal 20 TPS play (keeping the
/// 1000ms 20-tick span intact for sparse-packet checks), while allowing temporary expansion up
/// to [`MAX_BURST_TIMESTAMPS`] for packets packed inside the last `1000ms` so Blink bursts
/// can be accurately counted without unbounded memory growth.
#[inline]
fn push_move_timestamp(timestamps: &mut VecDeque<u64>, now_ms: u64) {
    timestamps.push_back(now_ms);
    while timestamps.len() > MAX_BURST_TIMESTAMPS
        || (timestamps.len() > NORMAL_TICK_TIMESTAMPS
            && timestamps
                .front()
                .is_some_and(|&front| now_ms.saturating_sub(front) > 1000))
    {
        timestamps.pop_front();
    }
}

/// Scans recent movement timestamps without heap allocation to compute:
/// - `count_100ms`: packets received within `[now_ms - 100ms ..= now_ms]`, and
/// - `burst_excess_ms`: accumulated excess client-tick time (`50ms * intervals - wall_span`)
///   over the current contiguous (no `>= 150ms` pause gap) burst within the last `1000ms`.
#[inline]
fn inspect_blink_window(timestamps: &VecDeque<u64>, now_ms: u64) -> (usize, f64) {
    let mut count_100ms: usize = 0;
    let mut burst_count: usize = 0;
    let mut burst_oldest_ts: u64 = now_ms;
    let mut prev_newer_ts: Option<u64> = None;
    let mut in_contiguous_burst = true;

    for &ts in timestamps.iter().rev() {
        let age = now_ms.saturating_sub(ts);
        if age <= BLINK_WINDOW_MS {
            count_100ms += 1;
        }
        if in_contiguous_burst {
            if age > 1000 {
                in_contiguous_burst = false;
            } else if let Some(newer) = prev_newer_ts {
                if newer.saturating_sub(ts) >= TIMER_PAUSE_GAP_MS {
                    in_contiguous_burst = false;
                } else {
                    burst_count += 1;
                    burst_oldest_ts = ts;
                }
            } else {
                burst_count = 1;
                burst_oldest_ts = ts;
            }
            prev_newer_ts = Some(ts);
        }
        if age > BLINK_WINDOW_MS && !in_contiguous_burst {
            break;
        }
    }

    let burst_excess_ms = if burst_count >= 2 {
        let intervals = (burst_count - 1) as f64;
        let span = now_ms.saturating_sub(burst_oldest_ts) as f64;
        (intervals * TIMER_TICK_MS - span).max(0.0)
    } else {
        0.0
    };
    (count_100ms, burst_excess_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_player(protocol: i32) -> PlayerCheckData {
        let mut p = PlayerCheckData::new(
            Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888),
            "Tester".to_string(),
            "world".to_string(),
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            GameMode::Survival,
        );
        p.protocol_version = protocol;
        p
    }

    #[test]
    fn timer_legit_50ms_packets_zero_fp() {
        let mut p = make_player(47);
        let mut t = 1000u64;
        for i in 0..300u64 {
            let dt = match i % 4 {
                0 => 50,
                1 => 48,
                2 => 52,
                _ => 50,
            };
            t += dt;
            let res = check_timer(&mut p, t, true, false, 47);
            assert!(res.is_none(), "legit 50ms jitter flagged at i={i}: {res:?}");
        }
    }

    #[test]
    fn timer_legit_700ms_gc_freeze_plus_12_burst_zero_fp() {
        let mut p = make_player(765);
        // Warm up at 50ms
        let mut t = 1000u64;
        for _ in 0..5 {
            assert!(check_timer(&mut p, t, true, false, 765).is_none());
            t += 50;
        }
        p.timer_balance_ms = 0.0;

        // 700ms GC freeze silence -> grants 650ms pause credit (under 1900ms idle cap)
        // without double-dipping balance.
        t += 650; // total gap = 700ms from last packet (t - 50)
        assert!(check_timer(&mut p, t, true, false, 765).is_none());
        assert!(
            (p.timer_balance_ms - 0.0).abs() < 1e-6,
            "pause gap must not double-dip timer_balance_ms: {}",
            p.timer_balance_ms
        );
        assert!(
            (p.timer_pause_credit_ms - 650.0).abs() < 1e-6,
            "expected 650ms pause credit, got {}",
            p.timer_pause_credit_ms
        );

        // 12 catch-up packets in rapid succession (2ms apart -> 12 * 48 = 576ms <= 600ms)
        for i in 0..12 {
            t += 2;
            let res = check_timer(&mut p, t, true, false, 765);
            assert!(
                res.is_none(),
                "legit 700ms GC freeze catch-up false-flagged at burst #{i}: {res:?}"
            );
        }

        // Resume steady 50ms ticks
        for _ in 0..20 {
            t += 50;
            assert!(check_timer(&mut p, t, true, false, 765).is_none());
        }
    }

    #[test]
    fn timer_1_17_right_click_dup_posrot_zero_fp() {
        let mut p = make_player(769);
        let mut t = 1000u64;
        assert!(check_timer(&mut p, t, true, false, 769).is_none());
        p.timer_balance_ms = 0.0;

        // 60 ticks of rapid 1.17+ right-click bridging with 3 duplicate PosRots per tick
        for tick in 0..60 {
            t += 50;
            let real = check_timer(&mut p, t, true, true, 769);
            assert!(real.is_none(), "real tick {tick} flagged: {real:?}");
            p.last_right_click_ms = t + 1;
            for offset in [4u64, 9, 15] {
                let dup = check_timer(&mut p, t + offset, true, true, 769);
                assert!(
                    dup.is_none(),
                    "1.17+ right-click dup PosRot flagged at tick={tick} offset={offset}: {dup:?}"
                );
                assert!(p.last_was_dup_posrot);
            }
            assert_eq!(p.dup_posrot_count_this_tick, 3);
        }
    }

    #[test]
    fn timer_catches_1_06x_and_1_35x_and_1_17_stationary_30ms() {
        // 1. 1.06x Timer (47ms/pkt) — closes the old 46.5ms bypass!
        let mut p106 = make_player(47);
        let mut t = 1000u64;
        assert!(check_timer(&mut p106, t, true, false, 47).is_none());
        p106.timer_balance_ms = 0.0;
        let mut flag_at_106 = None;
        for i in 1..=100u64 {
            t += 47;
            if let Some(f) = check_timer(&mut p106, t, true, false, 47) {
                assert_eq!(f.check, CheckType::Timer);
                assert!((f.vl - 2.0).abs() < 1e-9);
                flag_at_106 = Some(i);
                break;
            }
        }
        assert!(
            flag_at_106.is_some_and(|n| n <= 90),
            "1.06x (47ms) Timer must be caught cleanly around ~85 packets, got {flag_at_106:?}"
        );

        // 2. 1.35x Timer (35ms/pkt) from -150ms post-TP balance (matches E2E 48-packet test)
        let mut p135 = make_player(47);
        let mut t = 1000u64;
        assert!(check_timer(&mut p135, t, true, false, 47).is_none());
        let mut flagged_135 = false;
        for _ in 0..48 {
            t += 35;
            if let Some(f) = check_timer(&mut p135, t, true, false, 47) {
                assert_eq!(f.check, CheckType::Timer);
                flagged_135 = true;
                break;
            }
        }
        assert!(flagged_135, "1.35x (35ms) Timer must be caught within 48 packets");

        // 3. 1.17+ stationary 30ms Timer WITHOUT right-clicks MUST be caught!
        let mut p117 = make_player(769);
        let mut t = 1000u64;
        assert!(check_timer(&mut p117, t, true, true, 769).is_none());
        let mut flagged_117 = false;
        for _ in 0..35 {
            t += 30;
            if let Some(f) = check_timer(&mut p117, t, true, true, 769) {
                assert_eq!(f.check, CheckType::Timer);
                flagged_117 = true;
                break;
            }
        }
        assert!(
            flagged_117,
            "1.17+ stationary 30ms Timer without right-clicks must be caught"
        );
    }

    #[test]
    fn timer_catches_slow_timer_then_burst_and_oversized_blink() {
        // 1. Slow-timer-then-burst Blink exploit (tight -350ms floor + unpaused 25-pkt/100ms Blink)
        let mut p = make_player(47);
        let mut t = 1000u64;
        assert!(check_timer(&mut p, t, true, false, 47).is_none());
        // Attempt to bank negative balance with slow 120ms packets (below 150ms pause gap)
        for _ in 0..20 {
            t += 120;
            assert!(check_timer(&mut p, t, true, false, 47).is_none());
        }
        assert!(
            (p.timer_balance_ms - TIMER_BALANCE_MIN_MS).abs() < 1e-6,
            "balance must be tightly clamped at -350ms, got {}",
            p.timer_balance_ms
        );

        // Dump 25 packets inside 50ms (2ms spacing) without any pause credit
        let mut saw_timer = false;
        let mut saw_blink = false;
        for _ in 0..26 {
            t += 2;
            if let Some(f) = check_timer(&mut p, t, true, false, 47) {
                assert_eq!(f.check, CheckType::Timer);
                if f.detail_en.contains("Blink") {
                    assert!((f.vl - 3.0).abs() < 1e-9);
                    saw_blink = true;
                } else {
                    saw_timer = true;
                }
            }
        }
        assert!(saw_timer, "slow-timer-then-burst must trip balance Timer");
        assert!(saw_blink, "25+ unpaused packets in 100ms must trip Blink (vl=3.0)");

        // 2. Oversized 4000ms freeze Blink (> 3000ms instant excess / >= 55 idle paused pkts)
        let mut b = make_player(769);
        let mut bt = 1000u64;
        assert!(check_timer(&mut b, bt, true, false, 769).is_none());
        bt += 4000; // 4000ms freeze -> pause credit strictly capped at 1900ms (idle)!
        assert!(check_timer(&mut b, bt, true, false, 769).is_none());
        assert!(
            (b.timer_pause_credit_ms - TIMER_MAX_PAUSE_CREDIT_MS).abs() < 1e-6,
            "pause credit must be capped at 1900ms (idle), got {}",
            b.timer_pause_credit_ms
        );
        let mut saw_oversized_blink = false;
        for _ in 0..60 {
            bt += 1;
            if let Some(f) = check_timer(&mut b, bt, true, false, 769) {
                if f.detail_en.contains("Blink") {
                    assert_eq!(f.check, CheckType::Timer);
                    assert!((f.vl - 3.0).abs() < 1e-9);
                    saw_oversized_blink = true;
                    break;
                }
            }
        }
        assert!(
            saw_oversized_blink,
            "4000ms freeze followed by 60-packet burst (>3000ms / >=55 pkts) must trigger Blink"
        );
    }

    #[test]
    fn bad_packets_movement_slot_flight_self_attack_and_e2e_vl_contract() {
        // Valid movement passes with None
        let valid_loc = Location::new(10.5, 64.0, -5.25, 180.0, -45.0, true);
        assert!(check_movement_bad_packets(&valid_loc).is_none());

        // 1. Pitch = 120 -> BadPackets, vl = 2.0, force_cancel = true, detail_zh contains "俯仰角"
        let bad_pitch = Location::new(0.5, 64.0, 0.5, 0.0, 120.0, true);
        let f_pitch = check_movement_bad_packets(&bad_pitch).expect("pitch=120 must flag");
        assert_eq!(f_pitch.check, CheckType::BadPackets);
        assert!((f_pitch.vl - 2.0).abs() < 1e-9);
        assert!(f_pitch.force_cancel);
        assert!(
            f_pitch.detail_zh.contains("俯仰角"),
            "pitch detail_zh must contain '俯仰角': {}",
            f_pitch.detail_zh
        );

        // 2. NaN / Inf / out-of-bounds coordinates -> BadPackets, vl = 2.0, force_cancel = true
        for loc in [
            Location::new(f64::NAN, 64.0, 0.0, 0.0, 0.0, true),
            Location::new(0.0, f64::INFINITY, 0.0, 0.0, 0.0, true),
            Location::new(30_000_001.0, 64.0, 0.0, 0.0, 0.0, true),
            Location::new(0.0, 100_001.0, 0.0, 0.0, 0.0, true),
            Location::new(0.0, 64.0, -30_000_001.0, 0.0, 0.0, true),
        ] {
            let f = check_movement_bad_packets(&loc).expect("bad coords must flag");
            assert_eq!(f.check, CheckType::BadPackets);
            assert!((f.vl - 2.0).abs() < 1e-9);
            assert!(f.force_cancel);
        }

        // 3. Invalid slot 99 + DuplicateSlot
        let mut p = make_player(47);
        assert_eq!(p.last_held_slot, None);
        let f_slot99 = check_held_slot_bad_packets(&mut p, 99).expect("slot=99 must flag");
        assert_eq!(f_slot99.check, CheckType::BadPackets);
        assert!((f_slot99.vl - 2.0).abs() < 1e-9);
        assert!(f_slot99.force_cancel);
        assert!(
            f_slot99.detail_zh.contains("slot=99"),
            "slot=99 detail_zh must contain 'slot=99': {}",
            f_slot99.detail_zh
        );
        // First valid slot must NOT flag DuplicateSlot
        assert!(check_held_slot_bad_packets(&mut p, 2).is_none());
        // Different slot must NOT flag
        assert!(check_held_slot_bad_packets(&mut p, 5).is_none());
        // DuplicateSlot is buffered: 1st & 2nd duplicates accumulate, 3rd flags (vl=1.0, force_cancel=false)
        assert!(check_held_slot_bad_packets(&mut p, 5).is_none());
        assert!(check_held_slot_bad_packets(&mut p, 5).is_none());
        let f_dup = check_held_slot_bad_packets(&mut p, 5).expect("3rd duplicate slot must flag");
        assert_eq!(f_dup.check, CheckType::BadPackets);
        assert!((f_dup.vl - 1.0).abs() < 1e-9);
        assert!(!f_dup.force_cancel);
        assert!(f_dup.detail_en.contains("Duplicate"));
        assert!((p.dup_slot_buffer - 1.5).abs() < 1e-9);

        // 4. Survival flying=true spoof -> vl = 2.0, force_cancel = true, detail_zh contains "飞行"
        assert!(check_flight_ability_bad_packets(true, true).is_none());
        assert!(check_flight_ability_bad_packets(false, false).is_none());
        let f_fly = check_flight_ability_bad_packets(false, true).expect("survival flying must flag");
        assert_eq!(f_fly.check, CheckType::BadPackets);
        assert!((f_fly.vl - 2.0).abs() < 1e-9);
        assert!(f_fly.force_cancel);
        assert!(
            f_fly.detail_zh.contains("飞行"),
            "flight spoof detail_zh must contain '飞行': {}",
            f_fly.detail_zh
        );

        // Verify E2E default max_vl=5.0 contract: pitch + slot99 + flying = 6.0 >= 5.0 (kick),
        // while standalone flying = 2.0 < 5.0 (cancel/resync only).
        assert!(f_pitch.vl + f_slot99.vl + f_fly.vl >= 5.0);
        assert!(f_fly.vl < 5.0);

        // 5. Self-attack -> vl = 2.0, force_cancel = true, detail_zh contains "自己"
        let attacker = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        assert!(check_self_attack_bad_packets(attacker, Some(other)).is_none());
        assert!(check_self_attack_bad_packets(attacker, None).is_none());
        let f_self = check_self_attack_bad_packets(attacker, Some(attacker))
            .expect("self-attack must flag");
        assert_eq!(f_self.check, CheckType::BadPackets);
        assert!((f_self.vl - 2.0).abs() < 1e-9);
        assert!(f_self.force_cancel);
        assert!(
            f_self.detail_zh.contains("自己"),
            "self-attack detail_zh must contain '自己': {}",
            f_self.detail_zh
        );
    }

    #[test]
    fn bad_packets_dig_place_and_transaction_anomalies() {
        // Digging status & face
        assert!(check_dig_bad_packets(dig_status::SWAP_ITEM_WITH_OFFHAND, 0, 107).is_none());
        assert!(check_dig_bad_packets(dig_status::STAB, 0, 774).is_none());
        let f_stab_old = check_dig_bad_packets(dig_status::STAB, 0, 47)
            .expect("STAB on 1.8.9 must flag");
        assert_eq!(f_stab_old.check, CheckType::BadPackets);
        assert!(f_stab_old.force_cancel);

        let f_dig9 = check_dig_bad_packets(9, 0, 107).expect("dig status=9 must flag");
        assert_eq!(f_dig9.check, CheckType::BadPackets);
        assert!((f_dig9.vl - 2.0).abs() < 1e-9);
        assert!(f_dig9.force_cancel);

        let f_dig_face = check_dig_bad_packets(dig_status::START, 6, 769)
            .expect("dig start face=6 must flag");
        assert_eq!(f_dig_face.check, CheckType::BadPackets);

        // Block place face & cursor
        assert!(check_place_face_and_cursor_bad_packets(1, Some((0.5, 1.0, 0.25))).is_none());
        assert!(check_place_face_and_cursor_bad_packets(255, None).is_none());
        let f_face = check_place_face_and_cursor_bad_packets(6, Some((0.5, 0.5, 0.5)))
            .expect("place face=6 must flag");
        assert_eq!(f_face.check, CheckType::BadPackets);
        assert!(f_face.force_cancel);

        let f_cursor = check_place_face_and_cursor_bad_packets(1, Some((1.5, 0.5, 0.5)))
            .expect("cursor=1.5 must flag");
        assert_eq!(f_cursor.check, CheckType::BadPackets);
        assert!((f_cursor.vl - 2.0).abs() < 1e-9);
        assert!(f_cursor.force_cancel);

        assert!(check_place_face_and_cursor_bad_packets(1, Some((f32::NAN, 0.5, 0.5))).is_some());

        // Transaction anomalies
        assert!(check_transaction_anomaly(&TxPongAnomaly::None).is_none());

        let f_unk = check_transaction_anomaly(&TxPongAnomaly::UnknownOrDuplicateId(-42))
            .expect("UnknownOrDuplicateId must flag");
        assert_eq!(f_unk.check, CheckType::BadPackets);
        assert!((f_unk.vl - 1.5).abs() < 1e-9);
        assert!(f_unk.detail_en.contains("-42"));

        let f_ooo = check_transaction_anomaly(&TxPongAnomaly::OutOfOrder {
            expected_min: -1,
            got: -5,
        })
        .expect("OutOfOrder must flag");
        assert_eq!(f_ooo.check, CheckType::BadPackets);
        assert!((f_ooo.vl - 2.0).abs() < 1e-9);
        assert!(f_ooo.detail_en.contains("Out-of-order"));

        let f_spoof = check_transaction_anomaly(&TxPongAnomaly::PingSpoof {
            keepalive_ms: 500,
            tx_rtt_ms: 30,
        })
        .expect("PingSpoof must flag");
        assert_eq!(f_spoof.check, CheckType::BadPackets);
        assert!((f_spoof.vl - 2.0).abs() < 1e-9);
        assert!(f_spoof.detail_en.contains("PingSpoof"));
    }

    #[test]
    fn bad_packets_inventory_click_and_inventory_move() {
        let mut p = make_player(47);

        // Illegal mode & slot
        let f_mode = check_inventory_click_bad_packets(&mut p, 0, 5, 0, 7, 1000)
            .expect("mode=7 must flag");
        assert_eq!(f_mode.check, CheckType::BadPackets);
        assert!((f_mode.vl - 2.0).abs() < 1e-9);
        assert!(f_mode.force_cancel);

        let f_slot = check_inventory_click_bad_packets(&mut p, 0, -5, 0, 0, 1000)
            .expect("slot=-5 must flag");
        assert_eq!(f_slot.check, CheckType::BadPackets);
        assert!(f_slot.force_cancel);

        // slot=-999 drop-outside is valid
        assert!(check_inventory_click_bad_packets(&mut p, 0, -999, 0, 0, 1000).is_none());

        // Stationary clicks must never flag
        for i in 0..10 {
            assert!(check_inventory_click_bad_packets(&mut p, 1, i, 0, 0, 1000 + i as u64 * 50).is_none());
        }

        // Moving due to knockback while clicking inventory must NOT flag
        p.sprinting = false;
        p.velocity = (0.35, 0.0, 0.0);
        p.prev_horiz_speed = 0.35;
        p.kb_grace_ticks = 5;
        for i in 0..6 {
            assert!(
                check_inventory_click_bad_packets(&mut p, 1, i, 0, 0, 2000 + i as u64 * 50)
                    .is_none(),
                "KB-pushed inventory click must not false-flag"
            );
        }

        // Sprinting while clicking container slots -> flags InventoryMove on click #3
        p.kb_grace_ticks = 0;
        p.sprinting = true;
        assert!(check_inventory_click_bad_packets(&mut p, 1, 0, 0, 0, 3000).is_none());
        assert!(check_inventory_click_bad_packets(&mut p, 1, 1, 0, 0, 3050).is_none());
        let f_inv = check_inventory_click_bad_packets(&mut p, 1, 2, 0, 0, 3100)
            .expect("InventoryMove while sprinting must flag on click #3");
        assert_eq!(f_inv.check, CheckType::BadPackets);
        assert!((f_inv.vl - 2.0).abs() < 1e-9);
        assert!(f_inv.force_cancel);
        assert!(f_inv.detail_en.contains("InventoryMove"));
    }

    #[test]
    fn post_packet_and_noslow_protocol_checks() {
        // 1. PostPacket on 1.8.9: normal pre-movement timing (40ms after prev move) -> 0 FP
        let mut p = make_player(47);
        p.saw_movement_this_tick = true;
        for i in 0..20u64 {
            p.last_movement_packet_ms = 1000 + i * 50;
            assert!(
                check_post_packet(&mut p, 1000 + i * 50 + 40, 47, "UseEntity").is_none(),
                "normal 40ms pre-movement action must not flag PostPacket"
            );
        }

        // Constant Post-packet hacked client (2ms right after movement on 1.8.9, followed 48ms
        // later by the next tick's Move) -> flags on tick #6 (5th confirmed post-move action).
        let mut flagged_post = None;
        for i in 1..=10u64 {
            let move_ts = 5000 + i * 50;
            if let Some(f) = resolve_pending_post_packet_on_move(&mut p, move_ts) {
                assert_eq!(f.check, CheckType::BadPackets);
                assert!((f.vl - 1.5).abs() < 1e-9);
                assert!(f.detail_en.contains("PostPacket"));
                flagged_post = Some(i);
                break;
            }
            p.client_tick_counter = i;
            p.last_movement_packet_ms = move_ts;
            p.saw_movement_this_tick = true;
            assert!(check_post_packet(&mut p, move_ts + 2, 47, "UseEntity").is_none());
        }
        assert_eq!(flagged_post, Some(6));

        // 1.20.5+ (protocol >= 766) exempt from legacy PostPacket rule
        let mut p_modern = make_player(766);
        p_modern.saw_movement_this_tick = true;
        for i in 1..=12u64 {
            let move_ts = 5000 + i * 50;
            assert!(resolve_pending_post_packet_on_move(&mut p_modern, move_ts).is_none());
            p_modern.client_tick_counter = i;
            p_modern.last_movement_packet_ms = move_ts;
            assert!(check_post_packet(&mut p_modern, move_ts + 2, 766, "UseEntity").is_none());
        }

        // 2. NoSlow-SprintUse: < 150ms grace does NOT flag; >= 150ms sustained flags Speed
        //    and uses `noslow_proto_buffer` without modifying `noslow_buffer`.
        let mut ns = make_player(47);
        ns.using_item = true;
        ns.sprinting = true;
        ns.using_item_since_ms = 10_000;
        // Within 150ms transition window -> 0 FP
        assert!(check_noslow_protocol(&mut ns, 10_050).is_none());
        assert!(check_noslow_protocol(&mut ns, 10_100).is_none());
        assert!(check_noslow_protocol(&mut ns, 10_149).is_none());

        // Past 150ms -> 3 ticks triggers NoSlow-SprintUse
        assert!(check_noslow_protocol(&mut ns, 10_150).is_none());
        assert!(check_noslow_protocol(&mut ns, 10_200).is_none());
        let f_ns = check_noslow_protocol(&mut ns, 10_250)
            .expect("sustained sprinting while using item must flag Speed");
        assert_eq!(f_ns.check, CheckType::Speed);
        assert!((f_ns.vl - 2.0).abs() < 1e-9);
        assert!(!f_ns.force_cancel);
        assert!(f_ns.detail_en.contains("NoSlow-SprintUse"));
        assert_eq!(f_ns.localized_detail(ServerLanguage::En), f_ns.detail_en);
        assert_eq!(f_ns.localized_detail(ServerLanguage::Zh), f_ns.detail_zh);
        assert_eq!(ns.noslow_buffer, 0.0, "check_noslow_protocol must not touch prediction noslow_buffer");
    }

    #[test]
    fn timer_600ms_pause_zero_fp_and_2400ms_blink_or_right_click_flood_caught() {
        // 1a. Legit 350ms–600ms GC freeze + 12 catch-up packets (<= 650ms excess) -> 0 Timer/Blink FP
        let mut lag = make_player(769);
        assert!(check_timer(&mut lag, 1000, true, false, 769).is_none());
        let mut lt = 1650u64; // 650ms silence -> 600ms capped pause credit
        assert!(check_timer(&mut lag, lt, true, false, 769).is_none());
        for i in 0..12 {
            lt += 5;
            let res = check_timer(&mut lag, lt, true, false, 769);
            assert!(
                res.is_none(),
                "legit 600ms GC freeze catch-up false-flagged at i={i}: {res:?}"
            );
        }

        // 1b. Balance-banking Blink: 2500ms freeze + 50-packet burst (>1900ms credit cap + tail grace) -> BLOCKED!
        let mut blink = make_player(769);
        assert!(check_timer(&mut blink, 1000, true, false, 769).is_none());
        let mut bt = 3500u64;
        assert!(check_timer(&mut blink, bt, true, false, 769).is_none());
        assert!((blink.timer_pause_credit_ms - TIMER_MAX_PAUSE_CREDIT_MS).abs() < 1e-6);
        let mut caught_blink = false;
        for _ in 0..50 {
            bt += 1;
            if let Some(f) = check_timer(&mut blink, bt, true, false, 769) {
                if f.detail_en.contains("Blink") {
                    assert_eq!(f.check, CheckType::Timer);
                    caught_blink = true;
                    break;
                }
            }
        }
        assert!(
            caught_blink,
            "2500ms pause + 50-packet moving Blink burst (>1900ms credit cap + tail grace) must be caught"
        );

        // 2. 1.17+ right-click stationary packet flood (>4 dups in one tick) MUST NOT re-arm skip budget
        let mut flood = make_player(769);
        assert!(check_timer(&mut flood, 1000, true, false, 769).is_none());
        flood.timer_balance_ms = 0.0;
        flood.last_right_click_ms = 1000;
        let mut caught_flood = false;
        for i in 1..=32u64 {
            if let Some(f) = check_timer(&mut flood, 1000 + i, true, true, 769) {
                assert_eq!(f.check, CheckType::Timer);
                caught_flood = true;
                break;
            }
        }
        assert!(
            caught_flood,
            "1.17+ right-click stationary packet flood must be caught once 4-dup budget is exhausted"
        );
    }

    #[test]
    fn inventory_move_walking_caught_and_ice_slide_or_post_catchup_zero_fp() {
        // 1. Walking fast without sprinting (sustained 2+ ticks > 0.15) flags InventoryMove
        let mut walker = make_player(47);
        walker.velocity = (0.22, 0.0, 0.0);
        walker.prev_horiz_speed = 0.22;
        assert!(check_inventory_click_bad_packets(&mut walker, 0, 10, 0, 0, 1000).is_none());
        assert!(check_inventory_click_bad_packets(&mut walker, 0, 11, 0, 0, 1050).is_none());
        let f_walk = check_inventory_click_bad_packets(&mut walker, 0, 12, 0, 0, 1100)
            .expect("fast walking inventory click must flag InventoryMove");
        assert_eq!(f_walk.check, CheckType::BadPackets);
        assert!(f_walk.force_cancel);

        // 2. Passive ice slide (not sprinting) while clicking inventory -> 0 FP
        let mut slider = make_player(47);
        slider.velocity = (0.24, 0.0, 0.0);
        slider.prev_horiz_speed = 0.24;
        slider.ice_ticks = 3;
        for i in 0..6 {
            assert!(
                check_inventory_click_bad_packets(&mut slider, 0, i, 0, 0, 1000 + i as u64 * 50)
                    .is_none(),
                "passive ice slide inventory click must not false-flag"
            );
        }

        // 3. PostPacket during active GC-freeze pause catch-up -> 0 FP
        let mut p = make_player(47);
        p.client_tick_counter = 1;
        p.saw_movement_this_tick = true;
        p.last_movement_packet_ms = 2000;
        p.timer_pause_credit_ms = 500.0;
        p.timer_pause_credit_expires_ms = 4500;
        for _ in 0..12 {
            assert!(
                check_post_packet(&mut p, 2002, 47, "Animation").is_none(),
                "PostPacket during GC-freeze catch-up must not false-flag"
            );
        }
        assert_eq!(p.post_packet_buffer, 0.0);
    }

    #[test]
    fn grounded_1_20_4_dup_posrot_skip_and_billed_refund_tracking() {
        // 1. Grounded 1.20.4 (protocol 765) pre-UseItem stationary PosRot gets 1 unconfirmed skip
        //    per 1000ms (immediately re-armed when record_right_click clears unconfirmed_dup_posrot_ms).
        let mut p = make_player(765);
        p.location.on_ground = true;
        assert!(check_timer(&mut p, 1000, true, false, 765).is_none());
        p.timer_balance_ms = 0.0;

        // Grounded duplicate PosRot 12ms after real tick (before UseItem arrives) -> skipped!
        assert!(check_timer(&mut p, 1012, true, true, 765).is_none());
        assert!(p.last_was_dup_posrot);
        assert_eq!(p.timer_balance_ms, 0.0);
        assert_eq!(p.last_dup_posrot_billed_ms, 0);

        // Second unconfirmed stationary PosRot within same 1000ms (without UseItem clearing it)
        // IS billed, AND records `last_dup_posrot_billed_ms` + `last_dup_posrot_billed_delta`
        // so `record_right_click` can refund it if UseItem arrives within 25ms.
        assert!(check_timer(&mut p, 1024, true, true, 765).is_none());
        assert!(!p.last_was_dup_posrot);
        assert_eq!(p.last_dup_posrot_billed_ms, 1024);
        assert!(
            (p.last_dup_posrot_billed_delta - 26.0).abs() < 1e-6,
            "expected 50-24=26ms billed delta, got {}",
            p.last_dup_posrot_billed_delta
        );

        // Next normal tick clears the billed-dup marker.
        assert!(check_timer(&mut p, 1074, true, false, 765).is_none());
        assert_eq!(p.last_dup_posrot_billed_ms, 0);
        assert_eq!(p.last_dup_posrot_billed_delta, 0.0);

        // 2. Stationary 1.20.4 Timer cheat (no UseItem) is STILL caught cleanly.
        let mut cheat = make_player(765);
        cheat.location.on_ground = true;
        let mut t = 2000u64;
        assert!(check_timer(&mut cheat, t, true, true, 765).is_none());
        cheat.timer_balance_ms = 0.0;
        let mut caught = false;
        for _ in 0..30 {
            t += 30;
            if let Some(f) = check_timer(&mut cheat, t, true, true, 765) {
                assert_eq!(f.check, CheckType::Timer);
                caught = true;
                break;
            }
        }
        assert!(caught, "grounded 1.20.4 stationary Timer without UseItem must still flag");
    }

    #[test]
    fn post_packet_per_tick_dedup_wifi_guard_and_pause_credit_drain() {
        // 1. Fast mouse-wheel scroll (10 HeldItemChange packets across 2 ticks) -> at most +2.0 (0 FP)
        let mut scroll = make_player(47);
        for tick in 1..=2u64 {
            let move_ts = 1000 + tick * 50;
            assert!(resolve_pending_post_packet_on_move(&mut scroll, move_ts).is_none());
            scroll.client_tick_counter = tick;
            scroll.last_movement_packet_ms = move_ts;
            scroll.saw_movement_this_tick = true;
            scroll.prev_move_packet_dt_ms = 50;
            for sub in 0..5u64 {
                assert!(
                    check_post_packet(&mut scroll, move_ts + sub, 47, "HeldItemChange").is_none(),
                    "mouse-wheel scroll burst must never flag PostPacket"
                );
            }
        }
        assert!(resolve_pending_post_packet_on_move(&mut scroll, 1150).is_none());
        assert!(
            (scroll.post_packet_buffer - 2.0).abs() < 1e-6,
            "expected per-tick dedup to cap 10 packets across 2 ticks at +2.0, got {}",
            scroll.post_packet_buffer
        );

        // 2. WiFi / TCP coalescing guard: delayed movement packet (dt=120ms > 75ms) does not count
        let mut wifi = make_player(47);
        for tick in 1..=12u64 {
            let move_ts = 2000 + tick * 120;
            assert!(resolve_pending_post_packet_on_move(&mut wifi, move_ts).is_none());
            wifi.client_tick_counter = tick;
            wifi.last_movement_packet_ms = move_ts;
            wifi.saw_movement_this_tick = true;
            wifi.prev_move_packet_dt_ms = 120;
            assert!(check_post_packet(&mut wifi, move_ts + 2, 47, "Animation").is_none());
        }
        assert!(resolve_pending_post_packet_on_move(&mut wifi, 3560).is_none());
        assert_eq!(wifi.post_packet_buffer, 0.0);

        // 3. 165ms pause-credit drains on normal >=40ms ticks so 14 ticks of PostPacket flags!
        let mut p = make_player(47);
        let mut t = 1000u64;
        assert!(check_timer(&mut p, t, true, false, 47).is_none());
        t += 165;
        assert!(check_timer(&mut p, t, true, false, 47).is_none());
        assert!((p.timer_pause_credit_ms - 115.0).abs() < 1e-6);

        let mut caught_after_drain = false;
        for tick in 1..=14u64 {
            t += 52;
            let _ = check_timer(&mut p, t, true, false, 47);
            if let Some(f) = resolve_pending_post_packet_on_move(&mut p, t) {
                assert_eq!(f.check, CheckType::BadPackets);
                assert!(f.detail_en.contains("PostPacket"));
                caught_after_drain = true;
                break;
            }
            p.client_tick_counter = tick;
            p.last_movement_packet_ms = t;
            p.saw_movement_this_tick = true;
            assert!(check_post_packet(&mut p, t + 1, 47, "Animation").is_none());
        }
        assert!(
            caught_after_drain,
            "115ms pause credit must drain over normal 52ms ticks and catch sustained PostPacket"
        );
        assert_eq!(p.timer_pause_credit_ms, 0.0);
        assert_eq!(p.timer_pause_credit_expires_ms, 0);
    }

    #[test]
    fn inventory_move_per_tick_dedup_midair_coast_and_stale_pos_zero_fp() {
        // 1. Mid-air passive coasting (not sprinting, !on_ground) while clicking shop -> 0 FP
        let mut coast = make_player(765);
        coast.location.on_ground = false;
        coast.sprinting = false;
        coast.velocity = (0.28, 0.1, 0.0);
        coast.prev_horiz_speed = 0.28;
        coast.last_position_packet_ms = 1000;
        for tick in 1..=6u64 {
            coast.client_tick_counter = tick;
            assert!(
                check_inventory_click_bad_packets(&mut coast, 1, tick as i16, 0, 0, 1000 + tick * 20)
                    .is_none(),
                "mid-air passive coasting into shop must not flag InventoryMove"
            );
        }

        // 2. Stale position packet (>180ms old on 1.9+ halted client) -> velocity treated as 0.0 (0 FP)
        let mut halted = make_player(765);
        halted.location.on_ground = true;
        halted.sprinting = false;
        halted.velocity = (0.24, 0.0, 0.0);
        halted.prev_horiz_speed = 0.24;
        halted.last_position_packet_ms = 1000;
        halted.last_movement_packet_ms = 1000;
        for tick in 1..=6u64 {
            halted.client_tick_counter = tick;
            assert!(
                check_inventory_click_bad_packets(&mut halted, 1, tick as i16, 0, 0, 1200 + tick * 50)
                    .is_none(),
                "stale position (>180ms) on halted 1.9+ client must not flag InventoryMove"
            );
        }

        // 3. Per-tick dedup: 5 rapid clicks in the same client tick while walking -> only +1.0 (0 FP)
        let mut spam = make_player(47);
        spam.location.on_ground = true;
        spam.sprinting = false;
        spam.velocity = (0.22, 0.0, 0.0);
        spam.prev_horiz_speed = 0.22;
        spam.client_tick_counter = 10;
        spam.last_position_packet_ms = 2000;
        for i in 0..5 {
            assert!(
                check_inventory_click_bad_packets(&mut spam, 1, i, 0, 0, 2000 + i as u64 * 2)
                    .is_none(),
                "same-tick multi-click must dedup to +1.0 per tick"
            );
        }
        assert!((spam.inv_move_buffer - 1.0).abs() < 1e-6);

        // Continuing across 2 more distinct ticks while actively walking flags InventoryMove cleanly.
        spam.client_tick_counter = 11;
        spam.last_position_packet_ms = 2050;
        assert!(check_inventory_click_bad_packets(&mut spam, 1, 6, 0, 0, 2055).is_none());
        spam.client_tick_counter = 12;
        spam.last_position_packet_ms = 2100;
        let f = check_inventory_click_bad_packets(&mut spam, 1, 7, 0, 0, 2105)
            .expect("active grounded walking clicks across 3 distinct ticks must flag InventoryMove");
        assert_eq!(f.check, CheckType::BadPackets);
        assert!(f.detail_en.contains("InventoryMove"));

        // 4. Strict per-tick dedup even when sprinting (no >25ms loophole): clicks inside the
        //    same `client_tick_counter` accumulate at most +1.0, while continuing across 3
        //    distinct ticks while sprinting flags InventoryMove cleanly.
        let mut sprint_dedup = make_player(47);
        sprint_dedup.sprinting = true;
        sprint_dedup.client_tick_counter = 5;
        sprint_dedup.last_position_packet_ms = 3000;
        for ts in [3000u64, 3005, 3010, 3015, 3060, 3090] {
            assert!(
                check_inventory_click_bad_packets(&mut sprint_dedup, 1, 0, 0, 0, ts).is_none(),
                "same-tick sprinting clicks must strictly dedup at ts={ts}"
            );
        }
        assert!((sprint_dedup.inv_move_buffer - 1.0).abs() < 1e-6);
        sprint_dedup.client_tick_counter = 6;
        sprint_dedup.last_position_packet_ms = 3100;
        assert!(check_inventory_click_bad_packets(&mut sprint_dedup, 1, 4, 0, 0, 3105).is_none());
        sprint_dedup.client_tick_counter = 7;
        sprint_dedup.last_position_packet_ms = 3150;
        let f_sprint = check_inventory_click_bad_packets(&mut sprint_dedup, 1, 5, 0, 0, 3155)
            .expect("sustained sprinting clicks across distinct ticks must still flag InventoryMove");
        assert!(f_sprint.detail_en.contains("InventoryMove"));
    }

    #[test]
    fn c1_timer_1_17_to_1_20_6_inverted_posrot_use_item_move_zero_fp() {
        // 1. Grounded 1.20.4 (protocol 765) & 1.17 (protocol 755): +50ms PosRot(same_xyz) ->
        //    UseItem -> <1ms real Move repeated 20 times -> ZERO Timer/Blink VL & zero balance drift!
        for proto in [755, 765] {
            let mut p = make_player(proto);
            p.location.on_ground = true;
            let mut t = 1000u64;
            assert!(check_timer(&mut p, t, true, false, proto).is_none());
            p.timer_balance_ms = 0.0;

            for tick in 0..20u64 {
                t += 50;
                // Start of tick T+1: startUseItem() sends PosRot(old_xyz) + UseItem
                let posrot = check_timer(&mut p, t, true, true, proto);
                assert!(posrot.is_none(), "proto={proto} tick={tick} PosRot flagged: {posrot:?}");
                assert_eq!(p.pending_dup_posrot_ms, Some(t));
                confirm_dup_posrot_use_item(&mut p, t);
                assert!(p.dup_posrot_refund_credit);

                // <1ms later: tick T+1 real Move(new_xyz)
                let real = check_timer(&mut p, t, true, false, proto);
                assert!(real.is_none(), "proto={proto} tick={tick} real Move flagged: {real:?}");
                assert!(
                    p.timer_balance_ms <= 1e-6,
                    "proto={proto} tick={tick} inverted PosRot leaked timer balance: {}",
                    p.timer_balance_ms
                );
            }
            assert!(p.move_tick_timestamps_ms.len() <= NORMAL_TICK_TIMESTAMPS);
        }

        // 2. Airborne 1.20.4 inverted ordering repeated 20 times -> ZERO Timer VL!
        let mut air = make_player(765);
        air.location.on_ground = false;
        let mut at = 1000u64;
        assert!(check_timer(&mut air, at, true, false, 765).is_none());
        air.timer_balance_ms = 0.0;
        for tick in 0..20u64 {
            at += 50;
            assert!(check_timer(&mut air, at, true, true, 765).is_none());
            confirm_dup_posrot_use_item(&mut air, at);
            let real = check_timer(&mut air, at, true, false, 765);
            assert!(real.is_none(), "airborne tick={tick} flagged: {real:?}");
            assert!(air.timer_balance_ms <= 1e-6);
        }

        // 3. Billed-delta refund works across a 120ms confirmation window (e.g. 80ms later).
        let mut refund = make_player(765);
        assert!(check_timer(&mut refund, 1000, true, false, 765).is_none());
        refund.timer_balance_ms = 0.0;
        // Consume 1 unconfirmed skip at 1010, then bill 2nd stationary PosRot at 1020 (+30ms).
        assert!(check_timer(&mut refund, 1010, true, true, 765).is_none());
        assert!(check_timer(&mut refund, 1020, true, true, 765).is_none());
        assert!((refund.timer_balance_ms - 30.0).abs() < 1e-6);
        // Confirm UseItem 80ms later (within 120ms window) -> refunds +30ms back to 0.0!
        confirm_dup_posrot_use_item(&mut refund, 1100);
        assert!(
            refund.timer_balance_ms.abs() < 1e-6,
            "120ms confirm window must refund billed delta, got {}",
            refund.timer_balance_ms
        );

        // 4. Unconfirmed PosRot + <1ms Move WITHOUT UseItem MUST still flag Timer!
        let mut cheat = make_player(765);
        let mut ct = 1000u64;
        assert!(check_timer(&mut cheat, ct, true, false, 765).is_none());
        cheat.timer_balance_ms = 0.0;
        let mut caught_cheat = false;
        for _ in 0..10 {
            ct += 50;
            let _ = check_timer(&mut cheat, ct, true, true, 765);
            ct += 1;
            if let Some(f) = check_timer(&mut cheat, ct, true, false, 765) {
                assert_eq!(f.check, CheckType::Timer);
                caught_cheat = true;
                break;
            }
        }
        assert!(
            caught_cheat,
            "PosRot + <1ms Move without UseItem confirmation must still trigger Timer"
        );
    }

    #[test]
    fn c4_blink_single_900ms_wifi_rto_zero_fp_and_repeated_or_2500ms_caught() {
        // 1. Pause-covered 900ms WiFi / TCP-relay RTO bursts (18 queued packets, 1ms apart,
        //    overall rate <= 1.0x) must produce ZERO Blink/Timer VL and ZERO `blink_burst_buffer`
        //    accumulation even when repeated across a jittery L4 relay!
        let mut wifi = make_player(765);
        let mut t = 1000u64;
        for _ in 0..5 {
            assert!(check_timer(&mut wifi, t, true, false, 765).is_none());
            t += 50;
        }
        wifi.timer_balance_ms = 0.0;
        for burst in 0..3 {
            t += 850; // 900ms silence -> 850ms pause credit covering all 17 catch-up packets
            assert!(check_timer(&mut wifi, t, true, false, 765).is_none());
            for i in 0..17 {
                t += 1;
                let res = check_timer(&mut wifi, t, true, false, 765);
                assert!(
                    res.is_none(),
                    "pause-covered 900ms TCP relay burst #{burst} false-flagged at pkt #{i}: {res:?}"
                );
            }
            assert_eq!(
                wifi.blink_burst_buffer, 0.0,
                "pause-covered relay burst must not accumulate blink_burst_buffer"
            );
            for _ in 0..6 {
                t += 50;
                assert!(check_timer(&mut wifi, t, true, false, 765).is_none());
            }
        }

        // 2. Repeated UNCREDITED (`!pause_covers`) bursts (>= 700ms excess without pause gap) ->
        //    STILL FLAGGED as `Timer (Blink)` on the 2nd burst!
        let mut rep = make_player(765);
        let mut rt = 1000u64;
        assert!(check_timer(&mut rep, rt, false, false, 765).is_none());
        let mut caught_repeated = false;
        for burst in 0..2 {
            // Reset balance headroom cleanly without granting pause credit (`timer_pause_credit_ms == 0`).
            rep.timer_balance_ms = TIMER_BALANCE_MIN_MS;
            // Send 18 non-position packets at 4ms spacing (burst_excess = 17*50 - 68 = 782ms >= 700ms,
            // count_100ms <= 19 < 25) with zero pause credit!
            for _ in 0..18 {
                rt += 4;
                if let Some(f) = check_timer(&mut rep, rt, false, false, 765) {
                    if f.detail_en.contains("Blink") {
                        assert_eq!(f.check, CheckType::Timer);
                        assert!((f.vl - 3.0).abs() < 1e-9);
                        assert_eq!(burst, 1, "must not flag soft uncredited Blink on 1st burst");
                        caught_repeated = true;
                        break;
                    }
                }
            }
            if !caught_repeated {
                // Advance 21 normal 50ms ticks (1050ms) so burst 1 scrolls out of the 1000ms window
                // and re-arms the rising edge before burst 2 arrives.
                for _ in 0..21 {
                    rt += 50;
                    let _ = check_timer(&mut rep, rt, false, false, 765);
                }
            }
        }
        assert!(
            caught_repeated,
            "repeated uncredited (!pause_covers) soft Blink bursts must still trigger Blink"
        );

        // 3. Single 2500ms Blink freeze (> 1900ms idle pause credit cap) -> STILL FLAGGED immediately!
        let mut big = make_player(765);
        let mut bt = 1000u64;
        assert!(check_timer(&mut big, bt, true, false, 765).is_none());
        bt += 2500;
        assert!(check_timer(&mut big, bt, true, false, 765).is_none());
        let mut caught_big = false;
        for _ in 0..50 {
            bt += 1;
            if let Some(f) = check_timer(&mut big, bt, true, false, 765) {
                if f.detail_en.contains("Blink") {
                    assert_eq!(f.check, CheckType::Timer);
                    assert!((f.vl - 3.0).abs() < 1e-9);
                    caught_big = true;
                    break;
                }
            }
        }
        assert!(caught_big, "single 2500ms Blink freeze must trigger immediately");
    }

    #[test]
    fn c4_timer_clock_skew_zero_fp_and_1_15x_caught() {
        // 1. +0.4% fast monotonic clock (49.8ms/tick = [50, 50, 50, 50, 49]) for 1000 ticks -> 0 FP!
        let mut skew = make_player(765);
        let mut t = 1000u64;
        assert!(check_timer(&mut skew, t, true, false, 765).is_none());
        skew.timer_balance_ms = 0.0;
        for i in 0..1000u64 {
            t += if i % 5 == 4 { 49 } else { 50 };
            let res = check_timer(&mut skew, t, true, false, 765);
            assert!(res.is_none(), "+0.4% clock skew flagged at tick={i}: {res:?}");
        }
        assert!(
            skew.timer_balance_ms < 5.0,
            "+0.4% clock skew balance must stay near 0ms, got {}",
            skew.timer_balance_ms
        );

        // 2. 1.03x Timer (48.5ms/tick) -> STILL FLAGGED!
        let mut slow_cheat = make_player(47);
        let mut st = 1000u64;
        assert!(check_timer(&mut slow_cheat, st, true, false, 47).is_none());
        slow_cheat.timer_balance_ms = 0.0;
        let mut caught_103 = false;
        for i in 0..250u64 {
            st += if i % 2 == 0 { 48 } else { 49 };
            if let Some(f) = check_timer(&mut slow_cheat, st, true, false, 47) {
                assert_eq!(f.check, CheckType::Timer);
                caught_103 = true;
                break;
            }
        }
        assert!(caught_103, "1.03x Timer (48.5ms/tick) must still trigger");

        // 3. 1.15x Timer (43ms/tick) -> STILL FLAGGED rapidly!
        let mut cheat = make_player(47);
        let mut ct = 1000u64;
        assert!(check_timer(&mut cheat, ct, true, false, 47).is_none());
        cheat.timer_balance_ms = 0.0;
        let mut caught_115 = false;
        for _ in 0..40 {
            ct += 43;
            if let Some(f) = check_timer(&mut cheat, ct, true, false, 47) {
                assert_eq!(f.check, CheckType::Timer);
                caught_115 = true;
                break;
            }
        }
        assert!(caught_115, "1.15x Timer (43ms/tick) must trigger cleanly");
    }

    #[test]
    fn c2_post_packet_coalesced_hitch_and_1_13_click_window_zero_fp_real_cheat_caught() {
        // 1. elapsedTicks == 2 / WiFi coalescing hitch (Move -> 1ms -> Animation -> 1ms -> Move) -> 0 FP!
        let mut hitch = make_player(47);
        let mut t = 1000u64;
        for tick in 1..=20u64 {
            // Tick T Move
            hitch.client_tick_counter = tick * 2 - 1;
            hitch.last_movement_packet_ms = t;
            hitch.prev_move_packet_dt_ms = 50;
            hitch.saw_movement_this_tick = true;
            // Coalesced tick T+1 Animation arrives 1ms after tick T's Move
            assert!(check_post_packet(&mut hitch, t + 1, 47, "Animation").is_none());
            // Tick T+1 Move arrives 1ms after Animation (gap_to_next_move = 1ms < 35ms)
            assert!(
                resolve_pending_post_packet_on_move(&mut hitch, t + 2).is_none(),
                "coalesced hitch must never flag PostPacket at tick={tick}"
            );
            t += 100;
        }
        assert_eq!(hitch.post_packet_buffer, 0.0);

        // 2. 1.13+ (protocol >= 393) LWJGL3 ClickWindow 2ms after Move -> 0 FP!
        for proto in [393, 765] {
            let mut lwjgl = make_player(proto);
            for tick in 1..=15u64 {
                let move_ts = 2000 + tick * 50;
                assert!(resolve_pending_post_packet_on_move(&mut lwjgl, move_ts).is_none());
                lwjgl.client_tick_counter = tick;
                lwjgl.last_movement_packet_ms = move_ts;
                lwjgl.prev_move_packet_dt_ms = 50;
                lwjgl.saw_movement_this_tick = true;
                assert!(check_post_packet(&mut lwjgl, move_ts + 2, proto, "ClickWindow").is_none());
            }
            assert!(resolve_pending_post_packet_on_move(&mut lwjgl, 2800).is_none());
            assert_eq!(lwjgl.post_packet_buffer, 0.0);
        }

        // 3. Real 1.8.9 PostPacket cheat (Move -> 2ms -> Animation -> 48ms -> Move) -> STILL FLAGGED!
        let mut cheat = make_player(47);
        let mut caught = false;
        for tick in 1..=8u64 {
            let move_ts = 3000 + tick * 50;
            if let Some(f) = resolve_pending_post_packet_on_move(&mut cheat, move_ts) {
                assert_eq!(f.check, CheckType::BadPackets);
                assert!(f.detail_en.contains("PostPacket"));
                caught = true;
                break;
            }
            cheat.client_tick_counter = tick;
            cheat.last_movement_packet_ms = move_ts;
            cheat.prev_move_packet_dt_ms = 50;
            cheat.saw_movement_this_tick = true;
            assert!(check_post_packet(&mut cheat, move_ts + 2, 47, "Animation").is_none());
        }
        assert!(caught, "real 1.8.9 PostPacket (Move -> 2ms -> Animation -> 48ms -> Move) must flag");
    }

    #[test]
    fn c3_inventory_move_shop_grace_decel_slippery_zero_fp_and_active_wasd_caught() {
        // 1. Sprint-into-BedWars-shop open-window grace (`max(rtt + 150, 200)`) -> 0 FP!
        let mut shop = make_player(765);
        shop.ping_ms = 100; // open grace = max(100 + 150, 200) = 250ms
        shop.sprinting = true;
        shop.open_window_since_ms = 5000;
        for tick in 1..=5u64 {
            let now = 5000 + (tick - 1) * 50; // 5000..=5200 (< 5250)
            shop.client_tick_counter = tick;
            shop.last_position_packet_ms = now;
            assert!(
                check_inventory_click_bad_packets(&mut shop, 1, tick as i16, 0, 0, now).is_none(),
                "sprint-into-shop click inside open-window grace must not flag"
            );
        }
        assert_eq!(shop.inv_move_buffer, 0.0);

        // 2. Passive ground deceleration (Speed II 0.393 -> 0.214 and Sprint 0.281 -> 0.153) -> 0 FP!
        let mut decel = make_player(47);
        decel.location.on_ground = true;
        decel.sprinting = false;
        let decel_steps = [(0.393, 0.214), (0.281, 0.153), (0.350, 0.191), (0.300, 0.164)];
        for (idx, (prev_s, cur_s)) in decel_steps.iter().enumerate() {
            let now = 6000 + idx as u64 * 50;
            decel.client_tick_counter = idx as u64 + 1;
            decel.last_position_packet_ms = now;
            decel.prev_horiz_speed = *prev_s;
            decel.velocity = (*cur_s, 0.0, 0.0);
            assert!(
                check_inventory_click_bad_packets(&mut decel, 0, idx as i16, 0, 0, now).is_none(),
                "passive ground friction deceleration ({prev_s} -> {cur_s}) must not flag"
            );
        }

        // 3. Slippery / liquid inertia (`pred_was_on_ice`, `pred_was_in_water`, `pred_was_in_lava`) -> 0 FP!
        for case in 0..3 {
            let mut slip = make_player(765);
            slip.sprinting = true;
            slip.velocity = (0.26, 0.0, 0.0);
            slip.prev_horiz_speed = 0.26;
            match case {
                0 => slip.pred_was_on_ice = true,
                1 => slip.pred_was_in_water = true,
                _ => slip.pred_was_in_lava = true,
            }
            for tick in 1..=6u64 {
                let now = 7000 + tick * 50;
                slip.client_tick_counter = tick;
                slip.last_position_packet_ms = now;
                assert!(
                    check_inventory_click_bad_packets(&mut slip, 0, tick as i16, 0, 0, now)
                        .is_none(),
                    "slippery/liquid case={case} must not flag InventoryMove"
                );
            }
        }

        // 4. Sustained active-WASD InventoryMove after open-window grace -> STILL FLAGGED!
        let mut cheat = make_player(765);
        cheat.location.on_ground = true;
        cheat.sprinting = false;
        cheat.open_window_since_ms = 1000;
        cheat.velocity = (0.22, 0.0, 0.0);
        cheat.prev_horiz_speed = 0.22;
        let mut caught = false;
        for tick in 1..=4u64 {
            let now = 2000 + tick * 50;
            cheat.client_tick_counter = tick;
            cheat.last_position_packet_ms = now;
            if let Some(f) = check_inventory_click_bad_packets(&mut cheat, 1, tick as i16, 0, 0, now) {
                assert_eq!(f.check, CheckType::BadPackets);
                assert!(f.detail_en.contains("InventoryMove"));
                caught = true;
                break;
            }
        }
        assert!(caught, "sustained active-WASD InventoryMove must flag");
    }

    #[test]
    fn c5_noslow_consume_end_and_1_13_underwater_swim_zero_fp() {
        // 1. 32-tick consumable finish transition on 1.21.4 (769, ping=80ms -> cutoff = 1370ms) -> 0 FP!
        let mut eat = make_player(769);
        eat.ping_ms = 80;
        eat.using_item = true;
        eat.sprinting = true;
        eat.last_using_item_is_consumable = true;
        eat.using_item_since_ms = 10_000;
        for offset in [1370u64, 1420, 1470, 1520, 1570, 1620] {
            assert!(
                check_noslow_protocol(&mut eat, 10_000 + offset).is_none(),
                "32-tick consume-end transition at +{offset}ms must not flag NoSlow-SprintUse"
            );
        }
        assert_eq!(eat.noslow_proto_buffer, 0.0);

        // Mid-consume sprinting (well before finish window) MUST still flag & isolate noslow_buffer!
        assert!(check_noslow_protocol(&mut eat, 10_200).is_none());
        assert!(check_noslow_protocol(&mut eat, 10_250).is_none());
        let f_mid = check_noslow_protocol(&mut eat, 10_300)
            .expect("mid-consume sprinting must still flag NoSlow-SprintUse");
        assert_eq!(f_mid.check, CheckType::Speed);
        assert_eq!(eat.noslow_buffer, 0.0);

        // 2. 1.13+ underwater swim-eating on sprint-cancelling versions (1.13 & 1.21.4) -> 0 FP!
        for proto in [393, 769] {
            let mut swim = make_player(proto);
            swim.using_item = true;
            swim.sprinting = true;
            swim.pred_was_in_water = true;
            swim.using_item_since_ms = 20_000;
            for i in 0..8u64 {
                assert!(
                    check_noslow_protocol(&mut swim, 20_200 + i * 50).is_none(),
                    "1.13+ (proto={proto}) underwater swim-eating must not flag NoSlow-SprintUse"
                );
            }
            assert_eq!(swim.noslow_proto_buffer, 0.0);
        }

        // 3. 1.8.9 in water while eating (no swim-sprint pose) -> STILL FLAGGED!
        let mut old_water = make_player(47);
        old_water.using_item = true;
        old_water.sprinting = true;
        old_water.pred_was_in_water = true;
        old_water.using_item_since_ms = 20_000;
        assert!(check_noslow_protocol(&mut old_water, 20_200).is_none());
        assert!(check_noslow_protocol(&mut old_water, 20_250).is_none());
        assert!(
            check_noslow_protocol(&mut old_water, 20_300).is_some(),
            "1.8.9 sprinting while eating in water must still flag NoSlow-SprintUse"
        );
    }

    #[test]
    fn m1_dup_slot_and_m5_shulker_cursor() {
        // 1. DuplicateSlot ignored while `pending_server_slot_change` is true
        let mut p = make_player(765);
        assert!(check_held_slot_bad_packets(&mut p, 3).is_none());
        p.pending_server_slot_change = true;
        for _ in 0..8 {
            assert!(
                check_held_slot_bad_packets(&mut p, 3).is_none(),
                "pending_server_slot_change must suppress DuplicateSlot"
            );
        }
        assert_eq!(p.dup_slot_buffer, 0.0);

        // Once server slot change is confirmed, valid slot changes decay buffer and 3 duplicates flag
        p.pending_server_slot_change = false;
        assert!(check_held_slot_bad_packets(&mut p, 3).is_none()); // buf = 1.0
        assert!(check_held_slot_bad_packets(&mut p, 4).is_none()); // valid change -> buf = 0.5
        assert!((p.dup_slot_buffer - 0.5).abs() < 1e-9);
        assert!(check_held_slot_bad_packets(&mut p, 4).is_none()); // buf = 1.5
        assert!(check_held_slot_bad_packets(&mut p, 4).is_none()); // buf = 2.5
        let f_dup = check_held_slot_bad_packets(&mut p, 4)
            .expect("dup_slot_buffer >= 3.0 must flag DuplicateSlot");
        assert_eq!(f_dup.check, CheckType::BadPackets);
        assert!((p.dup_slot_buffer - 1.5).abs() < 1e-9);

        // 2. Shulker Box cursor cy = 1.45 & 1.50 -> ZERO VL; cy = 2.0 -> STILL FLAGGED!
        assert!(check_place_face_and_cursor_bad_packets(1, Some((0.5, 1.45, 0.5))).is_none());
        assert!(check_place_face_and_cursor_bad_packets(1, Some((0.5, 1.50, 0.5))).is_none());
        let f_cy = check_place_face_and_cursor_bad_packets(1, Some((0.5, 2.0, 0.5)))
            .expect("cy=2.0 must flag BadPackets");
        assert_eq!(f_cy.check, CheckType::BadPackets);
        assert!(f_cy.force_cancel);
    }

    #[test]
    fn confirmed_dup_posrot_followup_helper_matches_timer_window() {
        let mut p = make_player(765);
        assert!(!is_confirmed_dup_posrot_followup(&p, 1_000));

        // Pending without confirmation -> false.
        p.pending_dup_posrot_ms = Some(1_000);
        assert!(!is_confirmed_dup_posrot_followup(&p, 1_005));

        // Confirmed by UseItem within < 25ms -> true; at >= 25ms -> false.
        confirm_dup_posrot_use_item(&mut p, 1_001);
        assert!(is_confirmed_dup_posrot_followup(&p, 1_002));
        assert!(is_confirmed_dup_posrot_followup(&p, 1_024));
        assert!(!is_confirmed_dup_posrot_followup(&p, 1_025));
    }

    #[test]
    fn unaccepted_transaction_pong_flags_bad_packets() {
        let f = check_transaction_anomaly(&TxPongAnomaly::UnacceptedTransaction(-42))
            .expect("UnacceptedTransaction(-42) must flag BadPackets");
        assert_eq!(f.check, CheckType::BadPackets);
        assert!((f.vl - 2.0).abs() < 1e-9);
        assert!(!f.force_cancel);
        assert_eq!(
            f.detail_en,
            "Unaccepted transaction pong (id=-42, accepted=false)"
        );
        assert_eq!(
            f.detail_zh,
            "事务确认包被客户端拒绝 (id=-42, accepted=false)"
        );
    }

    #[test]
    fn contextual_blink_idle_1500ms_zero_fp_and_combat_bridging_tightened() {
        // 1. Out-of-combat 1500ms HK TCP-relay stall + 30 catch-up packets -> 0 FP!
        let mut idle = make_player(769);
        let mut t = 1_000u64;
        assert!(check_timer(&mut idle, t, true, false, 769).is_none());
        idle.timer_balance_ms = 0.0;
        t += 1_500; // 1500ms stall -> 1450ms credit (under 1900ms idle cap)
        assert!(check_timer(&mut idle, t, true, false, 769).is_none());
        assert!(
            (idle.timer_pause_credit_ms - 1_450.0).abs() < 1e-6,
            "idle 1500ms stall should earn 1450ms pause credit, got {}",
            idle.timer_pause_credit_ms
        );
        for i in 0..30 {
            t += 1;
            let res = check_timer(&mut idle, t, true, false, 769);
            assert!(
                res.is_none(),
                "out-of-combat 1500ms stall catch-up false-flagged at pkt #{i}: {res:?}"
            );
        }

        // 2. Active-combat 1200ms stall + 30-packet dump -> credit clamped to 900ms & flags Timer (Blink)!
        let mut combat = make_player(47);
        let mut ct = 10_000u64;
        assert!(check_timer(&mut combat, ct, true, false, 47).is_none());
        combat.timer_balance_ms = 0.0;
        combat.last_attack_ms = ct; // active combat within 3500ms window
        ct += 1_200; // 1200ms stall -> credit strictly capped at 900ms!
        assert!(check_timer(&mut combat, ct, true, false, 47).is_none());
        assert!(
            (combat.timer_pause_credit_ms - TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS).abs() < 1e-6,
            "active-combat pause credit must clamp at 900ms, got {}",
            combat.timer_pause_credit_ms
        );
        let mut saw_combat_blink = false;
        for _ in 0..30 {
            ct += 1;
            if let Some(f) = check_timer(&mut combat, ct, true, false, 47) {
                if f.detail_en.contains("Blink") {
                    assert_eq!(f.check, CheckType::Timer);
                    assert!((f.vl - 3.0).abs() < 1e-9);
                    saw_combat_blink = true;
                    break;
                }
            }
        }
        assert!(
            saw_combat_blink,
            "active-combat 1200ms stall + 30-packet dump must flag Timer (Blink)"
        );

        // 3. Active bridging clamps previously banked idle 1900ms credit down to 900ms and
        //    enforces the tightened 28-packet paused moving burst cap.
        let mut bridge = make_player(47);
        let mut bt = 20_000u64;
        assert!(check_timer(&mut bridge, bt, true, false, 47).is_none());
        bt += 2_000; // idle stall -> banks full 1900ms
        assert!(check_timer(&mut bridge, bt, true, false, 47).is_none());
        assert!((bridge.timer_pause_credit_ms - TIMER_MAX_PAUSE_CREDIT_MS).abs() < 1e-6);
        bridge.last_bridge_place_ms = bt; // enters active bridging window (<= 2500ms)
        bt += 1;
        assert!(check_timer(&mut bridge, bt, true, false, 47).is_none());
        assert!(
            bridge.timer_pause_credit_ms <= TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS,
            "entering bridging must clamp banked idle credit to <= 900ms, got {}",
            bridge.timer_pause_credit_ms
        );
    }

    #[test]
    fn noslow_sprint_start_and_packet_cycle_short_window_detection() {
        // 1. NoSlow-SprintStart exemptions (<50ms, underwater 1.13+, Creative, stall grace,
        //    exempt_ticks, and Consumable finish >= 1500ms) -> 0 FP!
        let mut p = make_player(765);
        p.using_item = true;
        p.using_item_since_ms = 10_000;
        p.last_use_kind = ItemUseKind::Consumable;

        // Default exempt_ticks == 5 must exempt.
        assert!(check_noslow_sprint_start(&mut p, 10_200, false).is_none());
        assert_eq!(p.noslow_cycle_buffer, 0.0);

        p.exempt_ticks = 0;
        // < 50ms boundary must exempt.
        assert!(check_noslow_sprint_start(&mut p, 10_049, false).is_none());
        // Underwater 1.13+ swim must exempt.
        assert!(check_noslow_sprint_start(&mut p, 10_200, true).is_none());
        // Timer stall grace must exempt.
        p.timer_stall_grace_ticks = 2;
        assert!(check_noslow_sprint_start(&mut p, 10_200, false).is_none());
        p.timer_stall_grace_ticks = 0;
        // Creative / Spectator must exempt.
        p.gamemode = GameMode::Creative;
        assert!(check_noslow_sprint_start(&mut p, 10_200, false).is_none());
        p.gamemode = GameMode::Survival;
        // Consumable finish RTT grace (>= 1500ms at 0 ping) must exempt.
        assert!(check_noslow_sprint_start(&mut p, 11_500, false).is_none());
        assert_eq!(p.noslow_cycle_buffer, 0.0);

        // 2. Repeated StartSprinting while using item (>= 50ms) flags Speed (NoSlow-SprintStart)
        //    on the 2nd attempt and drains buffer to 1.0!
        assert!(check_noslow_sprint_start(&mut p, 10_080, false).is_none());
        assert!((p.noslow_cycle_buffer - 1.0).abs() < 1e-9);
        let f_start = check_noslow_sprint_start(&mut p, 10_130, false)
            .expect("2nd StartSprinting while using item must flag NoSlow-SprintStart");
        assert_eq!(f_start.check, CheckType::Speed);
        assert!((f_start.vl - 2.0).abs() < 1e-9);
        assert!(!f_start.force_cancel);
        assert!(f_start.detail_en.contains("Speed (NoSlow-SprintStart)"));
        assert!((p.noslow_cycle_buffer - 1.0).abs() < 1e-9);

        // 3. Short-window 1-2 tick NoSlow-PacketCycle catches 4 rapid sprint-maintained pulses!
        let mut cyc = make_player(47);
        cyc.exempt_ticks = 0;
        let mut flagged_cycle = None;
        for pulse in 1..=4u64 {
            let start = 20_000 + pulse * 300;
            cyc.using_item = true;
            cyc.using_item_since_ms = start;
            cyc.use_pulse_kept_sprint = true;
            cyc.use_pulse_move_ticks = if pulse % 2 == 0 { 2 } else { 1 };
            cyc.use_pulse_max_horiz = 0.28;
            let res = check_noslow_packet_cycle_on_release(&mut cyc, start + 100, false);
            if pulse < 4 {
                assert!(res.is_none(), "pulse #{pulse} should buffer before 4.0");
            } else {
                flagged_cycle = res;
            }
        }
        let f_cyc = flagged_cycle.expect("4th 1-2 tick sprint item-use pulse must flag PacketCycle");
        assert_eq!(f_cyc.check, CheckType::Speed);
        assert!((f_cyc.vl - 2.0).abs() < 1e-9);
        assert!(!f_cyc.force_cancel);
        assert!(f_cyc.detail_en.contains("Speed (NoSlow-PacketCycle)"));
        assert!((cyc.noslow_cycle_buffer - 2.0).abs() < 1e-9);

        // 4. Legitimate non-sprinting item use gets 0 FP and decays noslow_cycle_buffer by 0.5!
        for pulse in 0..4u64 {
            let start = 30_000 + pulse * 400;
            cyc.using_item = true;
            cyc.using_item_since_ms = start;
            cyc.use_pulse_kept_sprint = false;
            cyc.use_pulse_move_ticks = 2;
            cyc.use_pulse_max_horiz = 0.08;
            assert!(
                check_noslow_packet_cycle_on_release(&mut cyc, start + 100, false).is_none(),
                "legitimate non-sprinting item use must never flag NoSlow-PacketCycle"
            );
        }
        assert_eq!(cyc.noslow_cycle_buffer, 0.0);
    }

    #[test]
    fn post_packet_four_new_kinds_version_gating() {
        // 1. On 1.8.9 (47), ALL 4 new PostPacket kinds must trigger BadPackets (PostPacket).
        for packet_name in [
            "PlayerBlockPlacement",
            "PlayerDigging",
            "EntityAction",
            "UseEntityInteract",
        ] {
            let mut p = make_player(47);
            let mut caught = false;
            for tick in 1..=8u64 {
                let move_ts = 5_000 + tick * 50;
                if let Some(f) = resolve_pending_post_packet_on_move(&mut p, move_ts) {
                    assert_eq!(f.check, CheckType::BadPackets);
                    assert!(f.detail_en.contains("PostPacket"));
                    caught = true;
                    break;
                }
                p.client_tick_counter = tick;
                p.last_movement_packet_ms = move_ts;
                p.prev_move_packet_dt_ms = 50;
                p.saw_movement_this_tick = true;
                assert!(check_post_packet(&mut p, move_ts + 2, 47, packet_name).is_none());
            }
            assert!(
                caught,
                "1.8.9 (47) PostPacket must flag '{packet_name}' sent right after Move"
            );
        }

        // 2. On 1.17+ (755, 765), PlayerBlockPlacement & UseEntityInteract MUST be exempt (0 FP)!
        for proto in [PROTO_1_17, 765] {
            for packet_name in ["PlayerBlockPlacement", "UseEntityInteract"] {
                let mut p = make_player(proto);
                for tick in 1..=12u64 {
                    let move_ts = 6_000 + tick * 50;
                    assert!(
                        resolve_pending_post_packet_on_move(&mut p, move_ts).is_none(),
                        "proto={proto} '{packet_name}' must never flag PostPacket"
                    );
                    p.client_tick_counter = tick;
                    p.last_movement_packet_ms = move_ts;
                    p.prev_move_packet_dt_ms = 50;
                    p.saw_movement_this_tick = true;
                    assert!(check_post_packet(&mut p, move_ts + 2, proto, packet_name).is_none());
                }
                assert!(resolve_pending_post_packet_on_move(&mut p, 7_000).is_none());
                assert_eq!(p.post_packet_buffer, 0.0);
            }
        }

        // 3. On 1.17 (755) / 1.20.4 (765), PlayerDigging & EntityAction remain enforced,
        //    while 1.20.5+ (766) exempts them via global >= PROTO_1_20_5 guard.
        for packet_name in ["PlayerDigging", "EntityAction"] {
            let mut p755 = make_player(PROTO_1_17);
            let mut caught_755 = false;
            for tick in 1..=8u64 {
                let move_ts = 8_000 + tick * 50;
                if let Some(f) = resolve_pending_post_packet_on_move(&mut p755, move_ts) {
                    assert_eq!(f.check, CheckType::BadPackets);
                    caught_755 = true;
                    break;
                }
                p755.client_tick_counter = tick;
                p755.last_movement_packet_ms = move_ts;
                p755.prev_move_packet_dt_ms = 50;
                p755.saw_movement_this_tick = true;
                assert!(check_post_packet(&mut p755, move_ts + 2, PROTO_1_17, packet_name).is_none());
            }
            assert!(
                caught_755,
                "1.17 (755) PostPacket must still enforce '{packet_name}'"
            );

            let mut p766 = make_player(PROTO_1_20_5);
            for tick in 1..=10u64 {
                let move_ts = 9_000 + tick * 50;
                assert!(resolve_pending_post_packet_on_move(&mut p766, move_ts).is_none());
                p766.client_tick_counter = tick;
                p766.last_movement_packet_ms = move_ts;
                p766.prev_move_packet_dt_ms = 50;
                p766.saw_movement_this_tick = true;
                assert!(check_post_packet(&mut p766, move_ts + 2, PROTO_1_20_5, packet_name).is_none());
            }
            assert_eq!(p766.post_packet_buffer, 0.0);
        }
    }

    #[test]
    fn noslow_mc_152728_and_25w04a_protocol_gating() {
        // 1. MC-152728 (1.14–1.21.3: 477..=768) & 25w04a revert (1.21.5+: >= 770):
        //    unmodified vanilla clients keep sprinting=true while using an item -> 0 FP for
        //    BOTH NoSlow-SprintUse and NoSlow-PacketCycle, while NoSlow-SprintStart stays active.
        for proto in [477, 765, 768, 770, 779] {
            assert!(!protocol_cancels_sprint_on_item_use(proto));

            let mut eat = make_player(proto);
            eat.using_item = true;
            eat.sprinting = true;
            eat.using_item_since_ms = 10_000;
            for i in 0..8u64 {
                assert!(
                    check_noslow_protocol(&mut eat, 10_200 + i * 50).is_none(),
                    "proto={proto} vanilla sprint-eating must not flag NoSlow-SprintUse"
                );
            }
            assert_eq!(eat.noslow_proto_buffer, 0.0);

            let mut pulse = make_player(proto);
            pulse.exempt_ticks = 0;
            for p_idx in 1..=6u64 {
                let start = 20_000 + p_idx * 300;
                pulse.using_item = true;
                pulse.using_item_since_ms = start;
                pulse.use_pulse_kept_sprint = true;
                pulse.use_pulse_move_ticks = 2;
                pulse.use_pulse_max_horiz = 0.28;
                assert!(
                    check_noslow_packet_cycle_on_release(&mut pulse, start + 100, false).is_none(),
                    "proto={proto} sprint-pulsing must not flag NoSlow-PacketCycle"
                );
            }
            assert_eq!(pulse.noslow_cycle_buffer, 0.0);

            // Active StartSprinting during item use STILL flags NoSlow-SprintStart on ALL versions.
            let mut ss = make_player(proto);
            ss.exempt_ticks = 0;
            ss.using_item = true;
            ss.using_item_since_ms = 30_000;
            assert!(check_noslow_sprint_start(&mut ss, 30_100, false).is_none());
            let f_ss = check_noslow_sprint_start(&mut ss, 30_150, false)
                .expect("NoSlow-SprintStart must remain active on all versions");
            assert_eq!(f_ss.check, CheckType::Speed);
            assert!(f_ss.detail_en.contains("NoSlow-SprintStart"));
        }

        // 2. Pre-1.14 (1.8.9 = 47, 1.13 = 393) & 1.21.4 (769) where vanilla strictly cancels
        //    sprint on item use -> STILL flag BOTH NoSlow-SprintUse and NoSlow-PacketCycle!
        for proto in [47, 393, 769] {
            assert!(protocol_cancels_sprint_on_item_use(proto));

            let mut eat = make_player(proto);
            eat.using_item = true;
            eat.sprinting = true;
            eat.using_item_since_ms = 10_000;
            assert!(check_noslow_protocol(&mut eat, 10_200).is_none());
            assert!(check_noslow_protocol(&mut eat, 10_250).is_none());
            let f_use = check_noslow_protocol(&mut eat, 10_300)
                .expect("sprint-cancelling protocol must still flag NoSlow-SprintUse");
            assert_eq!(f_use.check, CheckType::Speed);
            assert!(f_use.detail_en.contains("NoSlow-SprintUse"));

            let mut pulse = make_player(proto);
            pulse.exempt_ticks = 0;
            let mut flagged = None;
            for p_idx in 1..=4u64 {
                let start = 20_000 + p_idx * 300;
                pulse.using_item = true;
                pulse.using_item_since_ms = start;
                pulse.use_pulse_kept_sprint = true;
                pulse.use_pulse_move_ticks = 2;
                pulse.use_pulse_max_horiz = 0.28;
                flagged = check_noslow_packet_cycle_on_release(&mut pulse, start + 100, false);
            }
            let f_cyc = flagged.expect("sprint-cancelling protocol must still flag NoSlow-PacketCycle");
            assert_eq!(f_cyc.check, CheckType::Speed);
            assert!(f_cyc.detail_en.contains("NoSlow-PacketCycle"));
        }
    }

    #[test]
    fn post_packet_1_20_4_synthetic_pre_use_item_posrot_zero_fp() {
        // 1. Vanilla 1.20.4 (765): handleKeybinds() sends synthetic PosRot -> UseItem ->
        //    EntityAction (0ms later in sendPosition()) -> next Move (50ms later) -> 0 PostPacket FP!
        let mut p = make_player(765);
        let mut t = 10_000u64;
        assert!(check_timer(&mut p, t, true, false, 765).is_none());
        p.timer_balance_ms = 0.0;

        for tick in 1..=15u64 {
            t += 50;
            assert!(
                resolve_pending_post_packet_on_move(&mut p, t).is_none(),
                "1.20.4 synthetic pre-UseItem PosRot sequence false-flagged PostPacket at tick={tick}"
            );
            // Synthetic pre-UseItem stationary PosRot at start of tick T
            assert!(check_timer(&mut p, t, true, true, 765).is_none());
            assert_eq!(p.pending_dup_posrot_ms, Some(t));
            p.client_tick_counter = tick;
            p.last_movement_packet_ms = t;
            p.prev_move_packet_dt_ms = 50;
            p.saw_movement_this_tick = true;

            // UseItem immediately confirms synthetic PosRot and clears PostPacket latch
            confirm_dup_posrot_use_item(&mut p, t);
            assert!(!p.saw_movement_this_tick);
            assert_eq!(p.pending_post_action_ms, None);

            // EntityAction arrives 0ms later (from sendPosition() in the same tick)
            assert!(check_post_packet(&mut p, t, 765, "EntityAction").is_none());
            assert_eq!(p.pending_post_action_ms, None);
        }
        // Final next Move 50ms later
        assert!(resolve_pending_post_packet_on_move(&mut p, t + 50).is_none());
        assert_eq!(p.post_packet_buffer, 0.0);

        // 2. Billed same-tick duplicate PosRot confirmed by UseItem also clears PostPacket latch
        //    even when `pending_dup_posrot_ms` is absent (`had_billed` path).
        let mut billed = make_player(765);
        assert!(check_timer(&mut billed, 20_000, true, false, 765).is_none());
        billed.timer_balance_ms = 0.0;
        assert!(check_timer(&mut billed, 20_010, true, true, 765).is_none()); // unconfirmed skip
        assert!(check_timer(&mut billed, 20_020, true, true, 765).is_none()); // billed dup
        assert_eq!(billed.last_dup_posrot_billed_ms, 20_020);
        billed.pending_dup_posrot_ms = None;
        billed.saw_movement_this_tick = true;
        billed.pending_post_action_ms = Some(20_020);
        confirm_dup_posrot_use_item(&mut billed, 20_021);
        assert!(!billed.saw_movement_this_tick);
        assert_eq!(billed.pending_post_action_ms, None);

        // 3. Genuine 1.20.4 PostPacket (real Move -> EntityAction 2ms later without UseItem) STILL flags!
        let mut cheat = make_player(765);
        let mut caught = false;
        for tick in 1..=8u64 {
            let move_ts = 30_000 + tick * 50;
            if let Some(f) = resolve_pending_post_packet_on_move(&mut cheat, move_ts) {
                assert_eq!(f.check, CheckType::BadPackets);
                assert!(f.detail_en.contains("PostPacket"));
                caught = true;
                break;
            }
            cheat.client_tick_counter = tick;
            cheat.last_movement_packet_ms = move_ts;
            cheat.prev_move_packet_dt_ms = 50;
            cheat.saw_movement_this_tick = true;
            assert!(check_post_packet(&mut cheat, move_ts + 2, 765, "EntityAction").is_none());
        }
        assert!(caught, "genuine 1.20.4 PostPacket EntityAction must still flag");
    }

    #[test]
    fn combat_single_1150ms_hk_rto_zero_fp_and_repeated_or_1500ms_blink_caught() {
        // 1. Single 1150ms (23-packet: 1 stall-ending + 22 catch-up @ 1ms) HK TCP L4 relay RTO
        //    stall during active combat -> 0 FP (increments blink_burst_buffer instead of vl=3.0).
        let mut hk = make_player(765);
        let mut t = 10_000u64;
        for _ in 0..5 {
            assert!(check_timer(&mut hk, t, true, false, 765).is_none());
            t += 50;
        }
        hk.timer_balance_ms = 0.0;
        hk.last_attack_ms = t - 50; // active combat

        // 1150ms stall (23 total packets = 1 stall-ending packet + 22 catch-up packets @ 1ms)
        t += 1_100; // total elapsed from last pkt (t - 50) = 1150ms -> 900ms combat credit cap
        assert!(check_timer(&mut hk, t, true, false, 765).is_none());
        for i in 0..22 {
            t += 1;
            let res = check_timer(&mut hk, t, true, false, 765);
            assert!(
                res.is_none(),
                "single 1150ms (23-pkt) HK combat RTO stall false-flagged at pkt #{i}: {res:?}"
            );
        }
        assert!(
            hk.blink_burst_buffer >= 1.0 && hk.blink_burst_buffer < BLINK_BURST_TRIGGER_BUFFER,
            "single 1150ms combat stall should buffer 1.0 without instant Blink, got {}",
            hk.blink_burst_buffer
        );

        // 2. Repeated 1150ms (23-packet) combat stalls -> flags Timer (Blink, vl=3.0) on 2nd stall!
        for _ in 0..6 {
            t += 50;
            let _ = check_timer(&mut hk, t, true, false, 765);
        }
        hk.last_attack_ms = t; // still in active combat
        t += 1_150;
        assert!(check_timer(&mut hk, t, true, false, 765).is_none());
        let mut caught_repeated = false;
        for _ in 0..22 {
            t += 1;
            if let Some(f) = check_timer(&mut hk, t, true, false, 765) {
                if f.detail_en.contains("Blink") {
                    assert_eq!(f.check, CheckType::Timer);
                    assert!((f.vl - 3.0).abs() < 1e-9);
                    caught_repeated = true;
                    break;
                }
            }
        }
        assert!(
            caught_repeated,
            "repeated 1150ms combat stalls must flag Timer (Blink)"
        );

        // 3. Single 1500ms (30-packet) combat Blink -> flags Timer (Blink, vl=3.0) immediately!
        let mut big = make_player(765);
        let mut bt = 30_000u64;
        assert!(check_timer(&mut big, bt, true, false, 765).is_none());
        big.timer_balance_ms = 0.0;
        big.last_attack_ms = bt;
        bt += 1_500;
        assert!(check_timer(&mut big, bt, true, false, 765).is_none());
        let mut caught_1500 = false;
        for _ in 0..29 {
            bt += 1;
            if let Some(f) = check_timer(&mut big, bt, true, false, 765) {
                if f.detail_en.contains("Blink") {
                    assert_eq!(f.check, CheckType::Timer);
                    assert!((f.vl - 3.0).abs() < 1e-9);
                    caught_1500 = true;
                    break;
                }
            }
        }
        assert!(
            caught_1500,
            "single 1500ms (30-pkt) combat Blink must flag Timer (Blink) immediately"
        );

        // 4. Entering combat mid-drain of a pre-combat idle stall must NOT retroactively destroy
        //    legitimately earned idle pause credit while `timer_pause_burst_covered_ms > 0.0`.
        let mut mid = make_player(765);
        let mut mt = 40_000u64;
        assert!(check_timer(&mut mid, mt, true, false, 765).is_none());
        mid.timer_balance_ms = 0.0;
        mt += 1_400; // idle stall -> 1350ms pause credit
        assert!(check_timer(&mut mid, mt, true, false, 765).is_none());
        assert!((mid.timer_pause_credit_ms - 1_350.0).abs() < 1e-6);
        // Drain first 3 packets while still idle -> timer_pause_burst_covered_ms == 147.0 > 0.0
        for _ in 0..3 {
            mt += 1;
            assert!(check_timer(&mut mid, mt, true, false, 765).is_none());
        }
        assert!(mid.timer_pause_burst_covered_ms > 0.0);
        let credit_before_kb = mid.timer_pause_credit_ms;
        assert!(credit_before_kb > TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS);

        // Enemy hits player mid-drain -> enters combat/KB window, credit must NOT drop to 900ms!
        mid.kb_grace_ticks = 4;
        mt += 1;
        assert!(check_timer(&mut mid, mt, true, false, 765).is_none());
        assert!(
            (mid.timer_pause_credit_ms - (credit_before_kb - 49.0)).abs() < 1e-6,
            "entering combat mid-drain must not retroactively clamp idle pause credit (expected {}, got {})",
            credit_before_kb - 49.0,
            mid.timer_pause_credit_ms
        );
    }
}
