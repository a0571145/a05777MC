//! Core thread-safe anticheat engine (`AnticheatEngine`) orchestrating all 14 checks
//! via the clean-room 1:1 movement prediction engine (`prediction`), 3D multi-box
//! collision cache (`collision`), Grim-style transaction timeline (`transaction`),
//! combat/aim/autoclicker suite (`checks_combat`), world interaction suite
//! (`checks_world`), and protocol/Timer/Blink suite (`checks_protocol`).

use crate::aabb::{Aabb, PLAYER_HEIGHT};
use crate::blocks::{block_collision_top_y_for_protocol, is_placeable_against, BlockLookup};
use crate::checks::{
    dig_status, generic_ban_message, generic_kick_message, CheckType, CheckViolation,
    ViolationAction,
};
use crate::checks_combat::{self, CombatFinding};
use crate::checks_protocol::{self, ProtocolFinding};
use crate::checks_world::{self, WorldFinding};
use crate::collision::{collect_collision_boxes, BoxList, LocalWorldCache, RaycastWorldCache};
use crate::player::{
    ItemUseKind, PendingKnockback, PendingVerticalKb, PlayerCheckData, TrackedCombatEntity,
    MAX_ENTITY_IN_FLIGHT_UPDATES, MAX_TRACKED_COMBAT_ENTITIES,
};
use crate::prediction::{self, MovementViolationKind, Phase3dOutcome, PredictionInput};
use crate::transaction::{TxEvent, TxPongAnomaly};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, EntityId, GameMode, Location, ServerLanguage,
};
use a05777mc_world::block;
use dashmap::{DashMap, DashSet};
use parking_lot::{Mutex, RwLock};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

static NEXT_ENGINE_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static CFG_CACHE: RefCell<(u64, u64, Option<Arc<CompiledAnticheatConfig>>)> =
        const { RefCell::new((0, 0, None)) };
}

impl From<bool> for ItemUseKind {
    #[inline]
    fn from(is_consumable: bool) -> Self {
        if is_consumable {
            ItemUseKind::Consumable
        } else {
            ItemUseKind::None
        }
    }
}

#[cfg(test)]
use crate::blocks::{
    block_collision_heights_for_protocol, block_collision_top_y, block_hardness,
    expected_break_time_ms, is_full_cube, is_liquid, is_vanilla_instant_break,
};
#[cfg(test)]
use a05777mc_types::Direction;

/// Vanilla Minecraft `(double) 0.98F` vertical air drag multiplier.
const MC_GRAVITY_DRAG: f64 = 0.9800000190734863;
/// Hard ceiling on client-reported KeepAlive ping used in any grace or lag-compensation window.
const MAX_COMPENSATED_PING_MS: u64 = 600;
const MAX_COMPENSATED_PING_U32: u32 = 600;
/// Maximum entries inserted from a single `record_recent_block_*` batch (protects against
/// 50,000-block arena rollbacks bloating transient recent-change maps).
const MAX_RECENT_BATCH_INSERT: usize = 512;
/// Hard per-world cap on entries retained in transient recent-place / recent-break maps
/// so malicious placement/break spam cannot trigger unbounded memory growth.
const MAX_RECENT_WORLD_ENTRIES: usize = 4096;
const RECENT_TTL_MS: u64 = 1_500;
const RECENT_PRUNE_INTERVAL_MS: u64 = 500;
/// Maximum consecutive airborne ticks allowed atop a server-cancelled ghost placement.
const MAX_GHOST_AIR_TICKS: u8 = 6;
/// Maximum upward ticks allowed atop a server-cancelled ghost placement.
const MAX_GHOST_UP_TICKS: u8 = 2;

/// Result of [`AnticheatEngine::check_movement_detailed`], combining emitted violations with
/// the player's post-check `pending_teleport` state to eliminate a second lock round-trip.
#[derive(Clone, Debug, Default)]
pub struct MovementCheckResult {
    pub violations: Vec<CheckViolation>,
    pub pending_teleport: bool,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum PunishAction {
    Alert,
    Cancel,
    Setback,
    Kick,
    Ban,
}

impl PunishAction {
    fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("ban") {
            Self::Ban
        } else if s.eq_ignore_ascii_case("kick") {
            Self::Kick
        } else if s.eq_ignore_ascii_case("setback") {
            Self::Setback
        } else if s.eq_ignore_ascii_case("cancel") {
            Self::Cancel
        } else {
            Self::Alert
        }
    }
}

#[derive(Copy, Clone, Debug)]
struct CompiledCheckConfig {
    enabled: bool,
    max_vl: f64,
    setback_vl: f64,
    punish_action: PunishAction,
}

#[derive(Clone, Debug)]
struct CompiledAnticheatConfig {
    enabled: bool,
    vl_decay_interval_secs: u64,
    vl_decay_amount: f64,
    lag_compensation_ms: u64,
    max_ping_for_strict_checks_ms: u32,
    auto_kick_enabled: bool,
    disabled_worlds: Vec<String>,
    checks: [CompiledCheckConfig; CheckType::COUNT],
}

impl CompiledAnticheatConfig {
    fn compile(cfg: &AnticheatConfig) -> Self {
        let mut checks = [CompiledCheckConfig {
            enabled: true,
            max_vl: 10.0,
            setback_vl: 4.0,
            punish_action: PunishAction::Setback,
        }; CheckType::COUNT];
        for check in CheckType::ALL {
            let c = cfg.check_config(check.config_key());
            checks[check.index()] = CompiledCheckConfig {
                enabled: c.enabled,
                max_vl: c.max_vl,
                setback_vl: c.setback_vl,
                punish_action: PunishAction::from_str(&c.punish_action),
            };
        }
        let disabled_worlds: Vec<String> = cfg
            .disabled_worlds
            .iter()
            .map(|w| w.trim().to_ascii_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        Self {
            enabled: cfg.enabled,
            vl_decay_interval_secs: cfg.vl_decay_interval_secs,
            vl_decay_amount: cfg.vl_decay_amount,
            lag_compensation_ms: cfg.lag_compensation_ms,
            max_ping_for_strict_checks_ms: cfg.max_ping_for_strict_checks_ms,
            auto_kick_enabled: cfg.auto_kick_enabled,
            disabled_worlds,
            checks,
        }
    }

    #[inline]
    fn check(&self, check: CheckType) -> CompiledCheckConfig {
        self.checks[check.index()]
    }

    #[inline]
    fn is_world_disabled(&self, world: &str) -> bool {
        !self.disabled_worlds.is_empty()
            && self
                .disabled_worlds
                .iter()
                .any(|w| w.eq_ignore_ascii_case(world))
    }
}

#[inline]
fn encode_language(language: ServerLanguage) -> u8 {
    match language {
        ServerLanguage::Zh => 0,
        ServerLanguage::En => 1,
    }
}

#[inline]
fn decode_language(raw: u8) -> ServerLanguage {
    if raw == 1 {
        ServerLanguage::En
    } else {
        ServerLanguage::Zh
    }
}

/// Lock-ordering-safe per-world shard for transient recent-change tracking.
///
/// Invariant: `self.worlds` (DashMap) and `shard.map` (`RwLock`) are NEVER nested in either
/// direction. Empty shards are retired under `shard.map.write()` via `retired.store(true, Release)`,
/// unlocked, and only then evicted with `remove_if(|_, cur| Arc::ptr_eq(cur, &expected))` without
/// touching `cur.map`.
struct WorldShard<V> {
    map: RwLock<HashMap<BlockPos, V>>,
    retired: AtomicBool,
}

impl<V> WorldShard<V> {
    #[inline]
    fn new() -> Self {
        Self {
            map: RwLock::new(HashMap::new()),
            retired: AtomicBool::new(false),
        }
    }
}

type WorldPlacesShard = Arc<WorldShard<u64>>;
type WorldBreaksShard = Arc<WorldShard<(BlockState, u64, Option<Uuid>)>>;

struct RecentWorldPlaces {
    worlds: DashMap<String, WorldPlacesShard>,
    approx_count: AtomicUsize,
    last_prune_ms: AtomicU64,
}

impl RecentWorldPlaces {
    fn new() -> Self {
        Self {
            worlds: DashMap::new(),
            approx_count: AtomicUsize::new(0),
            last_prune_ms: AtomicU64::new(0),
        }
    }

    #[inline]
    fn is_empty_fast(&self) -> bool {
        self.approx_count.load(Ordering::Relaxed) == 0
    }

    #[inline]
    fn world_shard(&self, world: &str) -> Option<WorldPlacesShard> {
        if self.is_empty_fast() {
            return None;
        }
        self.worlds.get(world).and_then(|e| {
            let shard = Arc::clone(e.value());
            if shard.retired.load(Ordering::Acquire) {
                None
            } else {
                Some(shard)
            }
        })
    }

    fn record(&self, world: &str, positions: &[BlockPos], now_ms: u64) {
        if positions.is_empty() {
            return;
        }
        let capped = &positions[..positions.len().min(MAX_RECENT_BATCH_INSERT)];
        let mut shard = self.get_or_create_shard(world);
        let mut added = 0usize;
        let mut pruned = 0usize;
        for _ in 0..4 {
            let mut map = shard.map.write();
            if shard.retired.load(Ordering::Acquire) {
                drop(map);
                shard = self.get_or_create_shard(world);
                continue;
            }
            if map.len().saturating_add(capped.len()) > MAX_RECENT_WORLD_ENTRIES {
                let before_prune = map.len();
                map.retain(|_, ts| now_ms.saturating_sub(*ts) <= RECENT_TTL_MS);
                pruned = before_prune.saturating_sub(map.len());
            }
            let before = map.len();
            for &pos in capped {
                if map.len() >= MAX_RECENT_WORLD_ENTRIES && !map.contains_key(&pos) {
                    continue;
                }
                map.insert(pos, now_ms);
            }
            added = map.len().saturating_sub(before);
            break;
        }
        if added > pruned {
            self.approx_count
                .fetch_add(added - pruned, Ordering::Relaxed);
        } else if pruned > added {
            let diff = pruned - added;
            let min_rem = if added > 0 { added } else { 0 };
            let _ = self.approx_count.try_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |cur| Some(cur.saturating_sub(diff).max(min_rem)),
            );
        }
        self.maybe_prune(now_ms);
    }

    fn get_or_create_shard(&self, world: &str) -> WorldPlacesShard {
        if let Some(existing) = self.worlds.get(world) {
            if !existing.value().retired.load(Ordering::Acquire) {
                return Arc::clone(existing.value());
            }
        }
        let fresh = Arc::new(WorldShard::new());
        match self.worlds.entry(world.to_string()) {
            dashmap::mapref::entry::Entry::Occupied(mut occ) => {
                if occ.get().retired.load(Ordering::Acquire) {
                    *occ.get_mut() = Arc::clone(&fresh);
                    fresh
                } else {
                    Arc::clone(occ.get())
                }
            }
            dashmap::mapref::entry::Entry::Vacant(vac) => {
                vac.insert(Arc::clone(&fresh));
                fresh
            }
        }
    }

    fn maybe_prune(&self, now_ms: u64) {
        if self.is_empty_fast() {
            return;
        }
        let last_prune = self.last_prune_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last_prune) < RECENT_PRUNE_INTERVAL_MS {
            return;
        }
        if self
            .last_prune_ms
            .compare_exchange(last_prune, now_ms, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let snapshot: Vec<(String, WorldPlacesShard)> = self
            .worlds
            .iter()
            .map(|e| (e.key().clone(), Arc::clone(e.value())))
            .collect();
        let mut total_removed = 0usize;
        let mut total_remaining = 0usize;
        let mut empty_worlds = Vec::new();
        for (world_name, shard) in snapshot {
            let mut map = shard.map.write();
            let before = map.len();
            map.retain(|_, ts| now_ms.saturating_sub(*ts) <= RECENT_TTL_MS);
            let after = map.len();
            total_removed += before.saturating_sub(after);
            total_remaining += after;
            if after == 0 {
                shard.retired.store(true, Ordering::Release);
                drop(map);
                empty_worlds.push((world_name, shard));
            } else {
                let cap = map.capacity();
                if cap > 1024 && after < cap / 8 {
                    map.shrink_to_fit();
                }
            }
        }
        for (world_name, expected) in empty_worlds {
            self.worlds
                .remove_if(&world_name, |_, cur| Arc::ptr_eq(cur, &expected));
        }
        if total_removed > 0 {
            let min_rem = usize::from(total_remaining > 0);
            let _ = self.approx_count.try_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |cur| Some(cur.saturating_sub(total_removed).max(min_rem)),
            );
        }
    }

    #[cfg(test)]
    fn contains_world(&self, world: &str) -> bool {
        self.worlds.contains_key(world)
    }
}

struct RecentWorldBreaks {
    worlds: DashMap<String, WorldBreaksShard>,
    approx_count: AtomicUsize,
    last_prune_ms: AtomicU64,
}

impl RecentWorldBreaks {
    fn new() -> Self {
        Self {
            worlds: DashMap::new(),
            approx_count: AtomicUsize::new(0),
            last_prune_ms: AtomicU64::new(0),
        }
    }

    #[inline]
    fn is_empty_fast(&self) -> bool {
        self.approx_count.load(Ordering::Relaxed) == 0
    }

    #[inline]
    fn world_shard(&self, world: &str) -> Option<WorldBreaksShard> {
        if self.is_empty_fast() {
            return None;
        }
        self.worlds.get(world).and_then(|e| {
            let shard = Arc::clone(e.value());
            if shard.retired.load(Ordering::Acquire) {
                None
            } else {
                Some(shard)
            }
        })
    }

    fn record(
        &self,
        world: &str,
        entries: &[(BlockPos, BlockState)],
        now_ms: u64,
        breaker: Option<Uuid>,
    ) {
        if entries.is_empty()
            || !entries
                .iter()
                .take(MAX_RECENT_BATCH_INSERT)
                .any(|&(_, prev_state)| prev_state.block_id() != block::AIR)
        {
            return;
        }
        let batch_upper = entries.len().min(MAX_RECENT_BATCH_INSERT);
        let mut shard = self.get_or_create_shard(world);
        let mut added = 0usize;
        let mut pruned = 0usize;
        for _ in 0..4 {
            let mut map = shard.map.write();
            if shard.retired.load(Ordering::Acquire) {
                drop(map);
                shard = self.get_or_create_shard(world);
                continue;
            }
            if map.len().saturating_add(batch_upper) > MAX_RECENT_WORLD_ENTRIES {
                let before_prune = map.len();
                map.retain(|_, (_, ts, _)| now_ms.saturating_sub(*ts) <= RECENT_TTL_MS);
                pruned = before_prune.saturating_sub(map.len());
            }
            let before = map.len();
            let mut inserted = 0usize;
            for &(pos, prev_state) in entries {
                if prev_state.block_id() == block::AIR {
                    continue;
                }
                if map.len() >= MAX_RECENT_WORLD_ENTRIES && !map.contains_key(&pos) {
                    inserted += 1;
                    if inserted >= MAX_RECENT_BATCH_INSERT {
                        break;
                    }
                    continue;
                }
                map.insert(pos, (prev_state, now_ms, breaker));
                inserted += 1;
                if inserted >= MAX_RECENT_BATCH_INSERT {
                    break;
                }
            }
            added = map.len().saturating_sub(before);
            break;
        }
        if added > pruned {
            self.approx_count
                .fetch_add(added - pruned, Ordering::Relaxed);
        } else if pruned > added {
            let diff = pruned - added;
            let min_rem = if added > 0 { added } else { 0 };
            let _ = self.approx_count.try_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |cur| Some(cur.saturating_sub(diff).max(min_rem)),
            );
        }
        self.maybe_prune(now_ms);
    }

    fn get_or_create_shard(&self, world: &str) -> WorldBreaksShard {
        if let Some(existing) = self.worlds.get(world) {
            if !existing.value().retired.load(Ordering::Acquire) {
                return Arc::clone(existing.value());
            }
        }
        let fresh = Arc::new(WorldShard::new());
        match self.worlds.entry(world.to_string()) {
            dashmap::mapref::entry::Entry::Occupied(mut occ) => {
                if occ.get().retired.load(Ordering::Acquire) {
                    *occ.get_mut() = Arc::clone(&fresh);
                    fresh
                } else {
                    Arc::clone(occ.get())
                }
            }
            dashmap::mapref::entry::Entry::Vacant(vac) => {
                vac.insert(Arc::clone(&fresh));
                fresh
            }
        }
    }

    fn maybe_prune(&self, now_ms: u64) {
        if self.is_empty_fast() {
            return;
        }
        let last_prune = self.last_prune_ms.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last_prune) < RECENT_PRUNE_INTERVAL_MS {
            return;
        }
        if self
            .last_prune_ms
            .compare_exchange(last_prune, now_ms, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let snapshot: Vec<(String, WorldBreaksShard)> = self
            .worlds
            .iter()
            .map(|e| (e.key().clone(), Arc::clone(e.value())))
            .collect();
        let mut total_removed = 0usize;
        let mut total_remaining = 0usize;
        let mut empty_worlds = Vec::new();
        for (world_name, shard) in snapshot {
            let mut map = shard.map.write();
            let before = map.len();
            map.retain(|_, (_, ts, _)| now_ms.saturating_sub(*ts) <= RECENT_TTL_MS);
            let after = map.len();
            total_removed += before.saturating_sub(after);
            total_remaining += after;
            if after == 0 {
                shard.retired.store(true, Ordering::Release);
                drop(map);
                empty_worlds.push((world_name, shard));
            } else {
                let cap = map.capacity();
                if cap > 1024 && after < cap / 8 {
                    map.shrink_to_fit();
                }
            }
        }
        for (world_name, expected) in empty_worlds {
            self.worlds
                .remove_if(&world_name, |_, cur| Arc::ptr_eq(cur, &expected));
        }
        if total_removed > 0 {
            let min_rem = usize::from(total_remaining > 0);
            let _ = self.approx_count.try_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |cur| Some(cur.saturating_sub(total_removed).max(min_rem)),
            );
        }
    }

    #[cfg(test)]
    fn contains_world(&self, world: &str) -> bool {
        self.worlds.contains_key(world)
    }
}

/// Zero-allocation stack snapshot of every scalar field mutated by
/// [`prediction::predict_movement_tick`], eliminating global per-tick `PlayerCheckData::clone()`
/// heap allocations whenever recent breaks or cancelled ghost places exist.
#[derive(Copy, Clone, Debug)]
struct PredKinematicsSnapshot {
    pred_vx: f64,
    pred_vy: f64,
    pred_vz: f64,
    pred_initialized: bool,
    pred_prev_sprinting: bool,
    last_sprinted_tick: u64,
    prev_horiz_disp: f64,
    prev_packet_had_no_position: bool,
    was_sprinting_on_attack: bool,
    same_tick_attack_count: u8,
    pred_was_on_ground: bool,
    pred_collided_horizontally: bool,
    pred_collided_ground: bool,
    pred_was_in_water: bool,
    pred_was_in_lava: bool,
    pred_was_in_web: bool,
    pred_was_in_ladder: bool,
    pred_was_on_ice: bool,
    last_pre_col_vy: f64,
    pred_uncertainty_003: bool,
    pred_horiz_offset_buffer: f64,
    pred_vert_offset_buffer: f64,
    air_strafe_buffer: f64,
    prev_pose_height: f64,
    velocity_pred_buffer: f64,
    ground_spoof_buffer: f64,
    nofall_buffer: f64,
    phase_buffer: f64,
    omni_sprint_buffer: f64,
    noslow_buffer: f64,
    keepsprint_buffer: f64,
    silent_strafe_buffer: f64,
    step_up_accum: f64,
    step_up_ticks: u32,
    skipped_apex_dy: f64,
    skipped_apex_ticks: u8,
    pending_attack_slowdown: bool,
    must_attack_slow: bool,
    pred_sneak_clamped: bool,
    entity_push_hint_ticks: u8,
    ghost_air_ticks: u8,
    ghost_up_ticks: u8,
    post_tp_zero_vy_pending: bool,
    prev_tick_fly_potion: bool,
    prev_tick_unloaded_chunk: bool,
    prev_tick_unloaded_vy: f64,
    prev_was_high_speed_graze: bool,
    ice_ticks: u32,
    air_ice_ticks: u8,
    attack_kb_enchant_level: u8,
}

impl PredKinematicsSnapshot {
    #[inline]
    fn capture(data: &PlayerCheckData) -> Self {
        Self {
            pred_vx: data.pred_vx,
            pred_vy: data.pred_vy,
            pred_vz: data.pred_vz,
            pred_initialized: data.pred_initialized,
            pred_prev_sprinting: data.pred_prev_sprinting,
            last_sprinted_tick: data.last_sprinted_tick,
            prev_horiz_disp: data.prev_horiz_disp,
            prev_packet_had_no_position: data.prev_packet_had_no_position,
            was_sprinting_on_attack: data.was_sprinting_on_attack,
            same_tick_attack_count: data.same_tick_attack_count,
            pred_was_on_ground: data.pred_was_on_ground,
            pred_collided_horizontally: data.pred_collided_horizontally,
            pred_collided_ground: data.pred_collided_ground,
            pred_was_in_water: data.pred_was_in_water,
            pred_was_in_lava: data.pred_was_in_lava,
            pred_was_in_web: data.pred_was_in_web,
            pred_was_in_ladder: data.pred_was_in_ladder,
            pred_was_on_ice: data.pred_was_on_ice,
            last_pre_col_vy: data.last_pre_col_vy,
            pred_uncertainty_003: data.pred_uncertainty_003,
            pred_horiz_offset_buffer: data.pred_horiz_offset_buffer,
            pred_vert_offset_buffer: data.pred_vert_offset_buffer,
            air_strafe_buffer: data.air_strafe_buffer,
            prev_pose_height: data.prev_pose_height,
            velocity_pred_buffer: data.velocity_pred_buffer,
            ground_spoof_buffer: data.ground_spoof_buffer,
            nofall_buffer: data.nofall_buffer,
            phase_buffer: data.phase_buffer,
            omni_sprint_buffer: data.omni_sprint_buffer,
            noslow_buffer: data.noslow_buffer,
            keepsprint_buffer: data.keepsprint_buffer,
            silent_strafe_buffer: data.silent_strafe_buffer,
            step_up_accum: data.step_up_accum,
            step_up_ticks: data.step_up_ticks,
            skipped_apex_dy: data.skipped_apex_dy,
            skipped_apex_ticks: data.skipped_apex_ticks,
            pending_attack_slowdown: data.pending_attack_slowdown,
            must_attack_slow: data.must_attack_slow,
            pred_sneak_clamped: data.pred_sneak_clamped,
            entity_push_hint_ticks: data.entity_push_hint_ticks,
            ghost_air_ticks: data.ghost_air_ticks,
            ghost_up_ticks: data.ghost_up_ticks,
            post_tp_zero_vy_pending: data.post_tp_zero_vy_pending,
            prev_tick_fly_potion: data.prev_tick_fly_potion,
            prev_tick_unloaded_chunk: data.prev_tick_unloaded_chunk,
            prev_tick_unloaded_vy: data.prev_tick_unloaded_vy,
            prev_was_high_speed_graze: data.prev_was_high_speed_graze,
            ice_ticks: data.ice_ticks,
            air_ice_ticks: data.air_ice_ticks,
            attack_kb_enchant_level: data.attack_kb_enchant_level,
        }
    }

    #[inline]
    fn restore(self, data: &mut PlayerCheckData) {
        data.pred_vx = self.pred_vx;
        data.pred_vy = self.pred_vy;
        data.pred_vz = self.pred_vz;
        data.pred_initialized = self.pred_initialized;
        data.pred_prev_sprinting = self.pred_prev_sprinting;
        data.last_sprinted_tick = self.last_sprinted_tick;
        data.prev_horiz_disp = self.prev_horiz_disp;
        data.prev_packet_had_no_position = self.prev_packet_had_no_position;
        data.was_sprinting_on_attack = self.was_sprinting_on_attack;
        data.same_tick_attack_count = self.same_tick_attack_count;
        data.pred_was_on_ground = self.pred_was_on_ground;
        data.pred_collided_horizontally = self.pred_collided_horizontally;
        data.pred_collided_ground = self.pred_collided_ground;
        data.pred_was_in_water = self.pred_was_in_water;
        data.pred_was_in_lava = self.pred_was_in_lava;
        data.pred_was_in_web = self.pred_was_in_web;
        data.pred_was_in_ladder = self.pred_was_in_ladder;
        data.pred_was_on_ice = self.pred_was_on_ice;
        data.last_pre_col_vy = self.last_pre_col_vy;
        data.pred_uncertainty_003 = self.pred_uncertainty_003;
        data.pred_horiz_offset_buffer = self.pred_horiz_offset_buffer;
        data.pred_vert_offset_buffer = self.pred_vert_offset_buffer;
        data.air_strafe_buffer = self.air_strafe_buffer;
        data.prev_pose_height = self.prev_pose_height;
        data.velocity_pred_buffer = self.velocity_pred_buffer;
        data.ground_spoof_buffer = self.ground_spoof_buffer;
        data.nofall_buffer = self.nofall_buffer;
        data.phase_buffer = self.phase_buffer;
        data.omni_sprint_buffer = self.omni_sprint_buffer;
        data.noslow_buffer = self.noslow_buffer;
        data.keepsprint_buffer = self.keepsprint_buffer;
        data.silent_strafe_buffer = self.silent_strafe_buffer;
        data.step_up_accum = self.step_up_accum;
        data.step_up_ticks = self.step_up_ticks;
        data.skipped_apex_dy = self.skipped_apex_dy;
        data.skipped_apex_ticks = self.skipped_apex_ticks;
        data.pending_attack_slowdown = self.pending_attack_slowdown;
        data.must_attack_slow = self.must_attack_slow;
        data.pred_sneak_clamped = self.pred_sneak_clamped;
        data.entity_push_hint_ticks = self.entity_push_hint_ticks;
        data.ghost_air_ticks = self.ghost_air_ticks;
        data.ghost_up_ticks = self.ghost_up_ticks;
        data.post_tp_zero_vy_pending = self.post_tp_zero_vy_pending;
        data.prev_tick_fly_potion = self.prev_tick_fly_potion;
        data.prev_tick_unloaded_chunk = self.prev_tick_unloaded_chunk;
        data.prev_tick_unloaded_vy = self.prev_tick_unloaded_vy;
        data.prev_was_high_speed_graze = self.prev_was_high_speed_graze;
        data.ice_ticks = self.ice_ticks;
        data.air_ice_ticks = self.air_ice_ticks;
        data.attack_kb_enchant_level = self.attack_kb_enchant_level;
    }
}

/// Stack snapshot preserving pre-`PosRot` prediction, tracking, and knockback state across
/// a `1.17–1.20.6` start-of-tick `PosRot(same_xyz) -> UseItem -> <25ms Move` sequence.
///
/// The knockback queues (`confirmed_kbs`, `pending_knockbacks`, `recently_consumed_kbs`) are
/// captured lazily (`Option`) only when non-empty, staying zero-allocation on 99%+ of ticks.
#[derive(Clone, Debug)]
struct DupPosRotKinematicsSnapshot {
    pred: PredKinematicsSnapshot,
    velocity: (f64, f64, f64),
    prev_horiz_speed: f64,
    predicted_vy: f64,
    air_ticks: u32,
    ground_ticks: u32,
    was_just_landed: bool,
    prev_supported_last: bool,
    prev_ceiling: bool,
    prev_tick_in_liquid: bool,
    kb_horiz_allowance: f64,
    kb_vy_allowance: f64,
    kb_envelope_wait_ticks: u32,
    kb_grace_ticks: u32,
    confirmed_kbs: Option<VecDeque<PendingKnockback>>,
    pending_knockbacks: Option<VecDeque<PendingKnockback>>,
    recently_consumed_kbs: Option<VecDeque<(f64, f64, f64, u64)>>,
    recently_expired_kbs: Option<VecDeque<(PendingKnockback, u8)>>,
}

impl DupPosRotKinematicsSnapshot {
    #[inline]
    fn capture(data: &PlayerCheckData, pred: PredKinematicsSnapshot) -> Self {
        Self {
            pred,
            velocity: data.velocity,
            prev_horiz_speed: data.prev_horiz_speed,
            predicted_vy: data.predicted_vy,
            air_ticks: data.air_ticks,
            ground_ticks: data.ground_ticks,
            was_just_landed: data.was_just_landed,
            prev_supported_last: data.prev_supported_last,
            prev_ceiling: data.prev_ceiling,
            prev_tick_in_liquid: data.prev_tick_in_liquid,
            kb_horiz_allowance: data.kb_horiz_allowance,
            kb_vy_allowance: data.kb_vy_allowance,
            kb_envelope_wait_ticks: data.kb_envelope_wait_ticks,
            kb_grace_ticks: data.kb_grace_ticks,
            confirmed_kbs: (!data.confirmed_kbs.is_empty()).then(|| data.confirmed_kbs.clone()),
            pending_knockbacks: (!data.pending_knockbacks.is_empty())
                .then(|| data.pending_knockbacks.clone()),
            recently_consumed_kbs: (!data.recently_consumed_kbs.is_empty())
                .then(|| data.recently_consumed_kbs.clone()),
            recently_expired_kbs: (!data.recently_expired_kbs.is_empty())
                .then(|| data.recently_expired_kbs.clone()),
        }
    }

    #[inline]
    fn restore(self, data: &mut PlayerCheckData) {
        self.pred.restore(data);
        data.velocity = self.velocity;
        data.prev_horiz_speed = self.prev_horiz_speed;
        data.predicted_vy = self.predicted_vy;
        data.air_ticks = self.air_ticks;
        data.ground_ticks = self.ground_ticks;
        data.was_just_landed = self.was_just_landed;
        data.prev_supported_last = self.prev_supported_last;
        data.prev_ceiling = self.prev_ceiling;
        data.prev_tick_in_liquid = self.prev_tick_in_liquid;
        data.kb_horiz_allowance = self.kb_horiz_allowance;
        data.kb_vy_allowance = self.kb_vy_allowance;
        data.kb_envelope_wait_ticks = self.kb_envelope_wait_ticks;
        data.kb_grace_ticks = self.kb_grace_ticks;
        if let Some(ckb) = self.confirmed_kbs {
            data.confirmed_kbs = ckb;
        }
        if let Some(pkb) = self.pending_knockbacks {
            data.pending_knockbacks = pkb;
            if let Some(rckb) = self.recently_consumed_kbs {
                data.recently_consumed_kbs = rckb;
            } else {
                data.recently_consumed_kbs.clear();
            }
        } else if let Some(rckb) = self.recently_consumed_kbs {
            data.recently_consumed_kbs = rckb;
        }
        if let Some(rekb) = self.recently_expired_kbs {
            data.recently_expired_kbs = rekb;
        } else {
            data.recently_expired_kbs.clear();
        }
    }
}

/// Zero-allocation [`BlockLookup`] backed by an L1 stack [`LocalWorldCache`], falling back
/// to `inner` only for coordinates outside the cached volume (e.g. a distant `last_safe_ground`).
struct CacheOverlayLookup<'a> {
    world: &'a str,
    cache: &'a LocalWorldCache,
    inner: &'a dyn BlockLookup,
}

impl BlockLookup for CacheOverlayLookup<'_> {
    #[inline]
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        if world == self.world {
            if let Some(state) = self.cache.get(pos) {
                return state;
            }
        }
        self.inner.get_block(world, pos)
    }

    #[inline]
    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        if world == self.world && self.cache.contains(pos) {
            return self.cache.is_pos_loaded(pos);
        }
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

/// Zero-sized fallback [`BlockLookup`] returning air everywhere for [`AnticheatEngine::check_attack_with_aabbs`]
/// when the caller passes pre-computed entity AABBs without a world lookup handle.
struct AirOnlyBlockLookup;

impl BlockLookup for AirOnlyBlockLookup {
    #[inline]
    fn get_block(&self, _world: &str, _pos: BlockPos) -> BlockState {
        BlockState::AIR
    }

    #[inline]
    fn is_chunk_loaded(&self, _world: &str, _pos: BlockPos) -> bool {
        true
    }
}

