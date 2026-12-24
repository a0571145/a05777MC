//! Multi-arena manager implementing [`BedwarsApi`], config loader, and deadlock-free event router.

use crate::arena::{
    ArenaNpcRole, ArenaRuntime, BlockBreakPlan, BlockPlaceOutcome, DeferredEffect,
    ExtensionHooks, InventoryClickPlan, PendingGeneratorSpawn, PickupPlan, ShopPurchaseCommitPlan,
};
use crate::shop::{
    build_shop_categories_localized, default_quick_buy_slots, give_currency_chunks,
    grant_spawn_kit_with_upgrades, handle_quick_buy_editor_click, is_locked_bedwars_item,
    open_quick_buy_editor_gui_state, play_shop_feedback_sound, OpenShopView, PlayerGearState,
    QUICK_BUY_EDITOR_WINDOW_ID, QUICK_BUY_SLOTS,
};
use crate::special_items::{classify_special_item, try_custom_special_item};
use crate::stats::FileStatsStorage;
use crate::upgrades::PendingTrapTrigger;
use anyhow::bail;
use parking_lot::{Mutex, RwLock};
use a05777mc_bedwars_api::{
    ArenaConfig, ArenaId, ArenaSnapshot, ArenaState, BedwarsApi, BedwarsGlobalConfig, BedwarsMode,
    BedwarsGeneratorSpawnEvent, BedwarsPlayerJoinArenaEvent, BedwarsPlayerStats,
    BedwarsReconnectEvent, BedwarsShopPurchaseEvent, BedwarsSpecialItemUseEvent,
    BedwarsTrapTriggerEvent, BedwarsUpgradePurchaseEvent, CosmeticHook,
    CustomTrapHandler, ForgeRatesOverride, KillCause, LeaderboardEntry, LeaderboardMetric,
    PartyHook, PlaceholderProvider, ScoreboardProvider, ShopCategoryProvider, ShopItemDef,
    SpecialItemHandler, SpecialItemKind, StatsStorageBackend, TeamColor, TeamUpgradeHandler,
};
use a05777mc_plugin::{
    AuthApi, Cancellable, DamageCause, EventBus, ServerHandle, ServiceRegistry,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, Direction, EntityId, GameMode, ItemStack, Location,
    ServerLanguage,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Lightweight per-player routing metadata cached in `player_index` so hot-path movement checks
/// can short-circuit `to.y >= void_y` without locking `ArenaRuntime` or cloning global config.
#[derive(Clone, Debug)]
struct PlayerArenaEntry {
    arena_id: ArenaId,
    team: Option<TeamColor>,
    void_y: f64,
}

/// Multi-arena coordinator implementing [`BedwarsApi`] and routing player/world events.
///
/// Lock discipline (strict total order, zero deadlocks):
/// 0. `membership_lock` — serializes membership transitions (`join_arena`, `rejoin_arena`,
///    `spectate_arena`, `leave_arena`, `on_player_quit`, `set_arena_enabled`, `reload_arenas`
///    evictions); NEVER held across `EventBus::fire` or `execute_effects`.
/// 1. `arenas` — only held long enough to look up/clone `Arc<Mutex<ArenaRuntime>>` or insert/remove.
/// 2. `arena_arc: Mutex<ArenaRuntime>` — per-arena runtime state lock.
/// 3. Leaf `RwLock`s (`snapshot_cache`, `player_index`, `reconnect_index`, `player_transfer_seq`,
///    `hooks`, `global`, `config_root`, `services`, `lobby_quick_buy_views`, `disk_loaded_arenas`) — updated
///    immediately while still holding `arena_arc.lock()` so stale out-of-order cache updates can
///    never corrupt indexes, and never nested with one another or calling back into levels 0–2.
/// - Re-entrant calls (`ServerHandle::transfer_player_world`, `ServerHandle::damage_player`,
///   `CosmeticHook`, and non-cancellable `EventBus::fire`) are deferred into [`DeferredEffect`]s
///   and executed only after every lock is released.
pub struct BedwarsManager {
    pub global: RwLock<Arc<BedwarsGlobalConfig>>,
    membership_lock: Mutex<()>,
    arenas: RwLock<HashMap<ArenaId, Arc<Mutex<ArenaRuntime>>>>,
    disk_loaded_arenas: RwLock<HashSet<ArenaId>>,
    snapshot_cache: RwLock<HashMap<ArenaId, ArenaSnapshot>>,
    player_index: RwLock<HashMap<Uuid, PlayerArenaEntry>>,
    reconnect_index: RwLock<HashMap<Uuid, ArenaId>>,
    transfer_seq_counter: AtomicU64,
    player_transfer_seq: RwLock<HashMap<Uuid, u64>>,
    hooks: Arc<RwLock<ExtensionHooks>>,
    file_stats: Arc<FileStatsStorage>,
    events: Arc<EventBus>,
    server: Arc<dyn ServerHandle>,
    services: RwLock<Option<Arc<ServiceRegistry>>>,
    config_root: RwLock<PathBuf>,
    lobby_quick_buy_views: RwLock<HashMap<Uuid, OpenShopView>>,
    tick_subcounter: AtomicU64,
    arena_phase_counter: AtomicU64,
}

impl BedwarsManager {
    /// Creates a new [`BedwarsManager`] loading global + arena configs when present.
    pub fn new(
        global: BedwarsGlobalConfig,
        file_stats: Arc<FileStatsStorage>,
        events: Arc<EventBus>,
        server: Arc<dyn ServerHandle>,
    ) -> Self {
        let hooks = Arc::new(RwLock::new(ExtensionHooks::new(Arc::clone(&file_stats))));
        Self {
            global: RwLock::new(Arc::new(global)),
            membership_lock: Mutex::new(()),
            arenas: RwLock::new(HashMap::new()),
            disk_loaded_arenas: RwLock::new(HashSet::new()),
            snapshot_cache: RwLock::new(HashMap::new()),
            player_index: RwLock::new(HashMap::new()),
            reconnect_index: RwLock::new(HashMap::new()),
            transfer_seq_counter: AtomicU64::new(0),
            player_transfer_seq: RwLock::new(HashMap::new()),
            hooks,
            file_stats,
            events,
            server,
            services: RwLock::new(None),
            config_root: RwLock::new(PathBuf::from(".")),
            lobby_quick_buy_views: RwLock::new(HashMap::new()),
            tick_subcounter: AtomicU64::new(0),
            arena_phase_counter: AtomicU64::new(0),
        }
    }

    /// Attaches the shared [`ServiceRegistry`] so arena entry points can enforce cross-plugin
    /// guards such as [`AuthApi::is_locked`].
    pub fn set_services(&self, services: Arc<ServiceRegistry>) {
        *self.services.write() = Some(services);
    }

    fn is_auth_locked(&self, player_uuid: Uuid) -> bool {
        let Some(services) = self.services.read().clone() else {
            return false;
        };
        services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|auth| auth.is_locked(player_uuid))
    }

    #[inline]
    fn global_cfg(&self) -> Arc<BedwarsGlobalConfig> {
        Arc::clone(&self.global.read())
    }

    /// Synchronously flushes any dirty BedWars player stats JSON to disk immediately.
    pub fn flush_stats(&self) -> anyhow::Result<bool> {
        self.file_stats.flush_now()
    }

    /// Sets the base directory used to resolve relative `config/bedwars/` paths.
    pub fn set_config_root(&self, root: impl Into<PathBuf>) {
        *self.config_root.write() = root.into();
    }

    /// Loads `config/bedwars/bedwars.toml` (if present) and all `arenas/*.toml`.
    pub fn load_from_disk(&self) -> anyhow::Result<usize> {
        let root = self.config_root.read().clone();
        let global_path = root.join("config/bedwars/bedwars.toml");
        if global_path.is_file() {
            let raw = std::fs::read_to_string(&global_path)?;
            let parsed: BedwarsGlobalConfig = toml::from_str(&raw)?;
            *self.global.write() = Arc::new(parsed);
        }
        self.reload_arenas()
    }

    fn get_arena_arc(&self, arena_id: &str) -> Option<Arc<Mutex<ArenaRuntime>>> {
        self.arenas.read().get(arena_id).cloned()
    }

    fn arena_arc_for_player(&self, uuid: Uuid) -> Option<Arc<Mutex<ArenaRuntime>>> {
        let arena_id = self.player_index.read().get(&uuid)?.arena_id.clone();
        self.get_arena_arc(&arena_id)
    }

    fn next_transfer_seq(&self, uuid: Uuid) -> u64 {
        let seq = self.transfer_seq_counter.fetch_add(1, Ordering::Relaxed) + 1;
        self.player_transfer_seq.write().insert(uuid, seq);
        seq
    }

    fn is_current_transfer_seq(&self, uuid: Uuid, seq: u64) -> bool {
        self.player_transfer_seq
            .read()
            .get(&uuid)
            .copied()
            .unwrap_or(0)
            == seq
    }

    /// Updates leaf caches (`snapshot_cache`, `player_index`, `reconnect_index`) incrementally
    /// based on `ArenaRuntime`'s dirty flags and stamps monotonic per-player transfer sequences
    /// **while still holding `arena_arc.lock()`**, returning only [`DeferredEffect`]s to be
    /// executed after dropping all locks.
    fn sync_caches_and_take_effects(
        &self,
        arena: &mut ArenaRuntime,
        schedule: &a05777mc_bedwars_api::PhaseScheduleConfig,
    ) -> Vec<DeferredEffect> {
        let (dirty_membership, dirty_snapshot) = arena.take_dirty_flags();

        if dirty_snapshot {
            let snapshot = arena.snapshot(schedule);
            self.snapshot_cache
                .write()
                .insert(arena.config.id.clone(), snapshot);
        }

        if dirty_membership {
            let arena_id = arena.config.id.clone();
            let void_y = arena.config.void_y;
            let (prev_players, prev_disc) = arena.take_last_indexed();
            let cur_players = arena.player_assignments();
            let cur_disc = arena.disconnected_uuids();

            {
                let mut idx = self.player_index.write();
                for (old_uid, _) in &prev_players {
                    if !arena.contains_player(*old_uid)
                        && idx.get(old_uid).is_some_and(|e| e.arena_id == arena_id)
                    {
                        idx.remove(old_uid);
                    }
                }
                for &(uid, team) in &cur_players {
                    idx.insert(
                        uid,
                        PlayerArenaEntry {
                            arena_id: arena_id.clone(),
                            team,
                            void_y,
                        },
                    );
                }
            }

            if !prev_disc.is_empty() || !cur_disc.is_empty() {
                let mut ridx = self.reconnect_index.write();
                for old_uid in &prev_disc {
                    if !arena.has_reconnect(*old_uid)
                        && ridx.get(old_uid).is_some_and(|aid| aid == &arena_id)
                    {
                        ridx.remove(old_uid);
                    }
                }
                for &uid in &cur_disc {
                    ridx.insert(uid, arena_id.clone());
                }
            }

            arena.set_last_indexed(cur_players, cur_disc);
        }

        let epoch_bumps = arena.take_transfer_epoch_bumps();
        let mut effects = arena.take_effects();

        for uid in epoch_bumps {
            let _ = self.next_transfer_seq(uid);
        }
        for effect in &mut effects {
            if let DeferredEffect::TransferWorld { uuid, seq, .. } = effect {
                *seq = self.next_transfer_seq(*uuid);
            }
        }
        effects
    }

    fn remove_arena_from_caches(&self, arena_id: &str) {
        self.snapshot_cache.write().remove(arena_id);
        self.player_index
            .write()
            .retain(|_, entry| entry.arena_id != arena_id);
        self.reconnect_index
            .write()
            .retain(|_, aid| aid != arena_id);
    }

    fn execute_effects(&self, effects: Vec<DeferredEffect>) {
        for effect in effects {
            match effect {
                DeferredEffect::TransferWorld {
                    uuid,
                    world,
                    location,
                    gamemode,
                    clear_inv,
                    health,
                    grant_kit,
                    arena_id,
                    only_in_lobby_state,
                    seq,
                } => {
                    let is_valid = || -> bool {
                        if seq != 0 && !self.is_current_transfer_seq(uuid, seq) {
                            return false;
                        }
                        if only_in_lobby_state {
                            let still_lobby = arena_id.as_deref().is_some_and(|aid| {
                                self.player_arena(uuid).as_deref() == Some(aid)
                                    && self.snapshot_cache.read().get(aid).is_some_and(|s| {
                                        matches!(s.state, ArenaState::Waiting | ArenaState::Starting)
                                    })
                            });
                            if !still_lobby {
                                return false;
                            }
                        }
                        true
                    };
                    if !is_valid() {
                        continue;
                    }
                    self.server.anticheat_exempt_ticks(uuid, 40);
                    if clear_inv {
                        self.server.clear_inventory(uuid);
                        self.server.close_window(uuid, 0);
                        self.server.clear_inventory(uuid);
                    }
                    // Guarantee no player ever enters a destination world (e.g. `bw_lobby` or a
                    // new match) still flagged invisible from a BedWars invisibility potion.
                    if self.server.get_player(uuid).is_some_and(|p| p.invisible) {
                        self.server.set_invisible(uuid, false);
                    }
                    // Determine whether gamemode must be applied BEFORE `transfer_player_world`:
                    // - Entering as `Spectator`: must be `Spectator` before spawning in arena.
                    // - Returning to a non-waiting destination in `Adventure` (e.g. `bw_lobby`):
                    //   switch to `Adventure` before transfer so destination viewers never receive
                    //   `PlayerInfoUpdate(Spectator)` + `SpawnPlayer` (translucent/head-only on
                    //   1.21.4) and cross-world `Respawn` packets carry `Adventure` immediately.
                    // - Leaving `Spectator` for any other non-Spectator target (waiting lobby or
                    //   `start_match` fallback `Survival`): exit `Spectator` via safe `Adventure`
                    //   before transfer (never granting `Survival` block-breaking in the old world),
                    //   then apply the final target gamemode after transfer once `is_valid()`.
                    let pre_gamemode = match gamemode {
                        Some(GameMode::Spectator) => Some(GameMode::Spectator),
                        Some(GameMode::Adventure) if !only_in_lobby_state => {
                            Some(GameMode::Adventure)
                        }
                        Some(_)
                            if self
                                .server
                                .get_player(uuid)
                                .is_some_and(|p| p.gamemode == GameMode::Spectator) =>
                        {
                            Some(GameMode::Adventure)
                        }
                        _ => None,
                    };
                    if let Some(pre_gm) = pre_gamemode {
                        if !is_valid() {
                            continue;
                        }
                        let _ = self.server.set_gamemode(uuid, pre_gm);
                    }
                    if !is_valid() {
                        continue;
                    }
                    self.server.transfer_player_world(uuid, &world, location);
                    // Re-verify transfer sequence after world transfer so a stale waiting transfer
                    // can never overwrite gamemode/inventory if `start_match` ran concurrently.
                    // Note: pre-transfer clear (above) already wiped arena inventory & cursor;
                    // do NOT clear again after `transfer_player_world`, or we would wipe the
                    // lobby hotbar equipped synchronously by `LobbyPlugin` on `PlayerWorldChangeEvent`.
                    if !is_valid() {
                        continue;
                    }
                    if let Some(gm) = gamemode {
                        let needs_post_gm = match pre_gamemode {
                            Some(pre) if pre == gm => self
                                .server
                                .get_player(uuid)
                                .is_some_and(|p| p.gamemode != gm),
                            _ => true,
                        };
                        if needs_post_gm {
                            let _ = self.server.set_gamemode(uuid, gm);
                        }
                    }
                    if let Some((hp, food)) = health {
                        self.server.set_health(uuid, hp, food);
                    }
                    if let Some((team, gear, sharp, prot)) = grant_kit {
                        grant_spawn_kit_with_upgrades(
                            self.server.as_ref(),
                            uuid,
                            team,
                            &gear,
                            sharp,
                            prot,
                        );
                    }
                }
                DeferredEffect::DamagePlayer {
                    uuid,
                    amount,
                    attacker,
                    cause,
                } => {
                    self.server.damage_player(uuid, amount, attacker, cause);
                }
                DeferredEffect::CosmeticKill {
                    hook,
                    arena_id,
                    killer,
                    victim,
                    loc,
                    is_final,
                } => {
                    hook.on_kill_effect(
                        &arena_id,
                        killer,
                        victim,
                        loc,
                        is_final,
                        self.server.as_ref(),
                    );
                }
                DeferredEffect::CosmeticBedBreak {
                    hook,
                    arena_id,
                    breaker,
                    team,
                    loc,
                } => {
                    hook.on_bed_break_effect(
                        &arena_id,
                        breaker,
                        team,
                        loc,
                        self.server.as_ref(),
                    );
                }
                DeferredEffect::CosmeticVictory {
                    hook,
                    arena_id,
                    winners,
                    world,
                } => {
                    hook.on_victory_dance(&arena_id, &winners, &world, self.server.as_ref());
                }
                DeferredEffect::ArenaStateChange(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::GameStart(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::GameEnd(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::PlayerLeave(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::PlayerKill(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::PlayerRespawn(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::TeamEliminated(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::GeneratorUpgrade(mut ev) => {
                    self.events.fire(&mut ev);
                }
                DeferredEffect::ArenaReset(mut ev) => {
                    self.events.fire(&mut ev);
                }
            }
        }
    }

    fn with_player_arena<F, R>(&self, uuid: Uuid, f: F) -> Option<R>
    where
        F: FnOnce(&mut ArenaRuntime, &BedwarsGlobalConfig) -> R,
    {
        let arena_arc = self.arena_arc_for_player(uuid)?;
        let global = self.global_cfg();
        let (result, effects) = {
            let mut arena = arena_arc.lock();
            if !arena.contains_player(uuid) {
                return None;
            }
            let result = f(&mut arena, &global);
            let effects = self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
            (result, effects)
        };
        self.execute_effects(effects);
        Some(result)
    }

    /// Leaves whichever arena `player_uuid` is currently in while caller ALREADY holds `membership_lock`.
    /// Returns `Some(effects)` if the player was in an arena, or `None` otherwise.
    fn leave_current_arena_locked(
        &self,
        player_uuid: Uuid,
        is_disconnect: bool,
        global: &BedwarsGlobalConfig,
    ) -> Option<Vec<DeferredEffect>> {
        let arena_arc = self.arena_arc_for_player(player_uuid)?;
        let mut arena = arena_arc.lock();
        if !arena.contains_player(player_uuid) {
            return None;
        }
        arena.leave_player(
            player_uuid,
            is_disconnect,
            global,
            &self.hooks,
            self.server.as_ref(),
        );
        Some(self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule))
    }

    /// Stops and rolls back every active arena and flushes all pending stats to disk (called on plugin disable).
    pub fn shutdown_reset_all(&self) {
        let global = self.global_cfg();
        let arena_arcs: Vec<Arc<Mutex<ArenaRuntime>>> =
            self.arenas.read().values().cloned().collect();
        for arena_arc in arena_arcs {
            let effects = {
                let mut arena = arena_arc.lock();
                if !arena.is_idle() || !matches!(arena.state, ArenaState::Waiting | ArenaState::Disabled)
                {
                    arena.force_stop(&global, &self.hooks, self.server.as_ref());
                }
                arena.despawn_static_entities(self.server.as_ref());
                self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule)
            };
            self.execute_effects(effects);
        }
        self.lobby_quick_buy_views.write().clear();
        self.file_stats.stop_and_flush();
    }

    fn dispatch_generator_spawns(
        &self,
        arena_arc: &Arc<Mutex<ArenaRuntime>>,
        spawns: Vec<PendingGeneratorSpawn>,
    ) {
        if spawns.is_empty() {
            return;
        }
        if arena_arc.lock().state != ArenaState::Playing {
            return;
        }
        let mut spawned_eids: Vec<(String, EntityId)> = Vec::new();
        let mut forge_split_eids: Vec<(EntityId, TeamColor, i8)> = Vec::new();
        for pending in spawns {
            let mut ev = BedwarsGeneratorSpawnEvent {
                arena_id: pending.arena_id,
                generator_type: pending.generator_type,
                team: pending.team,
                location: pending.location,
                item: pending.item.clone(),
                cancelled: false,
            };
            self.events.fire(&mut ev);
            if ev.cancelled || ev.item.is_empty() {
                continue;
            }
            let spawned_count = ev.item.count;
            // Always spawn physical drops so players get crisp CollectItem pickup animations/sounds
            // and forge splitting is tracked strictly by spawned entity ID + exact spawned count (anti-dupe).
            let eid = self
                .server
                .spawn_dropped_item(&pending.world, ev.location, ev.item);
            if eid.0 != 0 {
                spawned_eids.push((pending.world.clone(), eid));
                if let Some(team) = pending.team {
                    forge_split_eids.push((eid, team, spawned_count));
                }
            }
        }
        if !spawned_eids.is_empty() || !forge_split_eids.is_empty() {
            let still_playing = {
                let mut arena = arena_arc.lock();
                if arena.state == ArenaState::Playing {
                    let eids_only: Vec<EntityId> = spawned_eids.iter().map(|(_, e)| *e).collect();
                    if !eids_only.is_empty() {
                        arena.record_spawned_entities(&eids_only);
                    }
                    for (eid, team, count) in forge_split_eids {
                        arena.record_forge_split_entity(eid, team, count);
                    }
                    true
                } else {
                    false
                }
            };
            if !still_playing {
                for (world, eid) in spawned_eids {
                    self.server.despawn_entity(&world, eid);
                }
            }
        }
    }

    fn dispatch_trap_triggers(
        &self,
        arena_arc: &Arc<Mutex<ArenaRuntime>>,
        candidates: Vec<PendingTrapTrigger>,
    ) {
        for cand in candidates {
            let mut ev = BedwarsTrapTriggerEvent {
                arena_id: cand.arena_id.clone(),
                target_team: cand.target_team,
                intruder_uuid: cand.intruder_uuid,
                trap: cand.trap.clone(),
                cancelled: false,
            };
            self.events.fire(&mut ev);
            if ev.cancelled {
                continue;
            }
            let global = self.global_cfg();
            let (custom_to_run, effects) = {
                let mut arena = arena_arc.lock();
                let res = arena.commit_trap_trigger_under_lock(
                    &cand,
                    &self.hooks,
                    self.server.as_ref(),
                );
                let effects = self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                (res, effects)
            };
            self.execute_effects(effects);
            if let Some(custom_handler) = custom_to_run {
                let _ = custom_handler.on_trigger(
                    &cand.arena_id,
                    cand.target_team,
                    cand.intruder_uuid,
                    &cand.defenders,
                    self.server.as_ref(),
                );
            }
        }
    }

    /// Advances all arenas by 1 server tick (20 Hz fast tick + staggered 1 Hz every 20 ticks).
    pub fn tick(&self) {
        let count = self
            .tick_subcounter
            .fetch_add(1, Ordering::Relaxed)
            + 1;
        let global = self.global_cfg();

        let arena_arcs: Vec<Arc<Mutex<ArenaRuntime>>> =
            self.arenas.read().values().cloned().collect();
        let config_root = self.config_root.read().clone();

        for arena_arc in arena_arcs {
            let tick_out = {
                let mut arena = arena_arc.lock();
                if arena.is_idle() {
                    arena.tick_idle(self.server.as_ref());
                    None
                } else {
                    let is_1s = (count + arena.phase_offset()).is_multiple_of(20);
                    let (traps, mut spawns) =
                        arena.tick_fast(&global, &self.hooks, self.server.as_ref());
                    let sb_batch = if is_1s {
                        let (spawns_1s, sb) = arena.tick_1s(
                            &config_root,
                            &global,
                            &self.hooks,
                            self.server.as_ref(),
                        );
                        spawns.extend(spawns_1s);
                        sb
                    } else {
                        None
                    };
                    let effects =
                        self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                    Some((effects, traps, spawns, sb_batch))
                }
            };
            if let Some((effects, traps, spawns, sb_batch)) = tick_out {
                self.execute_effects(effects);
                self.dispatch_trap_triggers(&arena_arc, traps);
                self.dispatch_generator_spawns(&arena_arc, spawns);
                if let Some(batch) = sb_batch {
                    ArenaRuntime::render_scoreboard_batch(&batch, self.server.as_ref());
                }
            }
        }
    }

    /// Routes player disconnect events (allowing reconnect grace when bed is alive).
    pub fn on_player_quit(&self, uuid: Uuid) {
        let global = self.global_cfg();
        let effects = {
            let _guard = self.membership_lock.lock();
            self.lobby_quick_buy_views.write().remove(&uuid);
            self.player_transfer_seq.write().remove(&uuid);
            self.leave_current_arena_locked(uuid, true, &global)
        };
        if let Some(effects) = effects {
            self.execute_effects(effects);
        }
    }

    /// Routes movement updates for void-kill / waiting-lobby void rescue checks.
    /// Returns `true` if `PlayerMoveEvent` should be cancelled to avoid overwriting teleport.
    pub fn on_player_move(&self, uuid: Uuid, to: Location) -> bool {
        // Fast-path: check `to.y >= void_y` from `player_index` BEFORE locking `ArenaRuntime`,
        // cloning `BedwarsGlobalConfig`, calling `server.player_world()`, or syncing caches!
        let arena_id = {
            let idx = self.player_index.read();
            let Some(entry) = idx.get(&uuid) else {
                return false;
            };
            if to.y >= entry.void_y {
                return false;
            }
            entry.arena_id.clone()
        };
        let Some(arena_arc) = self.get_arena_arc(&arena_id) else {
            return false;
        };
        let global = self.global_cfg();
        let (result, effects) = {
            let mut arena = arena_arc.lock();
            if !arena.contains_player(uuid) {
                return false;
            }
            let result =
                arena.handle_player_move(uuid, to, &global, &self.hooks, self.server.as_ref());
            let effects = self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
            (result, effects)
        };
        self.execute_effects(effects);
        result
    }

    /// Routes block break events; returns `true` if the break should be cancelled.
    pub fn on_block_break(
        &self,
        uuid: Uuid,
        pos: BlockPos,
        previous_state: BlockState,
    ) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let global = self.global_cfg();
        let cand_opt = {
            let mut arena = arena_arc.lock();
            if !arena.contains_player(uuid) {
                return false;
            }
            match arena.prepare_block_break(uuid, pos, previous_state, self.server.as_ref()) {
                BlockBreakPlan::Reject => return true,
                BlockBreakPlan::AllowPlaced => {
                    let effects =
                        self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                    drop(arena);
                    self.execute_effects(effects);
                    return false;
                }
                BlockBreakPlan::NeedsBedEvent(cand) => cand,
            }
        };

        let mut ev = cand_opt.event;
        self.events.fire(&mut ev);
        if ev.is_cancelled() {
            return true;
        }

        let (ok, effects) = {
            let mut arena = arena_arc.lock();
            let ok = arena.commit_bed_break(
                uuid,
                cand_opt.team,
                &global,
                &self.hooks,
                self.server.as_ref(),
            );
            let effects = self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
            (ok, effects)
        };
        self.execute_effects(effects);
        !ok
    }

    /// Routes block place events; returns `true` if the placement should be cancelled.
    pub fn on_block_place(&self, uuid: Uuid, pos: BlockPos, new_state: BlockState) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let outcome = {
            let mut arena = arena_arc.lock();
            if !arena.contains_player(uuid) {
                return false;
            }
            arena.prepare_block_place(uuid, pos, new_state, self.server.as_ref())
        };
        match outcome {
            BlockPlaceOutcome::Allowed => false,
            BlockPlaceOutcome::Rejected => true,
            BlockPlaceOutcome::NeedsSpecialEvent {
                kind,
                pos,
                block_loc,
                prev_state,
            } => {
                let mut ev = BedwarsSpecialItemUseEvent {
                    arena_id: self.player_arena(uuid).unwrap_or_default(),
                    player_uuid: uuid,
                    kind,
                    location: block_loc,
                    cancelled: false,
                };
                self.events.fire(&mut ev);
                if ev.cancelled {
                    return true;
                }
                arena_arc.lock().commit_special_block_place(
                    uuid,
                    pos,
                    kind,
                    prev_state,
                    self.server.as_ref(),
                )
            }
        }
    }

    /// Routes NPC right-click interactions (`ItemShop` / `TeamUpgrades`), enforcing `<= 6.5` block reach.
    pub fn on_interact_entity(&self, uuid: Uuid, target_entity_id: EntityId) -> bool {
        self.with_player_arena(uuid, |arena, _global| {
            if arena.is_spectator(uuid) {
                return false;
            }
            let Some((role, npc_loc)) = arena.npc_info(target_entity_id) else {
                return false;
            };
            let within_reach = self.server.get_player(uuid).is_some_and(|snap| {
                snap.world == arena.config.world_name
                    && snap.location.distance_squared(&npc_loc) <= 6.5 * 6.5
            });
            if !within_reach {
                let _ = self.server.send_message(
                    uuid,
                    ChatComponent::from_legacy_str(self.language().tr(
                        "§c距离商人过远，请靠近后再交互！",
                        "§cYou are too far from the shopkeeper! Move closer.",
                    )),
                );
                return true;
            }
            match role {
                ArenaNpcRole::ItemShop => {
                    let _ = arena.open_shop(uuid, &self.hooks, self.server.as_ref());
                }
                ArenaNpcRole::TeamUpgrades => {
                    let _ = arena.open_upgrades(uuid, &self.hooks, self.server.as_ref());
                }
            }
            true
        })
        .unwrap_or(false)
    }

    /// Routes left-click entity attacks (Fireball deflection, Bedbug/Dream Defender combat, NPC click).
    pub fn on_interact_entity_attack(&self, uuid: Uuid, target_entity_id: EntityId) -> bool {
        self.with_player_arena(uuid, |arena, _global| {
            arena.handle_entity_attack(uuid, target_entity_id, &self.hooks, self.server.as_ref())
        })
        .unwrap_or(false)
    }

    /// Routes authentic completed consumption (`PlayerItemConsumeEvent`) for Golden Apple,
    /// Speed/Jump/Invisibility Potions, and Magic Milk.
    /// Returns `true` when BedWars handled & consumed the item (cancelling core double-consumption)
    /// or when the player is in an arena but not alive in [`ArenaState::Playing`].
    pub fn on_player_item_consume(&self, uuid: Uuid, slot: usize, item: &ItemStack) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let prep_status = {
            let arena = arena_arc.lock();
            if !arena.contains_player(uuid) {
                return false;
            }
            if arena.state != ArenaState::Playing || !arena.is_alive_player(uuid) {
                return true;
            }
            arena.prepare_special_interact(uuid, self.server.as_ref())
        };
        let Some(kind) = classify_special_item(item) else {
            return false;
        };
        if !matches!(
            kind,
            SpecialItemKind::GoldenApple
                | SpecialItemKind::SpeedPotion
                | SpecialItemKind::JumpPotion
                | SpecialItemKind::InvisibilityPotion
                | SpecialItemKind::MagicMilk
        ) {
            return false;
        }
        let Some(prep) = prep_status else {
            return true;
        };
        let mut ev = BedwarsSpecialItemUseEvent {
            arena_id: prep.arena_id,
            player_uuid: uuid,
            kind,
            location: prep.location,
            cancelled: false,
        };
        self.events.fire(&mut ev);
        if ev.cancelled {
            return true;
        }
        let global = self.global_cfg();
        let (cancel, effects) = {
            let mut arena = arena_arc.lock();
            let cancel = if arena.contains_player(uuid)
                && (arena.state != ArenaState::Playing || !arena.is_alive_player(uuid))
            {
                true
            } else {
                arena.execute_consumable_with_damage(
                    uuid,
                    kind,
                    slot,
                    item.item_id,
                    Some(item.damage),
                    self.server.as_ref(),
                )
            };
            let effects = self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
            (cancel, effects)
        };
        self.execute_effects(effects);
        cancel
    }

    /// Prevents dropping locked permanent BedWars gear (wooden sword, pickaxes, axes, shears,
    /// armor, compass) and blocks item drops outside active gameplay.
    pub fn on_player_drop_item(&self, uuid: Uuid, item: &ItemStack) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let arena = arena_arc.lock();
        if !arena.contains_player(uuid) {
            return false;
        }
        if arena.state != ArenaState::Playing || arena.is_spectator(uuid) {
            return true;
        }
        is_locked_bedwars_item(item.item_id)
    }

    /// Routes right-click item interactions (Fireball, Bridge Egg, Ender Pearl, Water Bucket, etc.).
    pub fn on_player_interact(&self, uuid: Uuid, item: Option<&ItemStack>) -> bool {
        self.on_player_interact_with_block(uuid, item, None, None)
    }

    /// Routes right-click item interactions with optional clicked block/face context.
    pub fn on_player_interact_with_block(
        &self,
        uuid: Uuid,
        item: Option<&ItemStack>,
        clicked_block: Option<BlockPos>,
        face: Option<Direction>,
    ) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        if let Some(pos) = clicked_block {
            let (cancel_container, is_container) = {
                let arena = arena_arc.lock();
                (
                    arena.should_cancel_container_interact_with_item(
                        uuid,
                        pos,
                        item,
                        self.server.as_ref(),
                    ),
                    arena.is_container_block(pos, self.server.as_ref()),
                )
            };
            if cancel_container {
                return true;
            }
            // Opening an allowed chest / ender chest while not sneaking must NOT fire a held special item,
            // and clears any stale BedWars GUI tracking so locked-gear container guards always apply.
            if is_container && !self.server.is_player_sneaking(uuid) {
                arena_arc.lock().handle_inventory_close(uuid);
                return false;
            }
        }
        let Some(stack) = item else { return false };
        let prep = {
            let arena = arena_arc.lock();
            arena.prepare_special_interact(uuid, self.server.as_ref())
        };
        let Some(prep) = prep else {
            return false;
        };

        let custom_handlers = self.hooks.read().special_item_handlers.clone();
        if let Some(consumed) = try_custom_special_item(
            &prep.arena_id,
            uuid,
            prep.team,
            prep.location,
            stack,
            &custom_handlers,
            &self.events,
            self.server.as_ref(),
        ) {
            if consumed {
                crate::arena::consume_held_item_matching(
                    self.server.as_ref(),
                    uuid,
                    prep.held_slot,
                    stack.item_id,
                    Some(stack.damage),
                );
            }
            return true;
        }

        // Empty Bucket (`325`): scoop placed water source (`9:0`) -> Water Bucket (`326`)
        if stack.item_id == 325 {
            let global = self.global_cfg();
            let (ok, effects) = {
                let mut arena = arena_arc.lock();
                let ok = arena.execute_empty_bucket(
                    uuid,
                    clicked_block,
                    face,
                    prep.held_slot,
                    self.server.as_ref(),
                );
                let effects =
                    self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                (ok, effects)
            };
            self.execute_effects(effects);
            return ok;
        }

        // Ender Pearl (`368`): fire cancellable BedwarsSpecialItemUseEvent(EnderPearl), then launch entity
        if stack.item_id == 368 {
            let mut ev = BedwarsSpecialItemUseEvent {
                arena_id: prep.arena_id,
                player_uuid: uuid,
                kind: SpecialItemKind::EnderPearl,
                location: prep.location,
                cancelled: false,
            };
            self.events.fire(&mut ev);
            if ev.cancelled {
                return true;
            }
            let global = self.global_cfg();
            let (ok, effects) = {
                let mut arena = arena_arc.lock();
                let ok = arena.execute_ender_pearl(
                    uuid,
                    prep.location,
                    prep.held_slot,
                    self.server.as_ref(),
                );
                let effects =
                    self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                (ok, effects)
            };
            self.execute_effects(effects);
            return ok;
        }

        // Water Bucket (`326`): fire cancellable BedwarsSpecialItemUseEvent(WaterBucket), then place + flow
        if stack.item_id == 326 {
            if clicked_block.is_none() || face.is_none() {
                return false;
            }
            let mut ev = BedwarsSpecialItemUseEvent {
                arena_id: prep.arena_id,
                player_uuid: uuid,
                kind: SpecialItemKind::WaterBucket,
                location: prep.location,
                cancelled: false,
            };
            self.events.fire(&mut ev);
            if ev.cancelled {
                return true;
            }
            let global = self.global_cfg();
            let (ok, effects) = {
                let mut arena = arena_arc.lock();
                let ok = arena.execute_water_bucket(
                    uuid,
                    clicked_block,
                    face,
                    prep.held_slot,
                    self.server.as_ref(),
                );
                let effects =
                    self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                (ok, effects)
            };
            self.execute_effects(effects);
            return ok;
        }

        let Some(kind) = classify_special_item(stack) else {
            return false;
        };
        // Consumables run the authentic 32-tick eat/drink animation and complete via PlayerItemConsumeEvent!
        if matches!(
            kind,
            SpecialItemKind::GoldenApple
                | SpecialItemKind::SpeedPotion
                | SpecialItemKind::JumpPotion
                | SpecialItemKind::InvisibilityPotion
                | SpecialItemKind::MagicMilk
                | SpecialItemKind::AutoTnt
                | SpecialItemKind::PopupTower
                | SpecialItemKind::Sponge
                | SpecialItemKind::Custom
        ) {
            return false;
        }
        if kind == SpecialItemKind::Fireball && arena_arc.lock().is_fireball_on_cooldown(uuid) {
            return true;
        }
        let mut ev = BedwarsSpecialItemUseEvent {
            arena_id: prep.arena_id,
            player_uuid: uuid,
            kind,
            location: prep.location,
            cancelled: false,
        };
        self.events.fire(&mut ev);
        if ev.cancelled {
            return true;
        }

        let global = self.global_cfg();
        let (ok, effects) = {
            let mut arena = arena_arc.lock();
            let ok = arena.execute_special_item_with_damage(
                uuid,
                kind,
                prep.location,
                prep.held_slot,
                stack.item_id,
                Some(stack.damage),
                clicked_block,
                face,
                self.server.as_ref(),
            );
            let effects = self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
            (ok, effects)
        };
        self.execute_effects(effects);
        ok
    }

    /// Checks whether a ground item pickup should be cancelled (non-playing / spectator / dead).
    pub fn should_cancel_player_pickup(&self, uuid: Uuid, item: &ItemStack) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let arena = arena_arc.lock();
        if !arena.contains_player(uuid) {
            return false;
        }
        matches!(
            arena.plan_player_pickup(uuid, item, self.server.as_ref()),
            PickupPlan::Cancel
        )
    }

    /// Commits anti-dupe Hypixel forge splitting on non-cancelled pickups (called at `EventPriority::Monitor`).
    /// Only items whose `entity_id` was explicitly spawned by a team forge are split to nearby teammates,
    /// clamped strictly to the original spawned stack size so merged ground drops never duplicate currency.
    pub fn on_player_pickup_item_commit(
        &self,
        uuid: Uuid,
        entity_id: EntityId,
        item: &ItemStack,
    ) {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return;
        };
        let split = {
            let mut arena = arena_arc.lock();
            if !arena.contains_player(uuid) {
                return;
            }
            arena.commit_forge_split_pickup(uuid, entity_id, item, self.server.as_ref())
        };
        if let Some((split_targets, split_item)) = split {
            for mate in split_targets {
                self.server.give_item(mate, split_item.clone());
            }
        }
    }

    /// Combined helper checking cancellation and performing forge splitting if allowed.
    pub fn on_player_pickup_item(&self, uuid: Uuid, item: &ItemStack) -> bool {
        if self.should_cancel_player_pickup(uuid, item) {
            return true;
        }
        self.on_player_pickup_item_commit(uuid, EntityId(0), item);
        false
    }

    /// Routes chest GUI clicks inside Shop / Upgrades / Quick Buy windows (legacy `button=0, mode=0`).
    pub fn on_inventory_click(&self, uuid: Uuid, window_id: u8, slot: i16) -> bool {
        self.on_inventory_click_ex(uuid, window_id, slot, 0, 0)
    }

    /// Routes inventory & chest GUI clicks with full `(button, mode)` support (armor lock,
    /// permanent gear chest lock, hotbar `mode == 2`, Quick Buy shift-click `mode == 1`,
    /// in-place `update_chest_gui` refresh).
    pub fn on_inventory_click_ex(
        &self,
        uuid: Uuid,
        window_id: u8,
        slot: i16,
        button: i8,
        mode: i8,
    ) -> bool {
        self.on_inventory_click_with_item(uuid, window_id, slot, button, mode, None)
    }

    /// Routes inventory & chest GUI clicks including the packet `clicked_item` context so
    /// locked permanent BedWars items cannot be moved into world chests or ender chests.
    pub fn on_inventory_click_with_item(
        &self,
        uuid: Uuid,
        window_id: u8,
        slot: i16,
        button: i8,
        mode: i8,
        clicked_item: Option<&ItemStack>,
    ) -> bool {
        // Always prioritize active arena routing BEFORE checking lobby Quick Buy editor state
        // so stale lobby views can never hijack clicks once a player joins an arena!
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            if window_id == QUICK_BUY_EDITOR_WINDOW_ID {
                let view_opt = self.lobby_quick_buy_views.read().get(&uuid).cloned();
                if let Some(OpenShopView::QuickBuyEditor {
                    selected_item_id,
                    page,
                }) = view_opt
                {
                    if !(0..54).contains(&slot) || matches!(mode, 3..=6) {
                        return true;
                    }
                    let name = self.resolve_player_name(uuid);
                    let (mut stats, extra_items, extra_cats) = {
                        let g = self.hooks.read();
                        let st = g
                            .stats_storage
                            .load_stats(uuid, &name)
                            .unwrap_or_else(|_| BedwarsPlayerStats::new(uuid, &name));
                        (st, g.shop_items.clone(), g.shop_categories.clone())
                    };
                    let cats = build_shop_categories_localized(
                        uuid,
                        TeamColor::Red,
                        &PlayerGearState::default(),
                        &stats,
                        &extra_items,
                        &extra_cats,
                        self.language(),
                    );
                    let (next_view, modified) = handle_quick_buy_editor_click(
                        uuid,
                        slot as usize,
                        selected_item_id,
                        page,
                        &mut stats,
                        &cats,
                        self.server.as_ref(),
                    );
                    if modified {
                        let _ = self.hooks.read().update_stats(uuid, &name, |stored| {
                            stored.quick_buy = stats.quick_buy;
                            stored.quick_buy_customized = stats.quick_buy_customized;
                        });
                    }
                    self.lobby_quick_buy_views.write().insert(uuid, next_view);
                    return true;
                }
            }
            return false;
        };
        let plan = {
            let mut arena = arena_arc.lock();
            arena.plan_inventory_click_with_item(
                uuid,
                window_id,
                slot,
                button,
                mode,
                clicked_item,
                &self.hooks,
                self.server.as_ref(),
            )
        };
        match plan {
            InventoryClickPlan::Handled(res) => res,
            InventoryClickPlan::ShopPurchase {
                arena_id,
                item_id,
                display_name,
                currency,
                cost,
                expected_pickaxe_tier,
                expected_axe_tier,
                target_hotbar,
            } => {
                let mut ev = BedwarsShopPurchaseEvent {
                    arena_id,
                    player_uuid: uuid,
                    item_id: item_id.clone(),
                    display_name,
                    currency,
                    cost,
                    cancelled: false,
                };
                self.events.fire(&mut ev);
                if ev.cancelled {
                    play_shop_feedback_sound(self.server.as_ref(), uuid, false);
                    return true;
                }
                let global = self.global_cfg();
                let (commit_plan, effects) = {
                    let mut arena = arena_arc.lock();
                    let plan = arena.begin_shop_purchase_under_lock(
                        uuid,
                        &item_id,
                        ev.currency,
                        ev.cost,
                        expected_pickaxe_tier,
                        expected_axe_tier,
                        target_hotbar,
                        &self.hooks,
                        self.server.as_ref(),
                    );
                    let effects =
                        self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                    (plan, effects)
                };
                self.execute_effects(effects);
                if let ShopPurchaseCommitPlan::NeedsCustomProviders {
                    arena_id: live_arena_id,
                    def,
                    providers,
                } = commit_plan
                {
                    let mut provider_outcome: Option<Result<(), ()>> = None;
                    for provider in providers {
                        match provider.on_purchase(
                            &live_arena_id,
                            uuid,
                            &def.id,
                            self.server.as_ref(),
                        ) {
                            Ok(true) => {
                                provider_outcome = Some(Ok(()));
                                break;
                            }
                            Ok(false) => {}
                            Err(_) => {
                                provider_outcome = Some(Err(()));
                                break;
                            }
                        }
                    }
                    match provider_outcome {
                        Some(Ok(())) => {
                            play_shop_feedback_sound(self.server.as_ref(), uuid, true);
                            let post_effects = {
                                let mut arena = arena_arc.lock();
                                arena.refresh_open_shop(uuid, &self.hooks, self.server.as_ref());
                                self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule)
                            };
                            self.execute_effects(post_effects);
                        }
                        Some(Err(())) => {
                            let (can_refund, post_effects) = {
                                let mut arena = arena_arc.lock();
                                let alive_here = arena.state == ArenaState::Playing
                                    && arena.is_alive_player(uuid);
                                arena.refresh_open_shop(uuid, &self.hooks, self.server.as_ref());
                                let eff = self.sync_caches_and_take_effects(
                                    &mut arena,
                                    &global.phase_schedule,
                                );
                                (alive_here, eff)
                            };
                            self.execute_effects(post_effects);
                            if can_refund && ev.cost > 0 {
                                give_currency_chunks(
                                    self.server.as_ref(),
                                    uuid,
                                    ev.currency,
                                    usize::from(ev.cost),
                                );
                            }
                            play_shop_feedback_sound(self.server.as_ref(), uuid, false);
                        }
                        None => {
                            let post_effects = {
                                let mut arena = arena_arc.lock();
                                arena.finish_paid_shop_purchase_under_lock(
                                    uuid,
                                    &def,
                                    ev.currency,
                                    ev.cost,
                                    expected_pickaxe_tier,
                                    expected_axe_tier,
                                    target_hotbar,
                                    &self.hooks,
                                    self.server.as_ref(),
                                );
                                self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule)
                            };
                            self.execute_effects(post_effects);
                        }
                    }
                }
                true
            }
            InventoryClickPlan::QuickBuyShiftToggle {
                arena_id: _,
                team: _,
                username,
                gear: _,
                category_id,
                slot_idx,
                item_id,
                display_name,
            } => {
                let storage = Arc::clone(&self.hooks.read().stats_storage);
                let mut stats = storage
                    .load_stats(uuid, &username)
                    .unwrap_or_else(|_| BedwarsPlayerStats::new(uuid, &username));
                if !stats.quick_buy_customized && stats.quick_buy.is_empty() {
                    stats.quick_buy = default_quick_buy_slots();
                }
                stats.quick_buy_customized = true;

                let lang = self.language();
                if category_id == "quick_buy" {
                    stats.quick_buy.remove(&slot_idx);
                    let updated_qb = stats.quick_buy.clone();
                    let _ = self.hooks.read().update_stats(uuid, &username, |stored| {
                        stored.quick_buy = updated_qb;
                        stored.quick_buy_customized = true;
                    });
                    play_shop_feedback_sound(self.server.as_ref(), uuid, true);
                    let _ = self.server.send_message(
                        uuid,
                        ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§eRemoved '{display_name}' from Quick Buy slot #{slot_idx}.")
                        } else {
                            format!("§e已从快捷购买槽位 #{slot_idx} 移除「{display_name}」。")
                        }),
                    );
                    arena_arc
                        .lock()
                        .refresh_open_shop(uuid, &self.hooks, self.server.as_ref());
                } else if let Some(&free_slot) = QUICK_BUY_SLOTS
                    .iter()
                    .find(|s| !stats.quick_buy.contains_key(s))
                {
                    stats.quick_buy.insert(free_slot, item_id);
                    let updated_qb = stats.quick_buy.clone();
                    let _ = self.hooks.read().update_stats(uuid, &username, |stored| {
                        stored.quick_buy = updated_qb;
                        stored.quick_buy_customized = true;
                    });
                    play_shop_feedback_sound(self.server.as_ref(), uuid, true);
                    let _ = self.server.send_message(
                        uuid,
                        ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§aAdded '{display_name}' to Quick Buy slot #{free_slot}!")
                        } else {
                            format!("§a已将「{display_name}」快捷绑定至槽位 #{free_slot}！")
                        }),
                    );
                    arena_arc
                        .lock()
                        .refresh_open_shop(uuid, &self.hooks, self.server.as_ref());
                } else {
                    let mut arena = arena_arc.lock();
                    let _ = arena.open_quick_buy_editor_with_selection(
                        uuid,
                        Some(item_id),
                        &self.hooks,
                        self.server.as_ref(),
                    );
                    let _ = self.server.send_message(
                        uuid,
                        ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§eQuick Buy is full! Click any slot to replace with '{display_name}'.")
                        } else {
                            format!("§e快捷购买槽位已满，请点击任意槽位替换为「{display_name}」！")
                        }),
                    );
                }
                true
            }
            InventoryClickPlan::UpgradePurchase {
                arena_id,
                team,
                plan,
            } => {
                let mut ev = BedwarsUpgradePurchaseEvent {
                    arena_id: arena_id.clone(),
                    player_uuid: uuid,
                    team,
                    upgrade_id: plan.upgrade_id.clone(),
                    new_level: plan.next_level,
                    diamond_cost: plan.cost,
                    cancelled: false,
                };
                self.events.fire(&mut ev);
                if ev.cancelled {
                    play_shop_feedback_sound(self.server.as_ref(), uuid, false);
                    return true;
                }
                let charged_cost = ev.diamond_cost;
                let global = self.global_cfg();
                let (committed, effects) = {
                    let mut arena = arena_arc.lock();
                    let res = arena.commit_upgrade_purchase_under_lock(
                        uuid,
                        team,
                        &plan,
                        charged_cost,
                        &self.hooks,
                        self.server.as_ref(),
                    );
                    let effects =
                        self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                    (res, effects)
                };
                self.execute_effects(effects);
                match committed {
                    Some(Some(hook)) => {
                        let _ = hook.handler.on_apply(
                            &arena_id,
                            team,
                            hook.level,
                            &hook.team_players,
                            self.server.as_ref(),
                        );
                    }
                    Some(None) => {}
                    None => {
                        play_shop_feedback_sound(self.server.as_ref(), uuid, false);
                    }
                }
                true
            }
            InventoryClickPlan::QuickBuyClick {
                arena_id,
                team,
                username,
                gear,
                slot_idx,
                selected_item_id,
                page,
            } => {
                let (extra_items, extra_cats, storage) = {
                    let g = self.hooks.read();
                    (
                        g.shop_items_for_arena(&arena_id),
                        g.shop_categories.clone(),
                        Arc::clone(&g.stats_storage),
                    )
                };
                let mut stats = storage
                    .load_stats(uuid, &username)
                    .unwrap_or_else(|_| BedwarsPlayerStats::new(uuid, &username));
                let cats = build_shop_categories_localized(
                    uuid,
                    team,
                    &gear,
                    &stats,
                    &extra_items,
                    &extra_cats,
                    self.language(),
                );
                let (next_view, modified) = handle_quick_buy_editor_click(
                    uuid,
                    slot_idx,
                    selected_item_id,
                    page,
                    &mut stats,
                    &cats,
                    self.server.as_ref(),
                );
                if modified {
                    let _ = self.hooks.read().update_stats(uuid, &username, |stored| {
                        stored.quick_buy = stats.quick_buy;
                        stored.quick_buy_customized = stats.quick_buy_customized;
                    });
                }
                arena_arc.lock().update_quick_buy_view(uuid, next_view);
                true
            }
        }
    }

    /// Cleans up open GUI tracking when a player closes a chest window.
    pub fn on_inventory_close(&self, uuid: Uuid) {
        self.lobby_quick_buy_views.write().remove(&uuid);
        let _ = self.with_player_arena(uuid, |arena, _global| {
            arena.handle_inventory_close(uuid);
        });
    }

    /// Routes player damage; returns `true` if the raw damage event should be cancelled.
    pub fn on_player_damage(
        &self,
        uuid: Uuid,
        attacker: Option<Uuid>,
        damage: &mut f32,
        cause: DamageCause,
    ) -> bool {
        self.with_player_arena(uuid, |arena, global| {
            arena.handle_player_damage(
                uuid,
                attacker,
                damage,
                cause,
                global,
                &self.hooks,
                self.server.as_ref(),
            )
        })
        .unwrap_or(false)
    }

    /// Routes explicit player deaths (fallback if death occurred outside `PlayerDamageEvent`).
    /// Returns `true` if `uuid` is inside a BedWars arena so `PlayerDeathEvent` suppresses vanilla
    /// death messages and item drops.
    pub fn on_player_death(&self, uuid: Uuid, cause: DamageCause) -> bool {
        let kill_cause = match cause {
            DamageCause::Melee => KillCause::Melee,
            DamageCause::Projectile => KillCause::Projectile,
            DamageCause::Explosion => KillCause::Explosion,
            DamageCause::Void => KillCause::Void,
            DamageCause::Fall => KillCause::Fall,
            DamageCause::Fire => KillCause::Fire,
            DamageCause::Mob => KillCause::Mob,
            DamageCause::Custom => KillCause::Custom,
        };
        self.with_player_arena(uuid, |arena, global| {
            arena.kill_player(uuid, kill_cause, global, &self.hooks, self.server.as_ref());
        })
        .is_some()
    }

    /// Computes BedWars respawn destination (`world`, `location`) for `PlayerRespawnEvent`
    /// so dead/spectating arena players are redirected to the arena spectator spawn instead of
    /// the default world spawn.
    pub fn on_player_respawn(&self, uuid: Uuid) -> Option<(String, Location)> {
        let arena_arc = self.arena_arc_for_player(uuid)?;
        let arena = arena_arc.lock();
        if !arena.contains_player(uuid) {
            return None;
        }
        let loc = if matches!(arena.state, ArenaState::Waiting | ArenaState::Starting) {
            arena.config.waiting_lobby.to_location()
        } else {
            arena.spectator_spawn_location()
        };
        Some((arena.config.world_name.clone(), loc))
    }

    /// Returns the active server localization language (`Zh` or `En`).
    pub fn language(&self) -> ServerLanguage {
        self.server.language()
    }

    /// Broadcasts a `[全图喊话]` / `[SHOUT]` message within the sender's arena (60s cooldown, sanitized `§`).
    pub fn shout(&self, uuid: Uuid, text: &str) -> anyhow::Result<()> {
        let lang = self.language();
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            bail!(
                "{}",
                lang.tr("你当前不在任何起床战争房间中", "You are not currently in a BedWars arena.")
            );
        };
        let name = self.resolve_player_name(uuid);
        let mut arena = arena_arc.lock();
        if !arena.contains_player(uuid) {
            bail!(
                "{}",
                lang.tr("你当前不在任何起床战争房间中", "You are not currently in a BedWars arena.")
            );
        }
        if arena.is_spectator(uuid) {
            bail!(
                "{}",
                lang.tr("观战者不能使用全图喊话", "Spectators cannot use /bw shout.")
            );
        }
        if let Err(secs_left) = arena.check_and_record_shout_cooldown(uuid) {
            if lang.is_en() {
                bail!("Shout is on cooldown. Wait {secs_left}s before shouting again.");
            }
            bail!("全图喊话冷却中，请等待 {secs_left} 秒后再试");
        }
        let clean_text = text.replace('§', "");
        let team_tag = arena
            .player_team(uuid)
            .map(|t| format!("{}[{}] ", t.color_code(), t.localized_short_code(lang)))
            .unwrap_or_default();
        let msg = if lang.is_en() {
            format!("§6[SHOUT] {team_tag}§f{name}: {clean_text}")
        } else {
            format!("§6[全图喊话] {team_tag}§f{name}：{clean_text}")
        };
        arena.broadcast_arena_chat(self.server.as_ref(), ChatComponent::from_legacy_str(&msg));
        Ok(())
    }

    /// Handles team chat scoping, spectator chat isolation, waiting-lobby arena scoping,
    /// and `§` formatting code sanitization inside BedWars arenas.
    pub fn on_player_chat(&self, uuid: Uuid, message: &str) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let lang = self.language();
        let name = self.resolve_player_name(uuid);
        let clean_msg = message.replace('§', "");
        let arena = arena_arc.lock();
        if !arena.contains_player(uuid) {
            return false;
        }
        if arena.state == ArenaState::Playing {
            if arena.is_spectator(uuid) {
                let msg = ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("§7[SPECTATOR] {name}: §f{clean_msg}")
                } else {
                    format!("§7[观战] {name}：§f{clean_msg}")
                });
                arena.broadcast_spectator_chat(self.server.as_ref(), msg);
                return true;
            }
            if let Some(team) = arena.player_team(uuid) {
                let msg = ChatComponent::from_legacy_str(&if lang.is_en() {
                    format!("{}[TEAM] {}: §f{}", team.color_code(), name, clean_msg)
                } else {
                    format!("{}[队伍] {}：§f{}", team.color_code(), name, clean_msg)
                });
                arena.broadcast_team_chat(self.server.as_ref(), team, msg);
                return true;
            }
        }
        let msg = ChatComponent::from_legacy_str(&if lang.is_en() {
            format!("§7[LOBBY] §f{name}: {clean_msg}")
        } else {
            format!("§7[房间] §f{name}：{clean_msg}")
        });
        arena.broadcast_arena_chat(self.server.as_ref(), msg);
        true
    }

    /// Returns `true` if `uuid` is within `max_dist` blocks of any arena NPC matching `role`.
    pub fn is_near_npc(&self, uuid: Uuid, role: ArenaNpcRole, max_dist: f64) -> bool {
        let Some(arena_arc) = self.arena_arc_for_player(uuid) else {
            return false;
        };
        let arena = arena_arc.lock();
        arena.is_near_npc(uuid, Some(role), max_dist, self.server.as_ref())
    }

    /// Resolves a BedWars placeholder (e.g., `"bw_wins"`, `"bw_level"`) for `player_uuid`.
    pub fn resolve_placeholder(&self, player_uuid: Uuid, placeholder: &str) -> Option<String> {
        let providers = self.hooks.read().placeholder_providers.clone();
        for provider in providers {
            if let Some(val) = provider.resolve(player_uuid, placeholder) {
                return Some(val);
            }
        }
        let stats = self.get_stats(player_uuid)?;
        match placeholder {
            "bw_level" => Some(stats.level.to_string()),
            "bw_prestige" => Some(stats.localized_prestige(self.language()).to_string()),
            "bw_wins" => Some(stats.wins.to_string()),
            "bw_kills" => Some(stats.kills.to_string()),
            "bw_final_kills" => Some(stats.final_kills.to_string()),
            "bw_beds" | "bw_beds_broken" => Some(stats.beds_broken.to_string()),
            "bw_coins" => Some(stats.coins.to_string()),
            "bw_winstreak" => Some(stats.winstreak.to_string()),
            _ => None,
        }
    }

    /// Sets an arena's enabled flag (`true`/`false`), evacuating waiting/starting players &
    /// spectators and cancelling countdowns when disabling, returning error if not found.
    pub fn set_arena_enabled(&self, arena_id: &str, enabled: bool) -> anyhow::Result<()> {
        let lang = self.language();
        let arena_arc = self.get_arena_arc(arena_id).ok_or_else(|| {
            if lang.is_en() {
                anyhow::anyhow!("Unknown arena '{arena_id}'")
            } else {
                anyhow::anyhow!("未知地图 '{arena_id}'")
            }
        })?;
        let global = self.global_cfg();
        let effects = {
            let _guard = self.membership_lock.lock();
            let mut arena = arena_arc.lock();
            arena.config.enabled = enabled;
            if !enabled && matches!(arena.state, ArenaState::Waiting | ArenaState::Starting) {
                arena.disable_from_lobby(&global, &self.hooks, self.server.as_ref());
            } else if enabled && arena.state == ArenaState::Disabled {
                arena.enable_from_disabled();
            }
            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule)
        };
        self.execute_effects(effects);
        Ok(())
    }

    /// Helper for tests: queries whether a block was placed by a player in `arena_id`.
    pub fn is_player_placed_block(&self, arena_id: &str, pos: BlockPos) -> bool {
        self.get_arena_arc(arena_id)
            .is_some_and(|arc| arc.lock().is_player_placed_block(pos))
    }

    /// Looks up stats by player name if previously recorded.
    pub fn stats_by_name(&self, username: &str) -> Option<BedwarsPlayerStats> {
        self.file_stats.find_by_name(username)
    }

    fn resolve_player_name(&self, player_uuid: Uuid) -> String {
        self.server
            .get_player(player_uuid)
            .map(|s| s.username)
            .unwrap_or_else(|| format!("Player-{}", &player_uuid.to_string()[..8]))
    }

    fn pick_best_arena(&self, mode: Option<&BedwarsMode>) -> Option<ArenaId> {
        self.snapshot_cache
            .read()
            .values()
            .filter(|snap| {
                matches!(snap.state, ArenaState::Waiting | ArenaState::Starting)
                    && snap.player_count < snap.max_players
                    && mode.is_none_or(|m| &snap.mode == m)
            })
            .max_by_key(|snap| (snap.player_count, std::cmp::Reverse(snap.id.clone())))
            .map(|snap| snap.id.clone())
    }

    fn pick_best_arena_by_prefix(&self, prefix: &str) -> Option<ArenaId> {
        let lower = prefix.trim().to_ascii_lowercase();
        let prefix_underscore = format!("{lower}_");
        self.snapshot_cache
            .read()
            .values()
            .filter(|snap| {
                matches!(snap.state, ArenaState::Waiting | ArenaState::Starting)
                    && snap.player_count < snap.max_players
                    && {
                        let id_lower = snap.id.to_ascii_lowercase();
                        id_lower == lower || id_lower.starts_with(&prefix_underscore)
                    }
            })
            .max_by_key(|snap| (snap.player_count, std::cmp::Reverse(snap.id.clone())))
            .map(|snap| snap.id.clone())
    }
}

