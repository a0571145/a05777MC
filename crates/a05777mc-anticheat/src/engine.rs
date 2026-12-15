//! Core thread-safe anticheat engine (`AnticheatEngine`) implementing all 14 physics,
//! movement, combat, interaction, and packet-integrity checks.

use crate::aabb::{dda_segment_clear, eye_position, look_vector, Aabb, PLAYER_HALF_WIDTH};
use crate::blocks::{
    block_collision_heights_for_protocol, block_collision_top_y, block_collision_top_y_for_protocol,
    block_hardness, expected_break_time_ms, is_bouncy_surface, is_climbable, is_climbable_state_at,
    is_full_cube, is_ice, is_liquid, is_occluding_for_raycast, is_open_fence_gate,
    is_placeable_against, is_stairs, is_vanilla_instant_break, is_web, BlockLookup,
};
use crate::checks::{dig_status, CheckType, CheckViolation, ViolationAction};
use crate::player::{
    PendingAttackFov, PendingKnockback, PendingScaffoldPlace, PendingVerticalKb, PlayerCheckData,
    MAX_CLICK_HISTORY, POSITION_HISTORY_WINDOW_MS,
};
use dashmap::{DashMap, DashSet};
use parking_lot::{Mutex, RwLock};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, Direction, EntityId, GameMode, Location, ServerLanguage,
};
use a05777mc_world::block;
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

const BED_BLOCK_ID: u16 = 26;
/// Vanilla Minecraft `(double) 0.98F` vertical air drag multiplier.
const MC_GRAVITY_DRAG: f64 = 0.9800000190734863;
/// Hard ceiling on client-reported KeepAlive ping used in any grace, lag-compensation,
/// debuff-delay, or recent-place window (prevents spoofed 10s KeepAlive bypass cascades).
const MAX_COMPENSATED_PING_MS: u64 = 600;
const MAX_COMPENSATED_PING_U32: u32 = 600;
/// `cos(75°)` for zero-`acos` KillAura FOV comparisons.
const COS_75_DEG: f64 = 0.258_819_045_102_520_74;
/// Maximum entries inserted from a single `record_recent_block_*` batch (protects against
/// 50,000-block arena rollbacks bloating the transient recent-change maps).
const MAX_RECENT_BATCH_INSERT: usize = 512;
const RECENT_TTL_MS: u64 = 1500;
const RECENT_PRUNE_INTERVAL_MS: u64 = 500;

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
        Self {
            enabled: cfg.enabled,
            vl_decay_interval_secs: cfg.vl_decay_interval_secs,
            vl_decay_amount: cfg.vl_decay_amount,
            lag_compensation_ms: cfg.lag_compensation_ms,
            max_ping_for_strict_checks_ms: cfg.max_ping_for_strict_checks_ms,
            auto_kick_enabled: cfg.auto_kick_enabled,
            checks,
        }
    }

    #[inline]
    fn check(&self, check: CheckType) -> CompiledCheckConfig {
        self.checks[check.index()]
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

type WorldPlacesLock = RwLock<HashMap<BlockPos, u64>>;
type WorldBreaksLock = RwLock<HashMap<BlockPos, (BlockState, u64, Option<Uuid>)>>;
type WorldPlacesShard = Arc<WorldPlacesLock>;
type WorldBreaksShard = Arc<WorldBreaksLock>;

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
        self.worlds.get(world).map(|e| Arc::clone(e.value()))
    }

    fn record(&self, world: &str, positions: &[BlockPos], now_ms: u64) {
        if positions.is_empty() {
            return;
        }
        let capped = &positions[..positions.len().min(MAX_RECENT_BATCH_INSERT)];
        let shard = self.get_or_create_shard(world);
        let added = {
            let mut map = shard.write();
            if map.is_empty()
                && !self
                    .worlds
                    .get(world)
                    .is_some_and(|e| Arc::ptr_eq(e.value(), &shard))
            {
                drop(map);
                let fresh = self.get_or_create_shard(world);
                let mut map2 = fresh.write();
                let before = map2.len();
                for &pos in capped {
                    map2.insert(pos, now_ms);
                }
                map2.len().saturating_sub(before)
            } else {
                let before = map.len();
                for &pos in capped {
                    map.insert(pos, now_ms);
                }
                map.len().saturating_sub(before)
            }
        };
        if added > 0 {
            self.approx_count.fetch_add(added, Ordering::Relaxed);
        }
        self.maybe_prune(now_ms);
    }

    fn get_or_create_shard(&self, world: &str) -> WorldPlacesShard {
        if let Some(existing) = self.worlds.get(world) {
            Arc::clone(existing.value())
        } else {
            Arc::clone(
                self.worlds
                    .entry(world.to_string())
                    .or_insert_with(|| Arc::new(RwLock::new(HashMap::new())))
                    .value(),
            )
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
        let mut empty_worlds = Vec::new();
        for (world_name, shard) in snapshot {
            let mut map = shard.write();
            let before = map.len();
            map.retain(|_, ts| now_ms.saturating_sub(*ts) <= RECENT_TTL_MS);
            let after = map.len();
            total_removed += before.saturating_sub(after);
            if after == 0 {
                empty_worlds.push((world_name, Arc::clone(&shard)));
            } else {
                let cap = map.capacity();
                if cap > 1024 && after < cap / 8 {
                    map.shrink_to_fit();
                }
            }
        }
        for (world_name, expected) in empty_worlds {
            self.worlds.remove_if(&world_name, |_, cur| {
                Arc::ptr_eq(cur, &expected) && cur.read().is_empty()
            });
        }
        if total_removed > 0 {
            let _ = self.approx_count.try_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |cur| Some(cur.saturating_sub(total_removed)),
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
        self.worlds.get(world).map(|e| Arc::clone(e.value()))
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
        let shard = self.get_or_create_shard(world);
        let insert_into = |map: &mut HashMap<BlockPos, (BlockState, u64, Option<Uuid>)>| {
            let before = map.len();
            let mut inserted = 0usize;
            for &(pos, prev_state) in entries {
                if prev_state.block_id() == block::AIR {
                    continue;
                }
                map.insert(pos, (prev_state, now_ms, breaker));
                inserted += 1;
                if inserted >= MAX_RECENT_BATCH_INSERT {
                    break;
                }
            }
            map.len().saturating_sub(before)
        };
        let added = {
            let mut map = shard.write();
            if map.is_empty()
                && !self
                    .worlds
                    .get(world)
                    .is_some_and(|e| Arc::ptr_eq(e.value(), &shard))
            {
                drop(map);
                let fresh = self.get_or_create_shard(world);
                let mut map2 = fresh.write();
                insert_into(&mut map2)
            } else {
                insert_into(&mut map)
            }
        };
        if added > 0 {
            self.approx_count.fetch_add(added, Ordering::Relaxed);
        }
        self.maybe_prune(now_ms);
    }

    fn get_or_create_shard(&self, world: &str) -> WorldBreaksShard {
        if let Some(existing) = self.worlds.get(world) {
            Arc::clone(existing.value())
        } else {
            Arc::clone(
                self.worlds
                    .entry(world.to_string())
                    .or_insert_with(|| Arc::new(RwLock::new(HashMap::new())))
                    .value(),
            )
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
        let mut empty_worlds = Vec::new();
        for (world_name, shard) in snapshot {
            let mut map = shard.write();
            let before = map.len();
            map.retain(|_, (_, ts, _)| now_ms.saturating_sub(*ts) <= RECENT_TTL_MS);
            let after = map.len();
            total_removed += before.saturating_sub(after);
            if after == 0 {
                empty_worlds.push((world_name, Arc::clone(&shard)));
            } else {
                let cap = map.capacity();
                if cap > 1024 && after < cap / 8 {
                    map.shrink_to_fit();
                }
            }
        }
        for (world_name, expected) in empty_worlds {
            self.worlds.remove_if(&world_name, |_, cur| {
                Arc::ptr_eq(cur, &expected) && cur.read().is_empty()
            });
        }
        if total_removed > 0 {
            let _ = self.approx_count.try_update(
                Ordering::Relaxed,
                Ordering::Relaxed,
                |cur| Some(cur.saturating_sub(total_removed)),
            );
        }
    }

    #[cfg(test)]
    fn contains_world(&self, world: &str) -> bool {
        self.worlds.contains_key(world)
    }
}

/// Thread-safe commercial anticheat engine embedded directly in `a05777mc-server`.
pub struct AnticheatEngine {
    players: DashMap<Uuid, Arc<Mutex<PlayerCheckData>>>,
    alert_subscribers: DashSet<Uuid>,
    config: RwLock<AnticheatConfig>,
    compiled_config: RwLock<Arc<CompiledAnticheatConfig>>,
    enabled: AtomicBool,
    language: AtomicU8,
    recent_world_places: RecentWorldPlaces,
    recent_world_breaks: RecentWorldBreaks,
    started_at: Instant,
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
        let enabled = config.enabled;
        let compiled = Arc::new(CompiledAnticheatConfig::compile(&config));
        Self {
            players: DashMap::new(),
            alert_subscribers: DashSet::new(),
            config: RwLock::new(config),
            compiled_config: RwLock::new(compiled),
            enabled: AtomicBool::new(enabled),
            language: AtomicU8::new(encode_language(language)),
            recent_world_places: RecentWorldPlaces::new(),
            recent_world_breaks: RecentWorldBreaks::new(),
            started_at: Instant::now(),
            last_tick_decay_at_ms: AtomicU64::new(0),
            last_seen_now_ms: AtomicU64::new(0),
        }
    }

    #[inline]
    fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    #[inline]
    fn compiled_config(&self) -> Arc<CompiledAnticheatConfig> {
        Arc::clone(&self.compiled_config.read())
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

    /// Returns a snapshot of the active [`AnticheatConfig`].
    pub fn config(&self) -> AnticheatConfig {
        self.config.read().clone()
    }

    /// Replaces the active [`AnticheatConfig`] at runtime.
    pub fn update_config(&self, config: AnticheatConfig) {
        let mut cfg_guard = self.config.write();
        let enabled = config.enabled;
        let compiled = Arc::new(CompiledAnticheatConfig::compile(&config));
        *cfg_guard = config;
        *self.compiled_config.write() = compiled;
        self.enabled.store(enabled, Ordering::Release);
    }

    /// Registers a player joining the server.
    pub fn on_player_join(
        &self,
        uuid: Uuid,
        name: impl Into<String>,
        world: impl Into<String>,
        location: Location,
        gamemode: GameMode,
    ) {
        let data = PlayerCheckData::new(uuid, name.into(), world.into(), location, gamemode);
        self.alert_subscribers.remove(&uuid);
        self.players.insert(uuid, Arc::new(Mutex::new(data)));
    }

    /// Synchronizes initial spawn `PlayerPositionAndLook` sent during login handshake:
    /// arms the 1-tick post-teleport `motionY = 0.0` grace on all versions, and arms
    /// `pending_teleport` on `1.9+` (`expect_teleport_confirm == true`) with the standard
    /// 5-tick join window (keeping `pending_teleport` populated for exact spawn confirmation
    /// if terrain loading finishes later, without extending attack/break/place exemptions).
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
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let world = world.into();
            if data.world.as_ref() != world {
                data.world = Arc::from(world);
            }
            data.location = location;
            data.prev_location = Some(location);
            data.post_tp_zero_vy_pending = true;
            if expect_teleport_confirm {
                data.pending_teleport = Some(location);
                data.pending_teleport_ticks = data.pending_teleport_ticks.max(40);
            }
        }
    }

    /// Removes per-player state on disconnect.
    pub fn on_player_quit(&self, uuid: Uuid) {
        self.players.remove(&uuid);
        self.alert_subscribers.remove(&uuid);
    }

    /// Updates a player's tracked [`GameMode`].
    pub fn on_player_gamemode_change(&self, uuid: Uuid, gamemode: GameMode) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let prev_gm = data.gamemode;
            let was_allowed = data.allow_flying;
            let was_flying = data.is_flying;
            data.gamemode = gamemode;
            let rtt_ticks = if data.has_ping_sample {
                data.ping_ms.div_ceil(50)
            } else {
                6
            };
            data.exempt_ticks = data
                .exempt_ticks
                .max(rtt_ticks.saturating_add(5).clamp(5, 25));
            data.air_ticks = 0;
            data.predicted_vy = 0.0;
            data.prev_was_high_speed_graze = false;
            data.velocity = (0.0, 0.0, 0.0);
            data.prev_horiz_speed = 0.0;
            data.step_up_accum = 0.0;
            data.step_up_ticks = 0;
            data.fly_buffer = 0.0;
            data.speed_buffer = 0.0;
            data.nofall_buffer = 0.0;
            if matches!(gamemode, GameMode::Creative | GameMode::Spectator) {
                data.allow_flying = true;
            } else {
                let revoked_flight = was_allowed
                    || was_flying
                    || matches!(prev_gm, GameMode::Creative | GameMode::Spectator);
                if revoked_flight {
                    let revoke_grace = rtt_ticks.saturating_add(6).clamp(10, 40);
                    data.flight_revoke_grace_ticks =
                        data.flight_revoke_grace_ticks.max(revoke_grace);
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
        }
    }

    /// Registers the player's negotiated Minecraft protocol version (`47` = 1.8.9 .. `778+` = 26.4+).
    pub fn set_player_protocol(&self, uuid: Uuid, protocol: i32) {
        if let Some(player) = self.player_mutex(uuid) {
            player.lock().protocol_version = protocol;
        }
    }

    /// Shortens pending teleport/setback grace when a `1.9+` client acknowledges a server
    /// teleport via `ConfirmTeleportation`, keeping `pending_teleport` intact so the
    /// immediately-following `PlayerPositionAndLook` confirms exact teleport coordinates
    /// (and any stale pre-teleport position packet within 2 ticks cannot false-flag `Phase`).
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
        let lag_win = self.compiled_config().lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let Some(tp) = data.pending_teleport else {
                return;
            };
            if let Some(loc) = confirmed_loc {
                if !loc.x.is_finite()
                    || !loc.y.is_finite()
                    || !loc.z.is_finite()
                    || !loc.yaw.is_finite()
                    || !loc.pitch.is_finite()
                    || loc.pitch.abs() > 90.001
                    || loc.x.abs() > 30_000_000.0
                    || loc.z.abs() > 30_000_000.0
                    || loc.y.abs() > 10_000.0
                    || loc.yaw.abs() > 10_000_000.0
                    || (loc.x - tp.x).abs() > 0.1
                    || (loc.y - tp.y).abs() > 0.1
                    || (loc.z - tp.z).abs() > 0.1
                {
                    return;
                }
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
                data.post_tp_zero_vy_pending = true;
                data.movement_exempt_ticks = data.movement_exempt_ticks.min(1);
                data.last_was_dup_posrot = false;
                data.last_dup_posrot_ms = None;
                data.dup_posrot_count_this_tick = 0;
                data.location = loc;
                data.prev_location = Some(loc);
                data.velocity = (0.0, 0.0, 0.0);
                data.predicted_vy = 0.0;
                data.prev_was_high_speed_graze = false;
                data.prev_horiz_speed = 0.0;
                data.timer_balance_ms = data.timer_balance_ms.min(0.0);
                let world = Arc::clone(&data.world);
                let ts = data.last_seen_now_ms.max(self.elapsed_ms());
                data.push_position_sample_with_window(&world, loc, ts, lag_win);
            } else {
                data.pending_teleport_ticks = data.pending_teleport_ticks.min(2);
                data.movement_exempt_ticks = data.movement_exempt_ticks.min(2);
                data.post_tp_zero_vy_pending = true;
                data.velocity = (0.0, 0.0, 0.0);
                data.predicted_vy = 0.0;
                data.prev_was_high_speed_graze = false;
                data.timer_balance_ms = data.timer_balance_ms.min(0.0);
            }
        }
    }

    /// Records a server-initiated teleport (grants movement grace ticks and resets movement prediction).
    pub fn on_player_teleport(&self, uuid: Uuid, world: impl Into<String>, location: Location) {
        let world = world.into();
        let cfg = self.compiled_config();
        let enabled = cfg.enabled;
        let lag_win = cfg.lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.reset_on_teleport(&world, location);
            if !enabled {
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
            } else {
                let rtt_ticks = if data.has_ping_sample {
                    data.ping_ms.div_ceil(50)
                } else {
                    6
                };
                let grace_ticks = rtt_ticks.saturating_add(6).clamp(10, 40);
                data.movement_exempt_ticks = data.movement_exempt_ticks.max(grace_ticks);
                data.pending_teleport_ticks = grace_ticks;
            }
            let ts = self.elapsed_ms();
            data.push_position_sample_with_window(&world, location, ts, lag_win);
        }
    }

    /// Records an anticheat setback teleport back to a safe location.
    pub fn on_player_setback(&self, uuid: Uuid, world: impl Into<String>, location: Location) {
        let world = world.into();
        let lag_win = self.compiled_config().lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.reset_on_teleport(&world, location);
            let grace_ticks = if data.protocol_version >= 107 {
                let rtt_ticks = if data.has_ping_sample {
                    data.ping_ms.div_ceil(50)
                } else {
                    6
                };
                rtt_ticks.saturating_add(6).clamp(12, 40)
            } else if data.has_ping_sample {
                data.ping_ms.div_ceil(50).saturating_add(4).clamp(12, 40)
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
    /// that would otherwise have applied a setback, preserving prior kinematics, pushing `to`
    /// into lag-compensation `position_history`, and granting brief movement-only grace.
    pub fn revert_cancelled_setback(&self, uuid: Uuid, to: Location) {
        let lag_win = self.compiled_config().lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.location = to;
            data.prev_location = Some(to);
            if let Some((vel, pred_vy, prev_horiz)) = data.pre_setback_kinematics.take() {
                data.velocity = vel;
                data.predicted_vy = pred_vy;
                data.prev_horiz_speed = prev_horiz;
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
            let was_allowed = data.allow_flying;
            let was_flying = data.is_flying;
            data.allow_flying = allow_flying;
            data.is_flying = allow_flying && is_flying;
            let rtt_ticks = if data.has_ping_sample {
                data.ping_ms.div_ceil(50)
            } else {
                6
            };
            if (was_allowed || was_flying) && !data.allow_flying {
                data.flight_revoke_grace_ticks =
                    data.flight_revoke_grace_ticks.max(rtt_ticks.saturating_add(4).min(40));
            }
            if was_flying && !data.is_flying {
                data.movement_exempt_ticks =
                    data.movement_exempt_ticks.max(rtt_ticks.saturating_add(4).min(20));
                data.fly_buffer = 0.0;
                data.speed_buffer = 0.0;
                data.nofall_buffer = 0.0;
                data.air_ticks = 0;
                data.predicted_vy = 0.0;
                data.prev_was_high_speed_graze = false;
            }
        }
    }

    /// Validates client `PlayerAbilities` flight toggle against server-authoritative `allow_flying`.
    /// Flags `BadPackets` if the client claims `flying: true` without flight permission.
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
        if requested_flying {
            if data.allow_flying
                || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator)
                || data.exempt
                || data.exempt_ticks > 0
                || data.flight_revoke_grace_ticks > 0
            {
                if data.allow_flying
                    || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator)
                {
                    data.is_flying = true;
                }
                return Vec::new();
            }
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::BadPackets,
                2.0,
                false,
                self.language()
                    .tr(
                        "未获飞行许可却伪造飞行能力状态",
                        "Spoofed flying ability without flight permission",
                    )
                    .to_string(),
            ) {
                return vec![v];
            }
        } else if data.is_flying {
            data.is_flying = false;
            data.movement_exempt_ticks = data.movement_exempt_ticks.max(2);
            data.air_ticks = 0;
            data.fly_buffer = 0.0;
            data.nofall_buffer = 0.0;
            data.predicted_vy = 0.0;
            data.prev_was_high_speed_graze = false;
        }
        Vec::new()
    }

    /// Synchronizes a riding passenger's tracked position cleanly without setting `pending_teleport`,
    /// clearing stale `position_history` only on world switch or teleport-like displacement (`> 8` blocks).
    pub fn sync_passenger_position(
        &self,
        uuid: Uuid,
        world: &str,
        location: Location,
        now_ms: u64,
    ) {
        let lag_win = self.compiled_config().lag_compensation_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let world_changed = data.world.as_ref() != world;
            let disp_sq = data.location.distance_squared(&location);
            if world_changed || disp_sq > 64.0 {
                data.position_history.clear();
            }
            if world_changed {
                data.world = Arc::from(world);
            }
            data.prev_location = Some(data.location);
            data.location = location;
            data.last_safe_ground = location;
            data.velocity = (0.0, 0.0, 0.0);
            data.predicted_vy = 0.0;
            data.prev_horiz_speed = 0.0;
            data.air_ticks = 0;
            data.fly_buffer = 0.0;
            data.speed_buffer = 0.0;
            data.nofall_buffer = 0.0;
            data.step_up_accum = 0.0;
            data.step_up_ticks = 0;
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
            data.push_position_sample_with_window(world, location, now_ms, lag_win);
        }
    }

    /// Updates a player's tracked look angles (`yaw`, `pitch`) without running movement physics
    /// (e.g., for passengers riding a stationary vehicle whose `PlayerLook` packets bypass `check_movement`).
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
            data.prev_tick_angles = Some((data.location.yaw, data.location.pitch, now_ms));
            data.location.yaw = yaw;
            data.location.pitch = pitch;
        }
    }

    /// Synchronizes position and grants RTT-scaled movement grace when a passenger dismounts/ejects
    /// without injecting a phantom `pending_teleport`.
    pub fn on_passenger_eject(&self, uuid: Uuid, world: &str, location: Location, now_ms: u64) {
        self.sync_passenger_position(uuid, world, location, now_ms);
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let rtt_ticks = if data.has_ping_sample {
                data.ping_ms.min(MAX_COMPENSATED_PING_U32).div_ceil(50)
            } else {
                6
            };
            let grace = rtt_ticks.saturating_add(6).clamp(10, 30);
            data.movement_exempt_ticks = data.movement_exempt_ticks.max(grace);
            data.air_ticks = 0;
            data.predicted_vy = 0.0;
            data.fly_buffer = 0.0;
        }
    }

    /// Records a server-cancelled block placement so standing on or jumping off the 1-RTT ghost
    /// block does not false-flag `Fly`, `Step`, or `NoFall`.
    /// Deduplicates repeated clicks on the same block coordinate so fast butterfly-clicking
    /// cannot evict other still-live ghost blocks from the bounded queue.
    pub fn on_cancelled_block_place(&self, uuid: Uuid, pos: BlockPos, now_ms: u64) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            // Prevent repeated right-click spam on the same coordinate from refreshing ghost-block
            // grace indefinitely while airborne.
            if data
                .recent_cancelled_place
                .iter()
                .any(|&(existing, ts)| existing == pos && now_ms.saturating_sub(ts) < 1_500)
            {
                data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
                return;
            }
            data.recent_cancelled_place.retain(|&(existing, _)| existing != pos);
            data.recent_cancelled_place.push_back((pos, now_ms));
            while data.recent_cancelled_place.len() > 6 {
                data.recent_cancelled_place.pop_front();
            }
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        }
    }

    /// Records recently placed world blocks (e.g., Pop-Up Towers, Bridge Eggs, Fast-Bridge,
    /// or enemy wall-offs) so 1-RTT `Phase` and `BedFucker` checks do not false-flag.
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

    /// Records recently removed solid/liquid/climbable world blocks (e.g. spleefed wool bridges,
    /// TNT/Fireball destruction, Sponge water absorption, bucket scooping, Ender Dragon smashing)
    /// so players standing on or swimming in those blocks do not false-flag `Fly`, `Step`, or `NoFall`
    /// during the 1-RTT window before `BlockChange` reaches their client.
    pub fn record_recent_block_breaks(&self, world: &str, entries: &[(BlockPos, BlockState)]) {
        self.record_recent_block_breaks_by(world, entries, None);
    }

    /// Records recently removed world blocks attributed to `breaker` (`Some(uuid)` for player mining,
    /// `None` for world/explosion/sponge/plugin changes). Self-broken blocks are excluded for `breaker`
    /// so a player cannot spleef under themselves to hover mid-air.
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

    /// Records recently removed world blocks at an explicit timestamp `now_ms` (deterministic for tests).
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

    /// Records a server-ignored `START_DIGGING` packet (e.g. cancelled by a plugin or dropped
    /// during a pending teleport) so a subsequent `FINISH_DIGGING` for `pos` within 10s does not
    /// false-flag `FastBreak` as a missing-START break.
    pub fn on_ignored_dig_start(&self, uuid: Uuid, pos: BlockPos, now_ms: u64) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.last_ignored_dig_start = Some((pos, now_ms));
            data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        }
    }

    /// Records a right-click interaction timestamp so `1.17+` duplicate `PosRot` packets
    /// emitted during fast bridging or item use do not false-flag `Timer`.
    pub fn record_right_click(&self, uuid: Uuid) {
        let now_ms = self
            .last_seen_now_ms
            .load(Ordering::Relaxed)
            .max(self.elapsed_ms());
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.last_right_click_ms = data.last_seen_now_ms.max(now_ms);
            data.unconfirmed_dup_posrot_ms = None;
            data.last_dup_posrot_ms = None;
        }
    }

    /// Returns `true` if `uuid` currently has an active unconfirmed server-initiated teleport
    /// whose grace window has not yet expired.
    pub fn has_pending_teleport(&self, uuid: Uuid) -> bool {
        if !self.is_enabled() {
            return false;
        }
        self.player_mutex(uuid)
            .map(|player| {
                let d = player.lock();
                d.pending_teleport.is_some() && d.pending_teleport_ticks > 0
            })
            .unwrap_or(false)
    }

    /// Clears transient sneak, sprint, digging, and potion state when a player respawns.
    pub fn on_player_respawn(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.sneaking = false;
            data.sneak_ticks = 0;
            data.sprinting = false;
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
            data.pending_attack_fov = None;
            data.pre_setback_kinematics = None;
            data.kb_horiz_allowance = 0.0;
            data.kb_vy_allowance = 0.0;
            data.kb_envelope_wait_ticks = 0;
            data.kb_impulse_applied = false;
            data.pending_knockbacks.clear();
            data.pending_vertical_kbs.clear();
            data.air_ticks = 0;
            data.predicted_vy = 0.0;
            data.fly_buffer = 0.0;
            data.slime_grace_ticks = 0;
            data.kb_grace_ticks = 0;
            data.prev_tick_in_liquid = false;
            data.prev_tick_liquid_vy = 0.0;
            data.prev_tick_fly_potion = false;
            data.prev_tick_fly_potion_vy = 0.0;
            data.prev_tick_unloaded_chunk = false;
            data.prev_tick_unloaded_vy = 0.0;
            data.prev_tick_edge_landed = false;
            data.prev_was_high_speed_graze = false;
            data.skipped_apex_dy = 0.0;
            data.skipped_apex_ticks = 0;
            data.air_ice_ticks = 0;
            data.unconfirmed_dup_posrot_ms = None;
            if !matches!(data.gamemode, GameMode::Creative | GameMode::Spectator) {
                data.is_flying = false;
            }
        }
    }

    /// Updates sprint state for movement allowance calculation.
    pub fn set_player_sprinting(&self, uuid: Uuid, sprinting: bool) {
        if let Some(player) = self.player_mutex(uuid) {
            player.lock().sprinting = sprinting;
        }
    }

    /// Updates sneak state for eye height and movement calculation.
    pub fn set_player_sneaking(&self, uuid: Uuid, sneaking: bool) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            if data.sneaking != sneaking {
                data.prev_sneaking_changed_ms = data.last_seen_now_ms.max(self.elapsed_ms());
            }
            data.sneaking = sneaking;
            if !sneaking {
                data.sneak_ticks = 0;
            }
        }
    }

    /// Updates active Speed and Jump Boost potion amplifiers (`0` = none).
    /// Prefer [`Self::apply_potion_effect`] / [`Self::remove_potion_effect`] for independent
    /// duration-tracked potion effects.
    pub fn set_player_potion_effects(&self, uuid: Uuid, speed_amplifier: u8, jump_amplifier: u8) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.speed_amplifier = speed_amplifier;
            data.speed_ticks = if speed_amplifier > 0 { u32::MAX } else { 0 };
            data.pending_speed_downgrade = None;
            data.jump_amplifier = jump_amplifier;
            data.jump_ticks = if jump_amplifier > 0 { u32::MAX } else { 0 };
            data.pending_jump_downgrade = None;
        }
    }

    /// Applies an individual Minecraft potion effect (`effect_id`: `1`=Speed, `2`=Slowness,
    /// `3`=Haste, `4`=Mining Fatigue, `8`=Jump Boost, `25`=Levitation, `28`=Slow Falling)
    /// with RTT-compensated duration expiry for positive buffs and RTT activation delay for debuffs.
    pub fn apply_potion_effect(
        &self,
        uuid: Uuid,
        effect_id: i8,
        amplifier: i8,
        duration_ticks: i32,
    ) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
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
            let rtt_tail_ticks = if data.has_ping_sample {
                (data.ping_ms.min(MAX_COMPENSATED_PING_U32).div_ceil(50) + 6).clamp(6, 24)
            } else {
                6
            };
            let buff_ticks = if raw_ticks > 0 {
                raw_ticks.saturating_add(rtt_tail_ticks)
            } else {
                0
            };
            let debuff_ping_ms = if data.has_ping_sample {
                u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
            } else {
                150
            };
            let now_ms = data.last_seen_now_ms.max(self.elapsed_ms());
            let debuff_ready_ms = now_ms.saturating_add(debuff_ping_ms + 100);

            let (base_tail_ticks, fly_tail_ticks) = potion_remove_tail_ticks(&data);
            match effect_id {
                1 => {
                    if raw_ticks == 0 && data.speed_ticks > 0 {
                        data.speed_ticks = data.speed_ticks.min(rtt_tail_ticks);
                        data.pending_speed_downgrade = None;
                    } else if amp > 0 && amp < data.speed_amplifier && data.speed_ticks > 0 {
                        let tail = data.speed_ticks.min(base_tail_ticks);
                        data.speed_ticks = tail;
                        data.pending_speed_downgrade = Some((amp, buff_ticks.saturating_sub(tail)));
                    } else {
                        data.speed_amplifier = amp;
                        data.speed_ticks = buff_ticks;
                        data.pending_speed_downgrade = None;
                    }
                }
                2 => {
                    data.slowness_amplifier = amp;
                    data.slowness_ticks = raw_ticks;
                    data.slowness_active_after_ms = if amp > 0 { debuff_ready_ms } else { 0 };
                }
                3 => {
                    if raw_ticks == 0 && data.haste_ticks > 0 {
                        data.haste_ticks = data.haste_ticks.min(rtt_tail_ticks);
                        data.pending_haste_downgrade = None;
                    } else if amp > 0 && amp < data.haste_amplifier && data.haste_ticks > 0 {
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
                    } else if amp > 0 && amp < data.jump_amplifier && data.jump_ticks > 0 {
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
    }

    /// Clears a single potion effect by Minecraft `effect_id` without disturbing other effects.
    /// Positive buffs retain a brief RTT latency tail so in-flight client packets are not
    /// false-flagged before the client receives `RemoveEntityEffect`; debuffs clear immediately.
    pub fn remove_potion_effect(&self, uuid: Uuid, effect_id: i8) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let (base_tail_ticks, fly_tail_ticks) = potion_remove_tail_ticks(&data);
            match effect_id {
                1 => {
                    data.pending_speed_downgrade = None;
                    if data.speed_ticks > 0 {
                        data.speed_ticks = data.speed_ticks.min(base_tail_ticks);
                    } else {
                        data.speed_amplifier = 0;
                    }
                }
                2 => {
                    data.slowness_amplifier = 0;
                    data.slowness_ticks = 0;
                    data.slowness_active_after_ms = 0;
                }
                3 => {
                    data.pending_haste_downgrade = None;
                    if data.haste_ticks > 0 {
                        data.haste_ticks = data.haste_ticks.min(base_tail_ticks);
                    } else {
                        data.haste_amplifier = 0;
                    }
                }
                4 => {
                    data.mining_fatigue_amplifier = 0;
                    data.fatigue_ticks = 0;
                    data.mining_fatigue_active_after_ms = 0;
                }
                8 => {
                    data.pending_jump_downgrade = None;
                    if data.jump_ticks > 0 {
                        data.jump_ticks = data.jump_ticks.min(fly_tail_ticks);
                    } else {
                        data.jump_amplifier = 0;
                    }
                }
                25 => {
                    if data.levitation_ticks > 0 {
                        data.levitation_ticks = data.levitation_ticks.min(fly_tail_ticks);
                    } else {
                        data.levitation_amplifier = 0;
                    }
                }
                28 => {
                    if data.slow_falling_ticks > 0 {
                        data.slow_falling_ticks = data.slow_falling_ticks.min(fly_tail_ticks);
                    } else {
                        data.slow_falling_amplifier = 0;
                    }
                }
                _ => {}
            }
        }
    }

    /// Registers server-applied knockback velocity so `Velocity` (AntiKB) and movement grace
    /// track expected displacement.
    pub fn register_knockback(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
        self.register_knockback_with_grace(uuid, vx, vy, vz, 0);
    }

    /// Registers server-applied knockback velocity (`EntityVelocity`, replacing client velocity)
    /// with optional extra movement grace ticks while keeping `pending_knockbacks` active for
    /// `Velocity` and initializing the decaying KB velocity envelope.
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
        let strict_ping_threshold = self.compiled_config().max_ping_for_strict_checks_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let expected_horiz = (vx * vx + vz * vz).sqrt();
            let capped_ping = if data.has_ping_sample {
                data.ping_ms.min(MAX_COMPENSATED_PING_U32)
            } else {
                200
            };
            let max_wait_ticks = if data.has_ping_sample {
                if data.ping_ms > strict_ping_threshold {
                    (capped_ping.div_ceil(50) + 12).clamp(14, 22)
                } else {
                    (capped_ping.div_ceil(50) + 10).clamp(10, 22)
                }
            } else {
                14
            };
            let decay_ticks = kb_decay_ticks(expected_horiz);
            let rtt_ticks = capped_ping.div_ceil(50).min(12);
            // Retain older KBs that already had time (`>= rtt_ticks + 2`) to arrive and be
            // verified so continuous combos cannot erase unverified AntiKB; supersede brand-new
            // in-flight KBs overwritten before client receipt.
            let retain_min_ticks = rtt_ticks.saturating_add(2);
            data.pending_knockbacks
                .retain(|kb| kb.ticks_elapsed >= retain_min_ticks);
            while data.pending_knockbacks.len() >= 4 {
                data.pending_knockbacks.pop_front();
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
            });
            // EntityVelocity replaces prior velocity on the client; drop stale non-additive entries
            // so multiple melee hits cannot bank consecutive mid-air double-jumps.
            data.pending_vertical_kbs.retain(|vkb| vkb.is_additive);
            data.pending_vertical_kbs.push_back(PendingVerticalKb {
                vy,
                is_additive: false,
                remaining_ticks: max_wait_ticks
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

    /// Registers an additive explosion knockback impulse (`Explosion 0x27`, which adds `(vx, vy, vz)`
    /// onto the client's existing velocity rather than replacing it). Computes expected velocity
    /// additively (`data.velocity + impulse`) and initializes the decaying KB velocity envelope
    /// without false-flagging `Velocity` when pre-existing velocity opposes the blast (e.g. falling
    /// into a fireball or TNT jump).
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
        let strict_ping_threshold = self.compiled_config().max_ping_for_strict_checks_ms;
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            let (cur_vx, cur_vy, cur_vz) = data.velocity;
            let exp_vx = cur_vx + vx;
            let exp_vy = cur_vy + vy;
            let exp_vz = cur_vz + vz;

            let raw_horiz = (vx * vx + vz * vz).sqrt();
            let add_horiz = (exp_vx * exp_vx + exp_vz * exp_vz).sqrt();
            let env_horiz = add_horiz.max(raw_horiz + 0.35);
            let env_vy = exp_vy.max(vy).max(0.0);

            let capped_ping = if data.has_ping_sample {
                data.ping_ms.min(MAX_COMPENSATED_PING_U32)
            } else {
                200
            };
            let max_wait_ticks = if data.has_ping_sample {
                if data.ping_ms > strict_ping_threshold {
                    (capped_ping.div_ceil(50) + 12).clamp(14, 22)
                } else {
                    (capped_ping.div_ceil(50) + 10).clamp(10, 22)
                }
            } else {
                14
            };
            let decay_ticks = kb_decay_ticks(env_horiz);
            let rtt_ticks = capped_ping.div_ceil(50).min(12);

            // For Velocity AntiKB compliance, take the conservative lower bound between raw
            // impulse and additive velocity and subtract possible 1-RTT jump/fall leeway so
            // opposing motion or BedWars fireball/TNT jumps never false-flag Velocity.
            let (raw_kb_vx, raw_kb_vz, raw_kb_horiz) = if add_horiz < raw_horiz {
                (exp_vx, exp_vz, add_horiz)
            } else {
                (vx, vz, raw_horiz)
            };
            let kb_horiz = (raw_kb_horiz - 0.55).max(0.0);
            let (kb_vx, kb_vz) = if raw_kb_horiz > 1e-6 && kb_horiz > 0.0 {
                let scale = kb_horiz / raw_kb_horiz;
                (raw_kb_vx * scale, raw_kb_vz * scale)
            } else {
                (0.0, 0.0)
            };
            let vert_leeway = 0.08 * f64::from(rtt_ticks.saturating_add(3));
            let kb_vy = if cur_vy < -0.05 {
                // Falling into an explosion: account for 1-RTT gravity drift before packet arrives.
                (exp_vy - vert_leeway.max(0.20)).max(0.0)
            } else {
                (exp_vy.min(vy) - vert_leeway).max(0.0)
            };

            let retain_min_ticks = rtt_ticks.saturating_add(2);
            data.pending_knockbacks
                .retain(|kb| kb.ticks_elapsed >= retain_min_ticks);
            while data.pending_knockbacks.len() >= 4 {
                data.pending_knockbacks.pop_front();
            }
            if kb_horiz > 0.15 || kb_vy > 0.10 {
                data.pending_knockbacks.push_back(PendingKnockback {
                    vx: kb_vx,
                    vy: kb_vy,
                    vz: kb_vz,
                    expected_horiz: kb_horiz,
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
                });
            }

            data.pending_vertical_kbs.push_back(PendingVerticalKb {
                vy,
                is_additive: true,
                remaining_ticks: max_wait_ticks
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

    /// Grants temporary exemption for `ticks` server ticks (e.g., fireball jumps or plugins).
    pub fn exempt_player_ticks(&self, uuid: Uuid, ticks: u32) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.exempt_ticks = data.exempt_ticks.max(ticks);
        }
    }

    /// Grants movement-only exemption for `ticks` server ticks without disabling combat checks.
    /// Tracked independently from teleport grace so `ConfirmTeleportation` never wipes an active
    /// explosion/plugin movement exemption.
    pub fn grant_movement_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            data.plugin_movement_exempt_ticks = data.plugin_movement_exempt_ticks.max(ticks);
        }
    }

    /// Sets or clears permanent bypass exemption for a player (e.g., staff bypass permission).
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
    }

    /// Refunds `amount` of accumulated violation level for `check` on `uuid` (e.g., when a
    /// plugin cancels an `AnticheatViolationEvent`), removing the entry once VL reaches `0.0`.
    pub fn refund_violation_vl(&self, uuid: Uuid, check: CheckType, amount: f64) {
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
            decay_check_vl(&mut data, check, amount);
        }
    }

    /// Clears all accumulated violation levels for `uuid`.
    pub fn reset_violations(&self, uuid: Uuid) {
        if let Some(player) = self.player_mutex(uuid) {
            let mut data = player.lock();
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
            data.last_autoclicker_vl_ms = 0;
            data.fastbreak_buffer = 0.0;
            data.scaffold_angle_buffer = 0.0;
            data.pending_scaffold_place = None;
            data.pending_attack_fov = None;
            data.last_timer_violation_tick = None;
        }
    }

    /// Returns a snapshot of accumulated violation levels per check for `uuid`.
    pub fn get_violations(&self, uuid: Uuid) -> HashMap<CheckType, f64> {
        self.player_mutex(uuid)
            .map(|player| player.lock().vl_map_snapshot())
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

    /// Advances tick-based exempt/potion/stall timers and periodically decays accumulated VL levels.
    pub fn tick_decay(&self, current_tick: u64) {
        let cfg = self.compiled_config();
        let decay_interval_ticks = cfg.vl_decay_interval_secs.saturating_mul(20);
        let decay_amount = cfg.vl_decay_amount.max(0.0);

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

        // Snapshot Arc handles first so no DashMap shard lock is held across per-player Mutex locks.
        let player_handles: Vec<Arc<Mutex<PlayerCheckData>>> = self
            .players
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();

        for player in player_handles {
            let mut data = player.lock();
            if data.exempt_ticks > 0 {
                data.exempt_ticks -= 1;
            }
            if data.movement_exempt_ticks > 0 {
                data.movement_exempt_ticks -= 1;
            }
            if data.plugin_movement_exempt_ticks > 0 {
                data.plugin_movement_exempt_ticks -= 1;
            }
            if data.pending_teleport_ticks > 0 {
                data.pending_teleport_ticks -= 1;
                // Keep `data.pending_teleport` populated when ticks hit 0 so the very next
                // movement packet executes the timeout-resync path in `check_movement` rather
                // than diffing against a stale pre-timeout location.
            }
            if !data.pending_vertical_kbs.is_empty() {
                for vkb in &mut data.pending_vertical_kbs {
                    vkb.remaining_ticks = vkb.remaining_ticks.saturating_sub(1);
                }
                data.pending_vertical_kbs
                    .retain(|vkb| vkb.remaining_ticks > 0);
            }
            if data.kb_grace_ticks > 0 {
                data.kb_grace_ticks -= 1;
                if data.kb_grace_ticks == 0
                    && data.pending_knockbacks.is_empty()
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
            if data.timer_stall_grace_ticks > 0 {
                data.timer_stall_grace_ticks -= 1;
            }
            if stall_grace > 0 {
                data.timer_stall_grace_ticks = data.timer_stall_grace_ticks.max(stall_grace);
            }
            if data.step_up_ticks > 0 {
                data.step_up_ticks -= 1;
                if data.step_up_ticks == 0 {
                    data.step_up_accum = 0.0;
                }
            }
            if data.flight_revoke_grace_ticks > 0 {
                data.flight_revoke_grace_ticks -= 1;
            }

            // Expire independent potion effect durations (applying any deferred downgrade after RTT tail)
            if data.speed_ticks > 0 && data.speed_ticks != u32::MAX {
                data.speed_ticks -= 1;
                if data.speed_ticks == 0 {
                    if let Some((next_amp, next_ticks)) = data.pending_speed_downgrade.take() {
                        if next_amp > 0 && next_ticks > 0 {
                            data.speed_amplifier = next_amp;
                            data.speed_ticks = next_ticks;
                        } else {
                            data.speed_amplifier = 0;
                        }
                    } else {
                        data.speed_amplifier = 0;
                    }
                }
            }
            if data.jump_ticks > 0 && data.jump_ticks != u32::MAX {
                data.jump_ticks -= 1;
                if data.jump_ticks == 0 {
                    if let Some((next_amp, next_ticks)) = data.pending_jump_downgrade.take() {
                        if next_amp > 0 && next_ticks > 0 {
                            data.jump_amplifier = next_amp;
                            data.jump_ticks = next_ticks;
                        } else {
                            data.jump_amplifier = 0;
                        }
                    } else {
                        data.jump_amplifier = 0;
                    }
                }
            }
            if data.slowness_ticks > 0 && data.slowness_ticks != u32::MAX {
                data.slowness_ticks -= 1;
                if data.slowness_ticks == 0 {
                    data.slowness_amplifier = 0;
                    data.slowness_active_after_ms = 0;
                }
            }
            if data.haste_ticks > 0 && data.haste_ticks != u32::MAX {
                data.haste_ticks -= 1;
                if data.haste_ticks == 0 {
                    if let Some((next_amp, next_ticks)) = data.pending_haste_downgrade.take() {
                        if next_amp > 0 && next_ticks > 0 {
                            data.haste_amplifier = next_amp;
                            data.haste_ticks = next_ticks;
                        } else {
                            data.haste_amplifier = 0;
                        }
                    } else {
                        data.haste_amplifier = 0;
                    }
                }
            }
            if data.fatigue_ticks > 0 && data.fatigue_ticks != u32::MAX {
                data.fatigue_ticks -= 1;
                if data.fatigue_ticks == 0 {
                    data.mining_fatigue_amplifier = 0;
                    data.mining_fatigue_active_after_ms = 0;
                }
            }
            if data.levitation_ticks > 0 && data.levitation_ticks != u32::MAX {
                data.levitation_ticks -= 1;
                if data.levitation_ticks == 0 {
                    data.levitation_amplifier = 0;
                }
            }
            if data.slow_falling_ticks > 0 && data.slow_falling_ticks != u32::MAX {
                data.slow_falling_ticks -= 1;
                if data.slow_falling_ticks == 0 {
                    data.slow_falling_amplifier = 0;
                }
            }

            if data.killaura_buffer > 0.0 {
                data.killaura_buffer = (data.killaura_buffer - 0.02).max(0.0);
            }
            if data.killaura_fov_buffer > 0.0 {
                data.killaura_fov_buffer = (data.killaura_fov_buffer - 0.005).max(0.0);
            }
            if data.killaura_wall_buffer > 0.0 {
                data.killaura_wall_buffer = (data.killaura_wall_buffer - 0.005).max(0.0);
            }
            if data.killaura_multi_buffer > 0.0 {
                data.killaura_multi_buffer = (data.killaura_multi_buffer - 0.005).max(0.0);
            }
            if data.reach_buffer > 0.0 {
                data.reach_buffer = (data.reach_buffer - 0.002).max(0.0);
            }
            if data.autoclicker_buffer > 0.0 {
                data.autoclicker_buffer = (data.autoclicker_buffer - 0.005).max(0.0);
            }
            if data.fastbreak_buffer > 0.0 {
                data.fastbreak_buffer = (data.fastbreak_buffer - 0.002).max(0.0);
            }
            if data.scaffold_angle_buffer > 0.0 {
                data.scaffold_angle_buffer = (data.scaffold_angle_buffer - 0.05).max(0.0);
            }
            if data.phase_buffer > 0.0 {
                data.phase_buffer = (data.phase_buffer - 0.05).max(0.0);
            }

            if decay_interval_ticks > 0
                && current_tick.saturating_sub(data.last_vl_decay_tick) >= decay_interval_ticks
            {
                data.last_vl_decay_tick = current_tick;
                if decay_amount > 0.0 {
                    for vl in &mut data.vl_map {
                        if *vl > 0.0 {
                            *vl = (*vl - decay_amount).max(0.0);
                        }
                    }
                }
            }
        }

        let prune_now = self.last_seen_now_ms.load(Ordering::Relaxed).max(now_ms);
        self.recent_world_places.maybe_prune(prune_now);
        self.recent_world_breaks.maybe_prune(prune_now);
    }

    /// Evaluates movement packets against `BadPackets`, `Timer`, `Phase`, `Step`, `Fly`,
    /// `Speed`, `NoFall`, and `Velocity`.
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

    /// Evaluates movement packets with an explicit `has_position` flag indicating whether the
    /// client packet carried updated coordinates (`PlayerPosition` / `PlayerPositionAndLook`)
    /// versus rotation/ground-only (`Player` / `PlayerLook`).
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

    /// Evaluates movement packets and returns both violations and the post-check `pending_teleport`
    /// flag so callers do not need a second lock round-trip to [`Self::has_pending_teleport`].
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
            // M12: keep core location/world/safe-ground tracking fresh even while disabled
            // so `enabled: false -> true` hot-reload never causes mass setbacks.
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
        let mut data = player.lock();
        let mut violations = Vec::new();
        let finish = |violations: Vec<CheckViolation>, data: &PlayerCheckData| MovementCheckResult {
            violations,
            pending_teleport: data.pending_teleport.is_some() && data.pending_teleport_ticks > 0,
        };

        // 1. BadPackets (must execute BEFORE world-mismatch/physics so NaN/Inf/OOB never corrupt state)
        if !to.x.is_finite()
            || !to.y.is_finite()
            || !to.z.is_finite()
            || !to.yaw.is_finite()
            || !to.pitch.is_finite()
            || to.pitch.abs() > 90.001
            || to.x.abs() > 30_000_000.0
            || to.z.abs() > 30_000_000.0
            || to.y.abs() > 10_000.0
            || to.yaw.abs() > 10_000_000.0
        {
            if data.exempt {
                return finish(violations, &data);
            }
            if let Some(mut v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::BadPackets,
                2.0,
                true,
                if self.is_en() {
                    format!(
                        "Invalid movement coordinates or pitch ({:.2}, {:.2}, {:.2}, pitch={:.2})",
                        to.x, to.y, to.z, to.pitch
                    )
                } else {
                    format!(
                        "非法移动坐标或俯仰角 ({:.2}, {:.2}, {:.2}, pitch={:.2})",
                        to.x, to.y, to.z, to.pitch
                    )
                },
            ) {
                v.cancelled = true;
                if v.setback_to.is_some() {
                    let safe_world = Arc::clone(&data.world);
                    let prev_cand = if safe_world.as_ref() == world {
                        Some(data.location)
                    } else {
                        None
                    };
                    let safe = resolve_safe_setback_location(
                        &safe_world,
                        &mut data,
                        prev_cand,
                        false,
                        blocks,
                    );
                    v.setback_to = Some(safe);
                    if matches!(v.action, ViolationAction::Setback(_)) {
                        v.action = ViolationAction::Setback(safe);
                    }
                }
                violations.push(v);
            }
            return finish(violations, &data);
        }

        self.last_seen_now_ms.store(now_ms, Ordering::Relaxed);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        if data.world.as_ref() != world {
            if data.pending_teleport.is_some() && data.pending_teleport_ticks > 0 {
                data.last_move_packet_ms = Some(now_ms);
                return finish(violations, &data);
            }
            data.reset_on_teleport(world, to);
            data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
            return finish(violations, &data);
        }

        // Ignore stale in-flight pre-teleport packets until teleport confirmation or grace expiry
        if let Some(tp_loc) = data.pending_teleport {
            let tdx = (to.x - tp_loc.x).abs();
            let tdy = (to.y - tp_loc.y).abs();
            let tdz = (to.z - tp_loc.z).abs();
            let exact_confirm = tdx < 0.05 && tdy < 0.05 && tdz < 0.05;
            let partial_block_confirm = tdx < 0.15
                && tdz < 0.15
                && tdy <= 0.6
                && (has_partial_block_near_for_protocol(world, &tp_loc, data.protocol_version, blocks)
                    || has_partial_block_near_for_protocol(world, &to, data.protocol_version, blocks));
            let confirmed = has_position && (exact_confirm || partial_block_confirm);
            if confirmed {
                data.pending_teleport = None;
                data.pending_teleport_ticks = 0;
                data.post_tp_zero_vy_pending = true;
                data.movement_exempt_ticks = data.movement_exempt_ticks.min(1);
                data.last_was_dup_posrot = false;
                data.last_dup_posrot_ms = None;
                data.dup_posrot_count_this_tick = 0;
                data.location = to;
                data.prev_location = Some(to);
                data.velocity = (0.0, 0.0, 0.0);
                data.predicted_vy = 0.0;
                data.prev_was_high_speed_graze = false;
                data.prev_horiz_speed = 0.0;
                data.prev_tick_angles = Some((to.yaw, to.pitch, now_ms));
                data.last_move_packet_ms = Some(now_ms);
                data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
                return finish(violations, &data);
            }
            if data.pending_teleport_ticks > 0 {
                data.last_move_packet_ms = Some(now_ms);
                return finish(violations, &data);
            }
            // Pending teleport timed out without confirmation (e.g. slow terrain load):
            // clear pending_teleport; only resync silently on this tick if the client is NOT
            // performing an egregious upward/horizontal cheat jump (so setback-ignoring Fly
            // cheats still flag immediately once grace expires).
            data.pending_teleport = None;
            data.pending_teleport_ticks = 0;
            let stale_dy = to.y - tp_loc.y;
            let stale_horiz = ((to.x - tp_loc.x).powi(2) + (to.z - tp_loc.z).powi(2)).sqrt();
            let timeout_resync_phase_clean = matches!(
                check_phase_detailed_ex(
                    world,
                    &tp_loc,
                    &to,
                    data.sneaking,
                    data.protocol_version,
                    false,
                    0.0,
                    None,
                    now_ms,
                    0,
                    blocks,
                )
                .0,
                PhaseResult::Clean
            );
            if stale_dy <= 0.15 && stale_horiz <= 2.5 && timeout_resync_phase_clean {
                data.post_tp_zero_vy_pending = true;
                data.location = to;
                data.prev_location = Some(to);
                data.velocity = (0.0, 0.0, 0.0);
                data.predicted_vy = 0.0;
                data.prev_was_high_speed_graze = false;
                data.prev_horiz_speed = 0.0;
                data.air_ticks = 0;
                data.fly_buffer = 0.0;
                data.prev_tick_angles = Some((to.yaw, to.pitch, now_ms));
                data.last_move_packet_ms = Some(now_ms);
                data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
                return finish(violations, &data);
            }
        }

        let prev = data.location;
        let prev_angle_ms = data.last_move_packet_ms.unwrap_or(now_ms);
        let dx = to.x - prev.x;
        let dy = to.y - prev.y;
        let dz = to.z - prev.z;
        let horiz_dist = (dx * dx + dz * dz).sqrt();
        let mut any_setback = false;

        // 1-tick post-look / post-movement confirmation for Action-before-Move/Look emergency clutches & Telly bridges
        if let Some(pending) = data.pending_scaffold_place.take() {
            let recent_sneak_toggle = now_ms.saturating_sub(data.prev_sneaking_changed_ms) <= 250;
            if now_ms >= pending.placed_at_ms
                && now_ms - pending.placed_at_ms <= 75
                && post_look_faces_scaffold(
                    &pending,
                    &to,
                    data.sneaking,
                    recent_sneak_toggle,
                    data.protocol_version,
                    world,
                    blocks,
                )
            {
                data.scaffold_angle_buffer = (data.scaffold_angle_buffer - 1.0).max(0.0);
            }
        }

        // 1-tick post-look confirmation for UseEntity-before-Move/Look 180° PvP flick-hits (H8)
        if let Some(pending_atk) = data.pending_attack_fov.take() {
            if now_ms >= pending_atk.attacked_at_ms
                && now_ms - pending_atk.attacked_at_ms <= 75
                && post_look_faces_attack(
                    &pending_atk,
                    &to,
                    data.sneaking,
                    data.protocol_version,
                    world,
                    blocks,
                )
            {
                data.killaura_fov_buffer = (data.killaura_fov_buffer - 1.0).max(0.0);
            }
        }

        // 1.17+ duplicate PosRot filter: guarded behind zero-delta PosRot condition so moving
        // players never trigger an extra `has_ground_support_below_for_protocol` world scan!
        if data.protocol_version >= 755
            && has_position
            && dx.abs() < 1e-9
            && dy.abs() < 1e-9
            && dz.abs() < 1e-9
            && to.on_ground == prev.on_ground
        {
            let recent_right_click = data.last_right_click_ms > 0
                && now_ms.saturating_sub(data.last_right_click_ms) <= 50;
            let airborne_117_window = (755..=766).contains(&data.protocol_version)
                && !prev.on_ground
                && !has_ground_support_below_for_protocol(world, &prev, data.protocol_version, blocks);
            let recent_right_click_air = airborne_117_window
                && data.last_right_click_ms > 0
                && now_ms.saturating_sub(data.last_right_click_ms) <= 65;
            let confirmed_right_click = recent_right_click || recent_right_click_air;
            let can_skip_unconfirmed_dup = !confirmed_right_click
                && data.dup_posrot_count_this_tick == 0
                && data
                    .unconfirmed_dup_posrot_ms
                    .is_none_or(|ts| now_ms.saturating_sub(ts) >= 1000);
            let max_dup_posrots: u8 = if confirmed_right_click {
                4
            } else if can_skip_unconfirmed_dup {
                1
            } else {
                0
            };
            let dup_elapsed_cap_ms: u64 = if airborne_117_window
                && (confirmed_right_click || data.dup_posrot_count_this_tick == 0)
            {
                65
            } else {
                45
            };
            if data.dup_posrot_count_this_tick < max_dup_posrots
                && data
                    .last_move_packet_ms
                    .is_some_and(|last| now_ms.saturating_sub(last) < dup_elapsed_cap_ms)
            {
                if !confirmed_right_click {
                    data.unconfirmed_dup_posrot_ms = Some(now_ms);
                    data.last_dup_posrot_ms = Some(now_ms);
                }
                data.last_was_dup_posrot = true;
                data.dup_posrot_count_this_tick = data.dup_posrot_count_this_tick.saturating_add(1);
                data.prev_tick_angles = Some((prev.yaw, prev.pitch, prev_angle_ms));
                data.location.yaw = to.yaw;
                data.location.pitch = to.pitch;
                return finish(violations, &data);
            }
        }
        data.last_was_dup_posrot = false;
        data.dup_posrot_count_this_tick = 0;
        let prev_dup_ms = data.last_dup_posrot_ms.take();
        data.client_tick_counter = data.client_tick_counter.saturating_add(1);
        data.move_tick_timestamps_ms.push_back(now_ms);
        while data.move_tick_timestamps_ms.len() > 21 {
            data.move_tick_timestamps_ms.pop_front();
        }
        data.has_received_movement = true;
        data.attacks_this_client_tick.clear();
        data.blocks_broken_this_client_tick = 0;

        let move_elapsed_ms = data
            .last_move_packet_ms
            .map(|last| now_ms.saturating_sub(last) as f64)
            .unwrap_or(50.0);

        // Compute server-verified ground & environment flags before Timer/Velocity/Physics.
        // Snapshot the small local block box around `prev..to` into a stack buffer ONCE so all
        // physics/collision queries hit L1 stack memory instead of locking chunks 90–396 times.
        let proto = data.protocol_version;
        let prev_loaded = is_loc_chunks_loaded(world, &prev, blocks);
        let to_loaded = is_loc_chunks_loaded(world, &to, blocks);
        let chunks_loaded = prev_loaded && to_loaded;
        let local_volume_storage;
        let move_blocks: &dyn BlockLookup = if chunks_loaded {
            local_volume_storage = CachedBlockVolume::new_for_move(world, &prev, &to, blocks);
            &local_volume_storage
        } else {
            blocks
        };
        let eff_ping_ms = if data.has_ping_sample {
            u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
        } else {
            150
        };
        let place_win_ms = eff_ping_ms + 300;
        let break_win_ms = eff_ping_ms + 250;
        let recent_places_shard = self.recent_world_places.world_shard(world);
        let recent_breaks_shard = self.recent_world_breaks.world_shard(world);

        let (prev_real_supported, prev_broken_supported, to_real_supported, to_broken_supported) =
            if chunks_loaded {
                let (pr, pb) = has_ground_support_below_for_protocol_with_recent(
                    world,
                    &prev,
                    proto,
                    uuid,
                    recent_places_shard.as_deref(),
                    recent_breaks_shard.as_deref(),
                    now_ms,
                    place_win_ms,
                    break_win_ms,
                    move_blocks,
                );
                let (tr, tb) = has_ground_support_below_for_protocol_with_recent(
                    world,
                    &to,
                    proto,
                    uuid,
                    recent_places_shard.as_deref(),
                    recent_breaks_shard.as_deref(),
                    now_ms,
                    place_win_ms,
                    break_win_ms,
                    move_blocks,
                );
                (pr, pb, tr, tb)
            } else {
                (false, false, false, false)
            };
        let prev_supported = prev_real_supported || prev_broken_supported;
        let to_supported = to_real_supported || to_broken_supported;

        let (
            prev_h,
            to_h,
            prev_in_liq_real,
            to_in_liq_real,
            prev_in_liq_broken,
            to_in_liq_broken,
            in_climb,
            prev_in_cobweb_real,
            to_in_cobweb_real,
            in_cobweb,
        ) = if chunks_loaded {
            let prev_h = effective_body_height_for_medium(
                world,
                &prev,
                data.sneaking,
                proto,
                false,
                move_blocks,
            );
            let to_h = effective_body_height_for_medium(
                world,
                &to,
                data.sneaking,
                proto,
                false,
                move_blocks,
            );
            let (pl, pc, pweb_real) = scan_medium_flags(world, &prev, prev_h, proto, move_blocks);
            let (tl, tc, tweb_real) = scan_medium_flags(world, &to, to_h, proto, move_blocks);
            let (pl_b, pc_b, pweb_b) = if let Some(ref breaks) = recent_breaks_shard {
                scan_recent_broken_medium_flags(&prev, prev_h, uuid, breaks, now_ms, break_win_ms)
            } else {
                (false, false, false)
            };
            let (tl_b, tc_b, tweb_b) = if let Some(ref breaks) = recent_breaks_shard {
                scan_recent_broken_medium_flags(&to, to_h, uuid, breaks, now_ms, break_win_ms)
            } else {
                (false, false, false)
            };
            let climb = tc || pc || pc_b || tc_b;
            let web = pweb_real || pweb_b || tweb_real || tweb_b;
            (
                prev_h, to_h, pl, tl, pl_b, tl_b, climb, pweb_real, tweb_real, web,
            )
        } else {
            (
                1.8, 1.8, false, false, false, false, false, false, false, false,
            )
        };
        let prev_in_liq = prev_in_liq_real || prev_in_liq_broken;
        let in_liq = to_in_liq_real || to_in_liq_broken || prev_in_liq;
        if data.digging_target.is_some() {
            data.dig_saw_airborne |= !to_supported;
            data.dig_saw_water |= in_liq;
        }
        let on_ice_surface = chunks_loaded
            && (is_on_ice_1_8_9(world, &prev, move_blocks)
                || is_on_ice_1_8_9(world, &to, move_blocks));
        // Vanilla Entity.moveEntity probes block.onLanded at `floor(posY - 0.20000000298023224)`,
        // so closed bottom trapdoors (0.1875) atop Slime blocks still trigger bounce.
        let on_bouncy_surface = chunks_loaded
            && (is_standing_on(world, &prev, move_blocks, 0.21, |s| {
                is_bouncy_surface(s, proto)
            }) || is_standing_on(world, &to, move_blocks, 0.21, |s| {
                is_bouncy_surface(s, proto)
            }));
        let prev_ceil_h = if proto >= 393 && in_liq { 0.6 } else { prev_h };
        let to_ceil_h = if proto >= 393 && in_liq { 0.6 } else { to_h };
        let has_ceiling = chunks_loaded
            && (has_ceiling_above_with_height(world, &prev, prev_ceil_h, move_blocks)
                || has_ceiling_above_with_height(world, &to, to_ceil_h, move_blocks));
        let on_cancelled_ghost_raw = is_on_recent_cancelled_place(&prev, &data, now_ms)
            || is_on_recent_cancelled_place(&to, &data, now_ms);

        let prev_air_ticks = data.air_ticks;
        if to_supported {
            data.air_ticks = 0;
            data.ground_ticks = data.ground_ticks.saturating_add(1);
            data.ghost_air_ticks = 0;
            data.ghost_up_ticks = 0;
        } else {
            data.ground_ticks = 0;
            data.air_ticks = data.air_ticks.saturating_add(1);
            if on_cancelled_ghost_raw {
                data.ghost_air_ticks = data.ghost_air_ticks.saturating_add(1);
                if dy > 0.02 {
                    data.ghost_up_ticks = data.ghost_up_ticks.saturating_add(1);
                }
            }
        }
        // Bound cancelled ghost-block grace per ground contact (scaled with compensated RTT)
        // and allow at most 1 upward jump tick atop the ghost surface so Spider/hover cannot chain.
        let max_ghost_air_ticks = (eff_ping_ms.div_ceil(50) + 2).clamp(4, 12) as u8;
        let on_cancelled_ghost = on_cancelled_ghost_raw
            && data.ghost_air_ticks <= max_ghost_air_ticks
            && !(dy > 0.02 && data.ghost_up_ticks > 1);

        // H6: bounded air_ice_ticks (max 25 airborne ticks), cleared on true non-ice touchdown
        // (`to.on_ground`) so premature `to_supported` never strips ice carryover while 1-tick
        // bhop off ice still cannot retain 2.5x-4x speed indefinitely.
        let air_ice_active_this_tick = data.air_ice_ticks > 0;
        if on_ice_surface {
            data.ice_ticks = 3;
            data.air_ice_ticks = 25;
        } else {
            if data.ice_ticks > 0 {
                data.ice_ticks -= 1;
            }
            if to_supported && to.on_ground {
                data.air_ice_ticks = 0;
                data.ice_ticks = 0;
            } else if data.air_ice_ticks > 0 {
                data.air_ice_ticks -= 1;
            }
        }
        // H1: strictly decrement slime_grace_ticks every airborne tick (no upward-dy self-refresh!)
        if on_bouncy_surface {
            data.slime_grace_ticks = 4;
        } else if data.slime_grace_ticks > 0 {
            data.slime_grace_ticks -= 1;
        }
        if data.sneaking && to_supported {
            data.sneak_ticks = data.sneak_ticks.saturating_add(1);
        } else {
            data.sneak_ticks = 0;
        }

        // 2. Timer check with pause-debt catch-up accounting (absorbs GC freezes/TCP stutters
        //    strictly up to actual silence duration; NEVER disabled by KeepAlive ping!)
        if data.last_timer_server_tick == current_tick {
            data.timer_packets_this_tick = data.timer_packets_this_tick.saturating_add(1);
        } else {
            data.last_timer_server_tick = current_tick;
            data.timer_packets_this_tick = 1;
        }
        if !data.exempt
            && data.exempt_ticks == 0
            && data.movement_exempt_ticks == 0
            && data.plugin_movement_exempt_ticks == 0
            && data.timer_stall_grace_ticks == 0
        {
            if let Some(last_ms) = data.last_move_packet_ms {
                let raw_elapsed = now_ms.saturating_sub(last_ms);
                // If a tentatively skipped 1.17+ duplicate PosRot was actually part of a steady
                // stationary Timer stream (e.g. 30ms/35ms intervals), retroactively split and
                // account both sub-intervals into Timer.
                let intervals: [Option<f64>; 2] = if let Some(dup_ms) = prev_dup_ms {
                    let suspicious_dup_split = data.unconfirmed_dup_posrot_ms.is_some()
                        && dup_ms >= last_ms
                        && now_ms >= dup_ms
                        && (((raw_elapsed as f64) > 68.0 && now_ms - dup_ms <= 42)
                            || ((raw_elapsed as f64) > 54.0
                                && dup_ms - last_ms >= 22
                                && now_ms - dup_ms <= 38));
                    if suspicious_dup_split {
                        [
                            Some((dup_ms - last_ms) as f64),
                            Some((now_ms - dup_ms) as f64),
                        ]
                    } else {
                        [Some(raw_elapsed as f64), None]
                    }
                } else {
                    [Some(raw_elapsed as f64), None]
                };

                for elapsed_ms in intervals.into_iter().flatten() {
                    if now_ms > data.timer_pause_credit_expires_ms {
                        data.timer_pause_credit_ms = 0.0;
                    }
                    if elapsed_ms >= 150.0 {
                        // H9: pause credit alone fully compensates the pause (no double-counted -= 50ms!)
                        let credit = (elapsed_ms - 50.0).min(4000.0);
                        data.timer_pause_credit_ms =
                            (data.timer_pause_credit_ms + credit).min(4000.0);
                        data.timer_pause_credit_expires_ms = now_ms.saturating_add(3000);
                    } else {
                        let delta = 46.5 - elapsed_ms;
                        if delta > 0.0 && data.timer_pause_credit_ms > 0.0 {
                            let absorbed = delta.min(data.timer_pause_credit_ms);
                            data.timer_pause_credit_ms -= absorbed;
                            let rem = delta - absorbed;
                            data.timer_balance_ms =
                                (data.timer_balance_ms + rem).clamp(-1000.0, 400.0);
                        } else {
                            data.timer_balance_ms =
                                (data.timer_balance_ms + delta).clamp(-1000.0, 400.0);
                        }
                    }
                }
                if data.timer_balance_ms >= 200.0 {
                    data.timer_balance_ms -= 120.0;
                    if data.last_timer_violation_tick != Some(current_tick) {
                        data.last_timer_violation_tick = Some(current_tick);
                        let bal = data.timer_balance_ms;
                        let safe_supported = has_ground_support_below_for_protocol(
                            world,
                            &data.last_safe_ground,
                            proto,
                            move_blocks,
                        );
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::Timer,
                            1.5,
                            safe_supported && to_supported,
                            if self.is_en() {
                                format!("Sustained abnormal packet rate (balance={bal:.1}ms)")
                            } else {
                                format!("持续发包速率异常 (时间余额={bal:.1}ms)")
                            },
                        ) {
                            any_setback |= v.setback_to.is_some();
                            violations.push(v);
                        }
                    }
                }
            }
        } else if let Some(last_ms) = data.last_move_packet_ms {
            let elapsed_ms = now_ms.saturating_sub(last_ms) as f64;
            if elapsed_ms >= 150.0 {
                if now_ms > data.timer_pause_credit_expires_ms {
                    data.timer_pause_credit_ms = 0.0;
                }
                let credit = (elapsed_ms - 50.0).min(4000.0);
                data.timer_pause_credit_ms = (data.timer_pause_credit_ms + credit).min(4000.0);
                data.timer_pause_credit_expires_ms = now_ms.saturating_add(3000);
            }
        }
        data.last_move_packet_ms = Some(now_ms);

        // Capture pending KB presence BEFORE Velocity pops verified entries so the arrival tick
        // itself always retains the active decaying KB velocity envelope.
        let had_pending_kb = !data.pending_knockbacks.is_empty();
        let mut consumed_kb_grace: u32 = 0;

        // 3. Velocity (AntiKB) verification against pending knockbacks
        //    (C2: never disabled above max_ping_for_strict_checks_ms; scales wait window with
        //    capped ping and uses slightly looser compliance margin for high-ping jitter)
        if !data.pending_knockbacks.is_empty() {
            let velocity_high_ping =
                data.has_ping_sample && data.ping_ms > cfg.max_ping_for_strict_checks_ms;
            let skip_kb = data.exempt
                || data.exempt_ticks > 0
                || data.movement_exempt_ticks > 0
                || data.plugin_movement_exempt_ticks > 0
                || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator)
                || (data.allow_flying && data.is_flying)
                || in_liq
                || in_cobweb
                || in_climb;

            let mut velocity_flagged = false;
            let mut kb_detail = String::new();

            if skip_kb {
                // Do NOT wipe or shrink existing kb_grace_ticks when skipping Velocity
                // (e.g., water, cobweb, ladder, creative/exempt).
                data.pending_knockbacks.clear();
            } else {
                let speed_amp = f64::from(data.speed_amplifier);
                let tick_hit_slowdown = data.last_attack_ms > 0
                    && now_ms >= data.last_attack_ms
                    && now_ms - data.last_attack_ms <= 120;
                let vy_ratio = if velocity_high_ping { 0.25 } else { 0.40 };
                let horiz_ratio = if velocity_high_ping { 0.30 } else { 0.45 };

                // Compact `pending_knockbacks` in-place without allocating a fresh VecDeque.
                let pending_count = data.pending_knockbacks.len();
                for _ in 0..pending_count {
                    let Some(mut kb) = data.pending_knockbacks.pop_front() else {
                        break;
                    };
                    if kb.last_observed_tick != Some(current_tick) {
                        kb.ticks_elapsed = kb.ticks_elapsed.saturating_add(1);
                        kb.last_observed_tick = Some(current_tick);
                    }
                    kb.max_observed_dy = kb.max_observed_dy.max(dy);
                    if kb.expected_horiz > 1e-4 {
                        let proj = (dx * kb.vx + dz * kb.vz) / kb.expected_horiz;
                        kb.max_observed_horiz_proj = kb.max_observed_horiz_proj.max(proj);
                    }
                    kb.vy_blocked_by_ceiling |= has_ceiling;
                    kb.horiz_blocked_by_wall |=
                        is_blocked_in_direction(world, &prev, kb.vx, kb.vz, move_blocks)
                            || is_blocked_in_direction(world, &to, kb.vx, kb.vz, move_blocks);
                    // Grant jump-reset credit on an authentic ground jump takeoff (including Jump
                    // Boost and ceiling-clamped jumps) even when `kb.vy` is near jump velocity.
                    let expected_jump = 0.42 + 0.1 * f64::from(data.jump_amplifier);
                    let tick_jump_reset = prev_supported
                        && ((dy >= expected_jump - 0.005 && (dy - expected_jump).abs() < 0.025)
                            || (dy > 0.0 && has_ceiling));
                    kb.observed_jump_reset |= tick_jump_reset;
                    kb.observed_hit_slowdown |= tick_hit_slowdown;

                    let kb_max_counter = 0.135 * (1.0 + 0.2 * speed_amp)
                        + if kb.observed_jump_reset { 0.20 } else { 0.0 };
                    let kb_hit_slowdown = if kb.observed_hit_slowdown { 0.6 } else { 1.0 };
                    let eff_horiz = kb.expected_horiz * kb_hit_slowdown;
                    let vy_ok = kb.vy <= 0.05
                        || kb.max_observed_dy >= kb.vy * vy_ratio
                        || kb.vy_blocked_by_ceiling;
                    let horiz_ok = eff_horiz <= kb_max_counter + 0.08
                        || kb.max_observed_horiz_proj >= (eff_horiz - kb_max_counter) * horiz_ratio
                        || kb.horiz_blocked_by_wall;

                    if vy_ok && horiz_ok {
                        consumed_kb_grace = consumed_kb_grace.max(kb_decay_ticks(kb.expected_horiz));
                        let min_rtt_ticks = if data.has_ping_sample {
                            data.ping_ms.min(MAX_COMPENSATED_PING_U32) / 50
                        } else {
                            2
                        };
                        let max_jump_dy_vel = 0.43 + f64::from(data.jump_amplifier) * 0.105;
                        if kb.vy > 0.05
                            && kb.ticks_elapsed > min_rtt_ticks
                            && kb.max_observed_dy >= kb.vy * 0.85
                            && !(prev_supported && dy <= max_jump_dy_vel)
                        {
                            if let Some(idx) = data.pending_vertical_kbs.iter().position(|vkb| {
                                !vkb.is_additive && (vkb.vy - kb.vy).abs() < 0.05
                            }) {
                                data.pending_vertical_kbs.remove(idx);
                            }
                        }
                        continue; // Verified knockback taken!
                    }

                    if kb.ticks_elapsed >= kb.max_wait_ticks {
                        velocity_flagged = true;
                        kb_detail = if self.is_en() {
                            format!(
                                "Ignored knockback expected=(horiz={:.2}, vy={:.2}) actual=(horiz={:.2}, vy={:.2})",
                                kb.expected_horiz, kb.vy, kb.max_observed_horiz_proj, kb.max_observed_dy
                            )
                        } else {
                            format!(
                                "未响应击退位移 预期=(水平={:.2}, vy={:.2}) 实际=(水平={:.2}, vy={:.2})",
                                kb.expected_horiz, kb.vy, kb.max_observed_horiz_proj, kb.max_observed_dy
                            )
                        };
                    } else {
                        data.pending_knockbacks.push_back(kb);
                    }
                }
            }
            if consumed_kb_grace > 0 {
                data.kb_grace_ticks = data.kb_grace_ticks.max(consumed_kb_grace);
            }

            if velocity_flagged {
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::Velocity,
                    2.0,
                    false,
                    kb_detail,
                ) {
                    violations.push(v);
                }
            }
        }

        // Check exemption / creative / spectator / unloaded chunks before movement physics checks
        let creative_or_spec = matches!(data.gamemode, GameMode::Creative | GameMode::Spectator);
        let fly_potion_exempt_early =
            data.levitation_amplifier > 0 || data.slow_falling_amplifier > 0;
        let is_explicitly_exempt = data.exempt
            || data.exempt_ticks > 0
            || data.movement_exempt_ticks > 0
            || data.plugin_movement_exempt_ticks > 0;
        let unloaded_kb_h = if data.kb_grace_ticks > 0 || !data.pending_knockbacks.is_empty() {
            data.kb_horiz_allowance
        } else {
            0.0
        };
        let unloaded_kb_v = if data.kb_grace_ticks > 0 || !data.pending_vertical_kbs.is_empty() {
            data.kb_vy_allowance
        } else {
            0.0
        };
        let legit_unloaded_exemption = if chunks_loaded {
            false
        } else if !prev_loaded {
            // Already inside an unloaded chunk: vanilla 1.13+ freezes (0,0,0), 1.8.9 sinks (-0.1)
            dy <= 0.05 + unloaded_kb_v && dy >= -4.2 && horiz_dist <= 1.2 + unloaded_kb_h
        } else {
            // Crossing from a loaded chunk into an adjacent unloaded chunk: block arbitrary teleport / OOM DoS!
            let jump_bonus = 0.105 * f64::from(data.jump_amplifier);
            horiz_dist <= 2.5 + unloaded_kb_h
                && dy <= 0.65 + jump_bonus + unloaded_kb_v
                && dy >= -4.5
        };

        if !chunks_loaded && !legit_unloaded_exemption && !is_explicitly_exempt && !creative_or_spec
        {
            // Add at least `setback_vl` on egregious unloaded-chunk teleport/fly so the very first
            // packet is cancelled & set back BEFORE `stream_chunks_around` can generate chunks!
            let unloaded_vl = cfg.check(CheckType::Fly).setback_vl.max(2.0);
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::Fly,
                unloaded_vl,
                true,
                if self.is_en() {
                    format!("Invalid movement into unloaded chunk horiz={horiz_dist:.2} dy={dy:.2}")
                } else {
                    format!(
                        "非法跨未加载区块移动 horiz={horiz_dist:.2} dy={dy:.2}"
                    )
                },
            ) {
                violations.push(v);
            }
            data.prev_tick_angles = Some((prev.yaw, prev.pitch, prev_angle_ms));
            return finish(violations, &data);
        }

        if is_explicitly_exempt || (!chunks_loaded && (legit_unloaded_exemption || creative_or_spec))
        {
            if chunks_loaded
                && to_real_supported
                && !is_inside_full_cube(
                    world,
                    &to,
                    data.sneaking,
                    data.protocol_version,
                    in_liq,
                    move_blocks,
                )
            {
                data.last_safe_ground = to;
            }
            data.prev_location = Some(prev);
            data.location = to;
            data.velocity = (dx, dy, dz);
            data.predicted_vy = dy;
            data.prev_horiz_speed = horiz_dist;
            data.was_just_landed = !prev_supported && to_supported;
            data.prev_supported_last = to_supported;
            data.prev_ceiling = has_ceiling;
            data.prev_tick_in_liquid = in_liq;
            data.prev_tick_liquid_vy = dy.clamp(-3.92, 0.45);
            data.prev_tick_fly_potion = fly_potion_exempt_early;
            data.prev_tick_fly_potion_vy = dy.clamp(-3.92, 1.5);
            data.prev_tick_unloaded_chunk = !chunks_loaded;
            data.prev_tick_unloaded_vy = dy.clamp(-0.20, 0.05);
            data.prev_tick_edge_landed = false;
            data.prev_was_high_speed_graze = false;
            data.skipped_apex_dy = 0.0;
            data.skipped_apex_ticks = 0;
            data.prev_tick_angles = Some((prev.yaw, prev.pitch, prev_angle_ms));
            data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
            return finish(violations, &data);
        }

        let kb_active = had_pending_kb
            || data.kb_grace_ticks > 0
            || !data.pending_knockbacks.is_empty()
            || !data.pending_vertical_kbs.is_empty();
        let kb_air_tail = !kb_active && !to_supported && data.kb_horiz_allowance >= 0.02;
        if !kb_active {
            if !kb_air_tail {
                data.kb_horiz_allowance = 0.0;
            }
            data.kb_vy_allowance = 0.0;
            data.kb_envelope_wait_ticks = 0;
            data.kb_impulse_applied = false;
        }
        let cur_kb_horiz = if kb_active || kb_air_tail {
            data.kb_horiz_allowance
        } else {
            0.0
        };
        let cur_kb_vy = if kb_active { data.kb_vy_allowance } else { 0.0 };
        let mut kb_impulse_triggered_now = false;

        // 4. Phase check (applies even in Creative, skipped only in Spectator;
        //    exempts recently placed world blocks within capped eff_ping + 300ms, tracks per-block
        //    penetration depth, and relaxes diagonal corner-clip polylines ONLY within the
        //    decaying KB velocity envelope)
        let mut phase_to_inside: Option<(bool, f64)> = None;
        if data.gamemode != GameMode::Spectator {
            let eff_ping_ms = if data.has_ping_sample {
                u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
            } else {
                100
            };
            let kb_phase_relax_dist = if kb_active && (cur_kb_horiz > 0.0 || cur_kb_vy > 0.0) {
                cur_kb_horiz.hypot(cur_kb_vy) + 1.5
            } else {
                0.0
            };
            let (phase_result, to_has_hits, phase_height_used) = check_phase_detailed_ex(
                world,
                &prev,
                &to,
                data.sneaking,
                data.protocol_version,
                in_liq,
                kb_phase_relax_dist,
                recent_places_shard.as_deref(),
                now_ms,
                eff_ping_ms + 300,
                move_blocks,
            );
            phase_to_inside = Some((to_has_hits, phase_height_used));
            let trigger_phase = match phase_result {
                PhaseResult::DeepPhase => {
                    data.phase_buffer = 0.0;
                    true
                }
                PhaseResult::ShallowClip => {
                    data.phase_buffer += 1.0;
                    if data.phase_buffer >= 2.0 {
                        data.phase_buffer = 1.0;
                        true
                    } else {
                        false
                    }
                }
                PhaseResult::StillInside => {
                    // H2: do NOT decay phase_buffer while still intersecting any solid full cube
                    false
                }
                PhaseResult::Clean => {
                    data.phase_buffer = (data.phase_buffer - 0.5).max(0.0);
                    false
                }
            };
            if trigger_phase {
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::Phase,
                    2.0,
                    true,
                    if self.is_en() {
                        format!(
                            "Phased into solid block ({:.2},{:.2},{:.2}) -> ({:.2},{:.2},{:.2})",
                            prev.x, prev.y, prev.z, to.x, to.y, to.z
                        )
                    } else {
                        format!(
                            "穿入实体方块 ({:.2},{:.2},{:.2}) -> ({:.2},{:.2},{:.2})",
                            prev.x, prev.y, prev.z, to.x, to.y, to.z
                        )
                    },
                ) {
                    any_setback |= v.setback_to.is_some();
                    violations.push(v);
                }
            }
        }

        let flight_exempt = creative_or_spec || (data.allow_flying && data.is_flying);
        let fly_potion_exempt_now =
            data.levitation_amplifier > 0 || data.slow_falling_amplifier > 0;
        let post_tp_zero_vy_this_tick = std::mem::take(&mut data.post_tp_zero_vy_pending);
        let prev_edge_landed_this_tick = std::mem::take(&mut data.prev_tick_edge_landed);
        let prev_was_high_speed_graze_this_tick =
            std::mem::take(&mut data.prev_was_high_speed_graze);
        let mut edge_landed_now = false;
        let mut high_speed_graze_now = false;
        if !flight_exempt {
            let slime_exempt = on_bouncy_surface || data.slime_grace_ticks > 0;
            let levitation_exempt = data.levitation_amplifier > 0;
            let slow_falling_active = data.slow_falling_amplifier > 0 && !levitation_exempt;
            let fly_potion_exempt = fly_potion_exempt_now;
            let liquid_exit_transition = data.prev_tick_in_liquid && !in_liq;
            let fly_potion_exit_transition = data.prev_tick_fly_potion && !fly_potion_exempt;
            let graze_midair_cont =
                prev_was_high_speed_graze_this_tick && !to.on_ground && !to_supported;

            // Compute pending vertical KB allowance (supports additive explosion + jump, double-TNT,
            // and pre-KB sprint-jump without premature `kb_impulse_applied` poisoning).
            let (pending_add_pos_vy, pending_max_rep_vy) =
                pending_vertical_kb_upward_bounds(&data.pending_vertical_kbs);
            let step_kb_vy = cur_kb_vy
                .max(pending_max_rep_vy + 0.10)
                .max(if pending_add_pos_vy > 0.0 {
                    pending_add_pos_vy + data.predicted_vy.max(0.0).max(0.45)
                } else {
                    0.0
                });

            // 5. Step check (geometry-verified single-tick / split-step upward displacement > max_step,
            //    bounded by decaying/pending KB vertical envelope rather than unconditional kb_exempt)
            let max_step = 0.625 + (data.jump_amplifier as f64) * 0.15 + step_kb_vy;
            let midair_gravity_decel = (!prev_supported || prev_was_high_speed_graze_this_tick)
                && !to.on_ground
                && data.predicted_vy > 0.0
                && dy <= (data.predicted_vy - 0.08) * MC_GRAVITY_DRAG + 0.06;
            if !in_climb
                && !in_liq
                && !in_cobweb
                && !slime_exempt
                && !midair_gravity_decel
                && !(liquid_exit_transition && dy <= 0.35)
                && !fly_potion_exit_transition
                && !levitation_exempt
                && !(on_cancelled_ghost && dy <= max_step)
                && dy > 0.0
            {
                let mut step_violation = dy > max_step;
                if to.on_ground {
                    let prev_exact =
                        has_exact_surface_at_y_for_protocol(world, &prev, proto, move_blocks)
                            || recent_breaks_shard.as_deref().is_some_and(|shard| {
                                has_exact_recent_broken_surface_at_y(
                                    &prev,
                                    proto,
                                    0.03,
                                    uuid,
                                    shard,
                                    now_ms,
                                    break_win_ms,
                                )
                            });
                    let to_exact =
                        has_exact_surface_at_y_for_protocol(world, &to, proto, move_blocks);
                    if prev_exact && to_exact && horiz_dist > 1e-6 {
                        // Legitimate step-up between two real physical surfaces (stairs/slabs/beds)
                        data.step_up_accum = dy;
                    } else {
                        data.step_up_accum += dy;
                    }
                    data.last_step_up_ms = now_ms;
                    data.step_up_ticks = 4;
                    if data.step_up_accum > max_step {
                        step_violation = true;
                    }
                } else {
                    data.step_up_accum = 0.0;
                    data.step_up_ticks = 0;
                }
                if step_violation {
                    let observed = dy.max(data.step_up_accum);
                    data.step_up_accum = 0.0;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::Step,
                        2.0,
                        true,
                        if self.is_en() {
                            format!("Single-tick vertical step dy={observed:.3} > max={max_step:.3}")
                        } else {
                            format!("单Tick垂直跨步 dy={observed:.3} > 上限={max_step:.3}")
                        },
                    ) {
                        any_setback |= v.setback_to.is_some();
                        violations.push(v);
                    }
                }
            } else {
                data.step_up_accum = 0.0;
                data.step_up_ticks = 0;
            }

            // 6. Fly check (gravity simulation, hover/Jesus, Low-Fly, Low-Gravity drift,
            //    2-tick wall-climb boost, FastFall, and pending/decaying KB vertical envelope)
            let prev_pred_vy = data.predicted_vy;
            let max_jump_dy = 0.43 + (data.jump_amplifier as f64) * 0.105;
            let max_step_jump_dy = 0.625 + (data.jump_amplifier as f64) * 0.105;
            let legacy_kb_jump_dy = if !data.kb_impulse_applied && cur_kb_vy > 0.0 {
                cur_kb_vy + 0.08
            } else {
                0.0
            };
            let eff_max_jump_dy = max_jump_dy
                .max(legacy_kb_jump_dy)
                .max(if pending_max_rep_vy > 0.0 {
                    pending_max_rep_vy + 0.10
                } else {
                    0.0
                })
                .max(if pending_add_pos_vy > 0.0 {
                    max_jump_dy + pending_add_pos_vy + 0.12
                } else {
                    0.0
                });
            if !in_climb
                && !in_liq
                && !in_cobweb
                && !slime_exempt
                && !levitation_exempt
                && !on_cancelled_ghost
            {
                let zero_clamp = if data.protocol_version >= 107 {
                    0.003
                } else {
                    0.005
                };
                let mut expected_vy_for_log = 0.0;
                let mut landed_boost_flagged = false;
                let can_takeoff =
                    (prev_supported && !graze_midair_cont) || prev_edge_landed_this_tick;
                if can_takeoff && !to_supported {
                    data.skipped_apex_dy = 0.0;
                    data.skipped_apex_ticks = 0;
                    expected_vy_for_log = eff_max_jump_dy;
                    let has_adj_step = horiz_dist > 0.01
                        && (has_adjacent_step_surface(world, &prev, prev.y, proto, move_blocks)
                            || has_adjacent_step_surface(world, &to, prev.y, proto, move_blocks));
                    let step_jump_ok = dy <= max_step_jump_dy && has_adj_step;
                    let step_slide_off = to.on_ground && dy <= max_step && has_adj_step;
                    let edge_slide_off_takeoff = to.on_ground
                        && dy <= 0.0
                        && horiz_dist > 0.001
                        && {
                            let pre_xz_loc = Location::new(prev.x, to.y, prev.z, to.yaw, to.pitch, true);
                            has_exact_surface_at_y_for_protocol(world, &pre_xz_loc, proto, move_blocks)
                        };
                    if edge_slide_off_takeoff {
                        // Landed on a surface edge during Y-collision (zeroing motionY & setting
                        // on_ground=true) then slid past the edge during XZ-collision.
                        edge_landed_now = true;
                        data.predicted_vy = 0.0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                    } else if dy > eff_max_jump_dy && !step_slide_off && !step_jump_ok {
                        // Tolerate at most a single <= 0.56 on_ground tick (legacy synthetic slab
                        // tests) with predicted_vy reset to 0.0 so a 2.54-block HighJump can never
                        // launch; any follow-up air tick or dy > 0.56 flags immediately!
                        if to.on_ground && dy <= 0.56 && dy <= max_step {
                            data.fly_buffer += 1.0;
                        } else {
                            data.fly_buffer += 2.0;
                        }
                        data.predicted_vy = 0.0;
                    } else if step_slide_off && dy > eff_max_jump_dy {
                        // Stepped up onto a ledge and slid past the edge in XZ: client zeroed motionY
                        data.predicted_vy = 0.0;
                    } else if step_jump_ok && dy <= max_step_jump_dy && dy > eff_max_jump_dy {
                        data.predicted_vy = dy.min(max_jump_dy);
                    } else {
                        if dy > max_jump_dy {
                            let consumed = consume_pending_vertical_kb_takeoff(
                                &mut data.pending_vertical_kbs,
                                dy,
                                max_jump_dy,
                            );
                            if consumed || (!data.kb_impulse_applied && cur_kb_vy > 0.0) {
                                kb_impulse_triggered_now = true;
                            }
                        }
                        data.predicted_vy = dy;
                    }
                } else if !can_takeoff && !to_supported {
                    // Vanilla applies gravity `(vy - gravity) * 0.9800000190734863` at end of tick N
                    // (0.01 when Slow Falling & descending, 0.08 otherwise), then clamps
                    // `|motionY| < zero_clamp` (0.005 on 1.8.9, 0.003 on 1.9+) to 0.0 before move.
                    let gravity = if slow_falling_active && data.predicted_vy <= 0.0 {
                        0.01
                    } else {
                        0.08
                    };
                    let raw_expected_vy = (data.predicted_vy - gravity) * MC_GRAVITY_DRAG;
                    let expected_vy = if raw_expected_vy.abs() < zero_clamp {
                        0.0
                    } else {
                        raw_expected_vy
                    };
                    expected_vy_for_log = expected_vy;
                    let diff = dy - expected_vy;

                    // 1-tick post-teleport/setback vanilla client `motionY = 0.0` before gravity
                    let post_tp_zero_ok = post_tp_zero_vy_this_tick && dy.abs() < 1e-4;

                    // 1-tick unloaded-chunk -> loaded-chunk transition: client moves with pre-existing
                    // unloaded motionY (0.0 on 1.13+, -0.1 / -0.098 on 1.8.9) before air gravity resumes.
                    let unloaded_exit_ok = data.prev_tick_unloaded_chunk && {
                        let pvy = data.prev_tick_unloaded_vy.clamp(-0.20, 0.05);
                        (dy - pvy).abs() <= 0.03
                            || (dy - pvy * MC_GRAVITY_DRAG).abs() <= 0.03
                            || (dy - (-0.0784)).abs() <= 0.03
                            || dy.abs() < 1e-4
                    };

                    // Vanilla Entity.moveEntity resolves Y collision at (prev.x, to.y, prev.z) BEFORE XZ:
                    // hitting a slab/ledge top clamps motionY=0 & on_ground=true, then XZ slides past the edge.
                    let edge_slide_off_landing = to.on_ground
                        && dy <= 0.0
                        && dy > expected_vy - 0.01
                        && horiz_dist > 0.001
                        && {
                            let pre_xz_loc = Location::new(prev.x, to.y, prev.z, to.yaw, to.pitch, true);
                            has_exact_surface_at_y_for_protocol(world, &pre_xz_loc, proto, move_blocks)
                        };

                    // Vanilla 1.8.9–1.13.2 (MC-14069) descending air-landing step-up snap: falling onto
                    // a lower floor adjacent to a strictly higher step surface can snap back to prev.y.
                    let legacy_step_snap_landing = proto < 477
                        && to.on_ground
                        && dy.abs() < 1e-4
                        && expected_vy < 0.0
                        && horiz_dist > 0.01
                        && has_reachable_landing_floor_below(world, &prev, expected_vy, prev.y, proto, move_blocks)
                            .is_some_and(|floor_y| {
                                let step_min_y = (floor_y + 0.05).max(prev.y - 0.03);
                                has_adjacent_step_surface_in_range(world, &prev, step_min_y, prev.y + 0.605, proto, move_blocks)
                                    || has_adjacent_step_surface_in_range(world, &to, step_min_y, prev.y + 0.605, proto, move_blocks)
                            });

                    // 1-tick water/lava exit transition: client ran liquid drag (`* 0.8 - 0.02` or
                    // `* 0.5 - 0.02`) or shoreline wall-climb (`+0.30`) at end of previous tick.
                    let liquid_exit_ok = liquid_exit_transition && {
                        let pvy = data.prev_tick_liquid_vy.clamp(-3.92, 0.45);
                        let drag_lo = (pvy * 0.5 - 0.06).min(pvy * 0.8 - 0.06);
                        let drag_hi = (pvy * 0.8 + 0.06).max(0.05);
                        let wall_climb_ok = dy > 0.0
                            && dy <= 0.32
                            && has_adjacent_horizontal_solid(world, &prev, &to, proto, move_blocks);
                        (drag_lo..=drag_hi).contains(&dy) || wall_climb_ok
                    };

                    // 1-tick Levitation / Slow Falling exit transition: client precomputed motionY
                    // on the last active tick before air gravity resumed.
                    let fly_potion_exit_ok = fly_potion_exit_transition && {
                        let pvy = data.prev_tick_fly_potion_vy.clamp(-3.92, 1.5);
                        let lo = (pvy - 0.15).min(-0.15);
                        let hi = (pvy + 0.08).max(0.15);
                        (lo..=hi).contains(&dy)
                    };

                    // Ceiling collision clamps upward motionY to 0, yielding -0.0784 on the next tick.
                    // Require `predicted_vy > 0.0` so falling players under overhangs cannot glide!
                    let post_ceiling_fall = has_ceiling
                        && data.predicted_vy > 0.0
                        && (dy - (-0.0784)).abs() <= 0.03;
                    let ceiling_clamped = has_ceiling
                        && data.predicted_vy > 0.0
                        && (
                            (-0.085..=0.08).contains(&dy)
                            || (dy > 0.0 && dy < expected_vy - 0.005 && dy <= max_jump_dy)
                        );

                    // Mid-air KB impulse arrival (supports upward replace/additive, double-TNT, and
                    // overhead downward explosion blasts without false-flagging FastFall).
                    let kb_midair_up_legacy = !data.kb_impulse_applied
                        && cur_kb_vy > 0.0
                        && dy <= cur_kb_vy + 0.08
                        && dy >= expected_vy - 0.30;

                    // Accumulated 0.03 skipped apex tick match (1.8.9 & 1.9+)
                    let skipped_apex_sum_match = if data.skipped_apex_ticks > 0
                        && (dy - (data.skipped_apex_dy + expected_vy)).abs() <= 0.06
                    {
                        Some(expected_vy)
                    } else {
                        None
                    };

                    // 1.9+ 0.03 apex position-skip combines 2 ticks of gravity into one Pos packet
                    // (must have `has_position && dy.abs() > 1e-6` so stationary `has_position=false`
                    // packets are never hijacked, and require `diff.abs() > 0.025 && two_err < diff.abs()`
                    // so exact unskipped 1-tick moves with `expected_vy in [0.018, 0.035]` are untouched!).
                    let two_tick_apex_match = if has_position
                        && dy.abs() > 1e-6
                        && data.protocol_version >= 107
                        && (move_elapsed_ms >= 70.0 || expected_vy.abs() <= 0.035)
                        && data.predicted_vy.abs() < 0.14
                        && diff.abs() > 0.025
                    {
                        let raw_2 = (expected_vy - 0.08) * MC_GRAVITY_DRAG;
                        let expected_2_vel = if raw_2.abs() < zero_clamp { 0.0 } else { raw_2 };
                        let expected_2_sum = expected_vy + expected_2_vel;
                        let two_err = (dy - expected_2_sum).abs();
                        if two_err <= 0.06 && two_err < diff.abs() {
                            Some(expected_2_vel)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let prev_pred_vy = data.predicted_vy;
                    if post_tp_zero_ok {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.predicted_vy = 0.0;
                    } else if edge_slide_off_landing || legacy_step_snap_landing {
                        edge_landed_now = true;
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = 0.0;
                    } else if unloaded_exit_ok || liquid_exit_ok || fly_potion_exit_ok {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = dy;
                    } else if (diff > 0.06
                        && (consume_pending_vertical_kb_midair_up(
                            &mut data.pending_vertical_kbs,
                            dy,
                            prev_pred_vy,
                            expected_vy,
                        ) || kb_midair_up_legacy))
                        || (diff < -0.30
                            && dy < -0.65
                            && consume_pending_vertical_kb_midair_down(
                                &mut data.pending_vertical_kbs,
                                dy,
                                expected_vy,
                            ))
                    {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        kb_impulse_triggered_now = true;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = dy;
                    } else if dy > eff_max_jump_dy && diff > 0.06 {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer += 2.0;
                        data.predicted_vy = expected_vy;
                    } else if post_ceiling_fall {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = dy;
                    } else if ceiling_clamped {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = 0.0;
                    } else if let Some(next_vy) = skipped_apex_sum_match {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = next_vy;
                    } else if let Some(next_vy) = two_tick_apex_match {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = next_vy;
                    } else if horiz_dist == 0.0
                        && dy == 0.0
                        && data.predicted_vy.abs() < 0.12
                        && expected_vy.abs() < 0.09
                        && data.skipped_apex_ticks < if slow_falling_active { 4 } else { 2 }
                        && (!has_position || data.protocol_version < 107 || expected_vy.abs() < 0.04)
                    {
                        // Tolerate vanilla 0.03 stationary apex position-skip ticks (up to 2 ticks)
                        // and accumulate the unsent delta so the next Pos packet matches cleanly.
                        data.skipped_apex_dy += expected_vy;
                        data.skipped_apex_ticks = data.skipped_apex_ticks.saturating_add(1);
                        data.predicted_vy = expected_vy;
                    } else if diff > 0.06 {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer += if diff > 0.30 { 1.5 } else { 1.0 };
                        data.predicted_vy = expected_vy;
                    } else if diff < -0.30 && dy < -0.65 {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer += 1.0;
                        data.predicted_vy = expected_vy;
                    } else if diff > 0.005 {
                        // M5: do NOT sync `predicted_vy = dy` on positive drift in (0.005, 0.06]
                        // so +0.0299/tick low-gravity cannot compound into a 1.91-block high-jump!
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.predicted_vy = expected_vy;
                    } else {
                        data.skipped_apex_dy = 0.0;
                        data.skipped_apex_ticks = 0;
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                        data.predicted_vy = dy;
                    }
                } else if !prev_supported && to_supported && dy > 0.0 {
                    // H10: landing on a higher surface from mid-air still obeys gravity; catches
                    // 2-tick 1.0-block wall climb (+0.42 then +0.58) that evaded Step & Fly!
                    // Exempt genuine vanilla descending air-landing step-ups (`Entity.moveEntity`:
                    // `flag1 = this.onGround || (d7 != y && d7 < 0.0)` allows stepping up <= 0.6
                    // onto an adjacent slab/stair/bed/fence on the exact same tick as hitting a
                    // lower floor while falling).
                    data.skipped_apex_dy = 0.0;
                    data.skipped_apex_ticks = 0;
                    let gravity_h10 = if slow_falling_active && data.predicted_vy <= 0.0 {
                        0.01
                    } else {
                        0.08
                    };
                    let raw_expected_vy = (data.predicted_vy - gravity_h10) * MC_GRAVITY_DRAG;
                    let expected_vy = if raw_expected_vy.abs() < zero_clamp {
                        0.0
                    } else {
                        raw_expected_vy
                    };
                    expected_vy_for_log = expected_vy;
                    let air_landing_step_up_ok = expected_vy < 0.0
                        && to.on_ground
                        && horiz_dist > 0.01
                        && has_exact_surface_at_y_for_protocol(world, &to, proto, move_blocks)
                        && has_reachable_landing_floor_below(
                            world,
                            &prev,
                            expected_vy,
                            to.y,
                            proto,
                            move_blocks,
                        )
                        .is_some();
                    let edge_landed_step_or_jump_ok = prev_edge_landed_this_tick
                        && prev.on_ground
                        && ((to.on_ground
                            && dy <= max_step
                            && horiz_dist > 0.01
                            && has_exact_surface_at_y_for_protocol(world, &to, proto, move_blocks))
                            || dy <= eff_max_jump_dy);
                    let prev_pred_vy = data.predicted_vy;
                    let kb_land_ok = if dy > expected_vy + 0.08
                        && !air_landing_step_up_ok
                        && !edge_landed_step_or_jump_ok
                    {
                        consume_pending_vertical_kb_midair_up(
                            &mut data.pending_vertical_kbs,
                            dy,
                            prev_pred_vy,
                            expected_vy,
                        ) || (!data.kb_impulse_applied
                            && cur_kb_vy > 0.0
                            && dy <= cur_kb_vy + 0.08)
                    } else {
                        false
                    };
                    let high_speed_graze = !to.on_ground
                        && dy > 0.25
                        && data.predicted_vy > 0.35
                        && (dy - expected_vy).abs() <= 0.06;
                    if high_speed_graze {
                        high_speed_graze_now = true;
                        data.predicted_vy = if dy - expected_vy > 0.005 {
                            expected_vy
                        } else {
                            dy
                        };
                        data.fly_buffer = (data.fly_buffer - 0.35).max(0.0);
                    } else if air_landing_step_up_ok
                        || edge_landed_step_or_jump_ok
                        || kb_land_ok
                        || liquid_exit_transition
                        || fly_potion_exit_transition
                    {
                        if kb_land_ok {
                            kb_impulse_triggered_now = true;
                        }
                        data.predicted_vy = if edge_landed_step_or_jump_ok && !to.on_ground && dy > 0.25 {
                            dy
                        } else {
                            0.0
                        };
                        data.fly_buffer = (data.fly_buffer - 0.5).max(0.0);
                    } else if dy > expected_vy + 0.08 {
                        landed_boost_flagged = true;
                        data.fly_buffer += if dy - expected_vy > 0.18 { 2.0 } else { 1.0 };
                        data.predicted_vy = 0.0;
                    } else {
                        data.predicted_vy = 0.0;
                        data.fly_buffer = (data.fly_buffer - 0.5).max(0.0);
                    }
                } else {
                    data.skipped_apex_dy = 0.0;
                    data.skipped_apex_ticks = 0;
                    // High-speed upward launch (e.g. Slime bounce / TNT jump) grazing within 0.15 of
                    // a block top while still climbing along its gravity arc must not wipe predicted_vy!
                    let raw_expected_vy = (data.predicted_vy - 0.08) * MC_GRAVITY_DRAG;
                    if !to.on_ground
                        && dy > 0.25
                        && data.predicted_vy > 0.35
                        && (dy - raw_expected_vy).abs() <= 0.06
                    {
                        high_speed_graze_now = true;
                        data.predicted_vy = if dy - raw_expected_vy > 0.005 {
                            raw_expected_vy
                        } else {
                            dy
                        };
                    } else {
                        data.predicted_vy = 0.0;
                    }
                    data.fly_buffer = (data.fly_buffer - 0.5).max(0.0);
                }

                if (!to_supported || landed_boost_flagged) && data.fly_buffer >= 2.0 {
                    data.fly_buffer = 1.0;
                    let air_ticks = data.air_ticks;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::Fly,
                        2.0,
                        true,
                        if self.is_en() {
                            format!(
                                "Abnormal air gravity air_ticks={air_ticks} dy={dy:.3} expected_vy={expected_vy_for_log:.3}"
                            )
                        } else {
                            format!(
                                "滞空重力异常 air_ticks={air_ticks} dy={dy:.3} 预期vy={expected_vy_for_log:.3}"
                            )
                        },
                    ) {
                        any_setback |= v.setback_to.is_some();
                        violations.push(v);
                    }
                }
            } else {
                data.skipped_apex_dy = 0.0;
                data.skipped_apex_ticks = 0;
                // Enforce physical upward velocity bounds inside exempt mediums (water, ladders,
                // cobwebs, slime/bed bounces, levitation, cancelled ghost blocks) so standing in
                // 1 block of water or on a 1.12+ bed can never rocket-launch (+50/tick) or poison
                // `predicted_vy`!
                let mut exempt_max_up_dy: f64 = 0.0;
                if slime_exempt {
                    exempt_max_up_dy = exempt_max_up_dy.max(4.0 + step_kb_vy);
                }
                if levitation_exempt {
                    exempt_max_up_dy = exempt_max_up_dy.max(
                        (0.05 * f64::from(data.levitation_amplifier) + 0.35)
                            .max(eff_max_jump_dy)
                            + step_kb_vy,
                    );
                }
                if in_liq {
                    exempt_max_up_dy =
                        exempt_max_up_dy.max(0.55_f64.max(eff_max_jump_dy) + step_kb_vy);
                }
                if in_climb {
                    exempt_max_up_dy =
                        exempt_max_up_dy.max(0.50_f64.max(eff_max_jump_dy) + step_kb_vy);
                }
                if in_cobweb {
                    exempt_max_up_dy =
                        exempt_max_up_dy.max(0.45_f64.max(eff_max_jump_dy) + step_kb_vy);
                }
                if on_cancelled_ghost {
                    exempt_max_up_dy = exempt_max_up_dy.max(eff_max_jump_dy);
                }
                if data.slime_grace_ticks > 0
                    || data.kb_grace_ticks > 0
                    || data.jump_amplifier > 0
                {
                    exempt_max_up_dy = exempt_max_up_dy.max(data.predicted_vy.max(0.0));
                }
                if dy > exempt_max_up_dy {
                    data.predicted_vy = 0.0;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::Fly,
                        2.0,
                        true,
                        if self.is_en() {
                            format!("Abnormal upward boost in medium dy={dy:.3} > max={exempt_max_up_dy:.3}")
                        } else {
                            format!("介质内异常垂直弹射 dy={dy:.3} > 上限={exempt_max_up_dy:.3}")
                        },
                    ) {
                        any_setback |= v.setback_to.is_some();
                        violations.push(v);
                    }
                } else {
                    if slime_exempt && !on_bouncy_surface && to_supported && !to.on_ground && dy > 0.25
                    {
                        high_speed_graze_now = true;
                    }
                    data.predicted_vy = dy.clamp(-3.92, exempt_max_up_dy);
                    data.fly_buffer = 0.0;
                }
            }

            // 7. Speed check (accounting for landing 0.91 friction carryover, jumping head-hitters,
            //    bounded ice air momentum, water drag decay, cobwebs, sneaking, and decaying KB envelope)
            {
                let ice_active = on_ice_surface || data.ice_ticks > 0 || air_ice_active_this_tick;
                // M4: only grant 0.695 head-hitter bonus when jumping/recently airborne!
                let head_hitter_jump = !prev_supported
                    || !to_supported
                    || dy.abs() > 1e-4
                    || !to.on_ground
                    || !prev.on_ground
                    || data.was_just_landed;
                let ceiling_active = (has_ceiling || data.prev_ceiling) && head_hitter_jump;
                let in_cobweb_speed = prev_in_cobweb_real && to_in_cobweb_real;
                let in_liq_speed = prev_in_liq_real && to_in_liq_real;
                let is_flowing_water_state = |s: BlockState| {
                    s.block_id() == block::FLOWING_WATER
                        || (s.block_id() == block::WATER && (s.metadata() & 0x07) != 0)
                };
                let in_flowing_water = in_liq_speed
                    && (is_in_medium(world, &prev, move_blocks, is_flowing_water_state)
                        || is_in_medium(world, &to, move_blocks, is_flowing_water_state));

                let mut max_horiz: f64 = if in_cobweb_speed {
                    0.16
                } else if in_liq_speed {
                    let water_decay = (data.prev_horiz_speed * 0.80 + 0.045).max(0.36);
                    if in_flowing_water {
                        water_decay + 0.07
                    } else {
                        water_decay
                    }
                } else if ceiling_active {
                    0.695
                } else if !prev_supported && !to_supported && data.air_ticks > 2 {
                    let air_floor = if ice_active { 0.44 } else { 0.39 };
                    (0.35 * 0.91_f64.powi((data.air_ticks.saturating_sub(1)).min(15) as i32)
                        + 0.29)
                        .max(air_floor)
                } else if !prev_supported || !to_supported || dy > 0.25 {
                    0.63
                } else if data.sneak_ticks >= 5 && !ice_active && !ceiling_active {
                    0.18
                } else {
                    0.315
                };

                if !in_cobweb_speed && !in_liq_speed && ice_active {
                    max_horiz = (max_horiz * 2.5).max(1.05);
                }
                let speed_mult = 1.0 + 0.25 * (data.speed_amplifier as f64);
                let slowness_active =
                    data.slowness_amplifier > 0 && now_ms >= data.slowness_active_after_ms;
                if slowness_active {
                    let combined_mult = (1.0 + 0.20 * f64::from(data.speed_amplifier)
                        - 0.15 * f64::from(data.slowness_amplifier))
                    .max(0.10);
                    if !in_cobweb_speed
                        && !in_liq_speed
                        && (!prev_supported || !to_supported || dy > 0.25)
                    {
                        let jump_impulse = if prev_supported && dy > 0.25 {
                            0.20
                        } else {
                            0.0
                        };
                        let capped_air_prev = data.prev_horiz_speed.min(if ice_active {
                            1.8 * speed_mult
                        } else {
                            0.68 * speed_mult
                        });
                        let air_carry = capped_air_prev * 0.91 + 0.03 + jump_impulse;
                        let base_scaled = ((max_horiz - jump_impulse).max(0.10) * combined_mult)
                            .max(0.10)
                            + jump_impulse;
                        max_horiz = base_scaled.max(air_carry);
                    } else {
                        let slow_mult = (combined_mult + 0.05).min(speed_mult);
                        max_horiz = (max_horiz * slow_mult).max(0.10);
                    }
                } else if data.speed_amplifier > 0 {
                    max_horiz *= speed_mult;
                }

                // Vanilla MC landing-tick 0.91 air-friction carryover (and 0.546 decay through tick 3),
                // tolerating premature `to_supported` (`<= 0.15`) one tick before true touchdown.
                let first_landing_tick = data.was_just_landed || (!prev.on_ground && to.on_ground);
                if prev_supported
                    && data.ground_ticks <= 3
                    && (first_landing_tick || data.ground_ticks == 3)
                    && !in_cobweb_speed
                    && !in_liq_speed
                {
                    let capped_prev = if ice_active || data.air_ice_ticks > 0 {
                        data.prev_horiz_speed.min(2.5 * speed_mult)
                    } else {
                        data.prev_horiz_speed.min(0.68 * speed_mult)
                    };
                    let friction = if first_landing_tick { 0.91 } else { 0.546 };
                    let eff_ground_mult = if slowness_active {
                        (1.0 + 0.20 * f64::from(data.speed_amplifier)
                            - 0.15 * f64::from(data.slowness_amplifier))
                        .max(0.10)
                    } else {
                        speed_mult
                    };
                    let ground_accel = 0.135 * eff_ground_mult;
                    let jump_boost = if dy > 0.25 { 0.205 } else { 0.0 };
                    let carryover = capped_prev * friction + ground_accel + jump_boost;
                    max_horiz = max_horiz.max(carryover);
                }

                max_horiz += cur_kb_horiz + 0.03;

                let excess = horiz_dist - max_horiz;
                if excess > 0.0 {
                    if horiz_dist > max_horiz * 1.65 {
                        data.speed_buffer += 1.25;
                    } else {
                        data.speed_buffer += (excess * 3.0).clamp(0.25, 0.8);
                    }
                    if data.speed_buffer >= 1.25 {
                        data.speed_buffer = 0.25;
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::Speed,
                            1.5,
                            true,
                            if self.is_en() {
                                format!("Horizontal speed={horiz_dist:.3} > max={max_horiz:.3}")
                            } else {
                                format!("水平移速={horiz_dist:.3} > 上限={max_horiz:.3}")
                            },
                        ) {
                            any_setback |= v.setback_to.is_some();
                            violations.push(v);
                        }
                    }
                } else {
                    data.speed_buffer = (data.speed_buffer - 0.25).max(0.0);
                }
            }

            // 8. NoFall check (spoofed on_ground=true mid-air, spoofed on_ground=false on hard landing,
            //    OR persistent on_ground=false NoGround while walking flat)
            if !in_climb
                && !in_liq
                && !in_cobweb
                && !slime_exempt
                && !fly_potion_exempt
                && !on_cancelled_ghost
                && to.on_ground
                && !to_supported
                && !edge_landed_now
                && data.air_ticks >= 3
                && dy <= 0.0
            {
                data.noground_ticks = 0;
                data.nofall_buffer += 1.0;
                if data.nofall_buffer >= 2.0 {
                    data.nofall_buffer = 1.0;
                    let air_ticks = data.air_ticks;
                    let allow_setback = (data.last_safe_ground.y - to.y) <= 4.0;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::NoFall,
                        2.0,
                        allow_setback,
                        if self.is_en() {
                            format!("Spoofed on-ground in midair air_ticks={air_ticks} dy={dy:.3}")
                        } else {
                            format!("滞空伪造着地标志 air_ticks={air_ticks} dy={dy:.3}")
                        },
                    ) {
                        any_setback |= v.setback_to.is_some();
                        violations.push(v);
                    }
                }
            } else if !in_climb
                && !in_liq
                && !in_cobweb
                && !slime_exempt
                && !fly_potion_exempt
                && !on_cancelled_ghost
                && !to.on_ground
                && to_supported
                && prev_air_ticks >= 3
                && (dy < -0.25 || (dy < 0.0 && prev_pred_vy < -0.45))
                && {
                    // Exempt recently placed blocks (Fast Bridge / Pop-Up Tower / Bridge Egg) within
                    // `eff_ping_ms + 300ms`, and require the pre-XZ footprint (`prev.x, to.y, prev.z`)
                    // to also overlap a non-recent surface so vanilla Y-before-XZ ledge-edge landings
                    // (where Y does not collide before XZ slides over the ledge) never false-flag.
                    let recent_opt = recent_places_shard
                        .as_deref()
                        .map(|shard| (shard, now_ms, place_win_ms));
                    let pre_xz_loc = Location::new(prev.x, to.y, prev.z, to.yaw, to.pitch, false);
                    has_exact_surface_at_y_for_protocol_tol_exempt_recent(
                        world,
                        &to,
                        proto,
                        1e-5,
                        recent_opt,
                        true,
                        move_blocks,
                    ) && has_exact_surface_at_y_for_protocol_tol_exempt_recent(
                        world,
                        &pre_xz_loc,
                        proto,
                        1e-5,
                        recent_opt,
                        true,
                        move_blocks,
                    )
                }
            {
                // H5: landing onto an exact solid floor surface after falling >=3 ticks while
                // claiming on_ground=false (NoGround landing bypass).
                data.noground_ticks = 0;
                data.nofall_buffer += 1.0;
                if data.nofall_buffer >= 2.0 {
                    data.nofall_buffer = 1.0;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::NoFall,
                        2.0,
                        false,
                        if self.is_en() {
                            format!("Spoofed midair on landing air_ticks={prev_air_ticks} dy={dy:.3}")
                        } else {
                            format!("落地瞬间伪造滞空状态 air_ticks={prev_air_ticks} dy={dy:.3}")
                        },
                    ) {
                        violations.push(v);
                    }
                }
            } else if !in_climb
                && !in_liq
                && !in_cobweb
                && !slime_exempt
                && !fly_potion_exempt
                && !has_ceiling
                && horiz_dist >= 0.05
                && !to.on_ground
                && to_supported
                && data.ground_ticks >= 5
                && dy.abs() < 0.01
            {
                data.noground_ticks = data.noground_ticks.saturating_add(1);
                if data.noground_ticks >= 4 {
                    data.nofall_buffer += 1.0;
                    if data.nofall_buffer >= 2.0 {
                        data.nofall_buffer = 1.0;
                        let ticks = data.noground_ticks;
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::NoFall,
                            2.0,
                            false,
                            if self.is_en() {
                                format!("Sustained midair spoof on ground ticks={ticks}")
                            } else {
                                format!("地面持续伪造滞空状态 ticks={ticks}")
                            },
                        ) {
                            violations.push(v);
                        }
                    }
                }
            } else {
                data.noground_ticks = 0;
                if to_supported {
                    data.nofall_buffer = (data.nofall_buffer - 0.5).max(0.0);
                }
            }
        }

        if any_setback {
            let safe =
                resolve_safe_setback_location(world, &mut data, Some(prev), in_liq, move_blocks);
            for v in &mut violations {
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
            data.velocity = (0.0, 0.0, 0.0);
            data.predicted_vy = 0.0;
            data.prev_horiz_speed = 0.0;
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
            data.prev_was_high_speed_graze = false;
            data.skipped_apex_dy = 0.0;
            data.skipped_apex_ticks = 0;
            data.air_ticks = 0;
        } else {
            // C4: decay the KB velocity envelope per movement tick once KB actually arrives
            // (do NOT flip `kb_impulse_applied` on generic sprint-jump `horiz_dist > 0.35 || dy > 0.30`
            // during the 1-RTT window before EntityVelocity/Explosion reaches the client!).
            if (kb_active || kb_air_tail)
                && (data.kb_horiz_allowance > 0.0 || data.kb_vy_allowance > 0.0)
            {
                if kb_impulse_triggered_now {
                    data.kb_envelope_wait_ticks = 0;
                    data.kb_impulse_applied = true;
                } else if consumed_kb_grace > 0 {
                    data.kb_envelope_wait_ticks = 0;
                }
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
            data.pre_setback_kinematics = None;
            let clean_movement = violations
                .iter()
                .all(|v| matches!(v.check, CheckType::Velocity));
            if clean_movement && to_real_supported {
                let to_inside_full_cube = match phase_to_inside {
                    Some((inside, phase_h))
                        if proto < 477
                            || in_liq
                            || phase_h >= if data.sneaking { 1.4 } else { 1.8 } =>
                    {
                        inside
                    }
                    _ => is_inside_full_cube(
                        world,
                        &to,
                        data.sneaking,
                        data.protocol_version,
                        in_liq,
                        move_blocks,
                    ),
                };
                if !to_inside_full_cube {
                    data.last_safe_ground = to;
                }
            }
            data.prev_location = Some(prev);
            data.location = to;
            data.velocity = (dx, dy, dz);
            data.prev_horiz_speed = horiz_dist;
            data.was_just_landed =
                (!prev_supported && to_supported) || (!prev.on_ground && to.on_ground);
            data.prev_supported_last = to_supported;
            data.prev_ceiling = has_ceiling;
            data.prev_tick_in_liquid = in_liq;
            data.prev_tick_liquid_vy = dy.clamp(-3.92, 0.45);
            data.prev_tick_fly_potion = fly_potion_exempt_now;
            data.prev_tick_fly_potion_vy = dy.clamp(
                -3.92,
                if data.levitation_amplifier > 0 {
                    (0.05 * f64::from(data.levitation_amplifier) + 0.35).max(0.6)
                } else {
                    0.45
                },
            );
            data.prev_tick_unloaded_chunk = false;
            data.prev_tick_unloaded_vy = 0.0;
            data.prev_tick_edge_landed = edge_landed_now;
            data.prev_was_high_speed_graze = high_speed_graze_now;
            data.prev_tick_angles = Some((prev.yaw, prev.pitch, prev_angle_ms));
            data.push_position_sample_with_window(world, to, now_ms, cfg.lag_compensation_ms);
        }

        finish(violations, &data)
    }

    /// Evaluates melee attack packets against `BadPackets`, `AutoClicker`, `Reach`
    /// (with lag-compensated victim AABB history), and `KillAura` (FOV, MultiAura, wall occlusion, snap).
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

    /// Extended melee attack evaluator accepting an explicit `victim_aabb` for non-player
    /// entities (Iron Golems, Silverfish, Fireballs, etc.).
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

        // Snapshot attacker world & ping cleanly without holding DashMap shard locks or two player locks.
        let Some(attacker_player) = self.player_mutex(attacker_uuid) else {
            return Vec::new();
        };
        let (attacker_world, attacker_ping, attacker_has_ping) = {
            let d = attacker_player.lock();
            (Arc::clone(&d.world), d.ping_ms, d.has_ping_sample)
        };

        let attacker_ping_w = if attacker_has_ping {
            u64::from(attacker_ping).min(MAX_COMPENSATED_PING_MS)
        } else {
            100
        };
        let latest_aabb =
            victim_aabb.unwrap_or_else(|| Aabb::from_player_location(&victim_location));

        // Snapshot lag-compensated victim AABBs (including victim ping contribution) BEFORE locking attacker.
        let victim_aabbs: Vec<Aabb> = if let Some(v_uuid) = victim_uuid {
            if let Some(v_player) = self.player_mutex(v_uuid) {
                let v_data = v_player.lock();
                let victim_ping_w = if v_data.has_ping_sample {
                    u64::from(v_data.ping_ms).min(MAX_COMPENSATED_PING_MS)
                } else {
                    0
                };
                let effective_window_ms = (attacker_ping_w + victim_ping_w / 2 + 250)
                    .min(cfg.lag_compensation_ms.max(POSITION_HISTORY_WINDOW_MS));
                v_data.aabbs_in_window(Some(&attacker_world), now_ms, effective_window_ms)
            } else {
                vec![latest_aabb]
            }
        } else {
            vec![latest_aabb]
        };

        let mut data = attacker_player.lock();
        let mut violations = Vec::new();
        self.last_seen_now_ms.store(now_ms, Ordering::Relaxed);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        // 1. BadPackets: self-attack
        if victim_uuid == Some(attacker_uuid) {
            if data.exempt {
                return violations;
            }
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::BadPackets,
                2.0,
                false,
                self.language().tr("尝试攻击自己", "Attempted to attack self").to_string(),
            ) {
                violations.push(v);
            }
            return violations;
        }

        if data.exempt || data.exempt_ticks > 0 {
            return violations;
        }
        let pending_tp = data.pending_teleport.is_some() && data.pending_teleport_ticks > 0;

        // 2. AutoClicker: client-tick-aware CPS cap + hard wall-time CPS ceiling (> 26 over 1000ms
        //    so alternating [Player, Attack] cannot bypass at 100+ CPS!) + variance heuristic.
        //    C1: enforced even while `pending_teleport` is active!
        let client_tick = data.client_tick_counter;
        data.click_timestamps_ms.push_back(now_ms);
        while data.click_timestamps_ms.len() > MAX_CLICK_HISTORY {
            data.click_timestamps_ms.pop_front();
        }
        data.click_history.push_back((client_tick, now_ms));
        while data.click_history.len() > MAX_CLICK_HISTORY {
            data.click_history.pop_front();
        }

        let cps_cutoff = now_ms.saturating_sub(1000);
        let wall_cps = data
            .click_timestamps_ms
            .iter()
            .filter(|&&ts| ts > cps_cutoff)
            .count();
        let movement_active = data.has_received_movement
            && data
                .last_move_packet_ms
                .is_some_and(|m| now_ms.saturating_sub(m) <= 250);
        let cps = if movement_active {
            let tick_cutoff = client_tick.saturating_sub(20);
            let ts_guard = now_ms.saturating_sub(2000);
            let mut tick_cps = 0usize;
            let mut oldest_click_ts = now_ms;
            for &(t, ts) in &data.click_history {
                if t > tick_cutoff && ts > ts_guard {
                    tick_cps += 1;
                    oldest_click_ts = oldest_click_ts.min(ts);
                }
            }
            let sparse_1_9_window = data.protocol_version >= 107
                && (now_ms.saturating_sub(oldest_click_ts) > 1150
                    || data.move_tick_timestamps_ms.front().is_some_and(|&front| {
                        let span = now_ms.saturating_sub(front);
                        if data.move_tick_timestamps_ms.len() >= 20 {
                            span > 1150
                        } else {
                            data.move_tick_timestamps_ms.len() >= 2
                                && span > (data.move_tick_timestamps_ms.len() as u64) * 65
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

        let pause_credit_active = data.timer_pause_credit_ms > 0.0
            || (data.timer_pause_credit_expires_ms > 0
                && now_ms <= data.timer_pause_credit_expires_ms);
        let wall_cps_exceeded = !pause_credit_active && wall_cps > 26;
        if data.timer_stall_grace_ticks == 0 && (cps > 22 || wall_cps_exceeded) {
            let reported_cps = if wall_cps_exceeded {
                cps.max(wall_cps)
            } else {
                cps
            };
            data.autoclicker_buffer += if reported_cps > 26 { 2.0 } else { 1.0 };
            if data.autoclicker_buffer >= 2.0 {
                if data.last_autoclicker_vl_ms == 0
                    || now_ms.saturating_sub(data.last_autoclicker_vl_ms) >= 500
                {
                    data.autoclicker_buffer = 0.0;
                    data.last_autoclicker_vl_ms = now_ms;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::AutoClicker,
                        1.5,
                        false,
                        if self.is_en() {
                            format!("Excessive click rate CPS={reported_cps}")
                        } else {
                            format!("点击频率过高 CPS={reported_cps}")
                        },
                    ) {
                        violations.push(v);
                    }
                } else {
                    data.autoclicker_buffer = data.autoclicker_buffer.min(2.0);
                }
            }
        } else {
            let mut variance_flagged = false;
            let ping_ok =
                !data.has_ping_sample || data.ping_ms <= cfg.max_ping_for_strict_checks_ms;
            if ping_ok && data.timer_stall_grace_ticks == 0 {
                let mut intervals_buf = [0.0_f64; MAX_CLICK_HISTORY];
                let mut interval_len = 0usize;
                let mut prev_ts: Option<u64> = None;
                for &ts in data.click_timestamps_ms.iter().rev() {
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
                    let var =
                        intervals.iter().map(|&d| (d - mean) * (d - mean)).sum::<f64>() / n;
                    let std_dev = var.sqrt();
                    let mod50 = mean % 50.0;
                    let near_50_multiple = mod50 <= 5.0 || mod50 >= 45.0;
                    if mean < 150.0 && std_dev < 1.2 && !near_50_multiple {
                        variance_flagged = true;
                        data.autoclicker_buffer += 1.0;
                        if data.autoclicker_buffer >= 2.0 {
                            if data.last_autoclicker_vl_ms == 0
                                || now_ms.saturating_sub(data.last_autoclicker_vl_ms) >= 500
                            {
                                data.autoclicker_buffer = 0.0;
                                data.last_autoclicker_vl_ms = now_ms;
                                if let Some(v) = self.record_violation(
                                    &cfg,
                                    &mut data,
                                    CheckType::AutoClicker,
                                    1.5,
                                    false,
                                    if self.is_en() {
                                        format!(
                                            "Suspiciously uniform click intervals mean={mean:.1}ms stddev={std_dev:.2}ms"
                                        )
                                    } else {
                                        format!(
                                            "点击间隔过于规律 均值={mean:.1}ms 标准差={std_dev:.2}ms"
                                        )
                                    },
                                ) {
                                    violations.push(v);
                                }
                            } else {
                                data.autoclicker_buffer = data.autoclicker_buffer.min(2.0);
                            }
                        }
                    }
                }
            }
            if !variance_flagged {
                data.autoclicker_buffer = (data.autoclicker_buffer - 0.5).max(0.0);
                decay_check_vl(&mut data, CheckType::AutoClicker, 0.05);
            }
        }

        // 2b. KillAura MultiAura: position-independent multi-target check (C1: runs even during pending_teleport!)
        let mut killaura_flagged_or_buffered = false;
        let ping_ok =
            !data.has_ping_sample || data.ping_ms <= cfg.max_ping_for_strict_checks_ms;
        let dt_since_last_attack = now_ms.saturating_sub(data.last_attack_ms);
        if dt_since_last_attack >= 45 {
            data.attacks_this_client_tick.clear();
        }
        let mut multi_flagged = false;
        if ping_ok && data.timer_stall_grace_ticks == 0 && !data.attacks_this_client_tick.is_empty()
        {
            let distinct_conflict = data.attacks_this_client_tick.iter().any(|(prev_id, prev_box)| {
                if *prev_id == victim_entity_id {
                    return false;
                }
                let overlaps = prev_box.expanded(0.35, 0.2, 0.35).intersects(&latest_aabb);
                !overlaps
            });
            if distinct_conflict
                && (data.has_received_movement || dt_since_last_attack < 40)
            {
                multi_flagged = true;
                killaura_flagged_or_buffered = true;
                data.killaura_multi_buffer += 1.0;
                if data.killaura_multi_buffer >= 2.0 {
                    data.killaura_multi_buffer = 1.0;
                    let count = data.attacks_this_client_tick.len() + 1;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::KillAura,
                        2.5,
                        false,
                        if self.is_en() {
                            format!("Multi-target attack in single tick ({count} entities, tick={current_tick})")
                        } else {
                            format!("单Tick攻击多个目标 ({count} 个实体，tick={current_tick})")
                        },
                    ) {
                        violations.push(v);
                    }
                }
            }
        }
        if !multi_flagged && data.killaura_multi_buffer > 0.0 {
            data.killaura_multi_buffer = (data.killaura_multi_buffer - 0.25).max(0.0);
        }
        if !data
            .attacks_this_client_tick
            .iter()
            .any(|(id, _)| *id == victim_entity_id)
        {
            data.attacks_this_client_tick
                .push((victim_entity_id, latest_aabb));
        }
        data.last_attack_tick = current_tick;

        // Skip only attacker-position-dependent checks (Reach, FOV, Snap, Wall Occlusion) while pending_teleport
        if pending_tp {
            data.last_attack_ms = now_ms;
            return violations;
        }

        // 3. Reach check (MC 0.1 hitbox border + lag-comp AABBs + latest AABB + physics-scaled velocity prediction)
        let recent_sneak_toggle = now_ms.saturating_sub(data.prev_sneaking_changed_ms) <= 250;
        let pred_loc = physics_predicted_location(&data);
        let reach_eyes = attack_candidate_eyes(
            &attacker_world,
            &data.location,
            &pred_loc,
            data.prev_location.as_ref(),
            data.sneaking,
            data.protocol_version,
            recent_sneak_toggle,
            blocks,
        );
        let candidate_aabbs: Vec<Aabb> = if victim_aabbs.is_empty() {
            vec![latest_aabb]
        } else {
            victim_aabbs
        };
        let min_dist = candidate_aabbs
            .iter()
            .chain(std::iter::once(&latest_aabb))
            .flat_map(|aabb| {
                let expanded = aabb.expanded(0.1, 0.1, 0.1);
                reach_eyes
                    .iter()
                    .map(move |eye| expanded.distance_to_point(eye.0, eye.1, eye.2))
            })
            .fold(f64::INFINITY, f64::min);

        let is_creative = matches!(data.gamemode, GameMode::Creative | GameMode::Spectator);
        let eff_ping = if data.has_ping_sample {
            data.ping_ms.min(MAX_COMPENSATED_PING_U32)
        } else {
            100
        };
        let ping_buffer = ((f64::from(eff_ping) / 1000.0) * 0.5).min(0.30);
        let vel_horiz =
            (data.velocity.0 * data.velocity.0 + data.velocity.2 * data.velocity.2).sqrt();
        let sprint_margin = if data.sprinting {
            if vel_horiz < 0.05 { 0.15 } else { 0.08 }
        } else {
            0.0
        };
        let max_reach = if is_creative {
            if data.protocol_version < 766 {
                6.2 + ping_buffer
            } else {
                5.2 + ping_buffer
            }
        } else {
            3.22 + ping_buffer + sprint_margin
        };
        if min_dist > max_reach {
            // M9: compute blatant_reach relative to max_reach so it never falls below max_reach at high ping
            let blatant_reach = min_dist > max_reach + 0.25;
            let trigger_reach = if blatant_reach {
                data.reach_buffer = 0.0;
                true
            } else {
                data.reach_buffer += 1.0;
                if data.reach_buffer >= 1.8 {
                    data.reach_buffer = 1.0;
                    true
                } else {
                    false
                }
            };
            if trigger_reach {
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::Reach,
                    2.0,
                    false,
                    if self.is_en() {
                        format!("Attack reach={min_dist:.3} > max={max_reach:.3}")
                    } else {
                        format!("攻击距离={min_dist:.3} > 上限={max_reach:.3}")
                    },
                ) {
                    violations.push(v);
                }
            }
        } else {
            data.reach_buffer = (data.reach_buffer - 0.5).max(0.0);
            decay_check_vl(&mut data, CheckType::Reach, 0.20);
        }

        // 4. KillAura: ray-AABB + 14-point FOV cone (with H8 1-tick PendingAttackFov confirmation),
        //    snap detection, and protocol/recent-place-aware proportional wall occlusion
        let eye = eye_position_for_protocol(&data.location, data.sneaking, data.protocol_version);
        let look = look_vector(data.location.yaw, data.location.pitch);
        let mut min_center_dist_sq = f64::INFINITY;
        for aabb in std::iter::once(&latest_aabb).chain(candidate_aabbs.iter()) {
            let center = aabb.center();
            let dx_c = center.0 - eye.0;
            let dy_c = center.1 - eye.1;
            let dz_c = center.2 - eye.2;
            let d2 = dx_c * dx_c + dy_c * dy_c + dz_c * dz_c;
            if d2 < min_center_dist_sq {
                min_center_dist_sq = d2;
            }
        }
        let min_center_dist = min_center_dist_sq.sqrt();

        let mut fov_exceeded = false;
        let mut best_angle_deg = 0.0_f64;
        if min_center_dist > 1.0 {
            let prev_look = data
                .prev_tick_angles
                .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 150)
                .map(|(y, p, _)| look_vector(y, p));
            let fov_looks: [Option<(f64, f64, f64)>; 2] = [Some(look), prev_look];
            let mut best_dot = -1.0_f64;
            'fov_loop: for aabb in std::iter::once(&latest_aabb).chain(candidate_aabbs.iter().rev())
            {
                let expanded = aabb.expanded(0.35, 0.2, 0.35);
                for &cand_eye in &reach_eyes {
                    if expanded.contains_point(cand_eye.0, cand_eye.1, cand_eye.2) {
                        best_dot = 1.0;
                        break 'fov_loop;
                    }
                    let closest = expanded.closest_point(cand_eye.0, cand_eye.1, cand_eye.2);
                    for &cand_look in fov_looks.iter().flatten() {
                        if expanded.ray_intersects(cand_eye, cand_look, 8.0) {
                            best_dot = 1.0;
                            break 'fov_loop;
                        }
                        best_dot = best_dot.max(look_dot_to_point(cand_eye, cand_look, closest));
                        if best_dot >= COS_75_DEG {
                            break 'fov_loop;
                        }
                        for pt in expanded.corners_and_face_centers() {
                            best_dot = best_dot.max(look_dot_to_point(cand_eye, cand_look, pt));
                            if best_dot >= COS_75_DEG {
                                break 'fov_loop;
                            }
                        }
                    }
                }
            }
            if best_dot < COS_75_DEG {
                best_angle_deg = best_dot.clamp(-1.0, 1.0).acos().to_degrees();
                fov_exceeded = best_angle_deg > 75.0;
            }
        }

        if fov_exceeded {
            killaura_flagged_or_buffered = true;
            let (trigger_fov, fov_vl) = if !data.has_received_movement {
                if min_center_dist < 1.8 {
                    data.killaura_fov_buffer += 1.0;
                    if data.killaura_fov_buffer >= 1.8 {
                        data.killaura_fov_buffer = 1.0;
                        (true, 2.0)
                    } else {
                        (false, 0.0)
                    }
                } else {
                    (true, 2.0)
                }
            } else {
                // H8: 1-tick post-look confirmation for legitimate 180° flick-hits where UseEntity
                // arrives before Move/Look; refunded if next Move/Look within 75ms faces the target.
                data.killaura_fov_buffer += 1.0;
                let mut pending_boxes = Vec::with_capacity(candidate_aabbs.len() + 1);
                pending_boxes.extend_from_slice(&candidate_aabbs);
                if !pending_boxes.contains(&latest_aabb) {
                    pending_boxes.push(latest_aabb);
                }
                data.pending_attack_fov = Some(PendingAttackFov {
                    target_aabbs: pending_boxes,
                    attacked_at_ms: now_ms,
                });
                if data.killaura_fov_buffer >= 1.8 {
                    data.killaura_fov_buffer = 1.0;
                    (true, if min_center_dist >= 1.8 { 3.0 } else { 2.0 })
                } else {
                    (false, 0.0)
                }
            };
            if trigger_fov {
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::KillAura,
                    fov_vl,
                    false,
                    if self.is_en() {
                        format!("Excessive attack FOV={best_angle_deg:.1}° > 75°")
                    } else {
                        format!("视角偏差过大 FOV={best_angle_deg:.1}° > 75°")
                    },
                ) {
                    violations.push(v);
                }
            }
        } else {
            data.killaura_fov_buffer = (data.killaura_fov_buffer - 0.5).max(0.0);
        }

        // Snap detection: check recent (<=150ms) yaw jump directly onto target center, with buffer decay
        let latest_center = latest_aabb.center();
        let to_latest_center = (
            latest_center.0 - eye.0,
            latest_center.1 - eye.1,
            latest_center.2 - eye.2,
        );
        let latest_center_dist = (to_latest_center.0 * to_latest_center.0
            + to_latest_center.1 * to_latest_center.1
            + to_latest_center.2 * to_latest_center.2)
            .sqrt();
        let recent_ref_yaw = data
            .prev_tick_angles
            .filter(|(_, _, ts)| now_ms.saturating_sub(*ts) <= 150)
            .map(|(y, _, _)| y)
            .or_else(|| {
                data.last_attack_angles
                    .filter(|_| now_ms.saturating_sub(data.last_attack_ms) <= 150)
                    .map(|(y, _)| y)
            });
        let mut snap_triggered = false;
        if latest_center_dist > 1.0 {
            if let Some(prev_yaw) = recent_ref_yaw {
                let dyaw = angle_diff_deg(data.location.yaw, prev_yaw);
                let center_cos = ((look.0 * to_latest_center.0
                    + look.1 * to_latest_center.1
                    + look.2 * to_latest_center.2)
                    / latest_center_dist)
                    .clamp(-1.0, 1.0);
                let center_angle = center_cos.acos().to_degrees();
                if dyaw > 70.0 && center_angle < 2.5 {
                    snap_triggered = true;
                    killaura_flagged_or_buffered = true;
                    data.killaura_buffer += 1.0;
                    if data.killaura_buffer >= 2.0 {
                        data.killaura_buffer = 1.0;
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::KillAura,
                            1.5,
                            false,
                            if self.is_en() {
                                format!("Instant head snap dyaw={dyaw:.1}° err={center_angle:.2}°")
                            } else {
                                format!("瞬时转头锁敌 dyaw={dyaw:.1}° 误差={center_angle:.2}°")
                            },
                        ) {
                            violations.push(v);
                        }
                    }
                }
            }
        }
        if !snap_triggered && data.killaura_buffer > 0.0 {
            data.killaura_buffer = (data.killaura_buffer - 0.25).max(0.0);
        }
        // Advance snap reference to current look so one legitimate turn + multiple steady clicks never flags Snap
        data.prev_tick_angles = Some((data.location.yaw, data.location.pitch, now_ms));
        data.last_attack_angles = Some((data.location.yaw, data.location.pitch));
        data.last_attack_ms = now_ms;

        // Wall occlusion check across lag-compensated victim AABBs:
        // - H8: exempts recently placed world blocks within capped eff_ping_ms + 250ms (WITHOUT holding
        //   the recent_world_places lock across `blocks.get_block()` or DDA raycasts!)
        // - H4/M7: reuses `reach_eyes` (protocol-aware eye height + 1.14+ crawl) and rejects occluded eyes
        // - P0-4: tests `latest_aabb` FIRST then deduplicated clustered AABBs (`<= 8`, spaced `>= 0.25`)
        //   with a coarse 5-point pass before falling back to fine edge/corner probes.
        if min_center_dist > 1.5 {
            let world = Arc::clone(&data.world);
            let recent_grace_ms = u64::from(eff_ping) + 250;
            let recent_places_shard = self.recent_world_places.world_shard(&world);
            let cell_occludes = |pos: BlockPos| -> bool {
                let state = blocks.get_block(&world, pos);
                if !is_occluding_for_raycast(blocks, state) {
                    return false;
                }
                !recent_places_shard.as_deref().is_some_and(|shard| {
                    is_recent_place_in_world(&shard.read(), pos, now_ms, recent_grace_ms)
                })
            };

            let pred_differs = data.location.distance_squared(&pred_loc) > 1e-6;
            let pred_loc_unobstructed = if pred_differs {
                let pred_eye_for_occ =
                    eye_position_for_protocol(&pred_loc, data.sneaking, data.protocol_version);
                let pred_eye_cell = BlockPos::new(
                    pred_eye_for_occ.0.floor() as i32,
                    pred_eye_for_occ.1.floor() as i32,
                    pred_eye_for_occ.2.floor() as i32,
                );
                !cell_occludes(pred_eye_cell)
                    && dda_segment_clear(eye, pred_eye_for_occ, None, cell_occludes)
            } else {
                false
            };

            let mut occlusion_eyes: Vec<(f64, f64, f64)> = Vec::with_capacity(10);
            let mut push_clear_eye = |e: (f64, f64, f64)| {
                if occlusion_eyes.iter().any(|o| {
                    (o.0 - e.0).abs() < 1e-4
                        && (o.1 - e.1).abs() < 1e-4
                        && (o.2 - e.2).abs() < 1e-4
                }) {
                    return;
                }
                let c = BlockPos::new(e.0.floor() as i32, e.1.floor() as i32, e.2.floor() as i32);
                if !cell_occludes(c) {
                    occlusion_eyes.push(e);
                }
            };

            // Reuse already-computed `reach_eyes` (filtering out predicted eyes if `pred_loc` is obstructed).
            for &e in &reach_eyes {
                let is_cur_loc = (e.0 - data.location.x).abs() < 1e-6
                    && (e.2 - data.location.z).abs() < 1e-6;
                let is_prev_loc = data.prev_location.is_some_and(|p| {
                    (e.0 - p.x).abs() < 1e-6 && (e.2 - p.z).abs() < 1e-6
                });
                if is_cur_loc || is_prev_loc || pred_loc_unobstructed {
                    push_clear_eye(e);
                }
            }
            // Add protocol-aware sneak/crouch alternate eye heights for `data.location` (and unobstructed `pred_loc`).
            for loc in [Some(data.location), pred_loc_unobstructed.then_some(pred_loc)]
                .into_iter()
                .flatten()
            {
                if data.sneaking && recent_sneak_toggle {
                    push_clear_eye((loc.x, loc.y + 1.62, loc.z));
                }
                if data.sneaking || data.protocol_version >= 477 {
                    push_clear_eye((loc.x, loc.y + 1.27, loc.z));
                }
            }
            // Only probe `prev_location` if it actually differs from `data.location`.
            if let Some(prev_loc) = data.prev_location {
                if prev_loc.distance_squared(&data.location) > 1e-6 {
                    push_clear_eye(eye_position_for_protocol(
                        &prev_loc,
                        data.sneaking,
                        data.protocol_version,
                    ));
                    if data.sneaking && recent_sneak_toggle {
                        push_clear_eye((prev_loc.x, prev_loc.y + 1.62, prev_loc.z));
                    }
                    if data.sneaking || data.protocol_version >= 477 {
                        push_clear_eye((prev_loc.x, prev_loc.y + 1.27, prev_loc.z));
                    }
                    if data.protocol_version >= 393 {
                        let in_water = is_in_medium(&world, &prev_loc, blocks, is_liquid);
                        let is_crawling_114 = data.protocol_version >= 477
                            && effective_phase_height(
                                &world,
                                &prev_loc,
                                &prev_loc,
                                data.sneaking,
                                data.protocol_version,
                                in_water,
                                blocks,
                            ) <= 0.6;
                        if in_water || is_crawling_114 {
                            push_clear_eye((prev_loc.x, prev_loc.y + 0.40, prev_loc.z));
                        }
                    }
                }
            }

            if !occlusion_eyes.is_empty() {
                // Cluster/deduplicate candidate AABBs: `latest_aabb` FIRST, then up to 15
                // uniformly sampled distinct samples (>= 0.25 blocks apart, newest first) so
                // mid-window `[150..550ms]` lag-comp positions are never dropped.
                const MAX_OCCLUSION_AABBS: usize = 16;
                let mut clustered_aabbs: [Aabb; MAX_OCCLUSION_AABBS] =
                    [latest_aabb; MAX_OCCLUSION_AABBS];
                let mut clustered_len = 1usize;
                let is_distinct_aabb = |cand: &Aabb, list: &[Aabb]| -> bool {
                    let c = cand.center();
                    list.iter().all(|ex| {
                        let ec = ex.center();
                        let dx = c.0 - ec.0;
                        let dy = c.1 - ec.1;
                        let dz = c.2 - ec.2;
                        dx * dx + dy * dy + dz * dz >= 0.0625 // 0.25^2
                    })
                };
                if candidate_aabbs.len() < MAX_OCCLUSION_AABBS {
                    for aabb in candidate_aabbs.iter().rev() {
                        if clustered_len >= MAX_OCCLUSION_AABBS {
                            break;
                        }
                        if is_distinct_aabb(aabb, &clustered_aabbs[..clustered_len]) {
                            clustered_aabbs[clustered_len] = *aabb;
                            clustered_len += 1;
                        }
                    }
                } else {
                    let mut distinct: Vec<Aabb> = Vec::with_capacity(candidate_aabbs.len());
                    for aabb in &candidate_aabbs {
                        if is_distinct_aabb(aabb, std::slice::from_ref(&latest_aabb))
                            && is_distinct_aabb(aabb, &distinct)
                        {
                            distinct.push(*aabb);
                        }
                    }
                    let m = distinct.len();
                    let slots = MAX_OCCLUSION_AABBS - 1;
                    if m <= slots {
                        for aabb in distinct.into_iter().rev() {
                            clustered_aabbs[clustered_len] = aabb;
                            clustered_len += 1;
                        }
                    } else {
                        for s in 0..slots {
                            let idx = (m - 1) - (s * (m - 1)) / (slots - 1);
                            clustered_aabbs[clustered_len] = distinct[idx];
                            clustered_len += 1;
                        }
                    }
                }
                let clustered = &clustered_aabbs[..clustered_len];

                // Pass 1 (Coarse): 5 representative points per AABB (visible targets short-circuit on ray #1!)
                let mut any_clear = clustered.iter().any(|aabb| {
                    let (cx, _, cz) = aabb.center();
                    let h = (aabb.max_y - aabb.min_y).max(0.0);
                    let hx = ((aabb.max_x - aabb.min_x) * 0.5).max(0.0) + 0.12;
                    let mid_y = aabb.min_y + h * 0.50;
                    let coarse_pts = [
                        (cx, mid_y, cz),
                        (cx, aabb.min_y + h * 0.90, cz),
                        (cx, aabb.min_y + h * 0.15, cz),
                        (cx - hx, mid_y, cz),
                        (cx + hx, mid_y, cz),
                    ];
                    occlusion_eyes.iter().any(|&attacker_eye| {
                        coarse_pts
                            .iter()
                            .any(|&pt| dda_segment_clear(attacker_eye, pt, None, cell_occludes))
                    })
                });

                // Pass 2 (Fine): full 63-point edge/corner grid only if coarse pass was fully blocked.
                if !any_clear {
                    any_clear = clustered.iter().any(|aabb| {
                        let (cx, _, cz) = aabb.center();
                        let h = (aabb.max_y - aabb.min_y).max(0.0);
                        let hx = ((aabb.max_x - aabb.min_x) * 0.5).max(0.0) + 0.12;
                        let hz = ((aabb.max_z - aabb.min_z) * 0.5).max(0.0) + 0.12;
                        let ys = [
                            aabb.min_y - 0.08,
                            aabb.min_y + h * 0.04,
                            aabb.min_y + h * 0.25,
                            aabb.min_y + h * 0.50,
                            aabb.min_y + h * 0.75,
                            aabb.min_y + h * 0.98,
                            aabb.max_y + 0.08,
                        ];
                        let xzs = [
                            (cx, cz),
                            (cx - hx, cz),
                            (cx + hx, cz),
                            (cx, cz - hz),
                            (cx, cz + hz),
                            (cx - hx, cz - hz),
                            (cx + hx, cz - hz),
                            (cx - hx, cz + hz),
                            (cx + hx, cz + hz),
                        ];
                        occlusion_eyes.iter().any(|&attacker_eye| {
                            ys.iter().any(|&ty| {
                                xzs.iter().any(|&(tx, tz)| {
                                    dda_segment_clear(
                                        attacker_eye,
                                        (tx, ty, tz),
                                        None,
                                        cell_occludes,
                                    )
                                })
                            })
                        })
                    });
                }
                if !any_clear {
                    killaura_flagged_or_buffered = true;
                    data.killaura_wall_buffer += 1.0;
                    if data.killaura_wall_buffer >= 2.0 {
                        data.killaura_wall_buffer = 1.0;
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::KillAura,
                            2.0,
                            false,
                            self.language()
                                .tr("隔实体墙体攻击目标", "Attacked target through solid wall")
                                .to_string(),
                        ) {
                            violations.push(v);
                        }
                    }
                } else if data.killaura_wall_buffer > 0.0 {
                    data.killaura_wall_buffer = (data.killaura_wall_buffer - 0.25).max(0.0);
                }
            }
        }

        if !killaura_flagged_or_buffered {
            decay_check_vl(&mut data, CheckType::KillAura, 0.20);
        }

        violations
    }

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

    /// Extended digging evaluator using exact vanilla MC 1.8.9 tool speed and Efficiency level
    /// (`held_item_id: None` falls back to tool-blind bounds; `Some(0)` means bare hand).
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
        let mut violations = Vec::new();
        self.last_seen_now_ms.store(now_ms, Ordering::Relaxed);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);

        // 1. BadPackets (allow status 6 = SwapItemWithOffhand for 1.9+ and status 7 = STAB for 26.1+)
        let max_valid_status = if data.protocol_version >= 774 {
            dig_status::STAB
        } else {
            dig_status::SWAP_ITEM_WITH_OFFHAND
        };
        if status > max_valid_status || (status <= dig_status::FINISH && face > 5) {
            if data.exempt {
                return violations;
            }
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::BadPackets,
                2.0,
                false,
                if self.is_en() {
                    format!("Invalid digging packet status={status} face={face}")
                } else {
                    format!("非法挖掘包 status={status} face={face}")
                },
            ) {
                violations.push(v);
            }
            return violations;
        }
        if status > dig_status::FINISH {
            return violations;
        }

        if data.world.as_ref() != world || data.gamemode == GameMode::Spectator {
            return violations;
        }

        // Fast path for CANCEL: skip `blocks.get_block` and `attack_candidate_eyes` completely!
        if status == dig_status::CANCEL {
            if data.gamemode != GameMode::Creative && data.digging_target == Some(pos) {
                // L3: only record last_cancelled_dig when the player genuinely STARTed digging `pos`
                data.last_cancelled_dig = Some((pos, now_ms));
                clear_dig_state(&mut data);
            }
            return violations;
        }

        let target_state = blocks.get_block(world, pos);
        let block_id = target_state.block_id();
        let is_creative = data.gamemode == GameMode::Creative;
        let pending_tp = data.pending_teleport.is_some() && data.pending_teleport_ticks > 0;

        // Compute candidate eye positions (with velocity prediction) & exact block-AABB reach (C3)
        let recent_sneak_toggle = now_ms.saturating_sub(data.prev_sneaking_changed_ms) <= 250;
        let pred_loc = physics_predicted_location(&data);
        let dig_eyes = attack_candidate_eyes(
            world,
            &data.location,
            &pred_loc,
            data.prev_location.as_ref(),
            data.sneaking,
            data.protocol_version,
            recent_sneak_toggle,
            blocks,
        );
        let block_aabb = Aabb::from_block_pos(pos);
        let dig_aabb_dist = dig_eyes
            .iter()
            .map(|e| block_aabb.distance_to_point(e.0, e.1, e.2))
            .fold(f64::INFINITY, f64::min);

        // C3: Creative-mode block-break reach validation (> 7.5 blocks) before returning early
        if is_creative {
            if !data.exempt
                && data.exempt_ticks == 0
                && !pending_tp
                && (status == dig_status::START || status == dig_status::FINISH)
                && dig_aabb_dist > 7.5
            {
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::FastBreak,
                    2.5,
                    false,
                    if self.is_en() {
                        format!("Creative block break reach id={block_id} dist={dig_aabb_dist:.2} > 7.50")
                    } else {
                        format!("创造模式超距挖掘方块 id={block_id} 距离={dig_aabb_dist:.2} > 7.50")
                    },
                ) {
                    violations.push(v);
                }
            }
            return violations;
        }

        let eff_ping_ms = if data.has_ping_sample {
            u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
        } else {
            100
        };
        let bed_occluded =
            if !pending_tp
                && block_id == BED_BLOCK_ID
                && (status == dig_status::START || status == dig_status::FINISH)
            {
                let recent_places_shard = self.recent_world_places.world_shard(world);
                let exempt_recent_on_bed = status == dig_status::START
                    || (status == dig_status::FINISH
                        && data.dig_start_bed_los_clear
                        && data.dig_start_bed_pos == Some(pos));
                is_bed_occluded(
                    &data,
                    world,
                    pos,
                    now_ms,
                    blocks,
                    recent_places_shard.as_deref(),
                    exempt_recent_on_bed,
                    eff_ping_ms + 250,
                )
            } else {
                false
            };

        // Always track dig start timestamps & START-time fatigue/bed-LOS even during grace
        // ticks so finishing after grace expiry does not trigger false FastBreak/BedFucker violations.
        if status == dig_status::START {
            data.digging_start_ms = Some(now_ms);
            data.digging_target = Some(pos);
            data.digging_block_id = Some(block_id);
            data.dig_start_client_tick = Some(data.client_tick_counter);
            data.haste_at_dig_start = data.haste_amplifier;
            data.dig_saw_airborne = false;
            data.dig_saw_water = false;
            data.dig_start_bed_flagged = false;
            data.mining_fatigue_at_dig_start = if data.mining_fatigue_amplifier > 0
                && now_ms >= data.mining_fatigue_active_after_ms
            {
                data.mining_fatigue_amplifier
            } else {
                0
            };
            if block_id == BED_BLOCK_ID {
                data.dig_start_bed_pos = Some(pos);
                data.dig_start_bed_los_clear = !pending_tp && dig_aabb_dist <= 6.2 && !bed_occluded;
            } else {
                data.dig_start_bed_pos = None;
                data.dig_start_bed_los_clear = false;
            }
        }

        if data.exempt || data.exempt_ticks > 0 {
            if status == dig_status::FINISH {
                clear_dig_state(&mut data);
            }
            return violations;
        }

        // C3: Non-bed block-break reach validation (> 6.2 blocks in Survival) on BOTH START & FINISH
        if !pending_tp
            && block_id != BED_BLOCK_ID
            && (status == dig_status::START || status == dig_status::FINISH)
            && dig_aabb_dist > 6.2
        {
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::FastBreak,
                2.5,
                false,
                if self.is_en() {
                    format!("Block break reach id={block_id} dist={dig_aabb_dist:.2} > 6.20")
                } else {
                    format!("超距挖掘方块 id={block_id} 距离={dig_aabb_dist:.2} > 6.20")
                },
            ) {
                violations.push(v);
            }
            clear_dig_state(&mut data);
            return violations;
        }

        if status == dig_status::START {
            // BedFucker check on digging start of a Bed (reach + 3D DDA occlusion)
            // Suppress occlusion flag on START if the player had a verified cancelled dig adjacent
            // (<=1 Chebyshev) to bed_pos within capped ping + 250ms, or a recently cancelled
            // dig finish (<=2 Chebyshev) within capped ping + 300ms (1-RTT wool-break rollback race).
            if !pending_tp && block_id == BED_BLOCK_ID {
                let recent_adj_cancel_dig = data.last_cancelled_dig.is_some_and(|(cpos, ts)| {
                    now_ms.saturating_sub(ts) <= eff_ping_ms + 250
                        && (cpos.x - pos.x)
                            .abs()
                            .max((cpos.y - pos.y).abs())
                            .max((cpos.z - pos.z).abs())
                            <= 1
                }) || data
                    .last_cancelled_dig_finish
                    .is_some_and(|(cpos, ts)| {
                        now_ms.saturating_sub(ts) <= eff_ping_ms + 300
                            && (cpos.x - pos.x)
                                .abs()
                                .max((cpos.y - pos.y).abs())
                                .max((cpos.z - pos.z).abs())
                                <= 2
                    });
                if dig_aabb_dist > 6.2 || (bed_occluded && !recent_adj_cancel_dig) {
                    if !data.dig_start_bed_flagged {
                        data.dig_start_bed_flagged = true;
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::BedFucker,
                            2.5,
                            false,
                            if self.is_en() {
                                format!("Attempted to dig bed without line of sight ({},{},{})", pos.x, pos.y, pos.z)
                            } else {
                                format!("无视线尝试挖掘床 ({},{},{})", pos.x, pos.y, pos.z)
                            },
                        ) {
                            violations.push(v);
                        }
                    }
                } else if bed_occluded && recent_adj_cancel_dig {
                    data.dig_start_bed_los_clear = true;
                } else if !bed_occluded {
                    decay_check_vl(&mut data, CheckType::BedFucker, 0.20);
                }
            }
        } else if status == dig_status::FINISH {
            // BedFucker check on finish: honor verified START LOS for the duration of a
            // legitimate bed break (including Miner Fatigue / underwater / airborne slowdowns,
            // bounded to [1500ms, 30000ms]) if reach <= 6.2 (protects against defender
            // placing wool over peephole or KB mid-break).
            if !pending_tp && block_id == BED_BLOCK_ID {
                let bed_fatigue = data
                    .mining_fatigue_at_dig_start
                    .max(data.mining_fatigue_amplifier);
                let raw_bed_ms = expected_break_time_ms(BED_BLOCK_ID, Some(0), 0, 0, bed_fatigue);
                let mut est_bed_ms = raw_bed_ms.saturating_mul(14) / 10;
                let in_water_now = is_in_medium(world, &data.location, blocks, is_liquid)
                    || data
                        .prev_location
                        .is_some_and(|p| is_in_medium(world, &p, blocks, is_liquid));
                if in_water_now || data.dig_saw_water {
                    est_bed_ms = est_bed_ms.saturating_mul(5);
                }
                if !data.location.on_ground || data.dig_saw_airborne {
                    est_bed_ms = est_bed_ms.saturating_mul(5);
                }
                let max_start_verified_ms = est_bed_ms.saturating_add(1500).clamp(1500, 30_000);
                let start_verified = data.dig_start_bed_los_clear
                    && data.dig_start_bed_pos == Some(pos)
                    && data
                        .digging_start_ms
                        .is_some_and(|st| now_ms.saturating_sub(st) <= max_start_verified_ms);
                if dig_aabb_dist > 6.2 || (!start_verified && bed_occluded) {
                    if !(data.dig_start_bed_flagged && data.dig_start_bed_pos == Some(pos)) {
                        data.dig_start_bed_flagged = true;
                        if let Some(v) = self.record_violation(
                            &cfg,
                            &mut data,
                            CheckType::BedFucker,
                            2.5,
                            false,
                            if self.is_en() {
                                format!("Broke encased bed through wall ({},{},{})", pos.x, pos.y, pos.z)
                            } else {
                                format!("隔墙挖破被包裹的床 ({},{},{})", pos.x, pos.y, pos.z)
                            },
                        ) {
                            violations.push(v);
                        }
                    } else {
                        // Already charged VL on START for this exact bed dig: keep the break
                        // cancelled without emitting a duplicate VL or second Kick/Ban, since
                        // `handler.rs` does not persist START cancellations across FINISH.
                        let bed_cfg = cfg.check(CheckType::BedFucker);
                        let cur_vl = data.vl(CheckType::BedFucker);
                        if bed_cfg.enabled
                            && bed_cfg.punish_action != PunishAction::Alert
                            && cur_vl >= bed_cfg.setback_vl
                        {
                            violations.push(CheckViolation {
                                player_uuid: data.uuid,
                                player_name: data.name.clone(),
                                check: CheckType::BedFucker,
                                vl: cur_vl,
                                added_vl: 0.0,
                                max_vl: bed_cfg.max_vl,
                                detail: if self.is_en() {
                                    format!(
                                        "Cancelled bed break already flagged on dig start ({},{},{})",
                                        pos.x, pos.y, pos.z
                                    )
                                } else {
                                    format!(
                                        "拦截已在开始挖掘时标记的床破坏 ({},{},{})",
                                        pos.x, pos.y, pos.z
                                    )
                                },
                                action: ViolationAction::Cancel,
                                cancelled: true,
                                setback_to: None,
                            });
                        }
                    }
                } else {
                    decay_check_vl(&mut data, CheckType::BedFucker, 0.20);
                }
            }

            // C1: All FastBreak checks below (unbreakable, nuker, timing, no-START) remain enforced
            // even while `pending_teleport` is active!
            let block_swapped_mid_dig = data.digging_target == Some(pos)
                && data.digging_block_id.is_some_and(|id| id != block_id);
            let hardness = block_hardness(block_id);
            if hardness < 0.0 {
                if !block_swapped_mid_dig {
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::FastBreak,
                        2.5,
                        false,
                        if self.is_en() {
                            format!("Attempted to break unbreakable block id={block_id}")
                        } else {
                            format!("尝试破坏不可破坏方块 id={block_id}")
                        },
                    ) {
                        violations.push(v);
                    }
                }
                clear_dig_state(&mut data);
                return violations;
            }

            // Compute effective haste/fatigue & instant-break status for Nuker + timing checks
            let effective_haste = data.haste_at_dig_start.max(data.haste_amplifier);
            let effective_fatigue = data
                .mining_fatigue_at_dig_start
                .min(data.mining_fatigue_amplifier);
            let haste_raw = if effective_haste > 0 {
                Some(effective_haste - 1)
            } else {
                None
            };
            let fatigue_raw = if effective_fatigue > 0 {
                Some(effective_fatigue - 1)
            } else {
                None
            };
            let is_instant_block = if hardness <= 0.0 {
                true
            } else if let Some(item_id) = held_item_id {
                is_vanilla_instant_break(
                    block_id,
                    item_id,
                    efficiency_level,
                    haste_raw,
                    fatigue_raw,
                    true,
                    false,
                )
            } else {
                false
            };

            // FastBreak / Nuker multi-block-per-client-tick check + C2 wall-time Nuker burst cap
            // (<= 3 non-instant blocks per 50ms so dummy Player packet spam cannot bypass Nuker!)
            let mut fastbreak_flagged_or_buffered = false;
            if now_ms.saturating_sub(data.last_dig_finish_ms) >= 45 {
                data.blocks_broken_this_client_tick = 0;
            }
            let movement_active = data.has_received_movement
                && data
                    .last_move_packet_ms
                    .is_some_and(|m| now_ms.saturating_sub(m) <= 250);
            let broken_count = if movement_active {
                if data.last_dig_client_tick == data.client_tick_counter {
                    data.blocks_broken_this_client_tick += 1;
                } else {
                    data.last_dig_client_tick = data.client_tick_counter;
                    data.blocks_broken_this_client_tick = 1;
                }
                data.blocks_broken_this_client_tick
            } else {
                if data.last_dig_tick == current_tick {
                    data.blocks_broken_this_tick += 1;
                } else {
                    data.last_dig_tick = current_tick;
                    data.blocks_broken_this_tick = 1;
                }
                data.blocks_broken_this_tick
            };
            data.last_dig_finish_ms = now_ms;

            let wall_burst_exceeded = if !is_instant_block {
                data.recent_dig_finishes_ms.push_back(now_ms);
                while let Some(&front) = data.recent_dig_finishes_ms.front() {
                    if now_ms.saturating_sub(front) > 50 {
                        data.recent_dig_finishes_ms.pop_front();
                    } else {
                        break;
                    }
                }
                while data.recent_dig_finishes_ms.len() > 16 {
                    data.recent_dig_finishes_ms.pop_front();
                }
                data.recent_dig_finishes_ms.len() > 3
            } else {
                false
            };

            if !is_instant_block
                && data.timer_stall_grace_ticks == 0
                && ((hardness > 0.0 && broken_count >= 3) || wall_burst_exceeded)
            {
                fastbreak_flagged_or_buffered = true;
                let burst_n = broken_count.max(data.recent_dig_finishes_ms.len() as u32);
                if let Some(v) = self.record_violation(
                    &cfg,
                    &mut data,
                    CheckType::FastBreak,
                    2.5,
                    false,
                    if self.is_en() {
                        format!("Nuker burst broke {burst_n} blocks in 1 tick (tick={current_tick})")
                    } else {
                        format!("范围秒挖 单Tick破坏 {burst_n} 个方块 (tick={current_tick})")
                    },
                ) {
                    violations.push(v);
                }
            }

            // FastBreak elapsed time vs exact tool/hardness/Haste/effective Mining Fatigue
            // (taking min of START and FINISH fatigue prevents expiring Miner Fatigue traps from false-flagging)
            let min_ms = expected_break_time_ms(
                block_id,
                held_item_id,
                efficiency_level,
                effective_haste,
                effective_fatigue,
            );
            if !block_swapped_mid_dig && (min_ms > 0 || hardness >= 0.2) {
                match (data.digging_start_ms, data.digging_target) {
                    (Some(start_ms), Some(start_pos)) if start_pos == pos => {
                        let wall_elapsed = now_ms.saturating_sub(start_ms);
                        // C2: bound tick_elapsed <= wall_elapsed + 150ms so dummy Player packet
                        // spam cannot break Obsidian in 2ms wall-time!
                        let tick_elapsed = data
                            .dig_start_client_tick
                            .map(|st| data.client_tick_counter.saturating_sub(st).saturating_mul(50))
                            .unwrap_or(0)
                            .min(wall_elapsed.saturating_add(150));
                        let effective_elapsed = wall_elapsed.max(tick_elapsed);
                        if min_ms > 0
                            && effective_elapsed < min_ms
                            && data.timer_stall_grace_ticks == 0
                        {
                            // min_ms already carries 0.75x lag tolerance; compute ratio vs estimated vanilla raw time
                            let raw_est = (min_ms as f64) / 0.75;
                            let short_block = raw_est < 1000.0;
                            let jitter_slack = if short_block {
                                (eff_ping_ms / 2).clamp(100, 250)
                            } else {
                                0
                            };
                            let adjusted_elapsed = effective_elapsed.saturating_add(jitter_slack);
                            let ratio = (adjusted_elapsed as f64) / raw_est.max(1.0);
                            if adjusted_elapsed < min_ms && ratio < 0.45 {
                                fastbreak_flagged_or_buffered = true;
                                let trigger_fast = if short_block {
                                    data.fastbreak_buffer += 1.0;
                                    if data.fastbreak_buffer >= 2.0 {
                                        data.fastbreak_buffer = 1.0;
                                        true
                                    } else {
                                        false
                                    }
                                } else {
                                    data.fastbreak_buffer = 0.0;
                                    true
                                };
                                if trigger_fast {
                                    if let Some(v) = self.record_violation(
                                        &cfg,
                                        &mut data,
                                        CheckType::FastBreak,
                                        2.0,
                                        false,
                                        if self.is_en() {
                                            format!(
                                                "Broke block id={block_id} in {effective_elapsed}ms < min={min_ms}ms"
                                            )
                                        } else {
                                            format!(
                                                "破坏方块 id={block_id} 用时 {effective_elapsed}ms < 最短耗时={min_ms}ms"
                                            )
                                        },
                                    ) {
                                        violations.push(v);
                                    }
                                }
                            } else if adjusted_elapsed.saturating_add(60) < min_ms {
                                // Borderline 0.45..0.75 ratio beyond 60ms jitter tolerance: 2-hit buffer
                                fastbreak_flagged_or_buffered = true;
                                data.fastbreak_buffer += 1.0;
                                if data.fastbreak_buffer >= 2.0 {
                                    data.fastbreak_buffer = 1.0;
                                    if let Some(v) = self.record_violation(
                                        &cfg,
                                        &mut data,
                                        CheckType::FastBreak,
                                        2.0,
                                        false,
                                        if self.is_en() {
                                            format!(
                                                "Broke block id={block_id} in {effective_elapsed}ms < min={min_ms}ms"
                                            )
                                        } else {
                                            format!(
                                                "破坏方块 id={block_id} 用时 {effective_elapsed}ms < 最短耗时={min_ms}ms"
                                            )
                                        },
                                    ) {
                                        violations.push(v);
                                    }
                                }
                            }
                        }
                    }
                    _ if hardness >= 0.2 && !is_instant_block => {
                        let ignored_start = data.last_ignored_dig_start.is_some_and(|(ipos, ts)| {
                            ipos == pos && now_ms.saturating_sub(ts) <= 10_000
                        });
                        if ignored_start {
                            data.last_ignored_dig_start = None;
                        } else {
                            fastbreak_flagged_or_buffered = true;
                            data.fastbreak_buffer += 1.0;
                            if data.fastbreak_buffer >= 2.0 {
                                data.fastbreak_buffer = 1.0;
                                if let Some(v) = self.record_violation(
                                    &cfg,
                                    &mut data,
                                    CheckType::FastBreak,
                                    2.0,
                                    false,
                                    if self.is_en() {
                                        format!("Broke block without sending START_DIGGING id={block_id}")
                                    } else {
                                        format!("未发送开始挖掘即破坏方块 id={block_id}")
                                    },
                                ) {
                                    violations.push(v);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }

            if !fastbreak_flagged_or_buffered {
                data.fastbreak_buffer = (data.fastbreak_buffer - 0.5).max(0.0);
                decay_check_vl(&mut data, CheckType::FastBreak, 0.20);
            }

            if block_id != BED_BLOCK_ID
                && data.digging_target == Some(pos)
                && violations.iter().any(|v| v.cancelled)
            {
                data.last_cancelled_dig_finish = Some((pos, now_ms));
            }
            clear_dig_state(&mut data);
        }

        violations
    }

    /// Evaluates block placements against `BadPackets` and `Scaffold`
    /// (air-placing without support, reach, and look-angle / face visibility mismatch).
    pub fn check_block_place(
        &self,
        uuid: Uuid,
        world: &str,
        placed_pos: BlockPos,
        face: u8,
        blocks: &dyn BlockLookup,
        now_ms: u64,
    ) -> Vec<CheckViolation> {
        self.check_block_place_ext(uuid, world, placed_pos, face, false, blocks, now_ms)
    }

    /// Extended block placement check supporting `replacing_in_place` (e.g. clicking tallgrass,
    /// snow layer, or fire directly rather than offsetting from an adjacent face).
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
        let mut violations = Vec::new();
        self.last_seen_now_ms.store(now_ms, Ordering::Relaxed);
        data.last_seen_now_ms = data.last_seen_now_ms.max(now_ms);
        data.last_right_click_ms = now_ms;
        data.unconfirmed_dup_posrot_ms = None;
        data.last_dup_posrot_ms = None;

        // 1. BadPackets: face must be 0..=5 or 255 (use item in air)
        if face > 5 && face != 255 {
            if data.exempt {
                return violations;
            }
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::BadPackets,
                2.0,
                false,
                if self.is_en() {
                    format!("Invalid block place face={face}")
                } else {
                    format!("非法放置朝向 face={face}")
                },
            ) {
                violations.push(v);
            }
            return violations;
        }
        if face == 255 {
            return violations;
        }

        if data.exempt
            || data.exempt_ticks > 0
            || data.world.as_ref() != world
            || matches!(data.gamemode, GameMode::Creative | GameMode::Spectator)
        {
            if data.world.as_ref() == world && data.gamemode != GameMode::Spectator {
                self.record_recent_block_places_at(world, &[placed_pos], now_ms);
            }
            return violations;
        }

        let pending_tp = data.pending_teleport.is_some() && data.pending_teleport_ticks > 0;
        let dir = Direction::from_u8(face).expect("face 0..=5 validated above");

        // 2. Scaffold: AirPlace (H3: clicked reference block `ref_pos` must DIRECTLY be
        //    placeable-against — never fall back to 6 unrelated neighbors when clicking AIR/liquid!
        //    C1: enforced even during `pending_teleport`!)
        let ref_pos = if replacing_in_place {
            placed_pos
        } else {
            placed_pos.offset(dir.opposite())
        };
        let ref_state = blocks.get_block(world, ref_pos);
        if !(is_placeable_against(blocks, ref_state)
            || (replacing_in_place && ref_state.block_id() == block::FIRE))
        {
            // Exempt 1-RTT races where another player or an explosion just broke `ref_pos`, or
            // `ref_pos` was a recently cancelled placement (the server still safely rejects the
            // placement without emitting a false Scaffold VL).
            let eff_ping_ms = if data.has_ping_sample {
                u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
            } else {
                150
            };
            let ref_recently_broken_by_other = self
                .recent_world_breaks
                .world_shard(world)
                .and_then(|shard| {
                    recent_break_in_world(
                        &shard.read(),
                        ref_pos,
                        uuid,
                        now_ms,
                        eff_ping_ms + 300,
                    )
                })
                .is_some_and(|prev_state| is_placeable_against(blocks, prev_state));
            let ref_recently_cancelled = data.recent_cancelled_place.iter().any(|&(cpos, ts)| {
                cpos == ref_pos && now_ms.saturating_sub(ts) <= eff_ping_ms + 300
            });
            if ref_recently_broken_by_other || ref_recently_cancelled {
                return violations;
            }
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::Scaffold,
                2.5,
                false,
                if self.is_en() {
                    format!(
                        "Air-placed block ({},{},{}) against non-solid support",
                        placed_pos.x, placed_pos.y, placed_pos.z
                    )
                } else {
                    format!(
                        "凌空放置方块 ({},{},{}) 目标依附面无有效方块",
                        placed_pos.x, placed_pos.y, placed_pos.z
                    )
                },
            ) {
                violations.push(v);
            }
            return violations;
        }

        // Skip only position/angle-dependent Scaffold checks while pending_teleport
        if pending_tp {
            self.record_recent_block_places_at(world, &[placed_pos], now_ms);
            return violations;
        }

        // 3. Scaffold: Face-AABB Reach & look-angle / face visibility check (including physics-scaled prediction)
        let recent_sneak_toggle = now_ms.saturating_sub(data.prev_sneaking_changed_ms) <= 250;
        let pred_loc = physics_predicted_location(&data);
        let pred_differs = data.location.distance_squared(&pred_loc) > 1e-9;
        let prev_loc = data.prev_location.filter(|prev| {
            let d2 = data.location.distance_squared(prev);
            d2 > 1e-9 && d2 <= 4.0 && (!pred_differs || pred_loc.distance_squared(prev) > 1e-9)
        });
        let mut eyes = Vec::with_capacity(12);
        for loc in [Some(data.location), pred_differs.then_some(pred_loc), prev_loc]
            .into_iter()
            .flatten()
        {
            eyes.extend(candidate_eye_positions(&loc, data.sneaking).into_iter().flatten());
            if data.sneaking && recent_sneak_toggle {
                eyes.push((loc.x, loc.y + 1.62, loc.z));
            }
            if data.protocol_version >= 477 && !data.sneaking {
                eyes.push((loc.x, loc.y + 1.27, loc.z));
            }
            if data.protocol_version >= 393 {
                let in_water = is_in_medium(world, &loc, blocks, is_liquid);
                let is_crawling_114 = data.protocol_version >= 477
                    && effective_phase_height(
                        world,
                        &loc,
                        &loc,
                        data.sneaking,
                        data.protocol_version,
                        in_water,
                        blocks,
                    ) <= 0.6;
                if in_water || is_crawling_114 {
                    eyes.push((loc.x, loc.y + 0.40, loc.z));
                }
            }
        }

        let (nx, ny, nz) = dir.offset();
        let rx = ref_pos.x as f64;
        let ry = ref_pos.y as f64;
        let rz = ref_pos.z as f64;
        let face_center = (
            rx + 0.5 + (nx as f64) * 0.5,
            ry + 0.5 + (ny as f64) * 0.5,
            rz + 0.5 + (nz as f64) * 0.5,
        );
        let face_aabb = if replacing_in_place {
            Aabb::from_block_pos(placed_pos)
        } else {
            Aabb::new(
                if nx > 0 { rx + 1.0 } else { rx },
                if ny > 0 { ry + 1.0 } else { ry },
                if nz > 0 { rz + 1.0 } else { rz },
                if nx < 0 { rx } else { rx + 1.0 },
                if ny < 0 { ry } else { ry + 1.0 },
                if nz < 0 { rz } else { rz + 1.0 },
            )
        };
        let block_center = (
            placed_pos.x as f64 + 0.5,
            placed_pos.y as f64 + 0.5,
            placed_pos.z as f64 + 0.5,
        );

        let face_dist = eyes
            .iter()
            .map(|eye| face_aabb.distance_to_point(eye.0, eye.1, eye.2))
            .fold(f64::INFINITY, f64::min);

        if face_dist > 5.8 {
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::Scaffold,
                2.0,
                false,
                if self.is_en() {
                    format!("Block place reach={face_dist:.2} > max 5.8")
                } else {
                    format!("放置方块距离={face_dist:.2} > 上限 5.8")
                },
            ) {
                violations.push(v);
            }
            return violations;
        }

        let center_dist = eyes
            .iter()
            .map(|eye| {
                let dx = block_center.0 - eye.0;
                let dy = block_center.1 - eye.1;
                let dz = block_center.2 - eye.2;
                (dx * dx + dy * dy + dz * dz).sqrt()
            })
            .fold(f64::INFINITY, f64::min);

        let mut angle_buffered = false;
        if center_dist > 0.75 {
            let prev_angles = data
                .prev_tick_angles
                .filter(|(_, _, ts)| now_ms >= *ts && now_ms - *ts <= 150)
                .map(|(y, p, _)| (y, p));
            let angles: [Option<(f32, f32)>; 2] = [
                Some((data.location.yaw, data.location.pitch)),
                prev_angles,
            ];

            let mut dot_best = f64::NEG_INFINITY;
            let mut best_face_side = f64::NEG_INFINITY;

            for &eye in &eyes {
                let face_side = (eye.0 - face_center.0) * (nx as f64)
                    + (eye.1 - face_center.1) * (ny as f64)
                    + (eye.2 - face_center.2) * (nz as f64);
                best_face_side = best_face_side.max(face_side);

                let quad_eye = face_aabb.closest_point(eye.0, eye.1, eye.2);

                for &(yaw, pitch) in angles.iter().flatten() {
                    let look = look_vector(yaw, pitch);

                    dot_best = dot_best
                        .max(look_dot_to_point(eye, look, block_center))
                        .max(look_dot_to_point(eye, look, face_center))
                        .max(look_dot_to_point(eye, look, quad_eye));

                    let denom =
                        look.0 * (nx as f64) + look.1 * (ny as f64) + look.2 * (nz as f64);
                    if denom.abs() > 1e-6 {
                        let t = ((face_center.0 - eye.0) * (nx as f64)
                            + (face_center.1 - eye.1) * (ny as f64)
                            + (face_center.2 - eye.2) * (nz as f64))
                            / denom;
                        if t > 0.0 && t <= 8.0 {
                            let hit = (
                                eye.0 + look.0 * t,
                                eye.1 + look.1 * t,
                                eye.2 + look.2 * t,
                            );
                            let quad_ray = face_aabb.closest_point(hit.0, hit.1, hit.2);
                            dot_best = dot_best.max(look_dot_to_point(eye, look, quad_ray));
                        }
                    }
                }
            }

            let check_face_side = !replacing_in_place && is_full_cube(blocks, ref_state);
            // M8: relax min_face_side during active knockback so KB-clutch placements never FP
            let kb_active_scaf = data.kb_grace_ticks > 0 || !data.pending_knockbacks.is_empty();
            let kb_side_slack = if kb_active_scaf {
                data.kb_horiz_allowance.max(0.65)
            } else {
                0.0
            };
            let min_face_side =
                -0.55 * (1.0 + 0.25 * f64::from(data.speed_amplifier)) - kb_side_slack;
            let face_side_bad = check_face_side && best_face_side < min_face_side;
            let blatant_face_side = check_face_side && best_face_side < (min_face_side - 0.85);
            let dot_bad = dot_best < 0.30;

            if face_side_bad || dot_bad {
                let trigger_scaffold = if blatant_face_side || !data.has_received_movement {
                    true
                } else {
                    // 180° emergency clutch / Telly bridge / edge-sprint Action-before-Move/Look
                    // tolerance: buffer 1 tick and refund if next Move/Look within 75ms satisfies
                    // BOTH look-dot AND face_side (M8).
                    angle_buffered = true;
                    data.scaffold_angle_buffer += 1.0;
                    data.pending_scaffold_place = Some(PendingScaffoldPlace {
                        face_aabb,
                        face_center,
                        block_center,
                        normal: (nx, ny, nz),
                        check_face_side,
                        min_face_side,
                        placed_at_ms: now_ms,
                    });
                    if data.scaffold_angle_buffer >= 2.0 {
                        data.scaffold_angle_buffer = 1.0;
                        true
                    } else {
                        false
                    }
                };
                if trigger_scaffold {
                    let pitch = data.location.pitch;
                    if let Some(v) = self.record_violation(
                        &cfg,
                        &mut data,
                        CheckType::Scaffold,
                        2.0,
                        false,
                        if self.is_en() {
                            format!(
                                "Abnormal placement angle dot={dot_best:.2} face_side={best_face_side:.2} pitch={pitch:.1}"
                            )
                        } else {
                            format!(
                                "放置视角或朝向异常 dot={dot_best:.2} face_side={best_face_side:.2} pitch={pitch:.1}"
                            )
                        },
                    ) {
                        violations.push(v);
                    }
                    if violations.iter().all(|v| !v.cancelled) {
                        self.record_recent_block_places_at(world, &[placed_pos], now_ms);
                    }
                    return violations;
                }
            }
        }

        // Gently decay Scaffold VL & angle buffer on clean placements so rare borderline flicks never accumulate
        if violations.is_empty() && !angle_buffered {
            data.scaffold_angle_buffer = (data.scaffold_angle_buffer - 0.5).max(0.0);
            decay_check_vl(&mut data, CheckType::Scaffold, 0.25);
        }

        if violations.iter().all(|v| !v.cancelled) {
            self.record_recent_block_places_at(world, &[placed_pos], now_ms);
        }

        violations
    }

    /// Evaluates hotbar slot selection (`HeldItemChange 0x09`) against `BadPackets`.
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
        if !(0..=8).contains(&slot) {
            if data.exempt {
                return Vec::new();
            }
            if let Some(v) = self.record_violation(
                &cfg,
                &mut data,
                CheckType::BadPackets,
                2.0,
                false,
                if self.is_en() {
                    format!("Invalid hotbar slot={slot}")
                } else {
                    format!("非法快捷栏槽位 slot={slot}")
                },
            ) {
                return vec![v];
            }
        }
        Vec::new()
    }

    fn record_violation(
        &self,
        cfg: &CompiledAnticheatConfig,
        data: &mut PlayerCheckData,
        check: CheckType,
        added_vl: f64,
        is_movement_check: bool,
        detail: String,
    ) -> Option<CheckViolation> {
        let check_cfg = cfg.check(check);
        if !check_cfg.enabled {
            return None;
        }

        let vl_slot = &mut data.vl_map[check.index()];
        *vl_slot += added_vl;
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

        let (action, cancelled, setback_to) = if new_vl >= check_cfg.max_vl {
            let punish_msg = || match self.language() {
                ServerLanguage::Zh => format!(
                    "§c[反作弊] 检测到异常行为：{}（VL {:.1}/{:.1}）",
                    check.display_name_zh(),
                    new_vl,
                    check_cfg.max_vl
                ),
                ServerLanguage::En => format!(
                    "§c[AntiCheat] Unfair advantage detected: {} (VL {:.1}/{:.1})",
                    check.display_name(),
                    new_vl,
                    check_cfg.max_vl
                ),
            };
            match punish {
                PunishAction::Ban if cfg.auto_kick_enabled => (
                    ViolationAction::Ban(punish_msg()),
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
                    ViolationAction::Kick(punish_msg()),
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
            added_vl,
            max_vl: check_cfg.max_vl,
            detail,
            action,
            cancelled,
            setback_to,
        })
    }
}

const LOCAL_VOLUME_CAP: usize = 256;

/// Stack-allocated per-packet block snapshot covering `[prev..to]` around a moving player.
///
/// Populated once via [`BlockLookup::sample_box`] so all movement physics checks read from L1
/// stack memory instead of acquiring 90–396 chunk locks per packet, transparently falling back to
/// `inner.get_block` for any out-of-bounds query (e.g. a distant `last_safe_ground`).
struct CachedBlockVolume<'a> {
    world: &'a str,
    inner: &'a dyn BlockLookup,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    dx: usize,
    dy: usize,
    dz: usize,
    blocks: [BlockState; LOCAL_VOLUME_CAP],
}

impl<'a> CachedBlockVolume<'a> {
    fn new_for_move(
        world: &'a str,
        prev: &Location,
        to: &Location,
        inner: &'a dyn BlockLookup,
    ) -> Self {
        let try_bounds = |x0: f64, x1: f64, y0: f64, y1: f64, z0: f64, z1: f64| -> Option<(i32, i32, i32, usize, usize, usize)> {
            let min_x = x0.floor() as i32;
            let max_x = x1.floor() as i32;
            let min_y = y0.floor() as i32;
            let max_y = y1.floor() as i32;
            let min_z = z0.floor() as i32;
            let max_z = z1.floor() as i32;
            let dx = max_x.checked_sub(min_x)?.checked_add(1)? as usize;
            let dy = max_y.checked_sub(min_y)?.checked_add(1)? as usize;
            let dz = max_z.checked_sub(min_z)?.checked_add(1)? as usize;
            if dx.checked_mul(dy)?.checked_mul(dz)? <= LOCAL_VOLUME_CAP {
                Some((min_x, min_y, min_z, dx, dy, dz))
            } else {
                None
            }
        };

        let (min_x, min_y, min_z, dx, dy, dz) = try_bounds(
            prev.x.min(to.x) - 0.55,
            prev.x.max(to.x) + 0.55,
            prev.y.min(to.y) - 1.65,
            prev.y.max(to.y) + 2.25,
            prev.z.min(to.z) - 0.55,
            prev.z.max(to.z) + 0.55,
        )
        .or_else(|| {
            try_bounds(
                prev.x.min(to.x) - 0.31,
                prev.x.max(to.x) + 0.31,
                prev.y.min(to.y) - 1.65,
                prev.y.max(to.y) + 2.25,
                prev.z.min(to.z) - 0.31,
                prev.z.max(to.z) + 0.31,
            )
        })
        .or_else(|| {
            try_bounds(
                to.x - 0.55,
                to.x + 0.55,
                to.y - 1.65,
                to.y + 2.25,
                to.z - 0.55,
                to.z + 0.55,
            )
        })
        .unwrap_or((0, 0, 0, 0, 0, 0));

        let mut blocks = [BlockState::AIR; LOCAL_VOLUME_CAP];
        let total = dx * dy * dz;
        if total > 0 {
            inner.sample_box(world, min_x, min_y, min_z, dx, dy, dz, &mut blocks[..total]);
        }
        Self {
            world,
            inner,
            min_x,
            min_y,
            min_z,
            dx,
            dy,
            dz,
            blocks,
        }
    }
}

impl BlockLookup for CachedBlockVolume<'_> {
    #[inline]
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        if world == self.world && self.dx > 0 {
            let ix = i64::from(pos.x) - i64::from(self.min_x);
            let iy = i64::from(pos.y) - i64::from(self.min_y);
            let iz = i64::from(pos.z) - i64::from(self.min_z);
            if ix >= 0
                && iy >= 0
                && iz >= 0
                && (ix as usize) < self.dx
                && (iy as usize) < self.dy
                && (iz as usize) < self.dz
            {
                return self.blocks
                    [((iy as usize) * self.dz + (iz as usize)) * self.dx + (ix as usize)];
            }
        }
        self.inner.get_block(world, pos)
    }

    #[inline]
    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.inner.is_chunk_loaded(world, pos)
    }

    #[inline]
    fn is_solid(&self, state: BlockState) -> bool {
        self.inner.is_solid(state)
    }
}

fn resolve_safe_setback_location(
    world: &str,
    data: &mut PlayerCheckData,
    prev_opt: Option<Location>,
    in_liq: bool,
    blocks: &dyn BlockLookup,
) -> Location {
    let proto = data.protocol_version;
    let safe_is_encased = is_inside_full_cube(
        world,
        &data.last_safe_ground,
        data.sneaking,
        proto,
        in_liq,
        blocks,
    );
    if has_ground_support_below_for_protocol(world, &data.last_safe_ground, proto, blocks)
        && !safe_is_encased
    {
        return data.last_safe_ground;
    }
    if let Some(prev) = prev_opt {
        if has_ground_support_below_for_protocol(world, &prev, proto, blocks)
            && !is_inside_full_cube(world, &prev, data.sneaking, proto, in_liq, blocks)
        {
            data.last_safe_ground = prev;
            return prev;
        }
    }
    if safe_is_encased {
        for dy_up in 1..=4 {
            let cand = Location::new(
                data.last_safe_ground.x,
                data.last_safe_ground.y + f64::from(dy_up),
                data.last_safe_ground.z,
                data.last_safe_ground.yaw,
                data.last_safe_ground.pitch,
                true,
            );
            if !is_inside_full_cube(world, &cand, data.sneaking, proto, in_liq, blocks) {
                return cand;
            }
        }
    }
    data.last_safe_ground
}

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

fn candidate_eye_positions(loc: &Location, sneaking: bool) -> [Option<(f64, f64, f64)>; 2] {
    [
        Some(eye_position(loc, sneaking)),
        if sneaking {
            Some((loc.x, loc.y + 1.27, loc.z))
        } else {
            None
        },
    ]
}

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

#[inline]
fn decay_check_vl(data: &mut PlayerCheckData, check: CheckType, amount: f64) {
    let slot = &mut data.vl_map[check.index()];
    if *slot > 0.0 {
        *slot = (*slot - amount).max(0.0);
    }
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
    data.dig_start_bed_pos = None;
    data.dig_start_bed_los_clear = false;
    data.dig_start_bed_flagged = false;
}

#[inline]
fn potion_remove_tail_ticks(data: &PlayerCheckData) -> (u32, u32) {
    if data.has_ping_sample {
        let ping_ticks = data.ping_ms.min(MAX_COMPENSATED_PING_U32).div_ceil(50);
        (
            ping_ticks.saturating_add(5).clamp(5, 24),
            ping_ticks.saturating_add(7).clamp(7, 24),
        )
    } else {
        (8, 10)
    }
}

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

fn recent_break_in_world(
    world_map: &HashMap<BlockPos, (BlockState, u64, Option<Uuid>)>,
    pos: BlockPos,
    player_uuid: Uuid,
    now_ms: u64,
    break_win_ms: u64,
) -> Option<BlockState> {
    let &(prev_state, ts, breaker) = world_map.get(&pos)?;
    let age_ok = breaker != Some(player_uuid)
        && if now_ms >= ts {
            now_ms - ts <= break_win_ms
        } else {
            ts - now_ms <= 100
        };
    if age_ok {
        Some(prev_state)
    } else {
        None
    }
}

fn kb_decay_ticks(expected_horiz: f64) -> u32 {
    if expected_horiz <= 0.35 {
        10
    } else {
        ((0.35 / expected_horiz).ln() / 0.91_f64.ln())
            .ceil()
            .clamp(10.0, 28.0) as u32
    }
}

fn clamped_predicted_location_asym(
    loc: &Location,
    velocity: (f64, f64, f64),
    max_horiz: f64,
    max_vert_up: f64,
    max_vert_down: f64,
) -> Location {
    let (vx, vy, vz) = velocity;
    let vh = (vx * vx + vz * vz).sqrt();
    let (cvx, cvz) = if vh > max_horiz && vh > 1e-9 {
        let s = max_horiz / vh;
        (vx * s, vz * s)
    } else {
        (vx, vz)
    };
    let cvy = vy.clamp(-max_vert_down, max_vert_up);
    Location::new(
        loc.x + cvx,
        loc.y + cvy,
        loc.z + cvz,
        loc.yaw,
        loc.pitch,
        loc.on_ground,
    )
}

fn physics_predicted_location(data: &PlayerCheckData) -> Location {
    let speed_mult = 1.0 + 0.25 * f64::from(data.speed_amplifier);
    let kb_active = data.kb_grace_ticks > 0 || !data.pending_knockbacks.is_empty();
    let max_horiz = if kb_active {
        1.2_f64.max(0.65 * speed_mult)
    } else {
        0.65 * speed_mult
    };
    let max_vert_up = 0.45 + 0.10 * f64::from(data.jump_amplifier);
    let max_vert_down = if data.velocity.1 < -0.35 { 1.5 } else { 0.45 };
    clamped_predicted_location_asym(
        &data.location,
        data.velocity,
        max_horiz,
        max_vert_up,
        max_vert_down,
    )
}

#[allow(clippy::too_many_arguments)]
fn attack_candidate_eyes(
    world: &str,
    loc: &Location,
    pred_loc: &Location,
    prev_loc: Option<&Location>,
    sneaking: bool,
    protocol_version: i32,
    recent_sneak_toggle: bool,
    blocks: &dyn BlockLookup,
) -> Vec<(f64, f64, f64)> {
    let mut eyes = Vec::with_capacity(12);
    let pred_differs = loc.distance_squared(pred_loc) > 1e-9;
    let distinct_prev = prev_loc.filter(|&prev| {
        let d2 = loc.distance_squared(prev);
        d2 > 1e-9 && d2 <= 4.0 && (!pred_differs || pred_loc.distance_squared(prev) > 1e-9)
    });
    for cand in [Some(loc), pred_differs.then_some(pred_loc), distinct_prev]
        .into_iter()
        .flatten()
    {
        eyes.push(eye_position_for_protocol(cand, sneaking, protocol_version));
        if protocol_version >= 477 {
            if recent_sneak_toggle {
                eyes.push((cand.x, cand.y + 1.62, cand.z));
                eyes.push((cand.x, cand.y + 1.27, cand.z));
            } else if !sneaking
                && has_ceiling_above(world, cand, true, protocol_version, blocks)
            {
                eyes.push((cand.x, cand.y + 1.27, cand.z));
            }
        } else if recent_sneak_toggle {
            eyes.push((cand.x, cand.y + 1.54, cand.z));
            eyes.push((cand.x, cand.y + 1.62, cand.z));
        }
        if protocol_version >= 393 {
            let in_water = is_in_medium(world, cand, blocks, is_liquid);
            let is_crawling_114 = protocol_version >= 477
                && effective_phase_height(
                    world,
                    cand,
                    cand,
                    sneaking,
                    protocol_version,
                    in_water,
                    blocks,
                ) <= 0.6;
            if in_water || is_crawling_114 {
                eyes.push((cand.x, cand.y + 0.40, cand.z));
            }
        }
    }
    eyes
}

fn post_look_faces_scaffold(
    pending: &PendingScaffoldPlace,
    to: &Location,
    sneaking: bool,
    recent_sneak_toggle: bool,
    protocol_version: i32,
    world: &str,
    blocks: &dyn BlockLookup,
) -> bool {
    let post_look = look_vector(to.yaw, to.pitch);
    let mut post_eyes = Vec::with_capacity(6);
    post_eyes.extend(candidate_eye_positions(to, sneaking).into_iter().flatten());
    if sneaking && recent_sneak_toggle {
        post_eyes.push((to.x, to.y + 1.62, to.z));
    }
    if protocol_version >= 477 && !sneaking {
        post_eyes.push((to.x, to.y + 1.27, to.z));
    }
    if protocol_version >= 393 {
        let in_water = is_in_medium(world, to, blocks, is_liquid);
        let is_crawling_114 = protocol_version >= 477
            && effective_phase_height(world, to, to, sneaking, protocol_version, in_water, blocks)
                <= 0.6;
        if in_water || is_crawling_114 {
            post_eyes.push((to.x, to.y + 0.40, to.z));
        }
    }
    let (nx, ny, nz) = pending.normal;
    let mut post_dot = f64::NEG_INFINITY;
    let mut post_best_face_side = f64::NEG_INFINITY;
    for eye in post_eyes {
        let face_side = (eye.0 - pending.face_center.0) * f64::from(nx)
            + (eye.1 - pending.face_center.1) * f64::from(ny)
            + (eye.2 - pending.face_center.2) * f64::from(nz);
        post_best_face_side = post_best_face_side.max(face_side);

        let quad_eye = pending.face_aabb.closest_point(eye.0, eye.1, eye.2);
        post_dot = post_dot
            .max(look_dot_to_point(eye, post_look, pending.block_center))
            .max(look_dot_to_point(eye, post_look, pending.face_center))
            .max(look_dot_to_point(eye, post_look, quad_eye));
        let denom =
            post_look.0 * f64::from(nx) + post_look.1 * f64::from(ny) + post_look.2 * f64::from(nz);
        if denom.abs() > 1e-6 {
            let t = ((pending.face_center.0 - eye.0) * f64::from(nx)
                + (pending.face_center.1 - eye.1) * f64::from(ny)
                + (pending.face_center.2 - eye.2) * f64::from(nz))
                / denom;
            if t > 0.0 && t <= 8.0 {
                let hit = (
                    eye.0 + post_look.0 * t,
                    eye.1 + post_look.1 * t,
                    eye.2 + post_look.2 * t,
                );
                let quad_ray = pending.face_aabb.closest_point(hit.0, hit.1, hit.2);
                post_dot = post_dot.max(look_dot_to_point(eye, post_look, quad_ray));
            }
        }
    }
    let face_side_ok = !pending.check_face_side || post_best_face_side >= pending.min_face_side;
    post_dot >= 0.30 && face_side_ok
}

fn post_look_faces_attack(
    pending: &PendingAttackFov,
    to: &Location,
    sneaking: bool,
    protocol_version: i32,
    world: &str,
    blocks: &dyn BlockLookup,
) -> bool {
    let look = look_vector(to.yaw, to.pitch);
    let eyes = attack_candidate_eyes(
        world,
        to,
        to,
        None,
        sneaking,
        protocol_version,
        true,
        blocks,
    );
    for aabb in &pending.target_aabbs {
        let expanded = aabb.expanded(0.35, 0.2, 0.35);
        for &cand_eye in &eyes {
            if expanded.contains_point(cand_eye.0, cand_eye.1, cand_eye.2)
                || expanded.ray_intersects(cand_eye, look, 8.0)
            {
                return true;
            }
            let closest = expanded.closest_point(cand_eye.0, cand_eye.1, cand_eye.2);
            if look_dot_to_point(cand_eye, look, closest) >= COS_75_DEG {
                return true;
            }
            for pt in expanded.corners_and_face_centers() {
                if look_dot_to_point(cand_eye, look, pt) >= COS_75_DEG {
                    return true;
                }
            }
        }
    }
    false
}

fn is_on_recent_cancelled_place(loc: &Location, data: &PlayerCheckData, now_ms: u64) -> bool {
    if data.recent_cancelled_place.is_empty() {
        return false;
    }
    let eff_ping = if data.has_ping_sample {
        u64::from(data.ping_ms).min(MAX_COMPENSATED_PING_MS)
    } else {
        150
    };
    let max_age = eff_ping + 200;
    data.recent_cancelled_place.iter().any(|&(cpos, ts)| {
        if now_ms.saturating_sub(ts) > max_age {
            return false;
        }
        let bx0 = cpos.x as f64;
        let bx1 = bx0 + 1.0;
        let bz0 = cpos.z as f64;
        let bz1 = bz0 + 1.0;
        let by = cpos.y as f64;
        (loc.x + 0.35) >= bx0
            && (loc.x - 0.35) <= bx1
            && (loc.z + 0.35) >= bz0
            && (loc.z - 0.35) <= bz1
            && loc.y >= by - 0.10
            && loc.y <= by + 1.65
    })
}

fn is_loc_chunks_loaded(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    let min_x = (loc.x - 0.3).floor() as i32;
    let max_x = (loc.x + 0.3).floor() as i32;
    let min_z = (loc.z - 0.3).floor() as i32;
    let max_z = (loc.z + 0.3).floor() as i32;
    let sample_y = (loc.y.floor() as i32).clamp(0, 255);
    let min_cx = min_x.div_euclid(16);
    let max_cx = max_x.div_euclid(16);
    let min_cz = min_z.div_euclid(16);
    let max_cz = max_z.div_euclid(16);
    for cx in min_cx..=max_cx {
        for cz in min_cz..=max_cz {
            if !blocks.is_chunk_loaded(world, BlockPos::new(cx * 16, sample_y, cz * 16)) {
                return false;
            }
        }
    }
    true
}

fn pending_vertical_kb_upward_bounds(
    queue: &std::collections::VecDeque<PendingVerticalKb>,
) -> (f64, f64) {
    let mut sum_add_pos = 0.0_f64;
    let mut max_rep = 0.0_f64;
    for vkb in queue {
        if vkb.is_additive {
            if vkb.vy > 0.0 {
                sum_add_pos += vkb.vy;
            }
        } else if vkb.vy > max_rep {
            max_rep = vkb.vy;
        }
    }
    (sum_add_pos, max_rep)
}

fn consume_pending_vertical_kb_takeoff(
    queue: &mut std::collections::VecDeque<PendingVerticalKb>,
    dy: f64,
    max_jump_dy: f64,
) -> bool {
    // 1. Prefer consuming a single matching non-additive (replace) impulse
    if let Some(idx) = queue
        .iter()
        .position(|vkb| !vkb.is_additive && vkb.vy > 0.0 && dy <= vkb.vy + 0.10)
    {
        queue.remove(idx);
        return true;
    }
    // 2. Single matching additive (explosion + jump) impulse
    if let Some(idx) = queue
        .iter()
        .position(|vkb| vkb.is_additive && vkb.vy > 0.0 && dy <= max_jump_dy + vkb.vy + 0.12)
    {
        queue.remove(idx);
        return true;
    }
    // 3. Combined multiple additive impulses (e.g. Double-TNT within 1 RTT)
    let needed = (dy - max_jump_dy).max(0.0);
    let mut add_count = 0usize;
    let mut sum_add = 0.0;
    for vkb in queue.iter() {
        if vkb.is_additive && vkb.vy > 0.0 {
            add_count += 1;
            sum_add += vkb.vy;
        }
    }
    if add_count >= 2 && needed <= sum_add + 0.12 {
        let mut covered = 0.0;
        let mut i = 0;
        while i < queue.len() && (covered == 0.0 || covered + 0.12 < needed) {
            if queue[i].is_additive && queue[i].vy > 0.0 {
                covered += queue[i].vy;
                queue.remove(i);
            } else {
                i += 1;
            }
        }
        return true;
    }
    false
}

fn consume_pending_vertical_kb_midair_up(
    queue: &mut std::collections::VecDeque<PendingVerticalKb>,
    dy: f64,
    prev_vy: f64,
    expected_vy: f64,
) -> bool {
    if dy < expected_vy - 0.30 {
        return false;
    }
    // 1. Single matching replace impulse (EntityVelocity)
    if let Some(idx) = queue
        .iter()
        .position(|vkb| !vkb.is_additive && vkb.vy > 0.0 && dy <= vkb.vy + 0.10)
    {
        queue.remove(idx);
        return true;
    }
    // 2. Single matching additive impulse (Explosion)
    let base_up = prev_vy.max(0.0);
    if let Some(idx) = queue
        .iter()
        .position(|vkb| vkb.is_additive && vkb.vy > 0.0 && dy <= base_up + vkb.vy + 0.12)
    {
        queue.remove(idx);
        return true;
    }
    // 3. Combined multiple additive impulses (Double-TNT within 1 RTT)
    let mut add_count = 0usize;
    let mut sum_add = 0.0;
    for vkb in queue.iter() {
        if vkb.is_additive && vkb.vy > 0.0 {
            add_count += 1;
            sum_add += vkb.vy;
        }
    }
    if add_count >= 2 && dy <= base_up + sum_add + 0.12 {
        let needed = (dy - base_up).max(0.0);
        let mut covered = 0.0;
        let mut i = 0;
        while i < queue.len() && (covered == 0.0 || covered + 0.12 < needed) {
            if queue[i].is_additive && queue[i].vy > 0.0 {
                covered += queue[i].vy;
                queue.remove(i);
            } else {
                i += 1;
            }
        }
        return true;
    }
    false
}

fn consume_pending_vertical_kb_midair_down(
    queue: &mut std::collections::VecDeque<PendingVerticalKb>,
    dy: f64,
    expected_vy: f64,
) -> bool {
    // 1. Single negative replace impulse
    if let Some(idx) = queue
        .iter()
        .position(|vkb| !vkb.is_additive && vkb.vy < -0.25 && dy >= vkb.vy - 0.15)
    {
        queue.remove(idx);
        return true;
    }
    // 2. Single or combined negative additive impulse (overhead explosion)
    if let Some(idx) = queue
        .iter()
        .position(|vkb| vkb.is_additive && vkb.vy < 0.0 && dy >= expected_vy + vkb.vy - 0.15)
    {
        queue.remove(idx);
        return true;
    }
    let sum_neg: f64 = queue
        .iter()
        .filter(|vkb| vkb.is_additive && vkb.vy < 0.0)
        .map(|vkb| vkb.vy)
        .sum();
    if sum_neg < 0.0 && dy >= expected_vy + sum_neg - 0.15 {
        queue.retain(|vkb| !(vkb.is_additive && vkb.vy < 0.0));
        return true;
    }
    false
}

fn has_partial_block_near_for_protocol(
    world: &str,
    loc: &Location,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let min_x = (loc.x - 0.35).floor() as i32;
    let max_x = (loc.x + 0.35).floor() as i32;
    let min_z = (loc.z - 0.35).floor() as i32;
    let max_z = (loc.z + 0.35).floor() as i32;
    let min_y = (loc.y - 1.6).floor() as i32;
    let max_y = (loc.y + 0.5).floor() as i32;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let state = blocks.get_block(world, BlockPos::new(bx, by, bz));
                if block_collision_top_y_for_protocol(state, protocol_version).is_some()
                    && !is_full_cube(blocks, state)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Returns `true` when `above_state` directly obstructs standing on the top surface of `state`
/// (either a full cube or a stacked vertical column of panes/bars/fences/walls/doors/chests/cactus),
/// preventing spider wall-climb exploits along non-full-cube vertical walls.
fn is_above_obstructing_top(
    blocks: &dyn BlockLookup,
    state: BlockState,
    above_state: BlockState,
) -> bool {
    if is_full_cube(blocks, above_state) {
        return true;
    }
    let id = state.block_id();
    above_state.block_id() == id
        && matches!(
            id,
            block::GLASS_PANE
                | block::STAINED_GLASS_PANE
                | block::IRON_BARS
                | block::FENCE
                | block::COBBLESTONE_WALL
                | 113
                | 188..=192
                | block::FENCE_GATE
                | 183..=187
                | block::WOODEN_DOOR
                | block::IRON_DOOR
                | 193..=197
                | block::SOUL_SAND
                | block::CACTUS
                | block::ANVIL
                | block::CHEST
                | block::TRAPPED_CHEST
                | block::ENDER_CHEST
        )
}

fn has_adjacent_step_surface(
    world: &str,
    loc: &Location,
    ref_y: f64,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    has_adjacent_step_surface_in_range(
        world,
        loc,
        ref_y + 1e-4,
        ref_y + 0.65,
        protocol_version,
        blocks,
    )
}

fn has_adjacent_step_surface_in_range(
    world: &str,
    loc: &Location,
    min_surface_y: f64,
    max_surface_y: f64,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let min_x = (loc.x - 0.55).floor() as i32;
    let max_x = (loc.x + 0.55).floor() as i32;
    let min_z = (loc.z - 0.55).floor() as i32;
    let max_z = (loc.z + 0.55).floor() as i32;
    let min_y = (min_surface_y - 1.55).floor() as i32;
    let max_y = max_surface_y.floor() as i32;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let state = blocks.get_block(world, BlockPos::new(bx, by, bz));
                if state == BlockState::AIR {
                    continue;
                }
                let mut cached_above: Option<BlockState> = None;
                for h in block_collision_heights_for_protocol(state, protocol_version)
                    .into_iter()
                    .flatten()
                {
                    let surface_y = by as f64 + h;
                    if surface_y >= min_surface_y && surface_y <= max_surface_y {
                        if h < 1.0 {
                            return true;
                        }
                        let above_state = *cached_above
                            .get_or_insert_with(|| blocks.get_block(world, BlockPos::new(bx, by + 1, bz)));
                        if !is_above_obstructing_top(blocks, state, above_state) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn has_adjacent_horizontal_solid(
    world: &str,
    prev: &Location,
    to: &Location,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    for loc in [prev, to] {
        let min_x = (loc.x - 0.45).floor() as i32;
        let max_x = (loc.x + 0.45).floor() as i32;
        let min_z = (loc.z - 0.45).floor() as i32;
        let max_z = (loc.z + 0.45).floor() as i32;
        let min_y = (loc.y - 0.2).floor() as i32;
        let max_y = (loc.y + 1.8).floor() as i32;
        for bx in min_x..=max_x {
            for bz in min_z..=max_z {
                for by in min_y..=max_y {
                    let state = blocks.get_block(world, BlockPos::new(bx, by, bz));
                    if block_collision_top_y_for_protocol(state, protocol_version).is_some() {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Checks whether a descending airborne player at `prev` with gravity velocity `expected_vy < 0`
/// could legitimately hit a lower floor surface `floor_y` during this tick and then step up
/// (`<= 0.605` above `prev.y`, vanilla `Entity.moveEntity` lifts `orig_box` by `stepHeight = 0.6`)
/// onto `target_y` in the same tick. Returns the highest matched unobstructed `floor_y`.
fn has_reachable_landing_floor_below(
    world: &str,
    prev: &Location,
    expected_vy: f64,
    target_y: f64,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> Option<f64> {
    if expected_vy >= 0.0 || (target_y - prev.y) > 0.605 {
        return None;
    }
    let min_x = (prev.x - 0.30001).floor() as i32;
    let max_x = (prev.x + 0.30001).floor() as i32;
    let min_z = (prev.z - 0.30001).floor() as i32;
    let max_z = (prev.z + 0.30001).floor() as i32;
    let fall_lo = prev.y + expected_vy - 0.12;
    let fall_hi = prev.y + 0.06;
    let min_y = (fall_lo - 1.55).floor() as i32;
    let max_y = fall_hi.floor() as i32;

    let mut best_floor: Option<f64> = None;
    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let state = blocks.get_block(world, BlockPos::new(bx, by, bz));
                if state == BlockState::AIR {
                    continue;
                }
                let mut cached_above: Option<BlockState> = None;
                for top_h in block_collision_heights_for_protocol(state, protocol_version)
                    .into_iter()
                    .flatten()
                {
                    let floor_y = by as f64 + top_h;
                    if floor_y >= fall_lo && floor_y <= fall_hi && target_y > floor_y {
                        let above_clear = if top_h < 1.0 {
                            true
                        } else {
                            let above_state = *cached_above.get_or_insert_with(|| {
                                blocks.get_block(world, BlockPos::new(bx, by + 1, bz))
                            });
                            !is_above_obstructing_top(blocks, state, above_state)
                        };
                        if above_clear {
                            best_floor = Some(best_floor.map_or(floor_y, |cur| cur.max(floor_y)));
                        }
                    }
                }
            }
        }
    }
    best_floor
}

#[cfg(test)]
fn has_ground_support_below(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    has_ground_support_below_for_protocol(world, loc, 47, blocks)
}

fn has_ground_support_below_for_protocol(
    world: &str,
    loc: &Location,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let (real, _) = has_ground_support_below_for_protocol_with_recent(
        world,
        loc,
        protocol_version,
        Uuid::nil(),
        None,
        None,
        0,
        0,
        0,
        blocks,
    );
    real
}

#[allow(clippy::too_many_arguments)]
fn has_ground_support_below_for_protocol_with_recent(
    world: &str,
    loc: &Location,
    protocol_version: i32,
    player_uuid: Uuid,
    recent_places: Option<&WorldPlacesLock>,
    recent_breaks: Option<&WorldBreaksLock>,
    now_ms: u64,
    place_win_ms: u64,
    break_win_ms: u64,
    blocks: &dyn BlockLookup,
) -> (bool, bool) {
    // Use strict AABB half-width when airborne (`!on_ground`) so falling flush at x=1.70 next to
    // a ledge/slab/pane at bx=2 never bleeds into bx=2; allow tiny IEEE-754 edge slack when on_ground.
    let margin = if loc.on_ground { 0.30001 } else { 0.29999 };
    let min_x = (loc.x - margin).floor() as i32;
    let max_x = (loc.x + margin).floor() as i32;
    let min_z = (loc.z - margin).floor() as i32;
    let max_z = (loc.z + margin).floor() as i32;
    let min_y = (loc.y - 1.65).floor() as i32;
    let max_y = (loc.y + 0.06).floor() as i32;
    let lo = loc.y - 0.15;
    let hi = loc.y + 0.06;

    // Phase 1: check real world blocks without touching `recent_breaks`, lazily fetching `above_state`
    // only when `top_h >= 1.0 && surface_y in [lo..=hi]`, and querying `recent_places` only for an
    // obstructing block above (never holding any lock across `blocks.get_block`).
    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state == BlockState::AIR {
                    continue;
                }
                if is_climbable_state_at(blocks, world, pos, state, protocol_version) {
                    let y0 = by as f64;
                    if loc.y >= y0 - 0.15 && loc.y <= y0 + 1.06 {
                        return (true, false);
                    }
                    continue;
                }
                let mut cached_above: Option<BlockState> = None;
                for top_h in block_collision_heights_for_protocol(state, protocol_version)
                    .into_iter()
                    .flatten()
                {
                    let surface_y = by as f64 + top_h;
                    if surface_y >= lo && surface_y <= hi {
                        if top_h < 1.0 {
                            return (true, false);
                        }
                        let above_pos = BlockPos::new(bx, by + 1, bz);
                        let above_state = *cached_above
                            .get_or_insert_with(|| blocks.get_block(world, above_pos));
                        if !is_above_obstructing_top(blocks, state, above_state)
                            || recent_places.is_some_and(|shard| {
                                is_recent_place_in_world(
                                    &shard.read(),
                                    above_pos,
                                    now_ms,
                                    place_win_ms,
                                )
                            })
                        {
                            return (true, false);
                        }
                    }
                }
            }
        }
    }

    // Phase 2: only if real ground support was NOT found and `recent_breaks` has active entries
    // for this world, lock `recent_breaks` briefly without calling `blocks.get_block()`.
    if let Some(breaks_shard) = recent_breaks {
        let world_breaks = breaks_shard.read();
        if !world_breaks.is_empty() {
            for bx in min_x..=max_x {
                for bz in min_z..=max_z {
                    for by in min_y..=max_y {
                        let pos = BlockPos::new(bx, by, bz);
                        if let Some(prev_state) = recent_break_in_world(
                            &world_breaks,
                            pos,
                            player_uuid,
                            now_ms,
                            break_win_ms,
                        ) {
                            if is_climbable(prev_state) {
                                let y0 = by as f64;
                                if loc.y >= y0 - 0.15 && loc.y <= y0 + 1.06 {
                                    return (false, true);
                                }
                            } else {
                                for top_h in block_collision_heights_for_protocol(
                                    prev_state,
                                    protocol_version,
                                )
                                .into_iter()
                                .flatten()
                                {
                                    let surface_y = by as f64 + top_h;
                                    if surface_y >= lo && surface_y <= hi {
                                        return (false, true);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    (false, false)
}

fn has_exact_surface_at_y_for_protocol(
    world: &str,
    loc: &Location,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    has_exact_surface_at_y_for_protocol_tol(world, loc, protocol_version, 0.03, blocks)
}

fn has_exact_surface_at_y_for_protocol_tol(
    world: &str,
    loc: &Location,
    protocol_version: i32,
    y_tol: f64,
    blocks: &dyn BlockLookup,
) -> bool {
    has_exact_surface_at_y_for_protocol_tol_exempt_recent(
        world,
        loc,
        protocol_version,
        y_tol,
        None,
        false,
        blocks,
    )
}

#[allow(clippy::too_many_arguments)]
fn has_exact_surface_at_y_for_protocol_tol_exempt_recent(
    world: &str,
    loc: &Location,
    protocol_version: i32,
    y_tol: f64,
    recent_places: Option<(&WorldPlacesLock, u64, u64)>,
    require_full_cube: bool,
    blocks: &dyn BlockLookup,
) -> bool {
    let margin = if loc.on_ground { 0.30001 } else { 0.29999 };
    let min_x = (loc.x - margin).floor() as i32;
    let max_x = (loc.x + margin).floor() as i32;
    let min_z = (loc.z - margin).floor() as i32;
    let max_z = (loc.z + margin).floor() as i32;
    let min_y = (loc.y - 1.65).floor() as i32;
    let max_y = (loc.y + y_tol.max(0.05)).floor() as i32;

    let is_recent_exempt = |pos: BlockPos| -> bool {
        recent_places.is_some_and(|(shard, now_ms, grace_ms)| {
            is_recent_place_in_world(&shard.read(), pos, now_ms, grace_ms)
        })
    };

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state == BlockState::AIR {
                    continue;
                }
                if require_full_cube && !is_full_cube(blocks, state) {
                    continue;
                }
                if is_climbable_state_at(blocks, world, pos, state, protocol_version) {
                    let y0 = by as f64;
                    if loc.y >= y0 - y_tol
                        && loc.y <= y0 + 1.0 + y_tol
                        && !is_recent_exempt(pos)
                    {
                        return true;
                    }
                    continue;
                }
                let mut cached_above: Option<BlockState> = None;
                for top_h in block_collision_heights_for_protocol(state, protocol_version)
                    .into_iter()
                    .flatten()
                {
                    let surface_y = by as f64 + top_h;
                    if (surface_y - loc.y).abs() <= y_tol {
                        let above_clear = if top_h < 1.0 {
                            true
                        } else {
                            let above_state = *cached_above.get_or_insert_with(|| {
                                blocks.get_block(world, BlockPos::new(bx, by + 1, bz))
                            });
                            !is_above_obstructing_top(blocks, state, above_state)
                        };
                        if above_clear && !is_recent_exempt(pos) {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Checks whether a recently broken block (by another player / explosion) provided an exact
/// collision surface at `loc.y` under a brief read lock (never calling `blocks.get_block()`).
fn has_exact_recent_broken_surface_at_y(
    loc: &Location,
    protocol_version: i32,
    y_tol: f64,
    player_uuid: Uuid,
    recent_breaks: &WorldBreaksLock,
    now_ms: u64,
    break_win_ms: u64,
) -> bool {
    let world_breaks = recent_breaks.read();
    if world_breaks.is_empty() {
        return false;
    }
    let margin = if loc.on_ground { 0.30001 } else { 0.29999 };
    let min_x = (loc.x - margin).floor() as i32;
    let max_x = (loc.x + margin).floor() as i32;
    let min_z = (loc.z - margin).floor() as i32;
    let max_z = (loc.z + margin).floor() as i32;
    let min_y = (loc.y - 1.65).floor() as i32;
    let max_y = (loc.y + y_tol.max(0.05)).floor() as i32;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let pos = BlockPos::new(bx, by, bz);
                if let Some(prev_state) =
                    recent_break_in_world(&world_breaks, pos, player_uuid, now_ms, break_win_ms)
                {
                    if is_climbable(prev_state) {
                        let y0 = by as f64;
                        if loc.y >= y0 - y_tol && loc.y <= y0 + 1.0 + y_tol {
                            return true;
                        }
                        continue;
                    }
                    for top_h in block_collision_heights_for_protocol(prev_state, protocol_version)
                        .into_iter()
                        .flatten()
                    {
                        let surface_y = by as f64 + top_h;
                        if (surface_y - loc.y).abs() <= y_tol {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

fn is_open_door_at(blocks: &dyn BlockLookup, world: &str, pos: BlockPos, state: BlockState) -> bool {
    let id = state.block_id();
    if !matches!(id, block::WOODEN_DOOR | block::IRON_DOOR | 193..=197) {
        return false;
    }
    let meta = state.metadata();
    if (meta & 0x08) != 0 {
        let lower = blocks.get_block(world, BlockPos::new(pos.x, pos.y - 1, pos.z));
        lower.block_id() == id && (lower.metadata() & 0x04) != 0
    } else {
        (meta & 0x04) != 0
    }
}

fn effective_body_height_for_medium(
    world: &str,
    loc: &Location,
    sneaking: bool,
    protocol_version: i32,
    in_liq: bool,
    blocks: &dyn BlockLookup,
) -> f64 {
    if protocol_version >= 393 && in_liq {
        return 0.6;
    }
    if protocol_version >= 477 {
        let hit_055 = has_intersecting_full_cube(world, loc, 0.55, blocks);
        let hit_14 = has_intersecting_full_cube(world, loc, 1.4, blocks);
        if !hit_055 && (hit_14 || has_crawl_forcing_ceiling(world, loc, blocks)) {
            return 0.6;
        }
        if sneaking || (!hit_14 && has_intersecting_full_cube(world, loc, 1.8, blocks)) {
            return 1.5;
        }
    } else if protocol_version >= 107 && sneaking {
        return 1.65;
    }
    1.8
}

fn has_ceiling_above(
    world: &str,
    loc: &Location,
    sneaking: bool,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> bool {
    let eff_h = effective_body_height_for_medium(world, loc, sneaking, protocol_version, false, blocks);
    has_ceiling_above_with_height(world, loc, eff_h, blocks)
}

fn has_ceiling_above_with_height(
    world: &str,
    loc: &Location,
    eff_h: f64,
    blocks: &dyn BlockLookup,
) -> bool {
    let min_x = (loc.x - 0.2999).floor() as i32;
    let max_x = (loc.x + 0.2999).floor() as i32;
    let min_z = (loc.z - 0.2999).floor() as i32;
    let max_z = (loc.z + 0.2999).floor() as i32;
    let min_y = (loc.y + eff_h).floor() as i32;
    let max_y = (loc.y + eff_h + 0.45).floor() as i32;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state == BlockState::AIR {
                    continue;
                }
                let is_solid_snow =
                    state.block_id() == block::SNOW_LAYER && (state.metadata() & 0x07) >= 1;
                if (blocks.is_solid(state) || is_solid_snow)
                    && !is_open_fence_gate(state)
                    && !is_open_door_at(blocks, world, pos, state)
                    && !matches!(
                        state.block_id(),
                        block::LADDER | block::CARPET | block::WATERLILY | block::FLOWER_POT
                    )
                {
                    return true;
                }
            }
        }
    }
    false
}

fn is_on_ice_1_8_9(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    let min_x = (loc.x - 0.3).floor() as i32;
    let max_x = (loc.x + 0.3).floor() as i32;
    let min_z = (loc.z - 0.3).floor() as i32;
    let max_z = (loc.z + 0.3).floor() as i32;
    let y_near = (loc.y - 0.1).floor() as i32;
    let y_deep = (loc.y - 0.6).floor() as i32;
    let y_under = (loc.y.floor() as i32) - 1;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            if is_ice(blocks.get_block(world, BlockPos::new(bx, y_near, bz)))
                || (y_deep != y_near
                    && is_ice(blocks.get_block(world, BlockPos::new(bx, y_deep, bz))))
                || (y_under != y_near
                    && y_under != y_deep
                    && is_ice(blocks.get_block(world, BlockPos::new(bx, y_under, bz))))
            {
                return true;
            }
        }
    }
    false
}

fn is_standing_on<F>(
    world: &str,
    loc: &Location,
    blocks: &dyn BlockLookup,
    max_depth: f64,
    pred: F,
) -> bool
where
    F: Fn(BlockState) -> bool,
{
    let min_x = (loc.x - 0.301).floor() as i32;
    let max_x = (loc.x + 0.301).floor() as i32;
    let min_z = (loc.z - 0.301).floor() as i32;
    let max_z = (loc.z + 0.301).floor() as i32;
    let y_near = (loc.y - 0.1).floor() as i32;
    let y_deep = (loc.y - max_depth).floor() as i32;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            if pred(blocks.get_block(world, BlockPos::new(bx, y_near, bz)))
                || (y_deep != y_near
                    && pred(blocks.get_block(world, BlockPos::new(bx, y_deep, bz))))
            {
                return true;
            }
        }
    }
    false
}

fn is_in_medium<F>(world: &str, loc: &Location, blocks: &dyn BlockLookup, pred: F) -> bool
where
    F: Fn(BlockState) -> bool,
{
    // M3: inset player AABB by 0.001 so standing flush against water/web/ladder doesn't bleed in
    let min_x = (loc.x - 0.299).floor() as i32;
    let max_x = (loc.x + 0.299).floor() as i32;
    let min_z = (loc.z - 0.299).floor() as i32;
    let max_z = (loc.z + 0.299).floor() as i32;
    let min_y = (loc.y + 0.001).floor() as i32;
    let max_y = (loc.y + 1.799).floor() as i32;

    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let state = blocks.get_block(world, BlockPos::new(bx, by, bz));
                if state != BlockState::AIR && pred(state) {
                    return true;
                }
            }
        }
    }
    false
}

/// Single-pass scan for `(in_liquid, in_climbable, in_cobweb)` over a player AABB.
fn scan_medium_flags(
    world: &str,
    loc: &Location,
    height: f64,
    protocol_version: i32,
    blocks: &dyn BlockLookup,
) -> (bool, bool, bool) {
    let min_x = (loc.x - 0.299).floor() as i32;
    let max_x = (loc.x + 0.299).floor() as i32;
    let min_z = (loc.z - 0.299).floor() as i32;
    let max_z = (loc.z + 0.299).floor() as i32;
    let min_y = (loc.y + 0.001).floor() as i32;
    let max_y = (loc.y + (height - 0.001).max(0.05)).floor() as i32;

    let mut liq = false;
    let mut climb = false;
    let mut web = false;
    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state == BlockState::AIR {
                    continue;
                }
                if !liq && is_liquid(state) {
                    liq = true;
                }
                if !climb && is_climbable_state_at(blocks, world, pos, state, protocol_version) {
                    climb = true;
                }
                if !web && is_web(state) {
                    web = true;
                }
                if liq && climb && web {
                    return (true, true, true);
                }
            }
        }
    }
    (liq, climb, web)
}

/// Single-pass scan for recently broken `(liquid, climbable, cobweb)` blocks under a brief read lock
/// (never calling `blocks.get_block()` while holding the lock).
fn scan_recent_broken_medium_flags(
    loc: &Location,
    height: f64,
    player_uuid: Uuid,
    recent_breaks: &WorldBreaksLock,
    now_ms: u64,
    break_win_ms: u64,
) -> (bool, bool, bool) {
    let world_breaks = recent_breaks.read();
    if world_breaks.is_empty() {
        return (false, false, false);
    }
    let min_x = (loc.x - 0.299).floor() as i32;
    let max_x = (loc.x + 0.299).floor() as i32;
    let min_z = (loc.z - 0.299).floor() as i32;
    let max_z = (loc.z + 0.299).floor() as i32;
    let min_y = (loc.y + 0.001).floor() as i32;
    let max_y = (loc.y + (height - 0.001).max(0.05)).floor() as i32;

    let mut liq = false;
    let mut climb = false;
    let mut web = false;
    for bx in min_x..=max_x {
        for bz in min_z..=max_z {
            for by in min_y..=max_y {
                let pos = BlockPos::new(bx, by, bz);
                if let Some(prev_state) =
                    recent_break_in_world(&world_breaks, pos, player_uuid, now_ms, break_win_ms)
                {
                    if !liq && is_liquid(prev_state) {
                        liq = true;
                    }
                    if !climb && is_climbable(prev_state) {
                        climb = true;
                    }
                    if !web && is_web(prev_state) {
                        web = true;
                    }
                    if liq && climb && web {
                        return (true, true, true);
                    }
                }
            }
        }
    }
    (liq, climb, web)
}

/// Stack-allocated hit list for `intersecting_full_cubes_with_overlaps` (a 0.6×1.8×0.6 player
/// hitbox spans at most `2 × 3 × 2 = 12` blocks, so 16 slots never overflows or heap-allocates).
struct CubeHitList {
    items: [(BlockPos, (f64, f64, f64)); 16],
    len: usize,
}

impl CubeHitList {
    #[inline]
    fn new() -> Self {
        Self {
            items: [(BlockPos::new(0, 0, 0), (0.0, 0.0, 0.0)); 16],
            len: 0,
        }
    }

    #[inline]
    fn push(&mut self, item: (BlockPos, (f64, f64, f64))) {
        if self.len < self.items.len() {
            self.items[self.len] = item;
            self.len += 1;
        }
    }
}

impl Deref for CubeHitList {
    type Target = [(BlockPos, (f64, f64, f64))];

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.items[..self.len]
    }
}

#[inline]
fn shrunk_player_phase_aabb(loc: &Location, height: f64) -> Aabb {
    let base = Aabb::new(
        loc.x - PLAYER_HALF_WIDTH,
        loc.y,
        loc.z - PLAYER_HALF_WIDTH,
        loc.x + PLAYER_HALF_WIDTH,
        loc.y + height,
        loc.z + PLAYER_HALF_WIDTH,
    );
    let y_shrink = if height <= 0.65 { -0.05 } else { -0.1 };
    base.expanded(-0.06, y_shrink, -0.06)
}

fn any_intersecting_full_cube<F>(
    world: &str,
    loc: &Location,
    height: f64,
    blocks: &dyn BlockLookup,
    mut pred: F,
) -> bool
where
    F: FnMut(BlockPos) -> bool,
{
    let aabb = shrunk_player_phase_aabb(loc, height);
    let min_x = aabb.min_x.floor() as i32;
    let max_x = aabb.max_x.floor() as i32;
    let min_y = aabb.min_y.floor() as i32;
    let max_y = aabb.max_y.floor() as i32;
    let min_z = aabb.min_z.floor() as i32;
    let max_z = aabb.max_z.floor() as i32;

    for bx in min_x..=max_x {
        for by in min_y..=max_y {
            for bz in min_z..=max_z {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state == BlockState::AIR {
                    continue;
                }
                if is_full_cube(blocks, state)
                    && aabb.intersects(&Aabb::from_block_pos(pos))
                    && pred(pos)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn has_intersecting_full_cube(
    world: &str,
    loc: &Location,
    height: f64,
    blocks: &dyn BlockLookup,
) -> bool {
    any_intersecting_full_cube(world, loc, height, blocks, |_| true)
}

fn intersecting_full_cubes_with_overlaps(
    world: &str,
    loc: &Location,
    height: f64,
    blocks: &dyn BlockLookup,
) -> CubeHitList {
    let aabb = shrunk_player_phase_aabb(loc, height);
    let min_x = aabb.min_x.floor() as i32;
    let max_x = aabb.max_x.floor() as i32;
    let min_y = aabb.min_y.floor() as i32;
    let max_y = aabb.max_y.floor() as i32;
    let min_z = aabb.min_z.floor() as i32;
    let max_z = aabb.max_z.floor() as i32;

    let mut hits = CubeHitList::new();
    for bx in min_x..=max_x {
        for by in min_y..=max_y {
            for bz in min_z..=max_z {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if state == BlockState::AIR {
                    continue;
                }
                let block_aabb = Aabb::from_block_pos(pos);
                if is_full_cube(blocks, state) && aabb.intersects(&block_aabb) {
                    let ox = aabb.max_x.min(block_aabb.max_x) - aabb.min_x.max(block_aabb.min_x);
                    let oy = aabb.max_y.min(block_aabb.max_y) - aabb.min_y.max(block_aabb.min_y);
                    let oz = aabb.max_z.min(block_aabb.max_z) - aabb.min_z.max(block_aabb.min_z);
                    hits.push((pos, (ox, oy, oz)));
                }
            }
        }
    }
    hits
}

fn has_crawl_forcing_ceiling(world: &str, loc: &Location, blocks: &dyn BlockLookup) -> bool {
    let min_x = (loc.x - 0.3).floor() as i32;
    let max_x = (loc.x + 0.3).floor() as i32;
    let min_z = (loc.z - 0.3).floor() as i32;
    let max_z = (loc.z + 0.3).floor() as i32;
    let band_lo = loc.y + 0.55;
    let band_hi = loc.y + 1.45;
    let min_y = band_lo.floor() as i32;
    let max_y = band_hi.floor() as i32;

    for bx in min_x..=max_x {
        for by in min_y..=max_y {
            for bz in min_z..=max_z {
                let state = blocks.get_block(world, BlockPos::new(bx, by, bz));
                let id = state.block_id();
                let meta = state.metadata();
                let (box_lo, box_hi) = match id {
                    block::TRAPDOOR | block::IRON_TRAPDOOR if (meta & 0x04) == 0 => {
                        if (meta & 0x08) != 0 {
                            (by as f64 + 0.8125, by as f64 + 1.0)
                        } else {
                            (by as f64, by as f64 + 0.1875)
                        }
                    }
                    block::STONE_SLAB | block::WOODEN_SLAB | 182 => {
                        if (meta & 0x08) != 0 {
                            (by as f64 + 0.5, by as f64 + 1.0)
                        } else {
                            (by as f64, by as f64 + 0.5)
                        }
                    }
                    block::PISTON_HEAD => (by as f64, by as f64 + 1.0),
                    _ if is_stairs(state) && (meta & 0x04) != 0 => (by as f64 + 0.5, by as f64 + 1.0),
                    _ => continue,
                };
                if box_hi > band_lo && box_lo < band_hi {
                    return true;
                }
            }
        }
    }
    false
}

fn effective_phase_height(
    world: &str,
    prev: &Location,
    to: &Location,
    sneaking: bool,
    protocol_version: i32,
    in_liq: bool,
    blocks: &dyn BlockLookup,
) -> f64 {
    // 1.13+ sprint-swimming (0.6 height) or 1.14+ crawling under a 1-block ceiling
    if protocol_version >= 393 && in_liq {
        return 0.55;
    }
    if protocol_version >= 477 {
        let same_loc = prev.distance_squared(to) < 1e-12;
        let prev_crawl_clear = !has_intersecting_full_cube(world, prev, 0.55, blocks);
        let to_crawl_clear = if same_loc {
            prev_crawl_clear
        } else {
            !has_intersecting_full_cube(world, to, 0.55, blocks)
        };
        let prev_hit_14 = has_intersecting_full_cube(world, prev, 1.4, blocks);
        if prev_crawl_clear
            && to_crawl_clear
            && (prev_hit_14 || has_crawl_forcing_ceiling(world, prev, blocks))
        {
            return 0.55;
        }
        // 1.14+ auto-crouch (1.5 height -> 1.4 shrunk) under 1.5-block tunnels even without Shift
        let prev_crouch_clear = !prev_hit_14;
        let to_crouch_clear = if same_loc {
            prev_crouch_clear
        } else {
            !has_intersecting_full_cube(world, to, 1.4, blocks)
        };
        if prev_crouch_clear
            && to_crouch_clear
            && (has_intersecting_full_cube(world, prev, 1.8, blocks)
                || (!same_loc && has_intersecting_full_cube(world, to, 1.8, blocks)))
        {
            return 1.4;
        }
    }
    if sneaking {
        1.4
    } else {
        1.8
    }
}

fn is_inside_full_cube(
    world: &str,
    loc: &Location,
    sneaking: bool,
    protocol_version: i32,
    in_liq: bool,
    blocks: &dyn BlockLookup,
) -> bool {
    let h = effective_phase_height(world, loc, loc, sneaking, protocol_version, in_liq, blocks);
    has_intersecting_full_cube(world, loc, h, blocks)
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum PhaseResult {
    Clean,
    StillInside,
    ShallowClip,
    DeepPhase,
}

#[cfg(test)]
fn check_phase(
    world: &str,
    prev: &Location,
    to: &Location,
    sneaking: bool,
    protocol_version: i32,
    in_liq: bool,
    blocks: &dyn BlockLookup,
) -> bool {
    matches!(
        check_phase_detailed_ex(
            world,
            prev,
            to,
            sneaking,
            protocol_version,
            in_liq,
            0.0,
            None,
            0,
            0,
            blocks,
        )
        .0,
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
    in_liq: bool,
    kb_phase_relax_dist: f64,
    recent_places: &HashMap<String, HashMap<BlockPos, u64>>,
    now_ms: u64,
    recent_grace_ms: u64,
    blocks: &dyn BlockLookup,
) -> PhaseResult {
    let shard = recent_places.get(world).map(|m| RwLock::new(m.clone()));
    check_phase_detailed_ex(
        world,
        prev,
        to,
        sneaking,
        protocol_version,
        in_liq,
        kb_phase_relax_dist,
        shard.as_ref(),
        now_ms,
        recent_grace_ms,
        blocks,
    )
    .0
}

/// Evaluates `Phase` and additionally returns `(to_has_full_cube_hits, phase_height_used)` so
/// callers can reuse `to_has_full_cube_hits` for `last_safe_ground` validation without rescanning.
#[allow(clippy::too_many_arguments)]
fn check_phase_detailed_ex(
    world: &str,
    prev: &Location,
    to: &Location,
    sneaking: bool,
    protocol_version: i32,
    in_liq: bool,
    kb_phase_relax_dist: f64,
    recent_places: Option<&WorldPlacesLock>,
    now_ms: u64,
    recent_grace_ms: u64,
    blocks: &dyn BlockLookup,
) -> (PhaseResult, bool, f64) {
    let height =
        effective_phase_height(world, prev, to, sneaking, protocol_version, in_liq, blocks);
    // H2: track per-block 3-axis penetration overlaps `(ox, oy, oz)` on both `prev` and `to` so
    // walking deeper into a wall after a 1-tick ShallowClip ALWAYS triggers DeepPhase immediately,
    // while moving strictly out along ANY axis (shrinking `ox`, `oy`, or `oz` without increasing
    // any other axis) is recognized as a legitimate escape (`StillInside`) rather than DeepPhase.
    let prev_hits = intersecting_full_cubes_with_overlaps(world, prev, height, blocks);
    let to_hits = intersecting_full_cubes_with_overlaps(world, to, height, blocks);
    let to_has_hits = !to_hits.is_empty();

    let is_recent_placed = |pos: BlockPos| -> bool {
        recent_places.is_some_and(|shard| {
            is_recent_place_in_world(&shard.read(), pos, now_ms, recent_grace_ms)
        })
    };

    let mut new_hit_max_depth = 0.0_f64;
    let mut any_new_hit = false;
    for &(pos, (ox, oy, oz)) in to_hits.iter() {
        if is_recent_placed(pos) {
            continue;
        }
        let depth = ox.min(oy).min(oz);
        if let Some(&(_, (pox, poy, poz))) = prev_hits.iter().find(|&&(p, _)| p == pos) {
            let prev_depth = pox.min(poy).min(poz);
            if depth > prev_depth + 1e-4 {
                return (PhaseResult::DeepPhase, to_has_hits, height);
            }
        } else {
            any_new_hit = true;
            new_hit_max_depth = new_hit_max_depth.max(depth);
        }
    }
    if any_new_hit {
        let res = if new_hit_max_depth >= 0.15 {
            PhaseResult::DeepPhase
        } else {
            PhaseResult::ShallowClip
        };
        return (res, to_has_hits, height);
    }

    let dx = to.x - prev.x;
    let dy = to.y - prev.y;
    let dz = to.z - prev.z;
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();

    let clean_or_inside = if !to_has_hits {
        PhaseResult::Clean
    } else {
        PhaseResult::StillInside
    };
    let _ = kb_phase_relax_dist;

    if dist > 0.6 {
        let segment_clear = |a: Location, b: Location| -> bool {
            let sdx = b.x - a.x;
            let sdy = b.y - a.y;
            let sdz = b.z - a.z;
            let sdist = (sdx * sdx + sdy * sdy + sdz * sdz).sqrt();
            if sdist <= 1e-6 {
                return true;
            }
            let steps = ((sdist / 0.35).ceil() as usize).clamp(1, 64);
            for i in 1..=steps {
                let t = (i as f64) / (steps as f64);
                let mid = Location::new(
                    a.x + sdx * t,
                    a.y + sdy * t,
                    a.z + sdz * t,
                    to.yaw,
                    to.pitch,
                    to.on_ground,
                );
                if any_intersecting_full_cube(world, &mid, height, blocks, |pos| {
                    !prev_hits.iter().any(|&(p, _)| p == pos) && !is_recent_placed(pos)
                }) {
                    return false;
                }
            }
            true
        };
        let polyline_clear = |pts: &[Location]| -> bool {
            pts.windows(2).all(|w| segment_clear(w[0], w[1]))
        };
        let mk = |x, y, z| Location::new(x, y, z, to.yaw, to.pitch, to.on_ground);

        // (a) Straight line
        if segment_clear(*prev, *to) {
            return (clean_or_inside, to_has_hits, height);
        }
        // (b) Y -> X -> Z
        if polyline_clear(&[*prev, mk(prev.x, to.y, prev.z), mk(to.x, to.y, prev.z), *to]) {
            return (clean_or_inside, to_has_hits, height);
        }
        // (c) Y -> Z -> X
        if polyline_clear(&[*prev, mk(prev.x, to.y, prev.z), mk(prev.x, to.y, to.z), *to]) {
            return (clean_or_inside, to_has_hits, height);
        }
        // (d) X -> Z -> Y and Z -> X -> Y
        if polyline_clear(&[*prev, mk(to.x, prev.y, prev.z), mk(to.x, prev.y, to.z), *to])
            || polyline_clear(&[*prev, mk(prev.x, prev.y, to.z), mk(to.x, prev.y, to.z), *to])
        {
            return (clean_or_inside, to_has_hits, height);
        }
        // (e) Step-up path Y + 0.6 -> X/Z -> Y when stepping onto a slab/stair/ledge
        if (0.0..=0.625).contains(&dy) {
            let step_y = prev.y + 0.6;
            if polyline_clear(&[
                *prev,
                mk(prev.x, step_y, prev.z),
                mk(to.x, step_y, prev.z),
                mk(to.x, step_y, to.z),
                *to,
            ]) || polyline_clear(&[
                *prev,
                mk(prev.x, step_y, prev.z),
                mk(prev.x, step_y, to.z),
                mk(to.x, step_y, to.z),
                *to,
            ]) {
                return (clean_or_inside, to_has_hits, height);
            }
        }
        return (PhaseResult::DeepPhase, to_has_hits, height);
    }
    (clean_or_inside, to_has_hits, height)
}

fn is_blocked_in_direction(
    world: &str,
    loc: &Location,
    vx: f64,
    vz: f64,
    blocks: &dyn BlockLookup,
) -> bool {
    let len = (vx * vx + vz * vz).sqrt();
    if len < 1e-4 {
        return false;
    }
    let ux = vx / len;
    let uz = vz / len;
    let probe_x = loc.x + ux * 0.42;
    let probe_z = loc.z + uz * 0.42;
    let min_y_bound = if loc.on_ground {
        loc.y + 0.52
    } else {
        loc.y + 0.05
    };
    let aabb = Aabb::new(
        probe_x - 0.31,
        min_y_bound,
        probe_z - 0.31,
        probe_x + 0.31,
        loc.y + 1.75,
        probe_z + 0.31,
    );
    let min_x = aabb.min_x.floor() as i32;
    let max_x = aabb.max_x.floor() as i32;
    let min_y = aabb.min_y.floor() as i32;
    let max_y = aabb.max_y.floor() as i32;
    let min_z = aabb.min_z.floor() as i32;
    let max_z = aabb.max_z.floor() as i32;

    for bx in min_x..=max_x {
        for by in min_y..=max_y {
            for bz in min_z..=max_z {
                let pos = BlockPos::new(bx, by, bz);
                let state = blocks.get_block(world, pos);
                if block_collision_top_y(state).is_some()
                    && aabb.intersects(&Aabb::from_block_pos(pos))
                {
                    return true;
                }
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn is_bed_occluded(
    data: &PlayerCheckData,
    world: &str,
    bed_pos: BlockPos,
    now_ms: u64,
    blocks: &dyn BlockLookup,
    recent_places: Option<&WorldPlacesLock>,
    exempt_recent_places: bool,
    recent_grace_ms: u64,
) -> bool {
    let cell_occludes = |cell: BlockPos| -> bool {
        let state = blocks.get_block(world, cell);
        if state.block_id() == BED_BLOCK_ID || !is_occluding_for_raycast(blocks, state) {
            return false;
        }
        !(exempt_recent_places
            && recent_places.is_some_and(|shard| {
                is_recent_place_in_world(&shard.read(), cell, now_ms, recent_grace_ms)
            }))
    };

    let pred_loc = physics_predicted_location(data);
    let pred_differs = data.location.distance_squared(&pred_loc) > 1e-6;
    let pred_loc_ok = if pred_differs {
        let cur_eye = eye_position_for_protocol(&data.location, data.sneaking, data.protocol_version);
        let pred_eye = eye_position_for_protocol(&pred_loc, data.sneaking, data.protocol_version);
        let pred_eye_cell = BlockPos::new(
            pred_eye.0.floor() as i32,
            pred_eye.1.floor() as i32,
            pred_eye.2.floor() as i32,
        );
        !cell_occludes(pred_eye_cell)
            && dda_segment_clear(cur_eye, pred_eye, Some(bed_pos), cell_occludes)
    } else {
        false
    };

    let mut candidate_locs = Vec::with_capacity(3);
    candidate_locs.push(data.location);
    if let Some(prev) = data.prev_location {
        if prev.distance_squared(&data.location) > 1e-6 {
            candidate_locs.push(prev);
        }
    }
    if pred_loc_ok
        && candidate_locs
            .iter()
            .all(|l| l.distance_squared(&pred_loc) > 1e-6)
    {
        candidate_locs.push(pred_loc);
    }

    let recent_sneak_toggle = now_ms.saturating_sub(data.prev_sneaking_changed_ms) <= 250;
    let mut eyes: Vec<(f64, f64, f64)> = Vec::with_capacity(10);
    let mut push_clear_eye = |e: (f64, f64, f64)| {
        if eyes.iter().any(|o| {
            (o.0 - e.0).abs() < 1e-4 && (o.1 - e.1).abs() < 1e-4 && (o.2 - e.2).abs() < 1e-4
        }) {
            return;
        }
        let cell = BlockPos::new(e.0.floor() as i32, e.1.floor() as i32, e.2.floor() as i32);
        if cell == bed_pos || !cell_occludes(cell) {
            eyes.push(e);
        }
    };
    for loc in &candidate_locs {
        push_clear_eye(eye_position_for_protocol(
            loc,
            data.sneaking,
            data.protocol_version,
        ));
        if data.protocol_version >= 477 {
            if data.sneaking
                || recent_sneak_toggle
                || has_ceiling_above(world, loc, true, data.protocol_version, blocks)
            {
                push_clear_eye((loc.x, loc.y + 1.27, loc.z));
            }
            if recent_sneak_toggle {
                push_clear_eye((loc.x, loc.y + 1.62, loc.z));
            }
        } else {
            if data.sneaking {
                push_clear_eye((loc.x, loc.y + 1.27, loc.z));
            }
            if recent_sneak_toggle {
                push_clear_eye((loc.x, loc.y + 1.54, loc.z));
                push_clear_eye((loc.x, loc.y + 1.62, loc.z));
            }
        }
        if data.protocol_version >= 393 {
            let in_water = is_in_medium(world, loc, blocks, is_liquid);
            let is_crawling_114 = data.protocol_version >= 477
                && effective_phase_height(
                    world,
                    loc,
                    loc,
                    data.sneaking,
                    data.protocol_version,
                    in_water,
                    blocks,
                ) <= 0.6;
            if in_water || is_crawling_114 {
                push_clear_eye((loc.x, loc.y + 0.40, loc.z));
            }
        }
    }
    if eyes.is_empty() {
        return false;
    }

    let x = bed_pos.x as f64;
    let y = bed_pos.y as f64;
    let z = bed_pos.z as f64;

    let sample_points = [
        // Center & 6 face centers of the exact 1.0 x 0.5625 x 1.0 bed hitbox
        (x + 0.5, y + 0.28, z + 0.5),
        (x + 0.5, y + 0.5625, z + 0.5),
        (x + 0.5, y + 0.005, z + 0.5),
        (x + 0.5, y + 0.28, z + 0.005),
        (x + 0.5, y + 0.28, z + 0.995),
        (x + 0.005, y + 0.28, z + 0.5),
        (x + 0.995, y + 0.28, z + 0.5),
        // All 8 corners
        (x + 0.005, y + 0.5625, z + 0.005),
        (x + 0.995, y + 0.5625, z + 0.005),
        (x + 0.005, y + 0.5625, z + 0.995),
        (x + 0.995, y + 0.5625, z + 0.995),
        (x + 0.005, y + 0.005, z + 0.005),
        (x + 0.995, y + 0.005, z + 0.005),
        (x + 0.005, y + 0.005, z + 0.995),
        (x + 0.995, y + 0.005, z + 0.995),
        // All 12 edge midpoints for narrow corner/slit peeks
        (x + 0.5, y + 0.005, z + 0.005),
        (x + 0.5, y + 0.005, z + 0.995),
        (x + 0.005, y + 0.005, z + 0.5),
        (x + 0.995, y + 0.005, z + 0.5),
        (x + 0.5, y + 0.5625, z + 0.005),
        (x + 0.5, y + 0.5625, z + 0.995),
        (x + 0.005, y + 0.5625, z + 0.5),
        (x + 0.995, y + 0.5625, z + 0.5),
        (x + 0.005, y + 0.28, z + 0.005),
        (x + 0.995, y + 0.28, z + 0.005),
        (x + 0.005, y + 0.28, z + 0.995),
        (x + 0.995, y + 0.28, z + 0.995),
        // Quarter-points (0.25, 0.75) on top face
        (x + 0.25, y + 0.5625, z + 0.25),
        (x + 0.75, y + 0.5625, z + 0.25),
        (x + 0.25, y + 0.5625, z + 0.75),
        (x + 0.75, y + 0.5625, z + 0.75),
        // Quarter-points (0.25, 0.75) on all 4 side faces (lower y+0.14 & upper y+0.42)
        (x + 0.25, y + 0.14, z + 0.005),
        (x + 0.75, y + 0.14, z + 0.005),
        (x + 0.25, y + 0.42, z + 0.005),
        (x + 0.75, y + 0.42, z + 0.005),
        (x + 0.25, y + 0.14, z + 0.995),
        (x + 0.75, y + 0.14, z + 0.995),
        (x + 0.25, y + 0.42, z + 0.995),
        (x + 0.75, y + 0.42, z + 0.995),
        (x + 0.005, y + 0.14, z + 0.25),
        (x + 0.005, y + 0.14, z + 0.75),
        (x + 0.005, y + 0.42, z + 0.25),
        (x + 0.005, y + 0.42, z + 0.75),
        (x + 0.995, y + 0.14, z + 0.25),
        (x + 0.995, y + 0.14, z + 0.75),
        (x + 0.995, y + 0.42, z + 0.25),
        (x + 0.995, y + 0.42, z + 0.75),
    ];

    let any_clear = eyes.iter().any(|&eye| {
        sample_points
            .iter()
            .any(|&tgt| dda_segment_clear(eye, tgt, Some(bed_pos), cell_occludes))
    });

    !any_clear
}

fn angle_diff_deg(a: f32, b: f32) -> f32 {
    let mut d = (a - b) % 360.0;
    if d > 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d.abs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::ClosureBlockLookup;
    use a05777mc_world::block;
    use std::collections::HashMap as StdMap;
    use std::sync::Arc;

    fn flat_ground() -> impl BlockLookup {
        ClosureBlockLookup(|_w: &str, pos: BlockPos| {
            if pos.y <= 63 {
                BlockState::new(block::STONE, 0)
            } else {
                BlockState::AIR
            }
        })
    }

    fn map_world(blocks: StdMap<BlockPos, BlockState>) -> impl BlockLookup {
        ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            if pos.y <= 63 {
                return *blocks.get(&pos).unwrap_or(&BlockState::new(block::STONE, 0));
            }
            *blocks.get(&pos).unwrap_or(&BlockState::AIR)
        })
    }

    fn setup_player(engine: &AnticheatEngine, loc: Location) -> Uuid {
        let id = Uuid::new_v4();
        engine.on_player_join(id, "Tester", "world", loc, GameMode::Survival);
        // Clear initial 5 join grace ticks
        for tick in 1..=6 {
            engine.tick_decay(tick);
        }
        id
    }

    #[test]
    fn fly_true_positive_and_legit_zero_false_positive() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Legitimate sprint-jump parabola
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut y = 64.0;
        let mut vy = 0.42;
        for i in 1..=10u64 {
            y += vy;
            let on_ground = y <= 64.0;
            if on_ground {
                y = 64.0;
            }
            let v = engine.check_movement(
                legit,
                "world",
                Location::new(0.5, y, 0.5 + (i as f64) * 0.28, 0.0, 0.0, on_ground),
                &world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "legit jump triggered: {:?}", v);
            vy = (vy - 0.08) * 0.98;
        }

        // Cheated mid-air hover / upward fly
        let cheater = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        let mut flagged = false;
        for i in 1..=8u64 {
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, 70.0 + (i as f64) * 0.3, 0.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Fly) {
                flagged = true;
            }
        }
        assert!(flagged, "Fly check must flag mid-air ascension");

        // Ladder climbing and water swimming must NOT trigger Fly
        let mut special = StdMap::new();
        for y_pos in 64..=70 {
            special.insert(BlockPos::new(0, y_pos, 0), BlockState::new(block::LADDER, 2));
            special.insert(BlockPos::new(5, y_pos, 5), BlockState::new(block::WATER, 0));
        }
        let special_world = map_world(special);
        let climber = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false));
        for i in 1..=8u64 {
            let v = engine.check_movement(
                climber,
                "world",
                Location::new(0.5, 64.0 + (i as f64) * 0.12, 0.5, 0.0, 0.0, false),
                &special_world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "ladder climbing false-flagged: {:?}", v);
        }

        // Fireball / exempt grace ticks exempt Fly
        let fb_player = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        engine.exempt_player_ticks(fb_player, 10);
        let v = engine.check_movement(
            fb_player,
            "world",
            Location::new(0.5, 72.0, 0.5, 0.0, 0.0, false),
            &world,
            50,
            1,
        );
        assert!(v.is_empty());
    }

    #[test]
    fn speed_true_positive_and_legit_zero_false_positive() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Legitimate sprinting (0.285 blocks/tick)
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 1..=10u64 {
            let v = engine.check_movement(
                legit,
                "world",
                Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.285, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "legit sprint triggered: {:?}", v);
        }

        // Speed hack (0.85 blocks/tick on flat stone)
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut flagged = false;
        for i in 1..=5u64 {
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.85, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Speed) {
                flagged = true;
            }
        }
        assert!(flagged, "Speed check must flag 0.85 blocks/tick ground speed");
    }

    #[test]
    fn nofall_true_positive_and_legit_zero_false_positive() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Legitimate standing on ground
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let v = engine.check_movement(
            legit,
            "world",
            Location::new(0.7, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        assert!(v.is_empty());

        // NoFall spoofing on_ground=true while falling mid-air at y=80
        let cheater = setup_player(&engine, Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false));
        let mut flagged = false;
        for i in 1..=6u64 {
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, 80.0 - (i as f64) * 0.6, 0.5, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::NoFall) {
                flagged = true;
            }
        }
        assert!(flagged, "NoFall check must flag spoofed on_ground=true mid-air");
    }

    #[test]
    fn phase_true_positive_and_legit_zero_false_positive() {
        let mut blocks = StdMap::new();
        for y in 64..=66 {
            blocks.insert(BlockPos::new(2, y, 0), BlockState::new(block::STONE, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Legitimate movement beside wall
        let legit = setup_player(&engine, Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
        let v = engine.check_movement(
            legit,
            "world",
            Location::new(1.65, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        assert!(v.is_empty(), "walking flush next to wall false-flagged: {:?}", v);

        // Phase clipping straight into/through solid wall at x=2
        let cheater = setup_player(&engine, Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(2.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        assert!(
            v.iter().any(|x| x.check == CheckType::Phase && x.setback_to.is_some()),
            "Phase must flag clipping into solid wall: {:?}",
            v
        );
    }

    #[test]
    fn timer_true_positive_and_lag_burst_tolerance() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Lag spike (350ms gap) followed by 6 burst packets at 5ms must NOT flag Timer
        let laggy = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut t = 1000u64;
        assert!(engine
            .check_movement(laggy, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, 1)
            .is_empty());
        t += 350;
        assert!(engine
            .check_movement(laggy, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, 2)
            .is_empty());
        for i in 1..=6u64 {
            t += 5;
            let v = engine.check_movement(
                laggy,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                t,
                i + 2,
            );
            assert!(v.is_empty(), "lag catch-up burst false-flagged Timer: {:?}", v);
        }

        // Sustained 1.4x Timer (35ms per move packet -> ~28.5 pkt/s) MUST flag Timer
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut flagged = false;
        let mut ct = 1000u64;
        for i in 1..=30u64 {
            ct += 35;
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                ct,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Timer) {
                flagged = true;
            }
        }
        assert!(flagged, "Timer check must flag sustained 1.4x packet speedup");
    }

    #[test]
    fn step_true_positive_and_slab_zero_false_positive() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Legitimate 0.5-block slab step up
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine
            .check_movement(legit, "world", Location::new(0.5, 64.5, 0.8, 0.0, 0.0, true), &world, 50, 1)
            .is_empty());

        // Step hack: 1.0 block in 1 tick
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, 65.0, 0.8, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        assert!(v.iter().any(|x| x.check == CheckType::Step));
    }

    #[test]
    fn velocity_true_positive_and_legit_kb_taken() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Legitimate player takes knockback
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(legit, 0.4, 0.36, 0.0);
        for i in 1..=8u64 {
            let x = 0.85;
            let y = if i == 1 { 64.36 } else { 64.0 };
            let v = engine.check_movement(
                legit,
                "world",
                Location::new(x, y, 0.5, 0.0, 0.0, i > 1),
                &world,
                i * 50,
                i,
            );
            assert!(v.iter().all(|x| x.check != CheckType::Velocity));
        }

        // AntiKB cheater takes 0 displacement after knockback
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(cheater, 0.4, 0.36, 0.0);
        let mut flagged = false;
        for i in 1..=14u64 {
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Velocity) {
                flagged = true;
            }
        }
        assert!(flagged, "Velocity check must flag 0% knockback compliance");
    }

    #[test]
    fn reach_lag_compensated_and_true_positive() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Attacker at (0, 64, 0) looking South (+Z, yaw=0)
        let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let victim = setup_player(&engine, Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true));

        // Victim moves from z=3.0 (at t=100ms) to z=4.5 (at t=200ms).
        // With lag compensation, attacker hitting at t=220ms when victim was at z=3.0 at t=100ms is LEGIT!
        engine.check_movement(
            victim,
            "world",
            Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true),
            &world,
            100,
            2,
        );
        engine.check_movement(
            victim,
            "world",
            Location::new(0.5, 64.0, 4.5, 0.0, 0.0, true),
            &world,
            200,
            4,
        );
        let v_legit = engine.check_attack(
            attacker,
            Some(victim),
            EntityId(2),
            Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true),
            &world,
            220,
            5,
        );
        assert!(
            v_legit.iter().all(|x| x.check != CheckType::Reach),
            "lag-compensated 3.0 reach hit false-flagged: {:?}",
            v_legit
        );

        // Victim far away (4.5 blocks, never within 3.15 blocks) MUST flag Reach!
        let far_victim = setup_player(&engine, Location::new(0.5, 64.0, 5.2, 0.0, 0.0, true));
        let v_cheat = engine.check_attack(
            attacker,
            Some(far_victim),
            EntityId(3),
            Location::new(0.5, 64.0, 5.2, 0.0, 0.0, true),
            &world,
            300,
            6,
        );
        assert!(v_cheat.iter().any(|x| x.check == CheckType::Reach));
    }

    #[test]
    fn killaura_fov_multi_wall_and_legit_melee() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Legitimate front hit (yaw=0 -> +Z)
        let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_ok = engine.check_attack(
            attacker,
            None,
            EntityId(10),
            Location::new(0.5, 64.0, 2.8, 0.0, 0.0, true),
            &world,
            100,
            2,
        );
        assert!(v_ok.is_empty(), "legit front hit false-flagged: {:?}", v_ok);

        // MultiAura: attacking separated entities in the exact same tick (tick 2; 2-conflict buffer)
        let _ = engine.check_attack(
            attacker,
            None,
            EntityId(11),
            Location::new(1.8, 64.0, 2.7, 0.0, 0.0, true),
            &world,
            110,
            2,
        );
        let v_multi = engine.check_attack(
            attacker,
            None,
            EntityId(14),
            Location::new(-0.8, 64.0, 2.7, 0.0, 0.0, true),
            &world,
            120,
            2,
        );
        assert!(v_multi.iter().any(|x| x.check == CheckType::KillAura));

        // FOV check: hitting entity directly behind (z = -2.0 while facing +Z)
        let v_behind = engine.check_attack(
            attacker,
            None,
            EntityId(12),
            Location::new(0.5, 64.0, -1.8, 0.0, 0.0, true),
            &world,
            200,
            4,
        );
        assert!(v_behind.iter().any(|x| x.check == CheckType::KillAura));

        // Wall occlusion check: full solid stone wall between attacker (z=0.5) and victim (z=3.0; 2-hit buffer)
        let mut wall_blocks = StdMap::new();
        for x in -1..=1 {
            for y in 64..=66 {
                wall_blocks.insert(BlockPos::new(x, y, 1), BlockState::new(block::STONE, 0));
            }
        }
        let wall_world = map_world(wall_blocks);
        let _ = engine.check_attack(
            attacker,
            None,
            EntityId(13),
            Location::new(0.5, 64.0, 2.8, 0.0, 0.0, true),
            &wall_world,
            300,
            6,
        );
        let v_wall = engine.check_attack(
            attacker,
            None,
            EntityId(13),
            Location::new(0.5, 64.0, 2.8, 0.0, 0.0, true),
            &wall_world,
            400,
            8,
        );
        assert!(v_wall.iter().any(|x| x.check == CheckType::KillAura));
    }

    #[test]
    fn autoclicker_cps_consistency_and_human_clicking() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();
        let victim_loc = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);

        // Legitimate human 10 CPS with natural variance (80..120ms)
        let human = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut ts = 1000u64;
        for i in 0..28u64 {
            ts += if i % 3 == 0 { 80 } else if i % 3 == 1 { 120 } else { 95 };
            let v = engine.check_attack(human, None, EntityId(5), victim_loc, &world, ts, i + 1);
            assert!(v.iter().all(|x| x.check != CheckType::AutoClicker));
        }

        // Robotic 0-variance autoclicker (exact 60ms interval = ~16.6 CPS, std_dev = 0)
        let bot = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut bot_flagged = false;
        for i in 1..=30u64 {
            let v = engine.check_attack(bot, None, EntityId(6), victim_loc, &world, i * 60, i);
            if v.iter().any(|x| x.check == CheckType::AutoClicker) {
                bot_flagged = true;
            }
        }
        assert!(bot_flagged, "AutoClicker must flag 0-variance robotic intervals");

        // Blatant 26 CPS autoclicker
        let fast_bot = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut fast_flagged = false;
        for i in 1..=27u64 {
            let v = engine.check_attack(fast_bot, None, EntityId(7), victim_loc, &world, 1000 + i * 38, i);
            if v.iter().any(|x| x.check == CheckType::AutoClicker) {
                fast_flagged = true;
            }
        }
        assert!(fast_flagged, "AutoClicker must flag >20 CPS");
    }

    #[test]
    fn scaffold_true_positive_and_legit_bridge() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Legitimate Ninja bridge: sneaking near edge (z=1.15), looking down/back toward (0,63,1) (North, yaw=180, pitch=70)
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 1.15, 180.0, 70.0, true));
        engine.set_player_sneaking(legit, true);
        let v_legit = engine.check_block_place(
            legit,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            &world,
            100,
        );
        assert!(v_legit.is_empty(), "legit bridge false-flagged: {:?}", v_legit);

        // Scaffold hack: looking straight ahead horizontally (yaw=0, pitch=0) while placing under feet
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.9, 0.0, 0.0, true));
        let v_cheat = engine.check_block_place(
            cheater,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            &world,
            100,
        );
        assert!(v_cheat.iter().any(|x| x.check == CheckType::Scaffold));

        // AirPlace: placing block high in thin air with zero adjacent solid blocks
        let v_air = engine.check_block_place(
            cheater,
            "world",
            BlockPos::new(0, 75, 0),
            Direction::Up.to_u8(),
            &world,
            150,
        );
        assert!(v_air.iter().any(|x| x.check == CheckType::Scaffold));
    }

    #[test]
    fn fastbreak_true_positive_and_legit_timing() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::OBSIDIAN, 0));
        blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(2, 64, 1), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(3, 64, 1), BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Legitimate obsidian break (> 2000ms)
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        let obs = BlockPos::new(0, 64, 1);
        assert!(engine
            .check_dig(legit, "world", obs, dig_status::START, 2, &world, 1000, 20)
            .is_empty());
        assert!(engine
            .check_dig(legit, "world", obs, dig_status::FINISH, 2, &world, 3500, 70)
            .is_empty());

        // FastBreak obsidian in 100ms
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        engine.check_dig(cheater, "world", obs, dig_status::START, 2, &world, 1000, 20);
        let v_fast = engine.check_dig(cheater, "world", obs, dig_status::FINISH, 2, &world, 1100, 22);
        assert!(v_fast.iter().any(|x| x.check == CheckType::FastBreak));

        // Nuker: breaking 3 wool blocks in the same tick
        for x in 1..=3 {
            let p = BlockPos::new(x, 64, 1);
            engine.check_dig(cheater, "world", p, dig_status::START, 2, &world, 2000, 40);
            let v = engine.check_dig(cheater, "world", p, dig_status::FINISH, 2, &world, 2100, 42);
            if x == 3 {
                assert!(v.iter().any(|e| e.check == CheckType::FastBreak));
            }
        }
    }

    #[test]
    fn bedfucker_true_positive_and_clear_los_zero_false_positive() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Exposed bed at (0, 64, 0) -> clear LOS from (0.5, 64.0, 2.5)
        let mut open_blocks = StdMap::new();
        open_blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::BED, 0));
        let open_world = map_world(open_blocks);
        let legit = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        let v_open = engine.check_dig(
            legit,
            "world",
            BlockPos::new(0, 64, 0),
            dig_status::START,
            3,
            &open_world,
            100,
            2,
        );
        assert!(v_open.is_empty(), "open bed break false-flagged: {:?}", v_open);

        // Completely encased bed at (0, 64, 0) surrounded on all 5 exposed faces + corners
        let mut encased_blocks = StdMap::new();
        encased_blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    encased_blocks.insert(
                        BlockPos::new(dx, 64 + dy, dz),
                        BlockState::new(block::END_STONE, 0),
                    );
                }
            }
        }
        let encased_world = map_world(encased_blocks);
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 3.0, 180.0, 20.0, true));
        let v_encased = engine.check_dig(
            cheater,
            "world",
            BlockPos::new(0, 64, 0),
            dig_status::START,
            3,
            &encased_world,
            100,
            2,
        );
        assert!(
            v_encased.iter().any(|x| x.check == CheckType::BedFucker),
            "BedFucker must flag digging encased bed through solid defense"
        );
    }

    #[test]
    fn bad_packets_and_management_helpers() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

        // Pitch > 90
        let v_pitch = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 95.0, true),
            &world,
            50,
            1,
        );
        assert!(v_pitch.iter().any(|x| x.check == CheckType::BadPackets));

        // Invalid hotbar slot
        let v_slot = engine.check_held_slot(p, 9);
        assert!(v_slot.iter().any(|x| x.check == CheckType::BadPackets));

        // Self-attack
        let v_self = engine.check_attack(
            p,
            Some(p),
            EntityId(1),
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            100,
            2,
        );
        assert!(v_self.iter().any(|x| x.check == CheckType::BadPackets));

        // Alerts, VL query, decay, and reset
        assert!(engine.toggle_alerts(p));
        assert_eq!(engine.alert_subscribers(), vec![p]);
        assert!(!engine.get_violations(p).is_empty());
        engine.tick_decay(600);
        engine.reset_violations(p);
        assert!(engine.get_violations(p).is_empty());

        // BlockLookup impl for Arc<a05777mc_world::World> and multi-world HashMap
        let gen = a05777mc_world::create_generator("flat", 0);
        let rw_world = Arc::new(a05777mc_world::World::new(
            "flat",
            gen,
            None,
            a05777mc_types::Difficulty::Normal,
            a05777mc_types::Dimension::Overworld,
        ));
        // BlockLookup does NOT generate unloaded chunks on demand; once loaded, reports blocks & solidity.
        assert!(!rw_world.is_chunk_loaded("flat", BlockPos::new(0, 0, 0)));
        assert_eq!(rw_world.get_block("flat", BlockPos::new(0, 0, 0)), BlockState::AIR);
        rw_world.ensure_chunk_loaded(a05777mc_types::ChunkPos::new(0, 0));
        assert!(rw_world.is_chunk_loaded("flat", BlockPos::new(0, 0, 0)));
        assert!(rw_world.is_solid(rw_world.get_block("flat", BlockPos::new(0, 0, 0))));

        let mut worlds = StdMap::new();
        worlds.insert("flat".to_string(), rw_world);
        assert!(worlds.is_solid(worlds.get_block("flat", BlockPos::new(0, 0, 0))));
        assert_eq!(worlds.get_block("missing", BlockPos::new(0, 0, 0)), BlockState::AIR);
    }

    #[test]
    fn hover_fly_escalation_and_exemptions() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Hover Fly (dy = 0.0 mid-air) escalates Alert -> Setback -> Kick
        let hoverer = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        let mut saw_alert = false;
        let mut saw_setback = false;
        let mut saw_kick = false;
        for i in 1..=25u64 {
            let v = engine.check_movement(
                hoverer,
                "world",
                Location::new(0.5, 70.0, 0.5 + ((i % 2) as f64) * 0.1, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            for item in v {
                if item.check == CheckType::Fly {
                    match item.action {
                        ViolationAction::Alert => saw_alert = true,
                        ViolationAction::Setback(_) => saw_setback = true,
                        ViolationAction::Kick(_) => saw_kick = true,
                        _ => {}
                    }
                }
            }
        }
        assert!(saw_alert, "initial Fly violation should Alert");
        assert!(saw_setback, "exceeding setback_vl should Setback");
        assert!(saw_kick, "exceeding max_vl should Kick");

        // Creative mode and set_player_exempt bypass movement checks
        let creative = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        engine.on_player_gamemode_change(creative, GameMode::Creative);
        for tick in 1..=6 {
            engine.tick_decay(tick);
        }
        for i in 1..=10u64 {
            assert!(engine
                .check_movement(
                    creative,
                    "world",
                    Location::new(0.5, 70.0 + (i as f64), 0.5, 0.0, 0.0, false),
                    &world,
                    i * 50,
                    i,
                )
                .is_empty());
        }

        // Disabling Fly check prevents Fly violations while keeping BadPackets active
        let disabled_fly = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        engine.set_check_enabled(CheckType::Fly, false);
        for i in 1..=10u64 {
            let v = engine.check_movement(
                disabled_fly,
                "world",
                Location::new(0.5, 70.0 + (i as f64) * 0.3, 0.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            assert!(v.iter().all(|x| x.check != CheckType::Fly));
        }

        // Place face=255 (use item in air) is valid; face=6 is BadPackets
        assert!(engine
            .check_block_place(disabled_fly, "world", BlockPos::new(0, 64, 0), 255, &world, 100)
            .is_empty());
        assert!(engine
            .check_block_place(disabled_fly, "world", BlockPos::new(0, 64, 0), 6, &world, 100)
            .iter()
            .any(|v| v.check == CheckType::BadPackets));

        // C2: High-ping player with normal 50ms±jitter intervals passes Timer cleanly,
        // while high-ping (or spoofed KeepAlive) player sending sustained 35ms Timer MUST flag!
        let high_ping_legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(high_ping_legit, 350);
        let mut lt = 1000u64;
        for i in 1..=30u64 {
            lt += if i % 2 == 0 { 42 } else { 58 }; // mean 50ms with ±8ms network jitter
            let v = engine.check_movement(
                high_ping_legit,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                lt,
                i,
            );
            assert!(
                v.iter().all(|x| x.check != CheckType::Timer),
                "legit high-ping jitter false-flagged Timer: {:?}",
                v
            );
        }
        let high_ping_cheat = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(high_ping_cheat, 350);
        let mut high_ping_timer_flagged = false;
        for i in 1..=30u64 {
            let v = engine.check_movement(
                high_ping_cheat,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                1000 + i * 35,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Timer) {
                high_ping_timer_flagged = true;
            }
        }
        assert!(
            high_ping_timer_flagged,
            "high-ping/spoofed-KeepAlive player must NEVER disable Timer check"
        );
    }

    #[test]
    fn speed_setback_preserves_last_safe_ground() {
        let mut cfg = AnticheatConfig::default();
        if let Some(speed_cfg) = cfg.checks.get_mut("speed") {
            speed_cfg.setback_vl = 1.0;
        }
        let engine = AnticheatEngine::new(cfg);
        let world = flat_ground();

        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        let p = setup_player(&engine, start);

        // Single huge ground speed packet to (6.5, 64.0, 0.5) must set back to (0.5, 64.0, 0.5), NOT 6.5!
        let v = engine.check_movement(
            p,
            "world",
            Location::new(6.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        let speed_v = v
            .iter()
            .find(|x| x.check == CheckType::Speed)
            .expect("Speed violation expected");
        assert_eq!(speed_v.setback_to, Some(start));
        assert_eq!(speed_v.action, ViolationAction::Setback(start));

        // Also test multi-packet escalation (default setback_vl = 4.0) keeps safe ground at start
        let engine_default = AnticheatEngine::new(AnticheatConfig::default());
        let p2 = setup_player(&engine_default, start);
        let mut setbacks = Vec::new();
        for i in 1..=5u64 {
            let v2 = engine_default.check_movement(
                p2,
                "world",
                Location::new(0.5 + (i as f64) * 6.0, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            for item in v2 {
                if let Some(loc) = item.setback_to {
                    setbacks.push(loc);
                }
            }
        }
        assert!(!setbacks.is_empty());
        for loc in setbacks {
            assert_eq!(loc, start, "setback must target pre-violation safe ground");
        }
    }

    #[test]
    fn chinese_localization_and_staff_alert_format() {
        assert_eq!(CheckType::Fly.display_name_zh(), "飞行 (Fly)");
        assert_eq!(CheckType::BedFucker.display_name_zh(), "隔墙挖床 (BedFucker)");
        assert_eq!(CheckType::BadPackets.display_name_zh(), "异常发包 (BadPackets)");
        assert_eq!(CheckType::from_config_key("bedfucker"), Some(CheckType::BedFucker));

        for check in CheckType::ALL {
            assert_eq!(CheckType::from_config_key(check.config_key()), Some(check));
            assert_eq!(check.to_string(), check.display_name_zh());
        }

        let v = CheckViolation {
            player_uuid: Uuid::nil(),
            player_name: "Cheater".to_string(),
            check: CheckType::BedFucker,
            vl: 4.0,
            added_vl: 2.0,
            max_vl: 6.0,
            detail: "无视线尝试挖掘床 (0,64,0)".to_string(),
            action: ViolationAction::Cancel,
            cancelled: true,
            setback_to: None,
        };
        assert_eq!(
            v.format_staff_alert(),
            "§c§l[反作弊] §fCheater §7触发 §e隔墙挖床 (BedFucker) §7(VL: 4.0/6.0) §8- 无视线尝试挖掘床 (0,64,0)"
        );
    }

    #[test]
    fn high_velocity_launch_exempt_and_knockback_zero_false_positives() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        let launched = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

        // High-velocity launch: 3.0x horizontal + 1.5+ vertical + 60-tick exemption
        let mut vx = 2.4_f64;
        let mut vy = 1.65_f64;
        let mut vz = 1.2_f64;
        engine.exempt_player_ticks(launched, 60);
        engine.register_knockback(launched, vx, vy, vz);

        let mut x = 0.5_f64;
        let mut y = 64.0_f64;
        let mut z = 0.5_f64;
        for tick in 1..=80u64 {
            engine.tick_decay(tick);
            x += vx;
            y += vy;
            z += vz;
            let on_ground = y <= 64.0;
            if on_ground {
                y = 64.0;
                vx = 0.0;
                vy = 0.0;
                vz = 0.0;
            } else {
                vx *= 0.91;
                vz *= 0.91;
                vy = (vy - 0.08) * 0.98;
            }

            let v = engine.check_movement(
                launched,
                "world",
                Location::new(x, y, z, 0.0, 0.0, on_ground),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "High-velocity launch tick {tick} produced false positive: {:?}",
                v
            );
        }
        assert!(engine.get_violations(launched).is_empty());
    }

    #[test]
    fn offhand_swap_and_potion_effect_lifecycle() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

        // AC-01: 1.9+ SwapItemWithOffhand (status=6) must NOT trigger BadPackets
        for _ in 0..5 {
            let v = engine.check_dig(
                p,
                "world",
                BlockPos::new(0, 0, 0),
                dig_status::SWAP_ITEM_WITH_OFFHAND,
                0,
                &world,
                100,
                2,
            );
            assert!(v.is_empty(), "offhand swap triggered BadPackets: {:?}", v);
        }

        // AC-03: Applying Speed I then Jump II must preserve Speed I, and expire after duration_ticks
        engine.apply_potion_effect(p, 1, 0, 20);
        engine.apply_potion_effect(p, 8, 1, 10);
        // Sprint-jump with Speed I (horiz ~0.55) while Jump II is active must not trigger Speed
        let v_speed = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.42, 1.05, 0.0, 0.0, false),
            &world,
            50,
            1,
        );
        assert!(v_speed.is_empty(), "Speed I overwritten by Jump II: {:?}", v_speed);

        // Expire both potions via tick_decay
        for tick in 10..=35 {
            engine.tick_decay(tick);
        }
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert_eq!(d.speed_amplifier, 0);
            assert_eq!(d.jump_amplifier, 0);
        }
    }

    #[test]
    fn lag_compensation_world_isolation_teleport_reset_and_killaura_sync() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let victim = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true));
        engine.on_player_ping(attacker, 200);

        // Victim was in front of attacker at t=100ms, then moved behind attacker at t=250ms
        engine.check_movement(
            victim,
            "world",
            Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
            &world,
            100,
            2,
        );
        engine.check_movement(
            victim,
            "world",
            Location::new(0.5, 64.0, -1.5, 0.0, 0.0, true),
            &world,
            250,
            5,
        );

        // AC-04: Attack at t=270ms while looking South (+Z) hits victim's lag-compensated AABB cleanly
        let v_lag = engine.check_attack(
            attacker,
            Some(victim),
            EntityId(2),
            Location::new(0.5, 64.0, -1.5, 0.0, 0.0, true),
            &world,
            270,
            6,
        );
        assert!(
            v_lag.iter().all(|x| x.check != CheckType::KillAura && x.check != CheckType::Reach),
            "lag-compensated KillAura/Reach false-flagged: {:?}",
            v_lag
        );

        // AC-05: Teleporting victim to another world/far away clears position_history immediately
        engine.on_player_teleport(victim, "arena_1", Location::new(500.0, 64.0, 500.0, 0.0, 0.0, true));
        let v_after_tp = engine.check_attack(
            attacker,
            Some(victim),
            EntityId(2),
            Location::new(500.0, 64.0, 500.0, 0.0, 0.0, true),
            &world,
            290,
            7,
        );
        assert!(
            v_after_tp.iter().any(|x| x.check == CheckType::Reach),
            "old position_history must not allow post-teleport/cross-world Reach"
        );
    }

    #[test]
    fn phase_partial_blocks_and_glass_bedfucker_occlusion() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::SPRUCE_STAIRS, 0));
        blocks.insert(BlockPos::new(0, 63, 2), BlockState::new(block::SOUL_SAND, 0));
        blocks.insert(BlockPos::new(0, 63, 3), BlockState::new(block::WATER, 0));
        blocks.insert(BlockPos::new(0, 64, 3), BlockState::new(block::WATERLILY, 0));
        // Bed at (10, 64, 10) completely encased in BedWars Blast-Proof Stained Glass (ID 95)
        let bed = BlockPos::new(10, 64, 10);
        blocks.insert(bed, BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    blocks.insert(
                        BlockPos::new(10 + dx, 64 + dy, 10 + dz),
                        BlockState::new(block::STAINED_GLASS, 14),
                    );
                }
            }
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // AC-06: Spruce stairs, Soul Sand (y=63.875), and Waterlily must NOT trigger Phase
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.8, 0.0, 0.0, true));
        let v_stairs = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.5, 1.3, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        assert!(v_stairs.is_empty(), "spruce stairs triggered: {:?}", v_stairs);
        let p_soul = setup_player(&engine, Location::new(0.5, 63.875, 2.35, 0.0, 0.0, true));
        let v_soul = engine.check_movement(
            p_soul,
            "world",
            Location::new(0.5, 63.875, 2.63, 0.0, 0.0, true),
            &world,
            100,
            2,
        );
        assert!(v_soul.is_empty(), "soul sand triggered: {:?}", v_soul);
        let p2 = setup_player(&engine, Location::new(0.5, 64.0, 2.75, 0.0, 0.0, true));
        let v_lily = engine.check_movement(
            p2,
            "world",
            Location::new(0.5, 64.0156, 3.05, 0.0, 0.0, true),
            &world,
            200,
            4,
        );
        assert!(v_lily.is_empty(), "waterlily triggered: {:?}", v_lily);

        // AC-06: Digging bed encased in Stained Glass (95) MUST trigger BedFucker
        let glass_hacker = setup_player(&engine, Location::new(10.5, 64.0, 13.0, 180.0, 20.0, true));
        let v_bed = engine.check_dig(
            glass_hacker,
            "world",
            bed,
            dig_status::START,
            3,
            &world,
            100,
            2,
        );
        assert!(
            v_bed.iter().any(|x| x.check == CheckType::BedFucker),
            "BedFucker must detect beds encased in Blast-Proof Stained Glass"
        );
    }

    #[test]
    fn speed_fly_step_nofall_velocity_fixes() {
        let mut blocks = StdMap::new();
        // 2-block-high ceiling at y=66 above (0,64,0..=5)
        for z in 0..=5 {
            blocks.insert(BlockPos::new(0, 66, z), BlockState::new(block::STONE, 0));
        }
        // Water pool at y=63, x=10..=15
        for x in 10..=15 {
            blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 0));
        }
        // Cobweb at (20, 64, 0..=2)
        for z in 0..=2 {
            blocks.insert(BlockPos::new(20, 64, z), BlockState::new(block::WEB, 0));
        }
        // Slime at (30, 63, 0)
        blocks.insert(BlockPos::new(30, 63, 0), BlockState::new(block::SLIME, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // AC-07: Head-hitter sprint-jump under 2-block ceiling (dy=0.20, horiz=0.58) must not trigger Speed
        let hh = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 1..=4u64 {
            let v = engine.check_movement(
                hh,
                "world",
                Location::new(0.5, if i % 2 == 1 { 64.20 } else { 64.0 }, 0.5 + (i as f64) * 0.58, 0.0, 0.0, i % 2 == 0),
                &world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "head-hitter false-flagged: {:?}", v);
        }

        // AC-07: NoWeb speed (0.35 in cobweb) must flag Speed
        let noweb = setup_player(&engine, Location::new(20.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut web_flagged = false;
        for i in 1..=4u64 {
            let v = engine.check_movement(
                noweb,
                "world",
                Location::new(20.5, 64.0, 0.5 + (i as f64) * 0.35, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Speed) {
                web_flagged = true;
            }
        }
        assert!(web_flagged, "NoWeb speed in cobweb must trigger Speed");

        // AC-08: Jesus walking on top of water at y=64.0 must trigger Fly
        let jesus = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut jesus_flagged = false;
        for i in 1..=6u64 {
            let v = engine.check_movement(
                jesus,
                "world",
                Location::new(10.5 + (i as f64) * 0.25, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Fly) {
                jesus_flagged = true;
            }
        }
        assert!(jesus_flagged, "Jesus walking over water must trigger Fly");

        // AC-08: Slime bounce upward (tick 1 dy=0.8, tick 2 dy=0.7) must NOT trigger Step or Fly
        let slime = setup_player(&engine, Location::new(30.5, 64.0, 0.5, 0.0, 0.0, true));
        let v1 = engine.check_movement(slime, "world", Location::new(30.5, 64.8, 0.5, 0.0, 0.0, false), &world, 50, 1);
        let v2 = engine.check_movement(slime, "world", Location::new(30.5, 65.5, 0.5, 0.0, 0.0, false), &world, 100, 2);
        assert!(v1.is_empty() && v2.is_empty(), "slime bounce false-flagged: {:?} {:?}", v1, v2);

        // AC-08: 2-packet 1.0-block Step (+0.54, +0.46) with on_ground=true must trigger Step
        let stepper = setup_player(&engine, Location::new(0.5, 64.0, 10.5, 0.0, 0.0, true));
        let s1 = engine.check_movement(stepper, "world", Location::new(0.5, 64.54, 10.7, 0.0, 0.0, true), &world, 50, 1);
        let s2 = engine.check_movement(stepper, "world", Location::new(0.5, 65.0, 10.9, 0.0, 0.0, true), &world, 100, 2);
        assert!(
            s1.iter().chain(s2.iter()).any(|x| x.check == CheckType::Step),
            "2-packet 1-block Step must flag Step"
        );

        // AC-09: NoGround NoFall (persistent on_ground=false while walking flat) must trigger NoFall
        let noground = setup_player(&engine, Location::new(0.5, 64.0, 20.5, 0.0, 0.0, true));
        let mut nf_flagged = false;
        for i in 1..=10u64 {
            let v = engine.check_movement(
                noground,
                "world",
                Location::new(0.5 + (i as f64) * 0.2, 64.0, 20.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::NoFall) {
                nf_flagged = true;
            }
        }
        assert!(nf_flagged, "NoGround NoFall must trigger NoFall");

        // AC-10: Velocity under 2-block ceiling (dy=0, horizontal taken) must NOT false-flag Velocity
        let under_roof = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(under_roof, 0.0, 0.36, 0.4);
        for i in 1..=10u64 {
            let v = engine.check_movement(
                under_roof,
                "world",
                Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.25, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
            assert!(
                v.iter().all(|x| x.check != CheckType::Velocity),
                "knockback under 2-block roof false-flagged Velocity: {:?}",
                v
            );
        }
    }

    #[test]
    fn autoclicker_20cps_fastbreak_low_hardness_and_auto_kick_fallback() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::BED, 0));
        blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let cfg = AnticheatConfig {
            auto_kick_enabled: false,
            ..Default::default()
        };
        let engine = AnticheatEngine::new(cfg);

        // AC-12: Exact 20.0 CPS with natural human variance (42/58ms alternating -> mean 50ms) must NOT flag AutoClicker
        let clicker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let target_loc = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);
        let mut ts = 1000u64;
        for i in 0..=25u64 {
            let v = engine.check_attack(clicker, None, EntityId(5), target_loc, &world, ts, i + 1);
            assert!(
                v.iter().all(|x| x.check != CheckType::AutoClicker),
                "20 CPS with natural variance false-flagged AutoClicker at i={i}: {:?}",
                v
            );
            ts += if i % 2 == 0 { 42 } else { 58 };
        }

        // AC-13: Breaking Bed and Wool via FINISH without START must flag FastBreak (2-hit buffer)
        let breaker = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        let v_bed = engine.check_dig(
            breaker,
            "world",
            BlockPos::new(0, 64, 1),
            dig_status::FINISH,
            2,
            &world,
            1000,
            20,
        );
        assert!(v_bed.iter().all(|x| x.check != CheckType::FastBreak));
        let v_wool = engine.check_dig(
            breaker,
            "world",
            BlockPos::new(1, 64, 1),
            dig_status::FINISH,
            2,
            &world,
            1050,
            21,
        );
        assert!(v_wool.iter().any(|x| x.check == CheckType::FastBreak));

        // AC-14: Remote BedFucker beyond 6.5 blocks must flag even without wall occlusion
        let remote = setup_player(&engine, Location::new(0.5, 64.0, 20.0, 0.0, 0.0, true));
        let v_far_bed = engine.check_dig(
            remote,
            "world",
            BlockPos::new(0, 64, 1),
            dig_status::START,
            2,
            &world,
            1000,
            20,
        );
        assert!(v_far_bed.iter().any(|x| x.check == CheckType::BedFucker));

        // AC-17: auto_kick_enabled = false degrades Fly max_vl ("kick") to Setback instead of Alert
        let flyer = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        let mut saw_post_max_setback = false;
        for i in 1..=25u64 {
            let v = engine.check_movement(
                flyer,
                "world",
                Location::new(0.5, 70.0, 0.5 + ((i % 2) as f64) * 0.1, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            for item in v {
                if item.check == CheckType::Fly && item.vl >= item.max_vl {
                    assert!(
                        matches!(item.action, ViolationAction::Setback(_)),
                        "expected Setback when auto_kick_enabled=false, got {:?}",
                        item.action
                    );
                    saw_post_max_setback = true;
                }
            }
        }
        assert!(saw_post_max_setback);
    }

    #[test]
    fn teleport_inflight_packet_protection_and_badpackets_nan_order() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let tp_dest = Location::new(100.5, 64.0, 100.5, 0.0, 0.0, true);
        engine.on_player_teleport(p, "world", tp_dest);

        // AC-18: Stale pre-teleport in-flight packet must NOT overwrite location or last_safe_ground
        let _ = engine.check_movement(p, "world", Location::new(0.6, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert_eq!(d.location, tp_dest);
            assert_eq!(d.last_safe_ground, tp_dest);
        }

        // AC-21: NaN coordinates on a world switch must still flag BadPackets and never poison state
        let v_nan = engine.check_movement(
            p,
            "other_world",
            Location::new(f64::NAN, 64.0, 0.0, 0.0, 0.0, true),
            &world,
            100,
            2,
        );
        assert!(v_nan.iter().any(|x| x.check == CheckType::BadPackets && x.cancelled));
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert!(d.location.x.is_finite());
        }
    }

    #[test]
    fn legit_void_bridging_flick_and_sneak_eye_height_zero_false_positive() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(0, 63, 1), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(0, 63, 2), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(block::CARPET, 0));
        blocks.insert(BlockPos::new(1, 63, 2), BlockState::new(block::YELLOW_FLOWER, 0));
        let world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            *blocks.get(&pos).unwrap_or(&BlockState::AIR)
        });
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1.14+ 1.27 sneak eye height + 1-tick edge-peek lag (face_side = -0.15)
        let sneak_bridger =
            setup_player(&engine, Location::new(0.5, 64.0, 0.85, 180.0, 72.0, true));
        engine.set_player_sneaking(sneak_bridger, true);
        let v_sneak = engine.check_block_place(
            sneak_bridger,
            "world",
            BlockPos::new(0, 63, 1),
            Direction::South.to_u8(),
            &world,
            100,
        );
        assert!(v_sneak.is_empty(), "1.14+ sneak void bridge false-flagged: {:?}", v_sneak);

        // 1-tick flick / PlayerLook before PlayerBlockPlacement (prev_tick_angles within 150ms)
        let flick_bridger =
            setup_player(&engine, Location::new(0.5, 64.0, 1.85, 180.0, 72.0, true));
        engine.set_player_sneaking(flick_bridger, true);
        assert!(engine
            .check_movement(
                flick_bridger,
                "world",
                Location::new(0.5, 64.0, 2.05, 180.0, 72.0, true),
                &world,
                50,
                1,
            )
            .is_empty());
        assert!(engine
            .check_movement(
                flick_bridger,
                "world",
                Location::new(0.5, 64.0, 2.15, 0.0, 10.0, true),
                &world,
                100,
                2,
            )
            .is_empty());
        let v_flick = engine.check_block_place(
            flick_bridger,
            "world",
            BlockPos::new(0, 63, 2),
            Direction::South.to_u8(),
            &world,
            100,
        );
        assert!(v_flick.is_empty(), "1-tick bridge flick false-flagged: {:?}", v_flick);

        // Expanded is_placeable_against (CARPET, flowers, plants) & partial-block face_side skip
        for id in [
            block::CARPET,
            block::YELLOW_FLOWER,
            block::RED_FLOWER,
            block::DOUBLE_PLANT,
            block::TALLGRASS,
            block::DEADBUSH,
            block::SAPLING,
            block::REEDS,
            block::WHEAT,
            block::BROWN_MUSHROOM,
            block::RED_MUSHROOM,
        ] {
            assert!(
                is_placeable_against(&world, BlockState::new(id, 0)),
                "block id {id} should be placeable-against"
            );
        }

        // Prime Scaffold VL with 1 AirPlace (+2.5) then verify clean placement decays by 0.25 -> 2.25
        let _ = engine.check_block_place(
            flick_bridger,
            "world",
            BlockPos::new(0, 80, 0),
            Direction::Up.to_u8(),
            &world,
            150,
        );
        let vl_before = *engine
            .get_violations(flick_bridger)
            .get(&CheckType::Scaffold)
            .unwrap_or(&0.0);
        assert!((vl_before - 2.5).abs() < 1e-6);

        assert!(engine
            .check_movement(
                flick_bridger,
                "world",
                Location::new(0.5, 64.0, 1.85, 0.0, 58.0, true),
                &world,
                180,
                3,
            )
            .is_empty());
        let v_carpet = engine.check_block_place(
            flick_bridger,
            "world",
            BlockPos::new(0, 64, 3),
            Direction::South.to_u8(),
            &world,
            180,
        );
        assert!(v_carpet.is_empty(), "placing on carpet false-flagged: {:?}", v_carpet);
        let vl_after = *engine
            .get_violations(flick_bridger)
            .get(&CheckType::Scaffold)
            .unwrap_or(&0.0);
        assert!((vl_after - 2.25).abs() < 1e-6);
    }

    #[test]
    fn legit_vanilla_sprint_jump_and_water_entry_zero_false_positive() {
        let mut blocks = StdMap::new();
        for x in 10..=15 {
            blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Full 11-air-tick vanilla sprint-jump decay (0.61 -> 0.56 -> 0.53 -> 0.51 -> 0.49 -> ...)
        let jumper = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let horiz_seq = [0.61, 0.56, 0.53, 0.51, 0.49, 0.47, 0.45, 0.43, 0.41, 0.39, 0.38];
        let mut y = 64.0;
        let mut z = 0.5;
        let mut vy = 0.42;
        for (idx, &h) in horiz_seq.iter().enumerate() {
            let tick = (idx as u64) + 1;
            y += vy;
            z += h;
            let v = engine.check_movement(
                jumper,
                "world",
                Location::new(0.5, y, z, 0.0, 0.0, false),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "vanilla sprint-jump tick {tick} (h={h}) false-flagged: {:?}",
                v
            );
            vy = (vy - 0.08) * 0.98;
        }
        // Landing tick
        let land_tick = (horiz_seq.len() as u64) + 1;
        let v_land = engine.check_movement(
            jumper,
            "world",
            Location::new(0.5, 64.0, z + 0.36, 0.0, 0.0, true),
            &world,
            land_tick * 50,
            land_tick,
        );
        assert!(v_land.is_empty(), "sprint-jump landing false-flagged: {:?}", v_land);

        // Jumping from land into water at 0.58 b/t must not trigger Speed on entry tick
        let swimmer = setup_player(&engine, Location::new(9.8, 64.0, 0.5, 0.0, 0.0, true));
        let v_entry = engine.check_movement(
            swimmer,
            "world",
            Location::new(10.38, 63.8, 0.5, 0.0, 0.0, false),
            &world,
            50,
            1,
        );
        assert!(v_entry.is_empty(), "water entry false-flagged Speed: {:?}", v_entry);
    }

    #[test]
    fn legit_staircase_ascent_zero_false_positive() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::OAK_STAIRS, 0));
        blocks.insert(BlockPos::new(0, 65, 2), BlockState::new(block::OAK_STAIRS, 0));
        blocks.insert(BlockPos::new(0, 66, 3), BlockState::new(block::OAK_STAIRS, 0));
        blocks.insert(BlockPos::new(0, 67, 4), BlockState::new(block::OAK_STAIRS, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        let climber = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for step in 1..=8u64 {
            let y = 64.0 + (step as f64) * 0.5;
            let z = 0.5 + (step as f64) * 0.5;
            let v = engine.check_movement(
                climber,
                "world",
                Location::new(0.5, y, z, 0.0, 0.0, true),
                &world,
                step * 50,
                step,
            );
            assert!(v.is_empty(), "legit stair step {step} false-flagged: {:?}", v);
        }
    }

    #[test]
    fn weighted_pressure_plates_and_sneak_tunnel_phase_zero_fp() {
        struct ForceSolidLookup(StdMap<BlockPos, BlockState>);
        impl BlockLookup for ForceSolidLookup {
            fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
                if pos.y <= 63 {
                    return *self.0.get(&pos).unwrap_or(&BlockState::new(block::STONE, 0));
                }
                *self.0.get(&pos).unwrap_or(&BlockState::AIR)
            }
            fn is_solid(&self, state: BlockState) -> bool {
                state.block_id() != block::AIR
            }
        }

        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(147, 0));
        blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(148, 0));
        // 1.5-block tunnel: bottom slab at y=63 (top y=63.5) and full stone ceiling at y=65 over x=5
        blocks.insert(BlockPos::new(5, 63, 0), BlockState::new(block::STONE_SLAB, 0));
        blocks.insert(BlockPos::new(5, 63, 1), BlockState::new(block::STONE_SLAB, 0));
        blocks.insert(BlockPos::new(5, 65, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(5, 65, 1), BlockState::new(block::STONE, 0));
        let world = ForceSolidLookup(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        for id in [36_u16, 104, 105, 115, 131, 132, 141, 142, 143, 147, 148, 157] {
            assert!(
                !is_full_cube(&world, BlockState::new(id, 0)),
                "block id {id} must be excluded from is_full_cube"
            );
        }

        let plate_walker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for (i, z) in [0.75_f64, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5].iter().enumerate() {
            let tick = (i as u64) + 1;
            let v = engine.check_movement(
                plate_walker,
                "world",
                Location::new(0.5, 64.0, *z, 0.0, 0.0, true),
                &world,
                tick * 50,
                tick,
            );
            assert!(v.is_empty(), "weighted pressure plate Phase FP at z={z}: {:?}", v);
        }

        // 1.14+ sneaking in 1.5-block tunnel (y=63.5 under y=65 ceiling) must not flag Phase
        let tunnel_sneaker = setup_player(&engine, Location::new(5.5, 63.5, 0.5, 0.0, 0.0, true));
        engine.set_player_sneaking(tunnel_sneaker, true);
        let v_tunnel = engine.check_movement(
            tunnel_sneaker,
            "world",
            Location::new(5.5, 63.5, 0.8, 0.0, 0.0, true),
            &world,
            50,
            1,
        );
        assert!(v_tunnel.is_empty(), "1.14+ sneak tunnel false-flagged Phase: {:?}", v_tunnel);
    }

    #[test]
    fn on_player_respawn_clears_sneak_sprint_and_potions() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

        engine.set_player_sneaking(p, true);
        engine.set_player_sprinting(p, true);
        engine.apply_potion_effect(p, 1, 1, 200);
        engine.apply_potion_effect(p, 2, 1, 200);
        engine.apply_potion_effect(p, 3, 1, 200);
        engine.apply_potion_effect(p, 4, 1, 200);
        engine.apply_potion_effect(p, 8, 1, 200);
        for i in 1..=3u64 {
            let _ = engine.check_movement(
                p,
                "world",
                Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.1, 0.0, 0.0, true),
                &world,
                i * 50,
                i,
            );
        }

        engine.on_player_respawn(p);
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(!d.sneaking);
        assert_eq!(d.sneak_ticks, 0);
        assert!(!d.sprinting);
        assert_eq!(d.speed_amplifier, 0);
        assert_eq!(d.slowness_amplifier, 0);
        assert_eq!(d.haste_amplifier, 0);
        assert_eq!(d.mining_fatigue_amplifier, 0);
        assert_eq!(d.jump_amplifier, 0);
    }

    #[test]
    fn pending_teleport_ignores_stale_player_look_and_cross_world_packets() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

        let tp_dest = Location::new(100.5, 64.0, 100.5, 0.0, 0.0, true);
        engine.on_player_teleport(p, "arena_1", tp_dest);
        assert!(engine.has_pending_teleport(p));

        // Stale PlayerLook (has_position = false) stamped with tp_dest coords must NOT confirm teleport
        let v_look = engine.check_movement_with_pos_flag(
            p,
            "arena_1",
            Location::new(tp_dest.x, tp_dest.y, tp_dest.z, 90.0, 15.0, true),
            &world,
            50,
            1,
            false,
        );
        assert!(v_look.is_empty());
        assert!(
            engine.has_pending_teleport(p),
            "PlayerLook must not clear pending_teleport"
        );

        // Stale pre-transfer packet for old world must NOT overwrite data.world back to "world"
        let v_old_world = engine.check_movement_with_pos_flag(
            p,
            "world",
            Location::new(0.6, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            60,
            1,
            true,
        );
        assert!(v_old_world.is_empty());
        assert!(engine.has_pending_teleport(p));
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert_eq!(d.world.as_ref(), "arena_1");
            assert_eq!(d.location, tp_dest);
        }

        // Stale pre-teleport PlayerPosition in new world is ignored while pending
        let v_stale_pos = engine.check_movement_with_pos_flag(
            p,
            "arena_1",
            Location::new(0.6, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            70,
            1,
            true,
        );
        assert!(v_stale_pos.is_empty());
        assert!(engine.has_pending_teleport(p));

        // Real confirming PlayerPositionAndLook (has_position = true) at tp_dest clears pending_teleport
        let v_confirm = engine.check_movement_with_pos_flag(
            p,
            "arena_1",
            tp_dest,
            &world,
            100,
            2,
            true,
        );
        assert!(v_confirm.is_empty());
        assert!(!engine.has_pending_teleport(p));
    }

    #[test]
    fn timer_freeze_burst_haste_instant_break_and_safe_ground_reverify() {
        use std::sync::atomic::AtomicBool;

        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);

        // 600ms lag freeze followed by 12 queued packets in 1 server tick must NOT flag Timer
        let laggy = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut t = 1000u64;
        assert!(engine
            .check_movement(laggy, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, 1)
            .is_empty());
        t += 600;
        for j in 0..12u64 {
            let v = engine.check_movement(
                laggy,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                t + j * 5,
                20,
            );
            assert!(v.is_empty(), "600ms freeze catch-up burst false-flagged Timer at j={j}: {:?}", v);
        }

        // FastBreak: START during exempt_ticks > 0, FINISH after expiry + Haste II 0ms WOOL break
        let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        let wool_pos = BlockPos::new(0, 64, 1);
        engine.exempt_player_ticks(miner, 2);
        assert!(engine
            .check_dig(miner, "world", wool_pos, dig_status::START, 2, &world, 1000, 10)
            .is_empty());
        engine.tick_decay(11);
        engine.tick_decay(12);
        let v_finish = engine.check_dig(miner, "world", wool_pos, dig_status::FINISH, 2, &world, 1100, 12);
        assert!(v_finish.is_empty(), "START during exempt + FINISH after expiry false-flagged: {:?}", v_finish);

        engine.apply_potion_effect(miner, 3, 1, 200); // Haste II (amplifier 1 -> 2)
        assert!(engine
            .check_dig(miner, "world", wool_pos, dig_status::START, 2, &world, 2000, 30)
            .is_empty());
        let v_haste = engine.check_dig(miner, "world", wool_pos, dig_status::FINISH, 2, &world, 2000, 30);
        assert!(v_haste.is_empty(), "Haste II 0ms WOOL break false-flagged: {:?}", v_haste);

        // Setback safe_ground re-verification when original safe ground block is destroyed
        let mut cfg = AnticheatConfig::default();
        if let Some(speed_cfg) = cfg.checks.get_mut("speed") {
            speed_cfg.setback_vl = 2.0;
        }
        let sb_engine = AnticheatEngine::new(cfg);
        let orig_broken = Arc::new(AtomicBool::new(false));
        let orig_flag = Arc::clone(&orig_broken);
        let dyn_world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            if pos == BlockPos::new(0, 63, 0) && orig_flag.load(Ordering::Relaxed) {
                return BlockState::AIR;
            }
            if pos.y <= 63 && (0..=1).contains(&pos.x) && pos.z == 0 {
                BlockState::new(block::STONE, 0)
            } else {
                BlockState::AIR
            }
        });
        let p = setup_player(&sb_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        // Step 1: non-setback Speed Alert (vl=1.5 < 2.0) moves location to prev_safe=(1.35, 64, 0.5)
        // on block (1, 63, 0) while leaving last_safe_ground at (0.5, 64, 0.5) over (0, 63, 0).
        let prev_safe = Location::new(1.35, 64.0, 0.5, 0.0, 0.0, true);
        let v_alert = sb_engine.check_movement(p, "world", prev_safe, &dyn_world, 50, 1);
        assert!(v_alert
            .iter()
            .any(|x| x.check == CheckType::Speed && x.setback_to.is_none()));

        // Destroy (0, 63, 0) so old last_safe_ground (0.5, 64, 0.5) is now unsupported void,
        // then trigger Speed Setback: setback_to & action must re-anchor to prev_safe (1.35, 64, 0.5).
        orig_broken.store(true, Ordering::Relaxed);
        let v_sb = sb_engine.check_movement(
            p,
            "world",
            Location::new(8.0, 64.0, 0.5, 0.0, 0.0, true),
            &dyn_world,
            100,
            2,
        );
        let sv = v_sb
            .iter()
            .find(|x| x.setback_to.is_some())
            .expect("Speed setback expected");
        assert_eq!(sv.setback_to, Some(prev_safe));
        assert_eq!(sv.action, ViolationAction::Setback(prev_safe));
    }

    #[test]
    fn multiversion_sneak_eye_height_ceiling_and_setback_confirm() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. 1.14+ (477) sneaking uses 1.27 eye height in Reach & BedFucker
        let mut bed_blocks = StdMap::new();
        // Bed at (0, 64, 2); stone overhang at (0, 65, 1) blocks eye_y=65.54 (1.8.9) but NOT eye_y=65.27 (1.14+)
        bed_blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(block::BED, 0));
        // Build 1.5-block ceiling at y=65 over z=0..=3 for 1.14+ sneaking ceiling test
        for z in 0..=3 {
            bed_blocks.insert(BlockPos::new(5, 65, z), BlockState::new(block::STONE, 0));
        }
        let world = map_world(bed_blocks);

        let p114 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true));
        engine.set_player_protocol(p114, 769);
        engine.set_player_sneaking(p114, true);

        // Victim below at y=62.0 (AABB max_y=63.8, expanded=63.9):
        // At horizontal offset dx=3.3 (closest_x=2.9):
        // 1.27 eye: sqrt(2.9^2 + 1.37^2) = 3.207 <= 3.27 (legit for 1.14+!),
        // 1.54 eye: sqrt(2.9^2 + 1.64^2) = 3.332 > 3.27 (borderline Reach for 1.8.9, flags after buffer!)
        let low_victim_loc = Location::new(0.5 + 3.3, 62.0, 0.5, 0.0, 0.0, true);
        for hit in 0..2u64 {
            let v_reach_114 = engine.check_attack(
                p114,
                None,
                EntityId(42),
                low_victim_loc,
                &world,
                100 + hit * 100,
                2 + hit * 2,
            );
            assert!(
                v_reach_114.iter().all(|v| v.check != CheckType::Reach),
                "1.14+ sneaking 1.27 eye height should not false-flag Reach: {:?}",
                v_reach_114
            );
        }

        let p189 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true));
        engine.set_player_protocol(p189, 47);
        engine.set_player_sneaking(p189, true);
        let mut flagged_189 = false;
        for hit in 0..2u64 {
            let v_reach_189 = engine.check_attack(
                p189,
                None,
                EntityId(43),
                low_victim_loc,
                &world,
                100 + hit * 100,
                2 + hit * 2,
            );
            if v_reach_189.iter().any(|v| v.check == CheckType::Reach) {
                flagged_189 = true;
            }
        }
        assert!(
            flagged_189,
            "1.8.9 sneaking 1.54 eye height should flag Reach at same coords"
        );

        // 2. Low 1.5-block ceiling detection while sneaking on 1.14+ (y=64.3 -> 64.3+1.5=65.8 -> y=65)
        assert!(has_ceiling_above(
            "world",
            &Location::new(5.5, 64.3, 0.5, 0.0, 0.0, true),
            true,
            477,
            &world
        ));
        assert!(!has_ceiling_above(
            "world",
            &Location::new(5.5, 64.3, 0.5, 0.0, 0.0, true),
            true,
            47,
            &world
        ));

        // 3. Setback timeout scales with ping (>= 12 ticks, > old 3 ticks); on_teleport_confirm
        //    retains pending_teleport for coordinate confirmation (absorbing stale pre-teleport
        //    positions without Phase false-flags) while capping grace to <= 2 ticks.
        let high_ping_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(high_ping_p, 769);
        engine.on_player_ping(high_ping_p, 400); // 8 RTT ticks -> grace = max(12, 8+6) = 14 ticks
        let safe = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        engine.on_player_setback(high_ping_p, "world", safe);
        for t in 1..=5 {
            engine.tick_decay(100 + t);
        }
        assert!(
            engine.has_pending_teleport(high_ping_p),
            "setback pending_teleport must not expire at 3-5 ticks for high-ping player"
        );
        // ConfirmTeleportation retains pending_teleport for the confirming PosRot while capping ticks <= 2
        engine.on_teleport_confirm(high_ping_p, 1);
        assert!(
            engine.has_pending_teleport(high_ping_p),
            "on_teleport_confirm must keep pending_teleport until confirming PosRot or <= 2 ticks"
        );
        // A stale pre-teleport position packet arriving before confirming PosRot must NOT false-flag Phase
        let stale_v = engine.check_movement(
            high_ping_p,
            "world",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            &world,
            200,
            106,
        );
        assert!(
            stale_v.is_empty(),
            "stale pre-teleport Pos after ConfirmTeleportation must not false-flag: {:?}",
            stale_v
        );
        assert!(engine.has_pending_teleport(high_ping_p));
        // Confirming PosRot at the exact teleport destination immediately clears pending_teleport
        let confirm_v = engine.check_movement(high_ping_p, "world", safe, &world, 250, 107);
        assert!(confirm_v.is_empty());
        assert!(
            !engine.has_pending_teleport(high_ping_p),
            "confirming PosRot at teleport coordinates must clear pending_teleport immediately"
        );
        // Even without a confirming PosRot, on_teleport_confirm caps remaining high-ping grace to <= 2 ticks
        engine.on_player_setback(high_ping_p, "world", safe);
        for t in 1..=5 {
            engine.tick_decay(110 + t);
        }
        assert!(engine.has_pending_teleport(high_ping_p));
        engine.on_teleport_confirm(high_ping_p, 2);
        engine.tick_decay(116);
        engine.tick_decay(117);
        assert!(
            !engine.has_pending_teleport(high_ping_p),
            "on_teleport_confirm must cap remaining setback/teleport grace to <= 2 ticks"
        );
    }

    #[test]
    fn block_collision_top_y_and_ground_support_exact_geometry() {
        // Verify exact MC 1.8.9 per-block collision heights
        assert_eq!(block_collision_top_y(BlockState::AIR), None);
        assert_eq!(block_collision_top_y(BlockState::new(block::WATER, 0)), None);
        assert_eq!(block_collision_top_y(BlockState::new(block::LADDER, 2)), None);
        assert_eq!(block_collision_top_y(BlockState::new(block::SNOW_LAYER, 0)), None);
        assert_eq!(block_collision_top_y(BlockState::new(block::SNOW_LAYER, 3)), Some(0.375));
        assert_eq!(block_collision_top_y(BlockState::new(block::FENCE_GATE, 4)), None); // open
        assert_eq!(block_collision_top_y(BlockState::new(block::FENCE_GATE, 0)), Some(1.5)); // closed
        assert_eq!(block_collision_top_y(BlockState::new(block::CARPET, 0)), Some(0.0625));
        assert_eq!(block_collision_top_y(BlockState::new(block::WATERLILY, 0)), Some(0.015625));
        assert_eq!(block_collision_top_y(BlockState::new(93, 0)), Some(0.125));
        assert_eq!(block_collision_top_y(BlockState::new(block::TRAPDOOR, 0)), Some(0.1875));
        assert_eq!(block_collision_top_y(BlockState::new(block::TRAPDOOR, 4)), Some(1.0));
        assert_eq!(block_collision_top_y(BlockState::new(block::TRAPDOOR, 8)), Some(1.0));
        assert_eq!(block_collision_top_y(BlockState::new(151, 0)), Some(0.375));
        assert_eq!(block_collision_top_y(BlockState::new(block::STONE_SLAB, 0)), Some(0.5));
        assert_eq!(block_collision_top_y(BlockState::new(block::STONE_SLAB, 8)), Some(1.0));
        assert_eq!(block_collision_top_y(BlockState::new(block::CAKE, 0)), Some(0.5));
        assert_eq!(block_collision_top_y(BlockState::new(block::BED, 0)), Some(0.5625));
        assert_eq!(block_collision_top_y(BlockState::new(block::ENCHANTING_TABLE, 0)), Some(0.75));
        assert_eq!(block_collision_top_y(BlockState::new(block::END_PORTAL_FRAME, 0)), Some(0.8125));
        assert_eq!(block_collision_top_y(BlockState::new(block::CHEST, 0)), Some(0.875));
        assert_eq!(block_collision_top_y(BlockState::new(block::SOUL_SAND, 0)), Some(0.875));
        assert_eq!(block_collision_top_y(BlockState::new(block::FARMLAND, 0)), Some(1.0));
        assert_eq!(
            block_collision_top_y_for_protocol(BlockState::new(block::FARMLAND, 0), 315),
            Some(0.9375)
        );
        assert_eq!(block_collision_top_y(BlockState::new(block::CACTUS, 0)), Some(0.9375));
        assert_eq!(block_collision_top_y(BlockState::new(block::FENCE, 0)), Some(1.5));
        assert_eq!(block_collision_top_y(BlockState::new(block::STONE, 0)), Some(1.0));

        // Build world with carpet, wall, fence, and open fence gate
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::CARPET, 0));
        blocks.insert(BlockPos::new(2, 64, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(2, 65, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(2, 66, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(5, 64, 0), BlockState::new(block::FENCE, 0));
        blocks.insert(BlockPos::new(7, 64, 0), BlockState::new(block::FENCE_GATE, 4)); // open
        let world = map_world(blocks);

        // Standing on carpet vs hovering mid-air above carpet
        assert!(has_ground_support_below("world", &Location::new(0.5, 64.0625, 0.5, 0.0, 0.0, true), &world));
        assert!(!has_ground_support_below("world", &Location::new(0.5, 64.45, 0.5, 0.0, 0.0, false), &world));

        // Falling flush beside side wall (x=1.70) must NOT grant false ground or false ceiling
        assert!(!has_ground_support_below("world", &Location::new(1.70, 64.96, 0.5, 0.0, 0.0, false), &world));
        assert!(!has_ceiling_above("world", &Location::new(1.70, 64.0, 0.5, 0.0, 0.0, true), false, 47, &world));

        // Standing on 1.5-tall fence IS supported; open fence gate at y=65.5 is NOT
        assert!(has_ground_support_below("world", &Location::new(5.5, 65.5, 0.5, 0.0, 0.0, true), &world));
        assert!(!has_ground_support_below("world", &Location::new(7.5, 65.5, 0.5, 0.0, 0.0, false), &world));
    }

    #[test]
    fn protocol_117_duplicate_posrot_filter_and_timer_pause_credit() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // 1.17+ duplicate PosRot within <45ms on right-click interaction updates look without Timer FP
        let p117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p117, 769);
        let mut t = 1000u64;
        for tick in 1..=35u64 {
            t += 50;
            let v1 = engine.check_movement(p117, "world", Location::new(0.5, 64.0, 0.5, tick as f32, 0.0, true), &world, t, tick);
            assert!(v1.is_empty(), "normal tick failed: {:?}", v1);
            engine.record_right_click(p117);
            // Duplicate PosRot 8ms later with updated look on right-click interaction
            let v2 = engine.check_movement(p117, "world", Location::new(0.5, 64.0, 0.5, tick as f32 + 5.0, 10.0, true), &world, t + 8, tick);
            assert!(v2.is_empty(), "1.17+ duplicate PosRot false-flagged: {:?}", v2);
        }
        {
            let entry = engine.players.get(&p117).unwrap();
            let d = entry.lock();
            assert_eq!(d.client_tick_counter, 35, "duplicate PosRot must not increment client_tick_counter");
            assert!((d.location.yaw - 40.0).abs() < 1e-3);
        }

        // 1.17+ stationary Timer cheat (35ms intervals continuously) MUST still flag Timer
        let timer_117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(timer_117, 769);
        let mut flagged_117 = false;
        let mut ct = 1000u64;
        for i in 1..=45u64 {
            ct += 35;
            let v = engine.check_movement(timer_117, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, ct, i);
            if v.iter().any(|x| x.check == CheckType::Timer) {
                flagged_117 = true;
            }
        }
        assert!(flagged_117, "1.17+ stationary Timer cheat must still be caught");

        // 900ms GC freeze followed by 18 catch-up packets split across 3 server ticks: ZERO Timer FP
        let gc_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
        let mut gt = 1900u64;
        assert!(engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, gt, 20).is_empty());
        for i in 0..17u64 {
            gt += 2;
            let v = engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, gt, 20 + i / 6);
            assert!(v.is_empty(), "GC freeze pause-debt catch-up false-flagged at i={i}: {:?}", v);
        }

        // Blink cheat exceeding pause debt (30 burst packets after 900ms pause) MUST flag Timer
        let mut blink_flagged = false;
        for i in 0..15u64 {
            gt += 2;
            let v = engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, gt, 24 + i / 5);
            if v.iter().any(|x| x.check == CheckType::Timer) {
                blink_flagged = true;
            }
        }
        assert!(blink_flagged, "excessive packets beyond actual pause debt must flag Timer");
    }

    #[test]
    fn potion_rtt_tail_debuff_delay_and_levitation_slow_falling() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Speed II removed via remove_potion_effect retains RTT tail for in-flight packets
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(p, 150);
        engine.apply_potion_effect(p, 1, 1, 200);
        engine.remove_potion_effect(p, 1);
        for i in 1..=3u64 {
            engine.tick_decay(10 + i);
            let v = engine.check_movement(
                p,
                "world",
                Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.42, 0.0, 0.0, true),
                &world,
                i * 50,
                10 + i,
            );
            assert!(v.is_empty(), "Speed removal RTT tail false-flagged at tick {i}: {:?}", v);
        }

        // Levitation (25) and Slow Falling (28) exempt Fly while active
        let lev = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        engine.apply_potion_effect(lev, 25, 0, 40);
        for i in 1..=6u64 {
            let v = engine.check_movement(
                lev,
                "world",
                Location::new(0.5, 70.0 + (i as f64) * 0.15, 0.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "Levitation false-flagged Fly: {:?}", v);
        }
        let sf = setup_player(&engine, Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false));
        engine.apply_potion_effect(sf, 28, 0, 40);
        for i in 1..=6u64 {
            let v = engine.check_movement(
                sf,
                "world",
                Location::new(0.5, 80.0 - (i as f64) * 0.04, 0.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "Slow Falling false-flagged Fly: {:?}", v);
        }

        // Mining Fatigue applied mid-dig (BedWars trap) must NOT retroactively false-flag FastBreak
        let mut blocks = StdMap::new();
        let bed = BlockPos::new(0, 64, 1);
        blocks.insert(bed, BlockState::new(block::BED, 0));
        let bed_world = map_world(blocks);
        let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        engine.on_player_ping(miner, 120);
        assert!(engine.check_dig(miner, "world", bed, dig_status::START, 2, &bed_world, 1000, 20).is_empty());
        engine.apply_potion_effect(miner, 4, 0, 200); // Miner Fatigue trap triggers mid-dig!
        let v_fin = engine.check_dig(miner, "world", bed, dig_status::FINISH, 2, &bed_world, 1250, 25);
        assert!(v_fin.is_empty(), "mid-dig Miner Fatigue trap retroactively false-flagged FastBreak: {:?}", v_fin);
    }

    #[test]
    fn flight_passenger_cancelled_place_and_teleport_confirm_with_loc() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // Flight ability: spoofed flying=true without permission flags BadPackets; allowed flight exempts Fly
        let flyer = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
        let v_spoof = engine.check_flight_ability(flyer, true);
        assert!(v_spoof.iter().any(|x| x.check == CheckType::BadPackets));

        engine.set_player_flight(flyer, true, true);
        assert!(engine.check_flight_ability(flyer, true).is_empty());
        for i in 1..=6u64 {
            let v = engine.check_movement(
                flyer,
                "world",
                Location::new(0.5, 70.0 + (i as f64) * 0.4, 0.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            );
            assert!(v.is_empty(), "server-authorized flight false-flagged: {:?}", v);
        }

        // Passenger sync & eject must NOT set pending_teleport or wipe position_history
        let rider = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.sync_passenger_position(rider, "world", Location::new(10.5, 65.0, 10.5, 0.0, 0.0, false), 500);
        assert!(!engine.has_pending_teleport(rider));
        engine.on_passenger_eject(rider, "world", Location::new(11.0, 64.0, 10.5, 0.0, 0.0, true), 550);
        assert!(!engine.has_pending_teleport(rider));

        // Cancelled block place prevents 1-RTT ghost-block Fly/NoFall FPs
        let ghost = setup_player(&engine, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
        engine.on_cancelled_block_place(ghost, BlockPos::new(0, 64, 0), 1000);
        for i in 1..=4u64 {
            let v = engine.check_movement(
                ghost,
                "world",
                Location::new(0.5, 65.0 + if i == 1 { 0.42 } else { 0.0 }, 0.5, 0.0, 0.0, true),
                &world,
                1000 + i * 40,
                i,
            );
            assert!(v.is_empty(), "1-RTT cancelled ghost block false-flagged: {:?}", v);
        }

        // 26.3+ on_teleport_confirm_with_loc confirms immediately and preserves negative timer balance
        let tp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let dest = Location::new(50.5, 64.0, 50.5, 90.0, 0.0, true);
        engine.on_player_teleport(tp_p, "world", dest);
        {
            engine.players.get(&tp_p).unwrap().lock().timer_balance_ms = -150.0;
        }
        engine.on_teleport_confirm_with_loc(tp_p, 7, Some(dest));
        assert!(!engine.has_pending_teleport(tp_p));
        {
            let entry = engine.players.get(&tp_p).unwrap();
            let d = entry.lock();
            assert_eq!(d.location, dest);
            assert!(d.movement_exempt_ticks <= 1);
            assert!((d.timer_balance_ms - (-150.0)).abs() < 1e-6);
        }

        // Pop-Up Tower setback safety: if both last_safe_ground and prev are encased, search upward
        let mut cfg = AnticheatConfig::default();
        cfg.checks.get_mut("speed").unwrap().setback_vl = 1.0;
        let sb_engine = AnticheatEngine::new(cfg);
        let encased_world = ClosureBlockLookup(|_w: &str, pos: BlockPos| {
            if pos.y <= 63 || (pos.x == 0 && pos.z == 0 && (64..=65).contains(&pos.y)) {
                BlockState::new(block::STONE, 0)
            } else {
                BlockState::AIR
            }
        });
        let trapped = setup_player(&sb_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_sb = sb_engine.check_movement(
            trapped,
            "world",
            Location::new(8.5, 64.0, 0.5, 0.0, 0.0, true),
            &encased_world,
            50,
            1,
        );
        let safe_loc = v_sb.iter().find_map(|v| v.setback_to).expect("setback expected");
        assert!(safe_loc.y >= 66.0, "encased safe_ground must lift upward, got {:?}", safe_loc);

        // revert_cancelled_setback restores location cleanly
        let resume = Location::new(2.0, 64.0, 0.5, 0.0, 0.0, true);
        sb_engine.revert_cancelled_setback(trapped, resume);
        assert_eq!(sb_engine.players.get(&trapped).unwrap().lock().location, resume);
    }

    #[test]
    fn fly_112_bed_bounce_ceiling_clamp_117_apex_and_kb_arrival_tick() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::BED, 0));
        blocks.insert(BlockPos::new(5, 66, 0), BlockState::new(block::STONE, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1.12+ (protocol 340) bed bounce upward must NOT flag Fly or Step
        let p112 = setup_player(&engine, Location::new(0.5, 64.5625, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p112, 340);
        let v1 = engine.check_movement(p112, "world", Location::new(0.5, 65.22, 0.5, 0.0, 0.0, false), &world, 50, 1);
        let v2 = engine.check_movement(p112, "world", Location::new(0.5, 65.78, 0.5, 0.0, 0.0, false), &world, 100, 2);
        assert!(v1.is_empty() && v2.is_empty(), "1.12+ bed bounce false-flagged: {:?} {:?}", v1, v2);

        // 1.8.9 (protocol 47) bed bounce is NOT vanilla and MUST flag Step/Fly
        let p189 = setup_player(&engine, Location::new(0.5, 64.5625, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p189, 47);
        let v189 = engine.check_movement(p189, "world", Location::new(0.5, 65.22, 0.5, 0.0, 0.0, false), &world, 50, 1);
        assert!(v189.iter().any(|x| matches!(x.check, CheckType::Step | CheckType::Fly)));

        // Ceiling-clamped jump under stone at y=66 must NOT flag Fly
        let roof = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(roof, "world", Location::new(5.5, 64.20, 0.5, 0.0, 0.0, false), &world, 50, 1).is_empty());
        assert!(engine.check_movement(roof, "world", Location::new(5.5, 64.20, 0.5, 0.0, 0.0, false), &world, 100, 2).is_empty());
        assert!(engine.check_movement(roof, "world", Location::new(5.5, 64.1216, 0.5, 0.0, 0.0, false), &world, 150, 3).is_empty());

        // 1.17+ 2-tick summed apex gravity (elapsed=100ms near apex) must NOT flag Fly
        let apex = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(apex, 769);
        let mut y = 64.0;
        let mut vy = 0.42;
        let mut t = 0u64;
        for tick in 1..=5u64 {
            y += vy;
            t += 50;
            assert!(engine.check_movement(apex, "world", Location::new(10.5, y, 0.5, 0.0, 0.0, false), &world, t, tick).is_empty());
            vy = (vy - 0.08) * 0.98;
        }
        // Now near apex (vy ~ 0.015), skip 1 position packet and send 2-tick combined displacement after 100ms
        let step1 = (vy - 0.08) * 0.98;
        let step2 = (step1 - 0.08) * 0.98;
        y += step1 + step2;
        t += 100;
        let v_apex = engine.check_movement(apex, "world", Location::new(10.5, y, 0.5, 0.0, 0.0, false), &world, t, 7);
        assert!(v_apex.is_empty(), "1.17+ 2-tick summed apex false-flagged Fly: {:?}", v_apex);

        // KB arrival tick: even if kb_grace_ticks was 0 when KB arrives and gets popped, arrival tick is kb_exempt
        let kbp = setup_player(&engine, Location::new(15.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(kbp, 1.8, 0.9, 0.0);
        engine.players.get(&kbp).unwrap().lock().kb_grace_ticks = 0; // simulate late KB arrival after grace drained
        let v_kb = engine.check_movement(kbp, "world", Location::new(17.3, 64.9, 0.5, 0.0, 0.0, false), &world, 50, 1);
        assert!(v_kb.is_empty(), "KB arrival tick false-flagged Fly/Speed/Step: {:?}", v_kb);
        assert!(engine.players.get(&kbp).unwrap().lock().kb_grace_ticks >= 15, "KB consumption must refresh dynamic kb_grace_ticks");
    }

    #[test]
    fn speed_landing_carryover_water_decay_ice_air_sneak_edge_and_strict_tp() {
        let mut blocks = StdMap::new();
        for x in 10..=20 {
            blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 0));
        }
        for z in 0..=2 {
            blocks.insert(BlockPos::new(30, 63, z), BlockState::new(block::ICE, 0));
        }
        blocks.insert(BlockPos::new(40, 64, 1), BlockState::new(block::WEB, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Sprint-jump landing 0.91 friction carryover + immediate sprint-jump chain
        let chainer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut z = 0.5;
        let mut y = 64.0;
        let mut vy = 0.42;
        let mut t = 0u64;
        let mut tick = 0u64;
        for &dz in &[0.61, 0.56, 0.53, 0.50, 0.48, 0.46, 0.44, 0.42, 0.40, 0.39, 0.38] {
            tick += 1;
            t += 50;
            y += vy;
            z += dz;
            let on_g = y <= 64.0;
            if on_g {
                y = 64.0;
            }
            let v = engine.check_movement(chainer, "world", Location::new(0.5, y, z, 0.0, 0.0, on_g), &world, t, tick);
            assert!(v.is_empty(), "parabola tick {tick} false-flagged: {:?}", v);
            vy = (vy - 0.08) * 0.98;
        }
        // Landing tick (!prev_supported && to_supported)
        tick += 1;
        t += 50;
        z += 0.38;
        let v_land = engine.check_movement(chainer, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &world, t, tick);
        assert!(v_land.is_empty(), "landing tick false-flagged: {:?}", v_land);
        // 1st tick after landing: 0.91 carryover allows 0.38 * 0.91 + 0.13 = 0.476 b/t!
        tick += 1;
        t += 50;
        z += 0.47;
        let v_carry = engine.check_movement(chainer, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &world, t, tick);
        assert!(v_carry.is_empty(), "post-landing 0.91 carryover false-flagged Speed: {:?}", v_carry);

        // Steady flat-ground Speed cheat (0.42 b/t) MUST still flag strictly
        let flat_cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut flat_flagged = false;
        for i in 1..=8u64 {
            let v = engine.check_movement(flat_cheater, "world", Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.42, 0.0, 0.0, true), &world, i * 50, i);
            if v.iter().any(|x| x.check == CheckType::Speed) {
                flat_flagged = true;
            }
        }
        assert!(flat_flagged, "flat-ground 0.42 b/t Speed cheat must still be caught strictly");

        // 2. Water entry exponential drag decay (ticks 1-4 after sprint-jumping into water)
        let swimmer = setup_player(&engine, Location::new(9.8, 64.0, 0.5, 0.0, 0.0, true));
        let mut sx = 9.8;
        for (i, &dx) in [0.58_f64, 0.49, 0.41, 0.35].iter().enumerate() {
            sx += dx;
            let v = engine.check_movement(swimmer, "world", Location::new(sx, 63.8, 0.5, 0.0, 0.0, false), &world, ((i as u64) + 1) * 50, (i as u64) + 1);
            assert!(v.is_empty(), "water entry drag tick {i} false-flagged: {:?}", v);
        }

        // 3. Ice air momentum persists across full 11-tick jump off ice
        let ice_p = setup_player(&engine, Location::new(30.5, 64.0, 1.5, 0.0, 0.0, true));
        let mut iz = 1.5;
        let mut iy = 64.0;
        let mut ivy = 0.42;
        for tick in 1..=10u64 {
            iy += ivy;
            iz += 0.90; // past ice at z=2, still airborne with ice momentum!
            let v = engine.check_movement(ice_p, "world", Location::new(30.5, iy, iz, 0.0, 0.0, false), &world, tick * 50, tick);
            assert!(v.is_empty(), "ice air momentum tick {tick} false-flagged: {:?}", v);
            ivy = (ivy - 0.08) * 0.98;
        }

        // 4. Mid-air Shift edge-catch does NOT enforce 0.18 sneak cap on landing tick
        let edge = setup_player(&engine, Location::new(0.5, 68.0, 0.5, 0.0, 0.0, false));
        engine.set_player_sneaking(edge, true);
        let mut ey = 68.0_f64;
        let mut evy = 0.0_f64;
        let mut ez = 0.5_f64;
        for tick in 1..=8u64 {
            evy = (evy - 0.08) * 0.98;
            ey = (ey + evy).max(64.0);
            ez += 0.28;
            let on_g = ey <= 64.0;
            let v = engine.check_movement(edge, "world", Location::new(0.5, ey, ez, 0.0, 0.0, on_g), &world, tick * 50, tick);
            assert!(v.is_empty(), "mid-air Shift edge-catch tick {tick} false-flagged: {:?}", v);
            if on_g {
                break;
            }
        }

        // 5. Cobweb entry tick (prev not in web -> to in web at 0.28) must NOT flag Speed
        let web_e = setup_player(&engine, Location::new(40.5, 64.0, 0.6, 0.0, 0.0, true));
        let v_web = engine.check_movement(web_e, "world", Location::new(40.5, 64.0, 0.88, 0.0, 0.0, true), &world, 50, 1);
        assert!(v_web.is_empty(), "cobweb entry tick false-flagged Speed: {:?}", v_web);
    }

    #[test]
    fn step_jitter_staircase_and_split_step_onto_solid_wall() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::OAK_STAIRS, 0));
        blocks.insert(BlockPos::new(0, 65, 2), BlockState::new(block::OAK_STAIRS, 0));
        blocks.insert(BlockPos::new(5, 64, 1), BlockState::new(block::STONE, 0)); // 1-block solid wall
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Legitimate staircase with 5ms wall-clock jitter must NOT flag Step
        let stair_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let steps = [
            (64.5, 1.0, 100u64),
            (65.0, 1.5, 105),
            (65.5, 2.0, 110),
            (66.0, 2.5, 115),
        ];
        for (i, (y, z, ts)) in steps.iter().enumerate() {
            let v = engine.check_movement(stair_p, "world", Location::new(0.5, *y, *z, 0.0, 0.0, true), &world, *ts, (i as u64) + 1);
            assert!(v.iter().all(|x| x.check != CheckType::Step), "jittery staircase step {i} false-flagged Step: {:?}", v);
        }

        // Split-step cheat (+0.54, +0.46) climbing a real 1-block solid stone wall MUST flag Step
        let split_p = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        let s1 = engine.check_movement(split_p, "world", Location::new(5.5, 64.54, 0.65, 0.0, 0.0, true), &world, 50, 1);
        let s2 = engine.check_movement(split_p, "world", Location::new(5.5, 65.0, 1.2, 0.0, 0.0, true), &world, 100, 2);
        assert!(
            s1.iter().chain(s2.iter()).any(|x| x.check == CheckType::Step),
            "split-step cheat onto 1-block solid stone wall must trigger Step"
        );
    }

    #[test]
    fn nofall_ceiling_jump_single_tick_ghost_and_two_tick_cheat() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 66, 0), BlockState::new(block::STONE, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Holding Space under 2-block ceiling (on_ground=false, horiz=0) must NOT flag NoFall
        let roof_j = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 1..=12u64 {
            let v = engine.check_movement(roof_j, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false), &world, i * 50, i);
            assert!(v.iter().all(|x| x.check != CheckType::NoFall), "holding Space under ceiling false-flagged NoFall: {:?}", v);
        }

        // Single-tick spleefed landing (dy=-0.6, on_ground=true for 1 tick) must NOT flag NoFall
        let spleef = setup_player(&engine, Location::new(5.5, 80.0, 0.5, 0.0, 0.0, false));
        let mut y = 80.0;
        let mut vy = 0.0;
        for i in 1..=3u64 {
            vy = (vy - 0.08) * 0.98;
            y += vy;
            assert!(engine.check_movement(spleef, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, false), &world, i * 50, i).is_empty());
        }
        let v_one = engine.check_movement(spleef, "world", Location::new(5.5, y - 0.6, 0.5, 0.0, 0.0, true), &world, 200, 4);
        assert!(v_one.iter().all(|x| x.check != CheckType::NoFall), "single-tick spleef false-flagged NoFall: {:?}", v_one);

        // Second consecutive spoofed on_ground=true mid-air tick MUST flag NoFall
        let v_two = engine.check_movement(spleef, "world", Location::new(5.5, y - 1.2, 0.5, 0.0, 0.0, true), &world, 250, 5);
        assert!(v_two.iter().any(|x| x.check == CheckType::NoFall), "2-tick NoFall must trigger immediately on tick 2");
    }

    #[test]
    fn phase_axis_separated_corner_114_auto_crouch_113_swim_and_extended_piston() {
        let mut blocks = StdMap::new();
        // Pillar at (1, 64..=65, 0)
        blocks.insert(BlockPos::new(1, 64, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(1, 65, 0), BlockState::new(block::STONE, 0));
        // Solid wall at x=10, y=64..=66, z=-1..=1
        for z in -1..=1 {
            for y in 64..=66 {
                blocks.insert(BlockPos::new(10, y, z), BlockState::new(block::STONE, 0));
            }
        }
        // 1.5-block tunnel at x=20: bottom slab at y=63 (top 63.5) + stone ceiling at y=65
        blocks.insert(BlockPos::new(20, 63, 0), BlockState::new(block::STONE_SLAB, 0));
        blocks.insert(BlockPos::new(20, 63, 1), BlockState::new(block::STONE_SLAB, 0));
        blocks.insert(BlockPos::new(20, 65, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(20, 65, 1), BlockState::new(block::STONE, 0));
        // 1-block swim tunnel at x=30: water at y=64 + stone ceiling at y=65
        blocks.insert(BlockPos::new(30, 64, 0), BlockState::new(block::WATER, 0));
        blocks.insert(BlockPos::new(30, 64, 1), BlockState::new(block::WATER, 0));
        blocks.insert(BlockPos::new(30, 65, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(30, 65, 1), BlockState::new(block::STONE, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Extended piston is NOT a full cube; retracted piston IS a full cube
        assert!(!is_full_cube(&world, BlockState::new(block::PISTON, 0x08)));
        assert!(!is_full_cube(&world, BlockState::new(block::STICKY_PISTON, 0x09)));
        assert!(is_full_cube(&world, BlockState::new(block::PISTON, 0x00)));

        // Diagonal corner turn around pillar (0.5,64,0.5) -> (1.5,64,1.5): straight line clips corner, Z->X->Y is clear
        let corner = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(corner, 1.0, 0.0, 1.0); // allow horizontal speed so we isolate Phase
        let v_corner = engine.check_movement(corner, "world", Location::new(1.5, 64.0, 1.5, 0.0, 0.0, true), &world, 50, 1);
        assert!(v_corner.iter().all(|x| x.check != CheckType::Phase), "axis-separated corner turn false-flagged Phase: {:?}", v_corner);

        // Tunneling straight through 1-block wall at x=10 (9.5 -> 11.5) fails ALL paths and MUST flag Phase
        let tunneler = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_wall = engine.check_movement(tunneler, "world", Location::new(11.5, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
        assert!(v_wall.iter().any(|x| x.check == CheckType::Phase), "tunneling through solid wall must flag Phase");

        // 1.14+ auto-crouch in 1.5-block tunnel WITHOUT sneaking=true must NOT flag Phase
        let ac = setup_player(&engine, Location::new(20.5, 63.5, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(ac, 769);
        let v_ac = engine.check_movement(ac, "world", Location::new(20.5, 63.5, 0.8, 0.0, 0.0, true), &world, 50, 1);
        assert!(v_ac.iter().all(|x| x.check != CheckType::Phase), "1.14+ auto-crouch false-flagged Phase: {:?}", v_ac);

        // 1.13+ sprint-swimming in 1-block water tunnel must NOT flag Phase
        let swim = setup_player(&engine, Location::new(30.5, 64.0, 0.5, 0.0, 0.0, false));
        engine.set_player_protocol(swim, 769);
        let v_swim = engine.check_movement(swim, "world", Location::new(30.5, 64.0, 0.8, 0.0, 0.0, false), &world, 50, 1);
        assert!(v_swim.iter().all(|x| x.check != CheckType::Phase), "1.13+ swim tunnel false-flagged Phase: {:?}", v_swim);

        // Huge coordinate jump must terminate instantaneously (steps capped to <=64)
        assert!(!check_phase("world", &Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false), &Location::new(1_000_000.5, 70.0, 0.5, 0.0, 0.0, false), false, 47, false, &world));
    }

    #[test]
    fn velocity_counter_accel_hit_slowdown_wall_latch_and_strict_antikb() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(1, 64, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(1, 65, 0), BlockState::new(block::STONE, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Legit PvP jump-reset (dy=0.42, horizontal counter-reduced to 0.05) must NOT flag Velocity
        let jr = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(jr, 0.40, 0.36, 0.0);
        for i in 1..=8u64 {
            let v = engine.check_movement(
                jr,
                "world",
                Location::new(5.55, if i == 1 { 64.42 } else { 64.0 }, 0.5, 0.0, 0.0, i > 1),
                &world,
                i * 50,
                i,
            );
            assert!(v.iter().all(|x| x.check != CheckType::Velocity), "legit jump-reset false-flagged Velocity: {:?}", v);
        }

        // 2. Wall-blocked KB latched on tick 1 even if player sidesteps on tick 2
        let walled = setup_player(&engine, Location::new(0.65, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(walled, 0.80, 0.36, 0.0); // pushed +X into wall at x=1
        for i in 1..=8u64 {
            let v = engine.check_movement(
                walled,
                "world",
                Location::new(0.65, if i == 1 { 64.36 } else { 64.0 }, 0.5 + (i as f64) * 0.1, 0.0, 0.0, i > 1),
                &world,
                i * 50,
                i,
            );
            assert!(v.iter().all(|x| x.check != CheckType::Velocity), "wall-blocked KB false-flagged Velocity: {:?}", v);
        }

        // 3. Strong horizontal AntiKB (vx=1.2, dy taken, dx=0.0 in open air) MUST flag Velocity
        let h_cheat = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(h_cheat, 1.2, 0.36, 0.0);
        let mut h_flagged = false;
        for i in 1..=14u64 {
            let v = engine.check_movement(
                h_cheat,
                "world",
                Location::new(10.5, if i == 1 { 64.36 } else { 64.0 }, 0.5, 0.0, 0.0, i > 1),
                &world,
                i * 50,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Velocity) {
                h_flagged = true;
            }
        }
        assert!(h_flagged, "strong horizontal AntiKB must flag Velocity");
    }

    #[test]
    fn reach_prev_before_window_velocity_pred_and_custom_entity_aabb() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // 1. aabbs_in_window includes immediately preceding sample before min_ts
        let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let victim = setup_player(&engine, Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true));
        engine.check_movement(victim, "world", Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true), &world, 100, 2);
        engine.check_movement(victim, "world", Location::new(0.5, 64.0, 4.8, 0.0, 0.0, true), &world, 600, 12);
        let v_prev = engine.check_attack(attacker, Some(victim), EntityId(2), Location::new(0.5, 64.0, 4.8, 0.0, 0.0, true), &world, 650, 13);
        assert!(v_prev.iter().all(|x| x.check != CheckType::Reach), "prev-before-window sample should prevent Reach FP: {:?}", v_prev);

        // 2. Forward sprint-chase attack (UseEntity before PlayerPosition, velocity +0.28 +Z)
        let chaser = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(chaser, "world", Location::new(0.5, 64.0, 0.78, 0.0, 0.0, true), &world, 50, 1).is_empty());
        // Victim at z=4.55: from loc (0.78) expanded box edge is 4.15 -> dist=3.37 > 3.20,
        // but from 1-tick predicted loc (1.06) dist=3.09 <= 3.20 (legit!)
        let v_chase = engine.check_attack(chaser, None, EntityId(5), Location::new(0.5, 64.0, 4.55, 0.0, 0.0, true), &world, 55, 1);
        assert!(v_chase.iter().all(|x| x.check != CheckType::Reach), "forward sprint-chase false-flagged Reach: {:?}", v_chase);

        // 3. Custom Iron Golem AABB (width 1.4, height 2.7) via check_attack_with_aabb
        let golem_loc = Location::new(0.5, 64.0, 4.3, 0.0, 0.0, true);
        let golem_aabb = Aabb::new(0.5 - 0.7, 64.0, 4.3 - 0.7, 0.5 + 0.7, 66.7, 4.3 + 0.7);
        let v_golem = engine.check_attack_with_aabb(attacker, None, EntityId(99), golem_loc, Some(golem_aabb), &world, 700, 14);
        assert!(v_golem.is_empty(), "Iron Golem large AABB false-flagged Reach/KillAura: {:?}", v_golem);
    }

    #[test]
    fn killaura_close_range_ray_fov_snap_reset_and_client_tick_multiaura() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // 1. Close-range melee where attacker eye is inside victim's expanded AABB (old 90° bug!)
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_close = engine.check_attack(p, None, EntityId(10), Location::new(0.5, 64.0, 1.0, 0.0, 0.0, true), &world, 100, 2);
        assert!(v_close.iter().all(|x| x.check != CheckType::KillAura), "close-range overlapping AABB false-flagged KillAura FOV: {:?}", v_close);

        // 2. Legit 90° turn onto target + 4 steady clicks must NOT trigger KillAura Snap
        let turner = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true));
        assert!(engine.check_movement(turner, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1).is_empty());
        for i in 0..4u64 {
            let v = engine.check_attack(turner, None, EntityId(20), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 60 + i * 50, 2 + i);
            assert!(v.iter().all(|x| x.check != CheckType::KillAura), "steady clicks after 1 legit turn false-flagged Snap at i={i}: {:?}", v);
        }

        // 3. TCP burst coalescing (Attack A -> Move -> Attack B in SAME server tick): ZERO MultiAura FP
        let burst = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 100, 2).is_empty());
        assert!(engine.check_attack(burst, None, EntityId(30), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 105, 5).is_empty());
        assert!(engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 106, 5).is_empty());
        let v_burst = engine.check_attack(burst, None, EntityId(31), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 107, 5);
        assert!(v_burst.iter().all(|x| x.check != CheckType::KillAura), "TCP burst with movement packet between attacks false-flagged MultiAura: {:?}", v_burst);

        // 4. True MultiAura (2 separated entities with ZERO movement packets between them) MUST flag
        let ma = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut ma_flagged = false;
        for round in 0..3u64 {
            let base_t = 100 + round * 100;
            let move_tick = 2 + round * 2;
            let atk_tick = move_tick + 1;
            assert!(engine.check_movement(ma, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, base_t, move_tick).is_empty());
            let _ = engine.check_attack(ma, None, EntityId(40), Location::new(-0.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t + 10, atk_tick);
            let v_ma = engine.check_attack(ma, None, EntityId(41), Location::new(1.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t + 20, atk_tick);
            if v_ma.iter().any(|x| x.check == CheckType::KillAura) {
                ma_flagged = true;
            }
        }
        assert!(ma_flagged, "real MultiAura across separated entities must trigger");
    }

    #[test]
    fn autoclicker_tick_quantization_butterfly_and_tcp_burst() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();
        let victim = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);

        // 1. 1.8.9 client-tick-quantized human clicking (exact 100ms for 25 clicks): ZERO FP
        let quant = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 1..=25u64 {
            let v = engine.check_attack(quant, None, EntityId(5), victim, &world, 1000 + i * 100, i * 2);
            assert!(v.iter().all(|x| x.check != CheckType::AutoClicker), "50ms-quantized human clicking false-flagged at i={i}: {:?}", v);
        }

        // 2. Butterfly double-clicking (10ms, 90ms alternating): ZERO FP (dt < 30ms NOT dropped!)
        let bfly = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut ts = 1000u64;
        for i in 0..30u64 {
            ts += if i % 2 == 0 { 10 } else { 90 };
            let v = engine.check_attack(bfly, None, EntityId(6), victim, &world, ts, i + 1);
            assert!(v.iter().all(|x| x.check != CheckType::AutoClicker), "butterfly clicking false-flagged at i={i}: {:?}", v);
        }

        // 3. TCP burst delivering 15 CPS over 20 client ticks in compressed wall time: ZERO FP
        let burst = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut wall = 2000u64;
        for tick in 1..=25u64 {
            wall += 15; // compressed arrival wall-clock time
            let _ = engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, wall, tick);
            if tick % 4 != 0 {
                // 15 clicks per 20 client ticks
                let v = engine.check_attack(burst, None, EntityId(7), victim, &world, wall + 1, tick);
                assert!(v.iter().all(|x| x.check != CheckType::AutoClicker), "TCP burst 15 client-CPS false-flagged at tick={tick}: {:?}", v);
            }
        }
    }

    #[test]
    fn scaffold_replacing_in_place_velocity_edge_and_face_aabb_reach() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::TALLGRASS, 1));
        blocks.insert(BlockPos::new(2, 64, 1), BlockState::new(block::WEB, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Replacing tallgrass in-place skips synthetic face_side rejection
        let rep = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 45.0, true));
        let v_rep = engine.check_block_place_ext(rep, "world", BlockPos::new(0, 64, 1), Direction::Up.to_u8(), true, &world, 100);
        assert!(v_rep.is_empty(), "replacing_in_place tallgrass false-flagged Scaffold: {:?}", v_rep);

        // 2. Placing against WEB is allowed (not AirPlace)
        assert!(is_placeable_against(&world, BlockState::new(block::WEB, 0)));
        assert!(is_placeable_against(&world, BlockState::new(block::REDSTONE_WIRE, 0)));
        assert!(is_placeable_against(&world, BlockState::new(block::CARROTS, 0)));

        // 3. Reach-place cheat beyond 5.8 blocks from face AABB MUST flag Scaffold
        let far = setup_player(&engine, Location::new(0.5, 64.0, -7.0, 0.0, 0.0, true));
        let v_far = engine.check_block_place(far, "world", BlockPos::new(0, 63, 1), Direction::South.to_u8(), &world, 100);
        assert!(v_far.iter().any(|x| x.check == CheckType::Scaffold), "remote block placement >5.8 must flag Scaffold");
    }

    #[test]
    fn fastbreak_tool_exact_bedfucker_los_continuity_and_26_1_stab() {
        let mut blocks = StdMap::new();
        let wool = BlockPos::new(0, 64, 1);
        let stone = BlockPos::new(1, 64, 1);
        let obs = BlockPos::new(2, 64, 1);
        let bed = BlockPos::new(5, 64, 2);
        blocks.insert(wool, BlockState::new(block::WOOL, 0));
        blocks.insert(stone, BlockState::new(block::STONE, 0));
        blocks.insert(obs, BlockState::new(block::OBSIDIAN, 0));
        blocks.insert(bed, BlockState::new(block::BED, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Exact tool speed math: Shears+Eff V on Wool = 0ms, Gold Pick+Eff V+Haste I on Stone = 0ms
        assert_eq!(expected_break_time_ms(block::WOOL, Some(359), 5, 0, 0), 0);
        assert_eq!(expected_break_time_ms(block::STONE, Some(285), 5, 1, 0), 0);
        assert!(expected_break_time_ms(block::WOOL, Some(0), 0, 0, 0) >= 800);
        assert!(expected_break_time_ms(block::OBSIDIAN, Some(257), 0, 0, 0) >= 20_000);

        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        // Bare-hand FastBreak on Wool in 150ms MUST flag via check_dig_with_tool
        assert!(engine.check_dig_with_tool(p, "world", wool, dig_status::START, 2, Some(0), 0, &world, 1000, 20).is_empty());
        let v_hand = engine.check_dig_with_tool(p, "world", wool, dig_status::FINISH, 2, Some(0), 0, &world, 1150, 23);
        assert!(v_hand.iter().any(|x| x.check == CheckType::FastBreak), "bare-hand 150ms wool FastBreak must flag");

        // Shears + Eff V on Wool in 0ms MUST pass cleanly
        assert!(engine.check_dig_with_tool(p, "world", wool, dig_status::START, 2, Some(359), 5, &world, 1500, 30).is_empty());
        assert!(engine.check_dig_with_tool(p, "world", wool, dig_status::FINISH, 2, Some(359), 5, &world, 1500, 30).is_empty());

        // 2. BedFucker START->FINISH LOS continuity (defender encases bed mid-break -> ZERO FP)
        let wall_placed = std::sync::atomic::AtomicBool::new(false);
        let dyn_bed_world = ClosureBlockLookup(|_w: &str, pos: BlockPos| {
            if pos.y <= 63 {
                return BlockState::new(block::STONE, 0);
            }
            if pos == bed {
                return BlockState::new(block::BED, 0);
            }
            if wall_placed.load(Ordering::Relaxed)
                && (4..=6).contains(&pos.x)
                && (64..=65).contains(&pos.y)
                && (1..=3).contains(&pos.z)
            {
                return BlockState::new(block::WOOL, 0);
            }
            BlockState::AIR
        });
        let breaker = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        assert!(engine.check_dig(breaker, "world", bed, dig_status::START, 2, &dyn_bed_world, 2000, 40).is_empty());
        wall_placed.store(true, Ordering::Relaxed); // defender places wool over peephole!
        let v_cont = engine.check_dig(breaker, "world", bed, dig_status::FINISH, 2, &dyn_bed_world, 2300, 46);
        assert!(v_cont.is_empty(), "defender covering peephole mid-break false-flagged BedFucker: {:?}", v_cont);

        // Skipping START and sending raw FINISH on encased bed MUST flag BedFucker
        let cheater = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        let v_skip = engine.check_dig(cheater, "world", bed, dig_status::FINISH, 2, &dyn_bed_world, 2500, 50);
        assert!(v_skip.iter().any(|x| x.check == CheckType::BedFucker), "encased bed FINISH without verified START must flag BedFucker");

        // 3. MC 26.1+ (protocol >= 774) dig_status::STAB allowed cleanly, flagged on 1.8.9 (47)
        let p261 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p261, 774);
        assert!(engine.check_dig(p261, "world", BlockPos::new(0, 0, 0), dig_status::STAB, 0, &world, 100, 2).is_empty());
        let p18 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p18, 47);
        assert!(engine.check_dig(p18, "world", BlockPos::new(0, 0, 0), dig_status::STAB, 0, &world, 100, 2).iter().any(|x| x.check == CheckType::BadPackets));
    }

    #[test]
    fn protocol_1_9_stationary_killaura_autoclicker_and_fastbreak_zero_fp() {
        let mut blocks = StdMap::new();
        for x in 0..=4 {
            blocks.insert(BlockPos::new(x, 64, 1), BlockState::new(block::WOOL, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. 1.9+ stationary KillAura MultiAura: after walking (has_received_movement=true),
        //    stopping movement and attacking two separated entities 60ms apart must NOT flag MultiAura!
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p, 769);
        assert!(engine
            .check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 20)
            .is_empty());
        assert!(engine
            .check_attack(p, None, EntityId(10), Location::new(-0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 1020, 20)
            .is_empty());
        let v_sep_60ms = engine.check_attack(
            p,
            None,
            EntityId(11),
            Location::new(1.5, 64.0, 2.5, 0.0, 0.0, true),
            &world,
            1080, // 60ms >= 45ms later without movement packet
            22,
        );
        assert!(
            v_sep_60ms.iter().all(|v| v.check != CheckType::KillAura),
            "1.9+ stationary attacks 60ms apart false-flagged MultiAura: {:?}",
            v_sep_60ms
        );

        // Butterfly double-click (<20ms) on two OVERLAPPING entities must NOT flag MultiAura
        let v_overlap = engine.check_attack(
            p,
            None,
            EntityId(12),
            Location::new(1.55, 64.0, 2.5, 0.0, 0.0, true),
            &world,
            1090, // 10ms later on overlapping hitbox
            22,
        );
        assert!(
            v_overlap.iter().all(|v| v.check != CheckType::KillAura),
            "butterfly double-click on overlapping hitboxes false-flagged MultiAura: {:?}",
            v_overlap
        );

        // 2. 1.9+ sparse-movement AutoClicker: 13 CPS player sending look packet every 200ms
        //    must NEVER be counted as 24+ CPS across a >1150ms sparse client_tick window!
        let ac_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(ac_p, 769);
        let victim = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);
        let mut ts = 2000u64;
        for i in 0..45u64 {
            // Send sparse look packet every 200ms (still keeps movement_active=true!)
            if i % 3 == 0 {
                let _ = engine.check_movement_with_pos_flag(
                    ac_p,
                    "world",
                    Location::new(0.5, 64.0, 0.5, (i % 3) as f32 * 0.5, 0.0, true),
                    &world,
                    ts,
                    i,
                    false,
                );
            }
            ts += if i % 2 == 0 { 70 } else { 84 }; // ~13 CPS with natural jitter
            let v = engine.check_attack(ac_p, None, EntityId(50), victim, &world, ts, i);
            assert!(
                v.iter().all(|x| x.check != CheckType::AutoClicker),
                "1.9+ stationary 13 CPS false-flagged AutoClicker at i={i}: {:?}",
                v
            );
        }

        // 50ms tick-quantized human clicking past 40 samples (50 clicks at exact 100ms) stays immune
        let quant45 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 1..=50u64 {
            let v = engine.check_attack(quant45, None, EntityId(51), victim, &world, 1000 + i * 100, i * 2);
            assert!(
                v.iter().all(|x| x.check != CheckType::AutoClicker),
                "50ms tick-quantized clicking past 40 samples false-flagged at i={i}: {:?}",
                v
            );
        }

        // Synthetic steady non-50ms autoclicker (77ms interval) MUST still flag
        let bot77 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut bot77_flagged = false;
        for i in 1..=30u64 {
            let v = engine.check_attack(bot77, None, EntityId(52), victim, &world, 1000 + i * 77, i);
            if v.iter().any(|x| x.check == CheckType::AutoClicker) {
                bot77_flagged = true;
            }
        }
        assert!(bot77_flagged, "synthetic 77ms steady autoclicker must still trigger AutoClicker");

        // 3. 1.9+ stationary FastBreak: breaking 4 wool blocks with Shears+Eff V spaced 55ms apart
        //    without intervening movement packets must NOT share one client_tick_counter!
        let digger = setup_player(&engine, Location::new(2.0, 64.0, 0.0, 0.0, 0.0, true));
        engine.set_player_protocol(digger, 769);
        let _ = engine.check_movement(digger, "world", Location::new(2.0, 64.0, 0.0, 0.0, 0.0, true), &world, 5000, 100);
        for x in 0..=3 {
            let t_start = 5050 + (x as u64) * 55;
            let pos = BlockPos::new(x, 64, 1);
            assert!(engine
                .check_dig_with_tool(digger, "world", pos, dig_status::START, 2, Some(359), 5, &world, t_start, 101 + x as u64)
                .is_empty());
            let v_fin = engine.check_dig_with_tool(
                digger,
                "world",
                pos,
                dig_status::FINISH,
                2,
                Some(359),
                5,
                &world,
                t_start,
                101 + x as u64,
            );
            assert!(
                v_fin.is_empty(),
                "1.9+ stationary multi-wool break false-flagged FastBreak at x={x}: {:?}",
                v_fin
            );
        }
    }

    #[test]
    fn recent_placed_block_phase_grace_and_shallow_buffer_vs_deep_tunnel() {
        let mut blocks = StdMap::new();
        // Pop-Up Tower / enemy wall-off blocks at x=2, y=64..=65, z=0
        let wall_lo = BlockPos::new(2, 64, 0);
        let wall_hi = BlockPos::new(2, 65, 0);
        blocks.insert(wall_lo, BlockState::new(block::WOOL, 0));
        blocks.insert(wall_hi, BlockState::new(block::WOOL, 0));
        // Old pre-existing stone wall at x=10, y=64..=65, z=0
        blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(10, 65, 0), BlockState::new(block::STONE, 0));
        // Support block for check_block_place auto-recording at (20, 63, 0)
        blocks.insert(BlockPos::new(20, 64, 0), BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Pop-Up Tower / Bridge Egg / enemy wall-off recorded via record_recent_block_places:
        //    moving through those freshly placed blocks within eff_ping + 300ms must NOT flag Phase!
        let p = setup_player(&engine, Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(p, 120);
        assert!(engine
            .check_movement(p, "world", Location::new(1.6, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 20)
            .is_empty());
        engine.record_recent_block_places("world", &[wall_lo, wall_hi]);
        let v_recent = engine.check_movement(
            p,
            "world",
            Location::new(2.2, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1150, // 150ms <= 120 + 300ms
            23,
        );
        assert!(
            v_recent.iter().all(|v| v.check != CheckType::Phase),
            "recently placed Pop-Up Tower / wall-off false-flagged Phase: {:?}",
            v_recent
        );

        // Auto-recording via check_block_place also protects against Phase on the next tick
        let bridger = setup_player(&engine, Location::new(19.5, 64.0, 0.5, -90.0, 45.0, true));
        assert!(engine
            .check_block_place(bridger, "world", BlockPos::new(20, 64, 0), Direction::Up.to_u8(), &world, 1200)
            .is_empty());
        let v_self_place = engine.check_movement(
            bridger,
            "world",
            Location::new(20.2, 64.0, 0.5, -90.0, 45.0, true),
            &world,
            1250,
            25,
        );
        assert!(
            v_self_place.iter().all(|v| v.check != CheckType::Phase),
            "self-placed block via check_block_place false-flagged Phase: {:?}",
            v_self_place
        );

        // 2. Shallow boundary clip (< 0.15 overlap) on old stone wall at x=10 gets 2-tick buffer,
        //    whereas deep wall clip (>= 0.15) triggers immediate 1-tick setback!
        //    Player aabb half-width is 0.24 -> at x=9.82, max_x=10.06 -> overlap=0.06 < 0.15.
        let clipper = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_shallow_1 = engine.check_movement(
            clipper,
            "world",
            Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            2000,
            40,
        );
        assert!(
            v_shallow_1.iter().all(|v| v.check != CheckType::Phase),
            "single-tick shallow <0.15 clip should be buffered: {:?}",
            v_shallow_1
        );

        // Deep clip straight into old wall (x=9.5 -> 10.5, overlap=0.48 >= 0.15): immediate 1-tick setback!
        let deep = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_deep = engine.check_movement(
            deep,
            "world",
            Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            2000,
            40,
        );
        assert!(
            v_deep.iter().any(|v| v.check == CheckType::Phase && v.setback_to.is_some()),
            "deep wall clip must trigger immediate 1-tick Phase setback"
        );
    }

    #[test]
    fn fireball_jump_high_ping_kb_grace_jump_reset_and_movement_only_exempt() {
        let mut blocks = StdMap::new();
        // Corner pillar at (2, 64..=66, 0) to verify kb_exempt skips strict diagonal polyline Phase
        for y in 64..=66 {
            blocks.insert(BlockPos::new(2, y, 0), BlockState::new(block::STONE, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. High-ping (350ms > 250ms) fireball jump: rtt_ticks added upfront to kb_grace_ticks,
        //    and skip_kb popping pending_knockbacks must NOT wipe kb_grace_ticks!
        let fb = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(fb, 350); // 7 RTT ticks added upfront
        engine.register_knockback_with_grace(fb, 1.8, 1.1, 0.6, 5);
        let initial_grace = engine.players.get(&fb).unwrap().lock().kb_grace_ticks;
        assert!(initial_grace >= 25, "expected upfront RTT + decay + extra grace, got {initial_grace}");

        // Tick 1: pre-arrival movement triggers skip_kb (high ping) and pops pending_knockbacks,
        //         but MUST preserve kb_grace_ticks for when the fireball launch arrives 7 ticks later!
        for tick in 1..=6u64 {
            engine.tick_decay(tick);
            let v = engine.check_movement(fb, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
            assert!(v.is_empty(), "pre-arrival tick {tick} false-flagged: {:?}", v);
        }
        assert!(
            engine.players.get(&fb).unwrap().lock().kb_grace_ticks >= 15,
            "skip_kb must not wipe kb_grace_ticks on high-ping player"
        );
        // Tick 7: high-speed fireball diagonal launch past corner pillar (0.5,64,0.5) -> (2.5,65.1,1.6)
        let v_arc = engine.check_movement(fb, "world", Location::new(2.5, 65.1, 1.6, 0.0, 0.0, false), &world, 350, 7);
        assert!(v_arc.is_empty(), "high-ping fireball jump arc false-flagged: {:?}", v_arc);

        // 2. Jump-Reset + Hit-Trade against Knockback Stick stays latched across the full KB window
        let jr = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine
            .check_attack(jr, None, EntityId(77), Location::new(10.5, 64.0, 2.5, 0.0, 0.0, true), &world, 1000, 20)
            .is_empty());
        engine.register_knockback(jr, 1.0, 0.40, 0.0); // Knockback Stick horizontal 1.0
        for i in 1..=8u64 {
            // Tick 1: Jump-Reset (dy=0.42 > 0.35) + hit slowdown reduces horiz to 0.14 on tick 1 only
            let x = 10.64;
            let y = if i == 1 { 64.42 } else { 64.0 };
            let v = engine.check_movement(jr, "world", Location::new(x, y, 0.5, 0.0, 0.0, i > 1), &world, 1000 + i * 50, 20 + i);
            assert!(
                v.iter().all(|e| e.check != CheckType::Velocity),
                "latched jump-reset + hit-trade vs KB stick false-flagged Velocity on tick {i}: {:?}",
                v
            );
        }

        // 3. grant_movement_exempt_ticks exempts Fly/Speed/Phase WITHOUT disabling Reach/KillAura,
        //    and revoking real flight grants dedicated flight_revoke_grace_ticks for in-flight PlayerAbilities!
        let mv = setup_player(&engine, Location::new(20.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.grant_movement_exempt_ticks(mv, 15);
        // High-speed movement during movement_exempt_ticks: clean!
        assert!(engine
            .check_movement(mv, "world", Location::new(20.5, 70.0, 0.5, 0.0, 0.0, false), &world, 50, 1)
            .is_empty());
        // Flight revocation grace: allow_flying true -> false forgives in-flight PlayerAbilities(flying=true)
        engine.set_player_flight(mv, true, true);
        engine.set_player_flight(mv, false, false);
        assert!(engine.check_flight_ability(mv, true).is_empty());
        // Blatant 5.0-block Reach cheat MUST STILL flag during grant_movement_exempt_ticks!
        let v_reach = engine.check_attack(
            mv,
            None,
            EntityId(88),
            Location::new(20.5, 70.0, 6.0, 0.0, 0.0, false),
            &world,
            100,
            2,
        );
        assert!(
            v_reach.iter().any(|v| v.check == CheckType::Reach),
            "grant_movement_exempt_ticks must NOT disable combat checks"
        );
    }

    #[test]
    fn expiring_miner_fatigue_fastbreak_zero_fp_and_vanilla_instant_break_accuracy() {
        use crate::blocks::is_vanilla_instant_break;

        // 1. Hardness & strict vanilla instant-break accuracy (never misclassifies 2-tick blocks!)
        assert!((block_hardness(block::CARPET) - 0.1).abs() < 1e-9);
        assert!((block_hardness(block::SLIME) - 0.0).abs() < 1e-9);
        assert!((block_hardness(block::TNT) - 0.0).abs() < 1e-9);
        assert!(is_vanilla_instant_break(block::TNT, 0, 0, None, Some(3), false, true));
        assert!(is_vanilla_instant_break(block::SLIME, 0, 0, None, None, false, false));
        assert!(!is_vanilla_instant_break(block::BEDROCK, 278, 5, Some(1), None, true, false));
        assert!(!is_vanilla_instant_break(block::CARPET, 0, 0, None, None, true, false));
        // Shears + Eff IV on Wool: damage_per_tick = 22/24 = 0.9167 < 1.0 (2-tick block, NOT instant!)
        assert!(!is_vanilla_instant_break(block::WOOL, 359, 4, None, None, true, false));
        // Shears + Eff V on Wool: 31/24 >= 1.0 on ground -> instant; airborne (0.2x) -> NOT instant!
        assert!(is_vanilla_instant_break(block::WOOL, 359, 5, None, None, true, false));
        assert!(!is_vanilla_instant_break(block::WOOL, 359, 5, None, None, false, false));
        assert!(!is_vanilla_instant_break(block::WOOL, 359, 5, None, None, true, true));
        // Stone: Diamond Pick Eff V + Haste I (Some(0)) = 40.8/45 < 1.0 (2-tick!); Haste II (Some(1)) = 47.6/45 >= 1.0!
        assert!(!is_vanilla_instant_break(block::STONE, 278, 5, Some(0), None, true, false));
        assert!(is_vanilla_instant_break(block::STONE, 278, 5, Some(1), None, true, false));
        // Mining Fatigue I (Some(0)) blocks instant-break
        assert!(!is_vanilla_instant_break(block::STONE, 278, 5, Some(1), Some(0), true, false));

        // 2. Expiring Miner Fatigue mid-dig must NOT false-flag FastBreak
        let mut blocks = StdMap::new();
        let wool = BlockPos::new(0, 64, 1);
        blocks.insert(wool, BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        engine.on_player_ping(miner, 50);
        // Apply Mining Fatigue I for 4 ticks; wait until active_after_ms passes
        engine.apply_potion_effect(miner, 4, 0, 4);
        assert!(engine
            .check_dig_with_tool(miner, "world", wool, dig_status::START, 2, Some(359), 0, &world, 1000, 20)
            .is_empty());
        // Miner Fatigue expires mid-dig!
        for t in 21..=25 {
            engine.tick_decay(t);
        }
        // Shears (no Eff) on Wool without fatigue takes ~250ms (min_ms ~150ms); with fatigue would be ~800ms!
        let v_exp = engine.check_dig_with_tool(
            miner,
            "world",
            wool,
            dig_status::FINISH,
            2,
            Some(359),
            0,
            &world,
            1250,
            25,
        );
        assert!(
            v_exp.is_empty(),
            "expiring Miner Fatigue trap mid-dig false-flagged FastBreak: {:?}",
            v_exp
        );

        // 3. 60ms jitter tolerance on borderline break vs blatant <0.45 instant cancel
        // Bare-hand Wool: raw_ms = 1150, min_ms = 862. 810ms is within 60ms jitter -> clean!
        assert!(engine
            .check_dig_with_tool(miner, "world", wool, dig_status::START, 2, Some(0), 0, &world, 2000, 40)
            .is_empty());
        assert!(engine
            .check_dig_with_tool(miner, "world", wool, dig_status::FINISH, 2, Some(0), 0, &world, 2810, 56)
            .is_empty());
        // Blatant 200ms (< 0.45 ratio) bare-hand wool break: instant flag & cancel!
        assert!(engine
            .check_dig_with_tool(miner, "world", wool, dig_status::START, 2, Some(0), 0, &world, 3000, 60)
            .is_empty());
        let v_blatant = engine.check_dig_with_tool(
            miner,
            "world",
            wool,
            dig_status::FINISH,
            2,
            Some(0),
            0,
            &world,
            3200,
            64,
        );
        assert!(v_blatant.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled));
    }

    #[test]
    fn protocol_117_right_click_bridging_timer_and_rate_limit_zero_fp() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // 1.17+ right-click bridging emitting up to 2 dup PosRot packets within 50ms of right-click
        // AND normal 62ms jittered tick intervals must produce ZERO Timer FPs!
        let bridger = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 180.0, 72.0, true));
        engine.set_player_protocol(bridger, 769);
        let mut t = 1000u64;
        for tick in 1..=40u64 {
            t += if tick % 3 == 0 { 62 } else { 50 }; // includes 62ms jitter ticks (<=68ms)
            let v1 = engine.check_movement(
                bridger,
                "world",
                Location::new(0.5, 64.0, 0.5, 180.0, 72.0, true),
                &world,
                t,
                tick,
            );
            assert!(v1.is_empty(), "1.17+ real tick {tick} false-flagged Timer: {:?}", v1);
            engine.record_right_click(bridger);
            // Two duplicate PosRot packets from double right-click interaction within same tick
            let v2 = engine.check_movement(
                bridger,
                "world",
                Location::new(0.5, 64.0, 0.5, 181.0, 72.0, true),
                &world,
                t + 5,
                tick,
            );
            let v3 = engine.check_movement(
                bridger,
                "world",
                Location::new(0.5, 64.0, 0.5, 182.0, 72.0, true),
                &world,
                t + 12,
                tick,
            );
            assert!(
                v2.is_empty() && v3.is_empty(),
                "1.17+ 2x right-click dup PosRot false-flagged Timer at tick={tick}: {:?} {:?}",
                v2,
                v3
            );
        }

        // 2400ms client pause catch-up absorbed by raised 3000ms pause credit (2000ms expiry)
        let lag = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(lag, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
        let mut lt = 3400u64; // 2400ms freeze
        assert!(engine.check_movement(lag, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, lt, 50).is_empty());
        for i in 0..40u64 {
            lt += 5;
            let v = engine.check_movement(lag, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, lt, 50 + i / 10);
            assert!(v.is_empty(), "2400ms pause catch-up false-flagged Timer at i={i}: {:?}", v);
        }

        // Timer violations rate-limited to at most 1 per server tick
        let burst = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut bt = 1000u64;
        let _ = engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, bt, 1);
        let mut timer_flags_same_tick = 0usize;
        for _ in 0..25 {
            bt += 2;
            let v = engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, bt, 2);
            timer_flags_same_tick += v.iter().filter(|x| x.check == CheckType::Timer).count();
        }
        assert_eq!(timer_flags_same_tick, 1, "Timer must emit at most 1 violation per server tick");
    }

    #[test]
    fn jump_v_mid_jump_potion_expiry_step_jump_and_1_9_apex_fly_zero_fp() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE_SLAB, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Jump V (amplifier 4 -> level 5) potion expires mid-jump: cleanly decelerating parabola
        //    with dy > 0.43 (e.g. 0.82 -> 0.72 -> 0.63 -> ...) must NOT flag Fly or Step!
        let jumper = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.apply_potion_effect(jumper, 8, 4, 20); // Jump V
        let mut y = 64.0;
        let mut vy = 0.42 + 5.0 * 0.10; // 0.92
        for tick in 1..=22u64 {
            y += vy;
            let on_g = y <= 64.0;
            if on_g {
                y = 64.0;
            }
            let v = engine.check_movement(jumper, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, on_g), &world, tick * 50, tick);
            assert!(v.is_empty(), "Jump V mid-jump expiry tick {tick} (vy={vy:.3}) false-flagged Fly/Step: {:?}", v);
            if tick == 1 {
                // Immediately strip jump boost right after takeoff so ticks 2..22 run with jump_amplifier=0!
                let entry = engine.players.get(&jumper).unwrap();
                let mut d = entry.lock();
                d.jump_amplifier = 0;
                d.jump_ticks = 0;
            }
            if on_g {
                break;
            }
            vy = (vy - 0.08) * 0.98;
        }

        // 2. Single-tick step-jump (dy=0.55 <= 0.60) off adjacent slab at (0, 64, 1) must NOT flag Fly
        let stepper = setup_player(&engine, Location::new(0.5, 64.0, 0.85, 0.0, 0.0, true));
        let v_sj = engine.check_movement(stepper, "world", Location::new(0.5, 64.55, 1.35, 0.0, 0.0, false), &world, 50, 1);
        assert!(v_sj.is_empty(), "step-jump off adjacent slab false-flagged Fly: {:?}", v_sj);

        // 3. 1.9+ (protocol 107) two-tick apex match with move_elapsed_ms=75ms must NOT flag Fly
        let apex19 = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(apex19, 107);
        let mut ay = 64.0;
        let mut avy = 0.42;
        let mut t = 0u64;
        for tick in 1..=5u64 {
            ay += avy;
            t += 50;
            assert!(engine.check_movement(apex19, "world", Location::new(10.5, ay, 0.5, 0.0, 0.0, false), &world, t, tick).is_empty());
            avy = (avy - 0.08) * 0.98;
        }
        let s1 = (avy - 0.08) * 0.98;
        let s2 = (s1 - 0.08) * 0.98;
        ay += s1 + s2;
        t += 75;
        let v_apex19 = engine.check_movement(apex19, "world", Location::new(10.5, ay, 0.5, 0.0, 0.0, false), &world, t, 7);
        assert!(v_apex19.is_empty(), "1.9+ two-tick apex match at 75ms false-flagged Fly: {:?}", v_apex19);
    }

    #[test]
    fn anticheat_disabled_has_pending_teleport_false_and_partial_block_ground_support() {
        use crate::blocks::block_collision_top_y_for_protocol;

        // 1. Anticheat disabled: on_player_teleport must NOT set pending_teleport and
        //    has_pending_teleport must return false (fixes 1.8.9 teleport movement freeze)
        let disabled_cfg = AnticheatConfig {
            enabled: false,
            ..Default::default()
        };
        let disabled_engine = AnticheatEngine::new(disabled_cfg);
        let p = Uuid::new_v4();
        let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
        disabled_engine.on_player_join(p, "DisabledTester", "world", start, GameMode::Survival);
        disabled_engine.on_player_teleport(p, "world", Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true));
        assert!(
            !disabled_engine.has_pending_teleport(p),
            "anticheat-disabled engine must never leave pending_teleport active"
        );
        {
            let entry = disabled_engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert!(d.pending_teleport.is_none());
            assert_eq!(d.pending_teleport_ticks, 0);
        }

        // 2. Exact partial-block heights: Skull, Flower Pot, Brewing Stand, Cauldron, Hopper, 1.9+ Lily Pad
        assert_eq!(block_collision_top_y(BlockState::new(block::SKULL, 1)), Some(0.5));
        assert_eq!(block_collision_top_y(BlockState::new(block::FLOWER_POT, 0)), Some(0.375));
        assert_eq!(block_collision_top_y(BlockState::new(block::BREWING_STAND, 0)), Some(0.875));
        assert_eq!(block_collision_top_y(BlockState::new(block::CAULDRON, 0)), Some(1.0));
        assert_eq!(block_collision_top_y(BlockState::new(block::HOPPER, 0)), Some(1.0));
        assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::WATERLILY, 0), 47), Some(0.015625));
        assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::WATERLILY, 0), 107), Some(0.09375));

        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::SKULL, 1));
        blocks.insert(BlockPos::new(2, 64, 0), BlockState::new(block::FLOWER_POT, 0));
        blocks.insert(BlockPos::new(4, 64, 0), BlockState::new(block::CAULDRON, 0));
        blocks.insert(BlockPos::new(6, 64, 0), BlockState::new(block::HOPPER, 0));
        blocks.insert(BlockPos::new(8, 64, 0), BlockState::new(block::BREWING_STAND, 0));
        blocks.insert(BlockPos::new(10, 63, 0), BlockState::new(block::WATER, 0));
        blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::WATERLILY, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Standing on Skull (64.5), Flower Pot (64.375), inside Cauldron (64.3125),
        // inside Hopper (64.625), Brewing Stand base (64.125) & rod (64.875), and 1.9+ Lily Pad (64.09375)
        for (idx, &(x, y, proto)) in [
            (0.5_f64, 64.5_f64, 47_i32),
            (2.5, 64.375, 47),
            (4.5, 64.3125, 47),
            (4.5, 65.0, 47),
            (6.5, 64.625, 47),
            (8.5, 64.125, 47),
            (8.5, 64.875, 47),
            (10.5, 64.09375, 769),
        ]
        .iter()
        .enumerate()
        {
            let walker = setup_player(&engine, Location::new(x, y, 0.5, 0.0, 0.0, true));
            engine.set_player_protocol(walker, proto);
            for tick in 1..=6u64 {
                let v = engine.check_movement(
                    walker,
                    "world",
                    Location::new(x + if tick % 2 == 0 { 0.02 } else { -0.02 }, y, 0.5, 0.0, 0.0, true),
                    &world,
                    tick * 50,
                    tick,
                );
                assert!(
                    v.is_empty(),
                    "partial block case {idx} (x={x}, y={y}, proto={proto}) false-flagged: {:?}",
                    v
                );
            }
        }

        // Partial-block teleport confirmation (Y snapped by 0.5 onto Skull while |dx|,|dz| < 0.15)
        let tp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_teleport(tp_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.has_pending_teleport(tp_p));
        let v_tp = engine.check_movement(tp_p, "world", Location::new(0.55, 64.5, 0.52, 0.0, 0.0, true), &world, 50, 1);
        assert!(v_tp.is_empty());
        assert!(
            !engine.has_pending_teleport(tp_p),
            "teleport confirmation over partial block with |dy|=0.5 <= 0.6 must confirm cleanly"
        );
    }

    #[test]
    fn same_tick_ordering_pillar_peek_bedfucker_scaffold_telly_and_p1_safety() {
        let mut blocks = StdMap::new();
        // Wool pillar at (1, 64..=65, 1) for KillAura pillar-peek test
        blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(1, 65, 1), BlockState::new(block::WOOL, 0));
        // Bed at (10, 64, 10) enclosed by wool so we can test recent-place & adjacent-cancel-dig START grace
        let bed = BlockPos::new(10, 64, 10);
        blocks.insert(bed, BlockState::new(block::BED, 0));
        let front_wool = BlockPos::new(10, 64, 9);
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    blocks.insert(BlockPos::new(10 + dx, 64 + dy, 10 + dz), BlockState::new(block::WOOL, 0));
                }
            }
        }
        // Bridge block at (20, 63, 0) for Telly bridge post-look confirmation
        blocks.insert(BlockPos::new(20, 63, 0), BlockState::new(block::WOOL, 0));
        // Settled flowing water (id=9, meta=3) at (30..=35, 63, 0)
        for x in 30..=35 {
            blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 3));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. KillAura Wall Occlusion: strafing out around wool pillar (1, 64..=65, 1) using pred_loc
        //    From (1.95, 64, 0.5) moving +X at 0.30 -> pred_loc=(2.25, 64, 0.5) peeks cleanly past x=2.0
        //    to victim at (1.6, 64, 2.8) (whose +X corner is 1.96, blocked from location but clear from pred_loc)!
        let peeker = setup_player(&engine, Location::new(1.65, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine
            .check_movement(peeker, "world", Location::new(1.95, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1)
            .is_empty());
        let v_peek = engine.check_attack(
            peeker,
            None,
            EntityId(101),
            Location::new(1.6, 64.0, 2.8, 0.0, 0.0, true),
            &world,
            55,
            1,
        );
        assert!(
            v_peek.iter().all(|v| v.check != CheckType::KillAura),
            "pillar peek via pred_loc false-flagged KillAura: {:?}",
            v_peek
        );

        // 2. BedFucker START exemption for recently placed wool over peephole AND adjacent cancelled dig
        let raider = setup_player(&engine, Location::new(10.5, 64.0, 8.2, 0.0, 25.0, true));
        engine.on_player_ping(raider, 80);
        // Case A: defender just placed front_wool & above it
        engine.record_recent_block_places("world", &[front_wool, BlockPos::new(10, 65, 9)]);
        let v_bed_recent = engine.check_dig(raider, "world", bed, dig_status::START, 2, &world, 100, 2);
        assert!(
            v_bed_recent.is_empty(),
            "BedFucker START false-flagged through recently placed wool: {:?}",
            v_bed_recent
        );
        // Case B: after recent-place expires (>330ms), cancelling a genuinely started dig on
        // adjacent front_wool suppresses BedFucker START (while forged CANCEL without START does not)
        let _ = engine.check_dig(raider, "world", front_wool, dig_status::START, 2, &world, 950, 19);
        let _ = engine.check_dig(raider, "world", front_wool, dig_status::CANCEL, 2, &world, 1000, 20);
        let v_bed_cancel = engine.check_dig(raider, "world", bed, dig_status::START, 2, &world, 1050, 21);
        assert!(
            v_bed_cancel.is_empty(),
            "BedFucker START false-flagged after adjacent cancelled dig: {:?}",
            v_bed_cancel
        );

        // 3. Scaffold Telly bridge 1-tick post-look confirmation (Action before Move/Look): ZERO FP!
        let telly = setup_player(&engine, Location::new(20.5, 64.0, 0.7, 0.0, 0.0, true));
        assert!(engine
            .check_movement(telly, "world", Location::new(20.5, 64.0, 0.9, 0.0, 0.0, true), &world, 50, 1)
            .is_empty());
        // Action arrives BEFORE Look (still yaw=0, pitch=0)
        let v_t1 = engine.check_block_place(telly, "world", BlockPos::new(20, 63, 1), Direction::South.to_u8(), &world, 95);
        assert!(v_t1.is_empty(), "Telly bridge 1st flick should buffer/confirm cleanly: {:?}", v_t1);
        // Move/Look arrives 10ms later facing the placed block (yaw=180, pitch=72) -> refunds buffer!
        assert!(engine
            .check_movement(telly, "world", Location::new(20.5, 64.0, 1.05, 180.0, 72.0, true), &world, 105, 2)
            .is_empty());
        assert_eq!(engine.players.get(&telly).unwrap().lock().scaffold_angle_buffer, 0.0);

        // Repeated backward Scaffold WITHOUT post-look confirmation MUST still flag!
        let scaf = setup_player(&engine, Location::new(20.5, 64.0, 0.9, 0.0, 0.0, true));
        assert!(engine
            .check_movement(scaf, "world", Location::new(20.5, 64.0, 1.0, 0.0, 0.0, true), &world, 50, 1)
            .is_empty());
        let _ = engine.check_block_place(scaf, "world", BlockPos::new(20, 63, 1), Direction::South.to_u8(), &world, 100);
        // Next Move/Look still faces forward (yaw=0, pitch=0) -> buffer NOT refunded!
        let _ = engine.check_movement(scaf, "world", Location::new(20.5, 64.0, 1.1, 0.0, 0.0, true), &world, 150, 3);
        let v_scaf2 = engine.check_block_place(scaf, "world", BlockPos::new(20, 63, 1), Direction::South.to_u8(), &world, 200);
        assert!(
            v_scaf2.iter().any(|v| v.check == CheckType::Scaffold),
            "repeated backward Scaffold without post-look confirmation must still flag"
        );

        // 4. P1 fixes: recent_cancelled_place VecDeque(cap 6), 1.8.9 min setback grace=6,
        //    revert_cancelled_setback preserves kinematics + grants 2 movement_exempt_ticks
        let p1 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        for i in 0..8 {
            engine.on_cancelled_block_place(p1, BlockPos::new(i, 64, 0), 1000 + i as u64);
        }
        assert_eq!(engine.players.get(&p1).unwrap().lock().recent_cancelled_place.len(), 6);

        engine.on_player_ping(p1, 20);
        engine.set_player_protocol(p1, 47);
        engine.on_player_setback(p1, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.players.get(&p1).unwrap().lock().pending_teleport_ticks >= 6);

        {
            let entry = engine.players.get(&p1).unwrap();
            let mut d = entry.lock();
            d.movement_exempt_ticks = 0;
            d.velocity = (0.25, 0.12, -0.10);
            d.predicted_vy = 0.12;
            d.prev_horiz_speed = 0.27;
        }
        engine.revert_cancelled_setback(p1, Location::new(1.0, 64.0, 0.5, 0.0, 0.0, true));
        {
            let entry = engine.players.get(&p1).unwrap();
            let d = entry.lock();
            assert_eq!(d.velocity, (0.25, 0.12, -0.10));
            assert!((d.predicted_vy - 0.12).abs() < 1e-9);
            assert!((d.prev_horiz_speed - 0.27).abs() < 1e-9);
            assert!(d.movement_exempt_ticks >= 2);
        }

        // Settled flowing water (id=9, meta=3) allows flowing-water boost without Speed FP
        let fw = setup_player(&engine, Location::new(30.5, 63.5, 0.5, 0.0, 0.0, false));
        let v_fw1 = engine.check_movement(fw, "world", Location::new(30.90, 63.5, 0.5, 0.0, 0.0, false), &world, 50, 1);
        let v_fw2 = engine.check_movement(fw, "world", Location::new(31.32, 63.5, 0.5, 0.0, 0.0, false), &world, 100, 2);
        assert!(
            v_fw1.is_empty() && v_fw2.is_empty(),
            "settled flowing water (id=9, meta=3) false-flagged Speed: {:?} {:?}",
            v_fw1,
            v_fw2
        );
    }

    #[test]
    fn killaura_close_range_flick_buffer_clean_vl_decay_and_void_setback_safety() {
        let mut blocks = StdMap::new();
        let bed = BlockPos::new(0, 64, 2);
        let wool = BlockPos::new(1, 64, 2);
        blocks.insert(bed, BlockState::new(block::BED, 0));
        blocks.insert(wool, BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Close-range (<1.8 blocks) KillAura FOV 1-hit flick tolerance vs persistent KillAura
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        // 1st close-range flick (dist=1.4 < 1.8, behind attacker): buffered, NO flag!
        let v1 = engine.check_attack(p, None, EntityId(10), Location::new(0.5, 64.0, -0.9, 0.0, 0.0, true), &world, 100, 2);
        assert!(v1.iter().all(|v| v.check != CheckType::KillAura), "single close-range flick should buffer: {:?}", v1);
        // 2nd consecutive close-range off-FOV hit: MUST flag KillAura!
        let v2 = engine.check_attack(p, None, EntityId(10), Location::new(0.5, 64.0, -0.9, 0.0, 0.0, true), &world, 200, 4);
        assert!(v2.iter().any(|v| v.check == CheckType::KillAura), "persistent close-range KillAura must flag");

        // 2. Clean-action -0.20 VL decay for Reach, KillAura, FastBreak, and BedFucker
        // Prime Reach VL via blatant 5.0-block hit (+2.0)
        let v_r = engine.check_attack(p, None, EntityId(11), Location::new(0.5, 64.0, 6.0, 0.0, 0.0, true), &world, 300, 6);
        assert!(v_r.iter().any(|v| v.check == CheckType::Reach));
        let r_before = *engine.get_violations(p).get(&CheckType::Reach).unwrap();
        let ka_before = *engine.get_violations(p).get(&CheckType::KillAura).unwrap();
        // Clean front melee hit decays BOTH Reach and KillAura by 0.20!
        let v_clean_hit = engine.check_attack(p, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 400, 8);
        assert!(v_clean_hit.is_empty());
        let r_after = *engine.get_violations(p).get(&CheckType::Reach).unwrap();
        let ka_after = *engine.get_violations(p).get(&CheckType::KillAura).unwrap();
        assert!((r_before - r_after - 0.20).abs() < 1e-6);
        assert!((ka_before - ka_after - 0.20).abs() < 1e-6);

        // Prime BedFucker & FastBreak VLs, then verify clean bed START + clean wool break decay by 0.20
        let _ = engine.check_dig(p, "world", BlockPos::new(0, 64, 20), dig_status::START, 2, &world, 500, 10);
        // Force BedFucker VL directly via remote dig on real bed
        let remote = setup_player(&engine, Location::new(0.5, 64.0, 20.0, 0.0, 0.0, true));
        let v_bf = engine.check_dig(remote, "world", bed, dig_status::START, 2, &world, 500, 10);
        assert!(v_bf.iter().any(|v| v.check == CheckType::BedFucker));
        let bf_before = *engine.get_violations(remote).get(&CheckType::BedFucker).unwrap();
        // Teleport close to exposed bed (clear teleport) and cleanly START digging bed -> decays BedFucker VL by 0.20
        {
            let entry = engine.players.get(&remote).unwrap();
            let mut d = entry.lock();
            d.location = Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true);
            d.prev_location = Some(d.location);
        }
        assert!(engine.check_dig(remote, "world", bed, dig_status::START, 2, &world, 600, 12).is_empty());
        let bf_after = *engine.get_violations(remote).get(&CheckType::BedFucker).unwrap();
        assert!((bf_before - bf_after - 0.20).abs() < 1e-6);

        // Prime FastBreak VL via FINISH without START (2-hit buffer), then clean wool break decays by 0.20
        assert!(engine
            .check_dig(remote, "world", wool, dig_status::FINISH, 2, &world, 700, 14)
            .is_empty());
        let v_fb = engine.check_dig(remote, "world", wool, dig_status::FINISH, 2, &world, 750, 15);
        assert!(v_fb.iter().any(|v| v.check == CheckType::FastBreak));
        let fb_before = *engine.get_violations(remote).get(&CheckType::FastBreak).unwrap();
        assert!(engine.check_dig_with_tool(remote, "world", wool, dig_status::START, 2, Some(359), 5, &world, 800, 16).is_empty());
        assert!(engine.check_dig_with_tool(remote, "world", wool, dig_status::FINISH, 2, Some(359), 5, &world, 800, 16).is_empty());
        let fb_after = *engine.get_violations(remote).get(&CheckType::FastBreak).unwrap();
        assert!((fb_before - fb_after - 0.20).abs() < 1e-6);

        // 3. Safe setback lift ONLY runs when last_safe_ground is encased in a full cube (NOT over void!)
        let mut cfg = AnticheatConfig::default();
        cfg.checks.get_mut("speed").unwrap().setback_vl = 1.0;
        let sb_engine = AnticheatEngine::new(cfg);
        let void_world = ClosureBlockLookup(|_w: &str, _pos: BlockPos| BlockState::AIR);
        let void_p = setup_player(&sb_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false));
        let v_void_sb = sb_engine.check_movement(
            void_p,
            "world",
            Location::new(8.5, 64.0, 0.5, 0.0, 0.0, false),
            &void_world,
            50,
            1,
        );
        let sb_loc = v_void_sb.iter().find_map(|v| v.setback_to).expect("setback expected");
        assert!(
            (sb_loc.y - 64.0).abs() < 1e-6,
            "non-encased void setback must NOT lift upward +1..+4, got {:?}",
            sb_loc
        );
    }

    #[test]
    fn c1_pending_teleport_still_enforces_non_position_checks() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::BEDROCK, 0));
        blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::OBSIDIAN, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_teleport(p, "world", Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true));
        assert!(engine.has_pending_teleport(p));

        // 1. AutoClicker (> 26 CPS) MUST still flag during pending_teleport!
        let mut ac_flagged = false;
        for i in 1..=30u64 {
            let v = engine.check_attack(
                p,
                None,
                EntityId(10),
                Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
                &world,
                1000 + i * 20,
                i,
            );
            // Position-dependent Reach/FOV must NOT flag during pending_teleport
            assert!(v.iter().all(|x| x.check != CheckType::Reach));
            if v.iter().any(|x| x.check == CheckType::AutoClicker) {
                ac_flagged = true;
            }
        }
        assert!(ac_flagged, "AutoClicker must still flag during pending_teleport");

        // 2. KillAura MultiAura MUST still flag during pending_teleport!
        let p_ma = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_teleport(p_ma, "world", Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true));
        let mut ma_flagged = false;
        for round in 0..3u64 {
            let base_t = 2000 + round * 60;
            let tick = 40 + round;
            let _ = engine.check_attack(p_ma, None, EntityId(1), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t, tick);
            let v_ma = engine.check_attack(p_ma, None, EntityId(2), Location::new(3.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t + 10, tick);
            if v_ma.iter().any(|x| x.check == CheckType::KillAura) {
                ma_flagged = true;
            }
        }
        assert!(
            ma_flagged,
            "MultiAura must still flag during pending_teleport"
        );

        // 3. FastBreak (unbreakable Bedrock + no-START Obsidian) MUST still flag during pending_teleport!
        let v_bed = engine.check_dig(p_ma, "world", BlockPos::new(0, 64, 1), dig_status::FINISH, 2, &world, 2180, 43);
        assert!(
            v_bed.iter().any(|x| x.check == CheckType::FastBreak),
            "FastBreak unbreakable must still flag during pending_teleport"
        );
        assert!(engine
            .check_dig(p_ma, "world", BlockPos::new(1, 64, 1), dig_status::FINISH, 2, &world, 2230, 44)
            .iter()
            .all(|x| x.check != CheckType::FastBreak));
        let v_obs = engine.check_dig(p_ma, "world", BlockPos::new(1, 64, 1), dig_status::FINISH, 2, &world, 2280, 45);
        assert!(
            v_obs.iter().any(|x| x.check == CheckType::FastBreak),
            "FastBreak no-START must still flag during pending_teleport"
        );

        // 4. Scaffold AirPlace MUST still flag during pending_teleport!
        let v_air = engine.check_block_place(p_ma, "world", BlockPos::new(0, 80, 0), Direction::Up.to_u8(), &world, 2330);
        assert!(
            v_air.iter().any(|x| x.check == CheckType::Scaffold),
            "Scaffold AirPlace must still flag during pending_teleport"
        );
    }

    #[test]
    fn c2_spoofed_keepalive_ping_cannot_bypass_checks_or_grace_windows() {
        let mut blocks = StdMap::new();
        let obs = BlockPos::new(0, 64, 1);
        let wall = BlockPos::new(5, 64, 0);
        let wall_hi = BlockPos::new(5, 65, 0);
        blocks.insert(obs, BlockState::new(block::OBSIDIAN, 0));
        blocks.insert(wall, BlockState::new(block::STONE, 0));
        blocks.insert(wall_hi, BlockState::new(block::STONE, 0));
        for x in 10..=15 {
            blocks.insert(BlockPos::new(x, 64, 1), BlockState::new(block::STONE, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Spoofed 10,000ms KeepAlive ping MUST NOT disable Velocity (catches blatant 0% AntiKB <= 22 ticks)
        let akb = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(akb, 10_000);
        engine.register_knockback(akb, 1.0, 0.42, 0.0);
        let mut vel_flagged = false;
        for tick in 1..=24u64 {
            let v = engine.check_movement(akb, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
            if v.iter().any(|x| x.check == CheckType::Velocity) {
                vel_flagged = true;
            }
        }
        assert!(vel_flagged, "10s spoofed KeepAlive must not disable Velocity 0% AntiKB detection");

        // 2. Spoofed 10,000ms ping MUST cap apply_potion_effect Miner Fatigue debuff delay to <= 700ms
        let fat = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        engine.on_player_ping(fat, 10_000);
        assert!(engine.check_movement(fat, "world", Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true), &world, 1000, 20).is_empty());
        engine.apply_potion_effect(fat, 4, 0, 200);
        {
            let ready_ms = engine.players.get(&fat).unwrap().lock().mining_fatigue_active_after_ms;
            assert!(
                ready_ms <= 1000 + 700,
                "debuff_ready_ms must cap spoofed ping to 600ms (+100ms), got {ready_ms}"
            );
        }

        // 3. Spoofed 10,000ms ping MUST cap cancelled ghost-block & Phase recent-world-place windows
        let ghost = setup_player(&engine, Location::new(4.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(ghost, 10_000);
        engine.on_cancelled_block_place(ghost, BlockPos::new(4, 64, 0), 1000);
        {
            let entry = engine.players.get(&ghost).unwrap();
            let d = entry.lock();
            assert!(!is_on_recent_cancelled_place(&Location::new(4.5, 65.0, 0.5, 0.0, 0.0, true), &d, 2000));
        }
        engine.record_recent_block_places_at("world", &[wall, wall_hi], 1000);
        // At t=2500 (1500ms > capped 600+300=900ms), phasing into wall MUST flag!
        let v_phase = engine.check_movement(ghost, "world", Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true), &world, 2500, 50);
        assert!(
            v_phase.iter().any(|x| x.check == CheckType::Phase),
            "10s spoofed ping must not grant 10s Phase immunity"
        );

        // 4. FastBreak: dummy Player packet spam (200 moves in 2ms) breaking Obsidian in 2ms MUST flag & cancel!
        let fb = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
        assert!(engine.check_dig_with_tool(fb, "world", obs, dig_status::START, 2, Some(278), 5, &world, 5000, 100).is_empty());
        for i in 1..=200u64 {
            let _ = engine.check_movement_with_pos_flag(
                fb,
                "world",
                Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true),
                &world,
                5000 + (i / 100),
                100,
                false,
            );
        }
        let v_obs_spam = engine.check_dig_with_tool(fb, "world", obs, dig_status::FINISH, 2, Some(278), 5, &world, 5002, 100);
        assert!(
            v_obs_spam.iter().any(|x| x.check == CheckType::FastBreak && x.cancelled),
            "2ms Obsidian break via dummy Player packet spam must flag & cancel FastBreak"
        );

        // 5. FastBreak wall-time Nuker burst cap: 4 non-instant stone blocks in 5ms alternating [Player, START, FINISH]
        let nuker = setup_player(&engine, Location::new(12.5, 64.0, 0.0, 0.0, 0.0, true));
        let mut nuker_flagged = false;
        for (idx, x) in (10..=13).enumerate() {
            let ts = 6000 + idx as u64;
            let _ = engine.check_movement_with_pos_flag(nuker, "world", Location::new(12.5, 64.0, 0.0, 0.0, 0.0, true), &world, ts, 120, false);
            let pos = BlockPos::new(x, 64, 1);
            let _ = engine.check_dig_with_tool(nuker, "world", pos, dig_status::START, 2, Some(278), 5, &world, ts, 120);
            let v = engine.check_dig_with_tool(nuker, "world", pos, dig_status::FINISH, 2, Some(278), 5, &world, ts + 1, 120);
            if v.iter().any(|e| e.check == CheckType::FastBreak) {
                nuker_flagged = true;
            }
        }
        assert!(nuker_flagged, "4 non-instant stone breaks in 5ms via [Player, Dig] must flag wall-time Nuker");

        // 6. AutoClicker hard wall-time CPS cap: alternating [Player, Attack] at 50 CPS MUST flag!
        let ac_spam = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut ac_wall_flagged = false;
        for i in 1..=32u64 {
            let ts = 8000 + i * 18; // ~55 CPS
            let _ = engine.check_movement_with_pos_flag(ac_spam, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, ts, i, false);
            let v = engine.check_attack(ac_spam, None, EntityId(55), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, ts + 1, i);
            if v.iter().any(|x| x.check == CheckType::AutoClicker) {
                ac_wall_flagged = true;
            }
        }
        assert!(ac_wall_flagged, "alternating [Player, Attack] at 55 CPS must flag hard wall_cps cap");
    }

    #[test]
    fn c3_non_bed_block_break_reach_survival_and_creative() {
        let mut blocks = StdMap::new();
        let near_stone = BlockPos::new(0, 64, 4);
        let far_stone = BlockPos::new(0, 64, 10);
        let creative_near = BlockPos::new(0, 64, 6);
        let creative_far = BlockPos::new(0, 64, 12);
        for pos in [near_stone, far_stone, creative_near, creative_far] {
            blocks.insert(pos, BlockState::new(block::STONE, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Survival: legitimate 4-block dig passes cleanly
        let surv = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_dig_with_tool(surv, "world", near_stone, dig_status::START, 2, Some(278), 0, &world, 1000, 20).is_empty());
        assert!(engine.check_dig_with_tool(surv, "world", near_stone, dig_status::FINISH, 2, Some(278), 0, &world, 1500, 30).is_empty());

        // Survival: remote Stone dig beyond 6.2 blocks MUST flag FastBreak & cancel on BOTH START and FINISH!
        let v_start = engine.check_dig_with_tool(surv, "world", far_stone, dig_status::START, 2, Some(278), 0, &world, 2000, 40);
        assert!(
            v_start.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled),
            "remote Survival dig START must flag & cancel FastBreak: {:?}",
            v_start
        );
        let v_fin = engine.check_dig_with_tool(surv, "world", far_stone, dig_status::FINISH, 2, Some(278), 0, &world, 2500, 50);
        assert!(
            v_fin.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled),
            "remote Survival dig FINISH must flag & cancel FastBreak: {:?}",
            v_fin
        );

        // Creative: 5.5-block dig passes, > 7.5-block dig flags & cancels FastBreak
        let cre = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_gamemode_change(cre, GameMode::Creative);
        for tick in 10..=20 {
            engine.tick_decay(tick);
        }
        assert!(engine.check_dig(cre, "world", creative_near, dig_status::START, 2, &world, 3000, 60).is_empty());
        let v_cre_far = engine.check_dig(cre, "world", creative_far, dig_status::START, 2, &world, 3100, 62);
        assert!(
            v_cre_far.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled),
            "remote Creative dig >7.5 blocks must flag & cancel FastBreak: {:?}",
            v_cre_far
        );
    }

    #[test]
    fn c4_h11_decaying_kb_envelope_and_additive_explosion_knockback() {
        let mut blocks = StdMap::new();
        for z in -1..=1 {
            for y in 64..=66 {
                blocks.insert(BlockPos::new(10, y, z), BlockState::new(block::STONE, 0));
            }
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. C4: Melee KB MUST NOT permit 50-block teleport or 50-block wall-phase tunneling!
        let tp_cheat = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(tp_cheat, 0.4, 0.36, 0.0);
        let v_tp = engine.check_movement(tp_cheat, "world", Location::new(55.5, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
        assert!(
            v_tp.iter().any(|x| x.check == CheckType::Phase),
            "50-block wall tunneling during KB must flag Phase: {:?}",
            v_tp
        );
        assert!(
            v_tp.iter().any(|x| x.check == CheckType::Speed),
            "50-block teleport during KB must flag Speed: {:?}",
            v_tp
        );

        // 2. C4: Melee KB MUST NOT permit +5.0 vertical Fly/Step or sustained mid-air hover!
        let fly_kb = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_knockback(fly_kb, 0.4, 0.36, 0.0);
        let v_step = engine.check_movement(fly_kb, "world", Location::new(0.9, 69.0, 0.5, 0.0, 0.0, false), &world, 50, 1);
        assert!(
            v_step.iter().any(|x| matches!(x.check, CheckType::Fly | CheckType::Step)),
            "+5.0 vertical jump during melee KB must flag Fly/Step: {:?}",
            v_step
        );

        // 3. H11: Falling into a fireball/TNT explosion (cur_vy=-0.7, blast vy=+0.9 -> net dy=+0.2)
        //    must NOT false-flag Velocity, Fly, Speed, or Step!
        let fb_fall = setup_player(&engine, Location::new(20.5, 72.0, 0.5, 0.0, 0.0, false));
        // Fall naturally until vy ~ -0.65
        let mut y = 72.0;
        let mut vy = 0.0;
        for tick in 1..=9u64 {
            vy = (vy - 0.08) * 0.98;
            y += vy;
            assert!(engine.check_movement(fb_fall, "world", Location::new(20.5, y, 0.5, 0.0, 0.0, false), &world, tick * 50, tick).is_empty());
        }
        // Explosion impulse adds (+0.9, +0.9, 0.0) onto falling velocity (0, vy ~ -0.65, 0)
        engine.register_explosion_knockback(fb_fall, 0.9, 0.9, 0.0, 4);
        let mut x = 20.5;
        let mut vx = 0.9;
        vy += 0.9; // net upward ~ +0.25 (much less than 0.9!)
        for tick in 10..=18u64 {
            x += vx;
            y += vy;
            let on_g = y <= 64.0;
            if on_g {
                y = 64.0;
                vx = 0.0;
                vy = 0.0;
            }
            let v = engine.check_movement(fb_fall, "world", Location::new(x, y, 0.5, 0.0, 0.0, on_g), &world, tick * 50, tick);
            assert!(v.is_empty(), "falling into explosion tick {tick} false-flagged: {:?}", v);
            if on_g {
                break;
            }
            vx *= 0.91;
            vy = (vy - 0.08) * 0.98;
        }

        // 4. H11: Standing still in explosion with 0% movement MUST still flag Velocity!
        let exp_akb = setup_player(&engine, Location::new(30.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.register_explosion_knockback(exp_akb, 1.2, 0.8, 0.0, 4);
        let mut exp_vel_flagged = false;
        for tick in 1..=14u64 {
            let v = engine.check_movement(exp_akb, "world", Location::new(30.5, 64.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
            if v.iter().any(|e| e.check == CheckType::Velocity) {
                exp_vel_flagged = true;
            }
        }
        assert!(exp_vel_flagged, "0% KB in register_explosion_knockback must still flag Velocity");
    }

    #[test]
    fn h1_slime_grace_strictly_decrements_blocks_infinite_fly_and_allows_legit_bounce() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::SLIME, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Cheater touches Slime once and attempts infinite upward fly (dy = +0.5/tick): MUST flag Fly!
        let flyer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut fly_flagged = false;
        for tick in 1..=14u64 {
            let v = engine.check_movement(
                flyer,
                "world",
                Location::new(0.5, 64.0 + (tick as f64) * 0.5, 0.5, 0.0, 0.0, false),
                &world,
                tick * 50,
                tick,
            );
            if v.iter().any(|x| x.check == CheckType::Fly) {
                fly_flagged = true;
            }
        }
        assert!(fly_flagged, "slime_grace_ticks must not self-refresh to permit infinite 3D Fly");

        // 2. Legitimate huge Slime bounce (vy = 2.0 following vanilla gravity): ZERO FP!
        let bouncer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut y = 64.0;
        let mut vy = 2.0;
        for tick in 1..=25u64 {
            y += vy;
            let on_g = y <= 64.0;
            if on_g {
                y = 64.0;
            }
            let v = engine.check_movement(bouncer, "world", Location::new(0.5, y, 0.5, 0.0, 0.0, on_g), &world, tick * 50, tick);
            assert!(v.is_empty(), "legit huge slime bounce tick {tick} false-flagged: {:?}", v);
            if on_g {
                break;
            }
            vy = (vy - 0.08) * 0.98;
        }
    }

    #[test]
    fn h2_phase_shallow_clip_walkthrough_blocked_while_escape_allowed() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(10, 65, 0), BlockState::new(block::STONE, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. 1-tick ShallowClip (9.5 -> 9.82, depth=0.06) then walking deeper into wall (9.82 -> 10.5)
        //    MUST IMMEDIATELY trigger DeepPhase & setback!
        let walker = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
        let v1 = engine.check_movement(walker, "world", Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
        assert!(v1.iter().all(|x| x.check != CheckType::Phase));
        // Staying stationary inside wall at 9.82 must NOT decay phase_buffer
        let _ = engine.check_movement(walker, "world", Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true), &world, 100, 2);
        assert!(
            engine.players.get(&walker).unwrap().lock().phase_buffer >= 1.0,
            "phase_buffer must not decay while to_hits is non-empty"
        );
        // Stepping deeper (9.82 -> 9.86) MUST flag Phase immediately!
        let v_deeper = engine.check_movement(walker, "world", Location::new(9.86, 64.0, 0.5, 0.0, 0.0, true), &world, 150, 3);
        assert!(
            v_deeper.iter().any(|x| x.check == CheckType::Phase && x.setback_to.is_some()),
            "increasing penetration depth after ShallowClip must immediately flag Phase: {:?}",
            v_deeper
        );

        // 2. Legitimately backing OUT of an already-overlapping block (strictly decreasing depth): ZERO FP!
        let stuck = setup_player(&engine, Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true));
        let v_out1 = engine.check_movement(stuck, "world", Location::new(9.78, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
        let v_out2 = engine.check_movement(stuck, "world", Location::new(9.50, 64.0, 0.5, 0.0, 0.0, true), &world, 100, 2);
        assert!(
            v_out1.iter().all(|x| x.check != CheckType::Phase)
                && v_out2.iter().all(|x| x.check != CheckType::Phase),
            "escaping outward from wall false-flagged Phase: {:?} {:?}",
            v_out1,
            v_out2
        );
    }

    #[test]
    fn h3_m8_scaffold_air_click_blocked_and_kb_post_move_allowed() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
        blocks.insert(BlockPos::new(0, 62, 1), BlockState::AIR);
        blocks.insert(BlockPos::new(0, 62, 2), BlockState::new(block::WATER, 0));
        blocks.insert(BlockPos::new(0, 63, 2), BlockState::AIR);
        blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::SNOW_LAYER, 1));
        let world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            *blocks.get(&pos).unwrap_or(&BlockState::AIR)
        });
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. H3: Full-speed forward Scaffold bypass — clicking Up face of AIR (0,62,1) to place
        //    (0,63,1) next to solid (0,63,0) MUST flag Scaffold AirPlace!
        let scaf = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 65.0, true));
        let v_air_click = engine.check_block_place(scaf, "world", BlockPos::new(0, 63, 1), Direction::Up.to_u8(), &world, 100);
        assert!(
            v_air_click.iter().any(|v| v.check == CheckType::Scaffold),
            "clicking AIR with adjacent neighbor must flag Scaffold AirPlace"
        );
        // Clicking liquid WATER at (0,62,2) must also flag Scaffold AirPlace
        let v_water_click = engine.check_block_place(scaf, "world", BlockPos::new(0, 63, 2), Direction::Up.to_u8(), &world, 150);
        assert!(v_water_click.iter().any(|v| v.check == CheckType::Scaffold));

        // Genuine replacing_in_place on SNOW_LAYER still passes cleanly
        let v_snow = engine.check_block_place_ext(scaf, "world", BlockPos::new(0, 64, 0), Direction::Up.to_u8(), true, &world, 200);
        assert!(v_snow.is_empty(), "replacing SNOW_LAYER in place false-flagged: {:?}", v_snow);

        // 2. M8: Active KB relaxes min_face_side for emergency KB-clutch placement
        let clutcher = setup_player(&engine, Location::new(0.5, 64.0, 0.15, 180.0, 60.0, true));
        engine.register_knockback(clutcher, 0.0, 0.36, 0.8);
        let v_clutch = engine.check_block_place(clutcher, "world", BlockPos::new(0, 63, 1), Direction::South.to_u8(), &world, 100);
        assert!(v_clutch.is_empty(), "KB-clutch placement false-flagged Scaffold: {:?}", v_clutch);

        // 3. M8: Action-before-Move borderline face_side (-0.65) confirmed & refunded on next movement within 75ms
        let edge_p = setup_player(&engine, Location::new(0.5, 64.0, 0.35, 180.0, 65.0, true));
        assert!(engine.check_movement(edge_p, "world", Location::new(0.5, 64.0, 0.35, 180.0, 65.0, true), &world, 50, 1).is_empty());
        // face_center z=1.0 -> face_side = 0.35 - 1.0 = -0.65 (< -0.55 but >= -1.40 -> buffered!)
        let v_edge = engine.check_block_place(edge_p, "world", BlockPos::new(0, 63, 1), Direction::South.to_u8(), &world, 95);
        assert!(v_edge.is_empty(), "borderline Action-before-Move face_side should buffer cleanly: {:?}", v_edge);
        // Move arrives 10ms later at z=0.90 (face_side = -0.10 >= -0.55) facing block -> refunds buffer!
        assert!(engine.check_movement(edge_p, "world", Location::new(0.5, 64.0, 0.90, 180.0, 72.0, true), &world, 105, 2).is_empty());
        assert_eq!(engine.players.get(&edge_p).unwrap().lock().scaffold_angle_buffer, 0.0);
    }

    #[test]
    fn h4_m7_m10_crawl_eyes_occluded_synthetic_eyes_and_proportional_aabb() {
        let mut blocks = StdMap::new();
        // 1-block crawl tunnel at x=0, y=64 (stone ceiling at y=65 over z=0..=2)
        for z in 0..=2 {
            blocks.insert(BlockPos::new(0, 65, z), BlockState::new(block::STONE, 0));
        }
        // Bed at (0, 64, 2) exposed at y=64 through the crawl tunnel
        let bed = BlockPos::new(0, 64, 2);
        blocks.insert(bed, BlockState::new(block::BED, 0));

        // 1-block-tall stone wall at x=10, y=64, z=1 (air at y=65..66) for M10 Silverfish vs Iron Golem test
        for x in 9..=11 {
            blocks.insert(BlockPos::new(x, 64, 1), BlockState::new(block::STONE, 0));
        }
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. M7: 1.14+ dry-land crawling under stone ceiling at y=65 can dig bed & hit target through y=64!
        let crawler = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(crawler, 769);
        assert!(
            engine.check_dig(crawler, "world", bed, dig_status::START, 2, &world, 100, 2).is_empty(),
            "1.14+ dry-land crawler digging exposed bed through 1-block tunnel must not false-flag BedFucker"
        );
        let v_crawl_hit = engine.check_attack(crawler, None, EntityId(10), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 150, 3);
        assert!(
            v_crawl_hit.iter().all(|v| v.check != CheckType::KillAura),
            "1.14+ dry-land crawler attacking through 1-block tunnel must not false-flag KillAura: {:?}",
            v_crawl_hit
        );

        // 2. M10: Proportional AABB wall-occlusion sampling:
        //    Short Silverfish (height 0.3, y=64.0..64.3) behind 1-block stone wall at z=1 MUST flag KillAura!
        let atk = setup_player(&engine, Location::new(10.5, 64.0, 0.2, 0.0, 25.0, true));
        let sf_aabb = Aabb::new(10.3, 64.0, 2.0, 10.7, 64.3, 2.4);
        let _ = engine.check_attack_with_aabb(
            atk,
            None,
            EntityId(20),
            Location::new(10.5, 64.0, 2.2, 0.0, 0.0, true),
            Some(sf_aabb),
            &world,
            200,
            4,
        );
        let v_sf = engine.check_attack_with_aabb(
            atk,
            None,
            EntityId(20),
            Location::new(10.5, 64.0, 2.2, 0.0, 0.0, true),
            Some(sf_aabb),
            &world,
            250,
            5,
        );
        assert!(
            v_sf.iter().any(|v| v.check == CheckType::KillAura),
            "attacking short Silverfish completely hidden behind 1-block wall must flag KillAura: {:?}",
            v_sf
        );

        // Tall Iron Golem (height 2.7, y=64.0..66.7) behind same 1-block wall: upper torso visible -> ZERO FP!
        let golem_aabb = Aabb::new(9.8, 64.0, 2.0, 11.2, 66.7, 3.4);
        let v_golem = engine.check_attack_with_aabb(
            atk,
            None,
            EntityId(21),
            Location::new(10.5, 64.0, 2.7, 0.0, 0.0, true),
            Some(golem_aabb),
            &world,
            300,
            6,
        );
        assert!(
            v_golem.iter().all(|v| v.check != CheckType::KillAura),
            "attacking visible upper body of Iron Golem above 1-block wall must not FP: {:?}",
            v_golem
        );
    }

    #[test]
    fn h5_nofall_hover_zero_dy_and_hard_landing_noground() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // 1. Mid-air hover with dy = 0.0 and on_ground = true MUST flag NoFall!
        let hover_nf = setup_player(&engine, Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false));
        let mut hover_nf_flagged = false;
        for tick in 1..=6u64 {
            let v = engine.check_movement(hover_nf, "world", Location::new(0.5, 75.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
            if v.iter().any(|x| x.check == CheckType::NoFall) {
                hover_nf_flagged = true;
            }
        }
        assert!(hover_nf_flagged, "dy == 0.0 mid-air on_ground=true must flag NoFall");

        // 2. Hard landing transition onto exact floor with on_ground = false (dy < -0.25 after air_ticks >= 3) MUST flag NoFall!
        let land_nf = setup_player(&engine, Location::new(5.5, 70.0, 0.5, 0.0, 0.0, false));
        let mut y = 70.0;
        let mut vy = 0.0;
        for tick in 1..=5u64 {
            vy = (vy - 0.08) * 0.98;
            y += vy;
            assert!(engine.check_movement(land_nf, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, false), &world, tick * 50, tick).is_empty());
        }
        // Spoof on_ground=false on exact landing at y=64.0 with dy < -0.25 (2-hit buffer)
        {
            engine.players.get(&land_nf).unwrap().lock().location.y = 64.55;
        }
        let v_land1 = engine.check_movement(land_nf, "world", Location::new(5.5, 64.0, 0.5, 0.0, 0.0, false), &world, 300, 6);
        assert!(v_land1.iter().all(|x| x.check != CheckType::NoFall));
        {
            let entry = engine.players.get(&land_nf).unwrap();
            let mut d = entry.lock();
            assert!(d.nofall_buffer >= 1.0);
            d.location.y = 64.55;
            d.air_ticks = 4;
            d.predicted_vy = -0.55;
        }
        let v_land = engine.check_movement(land_nf, "world", Location::new(5.5, 64.0, 0.5, 0.0, 0.0, false), &world, 350, 7);
        assert!(
            v_land.iter().any(|x| x.check == CheckType::NoFall),
            "landing onto exact ground with on_ground=false and dy=-0.55 must flag NoFall: {:?}",
            v_land
        );
    }

    #[test]
    fn h6_air_ice_ticks_bounded_blocks_infinite_ice_bhop() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::ICE, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // Jump off ice at z=0.5, land on stone, then try 1-tick bhop at 1.2 b/t: MUST flag Speed!
        let bhop = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut y = 64.0;
        let mut vy = 0.42;
        let mut z = 0.5;
        let mut tick = 0u64;
        // 1st jump off ice -> clean while airborne!
        for _ in 0..11 {
            tick += 1;
            y += vy;
            z += 0.85;
            if y <= 64.0 {
                y = 64.0;
            }
            let _ = engine.check_movement(bhop, "world", Location::new(0.5, y, z, 0.0, 0.0, y <= 64.0), &world, tick * 50, tick);
            vy = (vy - 0.08) * 0.98;
        }
        // Land on stone -> clears air_ice_ticks immediately!
        tick += 1;
        z += 0.5;
        let _ = engine.check_movement(bhop, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &world, tick * 50, tick);
        assert_eq!(engine.players.get(&bhop).unwrap().lock().air_ice_ticks, 0);

        // Immediately bhop off stone at 1.2 b/t -> MUST flag Speed!
        let mut speed_flagged = false;
        let mut y2 = 64.0;
        let mut vy2 = 0.42;
        for _ in 0..6 {
            tick += 1;
            y2 += vy2;
            z += 1.2;
            let v = engine.check_movement(bhop, "world", Location::new(0.5, y2, z, 0.0, 0.0, false), &world, tick * 50, tick);
            if v.iter().any(|x| x.check == CheckType::Speed) {
                speed_flagged = true;
            }
            vy2 = (vy2 - 0.08) * 0.98;
        }
        assert!(speed_flagged, "1-tick bhop off ice onto stone must NOT keep permanent 2.5x-4x ice speed");
    }

    #[test]
    fn h7_l3_m2_block_hardness_tool_classes_overflow_and_collision_heights() {
        use crate::blocks::{block_collision_top_y_for_protocol, is_climbable_at};

        // H7: Unbreakable blocks return -1.0
        for id in [
            block::PORTAL,
            block::WATER,
            block::FLOWING_WATER,
            block::LAVA,
            block::FLOWING_LAVA,
            block::PISTON_EXTENSION,
        ] {
            assert_eq!(block_hardness(id), -1.0, "block id {id} must be unbreakable (-1.0)");
            assert!(!is_vanilla_instant_break(id, 278, 5, Some(1), None, true, false));
        }

        // H7: Exact 0.0 instant-break blocks
        for id in [
            block::DOUBLE_PLANT,
            block::FLOWER_POT,
            block::FIRE,
            block::CARROTS,
            block::POTATOES,
            block::NETHER_WART,
            block::PUMPKIN_STEM,
            block::MELON_STEM,
            block::TRIPWIRE,
            block::TRIPWIRE_HOOK,
            block::UNPOWERED_REPEATER,
            block::POWERED_REPEATER,
            block::UNPOWERED_COMPARATOR,
            block::POWERED_COMPARATOR,
        ] {
            assert_eq!(block_hardness(id), 0.0, "block id {id} should have hardness 0.0");
            assert!(is_vanilla_instant_break(id, 0, 0, None, None, true, false));
        }

        // H7: Leaves (0.2, Shears 15.0 instant-break), Snow Layer (0.1, Stone+ Shovel instant-break), Vine (0.2)
        assert_eq!(block_hardness(block::LEAVES), 0.2);
        assert_eq!(block_hardness(block::LEAVES2), 0.2);
        assert!(is_vanilla_instant_break(block::LEAVES, 359, 0, None, None, true, false));
        assert!(is_vanilla_instant_break(block::LEAVES2, 359, 0, None, None, true, false));
        assert_eq!(block_hardness(block::SNOW_LAYER), 0.1);
        assert!(is_vanilla_instant_break(block::SNOW_LAYER, 273, 0, None, None, true, false));
        assert_eq!(block_hardness(block::VINE), 0.2);
        assert_eq!(expected_break_time_ms(block::VINE, Some(359), 0, 0, 0), 0);
        assert_eq!(block_hardness(block::REDSTONE_LAMP), 0.3);
        assert_eq!(block_hardness(block::DAYLIGHT_DETECTOR), 0.2);
        assert_eq!(block_hardness(block::COCOA), 0.2);
        assert_eq!(block_hardness(block::BROWN_MUSHROOM_BLOCK), 0.2);
        assert_eq!(block_hardness(block::CACTUS), 0.4);
        assert_eq!(block_hardness(block::CAKE), 0.5);
        assert_eq!(block_hardness(block::LEVER), 0.5);
        assert_eq!(block_hardness(block::RAIL), 0.7);
        // Pickaxe speeds up Rails & Dropper & Double Stone Slab2; Axe speeds up Signs & Jukebox
        assert!(expected_break_time_ms(block::RAIL, Some(278), 0, 0, 0) < expected_break_time_ms(block::RAIL, Some(0), 0, 0, 0));
        assert!(expected_break_time_ms(block::DROPPER, Some(278), 0, 0, 0) < expected_break_time_ms(block::DROPPER, Some(0), 0, 0, 0));
        assert!(expected_break_time_ms(block::DOUBLE_STONE_SLAB2, Some(278), 0, 0, 0) < expected_break_time_ms(block::DOUBLE_STONE_SLAB2, Some(0), 0, 0, 0));
        assert!(expected_break_time_ms(block::STANDING_SIGN, Some(279), 0, 0, 0) < expected_break_time_ms(block::STANDING_SIGN, Some(0), 0, 0, 0));
        assert!(expected_break_time_ms(block::JUKEBOX, Some(279), 0, 0, 0) < expected_break_time_ms(block::JUKEBOX, Some(0), 0, 0, 0));

        // L3: mining_fatigue_amplifier = 255 must NOT overflow u8!
        let fat_255 = expected_break_time_ms(block::STONE, None, 0, 0, 255);
        assert!(fat_255 >= 35 * 256);

        // M2: wall SKULL (0.75), floor SKULL (0.5), eyed END_PORTAL_FRAME ([0.8125, 1.0]), COCOA (0.75)
        for meta in 2..=5 {
            assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::SKULL, meta), 47), Some(0.75));
        }
        assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::SKULL, 1), 47), Some(0.5));
        assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::COCOA, 0), 47), Some(0.75));
        assert_eq!(
            block_collision_heights_for_protocol(BlockState::new(block::END_PORTAL_FRAME, 0x04), 47),
            [Some(0.8125), Some(1.0)]
        );
        assert_eq!(
            block_collision_heights_for_protocol(BlockState::new(block::END_PORTAL_FRAME, 0x00), 47),
            [Some(0.8125), None]
        );

        // M2: open trapdoor directly above a ladder is climbable on protocol >= 107, NOT on 47!
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::LADDER, 2));
        blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::TRAPDOOR, 0x04)); // open
        let world = map_world(blocks);
        assert!(is_climbable_at(&world, "world", BlockPos::new(0, 65, 0), 107));
        assert!(!is_climbable_at(&world, "world", BlockPos::new(0, 65, 0), 47));

        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let p109 = setup_player(&engine, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, false));
        engine.set_player_protocol(p109, 107);
        for i in 1..=5u64 {
            let v = engine.check_movement(p109, "world", Location::new(0.5, 65.0 + (i as f64) * 0.12, 0.5, 0.0, 0.0, false), &world, i * 50, i);
            assert!(v.is_empty(), "1.9+ climbing open trapdoor above ladder false-flagged: {:?}", v);
        }
    }

    #[test]
    fn h8_killaura_180_flick_post_look_and_recent_wall_place_grace() {
        let mut blocks = StdMap::new();
        let wall_lo = BlockPos::new(0, 64, 1);
        let wall_hi = BlockPos::new(0, 65, 1);
        blocks.insert(wall_lo, BlockState::new(block::WOOL, 0));
        blocks.insert(wall_hi, BlockState::new(block::WOOL, 0));
        let wall_world = map_world(blocks);
        let flat = flat_ground();
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Legitimate 180° PvP flick-hits (UseEntity arrives before Move/Look): 0 FP across 8 flicks!
        let flicker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 50, 1).is_empty());
        for i in 0..8u64 {
            let base_t = 1000 + i * 250;
            // Facing +Z (yaw=0), victim is behind at -Z (z=-1.6)
            assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, base_t, 20 + i * 5).is_empty());
            let v_atk = engine.check_attack(flicker, None, EntityId(10), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, base_t + 10, 20 + i * 5);
            assert!(v_atk.is_empty(), "180° flick-hit {i} false-flagged before Move/Look: {:?}", v_atk);
            // 15ms later, Move/Look arrives facing -Z (yaw=180) -> refunds killaura_fov_buffer!
            assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true), &flat, base_t + 25, 21 + i * 5).is_empty());
            assert_eq!(engine.players.get(&flicker).unwrap().lock().killaura_fov_buffer, 0.0);
        }

        // 2. Real KillAura backwards cheat (NEVER turns to face victim): flags & cancels on 2nd hit!
        let ka = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(ka, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 50, 1).is_empty());
        let _ = engine.check_attack(ka, None, EntityId(11), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, 100, 2);
        let v_ka2 = engine.check_attack(ka, None, EntityId(11), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, 250, 5);
        assert!(
            v_ka2.iter().any(|v| v.check == CheckType::KillAura && v.cancelled),
            "2nd unconfirmed backwards KillAura hit must flag & cancel: {:?}",
            v_ka2
        );

        // 3. Enemy Pop-Up Tower / wall-off placed right between attacker & victim: ZERO KillAura wall FP within grace!
        let pvp = setup_player(&engine, Location::new(0.5, 64.0, 0.2, 0.0, 0.0, true));
        engine.on_player_ping(pvp, 100);
        engine.record_recent_block_places_at("world", &[wall_lo, wall_hi], 1000);
        let v_wall_recent = engine.check_attack(pvp, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &wall_world, 1150, 23);
        assert!(
            v_wall_recent.iter().all(|v| v.check != CheckType::KillAura),
            "recently placed wall-off false-flagged KillAura wall occlusion: {:?}",
            v_wall_recent
        );
        // After grace expires (t=2500), wall occlusion MUST flag (2-hit buffer)!
        let _ = engine.check_attack(pvp, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &wall_world, 2500, 50);
        let v_wall_old = engine.check_attack(pvp, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &wall_world, 2550, 51);
        assert!(v_wall_old.iter().any(|v| v.check == CheckType::KillAura));
    }

    #[test]
    fn h9_timer_no_pause_double_dip_and_117_stationary_30ms_caught() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let world = flat_ground();

        // 1. Removing double-counted -= 50ms: 150ms pause must NOT drop timer_balance_ms below 0
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
        assert!(engine.check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1200, 5).is_empty());
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert!((d.timer_balance_ms - 0.0).abs() < 1e-6, "pause must not double-subtract 50ms from balance, got {}", d.timer_balance_ms);
            assert!((d.timer_pause_credit_ms - 150.0).abs() < 1e-6);
        }

        // 2. 1.17+ stationary 30ms Timer cheat (WITHOUT right-clicking) MUST flag Timer!
        for dt in [25u64, 30u64] {
            let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
            engine.set_player_protocol(cheater, 769);
            let mut flagged = false;
            let mut t = 1000u64;
            for i in 1..=35u64 {
                t += dt;
                let v = engine.check_movement(
                    cheater,
                    "world",
                    Location::new(0.5, 64.0, 0.5, (i % 5) as f32, 0.0, true),
                    &world,
                    t,
                    i,
                );
                if v.iter().any(|x| x.check == CheckType::Timer) {
                    flagged = true;
                }
            }
            assert!(flagged, "1.17+ stationary {dt}ms Timer cheat must be caught!");
        }

        // 3. 1.17+ single pre-UseItem mid-air duplicate PosRot followed by record_right_click: 0 Fly/Timer FP!
        let legit117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(legit117, 769);
        let mut y = 64.0;
        let mut vy = 0.42;
        let mut t = 1000u64;
        for tick in 1..=10u64 {
            t += 50;
            y += vy;
            let on_g = y <= 64.0;
            if on_g {
                y = 64.0;
            }
            assert!(engine.check_movement(legit117, "world", Location::new(0.5, y, 0.5, 0.0, 0.0, on_g), &world, t, tick).is_empty());
            if tick == 2 || tick == 7 {
                // Dup PosRot arrives BEFORE UseItem (record_right_click)!
                let v_dup = engine.check_movement(legit117, "world", Location::new(0.5, y, 0.5, 5.0, 10.0, on_g), &world, t + 8, tick);
                assert!(v_dup.is_empty(), "1.17+ pre-UseItem mid-air dup PosRot false-flagged at tick {tick}: {:?}", v_dup);
                engine.record_right_click(legit117);
            }
            vy = (vy - 0.08) * 0.98;
        }
    }

    #[test]
    fn h10_m1_m3_m4_m5_movement_physics_hardening() {
        let mut blocks = StdMap::new();
        // 1-block solid wall at (0, 64, 1) for H10 2-tick climb test
        blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE, 0));
        // Partial step surfaces for M1
        blocks.insert(BlockPos::new(10, 64, 1), BlockState::new(block::CARPET, 0));
        blocks.insert(BlockPos::new(12, 64, 1), BlockState::new(block::TRAPDOOR, 0));
        blocks.insert(BlockPos::new(14, 64, 1), BlockState::new(block::SNOW_LAYER, 2));
        blocks.insert(BlockPos::new(16, 64, 1), BlockState::new(block::CAKE, 0));
        blocks.insert(BlockPos::new(18, 64, 1), BlockState::new(block::FLOWER_POT, 0));
        blocks.insert(BlockPos::new(20, 64, 1), BlockState::new(block::DAYLIGHT_DETECTOR, 0));
        blocks.insert(BlockPos::new(22, 64, 1), BlockState::new(block::UNPOWERED_REPEATER, 0));
        // Water wall at x=30 for M3 inset test
        blocks.insert(BlockPos::new(30, 64, 0), BlockState::new(block::WATER, 0));
        // 2-block stone ceiling at x=40, y=66 for M4 flat-sprint test
        for z in 0..=8 {
            blocks.insert(BlockPos::new(40, 66, z), BlockState::new(block::STONE, 0));
        }
        // Non-ceiling blocks at y=66 for M4 exclusion test
        blocks.insert(BlockPos::new(50, 66, 0), BlockState::new(block::LADDER, 2));
        blocks.insert(BlockPos::new(52, 66, 0), BlockState::new(block::CARPET, 0));
        blocks.insert(BlockPos::new(54, 66, 0), BlockState::new(block::WATERLILY, 0));
        blocks.insert(BlockPos::new(56, 66, 0), BlockState::new(block::FLOWER_POT, 0));
        blocks.insert(BlockPos::new(58, 65, 0), BlockState::new(block::WOODEN_DOOR, 0x04)); // open lower half
        blocks.insert(BlockPos::new(58, 66, 0), BlockState::new(block::WOODEN_DOOR, 0x08)); // upper half
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. H10: 2-tick 1.0-block wall climb (+0.42 then +0.58 onto solid stone wall) MUST flag Fly!
        let climber = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(engine.check_movement(climber, "world", Location::new(0.5, 64.42, 0.75, 0.0, 0.0, false), &world, 50, 1).is_empty());
        let v_climb = engine.check_movement(climber, "world", Location::new(0.5, 65.0, 1.15, 0.0, 0.0, true), &world, 100, 2);
        assert!(
            v_climb.iter().any(|x| x.check == CheckType::Fly),
            "2-tick +0.42/+0.58 1-block wall climb must trigger Fly: {:?}",
            v_climb
        );

        // 2. M1: Step-jump (dy=0.55) off Carpet/Trapdoor/Snow/Cake/FlowerPot/DaylightDetector/Repeater: ZERO FP!
        for x in [10.5_f64, 12.5, 14.5, 16.5, 18.5, 20.5, 22.5] {
            let sj = setup_player(&engine, Location::new(x, 64.0, 0.85, 0.0, 0.0, true));
            let v_sj = engine.check_movement(sj, "world", Location::new(x, 64.55, 1.35, 0.0, 0.0, false), &world, 50, 1);
            assert!(v_sj.is_empty(), "step-jump at x={x} false-flagged Fly: {:?}", v_sj);
        }

        // 3. M3: Standing flush at x=29.70 beside water at x=30 must NOT register as inside water!
        assert!(!is_in_medium("world", &Location::new(29.70, 64.0, 0.5, 0.0, 0.0, true), &world, is_liquid));
        assert!(is_in_medium("world", &Location::new(29.75, 64.0, 0.5, 0.0, 0.0, true), &world, is_liquid));

        // 4. M4: Flat-ground speed cheat (0.55 b/t, dy=0) under 2-block stone ceiling MUST flag Speed!
        let flat_ceil = setup_player(&engine, Location::new(40.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut flat_ceil_flagged = false;
        for i in 1..=6u64 {
            let v = engine.check_movement(flat_ceil, "world", Location::new(40.5, 64.0, 0.5 + (i as f64) * 0.55, 0.0, 0.0, true), &world, i * 50, i);
            if v.iter().any(|x| x.check == CheckType::Speed) {
                flat_ceil_flagged = true;
            }
        }
        assert!(flat_ceil_flagged, "flat-ground 0.55 b/t under ceiling without jumping must flag Speed");
        // Non-ceiling blocks excluded from has_ceiling_above
        for x in [50.5_f64, 52.5, 54.5, 56.5, 58.5] {
            assert!(
                !has_ceiling_above("world", &Location::new(x, 64.0, 0.5, 0.0, 0.0, true), false, 47, &world),
                "non-ceiling block at x={x} must not trigger has_ceiling_above"
            );
        }

        // 5. M5: Low-gravity drift cheat (+0.0299/tick) MUST flag Fly instead of compounding into 1.91-block jump!
        let lowg = setup_player(&engine, Location::new(70.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut ly = 64.0;
        let mut lvy = 0.42;
        let mut lowg_flagged = false;
        for tick in 1..=12u64 {
            ly += lvy;
            let v = engine.check_movement(lowg, "world", Location::new(70.5, ly, 0.5, 0.0, 0.0, false), &world, tick * 50, tick);
            if v.iter().any(|x| x.check == CheckType::Fly) {
                lowg_flagged = true;
            }
            lvy = (lvy - 0.08) * 0.98 + 0.0299;
        }
        assert!(lowg_flagged, "+0.0299/tick low-gravity drift cheat must be caught by Fly");
    }

    #[test]
    fn m6_m9_m11_m12_l2_l3_validation_hotreload_refund_ban_and_cleanup() {
        let mut blocks = StdMap::new();
        // Encased safe ground at (0, 64..=65, 0) for L2 BadPackets setback lift test
        blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::STONE, 0));
        // Encased bed at (10, 64, 10) for L3 forged CANCEL test
        let bed = BlockPos::new(10, 64, 10);
        let front_wool = BlockPos::new(10, 64, 9);
        blocks.insert(bed, BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    blocks.insert(BlockPos::new(10 + dx, 64 + dy, 10 + dz), BlockState::new(block::WOOL, 0));
                }
            }
        }
        let world = map_world(blocks);
        let flat = flat_ground();

        // 1. M6: on_teleport_confirm_with_loc rejects NaN/OOB; update_player_look syncs stationary passenger yaw
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let p = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        let dest = Location::new(20.5, 64.0, 20.5, 0.0, 0.0, true);
        engine.on_player_teleport(p, "world", dest);
        engine.on_teleport_confirm_with_loc(p, 1, Some(Location::new(f64::NAN, 64.0, 0.0, 0.0, 0.0, true)));
        engine.on_teleport_confirm_with_loc(p, 2, Some(Location::new(20.5, 20_000.0, 20.5, 0.0, 0.0, true)));
        engine.on_teleport_confirm_with_loc(p, 3, Some(Location::new(20.5, 64.0, 20.5, 0.0, 95.0, true)));
        assert!(engine.has_pending_teleport(p), "invalid confirmed_loc must be rejected");
        assert_eq!(engine.players.get(&p).unwrap().lock().location, dest);

        let passenger = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.update_player_look(passenger, 180.0, 5.0);
        assert!(
            engine
                .check_attack(passenger, None, EntityId(1), Location::new(5.5, 64.0, -1.5, 0.0, 0.0, true), &flat, 100, 2)
                .is_empty(),
            "update_player_look must keep stationary passenger KillAura FOV synchronized"
        );

        // 2. M9: At 600ms ping + sprint, blatant_reach = max_reach + 0.25 (never falls below max_reach!)
        let lag_atk = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_player_ping(lag_atk, 600);
        engine.set_player_sprinting(lag_atk, true);
        // max_reach = 3.22 + 0.30 + 0.15 = 3.67; expanded box at z=4.60 gives dist = 4.60 - 0.40 - 0.50 = 3.70 (> 3.67, < 3.92)
        let v_m9 = engine.check_attack(lag_atk, None, EntityId(2), Location::new(0.5, 64.0, 4.60, 0.0, 0.0, true), &flat, 200, 4);
        assert!(
            v_m9.iter().all(|v| v.check != CheckType::Reach),
            "marginal Reach (max_reach + 0.03) at 600ms ping must buffer on hit 1 instead of instant blatant: {:?}",
            v_m9
        );

        // 3. M11: aabbs_in_window caps prev_before to window_ms+250ms & skips >8-block interpolation;
        //    sync_passenger_position clears history on world switch or >8-block jump
        let vic = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        {
            let entry = engine.players.get(&vic).unwrap();
            let mut d = entry.lock();
            d.position_history.clear();
            d.push_position_sample("world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), 100);
            d.push_position_sample("world", Location::new(50.5, 64.0, 0.5, 0.0, 0.0, true), 900);
            // At now_ms=1000, window_ms=200 -> prev_before_cutoff=550, so t=100 is excluded!
            let boxes = d.aabbs_in_window(Some("world"), 1000, 200);
            assert_eq!(boxes.len(), 1, "stale prev_before (>window+250ms) must be excluded");
            // Even within window, 50-block jump (dist_sq=2500 > 64) must NOT interpolate!
            let boxes_wide = d.aabbs_in_window(Some("world"), 1000, 1000);
            assert_eq!(boxes_wide.len(), 2, "dist_sq > 64 must not inject interpolated ghost AABBs");
        }
        engine.sync_passenger_position(vic, "world", Location::new(100.5, 64.0, 0.5, 0.0, 0.0, false), 1100);
        assert_eq!(engine.players.get(&vic).unwrap().lock().position_history.len(), 1);

        // 4. M12: enabled false -> true hot-reload tracks location cleanly; refund_violation_vl;
        //    revert_cancelled_setback pushes position_history; ban respects auto_kick_enabled=false!
        let mut cfg = AnticheatConfig {
            enabled: false,
            auto_kick_enabled: false,
            ..Default::default()
        };
        cfg.checks.get_mut("fly").unwrap().punish_action = "ban".to_string();
        cfg.checks.get_mut("fly").unwrap().max_vl = 2.0;
        let hr = AnticheatEngine::new(cfg.clone());
        let mover = Uuid::new_v4();
        hr.on_player_join(mover, "Mover", "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), GameMode::Survival);
        for tick in 1..=6 {
            hr.tick_decay(tick);
        }
        // Walk to x=50 while anticheat is disabled
        assert!(hr.check_movement(mover, "world", Location::new(50.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 1000, 20).is_empty());
        // Hot-reload enabled = true
        cfg.enabled = true;
        hr.update_config(cfg);
        // Normal step at x=50.75 must produce ZERO violations/setbacks!
        let v_after_reload = hr.check_movement(mover, "world", Location::new(50.75, 64.0, 0.5, 0.0, 0.0, true), &flat, 1050, 21);
        assert!(v_after_reload.is_empty(), "enabled false->true hot-reload caused setback: {:?}", v_after_reload);

        // ban with auto_kick_enabled = false degrades to Setback (not Ban!)
        let v_ban_deg = hr.check_movement(mover, "world", Location::new(50.75, 68.0, 0.5, 0.0, 0.0, false), &flat, 1100, 22);
        assert!(
            v_ban_deg.iter().any(|v| v.check == CheckType::Fly && matches!(v.action, ViolationAction::Setback(_))),
            "ban with auto_kick_enabled=false must degrade to Setback: {:?}",
            v_ban_deg
        );
        // refund_violation_vl refunds exact VL and removes entry at 0
        hr.refund_violation_vl(mover, CheckType::Fly, 2.0);
        assert!(!hr.get_violations(mover).contains_key(&CheckType::Fly));

        // revert_cancelled_setback pushes `to` into position_history
        let hist_before = hr.players.get(&mover).unwrap().lock().position_history.len();
        hr.revert_cancelled_setback(mover, Location::new(51.0, 64.0, 0.5, 0.0, 0.0, true));
        let hist_after = hr.players.get(&mover).unwrap().lock().position_history.len();
        assert_eq!(hist_after, hist_before + 1);

        // 5. L2: BadPackets |y| > 10_000.0 + safe-ground unobstructed lift on BadPackets setback
        let bp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let v_bp = engine.check_movement(bp_p, "world", Location::new(0.5, 15_000.0, 0.5, 0.0, 0.0, false), &world, 50, 1);
        let bp_sb = v_bp.iter().find_map(|v| v.setback_to).expect("BadPackets setback expected");
        assert!(bp_sb.y >= 66.0, "BadPackets setback must lift encased safe_ground, got {:?}", bp_sb);

        // 6. L3: Forged CANCEL without START must NOT suppress BedFucker; reset_on_teleport clears dig/bed-LOS
        let forger = setup_player(&engine, Location::new(10.5, 64.0, 8.2, 0.0, 25.0, true));
        let _ = engine.check_dig(forger, "world", front_wool, dig_status::CANCEL, 2, &world, 1000, 20);
        let v_forged = engine.check_dig(forger, "world", bed, dig_status::START, 2, &world, 1050, 21);
        assert!(
            v_forged.iter().any(|v| v.check == CheckType::BedFucker),
            "forged CANCEL without prior START must NOT suppress BedFucker!"
        );
        {
            let entry = engine.players.get(&forger).unwrap();
            let mut d = entry.lock();
            d.dig_start_bed_los_clear = true;
            d.dig_start_bed_pos = Some(bed);
            d.digging_target = Some(bed);
            d.reset_on_teleport("world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
            assert!(!d.dig_start_bed_los_clear);
            assert!(d.dig_start_bed_pos.is_none());
            assert!(d.digging_target.is_none());
            assert!(d.digging_start_ms.is_none());
        }
    }

    #[test]
    fn nofall_recent_world_place_and_ledge_edge_landing_zero_fp() {
        let mut blocks = StdMap::new();
        let bridge_block = BlockPos::new(1, 63, 0);
        blocks.insert(bridge_block, BlockState::new(block::WOOL, 0));
        // Void everywhere else (only block at (1, 63, 0), top y = 64.0)
        let void_ledge_world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            *blocks.get(&pos).unwrap_or(&BlockState::AIR)
        });
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Falling onto a just-placed Fast Bridge / Pop-Up Tower / Bridge Egg block with
        //    on_ground = false within eff_ping_ms + 300ms must NOT false-flag NoFall.
        let p = setup_player(&engine, Location::new(1.5, 70.0, 0.5, 0.0, 0.0, false));
        engine.on_player_ping(p, 120);
        let mut y = 70.0;
        let mut vy = 0.0;
        for tick in 1..=4u64 {
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            y += vy;
            assert!(engine
                .check_movement(
                    p,
                    "world",
                    Location::new(1.5, y, 0.5, 0.0, 0.0, false),
                    &void_ledge_world,
                    1000 + tick * 50,
                    tick,
                )
                .is_empty());
        }
        engine.record_recent_block_places_at("world", &[bridge_block], 1210);
        {
            engine.players.get(&p).unwrap().lock().location.y = 64.55;
        }
        let v_recent = engine.check_movement(
            p,
            "world",
            Location::new(1.5, 64.0, 0.5, 0.0, 0.0, false),
            &void_ledge_world,
            1250, // 40ms <= 120 + 300ms
            5,
        );
        assert!(
            v_recent.iter().all(|v| v.check != CheckType::NoFall),
            "landing onto recently placed bridge block false-flagged NoFall: {:?}",
            v_recent
        );

        // 2. Once the recent_world_places window expires (> eff_ping_ms + 300ms), hard landing
        //    on the same block with on_ground = false STILL flags NoFall!
        let cheater = setup_player(&engine, Location::new(1.5, 70.0, 0.5, 0.0, 0.0, false));
        engine.on_player_ping(cheater, 120);
        let mut cy = 70.0;
        let mut cvy = 0.0;
        for tick in 1..=4u64 {
            cvy = (cvy - 0.08) * MC_GRAVITY_DRAG;
            cy += cvy;
            assert!(engine
                .check_movement(
                    cheater,
                    "world",
                    Location::new(1.5, cy, 0.5, 0.0, 0.0, false),
                    &void_ledge_world,
                    2000 + tick * 50,
                    20 + tick,
                )
                .is_empty());
        }
        {
            engine.players.get(&cheater).unwrap().lock().location.y = 64.55;
        }
        let v_expired1 = engine.check_movement(
            cheater,
            "world",
            Location::new(1.5, 64.0, 0.5, 0.0, 0.0, false),
            &void_ledge_world,
            2250, // 1040ms > 120 + 300ms
            25,
        );
        assert!(v_expired1.iter().all(|v| v.check != CheckType::NoFall));
        {
            let entry = engine.players.get(&cheater).unwrap();
            let mut d = entry.lock();
            assert!(d.nofall_buffer >= 1.0);
            d.location.y = 64.55;
            d.air_ticks = 4;
            d.predicted_vy = -0.55;
        }
        let v_expired = engine.check_movement(
            cheater,
            "world",
            Location::new(1.5, 64.0, 0.5, 0.0, 0.0, false),
            &void_ledge_world,
            2300,
            26,
        );
        assert!(
            v_expired.iter().any(|v| v.check == CheckType::NoFall),
            "expired recent-place block with spoofed on_ground=false must still flag NoFall: {:?}",
            v_expired
        );

        // 3. Vanilla Y-before-XZ ledge-edge landing: falling past bx=0 (prev.x=0.65 -> no block
        //    under prev XZ) and sliding horizontally onto ledge at bx=1 (to.x=0.75, y=64.0,
        //    on_ground=false) must NOT false-flag NoFall!
        let ledge_p = setup_player(&engine, Location::new(0.65, 70.0, 0.5, 0.0, 0.0, false));
        let mut ly = 70.0;
        let mut lvy = 0.0;
        for tick in 1..=4u64 {
            lvy = (lvy - 0.08) * MC_GRAVITY_DRAG;
            ly += lvy;
            assert!(engine
                .check_movement(
                    ledge_p,
                    "world",
                    Location::new(0.65, ly, 0.5, 0.0, 0.0, false),
                    &void_ledge_world,
                    3000 + tick * 50,
                    40 + tick,
                )
                .is_empty());
        }
        {
            engine.players.get(&ledge_p).unwrap().lock().location.y = 64.55;
        }
        let v_ledge = engine.check_movement(
            ledge_p,
            "world",
            Location::new(0.75, 64.0, 0.5, 0.0, 0.0, false),
            &void_ledge_world,
            3250,
            45,
        );
        assert!(
            v_ledge.iter().all(|v| v.check != CheckType::NoFall),
            "vanilla Y-before-XZ ledge-edge landing false-flagged NoFall: {:?}",
            v_ledge
        );
    }

    #[test]
    fn scaffold_recent_world_break_by_other_exempt_while_self_break_and_air_flagged() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
        // (0, 63, 1) was just broken to AIR; (0, 63, 2) was absorbed WATER
        let world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
            *blocks.get(&pos).unwrap_or(&BlockState::AIR)
        });
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 60.0, true));
        engine.on_player_ping(p, 100);
        let other = Uuid::new_v4();
        let ref_pos = BlockPos::new(0, 63, 1);
        let target_pos = BlockPos::new(0, 64, 1);

        // 1. Another player breaks `ref_pos` (WOOL -> AIR); placing against it within
        //    eff_ping_ms + 300ms must NOT emit a Scaffold violation.
        engine.record_recent_block_breaks_at_by(
            "world",
            &[(ref_pos, BlockState::new(block::WOOL, 0))],
            1000,
            Some(other),
        );
        let v_other_break =
            engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 1200);
        assert!(
            v_other_break.iter().all(|v| v.check != CheckType::Scaffold),
            "recent break by another player false-flagged Scaffold: {:?}",
            v_other_break
        );

        // Explosion (breaker = None) within window also exempts Scaffold AirPlace
        engine.record_recent_block_breaks_at_by(
            "world",
            &[(ref_pos, BlockState::new(block::WOOL, 0))],
            2000,
            None,
        );
        let v_explosion =
            engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 2350);
        assert!(
            v_explosion.iter().all(|v| v.check != CheckType::Scaffold),
            "recent explosion break false-flagged Scaffold: {:?}",
            v_explosion
        );

        // 2. After eff_ping_ms + 300ms expires (2000 + 400 < 2500), AirPlace MUST still flag!
        let v_expired =
            engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 2500);
        assert!(
            v_expired.iter().any(|v| v.check == CheckType::Scaffold),
            "expired recent break must still flag Scaffold AirPlace"
        );

        // 3. Self-broken block (breaker == Some(p)) MUST STILL flag Scaffold AirPlace!
        engine.record_recent_block_breaks_at_by(
            "world",
            &[(ref_pos, BlockState::new(block::WOOL, 0))],
            3000,
            Some(p),
        );
        let v_self =
            engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 3050);
        assert!(
            v_self.iter().any(|v| v.check == CheckType::Scaffold),
            "self-broken reference block must NOT exempt Scaffold AirPlace"
        );

        // 4. Recently removed non-placeable block (e.g. sponge-absorbed WATER) MUST STILL flag!
        let water_ref = BlockPos::new(0, 63, 2);
        engine.record_recent_block_breaks_at_by(
            "world",
            &[(water_ref, BlockState::new(block::WATER, 0))],
            4000,
            None,
        );
        let v_water = engine.check_block_place(
            p,
            "world",
            BlockPos::new(0, 64, 2),
            Direction::Up.to_u8(),
            &world,
            4050,
        );
        assert!(
            v_water.iter().any(|v| v.check == CheckType::Scaffold),
            "recently removed liquid must NOT exempt Scaffold AirPlace"
        );
    }

    #[test]
    fn phase_still_inside_non_minimum_axis_escape_allowed() {
        let mut blocks = StdMap::new();
        blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::STONE, 0));
        let world = map_world(blocks);
        let empty = HashMap::new();

        // Player deeply overlapping block (10, 64, 0) at x=10.0, y=64.0, z=0.5:
        // shrunk AABB: x=[9.76, 10.24] (ox=0.24 >= 0.15, min axis!), y=[64.1, 65.7] (oy=0.90), z=[0.26, 0.74] (oz=0.48)
        let prev = Location::new(10.0, 64.0, 0.5, 0.0, 0.0, true);

        // 1. Escaping strictly UP (oy shrinks 0.90 -> 0.48 while min axis ox stays 0.24): StillInside!
        let up_escape = Location::new(10.0, 64.42, 0.5, 0.0, 0.0, false);
        assert_eq!(
            check_phase_detailed("world", &prev, &up_escape, false, 47, false, 0.0, &empty, 100, 0, &world),
            PhaseResult::StillInside,
            "jumping up out of an overlapping block must be recognized as escaping (StillInside)"
        );

        // 2. Escaping strictly along Z (oz shrinks 0.48 -> 0.34 while min axis ox stays 0.24): StillInside!
        let z_escape = Location::new(10.0, 64.0, 0.90, 0.0, 0.0, true);
        assert_eq!(
            check_phase_detailed("world", &prev, &z_escape, false, 47, false, 0.0, &empty, 100, 0, &world),
            PhaseResult::StillInside,
            "stepping out along non-minimum Z axis must be recognized as escaping (StillInside)"
        );

        // 3. Staying stationary inside block (depth <= prev_depth + 1e-4): StillInside (does not escalate)!
        assert_eq!(
            check_phase_detailed("world", &prev, &prev, false, 47, false, 0.0, &empty, 100, 0, &world),
            PhaseResult::StillInside,
            "staying stationary inside a solid block without deepening must remain StillInside"
        );

        // 4. Moving deeper along X while jumping UP (ox increases 0.24 -> 0.34): STILL DeepPhase!
        let deeper_x = Location::new(10.10, 64.42, 0.5, 0.0, 0.0, false);
        assert_eq!(
            check_phase_detailed("world", &prev, &deeper_x, false, 47, false, 0.0, &empty, 100, 0, &world),
            PhaseResult::DeepPhase,
            "increasing overlap on X while escaping on Y must still trigger DeepPhase"
        );
    }

    #[test]
    fn fly_and_step_high_speed_graze_continuation_zero_fp_and_cheat_caught() {
        let mut blocks = StdMap::new();
        // Slime launchpad at (0, 63, 0) (top 64.0) and a bridge block at (0, 70, 1) (top 71.0)
        // that the player grazes horizontally on tick 5 after slime_grace_ticks has expired!
        blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::SLIME, 0));
        blocks.insert(BlockPos::new(0, 70, 1), BlockState::new(block::WOOL, 0));
        let world = map_world(blocks);
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Legitimate Slime bounce grazing bridge top at y~71.0 on tick 5 (slime_grace_ticks == 0),
        //    then continuing upward mid-air along exact gravity on tick 6+ (dy > 0.625): ZERO FP!
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut y = 64.0;
        let mut vy = 1.62;
        let mut saw_graze = false;
        for tick in 1..=12u64 {
            y += vy;
            // Move into z=0.80 on tick 5 so player AABB overlaps bridge at (0, 70, 1) (top=71.0)
            // right as y passes ~71.014 (within [70.86, 71.07] -> to_supported = true!),
            // then continue above it on tick 6 with dy > 1.0!
            let z = if tick >= 5 { 0.80 } else { 0.50 };
            let v = engine.check_movement(
                p,
                "world",
                Location::new(0.5, y, z, 0.0, 0.0, false),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "high-speed bounce grazing bridge top false-flagged on tick {tick} (y={y:.3}, dy={vy:.3}): {:?}",
                v
            );
            if engine.players.get(&p).unwrap().lock().prev_was_high_speed_graze {
                saw_graze = true;
            }
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
        assert!(
            saw_graze,
            "test trajectory must actually exercise high_speed_graze on the bridge top"
        );
        assert!(
            !engine.players.get(&p).unwrap().lock().prev_was_high_speed_graze,
            "prev_was_high_speed_graze must be cleared once mid-air continuation completes"
        );

        // 2. Cheater exploiting a high_speed_graze tick by boosting ABOVE gravity on tick N+1
        //    MUST STILL be caught by Fly / Step!
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut cy = 64.0;
        let mut cvy = 1.62;
        let mut graze_tick = None;
        for tick in 1..=8u64 {
            cy += cvy;
            let z = if tick >= 5 { 0.80 } else { 0.50 };
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, cy, z, 0.0, 0.0, false),
                &world,
                tick * 50,
                tick,
            );
            assert!(v.is_empty());
            if engine.players.get(&cheater).unwrap().lock().prev_was_high_speed_graze {
                graze_tick = Some(tick);
                break;
            }
            cvy = (cvy - 0.08) * MC_GRAVITY_DRAG;
        }
        let gt = graze_tick.expect("expected cheater trajectory to hit high_speed_graze");
        // On tick gt+1, boost way above expected gravity (+2.0 instead of ~1.0)
        let v_cheat = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, cy + 2.0, 0.80, 0.0, 0.0, false),
            &world,
            (gt + 1) * 50,
            gt + 1,
        );
        assert!(
            v_cheat
                .iter()
                .any(|v| matches!(v.check, CheckType::Fly | CheckType::Step)),
            "boosting upward above gravity after high_speed_graze must still flag Fly/Step: {:?}",
            v_cheat
        );
    }

    #[test]
    fn bedfucker_miner_fatigue_and_water_extended_start_verified_and_recent_place_finish() {
        let bed = BlockPos::new(5, 64, 2);
        let wall_placed = std::sync::atomic::AtomicBool::new(false);
        let water_active = std::sync::atomic::AtomicBool::new(false);
        let dyn_world = ClosureBlockLookup(|_w: &str, pos: BlockPos| {
            if pos.y <= 63 {
                return BlockState::new(block::STONE, 0);
            }
            if pos == bed {
                return BlockState::new(block::BED, 0);
            }
            if water_active.load(Ordering::Relaxed)
                && pos.x == 5
                && (64..=65).contains(&pos.y)
                && pos.z == 0
            {
                return BlockState::new(block::WATER, 0);
            }
            if wall_placed.load(Ordering::Relaxed)
                && (4..=6).contains(&pos.x)
                && (64..=65).contains(&pos.y)
                && (1..=3).contains(&pos.z)
            {
                return BlockState::new(block::WOOL, 0);
            }
            BlockState::AIR
        });
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        // 1. Miner Fatigue II slow bed break (~3350ms > old 1500ms cap): defender covers peephole
        //    mid-break -> FINISH at +3400ms must NOT false-flag BedFucker!
        let mf_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        engine.apply_potion_effect(mf_p, 4, 1, 200); // Mining Fatigue II
        assert!(engine
            .check_dig_with_tool(mf_p, "world", bed, dig_status::START, 2, Some(0), 0, &dyn_world, 1000, 20)
            .is_empty());
        wall_placed.store(true, Ordering::Relaxed);
        let v_mf = engine.check_dig_with_tool(
            mf_p,
            "world",
            bed,
            dig_status::FINISH,
            2,
            Some(0),
            0,
            &dyn_world,
            4400, // 3400ms > old 1500ms timeout
            88,
        );
        assert!(
            v_mf.iter().all(|v| v.check != CheckType::BedFucker),
            "Miner Fatigue II bed break false-flagged BedFucker: {:?}",
            v_mf
        );

        // 2. Underwater bed break (~1500-2000ms > old 1500ms cap): defender covers peephole -> ZERO FP!
        wall_placed.store(false, Ordering::Relaxed);
        water_active.store(true, Ordering::Relaxed);
        let water_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        assert!(engine
            .check_dig(water_p, "world", bed, dig_status::START, 2, &dyn_world, 1000, 20)
            .is_empty());
        wall_placed.store(true, Ordering::Relaxed);
        let v_water = engine.check_dig(
            water_p,
            "world",
            bed,
            dig_status::FINISH,
            2,
            &dyn_world,
            2800, // 1800ms > old 1500ms timeout
            56,
        );
        assert!(
            v_water.iter().all(|v| v.check != CheckType::BedFucker),
            "underwater bed break false-flagged BedFucker: {:?}",
            v_water
        );

        // 3. Dry, on-ground, no-fatigue bed break delayed 5000ms behind an old wall MUST STILL flag!
        wall_placed.store(false, Ordering::Relaxed);
        water_active.store(false, Ordering::Relaxed);
        let stale_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        assert!(engine
            .check_dig(stale_p, "world", bed, dig_status::START, 2, &dyn_world, 1000, 20)
            .is_empty());
        wall_placed.store(true, Ordering::Relaxed);
        let v_stale =
            engine.check_dig(stale_p, "world", bed, dig_status::FINISH, 2, &dyn_world, 6000, 120);
        assert!(
            v_stale.iter().any(|v| v.check == CheckType::BedFucker),
            "stale 5000ms dry FINISH behind non-recent wall must still flag BedFucker: {:?}",
            v_stale
        );

        // 4. Verified START + defender places wool right before FINISH even past 12000ms:
        //    recent_world_places exemption on FINISH prevents FP, whereas raw FINISH without START flags!
        wall_placed.store(false, Ordering::Relaxed);
        let slow_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        engine.on_player_ping(slow_p, 100);
        assert!(engine
            .check_dig(slow_p, "world", bed, dig_status::START, 2, &dyn_world, 1000, 20)
            .is_empty());
        wall_placed.store(true, Ordering::Relaxed);
        let mut wall_cells = Vec::new();
        for x in 4..=6 {
            for y in 64..=65 {
                for z in 1..=3 {
                    let p = BlockPos::new(x, y, z);
                    if p != bed {
                        wall_cells.push(p);
                    }
                }
            }
        }
        engine.record_recent_block_places_at("world", &wall_cells, 15_900);
        let v_recent_fin =
            engine.check_dig(slow_p, "world", bed, dig_status::FINISH, 2, &dyn_world, 16_000, 320);
        assert!(
            v_recent_fin.iter().all(|v| v.check != CheckType::BedFucker),
            "verified START with freshly placed wall on FINISH false-flagged BedFucker: {:?}",
            v_recent_fin
        );
        // Raw FINISH without verified START through the same freshly placed wall MUST flag!
        let no_start = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
        let v_raw =
            engine.check_dig(no_start, "world", bed, dig_status::FINISH, 2, &dyn_world, 16_000, 320);
        assert!(
            v_raw.iter().any(|v| v.check == CheckType::BedFucker),
            "raw FINISH without verified START must flag BedFucker even on recently placed wall"
        );
    }

    #[test]
    fn respawn_clears_pending_knockbacks_and_tick_decay_clears_slowness_and_prunes_maps() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

        // 1. on_player_respawn clears pending_knockbacks
        engine.register_knockback(p, 0.8, 0.4, 0.0);
        assert!(!engine.players.get(&p).unwrap().lock().pending_knockbacks.is_empty());
        engine.on_player_respawn(p);
        assert!(
            engine.players.get(&p).unwrap().lock().pending_knockbacks.is_empty(),
            "on_player_respawn must clear pending_knockbacks"
        );

        // 2. tick_decay zeroes slowness_active_after_ms when slowness expires
        engine.apply_potion_effect(p, 2, 0, 2); // Slowness I for 2 ticks
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert_eq!(d.slowness_amplifier, 1);
            assert!(d.slowness_active_after_ms > 0);
        }
        engine.tick_decay(10);
        engine.tick_decay(11);
        {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            assert_eq!(d.slowness_amplifier, 0);
            assert_eq!(
                d.slowness_active_after_ms, 0,
                "tick_decay must zero slowness_active_after_ms on expiry"
            );
        }

        // 3. Nested recent_world_places & recent_world_breaks prune cleanly and drop empty world maps
        engine.record_recent_block_places_at("arena1", &[BlockPos::new(1, 64, 1)], 100);
        engine.record_recent_block_breaks_at_by(
            "arena1",
            &[(BlockPos::new(2, 64, 2), BlockState::new(block::WOOL, 0))],
            100,
            None,
        );
        assert!(engine.recent_world_places.contains_world("arena1"));
        assert!(engine.recent_world_breaks.contains_world("arena1"));
        // Insert a newer entry > 1500ms later to trigger pruning of expired entries
        engine.record_recent_block_places_at("arena2", &[BlockPos::new(3, 64, 3)], 2500);
        engine.record_recent_block_breaks_at_by(
            "arena2",
            &[(BlockPos::new(4, 64, 4), BlockState::new(block::STONE, 0))],
            2500,
            None,
        );
        assert!(!engine.recent_world_places.contains_world("arena1"));
        assert!(engine.recent_world_places.contains_world("arena2"));
        assert!(!engine.recent_world_breaks.contains_world("arena1"));
        assert!(engine.recent_world_breaks.contains_world("arena2"));
    }

    #[test]
    fn bw_lobby_east_parkour_consecutive_plus_one_jumps_zero_false_positive() {
        use a05777mc_world::map_builder::{
            build_bw_lobby_in_memory, ParkourPad, BW_LOBBY_PARKOUR_PADS, BW_LOBBY_PARKOUR_TAKEOFF,
        };

        let world = build_bw_lobby_in_memory();
        let engine = AnticheatEngine::new(AnticheatConfig::default());

        let mut route: Vec<ParkourPad> = Vec::with_capacity(1 + BW_LOBBY_PARKOUR_PADS.len());
        route.push(BW_LOBBY_PARKOUR_TAKEOFF);
        route.extend_from_slice(&BW_LOBBY_PARKOUR_PADS);

        let mut cur_x = 16.8;
        let mut cur_y = BW_LOBBY_PARKOUR_TAKEOFF.standing_y(); // 65.0
        let mut cur_z = 1.0;

        let runner = Uuid::new_v4();
        engine.on_player_join(
            runner,
            "ParkourRunner",
            "bw_lobby",
            Location::new(cur_x, cur_y, cur_z, -90.0, 0.0, true),
            GameMode::Adventure,
        );
        // Expire initial join grace completely so all checks run at full sensitivity.
        let mut tick = 1u64;
        for _ in 0..6 {
            engine.tick_decay(tick);
            tick += 1;
        }
        engine.set_player_sprinting(runner, true);

        // Authentic vanilla Minecraft 1.8.9–26.4+ 9-tick +1 jump vertical trajectory
        // (vy0 = 0.42, vy = (vy - 0.08) * 0.98; tick 8 is y+1.0244, tick 9 lands cleanly at y+1.0).
        let mut jump_y_offsets = Vec::with_capacity(8);
        let mut rel_y = 0.0;
        let mut vy = 0.42;
        for _ in 0..8 {
            rel_y += vy;
            jump_y_offsets.push(rel_y);
            vy = (vy - 0.08) * 0.98;
        }
        // Vanilla sprint-jump horizontal velocity decay profile across 9 air+landing ticks
        let horiz_weights = [0.46, 0.42, 0.39, 0.36, 0.34, 0.32, 0.30, 0.28, 0.27];
        let weight_sum: f64 = horiz_weights.iter().sum();

        for (jump_idx, pair) in route.windows(2).enumerate() {
            let prev = pair[0];
            let next = pair[1];
            assert_eq!(next.y - prev.y, 1, "parkour jump {jump_idx} must be Δy = +1");

            // Pick a clean takeoff point on `prev` facing `next` and landing point solidly inside `next`.
            let (takeoff_x, takeoff_z) = if jump_idx == 0 {
                // Take off ~1.2 blocks before step 1 so shins never brush step 1's vertical side face
                (16.8, 1.0)
            } else {
                let inset = 0.20;
                (
                    next.center_x()
                        .clamp(prev.min_x as f64 + inset, prev.max_x_exclusive() as f64 - inset),
                    next.center_z()
                        .clamp(prev.min_z as f64 + inset, prev.max_z_exclusive() as f64 - inset),
                )
            };
            let land_inset = 0.25;
            let land_x = prev
                .center_x()
                .clamp(next.min_x as f64 + land_inset, next.max_x_exclusive() as f64 - land_inset);
            let land_z = prev
                .center_z()
                .clamp(next.min_z as f64 + land_inset, next.max_z_exclusive() as f64 - land_inset);

            // 1. Walk/run on `prev` from current position to takeoff point at normal ground speed (<= 0.22 b/t).
            let walk_dx = takeoff_x - cur_x;
            let walk_dz = takeoff_z - cur_z;
            let walk_dist = walk_dx.hypot(walk_dz);
            if walk_dist > 1e-6 {
                let steps = (walk_dist / 0.22).ceil().max(1.0) as usize;
                for s in 1..=steps {
                    let frac = (s as f64) / (steps as f64);
                    let nx = cur_x + walk_dx * frac;
                    let nz = cur_z + walk_dz * frac;
                    let yaw = (-walk_dx).atan2(walk_dz).to_degrees() as f32;
                    engine.tick_decay(tick);
                    let v = engine.check_movement(
                        runner,
                        "bw_lobby",
                        Location::new(nx, cur_y, nz, yaw, 0.0, true),
                        &world,
                        tick * 50,
                        tick,
                    );
                    assert!(
                        v.is_empty(),
                        "ground approach before jump {jump_idx} tick {tick} false-flagged: {v:?}"
                    );
                    tick += 1;
                }
                cur_x = takeoff_x;
                cur_z = takeoff_z;
            }

            // 2. Execute 9-tick vanilla +1 jump onto `next`.
            let jdx = land_x - cur_x;
            let jdz = land_z - cur_z;
            let jdist = jdx.hypot(jdz);
            assert!(
                jdist <= weight_sum,
                "jump {jump_idx} horizontal span {jdist:.2} exceeds simulated vanilla sprint-jump reach {weight_sum:.2}"
            );
            let yaw = (-jdx).atan2(jdz).to_degrees() as f32;

            let mut accum = 0.0;
            for (air_idx, &w) in horiz_weights.iter().enumerate() {
                accum += w;
                let frac = accum / weight_sum;
                let nx = cur_x + jdx * frac;
                let nz = cur_z + jdz * frac;
                let (ny, on_ground) = if air_idx < jump_y_offsets.len() {
                    (cur_y + jump_y_offsets[air_idx], false)
                } else {
                    (next.standing_y(), true)
                };
                engine.tick_decay(tick);
                let v = engine.check_movement(
                    runner,
                    "bw_lobby",
                    Location::new(nx, ny, nz, yaw, 0.0, on_ground),
                    &world,
                    tick * 50,
                    tick,
                );
                assert!(
                    v.is_empty(),
                    "parkour jump {jump_idx} (y {} -> {}) sub-tick {air_idx} at ({nx:.2}, {ny:.3}, {nz:.2}, ground={on_ground}) false-flagged: {v:?}",
                    prev.y,
                    next.y
                );
                tick += 1;
            }

            cur_x = land_x;
            cur_y = next.standing_y();
            cur_z = land_z;
        }

        // Confirm runner reached the 3×3 summit reward viewing deck cleanly at y = 76.0!
        let summit = BW_LOBBY_PARKOUR_PADS.last().unwrap();
        assert_eq!(cur_y, summit.standing_y());
        assert!(summit.contains_xz(cur_x.floor() as i32, cur_z.floor() as i32));
    }

    #[test]
    fn perf_invariants_cached_volume_history_cap_batch_cap_dig_cancel_and_alerts() {
        struct CountingLookup {
            get_calls: AtomicUsize,
            sample_box_calls: AtomicUsize,
        }
        impl BlockLookup for CountingLookup {
            fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
                self.get_calls.fetch_add(1, Ordering::Relaxed);
                if pos.y <= 63 {
                    BlockState::new(block::STONE, 0)
                } else {
                    BlockState::AIR
                }
            }

            fn sample_box(
                &self,
                _world: &str,
                _min_x: i32,
                min_y: i32,
                _min_z: i32,
                dx: usize,
                dy: usize,
                dz: usize,
                out: &mut [BlockState],
            ) {
                self.sample_box_calls.fetch_add(1, Ordering::Relaxed);
                for iy in 0..dy {
                    let y = min_y + iy as i32;
                    let state = if y <= 63 {
                        BlockState::new(block::STONE, 0)
                    } else {
                        BlockState::AIR
                    };
                    let start = iy * dz * dx;
                    out[start..start + dz * dx].fill(state);
                }
            }
        }

        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let counting = CountingLookup {
            get_calls: AtomicUsize::new(0),
            sample_box_calls: AtomicUsize::new(0),
        };

        // 1. Movement uses 1 `sample_box` call and 0 fallback `get_block` calls!
        let res = engine.check_movement_detailed(
            p,
            "world",
            Location::new(0.75, 64.0, 0.5, 0.0, 0.0, true),
            &counting,
            500,
            10,
            true,
        );
        assert!(res.violations.is_empty());
        assert!(!res.pending_teleport);
        assert_eq!(counting.sample_box_calls.load(Ordering::Relaxed), 1);
        assert_eq!(counting.get_calls.load(Ordering::Relaxed), 0);

        // 2. `check_movement_detailed` reports pending_teleport without second lock round-trip.
        let tp_dest = Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true);
        engine.on_player_teleport(p, "world", tp_dest);
        let stale_res = engine.check_movement_detailed(
            p,
            "world",
            Location::new(0.9, 64.0, 0.5, 0.0, 0.0, true),
            &counting,
            550,
            11,
            true,
        );
        assert!(stale_res.violations.is_empty());
        assert!(stale_res.pending_teleport);
        let confirm_res = engine.check_movement_detailed(
            p,
            "world",
            tp_dest,
            &counting,
            600,
            12,
            true,
        );
        assert!(confirm_res.violations.is_empty());
        assert!(!confirm_res.pending_teleport);

        // 3. `dig_status::CANCEL` performs ZERO `blocks.get_block()` queries!
        counting.get_calls.store(0, Ordering::Relaxed);
        let cancel_v = engine.check_dig_with_tool(
            p,
            "world",
            BlockPos::new(51, 64, 50),
            dig_status::CANCEL,
            1,
            None,
            0,
            &counting,
            650,
            13,
        );
        assert!(cancel_v.is_empty());
        assert_eq!(counting.get_calls.load(Ordering::Relaxed), 0);

        // 4. `position_history` coalesces stationary duplicates and caps at MAX_POSITION_HISTORY.
        {
            let player = engine.player_mutex(p).unwrap();
            let mut d = player.lock();
            d.position_history.clear();
            let still = Location::new(10.0, 64.0, 10.0, 0.0, 0.0, true);
            for i in 0..20u64 {
                d.push_position_sample_with_window("world", still, 1000 + i * 10, 1000);
            }
            assert_eq!(d.position_history.len(), 1);
            assert_eq!(d.position_history.back().unwrap().timestamp_ms, 1190);

            for i in 0..100u64 {
                let loc = Location::new(10.0 + (i as f64) * 0.1, 64.0, 10.0, 0.0, 0.0, true);
                d.push_position_sample_with_window("world", loc, 2000 + i * 5, 5000);
            }
            assert_eq!(d.position_history.len(), crate::player::MAX_POSITION_HISTORY);
        }

        // 5. Mass batch insertion into RecentWorldPlaces & RecentWorldBreaks is capped at 512.
        let massive_places: Vec<BlockPos> =
            (0..2000).map(|i| BlockPos::new(i, 64, 0)).collect();
        engine.record_recent_block_places_at("mass_world", &massive_places, 100);
        assert!(
            engine
                .recent_world_places
                .world_shard("mass_world")
                .unwrap()
                .read()
                .len()
                <= MAX_RECENT_BATCH_INSERT
        );
        let massive_breaks: Vec<(BlockPos, BlockState)> = (0..2000)
            .map(|i| (BlockPos::new(i, 64, 1), BlockState::new(block::STONE, 0)))
            .collect();
        engine.record_recent_block_breaks_at_by("mass_world", &massive_breaks, 100, None);
        assert!(
            engine
                .recent_world_breaks
                .world_shard("mass_world")
                .unwrap()
                .read()
                .len()
                <= MAX_RECENT_BATCH_INSERT
        );

        // 6. `alert_subscribers()` tracks toggles/sets and cleans up on quit.
        assert!(engine.alert_subscribers().is_empty());
        assert!(engine.toggle_alerts(p));
        assert_eq!(engine.alert_subscribers(), vec![p]);
        engine.set_alerts(p, false);
        assert!(engine.alert_subscribers().is_empty());
        engine.set_alerts(p, true);
        assert_eq!(engine.alert_subscribers(), vec![p]);
        engine.on_player_quit(p);
        assert!(engine.alert_subscribers().is_empty());

        // 7. `set_check_enabled` and `set_language` take effect immediately on compiled config/atomic lang.
        engine.set_language(ServerLanguage::En);
        assert_eq!(engine.language(), ServerLanguage::En);
        engine.set_check_enabled(CheckType::Fly, false);
        assert!(!engine.compiled_config().check(CheckType::Fly).enabled);
    }

    #[test]
    fn fp_remediation_regressions() {
        let engine = AnticheatEngine::new(AnticheatConfig::default());
        let flat = flat_ground();

        // 1. EmptyGenerator worlds report unloaded empty-void chunks as loaded air via BlockLookup.
        let empty_world = Arc::new(a05777mc_world::World::new(
            "void_empty",
            a05777mc_world::create_generator("empty", 0),
            None,
            a05777mc_types::Difficulty::Normal,
            a05777mc_types::Dimension::Overworld,
        ));
        let far_chunk = a05777mc_types::ChunkPos::new(12, -7);
        let far_pos = BlockPos::new(12 * 16 + 3, 64, -7 * 16 + 5);
        assert!(!a05777mc_world::World::is_chunk_loaded(empty_world.as_ref(), far_chunk));
        assert!(empty_world.is_chunk_loaded_or_empty(far_chunk));
        assert!(BlockLookup::is_chunk_loaded(empty_world.as_ref(), "void_empty", far_pos));
        assert!(BlockLookup::is_chunk_loaded(&empty_world, "void_empty", far_pos));
        let mut world_map: StdMap<String, Arc<a05777mc_world::World>> = StdMap::new();
        world_map.insert("void_empty".to_string(), Arc::clone(&empty_world));
        assert!(BlockLookup::is_chunk_loaded(&world_map, "void_empty", far_pos));
        assert!(!BlockLookup::is_chunk_loaded(&world_map, "missing", far_pos));
        let flat_world = Arc::new(a05777mc_world::World::new(
            "flat_unloaded",
            a05777mc_world::create_generator("flat", 0),
            None,
            a05777mc_types::Difficulty::Normal,
            a05777mc_types::Dimension::Overworld,
        ));
        assert!(!flat_world.is_chunk_loaded_or_empty(far_chunk));
        assert!(!BlockLookup::is_chunk_loaded(&flat_world, "flat_unloaded", far_pos));

        // 2. Scaffold: FIRE allowed when replacing_in_place, flagged when not; cancelled ref_pos suppressed.
        let mut fire_blocks = StdMap::new();
        let fire_pos = BlockPos::new(0, 64, 2);
        fire_blocks.insert(fire_pos, BlockState::new(block::FIRE, 0));
        let fire_world = map_world(fire_blocks);
        let builder = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 25.0, true));
        let v_fire_replace = engine.check_block_place_ext(
            builder,
            "world",
            fire_pos,
            Direction::Up.to_u8(),
            true,
            &fire_world,
            1000,
        );
        assert!(
            v_fire_replace.iter().all(|v| v.check != CheckType::Scaffold),
            "replacing FIRE in place must not flag Scaffold: {:?}",
            v_fire_replace
        );
        let v_fire_against = engine.check_block_place_ext(
            builder,
            "world",
            BlockPos::new(0, 65, 2),
            Direction::Up.to_u8(),
            false,
            &fire_world,
            1050,
        );
        assert!(v_fire_against.iter().any(|v| v.check == CheckType::Scaffold));
        let cancelled_ref = BlockPos::new(0, 75, 0);
        engine.on_cancelled_block_place(builder, cancelled_ref, 2000);
        let v_cancel_suppressed = engine.check_block_place(
            builder,
            "world",
            BlockPos::new(0, 76, 0),
            Direction::Up.to_u8(),
            &fire_world,
            2100,
        );
        assert!(v_cancel_suppressed.iter().all(|v| v.check != CheckType::Scaffold));
        let v_cancel_expired = engine.check_block_place(
            builder,
            "world",
            BlockPos::new(0, 76, 0),
            Direction::Up.to_u8(),
            &fire_world,
            3000,
        );
        assert!(v_cancel_expired.iter().any(|v| v.check == CheckType::Scaffold));

        // 3. BedFucker: START charges VL once (2.5); FINISH on the same encased bed keeps VL at 2.5
        //    and emits a 0-VL Cancel instead of double-charging or escalating to Kick/Ban.
        let mut bed_blocks = StdMap::new();
        let bed_pos = BlockPos::new(0, 64, 0);
        bed_blocks.insert(bed_pos, BlockState::new(block::BED, 0));
        for dx in -1..=1 {
            for dz in -1..=1 {
                for dy in 0..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    bed_blocks.insert(BlockPos::new(dx, 64 + dy, dz), BlockState::new(block::STONE, 0));
                }
            }
        }
        let bed_world = map_world(bed_blocks);
        let bf_p = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
        let v_start = engine.check_dig(bf_p, "world", bed_pos, dig_status::START, 2, &bed_world, 1000, 20);
        assert!(v_start.iter().any(|v| v.check == CheckType::BedFucker && (v.added_vl - 2.5).abs() < 1e-6));
        assert!((engine.get_violations(bf_p)[&CheckType::BedFucker] - 2.5).abs() < 1e-6);
        let v_finish = engine.check_dig(bf_p, "world", bed_pos, dig_status::FINISH, 2, &bed_world, 1300, 26);
        assert!((engine.get_violations(bf_p)[&CheckType::BedFucker] - 2.5).abs() < 1e-6);
        let bf_fin: Vec<&CheckViolation> = v_finish
            .iter()
            .filter(|v| v.check == CheckType::BedFucker)
            .collect();
        assert_eq!(bf_fin.len(), 1);
        assert!(bf_fin[0].cancelled);
        assert!(bf_fin[0].added_vl.abs() < 1e-6);
        assert_eq!(bf_fin[0].action, ViolationAction::Cancel);

        // 4. Timer: confirmed 1.17+ right-click duplicate PosRot is NOT split into two intervals.
        let timer_engine = AnticheatEngine::new(AnticheatConfig::default());
        let tp_timer = setup_player(&timer_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        timer_engine.set_player_protocol(tp_timer, 769);
        assert!(timer_engine
            .check_movement(tp_timer, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 10_000, 1)
            .is_empty());
        timer_engine.record_right_click(tp_timer);
        assert!(timer_engine
            .check_movement(tp_timer, "world", Location::new(0.5, 64.0, 0.5, 2.0, 0.0, true), &flat, 10_030, 1)
            .is_empty());
        assert!(timer_engine
            .check_movement(tp_timer, "world", Location::new(0.5, 64.0, 0.5, 4.0, 0.0, true), &flat, 10_062, 2)
            .is_empty());
        {
            let entry = timer_engine.players.get(&tp_timer).unwrap();
            let d = entry.lock();
            assert!((d.timer_balance_ms - (-15.5)).abs() < 1e-6, "got {}", d.timer_balance_ms);
            assert!(d.last_dup_posrot_ms.is_none());
        }

        // 5. record_violation: NoFall/Timer with is_movement_check=false and Setback punish return Alert.
        let cfg = engine.compiled_config();
        let rv_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        {
            let entry = engine.players.get(&rv_p).unwrap();
            let mut d = entry.lock();
            for (check, sb_vl, max_vl) in [(CheckType::NoFall, 5.0, 20.0), (CheckType::Timer, 6.0, 18.0)] {
                let v1 = engine
                    .record_violation(&cfg, &mut d, check, sb_vl, false, "t1".into())
                    .unwrap();
                assert_eq!(v1.action, ViolationAction::Alert);
                assert!(!v1.cancelled);
                assert!(v1.setback_to.is_none());
                let v2 = engine
                    .record_violation(&cfg, &mut d, check, max_vl, false, "t2".into())
                    .unwrap();
                assert_eq!(v2.action, ViolationAction::Alert);
                assert!(!v2.cancelled);
                assert!(v2.setback_to.is_none());
                let v3 = engine
                    .record_violation(&cfg, &mut d, check, 1.0, true, "t3".into())
                    .unwrap();
                assert!(matches!(v3.action, ViolationAction::Setback(_)));
                assert!(v3.cancelled);
                assert!(v3.setback_to.is_some());
            }
        }

        // 6. Speed: sprint-jump landing carryover across premature to_supported (y~64.121) leaves speed_buffer == 0.
        let jumper = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        let mut z = 0.5_f64;
        let mut y = 64.0_f64;
        let mut vy = 0.42_f64;
        for (idx, &dz) in [0.61, 0.56, 0.53, 0.50, 0.48, 0.46, 0.44, 0.42, 0.40, 0.39, 0.38]
            .iter()
            .enumerate()
        {
            let tick = (idx as u64) + 1;
            y += vy;
            z += dz;
            let v = engine.check_movement(jumper, "world", Location::new(0.5, y, z, 0.0, 0.0, false), &flat, tick * 50, tick);
            assert!(v.iter().all(|x| x.check != CheckType::Speed), "tick {tick}: {:?}", v);
            vy = (vy - 0.08) * 0.98;
        }
        assert!(y > 64.10 && y < 64.15);
        assert!(engine.players.get(&jumper).unwrap().lock().prev_supported_last);
        z += 0.38;
        let v12 = engine.check_movement(jumper, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &flat, 600, 12);
        assert!(v12.iter().all(|x| x.check != CheckType::Speed));
        z += 0.47;
        let v13 = engine.check_movement(jumper, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &flat, 650, 13);
        assert!(v13.iter().all(|x| x.check != CheckType::Speed));
        assert!(engine.players.get(&jumper).unwrap().lock().speed_buffer.abs() < 1e-9);

        // 7. on_ignored_dig_start, stale teleport confirm (>0.1), and reset_on_teleport invariants.
        let mut wool_blocks = StdMap::new();
        let wool_pos = BlockPos::new(1, 64, 1);
        wool_blocks.insert(wool_pos, BlockState::new(block::WOOL, 0));
        let wool_world = map_world(wool_blocks);
        let dig_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.on_ignored_dig_start(dig_p, wool_pos, 1000);
        assert!(engine
            .check_dig(dig_p, "world", wool_pos, dig_status::FINISH, 2, &wool_world, 1200, 24)
            .is_empty());
        assert!(engine.players.get(&dig_p).unwrap().lock().fastbreak_buffer.abs() < 1e-9);

        let dest = Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true);
        engine.on_player_teleport(dig_p, "world", dest);
        engine.on_teleport_confirm_with_loc(dig_p, 1, Some(Location::new(50.7, 64.0, 50.5, 0.0, 0.0, true)));
        assert!(engine.has_pending_teleport(dig_p));
        engine.on_teleport_confirm_with_loc(dig_p, 2, Some(Location::new(50.55, 64.0, 50.5, 0.0, 0.0, true)));
        assert!(!engine.has_pending_teleport(dig_p));

        {
            let entry = engine.players.get(&dig_p).unwrap();
            let mut d = entry.lock();
            d.push_position_sample_with_window("world", dest, 2000, 1000);
            d.click_history.push_back((10, 2000));
            d.timer_balance_ms = 50.0;
            d.reset_on_teleport("world", Location::new(60.5, 64.0, 60.5, 0.0, 0.0, true));
            assert!(!d.position_history.is_empty());
            assert!((d.timer_balance_ms - (-150.0)).abs() < 1e-6);
            assert!(d.click_history.is_empty());

            d.timer_balance_ms = -400.0;
            d.reset_on_teleport("world", Location::new(70.5, 64.0, 70.5, 0.0, 0.0, true));
            assert!((d.timer_balance_ms - (-400.0)).abs() < 1e-6);

            d.reset_on_teleport("arena_2", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
            assert!(d.position_history.is_empty());
        }
    }
}