/// Thread-safe prediction-based anticheat engine embedded directly in `a05777mc-server`.
pub struct AnticheatEngine {
    engine_id: u64,
    players: DashMap<Uuid, Arc<Mutex<PlayerCheckData>>>,
    alert_subscribers: DashSet<Uuid>,
    /// Lock-free snapshot of each player's latest `(world, location, timestamp_ms)` for
    /// deadlock-free live victim lookup during `Aim-Lock` / `Aim-SnapStop` rotation checks.
    latest_player_locations: DashMap<Uuid, (Arc<str>, Location, u64)>,
    /// Lock-free mapping `attacker_uuid -> (victim_uuid, last_attack_ms)` for active combat tracking.
    last_attack_target: DashMap<Uuid, (Uuid, u64)>,
    /// Lock-free pre-`PosRot` kinematics cache for `1.17–1.20.6` inverted
    /// `PosRot(same_xyz) -> UseItem -> <25ms Move` ordering (never nested with player locks).
    pending_dup_posrot_kinematics: DashMap<Uuid, (u64, DupPosRotKinematicsSnapshot)>,
    config: RwLock<AnticheatConfig>,
    compiled_config: RwLock<Arc<CompiledAnticheatConfig>>,
    config_gen: AtomicU64,
    enabled: AtomicBool,
    hide_enemy_health_and_enchants: AtomicBool,
    language: AtomicU8,
    recent_world_places: RecentWorldPlaces,
    recent_world_liquid_places: RecentWorldPlaces,
    recent_world_breaks: RecentWorldBreaks,
    started_at: Instant,
    server_tick: AtomicU64,
    decay_seq: AtomicU64,
    /// Packed `(stall_decay_seq << 16) | (stall_grace_ticks & 0xFFFF)` for O(1) lazy stall grace.
    last_stall_packed: AtomicU64,
    last_tick_decay_at_ms: AtomicU64,
    last_seen_now_ms: AtomicU64,
}

impl AnticheatEngine {
    /// Creates a new [`AnticheatEngine`] from `config` (defaulting to [`ServerLanguage::Zh`]).
    pub fn new(config: AnticheatConfig) -> Self {
        Self::with_language(config, ServerLanguage::Zh)
    }

    /// Creates a new [`AnticheatEngine`] with an explicit [`ServerLanguage`].
    pub fn with_language(config: AnticheatConfig, language: ServerLanguage) -> Self {
        let engine_id = NEXT_ENGINE_ID.fetch_add(1, Ordering::Relaxed);
        let enabled = config.enabled;
        let hide_enemy = config.hide_enemy_health_and_enchants;
        let compiled = Arc::new(CompiledAnticheatConfig::compile(&config));
        Self {
            engine_id,
            players: DashMap::new(),
            alert_subscribers: DashSet::new(),
            latest_player_locations: DashMap::new(),
            last_attack_target: DashMap::new(),
            pending_dup_posrot_kinematics: DashMap::new(),
            config: RwLock::new(config),
            compiled_config: RwLock::new(compiled),
            config_gen: AtomicU64::new(1),
            enabled: AtomicBool::new(enabled),
            hide_enemy_health_and_enchants: AtomicBool::new(hide_enemy),
            language: AtomicU8::new(encode_language(language)),
            recent_world_places: RecentWorldPlaces::new(),
            recent_world_liquid_places: RecentWorldPlaces::new(),
            recent_world_breaks: RecentWorldBreaks::new(),
            started_at: Instant::now(),
            server_tick: AtomicU64::new(0),
            decay_seq: AtomicU64::new(0),
            last_stall_packed: AtomicU64::new(0),
            last_tick_decay_at_ms: AtomicU64::new(0),
            last_seen_now_ms: AtomicU64::new(0),
        }
    }

    #[inline]
    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// Returns whether enemy health/enchantment metadata obfuscation is enabled in the active config.
    #[inline]
    pub fn hide_enemy_health_and_enchants(&self) -> bool {
        self.hide_enemy_health_and_enchants.load(Ordering::Relaxed)
    }

    #[inline]
    fn compiled_config(&self) -> Arc<CompiledAnticheatConfig> {
        let id = self.engine_id;
        let gen = self.config_gen.load(Ordering::Acquire);
        CFG_CACHE.with(|cell| {
            {
                let cache = cell.borrow();
                if cache.0 == id && cache.1 == gen {
                    if let Some(ref arc) = cache.2 {
                        return Arc::clone(arc);
                    }
                }
            }
            let arc = Arc::clone(&self.compiled_config.read());
            *cell.borrow_mut() = (id, gen, Some(Arc::clone(&arc)));
            arc
        })
    }

    #[inline]
    fn player_mutex(&self, uuid: Uuid) -> Option<Arc<Mutex<PlayerCheckData>>> {
        self.players.get(&uuid).map(|entry| Arc::clone(entry.value()))
    }

    /// Returns the active [`ServerLanguage`] for violation descriptions and punishment messages.
    #[inline]
    pub fn language(&self) -> ServerLanguage {
        decode_language(self.language.load(Ordering::Relaxed))
    }

    /// Updates the active [`ServerLanguage`] at runtime.
    #[inline]
    pub fn set_language(&self, language: ServerLanguage) {
        self.language
            .store(encode_language(language), Ordering::Relaxed);
    }

    #[inline]
    fn is_en(&self) -> bool {
        self.language.load(Ordering::Relaxed) == 1
    }

    /// Returns elapsed milliseconds since engine initialization (convenient monotonic clock for servers).
    pub fn elapsed_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    /// Coarsely advances the engine-wide `last_seen_now_ms` clock at 25ms resolution to prevent
    /// cross-core cache-line bouncing on every inbound packet.
    #[inline]
    fn bump_last_seen_now_ms(&self, now_ms: u64) {
        if now_ms > self.last_seen_now_ms.load(Ordering::Relaxed).saturating_add(25) {
            self.last_seen_now_ms.store(now_ms, Ordering::Relaxed);
        }
    }

    /// Returns a snapshot of the active [`AnticheatConfig`].
    pub fn config(&self) -> AnticheatConfig {
        self.config.read().clone()
    }

    /// Replaces the active [`AnticheatConfig`] at runtime.
    pub fn update_config(&self, config: AnticheatConfig) {
        let mut cfg_guard = self.config.write();
        let enabled = config.enabled;
        let hide_enemy = config.hide_enemy_health_and_enchants;
        let compiled = Arc::new(CompiledAnticheatConfig::compile(&config));
        *cfg_guard = config;
        *self.compiled_config.write() = compiled;
        self.enabled.store(enabled, Ordering::Release);
        self.hide_enemy_health_and_enchants
            .store(hide_enemy, Ordering::Release);
        self.config_gen.fetch_add(1, Ordering::Release);
    }

    // -----------------------------------------------------------------------
    // Lifecycle, State Sync, and Management APIs
    // -----------------------------------------------------------------------

    /// Registers a player joining the server.
    pub fn on_player_join(
        &self,
        uuid: Uuid,
        name: impl Into<String>,
        world: impl Into<String>,
        location: Location,
        gamemode: GameMode,
    ) {
        let mut data = PlayerCheckData::new(uuid, name.into(), world.into(), location, gamemode);
        data.last_decayed_tick = self.decay_seq.load(Ordering::Acquire);
        data.last_vl_decay_tick = self.server_tick.load(Ordering::Acquire);
        let world_arc = Arc::clone(&data.world);
        self.alert_subscribers.remove(&uuid);
        self.last_attack_target.remove(&uuid);
        self.pending_dup_posrot_kinematics.remove(&uuid);
        self.latest_player_locations
            .insert(uuid, (world_arc, location, self.elapsed_ms()));
        self.players.insert(uuid, Arc::new(Mutex::new(data)));
    }