impl BedwarsApi for BedwarsManager {
    fn join_arena(&self, player_uuid: Uuid, arena_id: &str) -> anyhow::Result<()> {
        let lang = self.language();
        if self.is_auth_locked(player_uuid) {
            bail!(
                "{}",
                lang.tr(
                    "请先完成登录验证后再加入起床战争房间",
                    "Please log in before joining a BedWars arena.",
                )
            );
        }
        if self.server.get_player(player_uuid).is_none() {
            if lang.is_en() {
                bail!("Player is offline and cannot join arena '{arena_id}'");
            }
            bail!("玩家已离线，无法加入地图 '{arena_id}'");
        }
        if self.player_arena(player_uuid).as_deref() == Some(arena_id) {
            bail!(
                "{}",
                lang.tr("你已经在该起床战争房间中", "You are already in this BedWars arena.")
            );
        }
        let name = self.resolve_player_name(player_uuid);
        let arena_arc = self.get_arena_arc(arena_id).ok_or_else(|| {
            if lang.is_en() {
                anyhow::anyhow!("Unknown arena '{arena_id}'")
            } else {
                anyhow::anyhow!("未知地图 '{arena_id}'")
            }
        })?;
        let config_root = self.config_root.read().clone();

        // Phase 1: check availability and lazily load target arena BEFORE leaving previous arena
        {
            let mut arena = arena_arc.lock();
            arena.prepare_join(&config_root, self.server.as_ref())?;
        }

        // Phase 2: fire cancellable BedwarsPlayerJoinArenaEvent with zero locks held
        let mut ev = BedwarsPlayerJoinArenaEvent {
            arena_id: arena_id.to_string(),
            player_uuid,
            player_name: name.clone(),
            cancelled: false,
        };
        self.events.fire(&mut ev);
        if ev.is_cancelled() {
            bail!(
                "{}",
                lang.tr("加入请求已被插件拦截取消", "Join request was cancelled by a plugin.")
            );
        }

        // Phase 3: serialize membership transition under `membership_lock` (never held across effects)
        let global = self.global_cfg();
        let (prev_effects, join_res) = {
            let _guard = self.membership_lock.lock();
            self.lobby_quick_buy_views.write().remove(&player_uuid);
            if self.is_auth_locked(player_uuid) {
                (
                    None,
                    Err(anyhow::anyhow!(lang.tr(
                        "请先完成登录验证后再加入起床战争房间",
                        "Please log in before joining a BedWars arena.",
                    ))),
                )
            } else if self.server.get_player(player_uuid).is_none() {
                (
                    None,
                    Err(if lang.is_en() {
                        anyhow::anyhow!("Player is offline and cannot join arena '{arena_id}'")
                    } else {
                        anyhow::anyhow!("玩家已离线，无法加入地图 '{arena_id}'")
                    }),
                )
            } else if self.player_arena(player_uuid).as_deref() == Some(arena_id) {
                (
                    None,
                    Err(anyhow::anyhow!(lang.tr(
                        "你已经在该起床战争房间中",
                        "You are already in this BedWars arena.",
                    ))),
                )
            } else {
                let prev_effects = self.leave_current_arena_locked(player_uuid, false, &global);
                let mut arena = arena_arc.lock();
                match arena.commit_join(player_uuid, &name, &global, self.server.as_ref()) {
                    Ok(()) => {
                        let effects =
                            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                        (prev_effects, Ok(effects))
                    }
                    Err(err) => {
                        let effects =
                            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                        drop(arena);
                        let mut combined = prev_effects.unwrap_or_default();
                        combined.extend(effects);
                        (Some(combined), Err(err))
                    }
                }
            }
        };
        if let Some(pe) = prev_effects {
            self.execute_effects(pe);
        }
        let effects = join_res?;
        self.execute_effects(effects);
        Ok(())
    }

    fn join_mode(&self, player_uuid: Uuid, mode: BedwarsMode) -> anyhow::Result<ArenaId> {
        let lang = self.language();
        let Some(arena_id) = self.pick_best_arena(Some(&mode)) else {
            if lang.is_en() {
                bail!("No available {} arenas right now.", mode.localized_display_name(lang));
            }
            bail!("当前没有可用的 {} 房间", mode.display_name());
        };
        self.join_arena(player_uuid, &arena_id)?;
        Ok(arena_id)
    }

    fn quick_join(&self, player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        let Some(arena_id) = self.pick_best_arena(None) else {
            bail!(
                "{}",
                self.language()
                    .tr("当前没有可加入的起床战争房间", "No joinable BedWars arenas available right now.")
            );
        };
        self.join_arena(player_uuid, &arena_id)?;
        Ok(arena_id)
    }

    fn leave_arena(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        let global = self.global_cfg();
        let effects = {
            let _guard = self.membership_lock.lock();
            self.leave_current_arena_locked(player_uuid, false, &global)
        };
        let Some(effects) = effects else {
            bail!(
                "{}",
                self.language()
                    .tr("你当前不在任何起床战争房间中", "You are not currently in a BedWars arena.")
            );
        };
        self.execute_effects(effects);
        Ok(())
    }