    /// Synchronizes initial spawn `PlayerPositionAndLook` sent during login handshake.
    pub fn on_initial_spawn_teleport(
        &self,
        uuid: Uuid,
        world: impl Into<String>,
        location: Location,
        expect_teleport_confirm: bool,
    ) {
        if !self.is_enabled() {
            return;
        }
        self.pending_dup_posrot_kinematics.remove(&uuid);
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            let world = world.into();
            if data.world.as_ref() != world {
                data.world = Arc::from(world);
            }
            data.location = location;
            data.prev_location = Some(location);
            data.post_tp_zero_vy_pending = true;
            data.pred_vx = 0.0;
            data.pred_vy = 0.0;
            data.pred_vz = 0.0;
            data.pred_initialized = false;
            data.pred_was_on_ground = location.on_ground;
            data.pred_collided_ground = location.on_ground;
            if expect_teleport_confirm {
                data.pending_teleport = Some(location);
                data.pending_teleport_ticks = data.pending_teleport_ticks.max(40);
                data.pending_teleport_from_setback = false;
            }
        }
    }

    /// Removes per-player state on disconnect.
    pub fn on_player_quit(&self, uuid: Uuid) {
        self.players.remove(&uuid);
        self.alert_subscribers.remove(&uuid);
        self.latest_player_locations.remove(&uuid);
        self.last_attack_target.remove(&uuid);
        self.pending_dup_posrot_kinematics.remove(&uuid);
    }

    /// Updates a player's tracked [`GameMode`].
    pub fn on_player_gamemode_change(&self, uuid: Uuid, gamemode: GameMode) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            let prev_gm = data.gamemode;
            let was_allowed = data.allow_flying;
            let was_flying = data.is_flying;
            data.gamemode = gamemode;
            let rtt_ticks = effective_rtt_ticks(&data);
            data.exempt_ticks = data
                .exempt_ticks
                .max(rtt_ticks.saturating_add(5).clamp(5, 25));
            let on_ground = data.location.on_ground;
            reset_prediction_kinematics(&mut data, on_ground);
            if matches!(gamemode, GameMode::Creative | GameMode::Spectator) {
                data.allow_flying = true;
                data.flight_revoke_tx_pending = false;
            } else {
                let revoked_flight = was_allowed
                    || was_flying
                    || matches!(prev_gm, GameMode::Creative | GameMode::Spectator);
                if revoked_flight {
                    let revoke_grace = rtt_ticks.saturating_add(6).clamp(10, 40);
                    data.flight_revoke_tx_pending = true;
                    data.flight_revoke_grace_ticks = data.flight_revoke_grace_ticks.max(60);
                    data.movement_exempt_ticks = data.movement_exempt_ticks.max(revoke_grace);
                }
                data.allow_flying = false;
                data.is_flying = false;
            }
        }
    }

    /// Updates a player's measured round-trip ping in milliseconds.
    pub fn on_player_ping(&self, uuid: Uuid, ping_ms: u32) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.ping_ms = ping_ms;
            data.has_ping_sample = true;
            data.ping_sample_seq = data.ping_sample_seq.saturating_add(1);
            let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());
            data.last_keepalive_pong_ms = data.last_keepalive_pong_ms.max(now_ms);
        }
    }

    /// Registers the player's negotiated Minecraft protocol version (`47` = 1.8.9 .. `778+` = 26.4+).
    pub fn set_player_protocol(&self, uuid: Uuid, protocol: i32) {
        if let Some(player) = self.player_mutex(uuid) {
            player.lock().protocol_version = protocol;
        }
    }

    /// Shortens pending teleport/setback grace when a `1.9+` client acknowledges a server
    /// teleport via `ConfirmTeleportation`.
    pub fn on_teleport_confirm(&self, uuid: Uuid, teleport_id: i32) {
        self.on_teleport_confirm_with_loc(uuid, teleport_id, None);
    }

    /// Extended teleport confirmation handler supporting `26.3+` `ConfirmTeleportation` packets
    /// that optionally carry confirmed coordinates.
    pub fn on_teleport_confirm_with_loc(
        &self,
        uuid: Uuid,
        _teleport_id: i32,
        confirmed_loc: Option<Location>,
    ) {
        self.pending_dup_posrot_kinematics.remove(&uuid);
        let cfg = self.compiled_config();
        let lag_win = cfg.lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            let Some(tp) = data.pending_teleport else {
                return;
            };
            if let Some(loc) = confirmed_loc {
                if checks_protocol::check_movement_bad_packets(&loc).is_some()
                    || (loc.x - tp.x).abs() > 0.1
                    || (loc.y - tp.y).abs() > 0.1
                    || (loc.z - tp.z).abs() > 0.1
                {
                    return;
                }
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
                data.pending_teleport_tx_confirmed = false;
                data.post_tp_zero_vy_pending = true;
                data.movement_exempt_ticks = data.movement_exempt_ticks.min(1);
                data.last_was_dup_posrot = false;
                data.last_dup_posrot_ms = None;
                data.dup_posrot_count_this_tick = 0;
                data.location = loc;
                data.prev_location = Some(loc);
                reset_prediction_kinematics(&mut data, loc.on_ground);
                data.timer_balance_ms = data.timer_balance_ms.min(0.0);
                let world = Arc::clone(&data.world);
                let ts = data.last_seen_now_ms.max(self.elapsed_ms());
                data.push_position_sample_with_window(&world, loc, ts, lag_win);
            } else {
                data.pending_teleport_ticks = data.pending_teleport_ticks.min(2);
                data.movement_exempt_ticks = data.movement_exempt_ticks.min(2);
                data.post_tp_zero_vy_pending = true;
                reset_prediction_kinematics(&mut data, tp.on_ground);
                data.timer_balance_ms = data.timer_balance_ms.min(0.0);
            }
        }
    }

    /// Records a server-initiated teleport (grants movement grace ticks and resets movement prediction).
    pub fn on_player_teleport(&self, uuid: Uuid, world: impl Into<String>, location: Location) {
        self.pending_dup_posrot_kinematics.remove(&uuid);
        let world = world.into();
        let cfg = self.compiled_config();
        let enabled = cfg.enabled && !cfg.is_world_disabled(&world);
        let lag_win = cfg.lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            let world_changed = data.world.as_ref() != world;
            let dist_sq = (location.x - data.location.x).powi(2)
                + (location.y - data.location.y).powi(2)
                + (location.z - data.location.z).powi(2);
            data.reset_on_teleport(&world, location);
            data.pending_teleport_from_setback = false;
            if !enabled {
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
            } else {
                let rtt_ticks = effective_rtt_ticks(&data);
                let mut grace_ticks = rtt_ticks.saturating_add(6).clamp(10, 40);
                if world_changed || dist_sq > 64.0 {
                    grace_ticks = grace_ticks.max(20);
                }
                data.movement_exempt_ticks = data.movement_exempt_ticks.max(grace_ticks);
                data.pending_teleport_ticks = grace_ticks;
            }
            let ts = self.elapsed_ms();
            data.push_position_sample_with_window(&world, location, ts, lag_win);
        }
    }

    /// Records an anticheat setback teleport back to a safe location.
    pub fn on_player_setback(&self, uuid: Uuid, world: impl Into<String>, location: Location) {
        self.pending_dup_posrot_kinematics.remove(&uuid);
        let world = world.into();
        let cfg = self.compiled_config();
        let lag_win = cfg.lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            data.reset_on_teleport(&world, location);
            data.pending_teleport_from_setback = true;
            let grace_ticks = if data.protocol_version >= 107 {
                effective_rtt_ticks(&data).saturating_add(6).clamp(12, 40)
            } else if data.has_ping_sample || data.tx_tracker.is_active() {
                effective_rtt_ticks(&data).saturating_add(4).clamp(12, 40)
            } else {
                16
            };
            data.movement_exempt_ticks = grace_ticks;
            data.pending_teleport_ticks = grace_ticks;
            let ts = self.elapsed_ms();
            data.push_position_sample_with_window(&world, location, ts, lag_win);
        }
    }

    /// Restores tracked player location to `to` when a plugin cancels an `AnticheatViolationEvent`
    /// that would otherwise have applied a setback.
    pub fn revert_cancelled_setback(&self, uuid: Uuid, to: Location) {
        let cfg = self.compiled_config();
        let lag_win = cfg.lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            data.location = to;
            data.prev_location = Some(to);
            if let Some((vel, pred_vy, prev_horiz)) = data.pre_setback_kinematics.take() {
                data.velocity = vel;
                data.predicted_vy = pred_vy;
                data.prev_horiz_speed = prev_horiz;
                data.pred_vx = vel.0;
                data.pred_vy = pred_vy;
                data.pred_vz = vel.2;
                data.pred_initialized = false;
            }
            data.movement_exempt_ticks = data.movement_exempt_ticks.max(2);
            let world = Arc::clone(&data.world);
            let ts = data.last_seen_now_ms.max(self.elapsed_ms());
            data.push_position_sample_with_window(&world, to, ts, lag_win);
        }
    }

    /// Updates server-authoritative flight ability flags (`allow_flying`, `is_flying`).
    pub fn set_player_flight(&self, uuid: Uuid, allow_flying: bool, is_flying: bool) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            let was_allowed = data.allow_flying;
            let was_flying = data.is_flying;
            data.allow_flying = allow_flying;
            data.is_flying = allow_flying && is_flying;
            let rtt_ticks = effective_rtt_ticks(&data);
            if (was_allowed || was_flying) && !data.allow_flying {
                data.flight_revoke_tx_pending = true;
                data.flight_revoke_grace_ticks = data.flight_revoke_grace_ticks.max(60);
            } else if data.allow_flying {
                data.flight_revoke_tx_pending = false;
            }
            if was_flying && !data.is_flying {
                data.movement_exempt_ticks = data
                    .movement_exempt_ticks
                    .max(rtt_ticks.saturating_add(4).min(20));
                let on_ground = data.location.on_ground;
                reset_prediction_kinematics(&mut data, on_ground);
            }
        }
    }

    /// Validates client `PlayerAbilities` flight toggle against server-authoritative `allow_flying`.
    pub fn check_flight_ability(&self, uuid: Uuid, requested_flying: bool) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        let allowed_now = data.allow_flying
            || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator);
        if cfg.is_world_disabled(&data.world) {
            data.is_flying = requested_flying && allowed_now;
            return Vec::new();
        }

        if requested_flying {
            if allowed_now {
                data.is_flying = true;
                return Vec::new();
            }
            if data.exempt || data.exempt_ticks > 0 || data.flight_revoke_grace_ticks > 0 {
                return Vec::new();
            }
            if let Some(finding) =
                checks_protocol::check_flight_ability_bad_packets(false, requested_flying)
            {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, finding, false) {
                    return vec![v];
                }
            }
        } else if data.is_flying {
            data.is_flying = false;
            data.movement_exempt_ticks = data.movement_exempt_ticks.max(2);
            let on_ground = data.location.on_ground;
            reset_prediction_kinematics(&mut data, on_ground);
        }
        Vec::new()
    }

    /// Synchronizes a riding passenger's tracked position cleanly without setting `pending_teleport`.
    pub fn sync_passenger_position(
        &self,
        uuid: Uuid,
        world: &str,
        location: Location,
        now_ms: u64,
    ) {
        self.pending_dup_posrot_kinematics.remove(&uuid);
        let cfg = self.compiled_config();
        let lag_win = cfg.lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            let world_changed = data.world.as_ref() != world;
            let disp_sq = data.location.distance_squared(&location);
            if world_changed || disp_sq > 64.0 {
                data.position_history.clear();
            }
            if world_changed {
                data.world = Arc::from(world);
                data.tx_tracker.clear_on_world_or_respawn();
                data.tracked_entities.clear();
                data.aim_ml_ring.reset();
                data.open_window_id = None;
                data.open_window_since_ms = 0;
                data.pending_server_slot_change = false;
                data.flight_revoke_tx_pending = false;
            }
            data.prev_location = Some(data.location);
            data.location = location;
            data.last_safe_ground = location;
            reset_prediction_kinematics(&mut data, location.on_ground);
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
            data.push_position_sample_with_window(world, location, now_ms, lag_win);
        }
    }

    /// Updates a player's tracked look angles (`yaw`, `pitch`) without running movement physics
    /// or feeding synthetic `1.21+` `UseItem` looks into `Aim-GCD` / `Aim-SnapStop`.
    pub fn update_player_look(&self, uuid: Uuid, yaw: f32, pitch: f32) {
        if !yaw.is_finite()
            || !pitch.is_finite()
            || pitch.abs() > 90.001
            || yaw.abs() > 10_000_000.0
        {
            return;
        }
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());
            let changed = (yaw - data.location.yaw).abs() > 1e-4
                || (pitch - data.location.pitch).abs() > 1e-4;
            data.prev_tick_angles = Some((data.location.yaw, data.location.pitch, now_ms));
            data.location.yaw = yaw;
            data.location.pitch = pitch;
            if changed {
                data.snap_stop_armed = false;
                data.prev_delta_yaw = 0.0;
                data.prev_delta_pitch = 0.0;
            }
        }
    }

    /// Synchronizes position and grants RTT-scaled movement grace when a passenger dismounts/ejects.
    pub fn on_passenger_eject(&self, uuid: Uuid, world: &str, location: Location, now_ms: u64) {
        self.sync_passenger_position(uuid, world, location, now_ms);
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let rtt_ticks = effective_rtt_ticks(&data);
            let grace = rtt_ticks.saturating_add(6).clamp(10, 30);
            data.movement_exempt_ticks = data.movement_exempt_ticks.max(grace);
            reset_prediction_kinematics(&mut data, location.on_ground);
        }
    }

    /// Records a server-cancelled block placement for 1-RTT ghost-block movement & scaffold grace.
    pub fn on_cancelled_block_place(&self, uuid: Uuid, pos: BlockPos, now_ms: u64) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            if data
                .recent_cancelled_place
                .iter()
                .any(|&(existing, ts)| existing == pos && now_ms.saturating_sub(ts) < 1_500)
            {
                data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
                return;
            }
            data.recent_cancelled_place
                .retain(|&(existing, _)| existing != pos);
            data.recent_cancelled_place.push_back((pos, now_ms));
            while data.recent_cancelled_place.len() > 16 {
                data.recent_cancelled_place.pop_front();
            }
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        }
    }

    /// Records a server-cancelled block break for 1-RTT `Phase` grace (client predicted air
    /// before the server's restoring `BlockChange` arrived). Does not refresh an already-recent
    /// entry for the same `pos` within `1500ms` so spamming cancelled digs cannot tunnel through walls.
    pub fn on_cancelled_block_break(&self, uuid: Uuid, pos: BlockPos) {
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let eff_now_ms = data.last_seen_now_ms.max(now_ms);
            if data
                .recent_cancelled_breaks
                .iter()
                .any(|&(existing, ts)| existing == pos && eff_now_ms.saturating_sub(ts) < 1_500)
            {
                return;
            }
            data.recent_cancelled_breaks
                .retain(|&(existing, _)| existing != pos);
            data.recent_cancelled_breaks.push_back((pos, eff_now_ms));
            while data.recent_cancelled_breaks.len() > 8 {
                data.recent_cancelled_breaks.pop_front();
            }
        }
    }

    /// Records a cancelled or toggled door/trapdoor/fence-gate interaction for 1-RTT `Phase` grace.
    pub fn on_cancelled_block_toggle(&self, uuid: Uuid, pos: BlockPos) {
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let eff_now_ms = data.last_seen_now_ms.max(now_ms);
            data.recent_toggled_blocks
                .retain(|&(existing, _)| existing != pos);
            data.recent_toggled_blocks.push_back((pos, eff_now_ms));
            while data.recent_toggled_blocks.len() > 8 {
                data.recent_toggled_blocks.pop_front();
            }
        }
    }

    /// Grants a `rtt_ms + 250ms` `using_item` NoSlow grace when server food crosses `20 -> 19`
    /// so client-side `food == 20` right-click desync never arms a false `NoSlow` storm.
    pub fn on_food_crossed_eat_threshold(&self, uuid: Uuid) {
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let eff_now_ms = data.last_seen_now_ms.max(now_ms);
            let rtt_ms = u64::from(data.tx_tracker.effective_rtt_ms(data.ping_ms));
            let grace_until = eff_now_ms.saturating_add(rtt_ms.saturating_add(250));
            data.food_eat_grace_until_ms = data.food_eat_grace_until_ms.max(grace_until);
        }
    }

    /// Clears strict `must_attack_slow` (`KeepSprint` enforcement) when `handle_use_entity`
    /// rejects/cancels an attack due to invulnerability frames, `PlayerDamageEvent` cancellation,
    /// zero-damage hits, a Creative/invulnerable target, or `1.9+` non-legacy cooldown gating.
    ///
    /// Preserves permissive `pending_attack_slowdown` and `was_sprinting_on_attack` so legitimate
    /// vanilla clients (`1.8.9`–`26.4.1`) that still applied `0.6x` horizontal hit slowdown locally
    /// (e.g., on plugin-cancelled / `damage = 0.0` hits or fully-charged `1.9+` hits when
    /// `legacy_pvp_1_8 = false`) remain 0-FP in movement prediction (`attack_modes = &[0, 1]`).
    pub fn clear_must_attack_slow(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.must_attack_slow = false;
        }
    }

    /// Records recently placed world blocks so 1-RTT `Phase`, `NoFall`, and `BedFucker` checks do not false-flag.
    pub fn record_recent_block_places(&self, world: &str, positions: &[BlockPos]) {
        if positions.is_empty() {
            return;
        }
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        self.record_recent_block_places_at(world, positions, now_ms);
    }

    fn record_recent_block_places_at(&self, world: &str, positions: &[BlockPos], now_ms: u64) {
        self.recent_world_places.record(world, positions, now_ms);
    }

    /// Records recently placed liquid (water/lava) world blocks so 1-RTT movement prediction
    /// can lazily fall back to dry-air physics while the liquid `BlockChange` is still in flight.
    pub fn record_recent_liquid_places(&self, world: &str, positions: &[BlockPos]) {
        if positions.is_empty() {
            return;
        }
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        self.record_recent_liquid_places_at(world, positions, now_ms);
    }

    fn record_recent_liquid_places_at(&self, world: &str, positions: &[BlockPos], now_ms: u64) {
        self.recent_world_liquid_places
            .record(world, positions, now_ms);
    }

    /// Records recently removed solid/liquid/climbable world blocks for 1-RTT movement/scaffold grace.
    pub fn record_recent_block_breaks(&self, world: &str, entries: &[(BlockPos, BlockState)]) {
        self.record_recent_block_breaks_by(world, entries, None);
    }

    /// Records recently removed world blocks attributed to `breaker` (self-broken blocks are excluded for `breaker`).
    pub fn record_recent_block_breaks_by(
        &self,
        world: &str,
        entries: &[(BlockPos, BlockState)],
        breaker: Option<Uuid>,
    ) {
        if entries.is_empty() {
            return;
        }
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        self.record_recent_block_breaks_at_by(world, entries, now_ms, breaker);
    }

    /// Records recently removed world blocks at an explicit timestamp `now_ms`.
    pub fn record_recent_block_breaks_at(
        &self,
        world: &str,
        entries: &[(BlockPos, BlockState)],
        now_ms: u64,
    ) {
        self.record_recent_block_breaks_at_by(world, entries, now_ms, None);
    }

    fn record_recent_block_breaks_at_by(
        &self,
        world: &str,
        entries: &[(BlockPos, BlockState)],
        now_ms: u64,
        breaker: Option<Uuid>,
    ) {
        self.recent_world_breaks
            .record(world, entries, now_ms, breaker);
    }

    /// Records a server-ignored `START_DIGGING` packet so subsequent `FINISH` does not false-flag `FastBreak`.
    pub fn on_ignored_dig_start(&self, uuid: Uuid, pos: BlockPos, now_ms: u64) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.last_ignored_dig_start = Some((pos, now_ms));
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        }
    }

    /// Records a right-click interaction timestamp for the `1.17+` duplicate `PosRot` filter
    /// and confirms any pending or recently billed stationary duplicate `PosRot` delta.
    pub fn record_right_click(&self, uuid: Uuid) {
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let eff_now_ms = data.last_seen_now_ms.max(now_ms);
            checks_protocol::confirm_dup_posrot_use_item(&mut data, eff_now_ms);
        }
    }

    /// Grants a short `1.9+` entity-collision push grace hint (e.g. crowded NPCs / PvP mobs)
    /// so vanilla entity cramming nudges never false-flag horizontal `Speed` prediction.
    pub fn note_entity_push_nearby(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.entity_push_hint_ticks = data.entity_push_hint_ticks.max(3);
        }
    }

    /// Returns `true` if `uuid` currently has an active unconfirmed server-initiated teleport.
    pub fn has_pending_teleport(&self, uuid: Uuid) -> bool {
        if !self.is_enabled() {
            return false;
        }
        self.player_mutex(uuid)
            .map(|player| {
                let mut d = player.lock();
                self.catch_up_decay_auto(&mut d);
                d.pending_teleport.is_some() && d.pending_teleport_ticks > 0
            })
            .unwrap_or(false)
    }

    /// Clears transient sneak, sprint, digging, knockback, transaction, and potion state on respawn.
    pub fn on_player_respawn(&self, uuid: Uuid) {
        self.pending_dup_posrot_kinematics.remove(&uuid);
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            data.sneaking = false;
            data.sneak_ticks = 0;
            data.sprinting = false;
            data.last_sprinted_tick = 0;
            data.using_item = false;
            data.using_item_since_ms = 0;
            data.last_using_item_is_consumable = false;
            data.last_use_kind = ItemUseKind::None;
            data.last_use_hold_ticks = 0;
            data.autoblock_cycle_gaps.clear();
            data.last_attack_for_reblock_tick = 0;
            data.use_pulse_kept_sprint = false;
            data.use_pulse_move_ticks = 0;
            data.use_pulse_max_horiz = 0.0;
            data.noslow_cycle_buffer = 0.0;
            data.last_held_slot = None;
            data.dup_slot_buffer = 0.0;
            data.pending_server_slot_change = false;
            data.open_window_id = None;
            data.open_window_since_ms = 0;
            data.inv_move_buffer = 0.0;
            data.noslow_proto_buffer = 0.0;
            data.blink_burst_buffer = 0.0;
            data.wall_cps_buffer = 0.0;
            data.pending_post_action_ms = None;
            data.pending_post_action_tick = 0;
            data.same_tick_attack_count = 0;
            data.was_sprinting_on_attack = false;
            data.must_attack_slow = false;
            data.pred_sneak_clamped = false;
            data.attack_kb_enchant_level = 0;
            data.flight_revoke_tx_pending = false;
            data.speed_amplifier = 0;
            data.jump_amplifier = 0;
            data.haste_amplifier = 0;
            data.mining_fatigue_amplifier = 0;
            data.slowness_amplifier = 0;
            data.levitation_amplifier = 0;
            data.slow_falling_amplifier = 0;
            data.speed_ticks = 0;
            data.jump_ticks = 0;
            data.haste_ticks = 0;
            data.fatigue_ticks = 0;
            data.slowness_ticks = 0;
            data.levitation_ticks = 0;
            data.slow_falling_ticks = 0;
            data.mining_fatigue_active_after_ms = 0;
            data.slowness_active_after_ms = 0;
            data.pending_speed_downgrade = None;
            data.pending_jump_downgrade = None;
            data.pending_haste_downgrade = None;
            clear_dig_state(&mut data);
            data.last_cancelled_dig = None;
            data.last_cancelled_dig_finish = None;
            data.last_ignored_dig_start = None;
            data.recent_dig_finishes_ms.clear();
            data.recent_cancelled_place.clear();
            data.pending_scaffold_place = None;
            data.pending_scaffold_places.clear();
            data.pending_attack_fov = None;
            data.pending_bed_break = None;
            data.pre_setback_kinematics = None;
            data.kb_horiz_allowance = 0.0;
            data.kb_vy_allowance = 0.0;
            data.kb_envelope_wait_ticks = 0;
            data.kb_impulse_applied = false;
            data.pending_knockbacks.clear();
            data.confirmed_kbs.clear();
            data.recently_consumed_kbs.clear();
            data.recently_expired_kbs.clear();
            data.pending_vertical_kbs.clear();
            data.recent_cancelled_breaks.clear();
            data.recent_toggled_blocks.clear();
            data.speed_amp_prev = 0;
            data.speed_transition_until_tick = 0;
            data.slowness_amp_prev = 0;
            data.slowness_transition_until_tick = 0;
            data.last_use_end_ms = 0;
            data.food_eat_grace_until_ms = 0;
            data.deferred_dup_hover_fly = None;
            data.deferred_hover_used_since_real_move = false;
            data.pending_teleport_from_setback = false;
            data.tx_tracker.clear_on_world_or_respawn();
            data.tracked_entities.clear();
            data.pending_teleport_tx_confirmed = false;
            data.tx_freeze_move_ticks = 0;
            data.last_tx_freeze_soft_alert_ms = 0;
            data.last_wall_occ_check = None;
            data.last_bed_occ_check = None;
            data.aim_ml_ring.reset();
            data.recent_bridge_places = 0;
            data.scaffold_snapback_arm = None;
            data.places_this_client_tick = 0;
            data.recent_place_events.clear();
            data.last_fastplace_counted_tick = 0;
            data.tower_last_pos = None;
            data.tower_streak = 0;
            data.tower_start_tick = 0;
            data.tower_start_ms = 0;
            data.tower_start_y = 0.0;
            data.eagle_samples.clear();
            data.safewalk_edge_streak = 0;
            data.slime_grace_ticks = 0;
            data.kb_grace_ticks = 0;
            data.unconfirmed_dup_posrot_ms = None;
            data.pending_dup_posrot_ms = None;
            data.dup_posrot_refund_credit = false;
            data.last_dup_posrot_billed_ms = 0;
            data.last_dup_posrot_billed_delta = 0.0;
            data.entity_push_hint_ticks = 0;
            data.ghost_air_ticks = 0;
            data.ghost_up_ticks = 0;
            data.last_tx_freeze_alert_ms = 0;
            let on_ground = data.location.on_ground;
            reset_prediction_kinematics(&mut data, on_ground);
            if !matches!(data.gamemode, GameMode::Creative | GameMode::Spectator) {
                data.is_flying = false;
            }
        }
    }

    /// Updates sprint state for movement allowance calculation.
    pub fn set_player_sprinting(&self, uuid: Uuid, sprinting: bool) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            if sprinting || data.sprinting {
                data.last_sprinted_tick = data.client_tick_counter.max(1);
            }
            data.sprinting = sprinting;
        }
    }

    /// Updates sneak state for eye height and movement calculation.
    pub fn set_player_sneaking(&self, uuid: Uuid, sneaking: bool) {
        let _ = self.set_player_sneaking_checked(uuid, sneaking);
    }

    /// Updates sneak state for eye height / movement calculation and evaluates bridging
    /// `Eagle / AutoSneak` timing cadence.
    pub fn set_player_sneaking_checked(&self, uuid: Uuid, sneaking: bool) -> Vec<CheckViolation> {
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay_auto(&mut data);
        let prev_sneaking = data.sneaking;
        if prev_sneaking != sneaking {
            data.prev_sneaking_changed_ms = data.last_seen_now_ms.max(self.elapsed_ms());
        }
        data.sneaking = sneaking;
        if !sneaking {
            data.sneak_ticks = 0;
        }
        if prev_sneaking == sneaking || !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled || cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }
        let mut violations = Vec::new();
        if let Some(wf) = checks_world::on_sneak_change_for_eagle(&mut data, sneaking) {
            if let Some(v) = self.record_world_finding(&cfg, &mut data, wf) {
                violations.push(v);
            }
        }
        violations
    }

    /// Records the Knockback enchantment level (`0` = none, `1..=2` = KB I/II) on the attacker's
    /// weapon for the upcoming movement tick's 0.6x KeepSprint / hit-slowdown verification.
    pub fn set_attack_kb_enchant(&self, uuid: Uuid, level: u8) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            data.attack_kb_enchant_level = level;
        }
    }

    /// Updates active Speed and Jump Boost potion amplifiers (`0` = none).
    pub fn set_player_potion_effects(&self, uuid: Uuid, speed_amplifier: u8, jump_amplifier: u8) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            data.speed_amplifier = speed_amplifier;
            data.speed_ticks = if speed_amplifier > 0 { u32::MAX } else { 0 };
            data.pending_speed_downgrade = None;
            data.jump_amplifier = jump_amplifier;
            data.jump_ticks = if jump_amplifier > 0 { u32::MAX } else { 0 };
            data.pending_jump_downgrade = None;
        }
    }

    /// Applies an individual Minecraft potion effect (`1`=Speed, `2`=Slowness, `3`=Haste,
    /// `4`=Mining Fatigue, `8`=Jump Boost, `25`=Levitation, `28`=Slow Falling).
    pub fn apply_potion_effect(
        &self,
        uuid: Uuid,
        effect_id: i8,
        amplifier: i8,
        duration_ticks: i32,
    ) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());
            apply_potion_to_player(&mut data, effect_id, amplifier, duration_ticks, now_ms, false);
        }
    }

    /// Clears a single potion effect by Minecraft `effect_id` with RTT latency tail for positive buffs.
    pub fn remove_potion_effect(&self, uuid: Uuid, effect_id: i8) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            remove_potion_from_player(&mut data, effect_id, false);
        }
    }

    /// Registers server-applied knockback velocity (`EntityVelocity`).
    pub fn register_knockback(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
        self.register_knockback_with_grace(uuid, vx, vy, vz, 0);
    }

    /// Registers server-applied knockback velocity (`EntityVelocity`, replacing client velocity)
    /// with optional extra movement grace ticks.
    pub fn register_knockback_with_grace(
        &self,
        uuid: Uuid,
        vx: f64,
        vy: f64,
        vz: f64,
        extra_movement_grace_ticks: u32,
    ) {
        if !vx.is_finite() || !vy.is_finite() || !vz.is_finite() {
            return;
        }
        let now_ms = self.elapsed_ms();
        let cfg = self.compiled_config();
        let strict_ping_threshold = cfg.max_ping_for_strict_checks_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            // Quantize wire-range knockbacks to exact `EntityVelocity` i16/8000 precision so
            // `pending_knockbacks` matches `TxEvent::Velocity` bit-for-bit on transaction ACK.
            let quantize_wire = |v: f64| -> f64 {
                if v.abs() <= 4.095 {
                    f64::from((v * 8000.0) as i16) / 8000.0
                } else {
                    v
                }
            };
            let vx = quantize_wire(vx);
            let vy = quantize_wire(vy);
            let vz = quantize_wire(vz);
            let expected_horiz = (vx * vx + vz * vz).sqrt();
            let capped_ping = effective_ping_u32(&data, 200);
            let rtt_ticks = capped_ping.div_ceil(50).min(12);
            let max_wait_ticks = if data.tx_tracker.is_active() {
                // Active transaction synchronization: grant RTT/jitter headroom so a delayed
                // TransactionPong across a high-jitter TCP relay never prematurely expires
                // `pending_knockbacks`, while still catching low-RTT withheld-pong AntiKB cleanly.
                rtt_ticks.saturating_mul(3).saturating_add(20).clamp(22, 80)
            } else if data.has_ping_sample {
                if data.ping_ms > strict_ping_threshold {
                    (capped_ping.div_ceil(50) + 12).clamp(14, 22)
                } else {
                    (capped_ping.div_ceil(50) + 10).clamp(10, 22)
                }
            } else {
                14
            };
            let vertical_wait_ticks = (capped_ping.div_ceil(50) + 12).clamp(14, 24);
            let decay_ticks = kb_decay_ticks(expected_horiz);
            // Preserve a FIFO queue up to 8 recent knockbacks (never wiping earlier un-arrived
            // hits such as rod + sword combos); matching entry `m_idx` supersedes `0..m_idx`.
            while data.pending_knockbacks.len() >= 8 {
                if let Some(pos) = data.pending_knockbacks.iter().position(|kb| !kb.is_explosion) {
                    data.pending_knockbacks.remove(pos);
                } else {
                    data.pending_knockbacks.pop_front();
                }
            }
            data.pending_knockbacks.push_back(PendingKnockback {
                vx,
                vy,
                vz,
                expected_horiz,
                sent_at_ms: now_ms,
                ticks_elapsed: 0,
                max_wait_ticks,
                max_observed_dy: 0.0,
                max_observed_horiz_proj: 0.0,
                last_observed_tick: None,
                vy_blocked_by_ceiling: false,
                horiz_blocked_by_wall: false,
                observed_jump_reset: false,
                observed_hit_slowdown: false,
                is_explosion: false,
            });
            data.pending_vertical_kbs.retain(|vkb| vkb.is_additive);
            data.pending_vertical_kbs.push_back(PendingVerticalKb {
                vy,
                is_additive: false,
                remaining_ticks: vertical_wait_ticks
                    .saturating_add(extra_movement_grace_ticks)
                    .min(120),
            });
            while data.pending_vertical_kbs.len() > 6 {
                data.pending_vertical_kbs.pop_front();
            }
            data.kb_horiz_allowance = data.kb_horiz_allowance.max(expected_horiz + 0.35);
            data.kb_vy_allowance = data.kb_vy_allowance.max(vy.max(0.0) + 0.15);
            data.kb_envelope_wait_ticks = data
                .kb_envelope_wait_ticks
                .max(rtt_ticks.saturating_add(4).clamp(4, 16));
            data.kb_impulse_applied = false;
            data.kb_grace_ticks = data.kb_grace_ticks.max(
                decay_ticks
                    .saturating_add(rtt_ticks)
                    .saturating_add(4)
                    .saturating_add(extra_movement_grace_ticks),
            );
        }
    }

    /// Registers an additive explosion knockback impulse (`Explosion 0x27`).
    pub fn register_explosion_knockback(
        &self,
        uuid: Uuid,
        vx: f64,
        vy: f64,
        vz: f64,
        extra_grace_ticks: u32,
    ) {
        if !vx.is_finite() || !vy.is_finite() || !vz.is_finite() {
            return;
        }
        let now_ms = self.elapsed_ms();
        let cfg = self.compiled_config();
        let strict_ping_threshold = cfg.max_ping_for_strict_checks_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
            let (cur_vx, cur_vy, cur_vz) = data.velocity;
            let exp_vx = cur_vx + vx;
            let exp_vy = cur_vy + vy;
            let exp_vz = cur_vz + vz;

            let raw_horiz = (vx * vx + vz * vz).sqrt();
            let add_horiz = (exp_vx * exp_vx + exp_vz * exp_vz).sqrt();
            let env_horiz = add_horiz.max(raw_horiz + 0.35);
            let env_vy = exp_vy.max(vy).max(0.0);

            let capped_ping = effective_ping_u32(&data, 200);
            let rtt_ticks = capped_ping.div_ceil(50).min(12);
            let max_wait_ticks = if data.tx_tracker.is_active() {
                rtt_ticks.saturating_mul(3).saturating_add(20).clamp(22, 80)
            } else if data.has_ping_sample {
                if data.ping_ms > strict_ping_threshold {
                    (capped_ping.div_ceil(50) + 12).clamp(14, 22)
                } else {
                    (capped_ping.div_ceil(50) + 10).clamp(10, 22)
                }
            } else {
                14
            };
            let vertical_wait_ticks = (capped_ping.div_ceil(50) + 12).clamp(14, 24);
            let decay_ticks = kb_decay_ticks(env_horiz);

            // Additive explosions NEVER evict other pending explosion impulses (e.g. same-tick double TNT).
            while data.pending_knockbacks.len() >= 8 {
                data.pending_knockbacks.pop_front();
            }
            // Store raw additive explosion impulse so prediction.rs evaluates `carried_v + kb`
            // accurately (with `is_additive: true` in `pending_vertical_kbs`).
            if raw_horiz > 0.15 || vy.abs() > 0.10 {
                data.pending_knockbacks.push_back(PendingKnockback {
                    vx,
                    vy,
                    vz,
                    expected_horiz: raw_horiz,
                    sent_at_ms: now_ms,
                    ticks_elapsed: 0,
                    max_wait_ticks,
                    max_observed_dy: 0.0,
                    max_observed_horiz_proj: 0.0,
                    last_observed_tick: None,
                    vy_blocked_by_ceiling: false,
                    horiz_blocked_by_wall: false,
                    observed_jump_reset: false,
                    observed_hit_slowdown: false,
                    is_explosion: true,
                });
            }

            data.pending_vertical_kbs.push_back(PendingVerticalKb {
                vy,
                is_additive: true,
                remaining_ticks: vertical_wait_ticks
                    .saturating_add(extra_grace_ticks)
                    .saturating_add(6)
                    .min(120),
            });
            while data.pending_vertical_kbs.len() > 6 {
                data.pending_vertical_kbs.pop_front();
            }

            data.kb_horiz_allowance = data.kb_horiz_allowance.max(env_horiz + 0.35);
            data.kb_vy_allowance = data.kb_vy_allowance.max(env_vy + 0.20);
            data.kb_envelope_wait_ticks = data
                .kb_envelope_wait_ticks
                .max(rtt_ticks.saturating_add(4).clamp(4, 16));
            data.kb_impulse_applied = false;
            data.kb_grace_ticks = data.kb_grace_ticks.max(
                decay_ticks
                    .saturating_add(rtt_ticks)
                    .saturating_add(6)
                    .saturating_add(extra_grace_ticks),
            );
        }
    }

    /// Grants temporary exemption for `ticks` server ticks.
    pub fn exempt_player_ticks(&self, uuid: Uuid, ticks: u32) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            data.exempt_ticks = data.exempt_ticks.max(ticks);
        }
    }

    /// Grants movement-only exemption for `ticks` server ticks without disabling combat checks.
    pub fn grant_movement_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            data.plugin_movement_exempt_ticks = data.plugin_movement_exempt_ticks.max(ticks);
            if ticks > 0 {
                let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());
                clear_stale_kbs_for_movement_exempt(&mut data, now_ms);
            }
        }
    }

    /// Sets or clears permanent bypass exemption for a player.
    pub fn set_player_exempt(&self, uuid: Uuid, exempt: bool) {
        if let Some(player) = self.player_mutex(uuid) {
            player.lock().exempt = exempt;
        }
    }

    /// Returns whether `uuid` currently has bypass exemption enabled.
    pub fn is_player_exempt(&self, uuid: Uuid) -> bool {
        self.player_mutex(uuid)
            .is_some_and(|player| player.lock().exempt)
    }

    /// Enables or disables a specific check globally in the active config.
    pub fn set_check_enabled(&self, check: CheckType, enabled: bool) {
        let mut cfg = self.config.write();
        let key = check.config_key().to_string();
        let entry = cfg
            .checks
            .entry(key.clone())
            .or_insert_with(|| AnticheatConfig::default().check_config(&key));
        entry.enabled = enabled;
        let compiled = Arc::new(CompiledAnticheatConfig::compile(&cfg));
        *self.compiled_config.write() = compiled;
        self.config_gen.fetch_add(1, Ordering::Release);
    }

    /// Refunds `amount` of accumulated violation level for `check` on `uuid`.
    pub fn refund_violation_vl(&self, uuid: Uuid, check: CheckType, amount: f64) {
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            decay_check_vl(&mut data, check, amount);
        }
    }

    /// Clears all accumulated violation levels and sensitivity buffers for `uuid`.
    pub fn reset_violations(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            data.clear_vl();
            data.fly_buffer = 0.0;
            data.speed_buffer = 0.0;
            data.nofall_buffer = 0.0;
            data.phase_buffer = 0.0;
            data.reach_buffer = 0.0;
            data.killaura_buffer = 0.0;
            data.killaura_fov_buffer = 0.0;
            data.killaura_wall_buffer = 0.0;
            data.killaura_multi_buffer = 0.0;
            data.autoclicker_buffer = 0.0;
            data.wall_cps_buffer = 0.0;
            data.last_autoclicker_vl_ms = 0;
            data.fastbreak_buffer = 0.0;
            data.scaffold_angle_buffer = 0.0;
            data.pending_scaffold_place = None;
            data.pending_scaffold_places.clear();
            data.pending_attack_fov = None;
            data.pending_bed_break = None;
            data.last_timer_violation_tick = None;
            data.blink_burst_buffer = 0.0;
            data.pred_horiz_offset_buffer = 0.0;
            data.pred_vert_offset_buffer = 0.0;
            data.air_strafe_buffer = 0.0;
            data.velocity_pred_buffer = 0.0;
            data.ground_spoof_buffer = 0.0;
            data.omni_sprint_buffer = 0.0;
            data.noslow_buffer = 0.0;
            data.noslow_proto_buffer = 0.0;
            data.keepsprint_buffer = 0.0;
            data.dup_slot_buffer = 0.0;
            data.no_swing_buffer = 0.0;
            data.inv_move_buffer = 0.0;
            data.post_packet_buffer = 0.0;
            data.pending_post_action_ms = None;
            data.pending_post_action_tick = 0;
            data.bad_gcd_buffer = 0.0;
            data.constant_aim_buffer = 0.0;
            data.snap_aim_buffer = 0.0;
            data.snap_back_buffer = 0.0;
            data.post_look_desync_buffer = 0.0;
            data.silent_v_return_buffer = 0.0;
            data.last_v_return_entity = None;
            data.aim_lock_buffer = 0.0;
            data.aim_lock_total_angle = 0.0;
            data.prev_victim_bearing_yaw = None;
            data.snap_stop_armed = false;
            data.snap_stop_buffer = 0.0;
            data.last_switch_target = None;
            data.switch_aura_buffer = 0.0;
            data.autoblock_buffer = 0.0;
            data.inv_attack_buffer = 0.0;
            data.silent_strafe_buffer = 0.0;
            data.recent_attack_snap_tick = 0;
            data.combat_entry_snap = None;
            data.pending_v_return = None;
            data.last_killaura_vl_ms = 0;
            data.killaura_suppress_until_ms = 0;
            data.click_consistency_buffer = 0.0;
            data.backtrack_buffer = 0.0;
            data.autoblock_same_tick_buf = 0.0;
            data.autoblock_cadence_buf = 0.0;
            data.aim_track_buffer = 0.0;
            data.aim_reversal_buffer = 0.0;
            data.scaffold_rot_gcd_buffer = 0.0;
            data.scaffold_snapback_buffer = 0.0;
            data.aim_ml_ring.ml_aim_buffer = 0.0;
            data.autoclicker_stat_buffer = 0.0;
            data.autoclicker_dup_buffer = 0.0;
            data.autoclicker_doubleclick_buffer = 0.0;
            data.rmb_autoclicker_buffer = 0.0;
            data.fastplace_buffer = 0.0;
            data.tower_buffer = 0.0;
            data.eagle_buffer = 0.0;
            data.safewalk_buffer = 0.0;
            data.noslow_cycle_buffer = 0.0;
        }
    }

    /// Returns a snapshot of accumulated violation levels per check for `uuid`.
    pub fn get_violations(&self, uuid: Uuid) -> HashMap<CheckType, f64> {
        let cfg = self.compiled_config();
        self.player_mutex(uuid)
            .map(|player| {
                let mut data = player.lock();
                self.catch_up_decay(&cfg, &mut data);
                data.vl_map_snapshot()
            })
            .unwrap_or_default()
    }

    /// Toggles staff alert subscription for `uuid` and returns the new state.
    pub fn toggle_alerts(&self, uuid: Uuid) -> bool {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.alerts_enabled = !data.alerts_enabled;
            let enabled = data.alerts_enabled;
            if enabled && self.players.contains_key(&uuid) {
                self.alert_subscribers.insert(uuid);
            } else {
                self.alert_subscribers.remove(&uuid);
            }
            enabled
        } else {
            false
        }
    }

    /// Sets staff alert subscription explicitly for `uuid`.
    pub fn set_alerts(&self, uuid: Uuid, enabled: bool) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.alerts_enabled = enabled;
            if enabled && self.players.contains_key(&uuid) {
                self.alert_subscribers.insert(uuid);
            } else {
                self.alert_subscribers.remove(&uuid);
            }
        }
    }

    /// Lists all online players currently subscribed to anticheat alerts (`O(staff)`, zero player locks).
    pub fn alert_subscribers(&self) -> Vec<Uuid> {
        self.alert_subscribers
            .iter()
            .map(|entry| *entry.key())
            .collect()
    }

    // -----------------------------------------------------------------------
    // Transaction Sync & Action Bridge APIs (Wave 4 Server Integration)
    // -----------------------------------------------------------------------

    /// Allocates the next strictly negative transaction ID (`-1..-32000`) for `uuid`.
    pub fn next_transaction_id(&self, uuid: Uuid) -> Option<i32> {
        if !self.is_enabled() {
            return None;
        }
        let player = self.player_mutex(uuid)?;
        let mut data = player.lock();
        Some(data.tx_tracker.allocate_id())
    }

    /// Allocates the next strictly negative transaction ID and records `event` on `uuid`'s TCP
    /// timeline in a single player lock (including `EntityPosBatch` in-flight tracking).
    pub fn allocate_and_record_outbound_tx(&self, uuid: Uuid, event: TxEvent) -> Option<i32> {
        if !self.is_enabled() {
            return None;
        }
        let player = self.player_mutex(uuid)?;
        let mut data = player.lock();
        self.catch_up_decay_auto(&mut data);
        let tx_id = data.tx_tracker.allocate_id();
        let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());
        record_outbound_tx_locked(&mut data, tx_id, event, now_ms);
        Some(tx_id)
    }

    /// Records an outbound server-to-client transaction event on `uuid`'s TCP timeline.
    pub fn record_outbound_transaction(&self, uuid: Uuid, id: i32, event: TxEvent) {
        if !self.is_enabled() {
            return;
        }
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            let sent_ms = data.last_seen_now_ms.max(self.elapsed_ms());
            record_outbound_tx_locked(&mut data, id, event, sent_ms);
        }
    }

    /// Marks `tx_id` as the transaction paired with the most recent outbound `KeepAlive` packet
    /// so [`Self::on_raw_keepalive_rtt`] compares simultaneous raw RTTs without EWMA skew.
    pub fn mark_keepalive_pair_tx(&self, uuid: Uuid, tx_id: i32) {
        if !self.is_enabled() {
            return;
        }
        if let Some(player) = self.player_mutex(uuid) {
            player.lock().tx_tracker.mark_keepalive_pair(tx_id);
        }
    }

    /// Evaluates a raw KeepAlive RTT sample against the paired transaction RTT marked via
    /// [`Self::mark_keepalive_pair_tx`], emitting `BadPackets (PingSpoof)` on sustained mismatch.
    pub fn on_raw_keepalive_rtt(
        &self,
        uuid: Uuid,
        raw_rtt_ms: u32,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        data.last_keepalive_pong_ms = data.last_keepalive_pong_ms.max(now_ms);

        let mut violations = Vec::new();
        if let Some((ka_ms, tx_ms)) = data.tx_tracker.record_raw_keepalive_rtt(raw_rtt_ms, now_ms) {
            if !data.exempt && !cfg.is_world_disabled(&data.world) {
                let anomaly = TxPongAnomaly::PingSpoof {
                    keepalive_ms: ka_ms,
                    tx_rtt_ms: tx_ms,
                };
                if let Some(finding) = checks_protocol::check_transaction_anomaly(&anomaly) {
                    if let Some(v) = self.record_protocol_finding(&cfg, &mut data, finding, false) {
                        violations.push(v);
                    }
                }
            }
        }
        violations
    }

    /// Processes a client transaction pong (`ConfirmTransaction` / `Pong`), confirming queued
    /// server state transitions on the client's exact TCP timeline and flagging anomalies.
    pub fn on_transaction_response(
        &self,
        uuid: Uuid,
        id: i32,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.on_transaction_response_checked(uuid, id, true, now_ms)
    }

    /// Processes a client transaction pong (`1.8.9–1.16.5` `ConfirmTransaction` with explicit
    /// `accepted` flag, or `1.17+` `Pong` with `accepted = true`), confirming queued server state
    /// transitions on the client's exact TCP timeline and flagging anomalies.
    pub fn on_transaction_response_checked(
        &self,
        uuid: Uuid,
        id: i32,
        accepted: bool,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        let using_paired_ka = data.tx_tracker.last_paired_tx_rtt_ms.is_some()
            || data.tx_tracker.paired_ka_tx_id.is_some();
        let keepalive_ms = if using_paired_ka { 0 } else { data.ping_ms };
        let had_prior_pong = data.tx_tracker.has_received_any_pong;
        let evaluate_ping_spoof = !using_paired_ka
            && had_prior_pong
            && data.has_ping_sample
            && data.ping_sample_seq != data.last_ping_spoof_sample_seq;
        let res = data.tx_tracker.on_pong_with_accepted(
            id,
            accepted,
            now_ms,
            keepalive_ms,
            evaluate_ping_spoof,
        );
        if evaluate_ping_spoof && res.rtt_ms.is_some() {
            data.last_ping_spoof_sample_seq = data.ping_sample_seq;
        }

        for event in res.confirmed_events {
            match event {
                TxEvent::Velocity {
                    vx,
                    vy,
                    vz,
                    is_explosion,
                    grace_ticks,
                } => {
                    if vx.is_finite() && vy.is_finite() && vz.is_finite() {
                        data.recently_consumed_kbs
                            .retain(|&(_, _, _, ts)| now_ms.saturating_sub(ts) <= 4_000);
                        if let Some(pos) =
                            data.recently_consumed_kbs
                                .iter()
                                .position(|&(cvx, cvy, cvz, _)| {
                                    (cvx - vx).abs() < 1e-3
                                        && (cvy - vy).abs() < 1e-3
                                        && (cvz - vz).abs() < 1e-3
                                })
                        {
                            data.recently_consumed_kbs.remove(pos);
                            continue;
                        }
                        let expected_horiz = (vx * vx + vz * vz).sqrt();
                        while data.confirmed_kbs.len() >= 8 {
                            data.confirmed_kbs.pop_front();
                        }
                        let confirmed_wait_ticks = if data.protocol_version >= 477 { 6 } else { 5 };
                        data.confirmed_kbs.push_back(PendingKnockback {
                            vx,
                            vy,
                            vz,
                            expected_horiz,
                            sent_at_ms: now_ms,
                            ticks_elapsed: 0,
                            max_wait_ticks: confirmed_wait_ticks,
                            max_observed_dy: 0.0,
                            max_observed_horiz_proj: 0.0,
                            last_observed_tick: None,
                            vy_blocked_by_ceiling: false,
                            horiz_blocked_by_wall: false,
                            observed_jump_reset: false,
                            observed_hit_slowdown: false,
                            is_explosion,
                        });
                        // Remove a matching unconfirmed entry so the same KB isn't double-checked.
                        if let Some(pos) = data.pending_knockbacks.iter().position(|kb| {
                            (kb.vx - vx).abs() < 1e-3
                                && (kb.vy - vy).abs() < 1e-3
                                && (kb.vz - vz).abs() < 1e-3
                        }) {
                            data.pending_knockbacks.remove(pos);
                        }
                        let decay = kb_decay_ticks(expected_horiz);
                        data.kb_grace_ticks = data
                            .kb_grace_ticks
                            .max(decay.saturating_add(4).saturating_add(grace_ticks));
                        if is_explosion
                            && !data
                                .pending_vertical_kbs
                                .iter()
                                .any(|v| v.is_additive && (v.vy - vy).abs() < 1e-3)
                        {
                            data.pending_vertical_kbs.push_back(PendingVerticalKb {
                                vy,
                                is_additive: true,
                                remaining_ticks: 6u32.saturating_add(grace_ticks).min(120),
                            });
                            while data.pending_vertical_kbs.len() > 6 {
                                data.pending_vertical_kbs.pop_front();
                            }
                        }
                    }
                }
                TxEvent::PotionAdd {
                    effect_id,
                    amplifier,
                    duration_ticks,
                } => {
                    apply_potion_to_player(
                        &mut data,
                        effect_id,
                        amplifier,
                        duration_ticks,
                        now_ms,
                        true,
                    );
                }
                TxEvent::PotionRemove { effect_id } => {
                    remove_potion_from_player(&mut data, effect_id, true);
                }
                TxEvent::Abilities {
                    allow_flying,
                    is_flying,
                } => {
                    data.allow_flying = allow_flying;
                    data.is_flying = allow_flying && is_flying;
                    data.flight_revoke_tx_pending = false;
                    if !allow_flying {
                        data.flight_revoke_grace_ticks = data.flight_revoke_grace_ticks.min(1);
                    }
                }
                TxEvent::Gamemode(gm) => {
                    data.gamemode = gm;
                    data.flight_revoke_tx_pending = false;
                    if matches!(gm, GameMode::Creative | GameMode::Spectator) {
                        data.allow_flying = true;
                    } else {
                        data.allow_flying = false;
                        data.is_flying = false;
                        data.flight_revoke_grace_ticks = data.flight_revoke_grace_ticks.min(1);
                    }
                }
                TxEvent::BlockChange { pos, .. } => {
                    data.recent_cancelled_place
                        .retain(|&(cpos, _)| cpos != pos);
                }
                TxEvent::BlockChangeBatch(positions) => {
                    if !positions.is_empty() && !data.recent_cancelled_place.is_empty() {
                        data.recent_cancelled_place
                            .retain(|&(cpos, _)| !positions.contains(&cpos));
                    }
                }
                TxEvent::HeldSlot(slot) => {
                    data.pending_server_slot_change = false;
                    data.last_held_slot = if slot >= 0 { Some(slot) } else { None };
                }
                TxEvent::Teleport { location, .. } => {
                    if let Some(tp) = data.pending_teleport {
                        if (tp.x - location.x).abs() <= 0.1
                            && (tp.y - location.y).abs() <= 0.1
                            && (tp.z - location.z).abs() <= 0.1
                        {
                            data.pending_teleport_tx_confirmed = true;
                            if !data.pending_teleport_from_setback
                                && data.pending_teleport_ticks > 12
                            {
                                data.pending_teleport_ticks =
                                    data.pending_teleport_ticks.clamp(15, 20);
                            } else {
                                data.pending_teleport_ticks = data.pending_teleport_ticks.min(4);
                            }
                        }
                    }
                }
                TxEvent::EntityPosBatch(updates) => {
                    let player_ref: &mut PlayerCheckData = &mut data;
                    let pending_tx = &player_ref.tx_tracker.pending;
                    let tracked = &mut player_ref.tracked_entities;
                    for u in updates {
                        let target = (
                            f64::from(u.fx) / 32.0,
                            f64::from(u.fy) / 32.0,
                            f64::from(u.fz) / 32.0,
                        );
                        if let Some(ent) = tracked.iter_mut().find(|e| e.entity_id == u.entity_id) {
                            if let Some(match_pos) =
                                ent.in_flight.iter().position(|&(etx, epos, _, etp)| {
                                    (epos.0 - target.0).abs() < 1e-6
                                        && (epos.1 - target.1).abs() < 1e-6
                                        && (epos.2 - target.2).abs() < 1e-6
                                        && etp == u.is_teleport
                                        && !pending_tx.iter().any(|ptx| ptx.id == etx)
                                })
                            {
                                ent.in_flight.drain(..=match_pos);
                            }
                            let prev_c = ent.confirmed_pos;
                            let dx = target.0 - prev_c.0;
                            let dy = target.1 - prev_c.1;
                            let dz = target.2 - prev_c.2;
                            let dist_sq = dx * dx + dy * dy + dz * dz;
                            if u.is_teleport && dist_sq > 64.0 {
                                ent.interp_min = target;
                                ent.interp_max = target;
                                ent.lerp_steps = 0;
                            } else {
                                // Exact 1-step Vanilla/GrimAC arrival-order envelope: do NOT jump
                                // `interp_max` straight to `target`; expand only to include the
                                // 1-tick interpolated step `prev_c + (target - prev_c) / 3.0`.
                                let step_pos = (
                                    prev_c.0 + dx / 3.0,
                                    prev_c.1 + dy / 3.0,
                                    prev_c.2 + dz / 3.0,
                                );
                                ent.interp_min = (
                                    ent.interp_min.0.min(step_pos.0),
                                    ent.interp_min.1.min(step_pos.1),
                                    ent.interp_min.2.min(step_pos.2),
                                );
                                ent.interp_max = (
                                    ent.interp_max.0.max(step_pos.0),
                                    ent.interp_max.1.max(step_pos.1),
                                    ent.interp_max.2.max(step_pos.2),
                                );
                                ent.lerp_steps = 3;
                            }
                            ent.confirmed_pos = target;
                            ent.confirmed_at_ms = now_ms;
                            ent.has_confirmed = true;
                            ent.last_was_teleport = u.is_teleport;
                            ent.last_updated_ms = now_ms;
                        } else {
                            if tracked.len() >= MAX_TRACKED_COMBAT_ENTITIES {
                                if let Some((oldest_idx, _)) = tracked
                                    .iter()
                                    .enumerate()
                                    .min_by_key(|(_, e)| e.last_updated_ms)
                                {
                                    tracked.swap_remove(oldest_idx);
                                }
                            }
                            let mut ent = TrackedCombatEntity::new_confirmed(
                                u.entity_id,
                                target,
                                now_ms,
                                u.is_teleport,
                            );
                            ent.lerp_steps = if u.is_teleport { 0 } else { 3 };
                            tracked.push(ent);
                        }
                    }
                    tracked.retain(|e| now_ms.saturating_sub(e.last_updated_ms) <= 5_000);
                }
                TxEvent::EntityDestroy(eids) => {
                    if !eids.is_empty() {
                        data.tracked_entities
                            .retain(|e| !eids.contains(&e.entity_id));
                    }
                }
                TxEvent::ClearTrackedEntities => {
                    data.tracked_entities.clear();
                }
                TxEvent::EntityPos { .. } | TxEvent::PingMarker => {}
            }
        }

        let stall_thresh_ms = tx_stall_threshold_ms(&data);
        if data
            .tx_tracker
            .oldest_unconfirmed_age_ms(now_ms)
            .unwrap_or(0)
            < stall_thresh_ms
        {
            data.tx_freeze_move_ticks = 0;
        }

        let mut violations = Vec::new();
        if !data.exempt && !cfg.is_world_disabled(&data.world) {
            if let Some(finding) = checks_protocol::check_transaction_anomaly(&res.anomaly) {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, finding, false) {
                    violations.push(v);
                }
            }
        }
        violations
    }

    /// Processes an inbound arm-swing (`Animation`) packet for `NoSwing`, `PostPacket`, and `AutoClicker`.
    pub fn on_arm_swing(&self, uuid: Uuid, now_ms: u64) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        let mut violations = Vec::new();
        if data.exempt || data.exempt_ticks > 0 || cfg.is_world_disabled(&data.world) {
            checks_combat::on_arm_swing(&mut data, now_ms);
            return violations;
        }

        let proto = data.protocol_version;
        if let Some(post_finding) =
            checks_protocol::check_post_packet(&mut data, now_ms, proto, "Animation")
        {
            if let Some(v) = self.record_protocol_finding(&cfg, &mut data, post_finding, false) {
                violations.push(v);
            }
        }

        let click_findings =
            checks_combat::record_swing_and_check(&mut data, now_ms, cfg.max_ping_for_strict_checks_ms);
        for finding in click_findings {
            if let Some(v) = self.record_combat_finding(&cfg, &mut data, finding) {
                violations.push(v);
            }
        }

        violations
    }

    /// Records a digging-context arm swing (`Animation`) for `NoSwing` tracking WITHOUT feeding
    /// an `AutoClicker` click timestamp or running `PostPacket` (fixes `NoSwing` false positives
    /// when digging swings skip `AutoClicker` while a player switches directly to melee combat).
    pub fn on_arm_swing_digging(&self, uuid: Uuid, now_ms: u64) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay_auto(&mut data);
            self.bump_last_seen_now_ms(now_ms);
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
            data.last_swing_ms = now_ms;
            data.swing_since_last_attack = true;
            data.no_swing_buffer = (data.no_swing_buffer - 0.25).max(0.0);
        }
    }

    /// Evaluates inventory/container `ClickWindow` packets against bounds, `InventoryMove`, and `PostPacket`.
    #[allow(clippy::too_many_arguments)]
    pub fn check_window_click(
        &self,
        uuid: Uuid,
        window_id: u8,
        slot: i16,
        button: i8,
        mode: i8,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        if data.exempt || data.exempt_ticks > 0 || cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }

        let mut violations = Vec::new();
        if let Some(finding) = checks_protocol::check_inventory_click_bad_packets(
            &mut data, window_id, slot, button, mode, now_ms,
        ) {
            if let Some(v) = self.record_protocol_finding(&cfg, &mut data, finding, false) {
                violations.push(v);
            }
        }
        // Exempt stationary clicks inside server-opened container/Shop GUIs (`window_id > 0`)
        // from legacy `1.8.9–1.12.2` `PostPacket` ordering (rapid BedWars Shop Quick-Buy clicks
        // have zero combat/movement cheat value, while `window_id == 0` / moving PostPacket
        // cheats remain strictly caught).
        let stationary_server_gui =
            window_id > 0 && !data.sprinting && data.prev_horiz_disp <= 1e-4;
        if !stationary_server_gui {
            let proto = data.protocol_version;
            if let Some(post_finding) = checks_protocol::check_post_packet(
                &mut data,
                now_ms,
                proto,
                "ClickWindow",
            ) {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, post_finding, false)
                {
                    violations.push(v);
                }
            }
        }
        violations
    }

    /// Records that `uuid` opened a container window (`window_id`).
    pub fn on_window_open(&self, uuid: Uuid, window_id: u8) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.open_window_id = Some(window_id);
            data.open_window_since_ms = self.last_seen_now_ms.load(Ordering::Relaxed);
        }
    }

    /// Records that `uuid` closed their active container/inventory window.
    pub fn on_window_close(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.open_window_id = None;
            data.open_window_since_ms = 0;
            data.inv_move_buffer = 0.0;
        }
    }

    /// Tracks continuous item-use state (eating, drinking, bow draw, sword block) and evaluates
    /// protocol-level `NoSlow-SprintUse` / `NoSlow-PacketCycle`.
    pub fn set_using_item(&self, uuid: Uuid, using: bool, now_ms: u64) -> Vec<CheckViolation> {
        self.set_using_item_inner(uuid, using, None, now_ms)
    }

    /// Extended item-use tracker accepting an [`ItemUseKind`] (or legacy `bool` `is_consumable`),
    /// driving 1.8.9 `AutoBlock-Cadence` (`SwordBlock`), 32-tick `Consumable` finish grace,
    /// `NoSlow-SprintUse`, and short-window `NoSlow-PacketCycle`.
    pub fn set_using_item_ext(
        &self,
        uuid: Uuid,
        using: bool,
        kind: impl Into<ItemUseKind>,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.set_using_item_inner(uuid, using, Some(kind.into()), now_ms)
    }

    /// Handles an explicit client `PlayerDigging(RELEASE_USE_ITEM, status == 5)` packet.
    ///
    /// Must be called ONLY on `PlayerDigging status == 5` (NOT on `HeldItemChange` / `Drop` /
    /// `EntityStatus(9)` / `OpenWindow` / `clear_active_item_use`, which call `set_using_item(_, false, _)`).
    /// Stamps `last_use_release_tick` / `last_use_release_ms` / `last_use_hold_ticks` for 1.8.9
    /// `AutoBlock-SameTick` / `AutoBlock-Cadence`, evaluates short-window `NoSlow-PacketCycle`,
    /// decays `noslow_buffer` / `noslow_proto_buffer` strictly once when transitioning out of an
    /// active item use, and clears active item-use tracking state.
    pub fn on_release_use_item(&self, uuid: Uuid, now_ms: u64) -> Vec<CheckViolation> {
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay_auto(&mut data);
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        self.clear_using_item_locked(&mut data, true, now_ms)
    }

    fn set_using_item_inner(
        &self,
        uuid: Uuid,
        using: bool,
        kind_opt: Option<ItemUseKind>,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay_auto(&mut data);
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        let mut violations = Vec::new();
        if using {
            checks_protocol::confirm_dup_posrot_use_item(&mut data, now_ms);
            let was_using = data.using_item;
            let eff_kind = kind_opt.unwrap_or(ItemUseKind::None);
            if !was_using {
                data.using_item = true;
                data.using_item_since_ms = now_ms;
                data.last_use_start_tick = data.client_tick_counter;
                data.last_use_kind = eff_kind;
                data.last_using_item_is_consumable = eff_kind == ItemUseKind::Consumable;
                data.use_pulse_kept_sprint = data.sprinting;
                data.use_pulse_move_ticks = 0;
                data.use_pulse_max_horiz = 0.0;
            } else if let Some(kind) = kind_opt {
                if kind != ItemUseKind::None || data.last_use_kind == ItemUseKind::None {
                    data.last_use_kind = kind;
                    data.last_using_item_is_consumable = kind == ItemUseKind::Consumable;
                }
            }

            let is_flying_or_creative =
                data.is_flying || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator);
            if !self.is_enabled() || data.exempt || data.exempt_ticks > 0 || is_flying_or_creative {
                return violations;
            }
            let cfg = self.compiled_config();
            if !cfg.enabled || cfg.is_world_disabled(&data.world) {
                return violations;
            }

            if data.last_use_kind == ItemUseKind::SwordBlock {
                if let Some(ab_finding) = checks_combat::record_autoblock_reblock(&mut data, now_ms)
                {
                    let is_ka = ab_finding.check == CheckType::KillAura;
                    if let Some(v) = self.record_combat_finding(&cfg, &mut data, ab_finding) {
                        if is_ka {
                            data.last_killaura_vl_ms = now_ms;
                        }
                        violations.push(v);
                    }
                }
            }

            if data.sprinting {
                if let Some(finding) = checks_protocol::check_noslow_protocol(&mut data, now_ms) {
                    if let Some(v) = self.record_protocol_finding(&cfg, &mut data, finding, false) {
                        violations.push(v);
                    }
                }
            }
            return violations;
        }

        // Non-RELEASE item-use termination (`HeldItemChange` / `Drop` / `EntityStatus(9)` /
        // `OpenWindow` / `clear_active_item_use`): do NOT stamp `last_use_release_tick` /
        // `last_use_release_ms`, and remain a strict no-op when `!data.using_item`.
        self.clear_using_item_locked(&mut data, false, now_ms)
    }

    fn clear_using_item_locked(
        &self,
        data: &mut PlayerCheckData,
        stamp_release: bool,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        let mut violations = Vec::new();
        if !data.using_item {
            return violations;
        }
        // Always stamp `last_use_end_ms` (including `stamp_release = false` exits such as
        // `EntityStatus(9)` consume finish or `HeldItemChange`) so prediction grants a 1-RTT
        // `using_item_active = true` fallback until the client processes item-use completion.
        data.last_use_end_ms = now_ms;
        if stamp_release {
            data.last_use_release_tick = data.client_tick_counter;
            data.last_use_release_ms = now_ms;
            data.last_use_hold_ticks = data
                .client_tick_counter
                .saturating_sub(data.last_use_start_tick)
                .min(u64::from(u16::MAX)) as u16;
        }
        if self.is_enabled() && !data.exempt && data.exempt_ticks == 0 {
            let cfg = self.compiled_config();
            if cfg.enabled && !cfg.is_world_disabled(&data.world) {
                let underwater_113 =
                    data.protocol_version >= checks_protocol::PROTO_1_13 && data.pred_was_in_water;
                if let Some(finding) = checks_protocol::check_noslow_packet_cycle_on_release(
                    data,
                    now_ms,
                    underwater_113,
                ) {
                    if let Some(v) = self.record_protocol_finding(&cfg, data, finding, false) {
                        violations.push(v);
                    }
                }
            }
        }
        data.noslow_buffer = (data.noslow_buffer - 0.5).max(0.0);
        data.noslow_proto_buffer = (data.noslow_proto_buffer - 0.5).max(0.0);
        data.using_item = false;
        data.using_item_since_ms = 0;
        data.last_using_item_is_consumable = false;
        data.last_use_kind = ItemUseKind::None;
        data.use_pulse_kept_sprint = false;
        data.use_pulse_move_ticks = 0;
        data.use_pulse_max_horiz = 0.0;
        violations
    }

    /// Evaluates an inbound `EntityAction` packet (`StartSneaking`, `StopSneaking`,
    /// `StartSprinting`, `StopSprinting`, etc.) for `1.8.9–1.20.4` `PostPacket` ordering
    /// and `NoSlow-SprintStart` (initiating sprint while actively using an item).
    pub fn on_entity_action_post(
        &self,
        uuid: Uuid,
        is_start_sprinting: bool,
    ) -> Vec<CheckViolation> {
        self.on_entity_action_post_inner(uuid, is_start_sprinting, None)
    }

    /// Timestamped variant of [`Self::on_entity_action_post`].
    pub fn on_entity_action_post_at(
        &self,
        uuid: Uuid,
        is_start_sprinting: bool,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.on_entity_action_post_inner(uuid, is_start_sprinting, Some(now_ms))
    }

    fn on_entity_action_post_inner(
        &self,
        uuid: Uuid,
        is_start_sprinting: bool,
        explicit_now_ms: Option<u64>,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        let now_ms = match explicit_now_ms {
            Some(ts) => {
                self.bump_last_seen_now_ms(ts);
                data.last_seen_now_ms = data.last_seen_now_ms.max(ts);
                ts
            }
            None => data.last_seen_now_ms.max(self.elapsed_ms()),
        };
        if data.exempt || data.exempt_ticks > 0 || cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }

        let mut violations = Vec::new();
        let proto = data.protocol_version;
        if let Some(post_finding) =
            checks_protocol::check_post_packet(&mut data, now_ms, proto, "EntityAction")
        {
            if let Some(v) = self.record_protocol_finding(&cfg, &mut data, post_finding, false) {
                violations.push(v);
            }
        }
        if is_start_sprinting && data.using_item {
            let underwater_113 = proto >= checks_protocol::PROTO_1_13 && data.pred_was_in_water;
            if let Some(ns_finding) =
                checks_protocol::check_noslow_sprint_start(&mut data, now_ms, underwater_113)
            {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, ns_finding, false) {
                    violations.push(v);
                }
            }
        }
        violations
    }

    /// Evaluates an inbound `UseEntity(Interact / InteractAt)` packet for `1.8.9–1.16.5`
    /// `PostPacket` ordering (exempt on `1.17+` inside `checks_protocol::check_post_packet`).
    pub fn on_entity_interact(&self, uuid: Uuid) -> Vec<CheckViolation> {
        self.on_entity_interact_inner(uuid, None)
    }

    /// Timestamped variant of [`Self::on_entity_interact`].
    pub fn on_entity_interact_at(&self, uuid: Uuid, now_ms: u64) -> Vec<CheckViolation> {
        self.on_entity_interact_inner(uuid, Some(now_ms))
    }

    fn on_entity_interact_inner(
        &self,
        uuid: Uuid,
        explicit_now_ms: Option<u64>,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        let now_ms = match explicit_now_ms {
            Some(ts) => {
                self.bump_last_seen_now_ms(ts);
                data.last_seen_now_ms = data.last_seen_now_ms.max(ts);
                ts
            }
            None => data.last_seen_now_ms.max(self.elapsed_ms()),
        };
        if data.exempt || data.exempt_ticks > 0 || cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }
        let mut violations = Vec::new();
        let proto = data.protocol_version;
        if let Some(post_finding) =
            checks_protocol::check_post_packet(&mut data, now_ms, proto, "UseEntityInteract")
        {
            if let Some(v) = self.record_protocol_finding(&cfg, &mut data, post_finding, false) {
                violations.push(v);
            }
        }
        violations
    }

    /// Signals end of a client tick (resets `PostPacket` movement-order latch and gently leaks
    /// positive `timer_balance_ms` toward `0.0` when `1.21.2+` clients stand still without sending
    /// movement packets).
    pub fn on_client_tick_end(&self, uuid: Uuid) {
        self.on_client_tick_end_at(uuid, self.elapsed_ms());
    }

    /// Timestamped variant of [`Self::on_client_tick_end`]: resets `saw_movement_this_tick` and,
    /// on stationary ticks with no movement packet (rate-limited to `>= 40ms`), gently leaks any
    /// positive `timer_balance_ms` toward `0.0`.
    pub fn on_client_tick_end_at(&self, uuid: Uuid, now_ms: u64) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let had_movement = data.saw_movement_this_tick;
            data.saw_movement_this_tick = false;
            if had_movement {
                data.last_client_tick_end_ms = now_ms;
            } else if data.last_client_tick_end_ms == 0
                || now_ms.saturating_sub(data.last_client_tick_end_ms) >= 40
            {
                if data.timer_balance_ms > 0.0 {
                    data.timer_balance_ms = (data.timer_balance_ms - 2.0).max(0.0);
                }
                data.last_client_tick_end_ms = now_ms;
            }
        }
    }

    /// Returns `true` if `uuid` has completed at least one valid Grim-style transaction round-trip.
    pub fn has_active_transactions(&self, uuid: Uuid) -> bool {
        self.player_mutex(uuid)
            .is_some_and(|player| player.lock().tx_tracker.is_active())
    }

    /// Returns `true` if outgoing melee attacks for `uuid` are temporarily suppressed following
    /// a high-confidence movement/rotation `KillAura` finding (`vl >= setback_vl`).
    pub fn is_attack_suppressed(&self, uuid: Uuid, now_ms: u64) -> bool {
        if !self.is_enabled() {
            return false;
        }
        self.player_mutex(uuid).is_some_and(|player| {
            let data = player.lock();
            !data.exempt && data.killaura_suppress_until_ms > now_ms
        })
    }

    // -----------------------------------------------------------------------
    // Periodic Tick Maintenance & O(1) Lazy Per-Player VL Decay
    // -----------------------------------------------------------------------

    /// O(1) server-tick heartbeat advancing global decay sequence, stall detection, and periodic
    /// transient recent-world map pruning without locking or iterating online players.
    pub fn tick_decay(&self, current_tick: u64) {
        let now_ms = self.elapsed_ms();
        let prev_decay_ms = self.last_tick_decay_at_ms.swap(now_ms, Ordering::Relaxed);
        let stall_grace = if prev_decay_ms > 0 {
            let gap = now_ms.saturating_sub(prev_decay_ms);
            if gap >= 120 {
                ((gap / 50) as u32).clamp(4, 20)
            } else {
                0
            }
        } else {
            0
        };

        self.server_tick.store(current_tick, Ordering::Release);
        let new_seq = self.decay_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if stall_grace > 0 {
            let prev_packed = self.last_stall_packed.load(Ordering::Acquire);
            let prev_seq = prev_packed >> 16;
            let prev_ticks = (prev_packed & 0xFFFF) as u32;
            let prev_rem = if prev_ticks > 0 && new_seq >= prev_seq {
                let elapsed = new_seq.saturating_sub(prev_seq).min(u64::from(u32::MAX)) as u32;
                prev_ticks.saturating_sub(elapsed)
            } else {
                0
            };
            let merged_grace = stall_grace.max(prev_rem).min(0xFFFF);
            let packed = (new_seq << 16) | u64::from(merged_grace);
            self.last_stall_packed.store(packed, Ordering::Release);
        }

        let prune_now = self.last_seen_now_ms.load(Ordering::Relaxed).max(now_ms);
        self.recent_world_places.maybe_prune(prune_now);
        self.recent_world_liquid_places.maybe_prune(prune_now);
        self.recent_world_breaks.maybe_prune(prune_now);
    }

    /// Explicitly applies any pending lazy server-tick decay to `uuid`.
    pub fn flush_player_decay(&self, uuid: Uuid) {
        let cfg = self.compiled_config();
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            self.catch_up_decay(&cfg, &mut data);
        }
    }

    #[inline]
    fn catch_up_decay(&self, cfg: &CompiledAnticheatConfig, data: &mut PlayerCheckData) {
        let cur_seq = self.decay_seq.load(Ordering::Acquire);
        let prev_seq = data.last_decayed_tick;
        if cur_seq <= prev_seq {
            return;
        }
        self.catch_up_decay_slow(cfg, data, prev_seq, cur_seq);
    }

    #[inline]
    fn catch_up_decay_auto(&self, data: &mut PlayerCheckData) {
        let cur_seq = self.decay_seq.load(Ordering::Acquire);
        let prev_seq = data.last_decayed_tick;
        if cur_seq <= prev_seq {
            return;
        }
        let cfg = self.compiled_config();
        self.catch_up_decay_slow(&cfg, data, prev_seq, cur_seq);
    }

    fn catch_up_decay_slow(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        prev_seq: u64,
        cur_seq: u64,
    ) {
        let dt = cur_seq.saturating_sub(prev_seq);
        if dt == 0 {
            return;
        }
        let dt_u32 = dt.min(u64::from(u32::MAX)) as u32;
        let dt_f64 = dt as f64;

        data.exempt_ticks = data.exempt_ticks.saturating_sub(dt_u32);
        data.movement_exempt_ticks = data.movement_exempt_ticks.saturating_sub(dt_u32);
        data.plugin_movement_exempt_ticks =
            data.plugin_movement_exempt_ticks.saturating_sub(dt_u32);
        data.pending_teleport_ticks = data.pending_teleport_ticks.saturating_sub(dt_u32);
        if !data.pending_vertical_kbs.is_empty() {
            for vkb in &mut data.pending_vertical_kbs {
                vkb.remaining_ticks = vkb.remaining_ticks.saturating_sub(dt_u32);
            }
            data.pending_vertical_kbs
                .retain(|vkb| vkb.remaining_ticks > 0);
        }
        if data.kb_grace_ticks > 0 {
            data.kb_grace_ticks = data.kb_grace_ticks.saturating_sub(dt_u32);
            if data.kb_grace_ticks == 0
                && data.pending_knockbacks.is_empty()
                && data.confirmed_kbs.is_empty()
                && data.pending_vertical_kbs.is_empty()
            {
                if data.air_ticks == 0 && data.location.on_ground {
                    data.kb_horiz_allowance = 0.0;
                }
                data.kb_vy_allowance = 0.0;
                data.kb_envelope_wait_ticks = 0;
                data.kb_impulse_applied = false;
            }
        }
        data.timer_stall_grace_ticks = data.timer_stall_grace_ticks.saturating_sub(dt_u32);
        let stall_packed = self.last_stall_packed.load(Ordering::Acquire);
        let stall_seq = stall_packed >> 16;
        let stall_ticks = (stall_packed & 0xFFFF) as u32;
        if stall_ticks > 0 && stall_seq > prev_seq && stall_seq <= cur_seq {
            let elapsed_since_stall = cur_seq
                .saturating_sub(stall_seq)
                .min(u64::from(u32::MAX)) as u32;
            let rem_stall = stall_ticks.saturating_sub(elapsed_since_stall);
            data.timer_stall_grace_ticks = data.timer_stall_grace_ticks.max(rem_stall);
        }
        if data.step_up_ticks > 0 {
            data.step_up_ticks = data.step_up_ticks.saturating_sub(dt_u32);
            if data.step_up_ticks == 0 {
                data.step_up_accum = 0.0;
            }
        }
        if data.flight_revoke_grace_ticks > 0 {
            data.flight_revoke_grace_ticks = data.flight_revoke_grace_ticks.saturating_sub(dt_u32);
            if data.flight_revoke_grace_ticks == 0 {
                data.flight_revoke_tx_pending = false;
            }
        }

        // Expire independent potion effect durations (exact closed-form deferred downgrades).
        let prev_speed_amp = data.speed_amplifier;
        advance_potion_with_downgrade(
            &mut data.speed_amplifier,
            &mut data.speed_ticks,
            &mut data.pending_speed_downgrade,
            dt_u32,
        );
        if data.speed_amplifier != prev_speed_amp {
            let rtt_ticks = u64::from(effective_rtt_ticks(data));
            data.speed_amp_prev = prev_speed_amp;
            data.speed_transition_until_tick =
                data.client_tick_counter.saturating_add(rtt_ticks + 6);
        }
        advance_potion_with_downgrade(
            &mut data.jump_amplifier,
            &mut data.jump_ticks,
            &mut data.pending_jump_downgrade,
            dt_u32,
        );
        if data.slowness_ticks > 0 && data.slowness_ticks != u32::MAX {
            data.slowness_ticks = data.slowness_ticks.saturating_sub(dt_u32);
            if data.slowness_ticks == 0 {
                let prev_slow_amp = data.slowness_amplifier;
                if prev_slow_amp > 0 {
                    let rtt_ticks = u64::from(effective_rtt_ticks(data));
                    data.slowness_amp_prev = prev_slow_amp;
                    data.slowness_transition_until_tick =
                        data.client_tick_counter.saturating_add(rtt_ticks + 6);
                }
                data.slowness_amplifier = 0;
                data.slowness_active_after_ms = 0;
            }
        }
        advance_potion_with_downgrade(
            &mut data.haste_amplifier,
            &mut data.haste_ticks,
            &mut data.pending_haste_downgrade,
            dt_u32,
        );
        if data.fatigue_ticks > 0 && data.fatigue_ticks != u32::MAX {
            data.fatigue_ticks = data.fatigue_ticks.saturating_sub(dt_u32);
            if data.fatigue_ticks == 0 {
                data.mining_fatigue_amplifier = 0;
                data.mining_fatigue_active_after_ms = 0;
            }
        }
        if data.levitation_ticks > 0 && data.levitation_ticks != u32::MAX {
            data.levitation_ticks = data.levitation_ticks.saturating_sub(dt_u32);
            if data.levitation_ticks == 0 {
                data.levitation_amplifier = 0;
            }
        }
        if data.slow_falling_ticks > 0 && data.slow_falling_ticks != u32::MAX {
            data.slow_falling_ticks = data.slow_falling_ticks.saturating_sub(dt_u32);
            if data.slow_falling_ticks == 0 {
                data.slow_falling_amplifier = 0;
            }
        }

        // Gentle passive closed-form decay on sensitivity buffers.
        decay_buf(&mut data.killaura_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.killaura_fov_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.killaura_wall_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.killaura_multi_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.reach_buffer, 0.002 * dt_f64);
        decay_buf(&mut data.autoclicker_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.fastbreak_buffer, 0.002 * dt_f64);
        decay_buf(&mut data.scaffold_angle_buffer, 0.05 * dt_f64);
        decay_buf(&mut data.phase_buffer, 0.05 * dt_f64);
        decay_buf(&mut data.pred_horiz_offset_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.pred_vert_offset_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.air_strafe_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.ground_spoof_buffer, 0.05 * dt_f64);
        decay_buf(&mut data.velocity_pred_buffer, 0.002 * dt_f64);
        decay_buf(&mut data.keepsprint_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.nofall_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.noslow_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.omni_sprint_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.bad_gcd_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.constant_aim_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.snap_aim_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.snap_back_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.post_look_desync_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.silent_v_return_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.aim_lock_buffer, 0.02 * dt_f64);
        if data.aim_lock_buffer == 0.0 {
            data.aim_lock_total_angle = 0.0;
        }
        decay_buf(&mut data.snap_stop_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.switch_aura_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.autoblock_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.inv_attack_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.silent_strafe_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.wall_cps_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.blink_burst_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.dup_slot_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.noslow_proto_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.post_packet_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.inv_move_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.no_swing_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.click_consistency_buffer, 0.01 * dt_f64);
        // Wave 3A/3B sensitivity buffers
        decay_buf(&mut data.backtrack_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.autoblock_same_tick_buf, 0.02 * dt_f64);
        decay_buf(&mut data.autoblock_cadence_buf, 0.01 * dt_f64);
        decay_buf(&mut data.aim_track_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.aim_reversal_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.scaffold_rot_gcd_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.scaffold_snapback_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.aim_ml_ring.ml_aim_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.autoclicker_stat_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.autoclicker_dup_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.autoclicker_doubleclick_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.rmb_autoclicker_buffer, 0.005 * dt_f64);
        decay_buf(&mut data.fastplace_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.tower_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.eagle_buffer, 0.01 * dt_f64);
        decay_buf(&mut data.safewalk_buffer, 0.02 * dt_f64);
        decay_buf(&mut data.noslow_cycle_buffer, 0.005 * dt_f64);

        let decay_interval_ticks = cfg.vl_decay_interval_secs.saturating_mul(20);
        let decay_amount = cfg.vl_decay_amount.max(0.0);
        let current_server_tick = self.server_tick.load(Ordering::Acquire);
        let elapsed_vl_ticks = current_server_tick.saturating_sub(data.last_vl_decay_tick);
        if let Some(raw_intervals) = elapsed_vl_ticks.checked_div(decay_interval_ticks) {
            let intervals = raw_intervals.min(dt);
            if intervals > 0 {
                if dt == 1 {
                    data.last_vl_decay_tick = current_server_tick;
                } else {
                    data.last_vl_decay_tick = data
                        .last_vl_decay_tick
                        .saturating_add(intervals.saturating_mul(decay_interval_ticks))
                        .min(current_server_tick);
                }
                if decay_amount > 0.0 {
                    let total_decay = decay_amount * (intervals as f64);
                    for vl in &mut data.vl_map {
                        if *vl > 0.0 {
                            *vl = (*vl - total_decay).max(0.0);
                        }
                    }
                }
            }
        }

        data.last_decayed_tick = cur_seq;
    }

    // -----------------------------------------------------------------------
    // 1. Movement Check Entrypoints (`prediction` + `checks_protocol` + `checks_combat` + `checks_world`)
    // -----------------------------------------------------------------------

    /// Evaluates movement packets against `BadPackets`, `Timer`, `Phase`, `Step`, `Fly`,
    /// `Speed`, `NoFall`, `Velocity`, and post-look combat/scaffold confirmations.
    pub fn check_movement(
        &self,
        uuid: Uuid,
        world: &str,
        to: Location,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        self.check_movement_with_pos_flag(uuid, world, to, blocks, now_ms, current_tick, true)
    }

    /// Evaluates movement packets with an explicit `has_position` flag.
    #[allow(clippy::too_many_arguments)]
    pub fn check_movement_with_pos_flag(
        &self,
        uuid: Uuid,
        world: &str,
        to: Location,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
        has_position: bool,
    ) -> Vec<CheckViolation> {
        self.check_movement_detailed(uuid, world, to, blocks, now_ms, current_tick, has_position)
            .violations
    }

    /// Evaluates movement packets and returns both violations and post-check `pending_teleport`.
    #[allow(clippy::too_many_arguments)]
    pub fn check_movement_detailed(
        &self,
        uuid: Uuid,
        world: &str,
        to: Location,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
        has_position: bool,
    ) -> MovementCheckResult {
        let enabled_fast = self.is_enabled();
        let cfg = if enabled_fast {
            Some(self.compiled_config())
        } else {
            None
        };
        if !enabled_fast || cfg.as_ref().is_none_or(|c| !c.enabled) {
            if to.x.is_finite()
                && to.y.is_finite()
                && to.z.is_finite()
                && to.yaw.is_finite()
                && to.pitch.is_finite()
            {
                if let Some(player) = self.player_mutex(uuid) {
                    let mut data = player.lock();
                    let same_world = data.world.as_ref() == world;
                    let prev = data.location;
                    if !same_world {
                        data.world = Arc::from(world);
                    }
                    data.prev_location = Some(if same_world { prev } else { to });
                    data.location = to;
                    if !same_world || to.on_ground {
                        data.last_safe_ground = to;
                    }
                    if same_world {
                        data.velocity = (to.x - prev.x, to.y - prev.y, to.z - prev.z);
                        data.predicted_vy = to.y - prev.y;
                    } else {
                        data.velocity = (0.0, 0.0, 0.0);
                        data.predicted_vy = 0.0;
                    }
                    data.pred_initialized = false;
                    data.pred_was_on_ground = to.on_ground;
                    data.fly_buffer = 0.0;
                    data.air_ticks = 0;
                    data.slime_grace_ticks = 0;
                    data.last_move_packet_ms = Some(now_ms);
                    data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
                }
            }
            return MovementCheckResult::default();
        }
        let cfg = cfg.expect("checked enabled above");
        let Some(player) = self.player_mutex(uuid) else {
            return MovementCheckResult::default();
        };
        // Lock-free snapshot of the active combat victim's latest location BEFORE locking `player`
        // (zero lock nesting, zero AB-BA deadlock risk).
        let tracked_victim: Option<(Location, Aabb)> = self
            .last_attack_target
            .get(&uuid)
            .and_then(|entry| {
                let (v_uuid, ts) = *entry.value();
                (now_ms.saturating_sub(ts) <= 2_500).then_some(v_uuid)
            })
            .and_then(|v_uuid| {
                self.latest_player_locations.get(&v_uuid).and_then(|ventry| {
                    let (ref vw, vloc, vts) = *ventry.value();
                    if vw.as_ref() == world && now_ms.saturating_sub(vts) <= 3_000 {
                        Some((vloc, Aabb::from_player_location(&vloc)))
                    } else {
                        None
                    }
                })
            });
        let mut saved_dup_kin: Option<(u64, DupPosRotKinematicsSnapshot)> = self
            .pending_dup_posrot_kinematics
            .get(&uuid)
            .map(|entry| entry.value().clone());
        let had_saved_dup_kin = saved_dup_kin.is_some();
        let mut clear_dup_kin = false;
        let mut save_dup_kin: Option<(u64, DupPosRotKinematicsSnapshot)> = None;
        let (res, post_loc_snapshot) = (|| {
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        let mut violations = Vec::new();
        let finish_keep_dup = |violations: Vec<CheckViolation>, data: &PlayerCheckData| {
            let loc_snap = if data.location.x.is_finite()
                && data.location.y.is_finite()
                && data.location.z.is_finite()
            {
                Some((Arc::clone(&data.world), data.location))
            } else {
                None
            };
            (
                MovementCheckResult {
                    violations,
                    pending_teleport: data.pending_teleport.is_some()
                        && data.pending_teleport_ticks > 0,
                },
                loc_snap,
            )
        };
        let mut finish = |violations: Vec<CheckViolation>, data: &PlayerCheckData| {
            if had_saved_dup_kin {
                clear_dup_kin = true;
            }
            finish_keep_dup(violations, data)
        };

        if cfg.is_world_disabled(world) {
            if to.x.is_finite()
                && to.y.is_finite()
                && to.z.is_finite()
                && to.yaw.is_finite()
                && to.pitch.is_finite()
            {
                let same_world = data.world.as_ref() == world;
                let prev = data.location;
                if !same_world {
                    data.world = Arc::from(world);
                }
                data.prev_location = Some(if same_world { prev } else { to });
                data.location = to;
                if !same_world || to.on_ground {
                    data.last_safe_ground = to;
                }
                if same_world {
                    data.velocity = (to.x - prev.x, to.y - prev.y, to.z - prev.z);
                    data.predicted_vy = to.y - prev.y;
                } else {
                    data.velocity = (0.0, 0.0, 0.0);
                    data.predicted_vy = 0.0;
                }
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
                data.pred_initialized = false;
                data.pred_was_on_ground = to.on_ground;
                data.fly_buffer = 0.0;
                data.air_ticks = 0;
                data.slime_grace_ticks = 0;
                data.last_move_packet_ms = Some(now_ms);
                data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
            }
            return finish(violations, &data);
        }

        // 1. BadPackets FIRST (must run before world/teleport guards so NaN/Inf/OOB never corrupt state).
        if let Some(bp_finding) = checks_protocol::check_movement_bad_packets(&to) {
            if data.exempt {
                return finish(violations, &data);
            }
            if let Some(mut v) = self.record_protocol_finding(&cfg, &mut data, bp_finding, true) {
                v.cancelled = true;
                if v.setback_to.is_some() {
                    let safe_world = Arc::clone(&data.world);
                    let prev_cand = if safe_world.as_ref() == world {
                        Some(data.location)
                    } else {
                        None
                    };
                    let safe =
                        resolve_safe_setback_location(&safe_world, &mut data, prev_cand, blocks);
                    v.setback_to = Some(safe);
                    if matches!(v.action, ViolationAction::Setback(_)) {
                        v.action = ViolationAction::Setback(safe);
                    }
                }
                violations.push(v);
            }
            return finish(violations, &data);
        }

        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        // 2. Cross-world packet guard.
        if data.world.as_ref() != world {
            if data.pending_teleport.is_some() && data.pending_teleport_ticks > 0 {
                credit_teleport_stall_gap(&mut data, now_ms);
                data.last_move_packet_ms = Some(now_ms);
                return finish(violations, &data);
            }
            data.reset_on_teleport(world, to);
            data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
            return finish(violations, &data);
        }

        // 3. Pending teleport confirmation / stale in-flight packet guard.
        if let Some(tp_loc) = data.pending_teleport {
            let tdx = (to.x - tp_loc.x).abs();
            let tdy = (to.y - tp_loc.y).abs();
            let tdz = (to.z - tp_loc.z).abs();
            let exact_confirm = tdx < 0.05 && tdy < 0.05 && tdz < 0.05;
            let partial_block_confirm = has_position
                && tdx < 0.15
                && tdz < 0.15
                && tdy <= 0.6
                && (has_partial_block_near(world, &tp_loc, data.protocol_version, blocks)
                    || has_partial_block_near(world, &to, data.protocol_version, blocks));
            let confirmed = has_position && (exact_confirm || partial_block_confirm);
            if confirmed {
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
                data.pending_teleport_tx_confirmed = false;
                data.pending_teleport_from_setback = false;
                data.post_tp_zero_vy_pending = true;
                data.movement_exempt_ticks = data.movement_exempt_ticks.min(2);
                data.last_was_dup_posrot = false;
                data.last_dup_posrot_ms = None;
                data.dup_posrot_count_this_tick = 0;
                data.location = to;
                data.prev_location = Some(to);
                let confirm_ground = if to.on_ground {
                    true
                } else {
                    let c_cache = LocalWorldCache::sample(
                        blocks,
                        world,
                        Aabb::from_player_pose(&to, pose_height_for_player(&data)),
                    );
                    has_tight_cached_ground_support(&c_cache, &to, data.protocol_version)
                };
                reset_prediction_kinematics(&mut data, confirm_ground);
                data.prev_tick_angles = Some((to.yaw, to.pitch, now_ms));
                sync_timer_on_teleport_confirm(&mut data, now_ms);
                data.last_movement_packet_ms = now_ms;
                data.saw_movement_this_tick = true;
                data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
                return finish(violations, &data);
            }
            if data.pending_teleport_ticks > 0 {
                credit_teleport_stall_gap(&mut data, now_ms);
                data.last_move_packet_ms = Some(now_ms);
                return finish(violations, &data);
            }
            // Pending teleport grace timed out:
            // - If within clean-resync envelope, silently resync to `to`.
            // - Otherwise, NEVER fall through into `predict_movement_tick(tp_loc -> to)` (which
            //   would cause a triple `DeepPhase + Speed + Fly` VL bomb on slow world transfers!):
            //   silently re-sync/setback back to `tp_loc` for server teleports, or emit a single
            //   appropriate setback violation if this timeout came from an anticheat setback.
            let was_from_setback = data.pending_teleport_from_setback;
            data.pending_teleport = None;
            data.pending_teleport_ticks = 0;
            data.pending_teleport_tx_confirmed = false;
            data.pending_teleport_from_setback = false;
            let stale_dy = to.y - tp_loc.y;
            let stale_horiz = (to.x - tp_loc.x).hypot(to.z - tp_loc.z);
            let resync_aabb = Aabb::from_player_location(&tp_loc)
                .expand_coord(to.x - tp_loc.x, to.y - tp_loc.y, to.z - tp_loc.z);
            let resync_cache = LocalWorldCache::sample(blocks, world, resync_aabb);
            let mut resync_inp = PredictionInput::new(
                tp_loc,
                to,
                has_position,
                data.protocol_version,
                current_tick,
                now_ms,
                &resync_cache,
            );
            resync_inp.pose_height = pose_height_for_player(&data);
            let phase_clean = matches!(
                prediction::check_phase_3d_detailed(&data, &resync_inp).0,
                Phase3dOutcome::Clean
            );
            if stale_dy <= 0.15 && stale_horiz <= 2.5 && phase_clean {
                data.post_tp_zero_vy_pending = true;
                data.location = to;
                data.prev_location = Some(to);
                let resync_ground = if to.on_ground {
                    true
                } else {
                    has_tight_cached_ground_support(&resync_cache, &to, data.protocol_version)
                };
                reset_prediction_kinematics(&mut data, resync_ground);
                data.prev_tick_angles = Some((to.yaw, to.pitch, now_ms));
                sync_timer_on_teleport_confirm(&mut data, now_ms);
                data.last_movement_packet_ms = now_ms;
                data.saw_movement_this_tick = true;
                data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
                return finish(violations, &data);
            }
            if !was_from_setback {
                // Silent server-teleport re-sync/setback back to `tp_loc` (zero VL cascade).
                let retry_grace = effective_rtt_ticks(&data).saturating_add(6).clamp(10, 20);
                data.pending_teleport = Some(tp_loc);
                data.pending_teleport_ticks = retry_grace;
                data.post_tp_zero_vy_pending = true;
                data.location = tp_loc;
                data.prev_location = Some(tp_loc);
                reset_prediction_kinematics(&mut data, tp_loc.on_ground);
                sync_timer_on_teleport_confirm(&mut data, now_ms);
                data.last_movement_packet_ms = now_ms;
                return finish(violations, &data);
            }
            // Anticheat setback timeout with blatant phase/jump/speed bypass: emit a single
            // capped setback violation without falling through into triple-VL prediction.
            let (check, vl_weight, detail) = if !phase_clean {
                let d = if self.is_en() {
                    format!("post-setback phase bypass (horiz={stale_horiz:.2}, dy={stale_dy:.2})")
                } else {
                    format!("拉回后穿墙绕过 (水平={stale_horiz:.2}, 垂直={stale_dy:.2})")
                };
                (CheckType::Phase, 4.0, d)
            } else if stale_dy > 0.15 {
                let d = if self.is_en() {
                    format!("post-setback fly bypass (dy={stale_dy:.2}, horiz={stale_horiz:.2})")
                } else {
                    format!("拉回后飞行绕过 (垂直={stale_dy:.2}, 水平={stale_horiz:.2})")
                };
                (CheckType::Fly, 2.0, d)
            } else {
                let d = if self.is_en() {
                    format!("post-setback speed bypass (horiz={stale_horiz:.2}, dy={stale_dy:.2})")
                } else {
                    format!("拉回后加速绕过 (水平={stale_horiz:.2}, 垂直={stale_dy:.2})")
                };
                (CheckType::Speed, 2.0, d)
            };
            if let Some(v) =
                self.record_violation(&cfg, &mut data, check, vl_weight, true, false, detail)
            {
                violations.push(v);
            }
            apply_movement_setback(
                world,
                &mut data,
                tp_loc,
                to.x - tp_loc.x,
                stale_dy,
                to.z - tp_loc.z,
                stale_horiz,
                blocks,
                &mut violations,
            );
            return finish(violations, &data);
        }

        let prev = data.location;
        let prev_angle_ms = data.last_move_packet_ms.unwrap_or(now_ms);
        let dx = to.x - prev.x;
        let dy = to.y - prev.y;
        let dz = to.z - prev.z;
        let horiz_dist = dx.hypot(dz);
        let same_xyz_as_prev = dx.abs() < 1e-9 && dy.abs() < 1e-9 && dz.abs() < 1e-9;
        let proto = data.protocol_version;

        // 4. Timer & Blink check (includes 1.17+ right-click duplicate PosRot filter).
        let pending_dup_ts = data.pending_dup_posrot_ms;
        let dup_posrot_followup = checks_protocol::is_confirmed_dup_posrot_followup(&data, now_ms);
        let was_exempt_timer = data.exempt
            || data.exempt_ticks > 0
            || data.timer_stall_grace_ticks > 0
            || data.movement_exempt_ticks > 0
            || data.plugin_movement_exempt_ticks > 0;
        let timer_finding = checks_protocol::check_timer(
            &mut data,
            now_ms,
            has_position,
            same_xyz_as_prev && to.on_ground == prev.on_ground,
            proto,
        );
        if data.last_was_dup_posrot {
            // Filtered 1.17+ right-click duplicate PosRot: skip `Aim-GCD`, `Aim-Constant`,
            // `Aim-SnapStop`, and `Aim-Lock` (`last_was_dup_posrot == true`, `tracked_victim = None`),
            // while still checking `SilentSnapBack` / `SilentLookDesync` if angles actually jumped.
            if !data.exempt && data.exempt_ticks == 0 {
                let rot_changed = (to.yaw - prev.yaw).abs() > 1e-4
                    || (to.pitch - prev.pitch).abs() > 1e-4;
                if rot_changed {
                    let rot_findings = checks_combat::analyze_rotation_packet_with_target(
                        &mut data,
                        &to,
                        prev.yaw,
                        prev.pitch,
                        to.yaw,
                        to.pitch,
                        now_ms,
                        None,
                    );
                    for rf in rot_findings {
                        if let Some(v) =
                            self.record_combat_finding_from_movement(&cfg, &mut data, rf, now_ms)
                        {
                            violations.push(v);
                        }
                    }
                }
                if data.pending_attack_fov.is_some() {
                    let post_findings = checks_combat::resolve_pending_attack_look(
                        &mut data, &to, world, blocks, now_ms,
                    );
                    for pf in post_findings {
                        if let Some(v) =
                            self.record_combat_finding_from_movement(&cfg, &mut data, pf, now_ms)
                        {
                            violations.push(v);
                        }
                    }
                }
            }
            data.prev_tick_angles = Some((prev.yaw, prev.pitch, prev_angle_ms));
            data.location.yaw = to.yaw;
            data.location.pitch = to.pitch;
            return finish_keep_dup(violations, &data);
        }

        // Resolve any deferred `PostPacket` candidate from the preceding tick now that the next
        // non-duplicate movement packet has arrived (BEFORE updating `last_movement_packet_ms` /
        // `saw_movement_this_tick`).
        if let Some(post_finding) =
            checks_protocol::resolve_pending_post_packet_on_move(&mut data, now_ms)
        {
            if !data.exempt && data.exempt_ticks == 0 {
                if let Some(mut v) =
                    self.record_protocol_finding(&cfg, &mut data, post_finding, false)
                {
                    if matches!(v.action, ViolationAction::Cancel) {
                        v.cancelled = false;
                        v.action = ViolationAction::Alert;
                    }
                    violations.push(v);
                }
            }
        }

        if dup_posrot_followup {
            // Restore pre-`PosRot` prediction kinematics when a `1.17–1.20.6` start-of-tick
            // `PosRot(same_xyz) -> UseItem -> <25ms Move` sequence is confirmed, so the stationary
            // pre-UseItem `PosRot` never wipes carried velocity or double-advances the client tick.
            if let Some((saved_ts, snap)) = saved_dup_kin.take() {
                if pending_dup_ts == Some(saved_ts) {
                    snap.restore(&mut data);
                }
            }
        } else {
            data.client_tick_counter = data.client_tick_counter.saturating_add(1);
            data.attacks_this_client_tick.clear();
            data.blocks_broken_this_client_tick = 0;
            // Advance 3-tick vanilla `EntityOtherPlayerMP` interpolation hull for tracked combat targets.
            for ent in &mut data.tracked_entities {
                if ent.lerp_steps > 0 {
                    let n = f64::from(ent.lerp_steps);
                    ent.interp_min.0 += (ent.confirmed_pos.0 - ent.interp_min.0) / n;
                    ent.interp_min.1 += (ent.confirmed_pos.1 - ent.interp_min.1) / n;
                    ent.interp_min.2 += (ent.confirmed_pos.2 - ent.interp_min.2) / n;
                    ent.interp_max.0 += (ent.confirmed_pos.0 - ent.interp_max.0) / n;
                    ent.interp_max.1 += (ent.confirmed_pos.1 - ent.interp_max.1) / n;
                    ent.interp_max.2 += (ent.confirmed_pos.2 - ent.interp_max.2) / n;
                    ent.lerp_steps -= 1;
                }
            }
            let stall_thresh_ms = tx_stall_threshold_ms(&data);
            let oldest_age = data
                .tx_tracker
                .oldest_unconfirmed_age_ms(now_ms)
                .unwrap_or(0);
            if oldest_age >= stall_thresh_ms {
                data.tx_freeze_move_ticks = data.tx_freeze_move_ticks.saturating_add(1);
            } else {
                data.tx_freeze_move_ticks = 0;
            }
        }
        data.has_received_movement = true;

        let mut any_setback = false;
        // Flush any deferred `1.17–1.20.6` airborne duplicate `PosRot` `Fly (Hover)` violation
        // that was NOT cancelled by an incoming `UseItem` within `25ms`.
        if let Some((_def_ts, det_en, det_zh, def_vl)) = data.deferred_dup_hover_fly.take() {
            if !data.exempt && data.exempt_ticks == 0 {
                let detail = if self.is_en() { det_en } else { det_zh };
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::Fly,
                    def_vl,
                    true,
                    false,
                    detail,
                ) {
                    if v.setback_to.is_some() {
                        any_setback = true;
                    }
                    violations.push(v);
                }
            }
        }
        if !same_xyz_as_prev || to.on_ground {
            data.deferred_hover_used_since_real_move = false;
        }
        if !was_exempt_timer && data.last_timer_violation_tick != Some(current_tick) {
            if let Some(tf) = timer_finding {
                data.last_timer_violation_tick = Some(current_tick);
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, tf, true) {
                    if v.setback_to.is_some() {
                        any_setback = true;
                    }
                    violations.push(v);
                }
            }
        }

        // 5. Passive rotation Silent-Aim/GCD/Constant/Lock analysis.
        if !data.exempt && data.exempt_ticks == 0 {
            let rot_findings = checks_combat::analyze_rotation_packet_with_target(
                &mut data,
                &to,
                prev.yaw,
                prev.pitch,
                to.yaw,
                to.pitch,
                now_ms,
                tracked_victim,
            );
            for rf in rot_findings {
                if let Some(v) =
                    self.record_combat_finding_from_movement(&cfg, &mut data, rf, now_ms)
                {
                    violations.push(v);
                }
            }
        }

        // 6. Sample LocalWorldCache ONCE (strict perf invariant: 1 sample_box + 0 fallback get_block!).
        let base_pose_height = pose_height_for_player(&data);
        let swept_aabb = Aabb::from_player_pose(&prev, base_pose_height).expand_coord(dx, dy, dz);
        let cache = LocalWorldCache::sample(blocks, world, swept_aabb);
        let pose_height = effective_pose_height_in_cache(&data, &to, &cache);
        let cached_lookup = CacheOverlayLookup {
            world,
            cache: &cache,
            inner: blocks,
        };

        // Integrate per-tick FastBreak dig progress using L1-cached exact vanilla eye water surface height.
        if data.digging_target.is_some() || data.digging_start_ms.is_some() {
            let eye_h = eye_height_for_pose(pose_height, data.sneaking, proto);
            let eye_y = to.y + eye_h;
            let eye_pos = BlockPos::new(
                to.x.floor() as i32,
                eye_y.floor() as i32,
                to.z.floor() as i32,
            );
            let eye_state = if cache.contains(eye_pos) {
                cache.get_or_air(eye_pos)
            } else {
                blocks.get_block(world, eye_pos)
            };
            let eye_in_water = if matches!(
                eye_state.block_id(),
                block::WATER | block::FLOWING_WATER
            ) {
                let above_pos = BlockPos::new(eye_pos.x, eye_pos.y.saturating_add(1), eye_pos.z);
                let above_state = if cache.contains(above_pos) {
                    cache.get_or_air(above_pos)
                } else {
                    blocks.get_block(world, above_pos)
                };
                let above_is_water = matches!(
                    above_state.block_id(),
                    block::WATER | block::FLOWING_WATER
                );
                let surface_y = if above_is_water || (eye_state.metadata() & 0x08) != 0 {
                    (eye_pos.y as f64) + 1.0
                } else {
                    let level = f64::from(eye_state.metadata() & 0x07);
                    (eye_pos.y as f64) + 1.0 - (level + 1.0) / 9.0
                };
                eye_y < surface_y
            } else {
                false
            };
            checks_world::tick_active_dig_progress(&mut data, to.on_ground, eye_in_water);
        }

        // 7. 1-tick post-look confirmations (using L1 cache overlay so 0 extra chunk locks!).
        if !data.pending_scaffold_places.is_empty() || data.pending_scaffold_place.is_some() {
            let _ = checks_world::verify_pending_scaffold_place(
                &mut data,
                &to,
                world,
                &cached_lookup,
                now_ms,
            );
        }
        if data.pending_attack_fov.is_some() {
            let post_findings = checks_combat::resolve_pending_attack_look(
                &mut data,
                &to,
                world,
                &cached_lookup,
                now_ms,
            );
            if !data.exempt && data.exempt_ticks == 0 {
                for pf in post_findings {
                    if let Some(v) =
                        self.record_combat_finding_from_movement(&cfg, &mut data, pf, now_ms)
                    {
                        violations.push(v);
                    }
                }
            }
        }
        if let Some(ref pending_bed) = data.pending_bed_break {
            let bp = pending_bed.bed_pos;
            let pre_eye = pending_bed.pre_eye_pos;
            let mut min_x = bp.x.saturating_sub(2);
            let mut max_x = bp.x.saturating_add(2);
            let mut min_y = bp.y.saturating_sub(2);
            let mut max_y = bp.y.saturating_add(2);
            let mut min_z = bp.z.saturating_sub(2);
            let mut max_z = bp.z.saturating_add(2);

            let pred_loc = Location::new(
                data.location.x + data.pred_vx.clamp(-1.0, 1.0),
                data.location.y + data.pred_vy.clamp(-1.0, 1.0),
                data.location.z + data.pred_vz.clamp(-1.0, 1.0),
                to.yaw,
                to.pitch,
                to.on_ground,
            );
            let prev_loc = data
                .prev_location
                .filter(|p| p.distance_squared(&data.location) <= 4.0);
            for loc in [Some(data.location), prev_loc, Some(to), Some(pred_loc)]
                .into_iter()
                .flatten()
            {
                if loc.x.is_finite()
                    && loc.y.is_finite()
                    && loc.z.is_finite()
                    && loc.x.abs() <= 30_000_000.0
                    && loc.y.abs() <= 30_000_000.0
                    && loc.z.abs() <= 30_000_000.0
                {
                    min_x = min_x.min(((loc.x - 0.3).floor() as i32).saturating_sub(1));
                    max_x = max_x.max(((loc.x + 0.3).floor() as i32).saturating_add(1));
                    min_y = min_y.min((loc.y.floor() as i32).saturating_sub(1));
                    max_y = max_y.max(((loc.y + 1.8).floor() as i32).saturating_add(1));
                    min_z = min_z.min(((loc.z - 0.3).floor() as i32).saturating_sub(1));
                    max_z = max_z.max(((loc.z + 0.3).floor() as i32).saturating_add(1));
                }
            }
            if pre_eye.0.is_finite()
                && pre_eye.1.is_finite()
                && pre_eye.2.is_finite()
                && pre_eye.0.abs() <= 30_000_000.0
                && pre_eye.1.abs() <= 30_000_000.0
                && pre_eye.2.abs() <= 30_000_000.0
            {
                min_x = min_x.min((pre_eye.0.floor() as i32).saturating_sub(1));
                max_x = max_x.max((pre_eye.0.floor() as i32).saturating_add(1));
                min_y = min_y.min((pre_eye.1.floor() as i32).saturating_sub(1));
                max_y = max_y.max((pre_eye.1.floor() as i32).saturating_add(1));
                min_z = min_z.min((pre_eye.2.floor() as i32).saturating_sub(1));
                max_z = max_z.max((pre_eye.2.floor() as i32).saturating_add(1));
            }
            let bed_cache = RaycastWorldCache::sample_bounds(
                blocks, world, min_x, min_y, min_z, max_x, max_y, max_z,
            );
            if let Some((vl, detail)) = checks_world::resolve_pending_bed_break(
                &mut data,
                &bed_cache,
                to.yaw,
                to.pitch,
                now_ms,
            ) {
                if !data.exempt && data.exempt_ticks == 0 && !cfg.is_world_disabled(&data.world) {
                    if let Some(mut v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::BedFucker,
                        vl,
                        false,
                        false,
                        detail,
                    ) {
                        if matches!(v.action, ViolationAction::Cancel) {
                            v.cancelled = false;
                            v.action = ViolationAction::Alert;
                        }
                        violations.push(v);
                    }
                }
            }
        }

        // 8. Creative / Spectator / Flying / Exempt / Movement-Exempt bypasses.
        let is_flying_now = data.is_flying
            || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator);
        let movement_exempt = data.exempt
            || data.exempt_ticks > 0
            || data.movement_exempt_ticks > 0
            || data.plugin_movement_exempt_ticks > 0
            || is_flying_now;

        if movement_exempt {
            if data.exempt || data.exempt_ticks > 0 || is_flying_now {
                data.pending_knockbacks.clear();
                data.confirmed_kbs.clear();
                data.recently_consumed_kbs.clear();
                data.pending_vertical_kbs.clear();
            } else {
                clear_stale_kbs_for_movement_exempt(&mut data, now_ms);
            }
            let mut exempt_input = PredictionInput::new(
                prev,
                to,
                has_position,
                proto,
                data.client_tick_counter,
                now_ms,
                &cache,
            );
            exempt_input.pose_height = pose_height;
            exempt_input.is_flying = true;
            let _ = prediction::predict_movement_tick(&mut data, &exempt_input);
            // Leave kinematics uninitialized so the first non-exempt tick (e.g. Creative->Survival
            // mid-air fall) cleanly syncs either pre-gravity or post-gravity velocity.
            data.pred_initialized = false;
            update_tracking_after_clean_move(
                &mut data,
                world,
                prev,
                to,
                dx,
                dy,
                dz,
                horiz_dist,
                prev_angle_ms,
                now_ms,
                cfg.lag_compensation_ms,
                &cache,
                proto,
                true,
                false,
                true,
            );
            return finish(violations, &data);
        }

        // 8b. Protocol NoSlow-SprintUse & short-window pulse tracking (runs AFTER Creative/Spectator/
        //     flying/movement_exempt early return so Creative/flying players never false-flag).
        if data.using_item {
            data.use_pulse_kept_sprint &= data.sprinting;
            data.use_pulse_move_ticks = data.use_pulse_move_ticks.saturating_add(1);
            data.use_pulse_max_horiz = data.use_pulse_max_horiz.max(horiz_dist);
            if let Some(ns_finding) = checks_protocol::check_noslow_protocol(&mut data, now_ms) {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, ns_finding, true) {
                    if v.setback_to.is_some() {
                        any_setback = true;
                    }
                    violations.push(v);
                }
            }
        } else if data.noslow_proto_buffer > 0.0 {
            data.noslow_proto_buffer = (data.noslow_proto_buffer - 0.5).max(0.0);
        }

        // 9. Unloaded chunk guard: prevents unloaded-chunk hover TP/DoS while allowing
        //    vanilla 1.13+ freeze (dy=0) and 1.8.9 slow sink (dy=-0.1).
        let prev_feet = BlockPos::new(
            prev.x.floor() as i32,
            prev.y.floor() as i32,
            prev.z.floor() as i32,
        );
        let to_feet = BlockPos::new(
            to.x.floor() as i32,
            to.y.floor() as i32,
            to.z.floor() as i32,
        );
        let prev_loaded = if cache.contains(prev_feet) {
            cache.is_pos_loaded(prev_feet)
        } else {
            blocks.is_chunk_loaded(world, prev_feet)
        };
        let to_loaded = if cache.contains(to_feet) {
            cache.is_pos_loaded(to_feet)
        } else {
            blocks.is_chunk_loaded(world, to_feet)
        };
        if !prev_loaded || !to_loaded {
            let prev_server_loaded =
                prev_loaded || blocks.is_chunk_server_loaded(world, prev_feet);
            let to_server_loaded = to_loaded || blocks.is_chunk_server_loaded(world, to_feet);
            let only_client_chunk_grace = prev_server_loaded && to_server_loaded;
            let has_kb = data.kb_grace_ticks > 0
                || !data.pending_knockbacks.is_empty()
                || !data.confirmed_kbs.is_empty();
            let max_allowed_dy = if only_client_chunk_grace {
                // Chunk is loaded on the server and only inside the client chunk-grace window:
                // allow legitimate jumps / step-jumps / Jump Boost while still catching blatant
                // vertical fly/TP bursts.
                if data.jump_amplifier > 0 {
                    (0.42 + 0.1 * f64::from(data.jump_amplifier) + 0.55).max(1.25)
                } else {
                    1.25
                }
            } else {
                0.08
            };
            if !has_kb && dy > max_allowed_dy {
                let vl = if dy > 2.0 {
                    cfg.check(CheckType::Fly).setback_vl.max(6.0)
                } else {
                    2.0
                };
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::Fly,
                    vl,
                    true,
                    false,
                    if self.is_en() {
                        format!("Ascending inside unloaded chunk (dy={dy:.3})")
                    } else {
                        format!("未加载区块内异常上升 (dy={dy:.3})")
                    },
                ) {
                    if v.setback_to.is_some() {
                        any_setback = true;
                    }
                    violations.push(v);
                }
            }
            if !has_kb && horiz_dist > 1.5 {
                let vl = if horiz_dist > 3.0 {
                    cfg.check(CheckType::Speed).setback_vl.max(6.0)
                } else {
                    2.0
                };
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::Speed,
                    vl,
                    true,
                    false,
                    if self.is_en() {
                        format!("Horizontal burst inside unloaded chunk (h={horiz_dist:.3})")
                    } else {
                        format!("未加载区块内异常水平移动 (h={horiz_dist:.3})")
                    },
                ) {
                    if v.setback_to.is_some() {
                        any_setback = true;
                    }
                    violations.push(v);
                }
            }

            if any_setback {
                apply_movement_setback(
                    world,
                    &mut data,
                    prev,
                    dx,
                    dy,
                    dz,
                    horiz_dist,
                    &cached_lookup,
                    &mut violations,
                );
            } else {
                // In a server-loaded chunk-grace window where the player is actively moving on
                // real blocks, seed velocity from `(dx, dy, dz)` (if the client actually froze at
                // `(0, 0, 0)`, `(dx, dy, dz)` is already `(0, 0, 0)`). For genuinely server-unloaded
                // chunks, keep vanilla handoff (`1.13+` freezes to `(0,0,0)`, `1.8.9` sinks `-0.1 * 0.98`).
                if only_client_chunk_grace && (horiz_dist > 1e-4 || dy.abs() > 1e-4) {
                    data.pred_vx = dx;
                    data.pred_vy = dy;
                    data.pred_vz = dz;
                } else {
                    data.pred_vx = if proto >= 393 { 0.0 } else { dx };
                    data.pred_vy = if proto >= 393 {
                        0.0
                    } else {
                        dy.min(0.0) * MC_GRAVITY_DRAG
                    };
                    data.pred_vz = if proto >= 393 { 0.0 } else { dz };
                }
                data.pred_initialized = true;
                data.pred_was_on_ground = to.on_ground;
                data.pred_collided_ground = to.on_ground;
                data.pred_uncertainty_003 = !has_position;
                data.prev_tick_unloaded_chunk = true;
                data.prev_tick_unloaded_vy = data.pred_vy;
                let grace_supported = only_client_chunk_grace
                    && to.on_ground
                    && has_cached_ground_support(&cache, &to, proto);
                update_tracking_after_clean_move(
                    &mut data,
                    world,
                    prev,
                    to,
                    dx,
                    dy,
                    dz,
                    horiz_dist,
                    prev_angle_ms,
                    now_ms,
                    cfg.lag_compensation_ms,
                    &cache,
                    proto,
                    grace_supported,
                    false,
                    grace_supported,
                );
            }
            return finish(violations, &data);
        }

        // 10. Main 1:1 3D Movement Prediction Engine (`Fly`, `Speed`, `Step`, `NoFall`, `Phase`, `Velocity`).
        let eff_ping_ms = u64::from(effective_ping_u32(&data, 150));
        let place_win_ms = eff_ping_ms + 300;
        let break_win_ms = eff_ping_ms + 250;
        let recent_places_shard = self.recent_world_places.world_shard(world);
        let recent_places_guard = recent_places_shard.as_deref().map(|s| s.map.read());
        let recent_liquid_places_shard = self.recent_world_liquid_places.world_shard(world);
        let recent_liquid_places_guard = recent_liquid_places_shard
            .as_deref()
            .map(|s| s.map.read());

        let mut pred_input = PredictionInput::new(
            prev,
            to,
            has_position,
            proto,
            data.client_tick_counter,
            now_ms,
            &cache,
        );
        pred_input.pose_height = pose_height;
        pred_input.recent_world_places = recent_places_guard.as_deref();
        pred_input.recent_world_liquid_places = recent_liquid_places_guard.as_deref();
        pred_input.recent_place_grace_ms = place_win_ms;
        pred_input.recent_cancelled_breaks_grace_ms = eff_ping_ms + 250;
        pred_input.recent_toggled_blocks_grace_ms = eff_ping_ms + 200;

        let defer_hover_eligible = (755..=766).contains(&proto)
            && has_position
            && same_xyz_as_prev
            && !to.on_ground
            && to.on_ground == prev.on_ground
            && !data.deferred_hover_used_since_real_move
            && data.deferred_dup_hover_fly.is_none();

        // Zero-allocation stack snapshot of prediction scalars (no heap clone on clean ticks!).
        let pre_pred_snap = PredKinematicsSnapshot::capture(&data);
        let pre_dup_snap = if data.pending_dup_posrot_ms == Some(now_ms) || defer_hover_eligible {
            Some(DupPosRotKinematicsSnapshot::capture(&data, pre_pred_snap))
        } else {
            None
        };
        let had_active_kb = !data.confirmed_kbs.is_empty()
            || !data.pending_knockbacks.is_empty()
            || !data.recently_expired_kbs.is_empty();
        let pre_kb_snap = if had_active_kb
            && (!self.recent_world_breaks.is_empty_fast() || !data.recent_cancelled_place.is_empty())
        {
            Some((
                data.confirmed_kbs.clone(),
                data.pending_knockbacks.clone(),
                data.recently_consumed_kbs.clone(),
                data.recently_expired_kbs.clone(),
            ))
        } else {
            None
        };

        let mut pred_out = prediction::predict_movement_tick(&mut data, &pred_input);

        // 10b. 1-RTT Recent-Break / Cancelled-Ghost-Place overlay rescue (spleef, TNT, sponge, broken ladder, ghost block).
        // Also run when `to.on_ground && !pred_out.collided_ground` so a rest-tick `0.03` (`vy = 0`)
        // match over a recently spleefed block does not silently clear `pred_was_on_ground = false`
        // and cause a false `Speed` residual on the following tick.
        let mut used_ghost_overlay = false;
        let ground_support_lost_on_claimed_ground = to.on_ground && !pred_out.collided_ground;
        if (!pred_out.findings.is_empty()
            || pred_out.best_residual > crate::prediction::BASE_RESIDUAL_TOL
            || ground_support_lost_on_claimed_ground)
            && (!had_active_kb || pre_kb_snap.is_some())
        {
            let breaks_shard = self.recent_world_breaks.world_shard(world);
            // Bound cancelled-place ghost support so right-click spamming cannot fly or pillar forever.
            let ghost_budget_ok = pre_pred_snap.ghost_air_ticks < MAX_GHOST_AIR_TICKS
                && pre_pred_snap.ghost_up_ticks < MAX_GHOST_UP_TICKS;
            let has_ghost_candidate = ghost_budget_ok && !data.recent_cancelled_place.is_empty();

            if breaks_shard.is_some() || has_ghost_candidate {
                let mut alt_cache = cache.clone();
                let mut patched_break = false;
                let mut patched_ghost = false;

                if let Some(breaks_shard) = breaks_shard {
                    let breaks_map = breaks_shard.map.read();
                    let min_pos = alt_cache.min_pos();
                    let (cdx, cdy, cdz) = alt_cache.dims();
                    if cdx > 0 && cdy > 0 && cdz > 0 && !breaks_map.is_empty() {
                        let max_x = min_pos.x + cdx as i32 - 1;
                        let max_y = min_pos.y + cdy as i32 - 1;
                        let max_z = min_pos.z + cdz as i32 - 1;
                        let mut try_patch = |bpos: BlockPos,
                                             prev_state: BlockState,
                                             ts: u64,
                                             breaker: Option<Uuid>| {
                            if breaker == Some(uuid) {
                                return;
                            }
                            let age_ok = if now_ms >= ts {
                                now_ms - ts <= break_win_ms
                            } else {
                                ts - now_ms <= 100
                            };
                            if age_ok
                                && alt_cache.get_or_air(bpos).block_id() == block::AIR
                                && alt_cache.set_if_in_bounds(bpos, prev_state)
                            {
                                patched_break = true;
                            }
                        };
                        if breaks_map.len() > crate::collision::LOCAL_WORLD_CACHE_CAP {
                            for by in min_pos.y..=max_y {
                                for bz in min_pos.z..=max_z {
                                    for bx in min_pos.x..=max_x {
                                        let bpos = BlockPos::new(bx, by, bz);
                                        if let Some(&(prev_state, ts, breaker)) =
                                            breaks_map.get(&bpos)
                                        {
                                            try_patch(bpos, prev_state, ts, breaker);
                                        }
                                    }
                                }
                            }
                        } else {
                            for (&bpos, &(prev_state, ts, breaker)) in breaks_map.iter() {
                                if bpos.x < min_pos.x
                                    || bpos.x > max_x
                                    || bpos.y < min_pos.y
                                    || bpos.y > max_y
                                    || bpos.z < min_pos.z
                                    || bpos.z > max_z
                                {
                                    continue;
                                }
                                try_patch(bpos, prev_state, ts, breaker);
                            }
                        }
                    }
                }

                if has_ghost_candidate {
                    for &(cpos, ts) in &data.recent_cancelled_place {
                        let age_ok = if now_ms >= ts {
                            now_ms - ts <= place_win_ms
                        } else {
                            ts - now_ms <= 100
                        };
                        if age_ok
                            && alt_cache.get_or_air(cpos).block_id() == block::AIR
                            && alt_cache.set_if_in_bounds(cpos, BlockState::new(block::STONE, 0))
                        {
                            patched_ghost = true;
                        }
                    }
                }

                if patched_break || patched_ghost {
                    let post_pred_snap = PredKinematicsSnapshot::capture(&data);
                    let mut saved_post_kb =
                        pre_kb_snap.map(|(mut ckb, mut pkb, mut rckb, mut rekb)| {
                            std::mem::swap(&mut data.confirmed_kbs, &mut ckb);
                            std::mem::swap(&mut data.pending_knockbacks, &mut pkb);
                            std::mem::swap(&mut data.recently_consumed_kbs, &mut rckb);
                            std::mem::swap(&mut data.recently_expired_kbs, &mut rekb);
                            (ckb, pkb, rckb, rekb)
                        });
                    pre_pred_snap.restore(&mut data);
                    let mut alt_input = PredictionInput::new(
                        prev,
                        to,
                        has_position,
                        proto,
                        data.client_tick_counter,
                        now_ms,
                        &alt_cache,
                    );
                    alt_input.pose_height = pose_height;
                    alt_input.recent_world_places = recent_places_guard.as_deref();
                    alt_input.recent_world_liquid_places = recent_liquid_places_guard.as_deref();
                    alt_input.recent_place_grace_ms = place_win_ms;
                    alt_input.recent_cancelled_breaks_grace_ms = eff_ping_ms + 250;
                    alt_input.recent_toggled_blocks_grace_ms = eff_ping_ms + 200;
                    let mut alt_out = prediction::predict_movement_tick(&mut data, &alt_input);
                    // Suppress synthetic Phase triggered solely by the restored ghost/broken block itself.
                    let orig_had_phase = pred_out
                        .findings
                        .iter()
                        .any(|f| matches!(f, MovementViolationKind::Phase { .. }));
                    let mut stripped_phase = false;
                    if !orig_had_phase {
                        let before_len = alt_out.findings.len();
                        alt_out
                            .findings
                            .retain(|f| !matches!(f, MovementViolationKind::Phase { .. }));
                        stripped_phase = alt_out.findings.len() < before_len;
                    }
                    // When reverting downward back onto a recently cancelled ghost block within 1 RTT,
                    // allow the clean landing without false-flagging Fly.
                    if patched_ghost
                        && !patched_break
                        && dy < 0.0
                        && to.on_ground
                        && has_cached_ground_support(&alt_cache, &to, proto)
                    {
                        alt_out
                            .findings
                            .retain(|f| !matches!(f, MovementViolationKind::Fly { .. }));
                        alt_out.collided_ground = true;
                        alt_out.next_vy = prediction::MC_GROUND_CARRIED_VY;
                        data.pred_vy = prediction::MC_GROUND_CARRIED_VY;
                        data.pred_was_on_ground = true;
                        data.pred_collided_ground = true;
                    }
                    let alt_restored_ground = ground_support_lost_on_claimed_ground
                        && alt_out.collided_ground
                        && alt_out.findings.is_empty()
                        && alt_out.best_residual <= pred_out.best_residual + 1e-6;
                    if alt_out.findings.len() < pred_out.findings.len()
                        || (alt_out.findings.is_empty()
                            && alt_out.best_residual < pred_out.best_residual)
                        || alt_restored_ground
                    {
                        if stripped_phase
                            || (!orig_had_phase && data.phase_buffer > post_pred_snap.phase_buffer)
                        {
                            data.phase_buffer = post_pred_snap.phase_buffer;
                        }
                        if patched_ghost && !patched_break {
                            used_ghost_overlay = true;
                            data.ghost_air_ticks = data.ghost_air_ticks.saturating_add(1);
                            if dy > 0.05 {
                                data.ghost_up_ticks = data.ghost_up_ticks.saturating_add(1);
                            }
                        }
                        pred_out = alt_out;
                    } else {
                        post_pred_snap.restore(&mut data);
                        if let Some((mut ckb, mut pkb, mut rckb, mut rekb)) = saved_post_kb.take() {
                            std::mem::swap(&mut data.confirmed_kbs, &mut ckb);
                            std::mem::swap(&mut data.pending_knockbacks, &mut pkb);
                            std::mem::swap(&mut data.recently_consumed_kbs, &mut rckb);
                            std::mem::swap(&mut data.recently_expired_kbs, &mut rekb);
                        }
                    }
                }
            }
        }
        drop(recent_liquid_places_guard);
        drop(recent_places_guard);

        // Refresh dynamic `kb_grace_ticks` when a pending/confirmed knockback is consumed.
        if pred_out.matched_kb_idx.is_some() {
            let consumed_horiz = pred_out.next_vx.hypot(pred_out.next_vz);
            let dyn_grace = kb_decay_ticks(consumed_horiz).max(15);
            data.kb_grace_ticks = data.kb_grace_ticks.max(dyn_grace);
            data.kb_impulse_applied = true;
            data.kb_envelope_wait_ticks = 0;
        }

        // Convert prediction findings to CheckViolations, deferring a single `1.17–1.20.6`
        // airborne stationary duplicate `PosRot` `Fly (Hover)` by 1 packet so an arriving
        // `UseItem` within `25ms` can cancel it cleanly without emitting VL or a setback.
        let mut deferred_dup_hover_this_tick = false;
        let can_defer_dup_hover = defer_hover_eligible
            && pred_out.findings.len() == 1
            && matches!(
                pred_out.findings[0],
                MovementViolationKind::Fly { subcheck: "Hover", .. }
            );
        if can_defer_dup_hover {
            let f = &pred_out.findings[0];
            data.deferred_dup_hover_fly = Some((
                now_ms,
                f.detail_en().to_string(),
                f.detail_zh().to_string(),
                f.vl_weight(),
            ));
            data.deferred_hover_used_since_real_move = true;
            deferred_dup_hover_this_tick = true;
        } else {
            for finding in &pred_out.findings {
                let check = finding.check_type();
                let is_movement_check = !matches!(check, CheckType::Velocity | CheckType::KillAura);
                let detail = if self.is_en() {
                    finding.detail_en().to_string()
                } else {
                    finding.detail_zh().to_string()
                };
                if let Some(mut v) = self.record_violation(
                    &cfg,
                    &mut data,
                    check,
                    finding.vl_weight(),
                    is_movement_check,
                    false,
                    detail,
                ) {
                    if check == CheckType::KillAura {
                        data.last_killaura_vl_ms = now_ms;
                        if matches!(v.action, ViolationAction::Cancel) {
                            let ka_suppress_vl = cfg.check(CheckType::KillAura).setback_vl.max(6.0);
                            if v.vl >= ka_suppress_vl {
                                data.killaura_suppress_until_ms = now_ms.saturating_add(1_500);
                            }
                            // Do not rollback/rubberband movement into a 10-tick pending_teleport;
                            // keep rotation/SilentStrafe checks active until `max_vl` kicks!
                            v.cancelled = false;
                            v.action = ViolationAction::Alert;
                        }
                    }
                    if v.setback_to.is_some() {
                        any_setback = true;
                    }
                    violations.push(v);
                }
            }
        }

        // 11. Setback resolution or clean post-move state update + `last_safe_ground` safety.
        if any_setback {
            apply_movement_setback(
                world,
                &mut data,
                prev,
                dx,
                dy,
                dz,
                horiz_dist,
                &cached_lookup,
                &mut violations,
            );
        } else {
            let clean_movement = violations.iter().all(|v| {
                matches!(
                    v.check,
                    CheckType::Velocity
                        | CheckType::KillAura
                        | CheckType::BedFucker
                        | CheckType::BadPackets
                        | CheckType::Scaffold
                )
            });
            let to_real_supported = (!used_ghost_overlay && pred_out.collided_ground)
                || has_cached_ground_support(&cache, &to, proto);
            if to_real_supported {
                data.ghost_air_ticks = 0;
                data.ghost_up_ticks = 0;
            } else if data.ghost_air_ticks > 0 && dy > 0.05 && !used_ghost_overlay {
                // Jumping upward off a cancelled ghost block counts toward `MAX_GHOST_UP_TICKS`
                // even when `pred_was_on_ground` allowed takeoff without invoking step 10b.
                data.ghost_up_ticks = data.ghost_up_ticks.saturating_add(1);
            }
            if data.kb_grace_ticks > 0
                && (data.kb_horiz_allowance > 0.0 || data.kb_vy_allowance > 0.0)
            {
                if data.kb_envelope_wait_ticks > 0 {
                    data.kb_envelope_wait_ticks -= 1;
                } else {
                    data.kb_horiz_allowance *= 0.91;
                    if data.kb_horiz_allowance < 0.02 {
                        data.kb_horiz_allowance = 0.0;
                    }
                    if data.pending_vertical_kbs.is_empty() {
                        data.kb_vy_allowance =
                            ((data.kb_vy_allowance - 0.08) * MC_GRAVITY_DRAG).max(0.0);
                    }
                }
            }
            let prev_horiz = data.prev_horiz_speed;
            update_tracking_after_clean_move(
                &mut data,
                world,
                prev,
                to,
                dx,
                dy,
                dz,
                horiz_dist,
                prev_angle_ms,
                now_ms,
                cfg.lag_compensation_ms,
                &cache,
                proto,
                clean_movement && to.on_ground && to_real_supported,
                pred_out.collided_ceiling,
                to_real_supported,
            );
            data.predicted_vy = pred_out.next_vy;
            data.prev_tick_in_liquid = pred_out.in_water || pred_out.in_lava;
            data.prev_tick_unloaded_chunk = false;
            data.prev_tick_unloaded_vy = 0.0;

            if let Some(sw_finding) = checks_world::check_safewalk_edge_clamp(
                &mut data,
                &cache,
                has_position,
                prev_horiz,
                horiz_dist,
                now_ms,
            ) {
                if let Some(mut v) = self.record_world_finding(&cfg, &mut data, sw_finding) {
                    if matches!(v.action, ViolationAction::Cancel) {
                        v.cancelled = false;
                        v.action = ViolationAction::Alert;
                    }
                    violations.push(v);
                }
            }
        }

        // 12. 4-Tier Layered Downstream-RTO-Safe TransactionFreeze enforcement:
        //   - Tier 1 (age >= 1.5s, active_ticks >= 10, tx_active): FairReach clamp in `checks_combat.rs`
        //   - Tier 2 (age >= 3.0s, active_ticks >= 25, tx_active): Soft alert (vl=1.0, shared 3s cooldown)
        //   - Tier 3 (tx_active && ((age >= 8.0s && active_ticks >= 80) || (age >= 5.0s && active_ticks >= 45 && live KeepAlive))):
        //             Hard freeze (vl=2.0, shared 3s cooldown with Tier 2)
        //   - Tier 4 (age >= 18.0s, any active_ticks / tx_active): Legacy idle-stall fallback (vl=2.5, 2s cooldown)
        if !data.exempt && data.exempt_ticks == 0 && data.client_tick_counter > 40 {
            if let Some(oldest_tx) = data.tx_tracker.pending.front() {
                let oldest_sent_ms = oldest_tx.sent_ms;
                let age_ms = now_ms.saturating_sub(oldest_sent_ms);
                let tx_active = data.tx_tracker.is_active();
                let active_ticks = data.tx_freeze_move_ticks;
                let ka_alive_during_freeze =
                    data.last_keepalive_pong_ms > oldest_sent_ms.saturating_add(500);
                let tier4_legacy = age_ms >= 18_000;
                let tier3_hard = tx_active
                    && ((age_ms >= 8_000 && active_ticks >= 80)
                        || (age_ms >= 5_000 && active_ticks >= 45 && ka_alive_during_freeze));
                let tier2_soft = tx_active && age_ms >= 3_000 && active_ticks >= 25;

                if tier4_legacy {
                    if now_ms.saturating_sub(data.last_tx_freeze_alert_ms) >= 2_000 {
                        data.last_tx_freeze_alert_ms = now_ms;
                        let detail = if self.is_en() {
                            format!(
                                "Transaction synchronization unresponsive (TransactionFreeze age={age_ms}ms)"
                            )
                        } else {
                            format!(
                                "事务同步包长时间无应答 (TransactionFreeze 延迟={age_ms}ms)"
                            )
                        };
                        if let Some(mut v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::BadPackets,
                            2.5,
                            false,
                            false,
                            detail,
                        ) {
                            if matches!(v.action, ViolationAction::Cancel) {
                                v.cancelled = false;
                                v.action = ViolationAction::Alert;
                            }
                            violations.push(v);
                        }
                    }
                } else if tier3_hard {
                    if now_ms.saturating_sub(data.last_tx_freeze_alert_ms) >= 3_000 {
                        data.last_tx_freeze_alert_ms = now_ms;
                        let detail = if self.is_en() {
                            format!(
                                "TransactionFreeze (age={age_ms}ms, active_ticks={active_ticks})"
                            )
                        } else {
                            format!(
                                "事务同步包持续冻结 (TransactionFreeze age={age_ms}ms, active_ticks={active_ticks})"
                            )
                        };
                        if let Some(mut v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::BadPackets,
                            2.0,
                            false,
                            false,
                            detail,
                        ) {
                            if matches!(v.action, ViolationAction::Cancel) {
                                v.cancelled = false;
                                v.action = ViolationAction::Alert;
                            }
                            violations.push(v);
                        }
                    }
                } else if tier2_soft
                    && now_ms.saturating_sub(data.last_tx_freeze_alert_ms) >= 3_000
                {
                    data.last_tx_freeze_alert_ms = now_ms;
                    data.last_tx_freeze_soft_alert_ms = now_ms;
                    let detail = if self.is_en() {
                        format!(
                            "TransactionFreeze-Soft (age={age_ms}ms, active_ticks={active_ticks})"
                        )
                    } else {
                        format!(
                            "事务同步包软告警 (TransactionFreeze-Soft age={age_ms}ms, active_ticks={active_ticks})"
                        )
                    };
                    if let Some(mut v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::BadPackets,
                        1.0,
                        false,
                        false,
                        detail,
                    ) {
                        if matches!(v.action, ViolationAction::Cancel) {
                            v.cancelled = false;
                            v.action = ViolationAction::Alert;
                        }
                        violations.push(v);
                    }
                }
            }
        }

        if !any_setback && (data.pending_dup_posrot_ms == Some(now_ms) || deferred_dup_hover_this_tick)
        {
            if let Some(snap) = pre_dup_snap {
                save_dup_kin = Some((now_ms, snap));
            } else if had_saved_dup_kin {
                clear_dup_kin = true;
            }
        } else if had_saved_dup_kin {
            clear_dup_kin = true;
        }
        finish_keep_dup(violations, &data)
        })();
        if let Some((w_arc, loc)) = post_loc_snapshot {
            self.latest_player_locations.insert(uuid, (w_arc, loc, now_ms));
        }
        if let Some(entry) = save_dup_kin {
            self.pending_dup_posrot_kinematics.insert(uuid, entry);
        } else if clear_dup_kin {
            self.pending_dup_posrot_kinematics.remove(&uuid);
        }
        res
    }

    // -----------------------------------------------------------------------
    // 2. Combat Check Entrypoints (`checks_combat` + `checks_protocol`)
    // -----------------------------------------------------------------------

    /// Evaluates melee attack packets against `BadPackets`, `AutoClicker`, `Reach`, and `KillAura`.
    #[allow(clippy::too_many_arguments)]
    pub fn check_attack(
        &self,
        attacker_uuid: Uuid,
        victim_uuid: Option<Uuid>,
        victim_entity_id: EntityId,
        victim_location: Location,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        self.check_attack_with_aabb(
            attacker_uuid,
            victim_uuid,
            victim_entity_id,
            victim_location,
            None,
            blocks,
            now_ms,
            current_tick,
        )
    }

    /// Extended melee attack evaluator accepting an explicit `victim_aabb` for non-player entities.
    #[allow(clippy::too_many_arguments)]
    pub fn check_attack_with_aabb(
        &self,
        attacker_uuid: Uuid,
        victim_uuid: Option<Uuid>,
        victim_entity_id: EntityId,
        victim_location: Location,
        victim_aabb: Option<Aabb>,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }

        let Some(attacker_player) = self.player_mutex(attacker_uuid) else {
            return Vec::new();
        };
        let latest_aabb =
            victim_aabb.unwrap_or_else(|| Aabb::from_player_location(&victim_location));

        let (attacker_world, attacker_eff_rtt) = {
            let mut d = attacker_player.lock();
            self.catch_up_decay(&cfg, &mut d);
            let world = Arc::clone(&d.world);
            if cfg.is_world_disabled(&world) {
                return Vec::new();
            }
            if let Some(v_uuid) = victim_uuid {
                if v_uuid != attacker_uuid {
                    self.last_attack_target.insert(attacker_uuid, (v_uuid, now_ms));
                    self.latest_player_locations
                        .insert(v_uuid, (Arc::clone(&world), victim_location, now_ms));
                }
            } else {
                self.last_attack_target.remove(&attacker_uuid);
            }
            // Fast-path: when transaction sync is active and `victim_entity_id` has a usable
            // (non-stale) entry in `tracked_entities` (or there is no distinct victim player
            // mutex to lock), evaluate directly inside the single attacker lock with ZERO victim
            // lock! If a dropped outbound tx left `confirmed_pos` stale > 4.0 blocks away,
            // fall through to `collect_lag_comp_aabbs`.
            let tx_tracked = checks_combat::has_usable_tx_entity_tracking(
                &d,
                victim_entity_id,
                latest_aabb,
                now_ms,
            );
            let needs_victim_lock =
                !tx_tracked && victim_uuid.is_some_and(|v_uuid| v_uuid != attacker_uuid);
            if !needs_victim_lock {
                let fallback = if tx_tracked {
                    &[][..]
                } else {
                    std::slice::from_ref(&latest_aabb)
                };
                return self.check_attack_inner_locked(
                    &cfg,
                    &mut d,
                    &world,
                    attacker_uuid,
                    victim_uuid,
                    victim_entity_id,
                    fallback,
                    latest_aabb,
                    blocks,
                    now_ms,
                    current_tick,
                );
            }
            (world, effective_ping_u32(&d, 100))
        };

        // Fallback for untracked victims: snapshot lag-compensated victim AABBs BEFORE re-locking
        // attacker (no lock inversion).
        let victim_aabbs: Vec<Aabb> = if let Some(v_uuid) = victim_uuid {
            if v_uuid == attacker_uuid {
                vec![latest_aabb]
            } else if let Some(v_player) = self.player_mutex(v_uuid) {
                let v_data = v_player.lock();
                let victim_eff_rtt = effective_ping_u32(&v_data, 0);
                let win_ms = checks_combat::compute_lag_comp_window_ms(
                    attacker_eff_rtt,
                    victim_eff_rtt,
                    cfg.lag_compensation_ms,
                );
                checks_combat::collect_lag_comp_aabbs(
                    &v_data,
                    &attacker_world,
                    now_ms,
                    win_ms,
                    cfg.lag_compensation_ms,
                    latest_aabb,
                )
            } else {
                vec![latest_aabb]
            }
        } else {
            vec![latest_aabb]
        };

        self.check_attack_inner(
            &cfg,
            &attacker_player,
            &attacker_world,
            attacker_uuid,
            victim_uuid,
            victim_entity_id,
            &victim_aabbs,
            latest_aabb,
            blocks,
            now_ms,
            current_tick,
        )
    }

    /// Extended melee attack evaluator accepting a slice of candidate target [`Aabb`]s
    /// (e.g., multi-tick or velocity-expanded bounding boxes for moving mobs such as
    /// BedWars Silverfish / Iron Golems).
    pub fn check_attack_with_aabbs(
        &self,
        uuid: Uuid,
        target_id: EntityId,
        target_aabbs: &[Aabb],
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() || target_aabbs.is_empty() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(attacker_player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = attacker_player.lock();
        self.catch_up_decay(&cfg, &mut data);
        let attacker_world = Arc::clone(&data.world);
        if cfg.is_world_disabled(&attacker_world) {
            return Vec::new();
        }

        let latest_aabb = target_aabbs[0];
        let lookup = AirOnlyBlockLookup;
        self.check_attack_inner_locked(
            &cfg,
            &mut data,
            &attacker_world,
            uuid,
            None,
            target_id,
            target_aabbs,
            latest_aabb,
            &lookup,
            now_ms,
            now_ms / 50,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn check_attack_inner(
        &self,
        cfg: &CompiledAnticheatConfig,
        attacker_player: &Arc<Mutex<PlayerCheckData>>,
        attacker_world: &Arc<str>,
        attacker_uuid: Uuid,
        victim_uuid: Option<Uuid>,
        victim_entity_id: EntityId,
        victim_aabbs: &[Aabb],
        latest_aabb: Aabb,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        let mut data = attacker_player.lock();
        self.catch_up_decay(cfg, &mut data);
        if cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }
        self.check_attack_inner_locked(
            cfg,
            &mut data,
            attacker_world,
            attacker_uuid,
            victim_uuid,
            victim_entity_id,
            victim_aabbs,
            latest_aabb,
            blocks,
            now_ms,
            current_tick,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn check_attack_inner_locked(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        attacker_world: &Arc<str>,
        attacker_uuid: Uuid,
        victim_uuid: Option<Uuid>,
        victim_entity_id: EntityId,
        victim_aabbs: &[Aabb],
        latest_aabb: Aabb,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        if cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }
        let mut violations = Vec::new();
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        if victim_uuid.is_none() {
            // Clear tracked PvP target on non-player (mob) hits so `tracked_victim` never stays
            // pinned to a previous player during BedWars Iron Golem / Silverfish fights.
            self.last_attack_target.remove(&attacker_uuid);
        }
        // Clamp pause credit on every combat engagement to close pre-fight Blink banking.
        data.timer_pause_credit_ms = data
            .timer_pause_credit_ms
            .min(checks_protocol::TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS);

        // 1. Self-attack BadPackets (enforced even during pending_teleport!).
        if let Some(self_finding) =
            checks_protocol::check_self_attack_bad_packets(attacker_uuid, victim_uuid)
        {
            if !data.exempt {
                if let Some(v) =
                    self.record_protocol_finding(cfg, data, self_finding, false)
                {
                    violations.push(v);
                }
            }
            return violations;
        }

        if data.exempt || data.exempt_ticks > 0 {
            data.last_attack_tick = current_tick;
            data.last_attack_client_tick = data.client_tick_counter;
            if victim_uuid.is_some() {
                if data.sprinting {
                    data.pending_attack_slowdown = true;
                    data.was_sprinting_on_attack = true;
                } else if data.last_sprinted_tick > 0
                    && data.client_tick_counter.saturating_sub(data.last_sprinted_tick) <= 1
                {
                    data.pending_attack_slowdown = true;
                }
                if data.sprinting || data.attack_kb_enchant_level > 0 {
                    data.must_attack_slow = true;
                }
            }
            data.same_tick_attack_count = data.same_tick_attack_count.saturating_add(1);
            data.last_attack_ms = now_ms;
            return violations;
        }

        // 2. PostPacket ordering validation (1.8.9–1.20.4).
        let attacker_proto = data.protocol_version;
        if let Some(post_finding) =
            checks_protocol::check_post_packet(data, now_ms, attacker_proto, "UseEntity")
        {
            if let Some(v) = self.record_protocol_finding(cfg, data, post_finding, false) {
                violations.push(v);
            }
        }

        // 3. AutoClicker (runs even during pending_teleport!), deduplicating 1.8.9
        //    `Animation`-before-`UseEntity(Attack)` pairs within 35ms (`abs_diff <= 1` client tick)
        //    (symmetric with `record_swing_and_check`'s 1.9+ `Attack`-before-`Animation` dedup).
        let paired_with_recent_swing = data.swing_since_last_attack
            && data.last_swing_ms > 0
            && now_ms.saturating_sub(data.last_swing_ms) <= 35
            && data.click_history.back().is_some_and(|&(ct, ts)| {
                ct.abs_diff(data.client_tick_counter) <= 1 && ts == data.last_swing_ms
            });
        if !paired_with_recent_swing {
            let click_findings = checks_combat::record_click_and_check(
                data,
                now_ms,
                cfg.max_ping_for_strict_checks_ms,
            );
            for cf in click_findings {
                if let Some(v) = self.record_combat_finding(cfg, data, cf) {
                    violations.push(v);
                }
            }
        }

        // 4. Reach, FairReach (anti-Backtrack), & Hitbox (automatically skips when pending_teleport is active).
        let reach_findings = checks_combat::check_reach_and_hitbox_tx(
            data,
            Some(victim_entity_id),
            victim_aabbs,
            latest_aabb,
            blocks,
            attacker_world,
            now_ms,
        );
        let had_reach_finding = !reach_findings.is_empty();
        for rf in reach_findings {
            if let Some(v) = self.record_combat_finding(cfg, data, rf) {
                violations.push(v);
            }
        }

        // 5. KillAura suite (MultiAura + NoSwing run even during pending_teleport; FOV/Snap/Wall
        //    guard pending_teleport internally).
        let tx_ka_aabbs = if victim_aabbs.is_empty() {
            checks_combat::collect_tx_entity_aabbs(data, victim_entity_id, latest_aabb, now_ms)
                .map(|td| {
                    let prolonged_freeze = td.oldest_unconfirmed_age_ms >= 1_500
                        && data.tx_freeze_move_ticks >= 10;
                    if prolonged_freeze {
                        td.fair_aabbs.unwrap_or(td.normal_aabbs)
                    } else {
                        td.normal_aabbs
                    }
                })
        } else {
            None
        };
        let ka_victim_aabbs: &[Aabb] = tx_ka_aabbs.as_deref().unwrap_or(victim_aabbs);
        let eff_ping_ms = u64::from(effective_ping_u32(data, 150));
        let recent_place_grace = eff_ping_ms + 300;
        let recent_places_shard = self.recent_world_places.world_shard(attacker_world);
        let ka_findings = if let Some(shard) = recent_places_shard {
            let guard = shard.map.read();
            let pred = |pos: BlockPos| is_recent_place_in_world(&guard, pos, now_ms, recent_place_grace);
            checks_combat::check_killaura_attack(
                data,
                victim_entity_id,
                ka_victim_aabbs,
                latest_aabb,
                blocks,
                attacker_world,
                Some(&pred),
                now_ms,
                current_tick,
            )
        } else {
            checks_combat::check_killaura_attack(
                data,
                victim_entity_id,
                ka_victim_aabbs,
                latest_aabb,
                blocks,
                attacker_world,
                None,
                now_ms,
                current_tick,
            )
        };
        let had_ka_finding = !ka_findings.is_empty();
        for kf in ka_findings {
            let is_ka = kf.check == CheckType::KillAura;
            if let Some(v) = self.record_combat_finding(cfg, data, kf) {
                if is_ka {
                    data.last_killaura_vl_ms = now_ms;
                }
                violations.push(v);
            }
        }

        // Ensure KeepSprint tick tracker & next-tick 0.6x attack slowdown latch are updated ONLY
        // on remote player targets (`victim_uuid.is_some()` — NEVER on BedWars mobs like Iron Golem
        // or Silverfish!). Strict `must_attack_slow` requires `data.sprinting == true` at attack
        // packet time or a Knockback-enchanted weapon (never the 1-tick W-tap grace, which applies
        // ONLY to permissive `pending_attack_slowdown`).
        data.last_attack_client_tick = data.client_tick_counter;
        if victim_uuid.is_some() {
            if data.sprinting {
                data.pending_attack_slowdown = true;
                data.was_sprinting_on_attack = true;
            } else if data.last_sprinted_tick > 0
                && data.client_tick_counter.saturating_sub(data.last_sprinted_tick) <= 1
            {
                data.pending_attack_slowdown = true;
            }
            if data.sprinting || data.attack_kb_enchant_level > 0 {
                data.must_attack_slow = true;
            }
        }
        data.same_tick_attack_count = data.same_tick_attack_count.saturating_add(1);

        // Clean combat hit VL decay: NEVER allow rapid clicking to wipe out active rotation /
        // Silent-Aim KillAura VLs (`Aim-GCD`, `SilentSnapBack`, `SilentStrafe`, `Aim-Lock`).
        if data
            .pending_attack_fov
            .as_ref()
            .is_some_and(|p| now_ms.saturating_sub(p.attacked_at_ms) > 160)
        {
            data.pending_attack_fov = None;
        }
        let pending_tp = data.pending_teleport.is_some() && data.pending_teleport_ticks > 0;
        if !pending_tp {
            if !had_reach_finding {
                decay_check_vl(data, CheckType::Reach, 0.20);
            }
            let rotation_aim_quiet = now_ms.saturating_sub(data.last_killaura_vl_ms) >= 3_000
                && data.bad_gcd_buffer < 1.0
                && data.silent_strafe_buffer < 1.0
                && data.snap_back_buffer < 1.0
                && data.post_look_desync_buffer < 1.0
                && data.aim_lock_buffer < 2.0
                && data.aim_track_buffer < 1.0
                && data.aim_reversal_buffer < 1.0
                && data.aim_ml_ring.ml_aim_buffer < 1.0
                && data.autoblock_same_tick_buf < 1.0;
            if !had_ka_finding && data.pending_attack_fov.is_none() && rotation_aim_quiet {
                decay_check_vl(data, CheckType::KillAura, 0.05);
                decay_buf(&mut data.aim_track_buffer, 0.05);
                decay_buf(&mut data.aim_reversal_buffer, 0.05);
                decay_buf(&mut data.aim_ml_ring.ml_aim_buffer, 0.05);
                decay_buf(&mut data.autoblock_same_tick_buf, 0.05);
            }
        }

        violations
    }

    // -----------------------------------------------------------------------
    // 3. Digging & Block Placement Entrypoints (`checks_world` + `checks_protocol`)
    // -----------------------------------------------------------------------

    /// Evaluates digging packets (`PlayerDigging 0x07`) against `BadPackets`, `BedFucker`, and `FastBreak`.
    #[allow(clippy::too_many_arguments)]
    pub fn check_dig(
        &self,
        uuid: Uuid,
        world: &str,
        pos: BlockPos,
        status: u8,
        face: u8,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        self.check_dig_with_tool(
            uuid,
            world,
            pos,
            status,
            face,
            None,
            0,
            blocks,
            now_ms,
            current_tick,
        )
    }

    /// Extended digging evaluator using exact vanilla MC tool speed and Efficiency level
    /// (assuming `has_aqua_affinity = false`).
    #[allow(clippy::too_many_arguments)]
    pub fn check_dig_with_tool(
        &self,
        uuid: Uuid,
        world: &str,
        pos: BlockPos,
        status: u8,
        face: u8,
        held_item_id: Option<i16>,
        efficiency_level: u8,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        self.check_dig_with_tool_ext(
            uuid,
            world,
            pos,
            status,
            face,
            held_item_id,
            efficiency_level,
            false,
            blocks,
            now_ms,
            current_tick,
        )
    }

    /// Extended digging evaluator using exact vanilla MC tool speed, Efficiency level, and
    /// helmet Aqua Affinity status.
    #[allow(clippy::too_many_arguments)]
    pub fn check_dig_with_tool_ext(
        &self,
        uuid: Uuid,
        world: &str,
        pos: BlockPos,
        status: u8,
        face: u8,
        held_item_id: Option<i16>,
        efficiency_level: u8,
        has_aqua_affinity: bool,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        current_tick: u64,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        if cfg.is_world_disabled(world) || cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }
        let mut violations = Vec::new();
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        // 1. BadPackets validation (zero get_block calls).
        if let Some(bp_finding) =
            checks_protocol::check_dig_bad_packets(status, face, data.protocol_version)
        {
            if !data.exempt {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, bp_finding, false) {
                    violations.push(v);
                }
            }
            return violations;
        }

        if status > dig_status::FINISH
            || data.world.as_ref() != world
            || data.gamemode == GameMode::Spectator
        {
            return violations;
        }

        // 1b. PostPacket ordering validation for `PlayerDigging` (`status <= 2`, `< 1.20.5`).
        if !data.exempt && data.exempt_ticks == 0 {
            let proto = data.protocol_version;
            if let Some(post_finding) =
                checks_protocol::check_post_packet(&mut data, now_ms, proto, "PlayerDigging")
            {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, post_finding, false)
                {
                    violations.push(v);
                }
            }
        }

        // 2. Fast-path for CANCEL (1): strictly ZERO `blocks.get_block()` queries!
        if status == dig_status::CANCEL {
            if data.gamemode != GameMode::Creative && data.digging_target == Some(pos) {
                data.dig_airborne_ticks = 0;
                data.dig_total_ticks = 0;
                data.dig_accum_progress = 0.0;
            }
            if data.dig_start_defense_pos == Some(pos) {
                data.dig_start_defense_pos = None;
                data.dig_start_defense_los_clear = false;
                data.dig_start_defense_flagged = false;
            }
            let _ = checks_world::check_fastbreak_dig_ext(
                &mut data,
                world,
                pos,
                status,
                face,
                held_item_id,
                efficiency_level,
                has_aqua_affinity,
                blocks,
                now_ms,
                current_tick,
            );
            return violations;
        }

        if status == dig_status::START {
            data.dig_airborne_ticks = 0;
            data.dig_total_ticks = 0;
            data.dig_accum_progress = 0.0;
        }

        // 3. BedFucker MUST run BEFORE FastBreak on `block::BED` so START/FINISH bed LOS
        //    continuity reads `dig_start_bed_*` prior to FINISH dig-state cleanup.
        let target_state = blocks.get_block(world, pos);
        let mut bedfucker_triggered = false;
        if target_state.block_id() == block::BED {
            let recent_places_shard = self.recent_world_places.world_shard(world);
            let recent_breaks_shard = self.recent_world_breaks.world_shard(world);
            let places_guard = recent_places_shard.as_deref().map(|s| s.map.read());
            let breaks_guard = recent_breaks_shard.as_deref().map(|s| s.map.read());
            let bed_finding = checks_world::check_bedfucker(
                &mut data,
                world,
                pos,
                status,
                blocks,
                |p| places_guard.as_deref().and_then(|g| g.get(&p).copied()),
                |p| breaks_guard.as_deref().and_then(|g| g.get(&p).map(|&(_, ts, _)| ts)),
                now_ms,
            );
            drop(breaks_guard);
            drop(places_guard);
            if let Some(bf) = bed_finding {
                bedfucker_triggered = true;
                if !data.exempt && data.exempt_ticks == 0 {
                    if let Some(v) = self.record_world_finding(&cfg, &mut data, bf) {
                        violations.push(v);
                    }
                }
            } else if status == dig_status::START
                && data.pending_bed_break.is_none()
                && !data.exempt
                && data.exempt_ticks == 0
            {
                let pending_tp =
                    data.pending_teleport.is_some() && data.pending_teleport_ticks > 0;
                if !pending_tp {
                    decay_check_vl(&mut data, CheckType::BedFucker, 0.20);
                }
            }
        }

        // 3b. BedWars 1–2 block defense shell 3D occlusion check (scans nearby beds inside its
        //     single `RaycastWorldCache` and passes BOTH recent places AND recent breaks INCLUDING
        //     self-breaks so outer->inner layer mining stays 0 FP).
        let mut defense_occluded_triggered = false;
        if data.gamemode == GameMode::Survival
            && (status == dig_status::START || status == dig_status::FINISH)
            && checks_world::is_bedwars_defense_block(target_state.block_id())
        {
            let recent_places_shard = self.recent_world_places.world_shard(world);
            let recent_breaks_shard = self.recent_world_breaks.world_shard(world);
            let places_guard = recent_places_shard.as_deref().map(|s| s.map.read());
            let breaks_guard = recent_breaks_shard.as_deref().map(|s| s.map.read());
            let def_findings = checks_world::check_bed_defense_occlusion(
                &mut data,
                blocks,
                world,
                pos,
                status,
                face,
                now_ms,
                |p| places_guard.as_deref().and_then(|g| g.get(&p).copied()),
                |p| breaks_guard.as_deref().and_then(|g| g.get(&p).map(|&(_, ts, _)| ts)),
            );
            drop(breaks_guard);
            drop(places_guard);
            if !def_findings.is_empty() {
                defense_occluded_triggered = true;
                if !data.exempt && data.exempt_ticks == 0 {
                    for df in def_findings {
                        if let Some(v) = self.record_world_finding(&cfg, &mut data, df) {
                            violations.push(v);
                        }
                    }
                }
            }
        }

        // 4. Exact vanilla tick-based FastBreak & Nuker check.
        let fb_findings = checks_world::check_fastbreak_dig_ext(
            &mut data,
            world,
            pos,
            status,
            face,
            held_item_id,
            efficiency_level,
            has_aqua_affinity,
            blocks,
            now_ms,
            current_tick,
        );
        let had_fb_finding = !fb_findings.is_empty();
        for f in fb_findings {
            // Avoid double-reporting reach when BedFucker already flagged/cancelled the same bed.
            if bedfucker_triggered && target_state.block_id() == block::BED {
                continue;
            }
            if let Some(v) = self.record_world_finding(&cfg, &mut data, f) {
                violations.push(v);
            }
        }
        if !had_fb_finding
            && !bedfucker_triggered
            && !defense_occluded_triggered
            && status == dig_status::FINISH
            && !data.exempt
            && data.exempt_ticks == 0
        {
            let pending_tp = data.pending_teleport.is_some() && data.pending_teleport_ticks > 0;
            if !pending_tp {
                decay_check_vl(&mut data, CheckType::FastBreak, 0.20);
            }
        }

        violations
    }

    /// Evaluates block placements against `BadPackets` and `Scaffold`.
    pub fn check_block_place(
        &self,
        uuid: Uuid,
        world: &str,
        placed_pos: BlockPos,
        face: u8,
        blocks: &dyn BlockLookup,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.check_block_place_with_cursor(
            uuid, world, placed_pos, face, false, None, blocks, now_ms,
        )
    }

    /// Extended block placement check supporting `replacing_in_place`.
    #[allow(clippy::too_many_arguments)]
    pub fn check_block_place_ext(
        &self,
        uuid: Uuid,
        world: &str,
        placed_pos: BlockPos,
        face: u8,
        replacing_in_place: bool,
        blocks: &dyn BlockLookup,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.check_block_place_with_cursor(
            uuid,
            world,
            placed_pos,
            face,
            replacing_in_place,
            None,
            blocks,
            now_ms,
        )
    }

    /// Full block placement check validating face, cursor hit-vector, AirPlace, strict reach,
    /// and look-angle / face visibility via `checks_protocol` + `checks_world`.
    ///
    /// Automatically records clean placements into `recent_world_places` for backward-compatible
    /// unit tests; live server handlers should prefer [`Self::check_block_place_with_cursor_no_record`]
    /// (or [`Self::check_block_place_with_cursor_ext`] with `commit_recent_place = false`) and call
    /// [`Self::record_recent_block_places`] only after `BlockPlaceEvent` commits the block.
    #[allow(clippy::too_many_arguments)]
    pub fn check_block_place_with_cursor(
        &self,
        uuid: Uuid,
        world: &str,
        placed_pos: BlockPos,
        face: u8,
        replacing_in_place: bool,
        cursor: Option<(f32, f32, f32)>,
        blocks: &dyn BlockLookup,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.check_block_place_with_cursor_ext(
            uuid,
            world,
            placed_pos,
            face,
            replacing_in_place,
            cursor,
            blocks,
            now_ms,
            true,
        )
    }

    /// Variant of [`Self::check_block_place_with_cursor`] that does NOT record `placed_pos` into
    /// `recent_world_places`, preventing cancelled placements from poisoning Phase/NoFall/BedFucker
    /// exemptions before `BlockPlaceEvent` succeeds.
    #[allow(clippy::too_many_arguments)]
    pub fn check_block_place_with_cursor_no_record(
        &self,
        uuid: Uuid,
        world: &str,
        placed_pos: BlockPos,
        face: u8,
        replacing_in_place: bool,
        cursor: Option<(f32, f32, f32)>,
        blocks: &dyn BlockLookup,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.check_block_place_with_cursor_ext(
            uuid,
            world,
            placed_pos,
            face,
            replacing_in_place,
            cursor,
            blocks,
            now_ms,
            false,
        )
    }

    /// Full block placement evaluator with explicit `commit_recent_place` control.
    #[allow(clippy::too_many_arguments)]
    pub fn check_block_place_with_cursor_ext(
        &self,
        uuid: Uuid,
        world: &str,
        placed_pos: BlockPos,
        face: u8,
        replacing_in_place: bool,
        cursor: Option<(f32, f32, f32)>,
        blocks: &dyn BlockLookup,
        now_ms: u64,
        commit_recent_place: bool,
    ) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        if cfg.is_world_disabled(world) || cfg.is_world_disabled(&data.world) {
            return Vec::new();
        }
        let mut violations = Vec::new();
        self.bump_last_seen_now_ms(now_ms);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        checks_protocol::confirm_dup_posrot_use_item(&mut data, now_ms);

        // 1. Protocol face & cursor validation first.
        if let Some(bp_finding) =
            checks_protocol::check_place_face_and_cursor_bad_packets(face, cursor)
        {
            if !data.exempt {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, bp_finding, false) {
                    violations.push(v);
                }
            }
            return violations;
        }

        // 1b. Bridging pause-credit tightening, `< 1.17` PostPacket ordering, and RMB AutoClicker.
        if face <= 5 {
            let feet_y = data.location.y.floor() as i32;
            if placed_pos.y <= feet_y && data.timer_pause_burst_covered_ms == 0.0 {
                data.timer_pause_credit_ms = data
                    .timer_pause_credit_ms
                    .min(checks_protocol::TIMER_COMBAT_BRIDGE_MAX_PAUSE_CREDIT_MS);
            }
            if !data.exempt && data.exempt_ticks == 0 {
                let proto = data.protocol_version;
                if let Some(post_finding) = checks_protocol::check_post_packet(
                    &mut data,
                    now_ms,
                    proto,
                    "PlayerBlockPlacement",
                ) {
                    if let Some(v) =
                        self.record_protocol_finding(&cfg, &mut data, post_finding, false)
                    {
                        violations.push(v);
                    }
                }
                if !matches!(data.gamemode, GameMode::Creative | GameMode::Spectator) {
                    let rmb_findings = checks_combat::check_rmb_autoclicker(&mut data, now_ms);
                    for rf in rmb_findings {
                        if let Some(v) = self.record_combat_finding(&cfg, &mut data, rf) {
                            violations.push(v);
                        }
                    }
                }
            }
        }

        // 2. Scaffold & InvalidPlace world check.
        let recent_breaks_shard = self.recent_world_breaks.world_shard(world);
        let finding = if let Some(shard) = recent_breaks_shard {
            let guard = shard.map.read();
            checks_world::check_scaffold_place(
                &mut data,
                world,
                placed_pos,
                face,
                replacing_in_place,
                cursor,
                blocks,
                |pos| {
                    let &(prev_state, ts, breaker) = guard.get(&pos)?;
                    if is_placeable_against(blocks, prev_state) {
                        Some((ts, breaker))
                    } else {
                        None
                    }
                },
                false,
                now_ms,
            )
        } else {
            checks_world::check_scaffold_place(
                &mut data,
                world,
                placed_pos,
                face,
                replacing_in_place,
                cursor,
                blocks,
                |_| None,
                false,
                now_ms,
            )
        };

        if let Some(wf) = finding {
            if let Some(v) = self.record_world_finding(&cfg, &mut data, wf) {
                violations.push(v);
            }
        } else if face != 255 {
            if commit_recent_place {
                self.record_recent_block_places_at(world, &[placed_pos], now_ms);
            }
            if data.pending_scaffold_places.is_empty() && data.pending_scaffold_place.is_none() {
                decay_check_vl(&mut data, CheckType::Scaffold, 0.25);
            }
        }

        violations
    }

    // -----------------------------------------------------------------------
    // 4. Held Slot Entrypoint (`checks_protocol`)
    // -----------------------------------------------------------------------

    /// Evaluates hotbar slot selection (`HeldItemChange 0x09`) against `BadPackets`
    /// (`InvalidSlot`, `DuplicateSlot`, `PostPacket`) and resets active digging on slot switch.
    pub fn check_held_slot(&self, uuid: Uuid, slot: i16) -> Vec<CheckViolation> {
        if !self.is_enabled() {
            return Vec::new();
        }
        let cfg = self.compiled_config();
        if !cfg.enabled {
            return Vec::new();
        }
        let Some(player) = self.player_mutex(uuid) else {
            return Vec::new();
        };
        let mut data = player.lock();
        self.catch_up_decay(&cfg, &mut data);
        let is_valid_slot = (0..=8).contains(&slot);
        if cfg.is_world_disabled(&data.world) {
            if is_valid_slot {
                if data.last_held_slot != Some(slot) {
                    clear_dig_state(&mut data);
                }
                data.last_held_slot = Some(slot);
            }
            return Vec::new();
        }
        let prev_slot = data.last_held_slot;
        let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());

        let mut violations = Vec::new();
        if let Some(finding) = checks_protocol::check_held_slot_bad_packets(&mut data, slot) {
            let should_flag = if is_valid_slot {
                !data.exempt && data.exempt_ticks == 0
            } else {
                !data.exempt
            };
            if should_flag {
                if let Some(v) = self.record_protocol_finding(&cfg, &mut data, finding, false) {
                    violations.push(v);
                }
            }
            if !is_valid_slot {
                return violations;
            }
        }

        // Switching to a different valid hotbar slot resets active vanilla digging progress.
        if is_valid_slot && prev_slot != Some(slot) {
            clear_dig_state(&mut data);
        }

        if !data.exempt && data.exempt_ticks == 0 {
            let proto = data.protocol_version;
            if let Some(post_finding) = checks_protocol::check_post_packet(
                &mut data,
                now_ms,
                proto,
                "HeldItemChange",
            ) {
                if let Some(v) =
                    self.record_protocol_finding(&cfg, &mut data, post_finding, false)
                {
                    violations.push(v);
                }
            }
        }

        violations
    }

    /// Clears cached client `last_held_slot` after a server-initiated `HeldItemChange` or
    /// `Respawn` packet so the player switching back to their prior hotbar slot never false-flags
    /// `DuplicateSlot`.
    pub fn on_server_held_slot_change(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            player.lock().last_held_slot = None;
        }
    }

    // -----------------------------------------------------------------------
    // Violation Recording & Escalation Helpers
    // -----------------------------------------------------------------------

    fn record_protocol_finding(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        finding: ProtocolFinding,
        is_movement_check: bool,
    ) -> Option<CheckViolation> {
        let detail = finding.localized_detail(self.language()).to_string();
        self.record_violation(
            cfg,
            data,
            finding.check,
            finding.vl,
            is_movement_check,
            finding.force_cancel,
            detail,
        )
    }

    fn record_combat_finding(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        finding: CombatFinding,
    ) -> Option<CheckViolation> {
        let detail = if self.is_en() {
            finding.detail_en
        } else {
            finding.detail_zh
        };
        self.record_violation(
            cfg,
            data,
            finding.check,
            finding.vl,
            false,
            finding.force_cancel,
            detail,
        )
    }

    /// Records a combat/rotation finding emitted during movement evaluation (`analyze_rotation_packet`,
    /// `resolve_pending_attack_look`). Keeps `Kick`/`Ban` active immediately while preventing
    /// sub-kick `Cancel` actions from triggering `rollback_player_movement` into a 10-tick
    /// `pending_teleport` stall.
    fn record_combat_finding_from_movement(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        finding: CombatFinding,
        now_ms: u64,
    ) -> Option<CheckViolation> {
        let check = finding.check;
        let mut v = self.record_combat_finding(cfg, data, finding)?;
        if check == CheckType::KillAura {
            data.last_killaura_vl_ms = now_ms;
            if matches!(v.action, ViolationAction::Cancel) {
                let ka_suppress_vl = cfg.check(CheckType::KillAura).setback_vl.max(6.0);
                if v.vl >= ka_suppress_vl {
                    data.killaura_suppress_until_ms = now_ms.saturating_add(1_500);
                }
                v.cancelled = false;
                v.action = ViolationAction::Alert;
            }
        } else if check == CheckType::Scaffold && matches!(v.action, ViolationAction::Cancel) {
            v.cancelled = false;
            v.action = ViolationAction::Alert;
        }
        Some(v)
    }

    fn record_world_finding(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        finding: WorldFinding,
    ) -> Option<CheckViolation> {
        let detail = if self.is_en() {
            finding.detail_en
        } else {
            finding.detail_zh
        };
        self.record_violation(
            cfg,
            data,
            finding.check,
            finding.vl,
            false,
            finding.force_cancel,
            detail,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn record_violation(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        check: CheckType,
        added_vl: f64,
        is_movement_check: bool,
        force_cancel: bool,
        detail: String,
    ) -> Option<CheckViolation> {
        let check_cfg = cfg.check(check);
        if !check_cfg.enabled {
            return None;
        }

        let vl_slot = &mut data.vl_map[check.index()];
        let effective_added_vl = added_vl.max(0.0);
        *vl_slot += effective_added_vl;
        let new_vl = *vl_slot;

        let safe_ground = data.last_safe_ground;
        let punish = check_cfg.punish_action;
        let is_movement_family = matches!(
            check,
            CheckType::Fly
                | CheckType::Speed
                | CheckType::NoFall
                | CheckType::Phase
                | CheckType::Timer
                | CheckType::Step
        );

        let (mut action, mut cancelled, setback_to) = if added_vl <= 0.0 && force_cancel {
            // Silent cancel (e.g., FairReach hit #1 or BedFucker FINISH after START VL):
            // NEVER escalate to Kick/Ban even if prior accumulated VL >= max_vl!
            (ViolationAction::Cancel, true, None)
        } else if new_vl >= check_cfg.max_vl {
            let lang = self.language();
            match punish {
                PunishAction::Ban if cfg.auto_kick_enabled => (
                    ViolationAction::Ban(generic_ban_message(lang).to_string()),
                    true,
                    if is_movement_check {
                        Some(safe_ground)
                    } else {
                        None
                    },
                ),
                PunishAction::Ban => {
                    if is_movement_check {
                        (ViolationAction::Setback(safe_ground), true, Some(safe_ground))
                    } else {
                        (ViolationAction::Cancel, true, None)
                    }
                }
                PunishAction::Kick if cfg.auto_kick_enabled => (
                    ViolationAction::Kick(generic_kick_message(lang).to_string()),
                    true,
                    if is_movement_check {
                        Some(safe_ground)
                    } else {
                        None
                    },
                ),
                PunishAction::Kick => {
                    if is_movement_check {
                        (ViolationAction::Setback(safe_ground), true, Some(safe_ground))
                    } else {
                        (ViolationAction::Cancel, true, None)
                    }
                }
                PunishAction::Setback => {
                    if is_movement_check {
                        (ViolationAction::Setback(safe_ground), true, Some(safe_ground))
                    } else if is_movement_family {
                        (ViolationAction::Alert, false, None)
                    } else {
                        (ViolationAction::Cancel, true, None)
                    }
                }
                PunishAction::Cancel => (ViolationAction::Cancel, true, None),
                PunishAction::Alert => (ViolationAction::Alert, false, None),
            }
        } else if new_vl >= check_cfg.setback_vl {
            if matches!(
                punish,
                PunishAction::Setback | PunishAction::Kick | PunishAction::Ban
            ) && is_movement_check
            {
                (ViolationAction::Setback(safe_ground), true, Some(safe_ground))
            } else if punish == PunishAction::Setback && is_movement_family {
                (ViolationAction::Alert, false, None)
            } else if matches!(
                punish,
                PunishAction::Cancel
                    | PunishAction::Setback
                    | PunishAction::Kick
                    | PunishAction::Ban
            ) {
                (ViolationAction::Cancel, true, None)
            } else {
                (ViolationAction::Alert, false, None)
            }
        } else {
            (ViolationAction::Alert, false, None)
        };

        if force_cancel {
            cancelled = true;
            if matches!(action, ViolationAction::Alert) {
                action = ViolationAction::Cancel;
            }
        }

        tracing::debug!(
            player = %data.name,
            uuid = %data.uuid,
            check = check.display_name(),
            vl = new_vl,
            max_vl = check_cfg.max_vl,
            detail = %detail,
            "anticheat violation"
        );

        Some(CheckViolation {
            player_uuid: data.uuid,
            player_name: data.name.clone(),
            check,
            vl: new_vl,
            added_vl: effective_added_vl,
            max_vl: check_cfg.max_vl,
            detail,
            action,
            cancelled,
            setback_to,
        })
    }
}

// ---------------------------------------------------------------------------
// Internal Orchestration Helpers
// ---------------------------------------------------------------------------

#[inline]
fn tx_stall_threshold_ms(data: &PlayerCheckData) -> u64 {
    let eff_rtt = data.tx_tracker.effective_rtt_ms(data.ping_ms);
    (u64::from(eff_rtt).saturating_mul(2).saturating_add(250)).max(450)
}

#[inline]
fn record_outbound_tx_locked(data: &mut PlayerCheckData, tx_id: i32, event: TxEvent, now_ms: u64) {
    match &event {
        TxEvent::HeldSlot(_) => {
            data.pending_server_slot_change = true;
        }
        TxEvent::Abilities {
            allow_flying: false,
            ..
        } => {
            data.flight_revoke_tx_pending = true;
            data.flight_revoke_grace_ticks = data.flight_revoke_grace_ticks.max(60);
        }
        TxEvent::EntityPosBatch(updates) => {
            for u in updates {
                let target = (
                    f64::from(u.fx) / 32.0,
                    f64::from(u.fy) / 32.0,
                    f64::from(u.fz) / 32.0,
                );
                if let Some(ent) = data
                    .tracked_entities
                    .iter_mut()
                    .find(|e| e.entity_id == u.entity_id)
                {
                    while ent.in_flight.len() >= MAX_ENTITY_IN_FLIGHT_UPDATES {
                        ent.in_flight.pop_front();
                    }
                    ent.in_flight
                        .push_back((tx_id, target, now_ms, u.is_teleport));
                    ent.last_updated_ms = now_ms;
                } else {
                    if data.tracked_entities.len() >= MAX_TRACKED_COMBAT_ENTITIES {
                        if let Some((oldest_idx, _)) = data
                            .tracked_entities
                            .iter()
                            .enumerate()
                            .min_by_key(|(_, e)| e.last_updated_ms)
                        {
                            data.tracked_entities.swap_remove(oldest_idx);
                        }
                    }
                    let mut ent =
                        TrackedCombatEntity::new(u.entity_id, target, now_ms, u.is_teleport);
                    ent.in_flight
                        .push_back((tx_id, target, now_ms, u.is_teleport));
                    data.tracked_entities.push(ent);
                }
            }
        }
        TxEvent::ClearTrackedEntities => {
            data.tracked_entities.clear();
        }
        _ => {}
    }
    data.tx_tracker.record_sent(tx_id, now_ms, event);
}

#[inline]
fn advance_potion_with_downgrade(
    amp: &mut u8,
    ticks: &mut u32,
    pending: &mut Option<(u8, u32)>,
    mut rem: u32,
) {
    while rem > 0 && *ticks > 0 && *ticks != u32::MAX {
        if rem < *ticks {
            *ticks -= rem;
            break;
        }
        rem -= *ticks;
        *ticks = 0;
        if let Some((next_amp, next_ticks)) = pending.take() {
            if next_amp > 0 && next_ticks > 0 {
                *amp = next_amp;
                *ticks = next_ticks;
            } else {
                *amp = 0;
            }
        } else {
            *amp = 0;
        }
    }
}

#[inline]
fn decay_buf(buf: &mut f64, amount: f64) {
    if *buf > 0.0 {
        *buf = (*buf - amount).max(0.0);
    }
}

#[inline]
fn decay_check_vl(data: &mut PlayerCheckData, check: CheckType, amount: f64) {
    let slot = &mut data.vl_map[check.index()];
    if *slot > 0.0 {
        *slot = (*slot - amount).max(0.0);
    }
}

#[inline]
fn effective_ping_u32(data: &PlayerCheckData, fallback_ms: u32) -> u32 {
    if data.tx_tracker.is_active() {
        data.tx_tracker.effective_rtt_ms(data.ping_ms)
    } else if data.has_ping_sample {
        data.ping_ms.min(MAX_COMPENSATED_PING_U32)
    } else {
        fallback_ms
    }
}

#[inline]
fn effective_rtt_ticks(data: &PlayerCheckData) -> u32 {
    if data.tx_tracker.is_active() {
        data.tx_tracker
            .effective_rtt_ms(data.ping_ms)
            .div_ceil(50)
    } else if data.has_ping_sample {
        data.ping_ms.min(MAX_COMPENSATED_PING_U32).div_ceil(50)
    } else {
        6
    }
}

#[inline]
fn pose_height_for_player(data: &PlayerCheckData) -> f64 {
    if data.sneaking {
        if data.protocol_version >= 477 {
            1.5
        } else if data.protocol_version >= 107 {
            1.65
        } else {
            PLAYER_HEIGHT
        }
    } else {
        PLAYER_HEIGHT
    }
}

#[inline]
fn eye_height_for_pose(pose_height: f64, sneaking: bool, protocol: i32) -> f64 {
    if pose_height <= 0.65 {
        0.40
    } else if sneaking {
        if protocol >= 477 {
            1.27
        } else {
            1.54
        }
    } else if pose_height <= 1.55 {
        1.27
    } else {
        1.62
    }
}

/// Fast O(1) L1 cache check testing whether any non-air/non-liquid block (or tall fence/wall below
/// `query.min_y`) overlaps `query`, skipping the 4.6 KB `BoxList` zero-init on open ground/water.
#[inline]
fn has_potential_body_obstacle(cache: &LocalWorldCache, query: Aabb) -> bool {
    let bx0 = query.min_x.floor() as i32;
    let bx1 = query.max_x.floor() as i32;
    let by0 = query.min_y.floor() as i32;
    let by1 = query.max_y.floor() as i32;
    let bz0 = query.min_z.floor() as i32;
    let bz1 = query.max_z.floor() as i32;
    for by in by0..=by1 {
        for bz in bz0..=bz1 {
            for bx in bx0..=bx1 {
                let id = cache.get_or_air(BlockPos::new(bx, by, bz)).block_id();
                if !matches!(
                    id,
                    block::AIR
                        | block::WATER
                        | block::FLOWING_WATER
                        | block::LAVA
                        | block::FLOWING_LAVA
                ) {
                    return true;
                }
            }
        }
    }
    if query.min_y < (by0 as f64) + 0.5 {
        let below_y = by0.saturating_sub(1);
        for bz in bz0..=bz1 {
            for bx in bx0..=bx1 {
                let state = cache.get_or_air(BlockPos::new(bx, below_y, bz));
                if crate::blocks::is_tall_fence_like(state) {
                    return true;
                }
            }
        }
    }
    false
}

/// Resolves MC 1.13+ sprint-swim (`0.6`) and MC 1.14+ auto-crouch (`1.5`) / crawl (`0.6`)
/// pose height directly from L1 `cache` with zero extra `BlockLookup` calls.
fn effective_pose_height_in_cache(
    data: &PlayerCheckData,
    loc: &Location,
    cache: &LocalWorldCache,
) -> f64 {
    let base = pose_height_for_player(data);
    let proto = data.protocol_version;
    if proto < 393 {
        return base;
    }
    let feet_pos = BlockPos::new(
        loc.x.floor() as i32,
        loc.y.floor() as i32,
        loc.z.floor() as i32,
    );
    let in_water_at_feet = matches!(
        cache.get_or_air(feet_pos).block_id(),
        block::WATER | block::FLOWING_WATER
    );
    // 1.13+ open-water sprint-swimming uses 0.6-tall swimming pose immediately.
    if in_water_at_feet && data.sprinting {
        return 0.6;
    }
    if !in_water_at_feet && proto < 477 {
        return base;
    }
    // Deflate horizontally by `1e-4` so touching an adjacent wall or ladder within 1 ULP
    // never falsely triggers crawl (`0.6`) or auto-crouch (`1.5`) pose.
    let stand_body = Aabb::new(
        loc.x - 0.30 + 1e-4,
        loc.y + 0.65,
        loc.z - 0.30 + 1e-4,
        loc.x + 0.30 - 1e-4,
        loc.y + 1.78,
        loc.z + 0.30 - 1e-4,
    );
    // Fast-path: check cached head/body cells (`2..=8` cells) before zero-initializing 4.6 KB `BoxList`.
    if !has_potential_body_obstacle(cache, stand_body) {
        return base;
    }
    // Check the full standing body clearance `[0.65, 1.78]` (not only `[1.48, 1.78]`) so a single
    // closed top-half trapdoor (`[0.8125, 1.0]`) with air above it still triggers crawl pose (0.6).
    let mut boxes = BoxList::new();
    collect_collision_boxes(cache, stand_body, proto, &mut boxes);
    if boxes.as_slice().iter().any(|b| b.intersects(&stand_body)) {
        // 1.13+ swimming in a 1-block water tunnel uses 0.6-tall swimming pose.
        if in_water_at_feet {
            return 0.6;
        }
        // 1.14+ forced auto-crouch (1.5) / crawl (0.6) under low ceilings even when sneaking == false.
        let mid_crouch = Aabb::new(
            loc.x - 0.30 + 1e-4,
            loc.y + 0.65,
            loc.z - 0.30 + 1e-4,
            loc.x + 0.30 - 1e-4,
            loc.y + 1.45,
            loc.z + 0.30 - 1e-4,
        );
        if boxes.as_slice().iter().any(|b| b.intersects(&mid_crouch)) {
            return 0.6;
        }
        return base.min(1.5);
    }
    base
}

#[inline]
fn clear_dig_state(data: &mut PlayerCheckData) {
    data.digging_start_ms = None;
    data.digging_target = None;
    data.digging_block_id = None;
    data.dig_start_client_tick = None;
    data.haste_at_dig_start = 0;
    data.mining_fatigue_at_dig_start = 0;
    data.dig_saw_airborne = false;
    data.dig_saw_water = false;
    data.dig_airborne_ticks = 0;
    data.dig_total_ticks = 0;
    data.dig_accum_progress = 0.0;
    data.dig_start_bed_pos = None;
    data.dig_start_bed_los_clear = false;
    data.dig_start_bed_flagged = false;
    data.dig_start_defense_pos = None;
    data.dig_start_defense_los_clear = false;
    data.dig_start_defense_flagged = false;
    data.pending_bed_break = None;
}

fn reset_prediction_kinematics(data: &mut PlayerCheckData, on_ground: bool) {
    data.velocity = (0.0, 0.0, 0.0);
    data.predicted_vy = 0.0;
    data.prev_horiz_speed = 0.0;
    data.air_ticks = 0;
    data.fly_buffer = 0.0;
    data.speed_buffer = 0.0;
    data.nofall_buffer = 0.0;
    data.step_up_accum = 0.0;
    data.step_up_ticks = 0;
    data.skipped_apex_dy = 0.0;
    data.skipped_apex_ticks = 0;
    data.prev_was_high_speed_graze = false;
    data.pred_vx = 0.0;
    data.pred_vy = 0.0;
    data.pred_vz = 0.0;
    data.pred_initialized = false;
    data.pred_was_on_ground = on_ground;
    data.pred_collided_ground = on_ground;
    data.pred_collided_horizontally = false;
    data.pred_was_in_water = false;
    data.pred_was_in_lava = false;
    data.pred_was_in_web = false;
    data.pred_was_in_ladder = false;
    data.pred_was_on_ice = false;
    data.prev_ceiling = false;
    data.pred_uncertainty_003 = false;
    data.prev_packet_had_no_position = false;
    data.prev_tick_unloaded_chunk = false;
    data.prev_tick_unloaded_vy = 0.0;
    data.last_pre_col_vy = 0.0;
    data.pending_attack_slowdown = false;
    data.was_sprinting_on_attack = false;
    data.must_attack_slow = false;
    data.pred_sneak_clamped = false;
    data.pred_horiz_offset_buffer = 0.0;
    data.pred_vert_offset_buffer = 0.0;
    data.air_strafe_buffer = 0.0;
    data.ground_spoof_buffer = 0.0;
    data.omni_sprint_buffer = 0.0;
    data.noslow_buffer = 0.0;
    data.keepsprint_buffer = 0.0;
}

#[inline]
fn potion_remove_tail_ticks(data: &PlayerCheckData) -> (u32, u32) {
    if data.has_ping_sample || data.tx_tracker.is_active() {
        let ping_ticks = effective_rtt_ticks(data);
        (
            ping_ticks.saturating_add(5).clamp(5, 24),
            ping_ticks.saturating_add(7).clamp(7, 24),
        )
    } else {
        (8, 10)
    }
}

fn apply_potion_to_player(
    data: &mut PlayerCheckData,
    effect_id: i8,
    amplifier: i8,
    duration_ticks: i32,
    now_ms: u64,
    tx_confirmed: bool,
) {
    let raw_ticks = if duration_ticks <= 0 {
        0
    } else {
        duration_ticks as u32
    };
    let amp = if raw_ticks > 0 {
        (amplifier.max(0) as u8).saturating_add(1)
    } else {
        0
    };
    let rtt_tail_ticks = if tx_confirmed {
        2
    } else if data.has_ping_sample || data.tx_tracker.is_active() {
        (effective_rtt_ticks(data) + 6).clamp(6, 24)
    } else {
        6
    };
    let buff_ticks = if raw_ticks > 0 {
        raw_ticks.saturating_add(rtt_tail_ticks)
    } else {
        0
    };
    let debuff_ready_ms = if tx_confirmed {
        now_ms
    } else {
        let debuff_ping_ms = if data.has_ping_sample {
            u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
        } else {
            150
        };
        now_ms.saturating_add(debuff_ping_ms + 100)
    };
    let (base_tail_ticks, fly_tail_ticks) = potion_remove_tail_ticks(data);
    let dual_state_window = if tx_confirmed {
        2u64
    } else {
        u64::from(effective_rtt_ticks(data)).saturating_add(6)
    };

    match effect_id {
        1 => {
            let prev_amp = data.speed_amplifier;
            if raw_ticks == 0 && data.speed_ticks > 0 {
                data.speed_amp_prev = prev_amp;
                data.speed_transition_until_tick =
                    data.client_tick_counter.saturating_add(dual_state_window);
                data.speed_ticks = data.speed_ticks.min(rtt_tail_ticks);
                data.pending_speed_downgrade = None;
            } else if !tx_confirmed && amp > 0 && amp < data.speed_amplifier && data.speed_ticks > 0
            {
                data.speed_amp_prev = amp;
                data.speed_transition_until_tick =
                    data.client_tick_counter.saturating_add(dual_state_window);
                let tail = data.speed_ticks.min(base_tail_ticks);
                data.speed_ticks = tail;
                data.pending_speed_downgrade = Some((amp, buff_ticks.saturating_sub(tail)));
            } else {
                if amp != prev_amp {
                    data.speed_amp_prev = prev_amp;
                    data.speed_transition_until_tick =
                        data.client_tick_counter.saturating_add(dual_state_window);
                } else if tx_confirmed {
                    let tight = data.client_tick_counter.saturating_add(2);
                    if data.speed_transition_until_tick > tight {
                        data.speed_transition_until_tick = tight;
                    }
                }
                data.speed_amplifier = amp;
                data.speed_ticks = buff_ticks;
                data.pending_speed_downgrade = None;
            }
        }
        2 => {
            let prev_amp = data.slowness_amplifier;
            if amp != prev_amp {
                data.slowness_amp_prev = prev_amp;
                data.slowness_transition_until_tick =
                    data.client_tick_counter.saturating_add(dual_state_window);
            } else if tx_confirmed {
                let tight = data.client_tick_counter.saturating_add(2);
                if data.slowness_transition_until_tick > tight {
                    data.slowness_transition_until_tick = tight;
                }
            }
            data.slowness_amplifier = amp;
            data.slowness_ticks = raw_ticks;
            data.slowness_active_after_ms = if amp > 0 { debuff_ready_ms } else { 0 };
        }
        3 => {
            if raw_ticks == 0 && data.haste_ticks > 0 {
                data.haste_ticks = data.haste_ticks.min(rtt_tail_ticks);
                data.pending_haste_downgrade = None;
            } else if !tx_confirmed && amp > 0 && amp < data.haste_amplifier && data.haste_ticks > 0
            {
                let tail = data.haste_ticks.min(base_tail_ticks);
                data.haste_ticks = tail;
                data.pending_haste_downgrade = Some((amp, buff_ticks.saturating_sub(tail)));
            } else {
                data.haste_amplifier = amp;
                data.haste_ticks = buff_ticks;
                data.pending_haste_downgrade = None;
            }
        }
        4 => {
            data.mining_fatigue_amplifier = amp;
            data.fatigue_ticks = raw_ticks;
            data.mining_fatigue_active_after_ms = if amp > 0 { debuff_ready_ms } else { 0 };
        }
        8 => {
            if raw_ticks == 0 && data.jump_ticks > 0 {
                data.jump_ticks = data.jump_ticks.min(rtt_tail_ticks);
                data.pending_jump_downgrade = None;
            } else if !tx_confirmed && amp > 0 && amp < data.jump_amplifier && data.jump_ticks > 0 {
                let tail = data.jump_ticks.min(fly_tail_ticks);
                data.jump_ticks = tail;
                data.pending_jump_downgrade = Some((amp, buff_ticks.saturating_sub(tail)));
            } else {
                data.jump_amplifier = amp;
                data.jump_ticks = buff_ticks;
                data.pending_jump_downgrade = None;
            }
        }
        25 => {
            if raw_ticks == 0 && data.levitation_ticks > 0 {
                data.levitation_ticks = data.levitation_ticks.min(rtt_tail_ticks);
            } else {
                data.levitation_amplifier = amp;
                data.levitation_ticks = buff_ticks;
            }
        }
        28 => {
            if raw_ticks == 0 && data.slow_falling_ticks > 0 {
                data.slow_falling_ticks = data.slow_falling_ticks.min(rtt_tail_ticks);
            } else {
                data.slow_falling_amplifier = amp;
                data.slow_falling_ticks = buff_ticks;
            }
        }
        _ => {}
    }
}

fn remove_potion_from_player(data: &mut PlayerCheckData, effect_id: i8, tx_confirmed: bool) {
    let (base_tail_ticks, fly_tail_ticks) = potion_remove_tail_ticks(data);
    let dual_state_window = if tx_confirmed {
        2u64
    } else {
        u64::from(effective_rtt_ticks(data)).saturating_add(6)
    };
    match effect_id {
        1 => {
            data.pending_speed_downgrade = None;
            if data.speed_amplifier > 0 {
                data.speed_amp_prev = data.speed_amplifier;
                data.speed_transition_until_tick =
                    data.client_tick_counter.saturating_add(dual_state_window);
            }
            if !tx_confirmed && data.speed_ticks > 0 {
                data.speed_ticks = data.speed_ticks.min(base_tail_ticks);
            } else {
                data.speed_amplifier = 0;
                data.speed_ticks = 0;
            }
        }
        2 => {
            if data.slowness_amplifier > 0 {
                data.slowness_amp_prev = data.slowness_amplifier;
                data.slowness_transition_until_tick =
                    data.client_tick_counter.saturating_add(dual_state_window);
            }
            data.slowness_amplifier = 0;
            data.slowness_ticks = 0;
            data.slowness_active_after_ms = 0;
        }
        3 => {
            data.pending_haste_downgrade = None;
            if !tx_confirmed && data.haste_ticks > 0 {
                data.haste_ticks = data.haste_ticks.min(base_tail_ticks);
            } else {
                data.haste_amplifier = 0;
                data.haste_ticks = 0;
            }
        }
        4 => {
            data.mining_fatigue_amplifier = 0;
            data.fatigue_ticks = 0;
            data.mining_fatigue_active_after_ms = 0;
        }
        8 => {
            data.pending_jump_downgrade = None;
            if !tx_confirmed && data.jump_ticks > 0 {
                data.jump_ticks = data.jump_ticks.min(fly_tail_ticks);
            } else {
                data.jump_amplifier = 0;
                data.jump_ticks = 0;
            }
        }
        25 => {
            if !tx_confirmed && data.levitation_ticks > 0 {
                data.levitation_ticks = data.levitation_ticks.min(fly_tail_ticks);
            } else {
                data.levitation_amplifier = 0;
                data.levitation_ticks = 0;
            }
        }
        28 => {
            if !tx_confirmed && data.slow_falling_ticks > 0 {
                data.slow_falling_ticks = data.slow_falling_ticks.min(fly_tail_ticks);
            } else {
                data.slow_falling_amplifier = 0;
                data.slow_falling_ticks = 0;
            }
        }
        _ => {}
    }
}

#[inline]
fn is_recent_place_in_world(
    world_map: &HashMap<BlockPos, u64>,
    pos: BlockPos,
    now_ms: u64,
    grace_ms: u64,
) -> bool {
    world_map.get(&pos).is_some_and(|&ts| {
        if now_ms >= ts {
            now_ms - ts <= grace_ms
        } else {
            ts - now_ms <= 100
        }
    })
}

#[inline]
fn kb_decay_ticks(expected_horiz: f64) -> u32 {
    if expected_horiz <= 0.35 {
        10
    } else {
        ((0.35 / expected_horiz).ln() / 0.91_f64.ln())
            .ceil()
            .clamp(10.0, 28.0) as u32
    }
}

/// Credits any `>= TIMER_PAUSE_GAP_MS` stall/world-load gap spanning a teleport or stale in-flight
/// packet before updating `last_move_packet_ms`, so coalesced post-teleport ticks arriving right
/// behind `ConfirmTeleportation` never lose their earned pause credit.
#[inline]
fn credit_teleport_stall_gap(data: &mut PlayerCheckData, now_ms: u64) {
    if now_ms > data.timer_pause_credit_expires_ms {
        data.timer_pause_credit_ms = 0.0;
        data.timer_pause_credit_expires_ms = 0;
    }
    if let Some(prev_ms) = data.last_move_packet_ms {
        let gap = now_ms.saturating_sub(prev_ms);
        if gap >= checks_protocol::TIMER_PAUSE_GAP_MS {
            let credit = ((gap - 50) as f64).min(checks_protocol::TIMER_MAX_PAUSE_CREDIT_MS);
            data.timer_pause_credit_ms = (data.timer_pause_credit_ms + credit)
                .min(checks_protocol::TIMER_MAX_PAUSE_CREDIT_MS);
            data.timer_pause_credit_expires_ms =
                now_ms.saturating_add(checks_protocol::TIMER_PAUSE_CREDIT_TTL_MS);
        }
    }
}

/// Synchronizes Timer/Blink timestamps and pause credit cleanly upon teleport confirmation or
/// timeout resync.
#[inline]
fn sync_timer_on_teleport_confirm(data: &mut PlayerCheckData, now_ms: u64) {
    credit_teleport_stall_gap(data, now_ms);
    data.timer_balance_ms = data
        .timer_balance_ms
        .min(checks_protocol::TIMER_INITIAL_BALANCE_MS);
    data.blink_burst_buffer = 0.0;
    data.timer_pause_burst_covered_ms = 0.0;
    data.timer_uncredited_burst_ms = 0.0;
    data.move_tick_timestamps_ms.clear();
    data.move_tick_timestamps_ms.push_back(now_ms);
    data.last_move_packet_ms = Some(now_ms);
}

/// Clears stale pending/confirmed knockbacks during `movement_exempt_ticks` /
/// `plugin_movement_exempt_ticks`, recording drained unconfirmed KBs in `recently_consumed_kbs` so
/// a late `TransactionPong` cannot re-enqueue pre-teleport knockback after landing.
#[inline]
fn clear_stale_kbs_for_movement_exempt(data: &mut PlayerCheckData, now_ms: u64) {
    for kb in data.pending_knockbacks.drain(..) {
        data.recently_consumed_kbs
            .retain(|&(_, _, _, ts)| now_ms.saturating_sub(ts) <= 4_000);
        while data.recently_consumed_kbs.len() >= 8 {
            data.recently_consumed_kbs.pop_front();
        }
        data.recently_consumed_kbs
            .push_back((kb.vx, kb.vy, kb.vz, now_ms));
    }
    data.confirmed_kbs.clear();
    data.recently_expired_kbs.clear();
    data.pending_vertical_kbs.clear();
}

/// Tight ground-support probe (`±0.02` vertical tolerance) used on teleport confirm so a player
/// landing flush on a solid floor whose client confirmation packet reports `on_ground == false`
/// gets `pred_was_on_ground = true` without falsely grounding players suspended mid-air.
fn has_tight_cached_ground_support(cache: &LocalWorldCache, loc: &Location, protocol: i32) -> bool {
    let player_box = Aabb::from_player_location(loc);
    let query = Aabb::new(
        player_box.min_x,
        player_box.min_y - 0.02,
        player_box.min_z,
        player_box.max_x,
        player_box.min_y + 0.02,
        player_box.max_z,
    );
    let mut boxes = BoxList::new();
    collect_collision_boxes(cache, query, protocol, &mut boxes);
    for b in boxes.as_slice() {
        let horiz_overlap = b.max_x > player_box.min_x + 1e-5
            && b.min_x < player_box.max_x - 1e-5
            && b.max_z > player_box.min_z + 1e-5
            && b.min_z < player_box.max_z - 1e-5;
        if horiz_overlap
            && b.max_y <= player_box.min_y + 0.02
            && b.max_y >= player_box.min_y - 0.02
        {
            return true;
        }
    }
    false
}

/// Returns `true` if `loc`'s foot AABB rests directly atop a 3D collision box inside `cache`.
fn has_cached_ground_support(cache: &LocalWorldCache, loc: &Location, protocol: i32) -> bool {
    let player_box = Aabb::from_player_location(loc);
    let query = Aabb::new(
        player_box.min_x,
        player_box.min_y - 0.15,
        player_box.min_z,
        player_box.max_x,
        player_box.min_y + 0.06,
        player_box.max_z,
    );
    let mut boxes = BoxList::new();
    collect_collision_boxes(cache, query, protocol, &mut boxes);
    for b in boxes.as_slice() {
        let horiz_overlap = b.max_x > player_box.min_x + 1e-5
            && b.min_x < player_box.max_x - 1e-5
            && b.max_z > player_box.min_z + 1e-5
            && b.min_z < player_box.max_z - 1e-5;
        if horiz_overlap
            && b.max_y <= player_box.min_y + 0.06
            && b.max_y >= player_box.min_y - 0.15
        {
            return true;
        }
    }
    false
}

/// Returns `true` if `loc`'s shrunk body AABB intersects any solid 3D collision box in `cache`.
fn is_cached_body_encased(
    cache: &LocalWorldCache,
    loc: &Location,
    height: f64,
    protocol: i32,
) -> bool {
    let shrunk = Aabb::new(
        loc.x - 0.24,
        loc.y + 0.10,
        loc.z - 0.24,
        loc.x + 0.24,
        loc.y + (height - 0.10).max(0.25),
        loc.z + 0.24,
    );
    let mut boxes = BoxList::new();
    collect_collision_boxes(cache, shrunk, protocol, &mut boxes);
    boxes.as_slice().iter().any(|b| b.intersects(&shrunk))
}

fn has_partial_block_near(
    world: &str,
    loc: &Location,
    protocol: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let min_x = (loc.x - 0.35).floor() as i32;
    let max_x = (loc.x + 0.35).floor() as i32;
    let min_z = (loc.z - 0.35).floor() as i32;
    let max_z = (loc.z + 0.35).floor() as i32;
    let y0 = (loc.y - 1.0).floor() as i32;
    let y1 = (loc.y + 0.5).floor() as i32;
    for y in y0..=y1 {
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let state = blocks.get_block(world, BlockPos::new(x, y, z));
                if let Some(top_y) = block_collision_top_y_for_protocol(state, protocol) {
                    if (top_y - 1.0).abs() > 1e-4 {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Re-verifies `last_safe_ground` (and `prev` fallback) so setbacks never drop players into
/// freshly broken floors or suffocate them inside newly placed solid blocks.
fn resolve_safe_setback_location(
    world: &str,
    data: &mut PlayerCheckData,
    prev_opt: Option<Location>,
    blocks: &dyn BlockLookup,
) -> Location {
    let proto = data.protocol_version;
    let height = pose_height_for_player(data);

    let safe_loc = data.last_safe_ground;
    let safe_cache = LocalWorldCache::sample(blocks, world, Aabb::from_player_pose(&safe_loc, height));
    let safe_encased = is_cached_body_encased(&safe_cache, &safe_loc, height, proto);
    let safe_supported = has_cached_ground_support(&safe_cache, &safe_loc, proto);

    if safe_supported && !safe_encased {
        return safe_loc;
    }

    if let Some(prev) = prev_opt {
        let prev_cache =
            LocalWorldCache::sample(blocks, world, Aabb::from_player_pose(&prev, height));
        if has_cached_ground_support(&prev_cache, &prev, proto)
            && !is_cached_body_encased(&prev_cache, &prev, height, proto)
        {
            data.last_safe_ground = prev;
            return prev;
        }
    }

    if safe_encased {
        for dy_up in 1..=4 {
            let cand = Location::new(
                safe_loc.x,
                safe_loc.y + f64::from(dy_up),
                safe_loc.z,
                safe_loc.yaw,
                safe_loc.pitch,
                true,
            );
            let cand_cache =
                LocalWorldCache::sample(blocks, world, Aabb::from_player_pose(&cand, height));
            if !is_cached_body_encased(&cand_cache, &cand, height, proto) {
                return cand;
            }
        }
    }

    safe_loc
}

#[allow(clippy::too_many_arguments)]
fn apply_movement_setback(
    world: &str,
    data: &mut PlayerCheckData,
    prev: Location,
    dx: f64,
    dy: f64,
    dz: f64,
    horiz_dist: f64,
    blocks: &dyn BlockLookup,
    violations: &mut [CheckViolation],
) {
    let safe = resolve_safe_setback_location(world, data, Some(prev), blocks);
    for v in violations.iter_mut() {
        if v.setback_to.is_some() {
            v.setback_to = Some(safe);
            if matches!(v.action, ViolationAction::Setback(_)) {
                v.action = ViolationAction::Setback(safe);
            }
        }
    }
    data.pre_setback_kinematics = Some(((dx, dy, dz), data.predicted_vy, horiz_dist));
    data.prev_location = Some(safe);
    data.location = safe;
    reset_prediction_kinematics(data, safe.on_ground);
    data.was_just_landed = false;
    data.prev_supported_last = true;
    data.prev_ceiling = false;
    data.prev_tick_in_liquid = false;
    data.prev_tick_liquid_vy = 0.0;
    data.prev_tick_fly_potion = false;
    data.prev_tick_fly_potion_vy = 0.0;
    data.prev_tick_unloaded_chunk = false;
    data.prev_tick_unloaded_vy = 0.0;
    data.prev_tick_edge_landed = false;
    data.skipped_apex_dy = 0.0;
    data.skipped_apex_ticks = 0;
}

#[allow(clippy::too_many_arguments)]
fn update_tracking_after_clean_move(
    data: &mut PlayerCheckData,
    world: &str,
    prev: Location,
    to: Location,
    dx: f64,
    dy: f64,
    dz: f64,
    horiz_dist: f64,
    prev_angle_ms: u64,
    now_ms: u64,
    lag_comp_ms: u64,
    cache: &LocalWorldCache,
    protocol: i32,
    allow_safe_ground_update: bool,
    collided_ceiling: bool,
    to_supported: bool,
) {
    data.pre_setback_kinematics = None;
    if allow_safe_ground_update {
        let height = pose_height_for_player(data);
        if !is_cached_body_encased(cache, &to, height, protocol) {
            data.last_safe_ground = to;
        }
    }
    if to_supported {
        data.air_ticks = 0;
        data.ground_ticks = data.ground_ticks.saturating_add(1);
    } else {
        data.air_ticks = data.air_ticks.saturating_add(1);
        data.ground_ticks = 0;
    }
    if data.sneaking {
        data.sneak_ticks = data.sneak_ticks.saturating_add(1);
    }
    data.was_just_landed = (!data.prev_supported_last && to_supported) || (!prev.on_ground && to.on_ground);
    data.prev_supported_last = to_supported;
    data.prev_ceiling = collided_ceiling;
    data.prev_location = Some(prev);
    data.location = to;
    data.velocity = (dx, dy, dz);
    data.prev_horiz_speed = horiz_dist;
    data.prev_tick_angles = Some((prev.yaw, prev.pitch, prev_angle_ms));
    data.saw_movement_this_tick = true;
    data.last_movement_packet_ms = now_ms;
    data.push_position_sample_with_window(world, to, now_ms, lag_comp_ms);
}

// ---------------------------------------------------------------------------
// Test Compatibility Shims & Extracted Unit Test Suite (`engine_tests.rs`)
// ---------------------------------------------------------------------------

#[cfg(test)]
type PhaseResult = Phase3dOutcome;

#[cfg(test)]
fn has_ground_support_below(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    let cache = LocalWorldCache::sample(blocks, world, Aabb::from_player_location(loc));
    has_cached_ground_support(&cache, loc, 47)
}

#[cfg(test)]
fn check_phase(
    world: &str,
    prev: &Location,
    to: &Location,
    sneaking: bool,
    protocol_version: i32,
    _in_liquid: bool,
    blocks: &dyn BlockLookup,
) -> bool {
    let empty = HashMap::new();
    matches!(
        check_phase_detailed(
            world,
            prev,
            to,
            sneaking,
            protocol_version,
            false,
            0.0,
            &empty,
            0,
            0,
            blocks,
        ),
        PhaseResult::ShallowClip | PhaseResult::DeepPhase
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn check_phase_detailed(
    world: &str,
    prev: &Location,
    to: &Location,
    sneaking: bool,
    protocol_version: i32,
    _in_liquid: bool,
    _phase_buffer: f64,
    recent_world_places: &HashMap<BlockPos, u64>,
    now_ms: u64,
    recent_grace_ms: u64,
    blocks: &dyn BlockLookup,
) -> PhaseResult {
    let mut player = PlayerCheckData::new(
        Uuid::nil(),
        "PhaseTest".to_string(),
        world.to_string(),
        *prev,
        GameMode::Survival,
    );
    player.protocol_version = protocol_version;
    player.sneaking = sneaking;
    let height = pose_height_for_player(&player);
    let swept = Aabb::from_player_pose(prev, height)
        .expand_coord(to.x - prev.x, to.y - prev.y, to.z - prev.z);
    let cache = LocalWorldCache::sample(blocks, world, swept);
    let mut inp = PredictionInput::new(*prev, *to, true, protocol_version, 1, now_ms, &cache);
    inp.pose_height = height;
    inp.recent_world_places = Some(recent_world_places);
    inp.recent_place_grace_ms = recent_grace_ms;
    prediction::check_phase_3d_detailed(&player, &inp).0
}

#[cfg(test)]
fn is_on_recent_cancelled_place(loc: &Location, data: &PlayerCheckData, now_ms: u64) -> bool {
    let grace_ms = u64::from(effective_ping_u32(data, 150)) + 300;
    let min_x = (loc.x - 0.30).floor() as i32;
    let max_x = (loc.x + 0.30).floor() as i32;
    let min_z = (loc.z - 0.30).floor() as i32;
    let max_z = (loc.z + 0.30).floor() as i32;
    let y_below = (loc.y - 0.05).floor() as i32;
    data.recent_cancelled_place.iter().any(|&(cpos, ts)| {
        now_ms.saturating_sub(ts) <= grace_ms
            && cpos.y == y_below
            && cpos.x >= min_x
            && cpos.x <= max_x
            && cpos.z >= min_z
            && cpos.z <= max_z
    })
}

#[cfg(test)]
fn is_in_medium<F>(world: &str, loc: &Location, blocks: &dyn BlockLookup, pred: F) -> bool
where
    F: Fn(BlockState) -> bool,
{
    let min_x = (loc.x - 0.299).floor() as i32;
    let max_x = (loc.x + 0.299).floor() as i32;
    let min_y = (loc.y + 0.01).floor() as i32;
    let max_y = (loc.y + 1.79).floor() as i32;
    let min_z = (loc.z - 0.299).floor() as i32;
    let max_z = (loc.z + 0.299).floor() as i32;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            for z in min_z..=max_z {
                if pred(blocks.get_block(world, BlockPos::new(x, y, z))) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
fn has_ceiling_above(
    world: &str,
    loc: &Location,
    sneaking: bool,
    protocol: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let height = if sneaking && protocol >= 477 {
        1.5
    } else {
        PLAYER_HEIGHT
    };
    let head_aabb = Aabb::new(
        loc.x - 0.299,
        loc.y + height - 0.05,
        loc.z - 0.299,
        loc.x + 0.299,
        loc.y + height + 0.55,
        loc.z + 0.299,
    );
    let min_x = head_aabb.min_x.floor() as i32;
    let max_x = head_aabb.max_x.floor() as i32;
    let min_y = head_aabb.min_y.floor() as i32;
    let max_y = head_aabb.max_y.floor() as i32;
    let min_z = head_aabb.min_z.floor() as i32;
    let max_z = head_aabb.max_z.floor() as i32;
    let get_neighbor = |p: BlockPos| blocks.get_block(world, p);
    let mut boxes = BoxList::new();
    for by in min_y..=max_y {
        for bz in min_z..=max_z {
            for bx in min_x..=max_x {
                let pos = BlockPos::new(bx, by, bz);
                let st = blocks.get_block(world, pos);
                let id = st.block_id();
                if st.is_air()
                    || matches!(
                        id,
                        block::LADDER
                            | block::CARPET
                            | block::WATERLILY
                            | block::FLOWER_POT
                    )
                {
                    continue;
                }
                // Exclude open doors (lower or upper half whose lower half has open bit `0x04`).
                if matches!(
                    id,
                    block::WOODEN_DOOR
                        | block::IRON_DOOR
                        | block::SPRUCE_DOOR
                        | block::BIRCH_DOOR
                        | block::JUNGLE_DOOR
                        | block::ACACIA_DOOR
                        | block::DARK_OAK_DOOR
                ) {
                    let open = if (st.metadata() & 0x08) != 0 {
                        (blocks.get_block(world, BlockPos::new(bx, by - 1, bz)).metadata() & 0x04)
                            != 0
                    } else {
                        (st.metadata() & 0x04) != 0
                    };
                    if open {
                        continue;
                    }
                }
                boxes.clear();
                crate::collision::push_block_collision_boxes(
                    pos,
                    st,
                    protocol,
                    get_neighbor,
                    &mut boxes,
                );
                if boxes.as_slice().iter().any(|b| b.intersects(&head_aabb)) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