    fn rejoin_arena(&self, player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        let lang = self.language();
        if self.is_auth_locked(player_uuid) {
            bail!(
                "{}",
                lang.tr(
                    "请先完成登录验证后再重连起床战争对局",
                    "Please log in before rejoining a BedWars match.",
                )
            );
        }
        if self.server.get_player(player_uuid).is_none() {
            bail!(
                "{}",
                lang.tr("玩家已离线，无法重连对局", "Player is offline and cannot rejoin the match.")
            );
        }
        let arena_id = self
            .reconnect_index
            .read()
            .get(&player_uuid)
            .cloned()
            .ok_or_else(|| {
                anyhow::anyhow!(lang.tr("未找到可重连的对局", "No match available to rejoin."))
            })?;
        let arena_arc = self.get_arena_arc(&arena_id).ok_or_else(|| {
            if lang.is_en() {
                anyhow::anyhow!("Unknown arena '{arena_id}'")
            } else {
                anyhow::anyhow!("未知地图 '{arena_id}'")
            }
        })?;
        let name = self.resolve_player_name(player_uuid);

        let team = {
            let arena = arena_arc.lock();
            arena.prepare_rejoin(player_uuid, lang)?
        };

        let mut ev = BedwarsReconnectEvent {
            arena_id: arena_id.clone(),
            player_uuid,
            team,
            cancelled: false,
        };
        self.events.fire(&mut ev);
        if ev.is_cancelled() {
            bail!(
                "{}",
                lang.tr("重连请求已被插件拦截取消", "Rejoin request was cancelled by a plugin.")
            );
        }

        let global = self.global_cfg();
        let (prev_effects, rejoin_res) = {
            let _guard = self.membership_lock.lock();
            self.lobby_quick_buy_views.write().remove(&player_uuid);
            if self.is_auth_locked(player_uuid) {
                (
                    None,
                    Err(anyhow::anyhow!(lang.tr(
                        "请先完成登录验证后再重连起床战争对局",
                        "Please log in before rejoining a BedWars match.",
                    ))),
                )
            } else if self.server.get_player(player_uuid).is_none() {
                (
                    None,
                    Err(if lang.is_en() {
                        anyhow::anyhow!("Player is offline and cannot rejoin arena '{arena_id}'")
                    } else {
                        anyhow::anyhow!("玩家已离线，无法重连地图 '{arena_id}'")
                    }),
                )
            } else {
                let prev_effects = self.leave_current_arena_locked(player_uuid, false, &global);
                let mut arena = arena_arc.lock();
                match arena.commit_rejoin(
                    player_uuid,
                    &name,
                    &global,
                    &self.hooks,
                    self.server.as_ref(),
                ) {
                    Ok(()) => {
                        let effects =
                            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                        (prev_effects, Ok(effects))
                    }
                    Err(err) => {
                        let effects =
                            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                        let mut combined = prev_effects.unwrap_or_default();
                        combined.extend(effects);
                        (Some(combined), Err(err))
                    }
                }
            }
        };
        if let Some(pe) = prev_effects {
            self.execute_effects(pe);
        }
        let effects = rejoin_res?;
        self.execute_effects(effects);
        Ok(arena_id)
    }

    fn spectate_arena(&self, player_uuid: Uuid, arena_id: &str) -> anyhow::Result<()> {
        let lang = self.language();
        if self.is_auth_locked(player_uuid) {
            bail!(
                "{}",
                lang.tr(
                    "请先完成登录验证后再观战起床战争房间",
                    "Please log in before spectating a BedWars arena.",
                )
            );
        }
        if self.server.get_player(player_uuid).is_none() {
            if lang.is_en() {
                bail!("Player is offline and cannot spectate arena '{arena_id}'");
            }
            bail!("玩家已离线，无法观战地图 '{arena_id}'");
        }
        let arena_arc = self.get_arena_arc(arena_id).ok_or_else(|| {
            if lang.is_en() {
                anyhow::anyhow!("Unknown arena '{arena_id}'")
            } else {
                anyhow::anyhow!("未知地图 '{arena_id}'")
            }
        })?;
        let config_root = self.config_root.read().clone();
        let global = self.global_cfg();

        // Phase 1: validate spectator eligibility & lazy-load world BEFORE leaving previous arena
        {
            let mut arena = arena_arc.lock();
            arena.prepare_spectator(player_uuid, &config_root, self.server.as_ref())?;
        }

        // Phase 2: serialize membership transition under `membership_lock`
        let (prev_effects, spec_res) = {
            let _guard = self.membership_lock.lock();
            self.lobby_quick_buy_views.write().remove(&player_uuid);
            // Re-validate eligibility before leaving previous arena so rejected spectates do not
            // kick the player out of their current arena! Drop `arena_arc.lock()` BEFORE entering
            // the `if let` so the temporary MutexGuard does not outlive into the `else` branch!
            let prep = arena_arc
                .lock()
                .prepare_spectator(player_uuid, &config_root, self.server.as_ref());
            if let Err(err) = prep {
                (None, Err(err))
            } else {
                let prev_effects = self.leave_current_arena_locked(player_uuid, false, &global);
                let mut arena = arena_arc.lock();
                match arena.join_spectator(player_uuid, &config_root, self.server.as_ref()) {
                    Ok(()) => {
                        let effects =
                            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                        (prev_effects, Ok(effects))
                    }
                    Err(err) => {
                        let effects =
                            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule);
                        let mut combined = prev_effects.unwrap_or_default();
                        combined.extend(effects);
                        (Some(combined), Err(err))
                    }
                }
            }
        };
        if let Some(pe) = prev_effects {
            self.execute_effects(pe);
        }
        let effects = spec_res?;
        self.execute_effects(effects);
        Ok(())
    }

    fn force_start(&self, arena_id: &str) -> anyhow::Result<()> {
        let lang = self.language();
        let arena_arc = self.get_arena_arc(arena_id).ok_or_else(|| {
            if lang.is_en() {
                anyhow::anyhow!("Unknown arena '{arena_id}'")
            } else {
                anyhow::anyhow!("未知地图 '{arena_id}'")
            }
        })?;
        let config_root = self.config_root.read().clone();
        let global = self.global_cfg();
        let effects = {
            let mut arena = arena_arc.lock();
            arena.force_start(&config_root, &self.hooks, self.server.as_ref())?;
            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule)
        };
        self.execute_effects(effects);
        Ok(())
    }

    fn force_stop(&self, arena_id: &str) -> anyhow::Result<()> {
        let lang = self.language();
        let arena_arc = self.get_arena_arc(arena_id).ok_or_else(|| {
            if lang.is_en() {
                anyhow::anyhow!("Unknown arena '{arena_id}'")
            } else {
                anyhow::anyhow!("未知地图 '{arena_id}'")
            }
        })?;
        let global = self.global_cfg();
        let effects = {
            let mut arena = arena_arc.lock();
            arena.force_stop(&global, &self.hooks, self.server.as_ref());
            self.sync_caches_and_take_effects(&mut arena, &global.phase_schedule)
        };
        self.execute_effects(effects);
        Ok(())
    }

    fn arenas(&self) -> Vec<ArenaSnapshot> {
        let mut list: Vec<ArenaSnapshot> = self.snapshot_cache.read().values().cloned().collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    fn get_arena(&self, arena_id: &str) -> Option<ArenaSnapshot> {
        self.snapshot_cache.read().get(arena_id).cloned()
    }

    fn online_in_mode(&self, mode: BedwarsMode) -> usize {
        self.snapshot_cache
            .read()
            .values()
            .filter(|snap| snap.mode == mode)
            .map(|snap| snap.player_count)
            .sum()
    }

    fn total_playing(&self) -> usize {
        self.snapshot_cache
            .read()
            .values()
            .map(|snap| snap.player_count)
            .sum()
    }

    fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId> {
        self.player_index
            .read()
            .get(&player_uuid)
            .map(|entry| entry.arena_id.clone())
    }

    fn player_team(&self, player_uuid: Uuid) -> Option<TeamColor> {
        self.player_index
            .read()
            .get(&player_uuid)
            .and_then(|entry| entry.team)
    }

    fn get_stats(&self, player_uuid: Uuid) -> Option<BedwarsPlayerStats> {
        let name = self
            .server
            .get_player(player_uuid)
            .map(|s| s.username)
            .unwrap_or_default();
        let storage = Arc::clone(&self.hooks.read().stats_storage);
        storage.load_stats(player_uuid, &name).ok()
    }

    fn top_leaderboard(
        &self,
        metric: LeaderboardMetric,
        limit: usize,
    ) -> Vec<LeaderboardEntry> {
        let storage = Arc::clone(&self.hooks.read().stats_storage);
        storage.top_leaderboard(metric, limit).unwrap_or_default()
    }

    fn open_item_shop(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        let res = self.with_player_arena(player_uuid, |arena, _global| {
            arena.open_shop(player_uuid, &self.hooks, self.server.as_ref())
        });
        match res {
            Some(inner) => inner,
            None => bail!(
                "{}",
                self.language().tr(
                    "你必须先加入起床战争房间才能打开物品商店",
                    "You must be in a BedWars arena to open the Item Shop.",
                )
            ),
        }
    }

    fn open_upgrades_shop(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        let res = self.with_player_arena(player_uuid, |arena, _global| {
            arena.open_upgrades(player_uuid, &self.hooks, self.server.as_ref())
        });
        match res {
            Some(inner) => inner,
            None => bail!(
                "{}",
                self.language().tr(
                    "你必须先加入起床战争房间才能打开团队升级",
                    "You must be in a BedWars arena to open Team Upgrades.",
                )
            ),
        }
    }

    fn open_quick_buy_editor(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        if let Some(res) = self.with_player_arena(player_uuid, |arena, _global| {
            arena.open_quick_buy_editor(player_uuid, &self.hooks, self.server.as_ref())
        }) {
            return res;
        }
        // Outside arena, open interactive Quick Buy editor using player's stats
        let name = self.resolve_player_name(player_uuid);
        let (stats, extra_items, extra_cats) = {
            let g = self.hooks.read();
            let st = g
                .stats_storage
                .load_stats(player_uuid, &name)
                .unwrap_or_else(|_| BedwarsPlayerStats::new(player_uuid, &name));
            (st, g.shop_items.clone(), g.shop_categories.clone())
        };
        let cats = build_shop_categories_localized(
            player_uuid,
            TeamColor::Red,
            &PlayerGearState::default(),
            &stats,
            &extra_items,
            &extra_cats,
            self.language(),
        );
        open_quick_buy_editor_gui_state(self.server.as_ref(), player_uuid, &stats, &cats, None, 0);
        self.lobby_quick_buy_views.write().insert(
            player_uuid,
            OpenShopView::QuickBuyEditor {
                selected_item_id: None,
                page: 0,
            },
        );
        Ok(())
    }

    fn register_shop_item(&self, item: ShopItemDef) {
        self.hooks.write().shop_items.push(item);
    }

    fn register_shop_category(&self, provider: Arc<dyn ShopCategoryProvider>) {
        self.hooks.write().shop_categories.push(provider);
    }

    fn register_team_upgrade(&self, handler: Arc<dyn TeamUpgradeHandler>) {
        self.hooks.write().team_upgrades.push(handler);
    }

    fn register_trap_handler(&self, handler: Arc<dyn CustomTrapHandler>) {
        self.hooks.write().trap_handlers.push(handler);
    }

    fn register_special_item_handler(&self, handler: Arc<dyn SpecialItemHandler>) {
        self.hooks.write().special_item_handlers.push(handler);
    }

    fn register_cosmetic_hook(&self, hook: Arc<dyn CosmeticHook>) {
        self.hooks.write().cosmetics.push(hook);
    }

    fn register_scoreboard_provider(&self, provider: Arc<dyn ScoreboardProvider>) {
        self.hooks.write().scoreboard_provider = Some(provider);
    }

    fn register_placeholder_provider(&self, provider: Arc<dyn PlaceholderProvider>) {
        self.hooks.write().placeholder_providers.push(provider);
    }

    fn set_party_hook(&self, hook: Arc<dyn PartyHook>) {
        self.hooks.write().party_hook = Some(hook);
    }

    fn set_stats_storage(&self, backend: Arc<dyn StatsStorageBackend>) {
        self.hooks.write().stats_storage = backend;
    }

    fn register_arena(&self, config: ArenaConfig) -> anyhow::Result<()> {
        if config.id.trim().is_empty() {
            bail!(
                "{}",
                self.language()
                    .tr("竞技场 ID 不能为空", "Arena ID must not be empty.")
            );
        }
        let id = config.id.clone();
        let global = self.global_cfg();
        let old_effects = {
            let _guard = self.membership_lock.lock();
            let old_effects = if let Some(old_arc) = self.get_arena_arc(&id) {
                let mut old = old_arc.lock();
                if !old.is_idle() || !matches!(old.state, ArenaState::Waiting | ArenaState::Disabled)
                {
                    old.force_stop(&global, &self.hooks, self.server.as_ref());
                }
                old.despawn_static_entities(self.server.as_ref());
                Some(self.sync_caches_and_take_effects(&mut old, &global.phase_schedule))
            } else {
                None
            };
            let mut runtime = ArenaRuntime::new(config);
            let phase = self.arena_phase_counter.fetch_add(1, Ordering::Relaxed) % 20;
            runtime.set_phase_offset(phase);
            let new_arc = Arc::new(Mutex::new(runtime));
            self.arenas.write().insert(id, Arc::clone(&new_arc));
            let mut guard = new_arc.lock();
            let _ = self.sync_caches_and_take_effects(&mut guard, &global.phase_schedule);
            old_effects
        };
        if let Some(effects) = old_effects {
            self.execute_effects(effects);
        }
        Ok(())
    }

    fn reload_arenas(&self) -> anyhow::Result<usize> {
        let root = self.config_root.read().clone();
        let arenas_rel = self.global.read().arenas_dir.clone();
        let arenas_dir = {
            let p = Path::new(&arenas_rel);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                root.join(p)
            }
        };

        let mut parsed_configs: Vec<ArenaConfig> = Vec::new();
        if arenas_dir.is_dir() {
            let mut paths: Vec<PathBuf> = std::fs::read_dir(&arenas_dir)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("toml"))
                .collect();
            paths.sort();

            for path in paths {
                let raw = std::fs::read_to_string(&path)?;
                let cfg: ArenaConfig = toml::from_str(&raw)?;
                parsed_configs.push(cfg);
            }
        }

        let new_ids: HashSet<ArenaId> = parsed_configs.iter().map(|c| c.id.clone()).collect();
        let global = self.global_cfg();

        // Stop and remove any previously disk-loaded arenas whose TOML files were deleted from disk
        let stale_ids: Vec<ArenaId> = self
            .disk_loaded_arenas
            .read()
            .iter()
            .filter(|id| !new_ids.contains(*id))
            .cloned()
            .collect();
        let mut stale_effects: Vec<DeferredEffect> = Vec::new();
        if !stale_ids.is_empty() {
            let _guard = self.membership_lock.lock();
            for stale_id in stale_ids {
                self.disk_loaded_arenas.write().remove(&stale_id);
                let removed_arc = self.arenas.write().remove(&stale_id);
                if let Some(old_arc) = removed_arc {
                    let mut old = old_arc.lock();
                    if !old.is_idle()
                        || !matches!(old.state, ArenaState::Waiting | ArenaState::Disabled)
                    {
                        old.force_stop(&global, &self.hooks, self.server.as_ref());
                    }
                    old.despawn_static_entities(self.server.as_ref());
                    stale_effects.extend(
                        self.sync_caches_and_take_effects(&mut old, &global.phase_schedule),
                    );
                }
                self.remove_arena_from_caches(&stale_id);
            }
        }
        if !stale_effects.is_empty() {
            self.execute_effects(stale_effects);
        }

        let loaded = parsed_configs.len();
        for cfg in parsed_configs {
            let id = cfg.id.clone();
            self.register_arena(cfg)?;
            self.disk_loaded_arenas.write().insert(id);
        }
        Ok(loaded)
    }

    fn register_placed_block(&self, arena_id: &str, pos: BlockPos) -> bool {
        let Some(arena_arc) = self.get_arena_arc(arena_id) else {
            return false;
        };
        let ok = arena_arc
            .lock()
            .register_placed_block_with_server(pos, self.server.as_ref());
        ok
    }

    fn register_placed_blocks_batch(
        &self,
        arena_id: &str,
        positions: &[BlockPos],
    ) -> anyhow::Result<()> {
        if positions.is_empty() {
            return Ok(());
        }
        if let Some(arena_arc) = self.get_arena_arc(arena_id) {
            arena_arc
                .lock()
                .register_placed_blocks_batch_with_server(positions, self.server.as_ref());
        }
        Ok(())
    }

    fn arena_team_beds(&self, arena_id: &str) -> Vec<(TeamColor, BlockPos, BlockPos)> {
        let Some(arena_arc) = self.get_arena_arc(arena_id) else {
            return Vec::new();
        };
        let beds = arena_arc.lock().team_beds();
        beds
    }

    fn set_team_forge_rates(
        &self,
        arena_id: &str,
        team: TeamColor,
        rates: ForgeRatesOverride,
    ) -> bool {
        let Some(arena_arc) = self.get_arena_arc(arena_id) else {
            return false;
        };
        let ok = arena_arc.lock().set_team_forge_rates(team, rates);
        ok
    }

    fn set_team_upgrade_level(
        &self,
        arena_id: &str,
        team: TeamColor,
        upgrade_id: &str,
        level: u8,
    ) -> bool {
        let Some(arena_arc) = self.get_arena_arc(arena_id) else {
            return false;
        };
        let schedule = self.global.read().phase_schedule.clone();
        let mut arena = arena_arc.lock();
        let ok = arena.set_team_upgrade_level(team, upgrade_id, level, self.server.as_ref());
        if ok {
            let snap = arena.snapshot(&schedule);
            self.snapshot_cache
                .write()
                .insert(arena.config.id.clone(), snap);
        }
        ok
    }

    fn register_arena_shop_item(&self, arena_ids: Vec<String>, item: ShopItemDef) {
        self.hooks.write().arena_shop_items.push((arena_ids, item));
    }

    fn arena_world(&self, arena_id: &str) -> Option<String> {
        self.get_arena_arc(arena_id)
            .map(|arc| arc.lock().config.world_name.clone())
    }

    fn arena_bounds(&self, arena_id: &str) -> Option<(BlockPos, BlockPos)> {
        self.get_arena_arc(arena_id).map(|arc| {
            let a = arc.lock();
            (
                a.config.bounds_min.to_block_pos(),
                a.config.bounds_max.to_block_pos(),
            )
        })
    }

    fn arena_team_spawns(&self, arena_id: &str) -> Vec<(TeamColor, Location, Location)> {
        self.get_arena_arc(arena_id)
            .map(|arc| arc.lock().team_spawns_and_forges())
            .unwrap_or_default()
    }

    fn is_player_spectator(&self, player_uuid: Uuid) -> bool {
        self.arena_arc_for_player(player_uuid)
            .is_some_and(|arc| arc.lock().is_spectator(player_uuid))
    }

    fn is_block_player_placed(&self, arena_id: &str, pos: BlockPos) -> bool {
        self.is_player_placed_block(arena_id, pos)
    }

    fn join_by_prefix(&self, player_uuid: Uuid, prefix: &str) -> anyhow::Result<ArenaId> {
        let lang = self.language();
        let Some(arena_id) = self.pick_best_arena_by_prefix(prefix) else {
            if lang.is_en() {
                bail!("No available BedWars arena found matching prefix '{prefix}'.");
            }
            bail!("未找到前缀为 '{prefix}' 的可用起床战争房间");
        };
        self.join_arena(player_uuid, &arena_id)?;
        Ok(arena_id)
    }

    fn record_combat_credit(&self, arena_id: &str, victim: Uuid, attacker: Uuid) {
        if let Some(arena_arc) = self.get_arena_arc(arena_id) {
            arena_arc.lock().record_combat_credit(victim, attacker);
        }
    }

    fn is_protected_placement(&self, arena_id: &str, pos: BlockPos) -> bool {
        self.get_arena_arc(arena_id)
            .is_some_and(|arc| arc.lock().is_protected_placement(pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BedwarsPlugin;
    use a05777mc_bedwars_api::{
        GeneratorPointConfig, LocConfig, TeamArenaConfig, Vec3Config,
    };
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{PlayerQuitEvent, PlayerSnapshot, PluginManager};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::AtomicBool;

    struct ToggleAuthApi {
        locked: AtomicBool,
    }

    impl AuthApi for ToggleAuthApi {
        fn is_authenticated(&self, _uuid: Uuid) -> bool {
            !self.locked.load(Ordering::SeqCst)
        }

        fn is_locked(&self, _uuid: Uuid) -> bool {
            self.locked.load(Ordering::SeqCst)
        }

        fn is_registered(&self, _username: &str) -> bool {
            true
        }
    }

    #[test]
    fn auth_locked_player_cannot_join_rejoin_or_spectate_arena() {
        let dir = tempfile::tempdir().unwrap();
        let mock = Arc::new(MockServerHandle::new());
        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(BedwarsPlugin::with_config_root(dir.path())))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&srv_dyn))
            .unwrap();

        let auth = Arc::new(ToggleAuthApi {
            locked: AtomicBool::new(false),
        });
        manager
            .services()
            .register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        let arena_cfg = ArenaConfig {
            id: "solo_auth_guard".to_string(),
            display_name: "Auth Guard".to_string(),
            mode: BedwarsMode::Solo,
            min_players: 2,
            max_players: 8,
            team_size: 1,
            world_name: "bw_auth_guard".to_string(),
            world_dir: "maps/test".to_string(),
            waiting_lobby: LocConfig::new(0.5, 115.0, 0.5, 0.0, 0.0),
            spectator_spawn: Some(LocConfig::new(0.5, 90.0, 0.5, 0.0, 0.0)),
            bounds_min: Vec3Config::new(-100, 10, -100),
            bounds_max: Vec3Config::new(100, 200, 100),
            void_y: 35.0,
            enabled: true,
            teams: vec![
                TeamArenaConfig {
                    color: TeamColor::Red,
                    spawn: LocConfig::new(-20.5, 65.0, 0.5, 0.0, 0.0),
                    bed_foot: Vec3Config::new(-15, 65, 0),
                    bed_head: Vec3Config::new(-14, 65, 0),
                    forge: LocConfig::new(-26.5, 65.0, 0.5, 0.0, 0.0),
                    shop_npc: LocConfig::new(-20.5, 65.0, -3.5, 0.0, 0.0),
                    upgrade_npc: LocConfig::new(-20.5, 65.0, 4.5, 0.0, 0.0),
                },
                TeamArenaConfig {
                    color: TeamColor::Blue,
                    spawn: LocConfig::new(20.5, 65.0, 0.5, 180.0, 0.0),
                    bed_foot: Vec3Config::new(15, 65, 0),
                    bed_head: Vec3Config::new(14, 65, 0),
                    forge: LocConfig::new(26.5, 65.0, 0.5, 0.0, 0.0),
                    shop_npc: LocConfig::new(20.5, 65.0, -3.5, 0.0, 0.0),
                    upgrade_npc: LocConfig::new(20.5, 65.0, 4.5, 0.0, 0.0),
                },
            ],
            diamond_generators: vec![GeneratorPointConfig {
                x: 0.5,
                y: 66.0,
                z: -25.5,
                tier_override: None,
            }],
            emerald_generators: vec![GeneratorPointConfig {
                x: 0.5,
                y: 66.0,
                z: 0.5,
                tier_override: None,
            }],
        };
        mock.load_world("bw_auth_guard", Path::new("maps/test"), "flat")
            .unwrap();

        let bw = manager
            .services()
            .get::<Arc<dyn BedwarsApi>>()
            .expect("BedwarsApi registered");
        bw.register_arena(arena_cfg).unwrap();

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let p3 = Uuid::new_v4();
        for (eid, uuid, name) in [(1, p1, "LockedJoiner"), (2, p2, "PlayerTwo"), (3, p3, "Spec")] {
            mock.add_player(PlayerSnapshot::new(
                EntityId(eid),
                uuid,
                name,
                Location::default(),
                addr,
            ));
        }

        // 1. Locked player is rejected by join_arena / join_mode / quick_join / join_by_prefix.
        auth.locked.store(true, Ordering::SeqCst);
        assert!(bw.join_arena(p1, "solo_auth_guard").is_err());
        assert!(bw.join_mode(p1, BedwarsMode::Solo).is_err());
        assert!(bw.quick_join(p1).is_err());
        assert!(bw.join_by_prefix(p1, "solo").is_err());
        assert!(bw.player_arena(p1).is_none());

        // 2. Unlock, start match with p1 + p2, disconnect p1 so reconnect slot exists.
        auth.locked.store(false, Ordering::SeqCst);
        bw.join_arena(p1, "solo_auth_guard").unwrap();
        bw.join_arena(p2, "solo_auth_guard").unwrap();
        bw.force_start("solo_auth_guard").unwrap();

        manager.events().fire(&mut PlayerQuitEvent {
            uuid: p1,
            username: "LockedJoiner".to_string(),
            quit_message: None,
        });
        assert!(bw.player_arena(p1).is_none());

        // 3. Reconnect while locked -> rejoin_arena and spectate_arena must BOTH reject!
        auth.locked.store(true, Ordering::SeqCst);
        assert!(bw.rejoin_arena(p1).is_err());
        assert!(bw.spectate_arena(p3, "solo_auth_guard").is_err());
        assert!(bw.player_arena(p1).is_none());
        assert!(bw.player_arena(p3).is_none());

        // 4. Unlock -> rejoin_arena succeeds cleanly!
        auth.locked.store(false, Ordering::SeqCst);
        assert_eq!(bw.rejoin_arena(p1).unwrap(), "solo_auth_guard");
        assert_eq!(bw.player_arena(p1).as_deref(), Some("solo_auth_guard"));

        manager.disable_all();
    }
}
