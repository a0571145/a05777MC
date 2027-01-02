//! Core Duels runtime: 7-mode queues (with 2v2 party pairing), private party duels, challenges,
//! match lifecycle, Classic fire, BuildUHC building/Golden Head/rollback, Boxing zero-damage hit
//! race, Bow pure archery, OP/Combo armor durability & rapid i-frames, NoDebuff/Combo Ender Pearl
//! cooldown & physics, enhanced spectator tools, sub-lobby return, ReplayApi & DuelsApi.

use crate::config::{ArenaTemplateConfig, DuelsConfig};
use crate::i18n;
use crate::kit::{
    count_remaining_splash_heals, is_builduhc_allowed_block, is_golden_head, is_liquid_block,
    is_queue_leave_item, prepare_player_for_duel_with_layout, queue_leave_bed_item,
    reset_combat_modifiers, DuelMode, DuelTeam, QueueKey, TeamSize, BLOCK_FIRE, EFFECT_ABSORPTION,
    EFFECT_REGENERATION, EFFECT_SPEED, HOTBAR_START, ITEM_BED, ITEM_BOW, ITEM_BUCKET, ITEM_COMPASS,
    ITEM_ENDER_PEARL, ITEM_FISHING_ROD, ITEM_FLINT_AND_STEEL, ITEM_GOLDEN_APPLE, ITEM_LAVA_BUCKET,
    ITEM_POTION, ITEM_WATER_BUCKET, QUEUE_LEAVE_HOTBAR_SLOT, QUEUE_LEAVE_WINDOW_SLOT,
};
use crate::kit_editor::{
    KitEditorSession, KitLayoutStorage, DUELS_KIT_EDITOR_WINDOW_ID, DUELS_KIT_PICKER_WINDOW_ID,
};
use crate::match_state::{
    DuelMatch, MatchId, MatchParticipant, MatchPhase, PendingChallenge, PendingRespawnTarget,
};
use crate::pearl::{
    despawn_pearls, spawn_duel_pearl, tick_match_pearls, PearlImpact, PARTICLE_PORTAL,
};
use crate::pool::ArenaPool;
use crate::spectator::{equip_spectator_tools, DUELS_SPECTATOR_TP_WINDOW_ID};
use crate::stats::DuelsStorage;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, DamageCause, DuelsApi, InventoryClickEvent,
    LobbyApi, PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent,
    PlayerInteractEvent, PlayerItemConsumeEvent, PlayerMoveEvent, PlayerPickupItemEvent,
    PlayerRespawnEvent, PlayerShootBowEvent, ReplayApi, ReplayMatchKind, ReplayParticipantSeed,
    ServerHandle, ServiceRegistry, SkywarsApi, SocialApi,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, EntityId, GameMode, Location, ServerLanguage,
};
use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Runtime handle for the spawned Duels Lobby NPC and its floating hologram.
#[derive(Clone, Debug)]
pub struct SpawnedDuelsNpc {
    pub id: String,
    pub world: String,
    pub entity_id: EntityId,
    pub location: Location,
    pub look_at_players: bool,
    pub hologram_entity_ids: Vec<EntityId>,
    pub last_rendered_lines: Vec<String>,
    pub last_yaw_byte: i8,
    pub last_pitch_byte: i8,
}

/// Queue entry representing either a solo player (`len == 1`) or a 2-player party (`len == 2`)
/// guaranteed to be placed onto the same [`DuelTeam`] in `2v2`.
#[derive(Clone, Debug)]
pub(crate) struct QueueUnit {
    pub members: Vec<(Uuid, String)>,
}

#[derive(Default)]
pub(crate) struct DuelsEngineState {
    pub tick: u64,
    pub next_match_id: MatchId,
    pub pool: ArenaPool,
    pub queues: HashMap<QueueKey, VecDeque<QueueUnit>>,
    pub player_queue: HashMap<Uuid, QueueKey>,
    pub queued_at: HashMap<Uuid, u64>,
    pub matches: HashMap<MatchId, DuelMatch>,
    pub player_match: HashMap<Uuid, MatchId>,
    pub spectator_match: HashMap<Uuid, MatchId>,
    pub world_match: HashMap<String, MatchId>,
    pub challenges: Vec<PendingChallenge>,
    pub pending_respawn: HashMap<Uuid, PendingRespawnTarget>,
}

/// Shared thread-safe runtime powering [`crate::DuelsPlugin`].
pub struct DuelsRuntime {
    pub config: RwLock<DuelsConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub language: RwLock<ServerLanguage>,
    pub storage: Arc<DuelsStorage>,
    pub kit_storage: Arc<KitLayoutStorage>,
    pub(crate) services: RwLock<Option<Arc<ServiceRegistry>>>,
    pub(crate) state: Mutex<DuelsEngineState>,
    pub open_selectors: RwLock<HashSet<Uuid>>,
    pub open_kit_pickers: RwLock<HashSet<Uuid>>,
    pub open_kit_editors: RwLock<HashMap<Uuid, KitEditorSession>>,
    pub open_spectator_tps: RwLock<HashMap<Uuid, (MatchId, Vec<Uuid>)>>,
    pub last_scoreboard: DashMap<Uuid, (String, Vec<String>)>,
    /// Reference-counted guard suppressing self-initiated `PlayerWorldChangeEvent` forfeit checks.
    pending_transfers: DashMap<Uuid, u32>,
    /// Tracks `(fighter_viewer, hidden_spectator)` visibility pairs applied by Duels so every
    /// spectator exit, match end, quit, or unmanaged world change reliably un-hides all pairs.
    spectator_hidden_pairs: Mutex<HashSet<(Uuid, Uuid)>>,
    pub lobby_npc: RwLock<Option<SpawnedDuelsNpc>>,
    pub npc_click_cooldowns: Mutex<HashMap<Uuid, Instant>>,
    pub(crate) npc_lifecycle_lock: Mutex<()>,
}

impl DuelsRuntime {
    pub fn new(
        config: DuelsConfig,
        config_path: Option<PathBuf>,
        storage: Arc<DuelsStorage>,
    ) -> Self {
        let kits_path = storage.path().with_file_name("duels_kits.json");
        Self::with_kit_storage(
            config,
            config_path,
            storage,
            Arc::new(KitLayoutStorage::new(kits_path)),
        )
    }

    pub fn with_kit_storage(
        config: DuelsConfig,
        config_path: Option<PathBuf>,
        storage: Arc<DuelsStorage>,
        kit_storage: Arc<KitLayoutStorage>,
    ) -> Self {
        Self {
            config: RwLock::new(config),
            config_path: RwLock::new(config_path),
            language: RwLock::new(ServerLanguage::Zh),
            storage,
            kit_storage,
            services: RwLock::new(None),
            state: Mutex::new(DuelsEngineState {
                next_match_id: 1,
                ..Default::default()
            }),
            open_selectors: RwLock::new(HashSet::new()),
            open_kit_pickers: RwLock::new(HashSet::new()),
            open_kit_editors: RwLock::new(HashMap::new()),
            open_spectator_tps: RwLock::new(HashMap::new()),
            last_scoreboard: DashMap::new(),
            pending_transfers: DashMap::new(),
            spectator_hidden_pairs: Mutex::new(HashSet::new()),
            lobby_npc: RwLock::new(None),
            npc_click_cooldowns: Mutex::new(HashMap::new()),
            npc_lifecycle_lock: Mutex::new(()),
        }
    }

    /// Records the active server localization language for command metadata (`CommandSpec`).
    pub fn set_language(&self, lang: ServerLanguage) {
        *self.language.write() = lang;
    }

    /// Returns the active server localization language.
    pub fn language(&self) -> ServerLanguage {
        *self.language.read()
    }

    /// Attaches the host [`ServiceRegistry`] so lifecycle callbacks can resolve optional
    /// cross-DSO services (`LobbyApi`, `ReplayApi`, `SocialApi`, `AuthApi`, `BedwarsApi`).
    pub fn attach_services(&self, services: Arc<ServiceRegistry>) {
        *self.services.write() = Some(services);
    }

    pub(crate) fn attached_services(&self) -> Option<Arc<ServiceRegistry>> {
        self.services.read().clone()
    }

    pub(crate) fn lobby_api(&self) -> Option<Arc<dyn LobbyApi>> {
        self.attached_services()
            .and_then(|s| s.get::<Arc<dyn LobbyApi>>())
    }

    pub(crate) fn replay_api(&self) -> Option<Arc<dyn ReplayApi>> {
        self.attached_services()
            .and_then(|s| s.get::<Arc<dyn ReplayApi>>())
    }

    /// Returns `true` if `world` is the configured Duels lobby or any lobby recognized by [`LobbyApi`].
    pub fn is_lobby_world(&self, world: &str) -> bool {
        if self.config.read().lobby_world == world {
            return true;
        }
        self.lobby_api()
            .is_some_and(|lobby| lobby.is_lobby_world(world))
    }

    /// Returns `true` if `AuthApi` reports `uuid` as locked (unauthenticated).
    pub fn is_auth_locked(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|auth| auth.is_locked(uuid))
    }

    /// Returns `true` if `BedwarsApi` reports `uuid` as currently in a BedWars arena.
    pub fn is_in_bedwars(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn BedwarsApi>>()
            .is_some_and(|bw| bw.player_arena(uuid).is_some())
    }

    /// Returns `true` if `SkywarsApi` reports `uuid` as currently in a SkyWars match.
    pub fn is_in_skywars(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn SkywarsApi>>()
            .is_some_and(|sw| sw.is_in_skywars(uuid))
    }

    /// Returns `true` if `ReplayApi` reports `uuid` as currently watching a replay playback session.
    pub fn is_watching_replay(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn ReplayApi>>()
            .is_some_and(|replay| replay.is_watching_replay(uuid))
    }

    /// Returns `true` if `uuid` is currently spectating a duel match (either as an external
    /// spectator OR as an eliminated `!alive` participant watching their match).
    pub fn is_duel_spectator(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        if st.spectator_match.contains_key(&uuid) {
            return true;
        }
        if let Some(&mid) = st.player_match.get(&uuid) {
            return st
                .matches
                .get(&mid)
                .is_some_and(|m| m.participant(uuid).is_some_and(|p| !p.alive));
        }
        false
    }

    /// Hides `spectator` from every alive `fighter` in the match and records the visibility pairs
    /// so exit / match end / quit / unmanaged world change always restore visibility cleanly.
    fn hide_spectator_from_fighters(
        &self,
        server: &dyn ServerHandle,
        spectator: Uuid,
        fighters: &[Uuid],
    ) {
        let mut to_hide = Vec::new();
        {
            let mut pairs = self.spectator_hidden_pairs.lock();
            for &fighter in fighters {
                if fighter != spectator && pairs.insert((fighter, spectator)) {
                    to_hide.push(fighter);
                }
            }
        }
        for fighter in to_hide {
            let _ = server.set_player_hidden(fighter, spectator, true);
        }
    }

    /// Un-hides any spectators that were hidden from `viewer` (e.g. when `viewer` is eliminated
    /// and transitions from alive fighter to spectator).
    fn unhide_spectators_for_viewer(&self, server: &dyn ServerHandle, viewer: Uuid) {
        let mut to_unhide = Vec::new();
        {
            let mut pairs = self.spectator_hidden_pairs.lock();
            pairs.retain(|&(v, t)| {
                if v == viewer {
                    to_unhide.push(t);
                    false
                } else {
                    true
                }
            });
        }
        for target in to_unhide {
            let _ = server.set_player_hidden(viewer, target, false);
        }
    }

    /// Restores every Duels-managed hidden-player visibility pair involving `uuid` (both where
    /// `uuid` was hidden as a spectator and where `uuid` was a fighter viewing hidden spectators).
    fn clear_hidden_pairs_for(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let mut to_unhide = Vec::new();
        {
            let mut pairs = self.spectator_hidden_pairs.lock();
            pairs.retain(|&(v, t)| {
                if v == uuid || t == uuid {
                    to_unhide.push((v, t));
                    false
                } else {
                    true
                }
            });
        }
        for (viewer, target) in to_unhide {
            let _ = server.set_player_hidden(viewer, target, false);
        }
    }

    /// Returns `true` if `uuid` is currently a participant in a `Countdown` or `Active` duel.
    pub fn is_in_active_or_countdown_duel(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        let Some(&mid) = st.player_match.get(&uuid) else {
            return false;
        };
        st.matches
            .get(&mid)
            .is_some_and(|m| m.phase.is_in_progress())
    }

    /// Returns `true` if `uuid` is currently a participant in any duel phase (`Countdown`/`Active`/`Ending`).
    pub fn is_in_any_duel(&self, uuid: Uuid) -> bool {
        self.state.lock().player_match.contains_key(&uuid)
    }

    /// Returns `true` if `uuid` is currently participating in or spectating any duel match.
    pub fn is_in_duel_or_spectating(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        st.player_match.contains_key(&uuid) || st.spectator_match.contains_key(&uuid)
    }

    /// Returns the queue bucket `uuid` is currently waiting in, if any.
    pub fn player_queue(&self, uuid: Uuid) -> Option<QueueKey> {
        self.state.lock().player_queue.get(&uuid).copied()
    }

    /// Returns `(total_playing, total_queued)` across all modes.
    pub fn live_counts(&self) -> (usize, usize) {
        let st = self.state.lock();
        let playing: usize = st
            .matches
            .values()
            .filter(|m| !m.phase.is_ending())
            .map(|m| m.participants.len())
            .sum();
        let queued = st.player_queue.len();
        (playing, queued)
    }

    /// Returns `(playing_in_bucket, queued_in_bucket)` for a specific `(DuelMode, TeamSize)`.
    pub fn bucket_counts(&self, key: QueueKey) -> (usize, usize) {
        let st = self.state.lock();
        let playing: usize = st
            .matches
            .values()
            .filter(|m| !m.phase.is_ending() && m.mode == key.mode && m.team_size == key.size)
            .map(|m| m.participants.len())
            .sum();
        let queued: usize = st
            .queues
            .get(&key)
            .map_or(0, |q| q.iter().map(|u| u.members.len()).sum());
        (playing, queued)
    }

    /// Returns `(playing, queued)` summed across `1v1` and `2v2` for `mode`.
    pub fn mode_counts(&self, mode: DuelMode) -> (usize, usize) {
        let (p1, q1) = self.bucket_counts(QueueKey::new(mode, TeamSize::OneVOne));
        let (p2, q2) = self.bucket_counts(QueueKey::new(mode, TeamSize::TwoVTwo));
        (p1 + p2, q1 + q2)
    }

    /// Returns the current world name of the match `uuid` is participating in, if any.
    pub fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        let st = self.state.lock();
        let mid = *st.player_match.get(&uuid)?;
        st.matches.get(&mid).map(|m| m.world_name.clone())
    }

    /// Returns current arena pool instances snapshot (useful for diagnostics & tests).
    pub fn pool_world_names(&self) -> Vec<String> {
        self.state
            .lock()
            .pool
            .instances()
            .iter()
            .map(|i| i.world_name.clone())
            .collect()
    }

    /// Returns `true` if `world_name` is currently marked `in_use` in the arena pool.
    pub fn is_pool_world_in_use(&self, world_name: &str) -> bool {
        self.state
            .lock()
            .pool
            .instances()
            .iter()
            .any(|i| i.world_name == world_name && i.in_use)
    }

    /// Pre-warms pooled arena worlds for all templates present on disk.
    pub fn prewarm_arenas(&self, server: &dyn ServerHandle) -> usize {
        let cfg = self.config.read().clone();
        let mut st = self.state.lock();
        let tick = st.tick;
        st.pool
            .prewarm(server, &cfg.arenas, cfg.warm_instances_per_map, tick)
    }

    fn begin_internal_transfer(&self, uuid: Uuid) {
        self.pending_transfers
            .entry(uuid)
            .and_modify(|c| *c = c.saturating_add(1))
            .or_insert(1);
    }

    fn end_internal_transfer(&self, uuid: Uuid) {
        let remove = if let Some(mut entry) = self.pending_transfers.get_mut(&uuid) {
            if *entry <= 1 {
                true
            } else {
                *entry -= 1;
                false
            }
        } else {
            false
        };
        if remove {
            self.pending_transfers.remove(&uuid);
        }
    }

    fn is_internal_transfer(&self, uuid: Uuid) -> bool {
        self.pending_transfers
            .get(&uuid)
            .is_some_and(|c| *c > 0)
    }

    fn lobby_destination(&self, server: &dyn ServerHandle) -> (String, Location) {
        let cfg = self.config.read();
        if let Some(lobby) = self.lobby_api() {
            if let Some(duels_lobby) = lobby.duels_lobby_world() {
                if server.world_names().iter().any(|w| w == &duels_lobby) {
                    let loc = server
                        .world_spawn_location(&duels_lobby)
                        .unwrap_or_else(|| cfg.lobby_spawn.to_location());
                    return (duels_lobby, loc);
                }
            }
        }
        let world = cfg.lobby_world.clone();
        let loc = server
            .world_spawn_location(&world)
            .unwrap_or_else(|| cfg.lobby_spawn.to_location());
        (world, loc)
    }

    fn clear_open_guis_for_player(&self, uuid: Uuid) {
        self.open_selectors.write().remove(&uuid);
        self.open_kit_pickers.write().remove(&uuid);
        self.open_kit_editors.write().remove(&uuid);
        self.open_spectator_tps.write().remove(&uuid);
    }

    /// Cleans all duel combat state and transfers `uuid` safely back to `duels_lobby` (if loaded)
    /// or `cfg.lobby_world` (`bw_lobby`).
    pub fn return_player_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let (lobby_world, lobby_spawn) = self.lobby_destination(server);
        self.state.lock().pending_respawn.remove(&uuid);
        self.clear_open_guis_for_player(uuid);
        self.last_scoreboard.remove(&uuid);
        self.reset_player_for_lobby(server, uuid);

        if server.get_player(uuid).is_none() {
            return;
        }
        server.anticheat_exempt_ticks(uuid, 40);
        if server.player_world(uuid).as_deref() != Some(lobby_world.as_str()) {
            self.begin_internal_transfer(uuid);
            let _ = server.transfer_player_world(uuid, &lobby_world, lobby_spawn);
            self.end_internal_transfer(uuid);
        } else {
            let _ = server.teleport_player(uuid, lobby_spawn);
        }
    }

    fn reset_player_for_lobby(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.clear_hidden_pairs_for(server, uuid);
        server.set_health(uuid, 20.0, 20);
        server.set_food_saturation(uuid, 20.0);
        reset_combat_modifiers(server, uuid);
        server.set_player_flight(uuid, false, false);
        server.set_invisible(uuid, false);
        server.set_fire_ticks(uuid, 0);
        server.clear_potion_effects(uuid);
        server.set_experience(uuid, 0.0, 0, 0);
        server.clear_inventory(uuid);
        let _ = server.set_gamemode(uuid, GameMode::Adventure);
        server.clear_sidebar_scoreboard(uuid);
    }

    fn clean_unmanaged_duel_exit(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.clear_open_guis_for_player(uuid);
        self.last_scoreboard.remove(&uuid);
        self.clear_hidden_pairs_for(server, uuid);
        server.clear_inventory(uuid);
        server.clear_potion_effects(uuid);
        server.set_fire_ticks(uuid, 0);
        reset_combat_modifiers(server, uuid);
        server.set_player_flight(uuid, false, false);
        server.set_invisible(uuid, false);
        server.set_experience(uuid, 0.0, 0, 0);
        server.clear_sidebar_scoreboard(uuid);
        if server
            .get_player(uuid)
            .is_some_and(|p| matches!(p.gamemode, GameMode::Spectator | GameMode::Survival))
        {
            let _ = server.set_gamemode(uuid, GameMode::Adventure);
        }
    }

    // ---- Queueing & Party Pairing ----

    /// Equips the dedicated Leave-Queue Red Bed in hotbar slot 7 (`window slot 43`) if `uuid` is
    /// online, not in a duel/spectator/Auth-lock/BedWars/Replay state, and slot 43 is currently
    /// empty or already holds our Leave-Queue Red Bed.
    pub fn equip_queue_leave_item(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        key: QueueKey,
    ) -> bool {
        if server.get_player(uuid).is_none()
            || self.is_in_duel_or_spectating(uuid)
            || Self::is_auth_locked(services, uuid)
            || Self::is_in_bedwars(services, uuid)
            || Self::is_in_skywars(services, uuid)
            || Self::is_watching_replay(services, uuid)
        {
            return false;
        }
        let slot_available = match server.get_player_slot(uuid, QUEUE_LEAVE_WINDOW_SLOT) {
            None => true,
            Some(ref it) => it.is_empty() || is_queue_leave_item(it),
        };
        if !slot_available {
            return false;
        }
        let item = queue_leave_bed_item(server.language(), key);
        server.set_player_slot(uuid, QUEUE_LEAVE_WINDOW_SLOT, Some(item));
        true
    }

    /// Clears the dedicated Leave-Queue Red Bed from hotbar slot 7 (`window slot 43`) ONLY if that
    /// slot currently holds our Leave-Queue Red Bed, and clears the player's ActionBar.
    pub fn clear_queue_leave_item(&self, server: &dyn ServerHandle, uuid: Uuid) {
        if server
            .get_player_slot(uuid, QUEUE_LEAVE_WINDOW_SLOT)
            .as_ref()
            .is_some_and(is_queue_leave_item)
        {
            server.set_player_slot(uuid, QUEUE_LEAVE_WINDOW_SLOT, None);
        }
        let _ = server.send_action_bar(uuid, ChatComponent::text(""));
    }

    fn cleanup_displaced_queue_mates(
        &self,
        server: &dyn ServerHandle,
        displaced: Vec<(Uuid, QueueKey, String)>,
    ) {
        if displaced.is_empty() {
            return;
        }
        let lang = server.language();
        for (mate, old_key, leaver_name) in displaced {
            self.clear_queue_leave_item(server, mate);
            let who = if leaver_name.is_empty() {
                lang.tr("队员", "A teammate").to_string()
            } else {
                leaver_name
            };
            let _ = server.send_message(
                mate,
                i18n::info_teammate_cancelled_queue(lang, &who, old_key),
            );
            if let Some(snap) = server.get_player(mate) {
                server.play_sound(mate, "random.click", snap.location, 0.8, 0.85);
            }
        }
    }

    /// Handles BedWars arena join & reconnect mutual exclusion: blocks joining if in a `Countdown`
    /// or `Active` duel, auto-dequeues (clearing Red Bed & ActionBar for player and any 2v2
    /// teammate) if queued, or exits spectating if spectating.
    pub fn on_bedwars_join_arena(
        &self,
        server: &dyn ServerHandle,
        player_uuid: Uuid,
        cancelled: &mut bool,
    ) {
        if *cancelled {
            return;
        }
        if self.is_in_active_or_countdown_duel(player_uuid) {
            *cancelled = true;
            let _ = server.send_message(
                player_uuid,
                i18n::err_bedwars_blocked_in_duel(server.language()),
            );
        } else if let Some((key, leaver_name, mates)) = {
            let mut st = self.state.lock();
            remove_from_queue_with_mates_locked(&mut st, player_uuid)
        } {
            let lang = server.language();
            self.clear_queue_leave_item(server, player_uuid);
            let _ = server.send_message(player_uuid, i18n::info_dequeued_for_bedwars(lang));
            if !mates.is_empty() {
                let who = if leaver_name.is_empty() {
                    server
                        .get_player(player_uuid)
                        .map(|p| p.username)
                        .unwrap_or_else(|| lang.tr("队员", "A teammate").to_string())
                } else {
                    leaver_name
                };
                let notice = i18n::info_teammate_cancelled_queue(lang, &who, key);
                for mate in mates {
                    self.clear_queue_leave_item(server, mate);
                    let _ = server.send_message(mate, notice.clone());
                    if let Some(snap) = server.get_player(mate) {
                        server.play_sound(mate, "random.click", snap.location, 0.8, 0.85);
                    }
                }
            }
            self.refresh_npc_hologram(server);
        } else if self.is_spectating(player_uuid) {
            self.stop_spectating(server, player_uuid, false);
        }
    }

    /// Adds `uuid` (or their 2-member party if leader queueing `2v2`) to the requested
    /// `(DuelMode, TeamSize)` queue and starts a match immediately when enough players have queued.
    /// Returns `true` if queued or launched successfully.
    pub fn enqueue_player(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        key: QueueKey,
    ) -> bool {
        let lang = server.language();
        if Self::is_auth_locked(services, uuid) {
            let _ = server.send_message(uuid, i18n::err_auth_locked(lang));
            return false;
        }
        if Self::is_in_bedwars(services, uuid) {
            let _ = server.send_message(uuid, i18n::err_in_bedwars(lang));
            return false;
        }
        if Self::is_in_skywars(services, uuid) {
            let _ = server.send_message(uuid, i18n::err_in_skywars(lang));
            return false;
        }
        if Self::is_watching_replay(services, uuid) {
            let _ = server.send_message(uuid, i18n::err_watching_replay(lang));
            return false;
        }
        let Some(player) = server.get_player(uuid) else {
            return false;
        };

        // Resolve optional party membership via SocialApi, filtering out offline members
        // (matching BedWars party resolution) so a lone remaining online member can queue 1v1
        // immediately when their party leader or teammate goes offline.
        let unit: QueueUnit = if let Some(social) = services.get::<Arc<dyn SocialApi>>() {
            if let Some(party) = social.party_of(uuid) {
                let mut online_members = Vec::with_capacity(party.members.len());
                for m in party.members {
                    if !online_members.contains(&m) && server.get_player(m).is_some() {
                        online_members.push(m);
                    }
                }
                if online_members.len() > 1 {
                    if party.leader != uuid {
                        let _ = server.send_message(uuid, i18n::err_party_only_leader(lang));
                        return false;
                    }
                    if key.size == TeamSize::OneVOne {
                        let _ = server.send_message(
                            uuid,
                            i18n::err_party_size_for_1v1(lang, online_members.len()),
                        );
                        return false;
                    }
                    if online_members.len() != 2 {
                        let _ = server.send_message(
                            uuid,
                            i18n::err_party_size_for_2v2(lang, online_members.len()),
                        );
                        return false;
                    }
                    let mut members = Vec::with_capacity(2);
                    for member_id in online_members {
                        let Some(snap) = server.get_player(member_id) else {
                            let _ = server.send_message(
                                uuid,
                                i18n::msg(
                                    lang,
                                    "§c有队伍成员当前不在线，无法加入 2v2 排队。",
                                    "§cA party member is offline and cannot queue for 2v2.",
                                ),
                            );
                            return false;
                        };
                        if Self::is_auth_locked(services, member_id) {
                            let _ = server.send_message(
                                uuid,
                                i18n::msg(
                                    lang,
                                    format!("§c队员 {} 尚未完成登录。", snap.username),
                                    format!("§cParty member {} has not logged in yet.", snap.username),
                                ),
                            );
                            return false;
                        }
                        if Self::is_in_bedwars(services, member_id) {
                            let _ = server.send_message(
                                uuid,
                                i18n::err_target_in_bedwars(lang, &snap.username),
                            );
                            return false;
                        }
                        if Self::is_in_skywars(services, member_id) {
                            let _ = server.send_message(
                                uuid,
                                i18n::err_target_in_skywars(lang, &snap.username),
                            );
                            return false;
                        }
                        if Self::is_watching_replay(services, member_id) {
                            let _ = server.send_message(
                                uuid,
                                i18n::err_target_watching_replay(lang, &snap.username),
                            );
                            return false;
                        }
                        if self.is_in_any_duel(member_id) {
                            let _ = server.send_message(
                                uuid,
                                i18n::msg(
                                    lang,
                                    format!("§c队员 {} 当前正在决斗中。", snap.username),
                                    format!("§cParty member {} is already in a duel.", snap.username),
                                ),
                            );
                            return false;
                        }
                        members.push((member_id, snap.username));
                    }
                    QueueUnit { members }
                } else {
                    QueueUnit {
                        members: vec![(uuid, player.username.clone())],
                    }
                }
            } else {
                QueueUnit {
                    members: vec![(uuid, player.username.clone())],
                }
            }
        } else {
            QueueUnit {
                members: vec![(uuid, player.username.clone())],
            }
        };

        // If any member is spectating a duel, exit spectator mode cleanly before queueing.
        for &(member_id, _) in &unit.members {
            if self.is_spectating(member_id) {
                self.stop_spectating(server, member_id, false);
            }
        }

        let cfg = self.config.read().clone();
        enum EnqueueOutcome {
            AlreadyQueued {
                count: usize,
                needed: usize,
                members_elapsed: Vec<(Uuid, u64)>,
            },
            Queued {
                cur_len: usize,
                needed: usize,
                pruned: Vec<Uuid>,
                displaced: Vec<(Uuid, QueueKey, String)>,
            },
            Launched {
                plan: MatchLaunchPlan,
                pruned: Vec<Uuid>,
                displaced: Vec<(Uuid, QueueKey, String)>,
            },
            PoolFull {
                err: String,
                pruned: Vec<Uuid>,
                displaced: Vec<(Uuid, QueueKey, String)>,
            },
            InMatch,
        }

        let outcome = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            let in_match = unit
                .members
                .iter()
                .any(|(member_id, _)| st.player_match.contains_key(member_id));
            if in_match {
                EnqueueOutcome::InMatch
            } else if unit
                .members
                .iter()
                .all(|(m, _)| st.player_queue.get(m) == Some(&key))
            {
                let tick = st.tick;
                let count = queue_player_count(st.queues.get(&key));
                let members_elapsed = unit
                    .members
                    .iter()
                    .map(|(m, _)| {
                        let elapsed = st
                            .queued_at
                            .get(m)
                            .map_or(0, |&t0| tick.saturating_sub(t0) / 20);
                        (*m, elapsed)
                    })
                    .collect();
                EnqueueOutcome::AlreadyQueued {
                    count,
                    needed: key.size.total_players(),
                    members_elapsed,
                }
            } else {
                // Leave any previous queue bucket for all unit members first.
                let unit_ids: HashSet<Uuid> = unit.members.iter().map(|(m, _)| *m).collect();
                let mut displaced: Vec<(Uuid, QueueKey, String)> = Vec::new();
                for &(member_id, _) in &unit.members {
                    if let Some((old_key, leaver_name, mates)) =
                        remove_from_queue_with_mates_locked(st, member_id)
                    {
                        for mate in mates {
                            if !unit_ids.contains(&mate) {
                                displaced.push((mate, old_key, leaver_name.clone()));
                            }
                        }
                    }
                }

                let tick = st.tick;
                let mut pruned: Vec<Uuid> = Vec::new();
                {
                    let q = st.queues.entry(key).or_default();
                    for &(member_id, _) in &unit.members {
                        st.player_queue.insert(member_id, key);
                        st.queued_at.insert(member_id, tick);
                    }
                    q.push_back(unit.clone());

                    // Prune stale/offline/locked/BedWars units from this bucket before matching.
                    let mut valid = VecDeque::new();
                    while let Some(u) = q.pop_front() {
                        let all_ok = !u.members.is_empty()
                            && u.members.iter().all(|(pid, _)| {
                                server.get_player(*pid).is_some()
                                    && !Self::is_auth_locked(services, *pid)
                                    && !Self::is_in_bedwars(services, *pid)
                                    && !Self::is_in_skywars(services, *pid)
                                    && !Self::is_watching_replay(services, *pid)
                                    && !st.player_match.contains_key(pid)
                            });
                        if all_ok {
                            valid.push_back(u);
                        } else {
                            for (pid, _) in &u.members {
                                st.player_queue.remove(pid);
                                st.queued_at.remove(pid);
                                pruned.push(*pid);
                            }
                        }
                    }
                    *q = valid;
                }

                let needed = key.size.total_players();
                if let Some(picked) = pop_matched_teams_locked(st, key) {
                    match create_match_locked(
                        st,
                        server,
                        &cfg,
                        key.mode,
                        key.size,
                        picked.team_a,
                        picked.team_b,
                        false,
                    ) {
                        Ok(plan) => EnqueueOutcome::Launched {
                            plan,
                            pruned,
                            displaced,
                        },
                        Err(err) => {
                            // Return picked units to front of queue if pool is temporarily full.
                            let q = st.queues.entry(key).or_default();
                            for u in picked.units.into_iter().rev() {
                                for (pid, _) in &u.members {
                                    st.player_queue.insert(*pid, key);
                                }
                                q.push_front(u);
                            }
                            for (pid, qtick) in picked.queued_at {
                                st.queued_at.insert(pid, qtick);
                            }
                            EnqueueOutcome::PoolFull {
                                err: err.to_string(),
                                pruned,
                                displaced,
                            }
                        }
                    }
                } else {
                    let cur_len = queue_player_count(st.queues.get(&key));
                    EnqueueOutcome::Queued {
                        cur_len,
                        needed,
                        pruned,
                        displaced,
                    }
                }
            }
        };

        match outcome {
            EnqueueOutcome::InMatch => {
                let _ = server.send_message(uuid, i18n::err_already_in_duel(lang));
                false
            }
            EnqueueOutcome::AlreadyQueued {
                count,
                needed,
                members_elapsed,
            } => {
                for (member_id, elapsed_secs) in members_elapsed {
                    self.equip_queue_leave_item(server, services, member_id, key);
                    let _ = server.send_action_bar(
                        member_id,
                        i18n::format_queue_action_bar(lang, key, count, needed, elapsed_secs),
                    );
                }
                let _ = server.send_message(uuid, i18n::info_queued(lang, key, count, needed));
                true
            }
            EnqueueOutcome::PoolFull {
                err,
                pruned,
                displaced,
            } => {
                for pid in pruned {
                    if server
                        .get_player_slot(pid, QUEUE_LEAVE_WINDOW_SLOT)
                        .as_ref()
                        .is_some_and(is_queue_leave_item)
                    {
                        server.set_player_slot(pid, QUEUE_LEAVE_WINDOW_SLOT, None);
                    }
                }
                self.cleanup_displaced_queue_mates(server, displaced);
                let _ = server.send_message(
                    uuid,
                    i18n::msg(
                        lang,
                        format!("§c暂时没有可用的竞技场实例：{err}"),
                        format!("§cNo duel arena instance available: {err}"),
                    ),
                );
                false
            }
            EnqueueOutcome::Queued {
                cur_len,
                needed,
                pruned,
                displaced,
            } => {
                for pid in pruned {
                    if server
                        .get_player_slot(pid, QUEUE_LEAVE_WINDOW_SLOT)
                        .as_ref()
                        .is_some_and(is_queue_leave_item)
                    {
                        server.set_player_slot(pid, QUEUE_LEAVE_WINDOW_SLOT, None);
                    }
                }
                self.cleanup_displaced_queue_mates(server, displaced);
                let msg = i18n::info_queued(lang, key, cur_len, needed);
                let bar = i18n::format_queue_action_bar(lang, key, cur_len, needed, 0);
                for &(member_id, _) in &unit.members {
                    self.equip_queue_leave_item(server, services, member_id, key);
                    let _ = server.send_message(member_id, msg.clone());
                    let _ = server.send_action_bar(member_id, bar.clone());
                    if let Some(snap) = server.get_player(member_id) {
                        server.play_sound(member_id, "random.orb", snap.location, 0.6, 1.2);
                    }
                }
                self.refresh_npc_hologram(server);
                true
            }
            EnqueueOutcome::Launched {
                plan,
                pruned,
                displaced,
            } => {
                for pid in pruned {
                    if server
                        .get_player_slot(pid, QUEUE_LEAVE_WINDOW_SLOT)
                        .as_ref()
                        .is_some_and(is_queue_leave_item)
                    {
                        server.set_player_slot(pid, QUEUE_LEAVE_WINDOW_SLOT, None);
                    }
                }
                self.cleanup_displaced_queue_mates(server, displaced);
                self.execute_match_launch(server, plan);
                self.refresh_npc_hologram(server);
                true
            }
        }
    }

    /// Removes `uuid` (and their queued party unit, if any) from any Duels queue.
    pub fn dequeue_player(&self, uuid: Uuid) -> Option<QueueKey> {
        let mut st = self.state.lock();
        remove_from_queue_locked(&mut st, uuid)
    }

    /// Launches an instant private party duel on a pooled arena between `team_a` and `team_b`.
    pub fn start_private_party_duel(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        _leader: Uuid,
        team_a: Vec<Uuid>,
        team_b: Vec<Uuid>,
        mode_key: &str,
    ) -> Result<(), String> {
        let lang = server.language();
        let Some(mode) = DuelMode::parse(mode_key) else {
            return Err(if lang.is_en() {
                format!("Unknown duels mode: {mode_key}")
            } else {
                format!(
                    "未知决斗模式：{mode_key}（可用：classic, nodebuff, builduhc, boxing, bow, op, combo）"
                )
            });
        };
        if team_a.is_empty() || team_b.is_empty() {
            return Err(lang
                .tr(
                    "两支队伍都至少需要 1 名在线玩家。",
                    "Both teams must have at least one player.",
                )
                .to_string());
        }

        let mut seen = HashSet::new();
        let mut resolved_a = Vec::with_capacity(team_a.len());
        let mut resolved_b = Vec::with_capacity(team_b.len());

        for (is_a, list) in [(true, &team_a), (false, &team_b)] {
            for &uid in list {
                if !seen.insert(uid) {
                    return Err(lang
                        .tr(
                            "队伍内战中存在重复的参赛玩家。",
                            "Duplicate participant across teams.",
                        )
                        .to_string());
                }
                let Some(snap) = server.get_player(uid) else {
                    return Err(lang
                        .tr(
                            "有队伍内战参与者当前不在线。",
                            "A party duel participant is offline.",
                        )
                        .to_string());
                };
                if Self::is_auth_locked(services, uid) {
                    return Err(if lang.is_en() {
                        format!("{} has not logged in yet.", snap.username)
                    } else {
                        format!("{} 尚未完成账号登录。", snap.username)
                    });
                }
                if Self::is_in_bedwars(services, uid) {
                    return Err(if lang.is_en() {
                        format!("{} is currently in BedWars.", snap.username)
                    } else {
                        format!("{} 当前正在起床战争对局中。", snap.username)
                    });
                }
                if Self::is_in_skywars(services, uid) {
                    return Err(if lang.is_en() {
                        format!("{} is currently in SkyWars.", snap.username)
                    } else {
                        format!("{} 当前正在空岛战争对局中。", snap.username)
                    });
                }
                if Self::is_watching_replay(services, uid) {
                    return Err(if lang.is_en() {
                        format!("{} is currently watching a replay.", snap.username)
                    } else {
                        format!("{} 当前正在观看回放。", snap.username)
                    });
                }
                if is_a {
                    resolved_a.push((uid, snap.username));
                } else {
                    resolved_b.push((uid, snap.username));
                }
            }
        }

        let team_size = if resolved_a.len() <= 1 && resolved_b.len() <= 1 {
            TeamSize::OneVOne
        } else {
            TeamSize::TwoVTwo
        };

        let cfg = self.config.read().clone();
        let (plan, detached_spectators, displaced_mates) = {
            let mut st = self.state.lock();
            for &(uid, ref name) in resolved_a.iter().chain(resolved_b.iter()) {
                if st.player_match.contains_key(&uid) {
                    return Err(if lang.is_en() {
                        format!("{name} is already in a duel.")
                    } else {
                        format!("{name} 当前已经在决斗对局中。")
                    });
                }
            }

            let all_uuids: Vec<Uuid> = resolved_a
                .iter()
                .chain(resolved_b.iter())
                .map(|(u, _)| *u)
                .collect();
            let all_set: HashSet<Uuid> = all_uuids.iter().copied().collect();

            let plan = create_match_locked(
                &mut st,
                server,
                &cfg,
                mode,
                team_size,
                resolved_a,
                resolved_b,
                true,
            )
            .map_err(|e| {
                if lang.is_en() {
                    format!("Failed to allocate duel arena: {e}")
                } else {
                    format!("暂时没有可用的决斗竞技场：{e}")
                }
            })?;

            let mut detached = Vec::new();
            let mut displaced = Vec::new();
            for uid in all_uuids {
                if let Some((old_key, leaver_name, mates)) =
                    remove_from_queue_with_mates_locked(&mut st, uid)
                {
                    for mate in mates {
                        if !all_set.contains(&mate) {
                            displaced.push((mate, old_key, leaver_name.clone()));
                        }
                    }
                }
                if let Some(old_mid) = st.spectator_match.remove(&uid) {
                    if let Some(old_m) = st.matches.get_mut(&old_mid) {
                        old_m.spectators.remove(&uid);
                    }
                    detached.push(uid);
                }
            }
            (plan, detached, displaced)
        };

        self.cleanup_displaced_queue_mates(server, displaced_mates);

        for uid in detached_spectators {
            self.last_scoreboard.remove(&uid);
            self.clear_open_guis_for_player(uid);
            self.clear_hidden_pairs_for(server, uid);
            server.clear_sidebar_scoreboard(uid);
            server.clear_inventory(uid);
            server.clear_potion_effects(uid);
            server.set_fire_ticks(uid, 0);
            reset_combat_modifiers(server, uid);
            server.set_player_flight(uid, false, false);
            server.set_invisible(uid, false);
            server.set_experience(uid, 0.0, 0, 0);
        }

        self.execute_match_launch(server, plan);
        self.refresh_npc_hologram(server);
        Ok(())
    }

    /// Handles `/duel leave` (leave queue, stop spectating, or forfeit/exit duel).
    pub fn handle_leave(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let lang = server.language();
        let dequeued = {
            let mut st = self.state.lock();
            let res = remove_from_queue_with_mates_locked(&mut st, uuid);
            if res.is_some() {
                st.pending_respawn.remove(&uuid);
            }
            res
        };
        if let Some((key, leaver_name, removed_teammates)) = dequeued {
            self.clear_queue_leave_item(server, uuid);
            let _ = server.send_message(uuid, i18n::info_left_queue(lang, key));
            if let Some(snap) = server.get_player(uuid) {
                server.play_sound(uuid, "random.click", snap.location, 0.8, 0.85);
            }
            if !removed_teammates.is_empty() {
                let who = if leaver_name.is_empty() {
                    server
                        .get_player(uuid)
                        .map(|p| p.username)
                        .unwrap_or_else(|| lang.tr("队员", "A teammate").to_string())
                } else {
                    leaver_name
                };
                let notice = i18n::info_teammate_cancelled_queue(lang, &who, key);
                for mate in removed_teammates {
                    self.clear_queue_leave_item(server, mate);
                    let _ = server.send_message(mate, notice.clone());
                    if let Some(snap) = server.get_player(mate) {
                        server.play_sound(mate, "random.click", snap.location, 0.8, 0.85);
                    }
                }
            }
            self.refresh_npc_hologram(server);
            return;
        }
        if self.is_spectating(uuid) {
            self.state.lock().pending_respawn.remove(&uuid);
            self.stop_spectating(server, uuid, true);
            return;
        }

        enum MatchLeaveKind {
            None,
            /// Alive participant during Countdown/Active -> forfeit + remove + return to lobby.
            ForfeitActive,
            /// Already eliminated (`!alive`) during Active or any participant during Ending -> exit immediately.
            ExitNow { in_ending: bool },
        }

        let leave_kind = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            st.pending_respawn.remove(&uuid);
            if let Some(&mid) = st.player_match.get(&uuid) {
                if let Some(m) = st.matches.get_mut(&mid) {
                    if m.phase.is_in_progress() {
                        if m.participant(uuid).is_some_and(|p| p.alive) {
                            MatchLeaveKind::ForfeitActive
                        } else {
                            // Eliminated 2v2 teammate spectating surviving teammate:
                            // keep participant entry in `m.participants` for fair post-match stats,
                            // but detach from `st.player_match` so the player can return immediately.
                            st.player_match.remove(&uuid);
                            MatchLeaveKind::ExitNow { in_ending: false }
                        }
                    } else {
                        // In Ending phase: remove and return immediately.
                        m.participants.retain(|p| p.uuid != uuid);
                        st.player_match.remove(&uuid);
                        MatchLeaveKind::ExitNow { in_ending: true }
                    }
                } else {
                    st.player_match.remove(&uuid);
                    MatchLeaveKind::None
                }
            } else {
                MatchLeaveKind::None
            }
        };

        match leave_kind {
            MatchLeaveKind::ForfeitActive => {
                let _ = server.send_message(
                    uuid,
                    i18n::msg(lang, "§e你已认输并离开对局。", "§eYou forfeited the duel."),
                );
                self.eliminate_player(server, uuid, None, DamageCause::Custom, false);
                {
                    let mut st = self.state.lock();
                    st.player_match.remove(&uuid);
                    st.pending_respawn.remove(&uuid);
                }
                self.return_player_to_lobby(server, uuid);
                self.refresh_npc_hologram(server);
            }
            MatchLeaveKind::ExitNow { in_ending } => {
                self.return_player_to_lobby(server, uuid);
                if !in_ending {
                    let _ = server.send_message(
                        uuid,
                        i18n::msg(
                            lang,
                            "§e已退出决斗对局并返回大厅。",
                            "§eLeft the duel and returned to the lobby.",
                        ),
                    );
                }
                self.refresh_npc_hologram(server);
            }
            MatchLeaveKind::None => {
                let _ = server.send_message(uuid, i18n::err_not_in_queue_or_duel(lang));
            }
        }
    }

    // ---- 1v1 Direct Challenges ----

    pub fn send_challenge(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        sender_uuid: Uuid,
        target_name: &str,
        mode: DuelMode,
    ) {
        let lang = server.language();
        if Self::is_auth_locked(services, sender_uuid) {
            let _ = server.send_message(sender_uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, sender_uuid) {
            let _ = server.send_message(sender_uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, sender_uuid) {
            let _ = server.send_message(sender_uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, sender_uuid) {
            let _ = server.send_message(sender_uuid, i18n::err_watching_replay(lang));
            return;
        }
        let Some(sender) = server.get_player(sender_uuid) else {
            return;
        };
        if self.is_in_any_duel(sender_uuid) {
            let _ = server.send_message(sender_uuid, i18n::err_already_in_duel(lang));
            return;
        }

        let Some(target) = server.get_player_by_name(target_name) else {
            let _ = server.send_message(
                sender_uuid,
                i18n::msg(
                    lang,
                    format!("§c未找到在线玩家：{target_name}"),
                    format!("§cPlayer not found: {target_name}"),
                ),
            );
            return;
        };
        if target.uuid == sender_uuid {
            let _ = server.send_message(
                sender_uuid,
                i18n::msg(
                    lang,
                    "§c你不能向自己发起决斗。",
                    "§cYou cannot challenge yourself.",
                ),
            );
            return;
        }
        if Self::is_auth_locked(services, target.uuid) {
            let _ = server.send_message(
                sender_uuid,
                i18n::msg(
                    lang,
                    format!("§c玩家 {} 尚未完成登录。", target.username),
                    format!("§c{} has not logged in yet.", target.username),
                ),
            );
            return;
        }
        if Self::is_in_bedwars(services, target.uuid) {
            let _ = server.send_message(
                sender_uuid,
                i18n::err_target_in_bedwars(lang, &target.username),
            );
            return;
        }
        if Self::is_in_skywars(services, target.uuid) {
            let _ = server.send_message(
                sender_uuid,
                i18n::err_target_in_skywars(lang, &target.username),
            );
            return;
        }
        if Self::is_watching_replay(services, target.uuid) {
            let _ = server.send_message(
                sender_uuid,
                i18n::err_target_watching_replay(lang, &target.username),
            );
            return;
        }

        let challenge_timeout_secs = self.config.read().challenge_timeout_secs;
        let timeout_ticks = challenge_timeout_secs * 20;
        {
            let mut st = self.state.lock();
            if st.player_match.contains_key(&target.uuid) {
                drop(st);
                let _ = server.send_message(
                    sender_uuid,
                    i18n::msg(
                        lang,
                        format!("§c玩家 {} 当前正在决斗中。", target.username),
                        format!("§c{} is already in a duel.", target.username),
                    ),
                );
                return;
            }
            let now = st.tick;
            st.challenges.retain(|c| {
                c.expires_at_tick > now
                    && !(c.challenger == sender_uuid && c.target == target.uuid)
            });
            st.challenges.push(PendingChallenge {
                challenger: sender_uuid,
                challenger_name: sender.username.clone(),
                target: target.uuid,
                target_name: target.username.clone(),
                mode,
                expires_at_tick: now + timeout_ticks,
            });
        }

        let _ = server.send_message(
            sender_uuid,
            i18n::info_challenge_sent(lang, &target.username, mode, challenge_timeout_secs),
        );
        let _ = server.send_message(
            target.uuid,
            i18n::info_challenge_received(lang, &sender.username, mode),
        );
    }

    pub fn accept_challenge(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        target_uuid: Uuid,
        challenger_name: Option<&str>,
    ) {
        let lang = server.language();
        if Self::is_auth_locked(services, target_uuid) {
            let _ = server.send_message(target_uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, target_uuid) {
            let _ = server.send_message(target_uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, target_uuid) {
            let _ = server.send_message(target_uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, target_uuid) {
            let _ = server.send_message(target_uuid, i18n::err_watching_replay(lang));
            return;
        }
        let Some(target) = server.get_player(target_uuid) else {
            return;
        };

        let cfg = self.config.read().clone();
        let (launch, detached_spectators, displaced_mates): (
            MatchLaunchPlan,
            Vec<Uuid>,
            Vec<(Uuid, QueueKey, String)>,
        ) = {
            let mut st = self.state.lock();
            if st.player_match.contains_key(&target_uuid) {
                drop(st);
                let _ = server.send_message(target_uuid, i18n::err_already_in_duel(lang));
                return;
            }
            let now = st.tick;
            st.challenges.retain(|c| c.expires_at_tick > now);

            let idx = match challenger_name {
                Some(name) => st.challenges.iter().rposition(|c| {
                    c.target == target_uuid && c.challenger_name.eq_ignore_ascii_case(name)
                }),
                None => st.challenges.iter().rposition(|c| c.target == target_uuid),
            };
            let Some(idx) = idx else {
                drop(st);
                let _ = server.send_message(
                    target_uuid,
                    i18n::msg(
                        lang,
                        "§c没有找到待处理的决斗邀请。",
                        "§cNo pending duel request found.",
                    ),
                );
                return;
            };
            let challenge = st.challenges.remove(idx);

            let Some(challenger_snap) = server.get_player(challenge.challenger) else {
                drop(st);
                let _ = server.send_message(
                    target_uuid,
                    i18n::msg(
                        lang,
                        format!("§c发起者 {} 已离线。", challenge.challenger_name),
                        format!("§c{} is no longer online.", challenge.challenger_name),
                    ),
                );
                return;
            };
            if Self::is_auth_locked(services, challenge.challenger)
                || Self::is_in_bedwars(services, challenge.challenger)
                || Self::is_in_skywars(services, challenge.challenger)
                || Self::is_watching_replay(services, challenge.challenger)
                || st.player_match.contains_key(&challenge.challenger)
            {
                drop(st);
                let _ = server.send_message(
                    target_uuid,
                    i18n::msg(
                        lang,
                        format!("§c{} 当前无法开始决斗。", challenger_snap.username),
                        format!(
                            "§c{} is currently unavailable for a duel.",
                            challenger_snap.username
                        ),
                    ),
                );
                return;
            }

            let plan = match create_match_locked(
                &mut st,
                server,
                &cfg,
                challenge.mode,
                TeamSize::OneVOne,
                vec![(challenge.challenger, challenger_snap.username)],
                vec![(target_uuid, target.username)],
                false,
            ) {
                Ok(plan) => plan,
                Err(err) => {
                    drop(st);
                    let _ = server.send_message(
                        target_uuid,
                        i18n::msg(
                            lang,
                            format!("§c无法启动竞技场：{err}"),
                            format!("§cFailed to allocate arena: {err}"),
                        ),
                    );
                    return;
                }
            };

            // Dequeue both players if either was waiting in a queue, and cleanly detach
            // BOTH challenger and target from any spectated match before launching.
            let mut displaced = Vec::new();
            for uid in [challenge.challenger, target_uuid] {
                if let Some((old_key, leaver_name, mates)) =
                    remove_from_queue_with_mates_locked(&mut st, uid)
                {
                    for mate in mates {
                        if mate != challenge.challenger && mate != target_uuid {
                            displaced.push((mate, old_key, leaver_name.clone()));
                        }
                    }
                }
            }
            let mut detached = Vec::new();
            for uid in [challenge.challenger, target_uuid] {
                if let Some(old_mid) = st.spectator_match.remove(&uid) {
                    if let Some(old_m) = st.matches.get_mut(&old_mid) {
                        old_m.spectators.remove(&uid);
                    }
                    detached.push(uid);
                }
            }
            (plan, detached, displaced)
        };

        self.cleanup_displaced_queue_mates(server, displaced_mates);

        for uid in detached_spectators {
            self.last_scoreboard.remove(&uid);
            self.clear_open_guis_for_player(uid);
            self.clear_hidden_pairs_for(server, uid);
            server.clear_sidebar_scoreboard(uid);
            server.clear_inventory(uid);
            server.clear_potion_effects(uid);
            server.set_fire_ticks(uid, 0);
            reset_combat_modifiers(server, uid);
            server.set_player_flight(uid, false, false);
            server.set_invisible(uid, false);
            server.set_experience(uid, 0.0, 0, 0);
        }

        self.execute_match_launch(server, launch);
        self.refresh_npc_hologram(server);
    }

    pub fn decline_challenge(
        &self,
        server: &dyn ServerHandle,
        target_uuid: Uuid,
        challenger_name: Option<&str>,
    ) {
        let lang = server.language();
        let declined = {
            let mut st = self.state.lock();
            let now = st.tick;
            st.challenges.retain(|c| c.expires_at_tick > now);
            let idx = match challenger_name {
                Some(name) => st.challenges.iter().rposition(|c| {
                    c.target == target_uuid && c.challenger_name.eq_ignore_ascii_case(name)
                }),
                None => st.challenges.iter().rposition(|c| c.target == target_uuid),
            };
            idx.map(|i| st.challenges.remove(i))
        };

        let Some(ch) = declined else {
            let _ = server.send_message(
                target_uuid,
                i18n::msg(
                    lang,
                    "§c没有找到待处理的决斗邀请。",
                    "§cNo pending duel request found.",
                ),
            );
            return;
        };

        let _ = server.send_message(
            target_uuid,
            i18n::info_challenge_declined_target(lang, &ch.challenger_name),
        );
        if server.get_player(ch.challenger).is_some() {
            let _ = server.send_message(
                ch.challenger,
                i18n::info_challenge_declined_sender(lang, &ch.target_name),
            );
        }
    }

    // ---- Spectating ----

    pub fn is_spectating(&self, uuid: Uuid) -> bool {
        self.state.lock().spectator_match.contains_key(&uuid)
    }

    pub fn spectate_player(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        viewer_uuid: Uuid,
        target_name: &str,
    ) {
        let lang = server.language();
        if Self::is_auth_locked(services, viewer_uuid) {
            let _ = server.send_message(viewer_uuid, i18n::err_auth_locked(lang));
            return;
        }
        if Self::is_in_bedwars(services, viewer_uuid) {
            let _ = server.send_message(viewer_uuid, i18n::err_in_bedwars(lang));
            return;
        }
        if Self::is_in_skywars(services, viewer_uuid) {
            let _ = server.send_message(viewer_uuid, i18n::err_in_skywars(lang));
            return;
        }
        if Self::is_watching_replay(services, viewer_uuid) {
            let _ = server.send_message(viewer_uuid, i18n::err_watching_replay(lang));
            return;
        }

        let target_info = {
            let mut st = self.state.lock();
            if st.player_match.contains_key(&viewer_uuid) {
                drop(st);
                let _ = server.send_message(viewer_uuid, i18n::err_already_in_duel(lang));
                return;
            }
            let found = st.matches.values().find_map(|m| {
                if m.phase.is_ending() {
                    return None;
                }
                let matched_name = m
                    .participants
                    .iter()
                    .find(|p| p.username.eq_ignore_ascii_case(target_name))
                    .map(|p| p.username.clone())?;
                let alive_fighters: Vec<Uuid> = m
                    .participants
                    .iter()
                    .filter(|p| p.alive)
                    .map(|p| p.uuid)
                    .collect();
                Some((
                    m.id,
                    m.world_name.clone(),
                    m.template.spectator_spawn.to_location(),
                    matched_name,
                    alive_fighters,
                ))
            });
            let Some((mid, world_name, spec_loc, matched_name, alive_fighters)) = found else {
                drop(st);
                let _ = server.send_message(
                    viewer_uuid,
                    i18n::msg(
                        lang,
                        format!("§c未找到正在进行决斗的玩家：{target_name}"),
                        format!("§cNo active duel found for player: {target_name}"),
                    ),
                );
                return;
            };

            // Auto-dequeue if queued, and switch cleanly if already spectating another match.
            let dequeued = remove_from_queue_with_mates_locked(&mut st, viewer_uuid);
            if let Some(old_mid) = st.spectator_match.insert(viewer_uuid, mid) {
                if old_mid != mid {
                    if let Some(old_m) = st.matches.get_mut(&old_mid) {
                        old_m.spectators.remove(&viewer_uuid);
                    }
                }
            }
            if let Some(m) = st.matches.get_mut(&mid) {
                m.spectators.insert(viewer_uuid);
            }
            (mid, world_name, spec_loc, matched_name, alive_fighters, dequeued)
        };

        let (mid, world_name, spec_loc, matched_name, alive_fighters, dequeued) = target_info;
        if let Some((qkey, leaver_name, mates)) = dequeued {
            self.clear_queue_leave_item(server, viewer_uuid);
            let displaced = mates
                .into_iter()
                .map(|m| (m, qkey, leaver_name.clone()))
                .collect();
            self.cleanup_displaced_queue_mates(server, displaced);
        }
        // Clear any stale open Duels GUIs and prior match hidden pairs (if switching spectated
        // matches), then hide from all alive fighters BEFORE world transfer so fighters never see
        // a 1-frame flash!
        self.clear_open_guis_for_player(viewer_uuid);
        self.clear_hidden_pairs_for(server, viewer_uuid);
        self.hide_spectator_from_fighters(server, viewer_uuid, &alive_fighters);
        server.anticheat_exempt_ticks(viewer_uuid, 40);
        self.begin_internal_transfer(viewer_uuid);
        let transferred = server.transfer_player_world(viewer_uuid, &world_name, spec_loc);
        self.end_internal_transfer(viewer_uuid);
        if !transferred {
            self.clear_hidden_pairs_for(server, viewer_uuid);
            let mut st = self.state.lock();
            st.spectator_match.remove(&viewer_uuid);
            if let Some(m) = st.matches.get_mut(&mid) {
                m.spectators.remove(&viewer_uuid);
            }
            return;
        }
        server.clear_potion_effects(viewer_uuid);
        server.set_fire_ticks(viewer_uuid, 0);
        reset_combat_modifiers(server, viewer_uuid);
        server.set_experience(viewer_uuid, 0.0, 0, 0);
        server.set_health(viewer_uuid, 20.0, 20);
        // Adventure + flight + invisibility keeps the spectator hotbar visible on 1.8.9–26.4.1+.
        let _ = server.set_gamemode(viewer_uuid, GameMode::Adventure);
        equip_spectator_tools(server, viewer_uuid);
        let _ = server.send_message(
            viewer_uuid,
            i18n::msg(
                lang,
                format!("§a正在观战 §f{matched_name} §a的决斗。右键指南针传送，或输入 §e/duel leave §a退出。"),
                format!("§aNow spectating §f{matched_name}§a's duel. Right-click Compass to teleport or run §e/duel leave §ato exit."),
            ),
        );
        self.refresh_match_scoreboards(server, mid);
    }

    pub fn stop_spectating(&self, server: &dyn ServerHandle, uuid: Uuid, notify: bool) {
        let removed = {
            let mut st = self.state.lock();
            let mid = st.spectator_match.remove(&uuid);
            if let Some(m_id) = mid {
                if let Some(m) = st.matches.get_mut(&m_id) {
                    m.spectators.remove(&uuid);
                }
            }
            mid.is_some()
        };
        if removed {
            self.return_player_to_lobby(server, uuid);
            if notify {
                let lang = server.language();
                let _ = server.send_message(
                    uuid,
                    i18n::msg(lang, "§e已退出决斗观战。", "§eStopped spectating the duel."),
                );
            }
        }
    }

    // ---- Match Execution & Elimination ----

    fn execute_match_launch(&self, server: &dyn ServerHandle, plan: MatchLaunchPlan) {
        let lang = server.language();
        let countdown_secs = self.config.read().countdown_secs;

        for &(uuid, spawn_loc) in &plan.transfers {
            self.clear_queue_leave_item(server, uuid);
            self.clear_open_guis_for_player(uuid);
            self.clear_hidden_pairs_for(server, uuid);
            server.anticheat_exempt_ticks(uuid, 40);
            self.begin_internal_transfer(uuid);
            let _ = server.transfer_player_world(uuid, &plan.world_name, spawn_loc);
            self.end_internal_transfer(uuid);
            let custom_layout = self.kit_storage.get_layout(uuid, plan.mode);
            prepare_player_for_duel_with_layout(server, uuid, plan.mode, custom_layout.as_ref());
            let _ = server.send_message(
                uuid,
                i18n::msg(
                    lang,
                    format!(
                        "§a对局开始！模式：§e{} {} §7| 地图：§f{}",
                        plan.mode.display_name(lang),
                        plan.team_size.label(),
                        plan.map_display_name
                    ),
                    format!(
                        "§aMatch starting! Mode: §e{} {} §7| Map: §f{}",
                        plan.mode.short_name(),
                        plan.team_size.label(),
                        plan.map_display_name
                    ),
                ),
            );
            let _ = server.send_title(
                uuid,
                Some(ChatComponent::from_legacy_str(&format!(
                    "§e§l{countdown_secs}"
                ))),
                Some(ChatComponent::from_legacy_str(lang.tr(
                    "§7准备战斗...",
                    "§7Get ready to fight...",
                ))),
                0,
                22,
                5,
            );
            server.play_sound(uuid, "random.click", spawn_loc, 1.0, 1.0);
        }

        self.refresh_match_scoreboards(server, plan.match_id);
    }

    /// Idempotently eliminates `victim` from their current duel match.
    pub fn eliminate_player(
        &self,
        server: &dyn ServerHandle,
        victim: Uuid,
        killer_hint: Option<Uuid>,
        cause: DamageCause,
        record_respawn: bool,
    ) {
        let cfg = self.config.read().clone();
        let lang = server.language();

        enum EliminationOutcome {
            BecameSpectator {
                match_id: MatchId,
                world_name: String,
                spectator_spawn: Location,
                victim_name: String,
                killer_uuid: Option<Uuid>,
                killer_name: Option<String>,
                alive_fighters: Vec<Uuid>,
                viewers: Vec<Uuid>,
            },
            MatchConcluded {
                match_id: MatchId,
                world_name: String,
                spectator_spawn: Location,
                mode: DuelMode,
                is_private: bool,
                replay_started: bool,
                killer_uuid: Option<Uuid>,
                winning_team: Option<DuelTeam>,
                winners: Vec<(Uuid, String)>,
                losers: Vec<(Uuid, String)>,
                alive_fighters: Vec<Uuid>,
                viewers: Vec<Uuid>,
                winner_hp_pots: Vec<(String, f32, usize)>,
                hits_summary: Vec<(String, u32)>,
            },
        }

        let outcome = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            let Some(&mid) = st.player_match.get(&victim) else {
                return;
            };
            let tick = st.tick;
            let Some(m) = st.matches.get_mut(&mid) else {
                return;
            };
            if !m.phase.is_in_progress() {
                return;
            }
            let Some(p_idx) = m.participants.iter().position(|p| p.uuid == victim) else {
                return;
            };
            if !m.participants[p_idx].alive {
                return;
            }

            m.participants[p_idx].alive = false;
            m.participants[p_idx].pearl_cooldown_ticks = 0;
            m.participants[p_idx].final_hp = 0.0;
            m.participants[p_idx].final_pots = 0;
            let victim_name = m.participants[p_idx].username.clone();
            let resolved_killer = killer_hint.or_else(|| {
                m.participants[p_idx]
                    .last_attacker
                    .and_then(|(att, t)| (tick.saturating_sub(t) <= 200).then_some(att))
            });
            let killer_name = resolved_killer.and_then(|k| {
                m.participants
                    .iter()
                    .find(|p| p.uuid == k)
                    .map(|p| p.username.clone())
            });

            // Despawn victim's in-flight pearls immediately.
            despawn_pearls(&m.world_name, &mut m.active_pearls, Some(victim), server);

            let alive_a = m.alive_count(DuelTeam::A);
            let alive_b = m.alive_count(DuelTeam::B);

            if alive_a > 0 && alive_b > 0 {
                let spec_spawn = m.template.spectator_spawn.to_location();
                let world_name = m.world_name.clone();
                let alive_fighters: Vec<Uuid> = m
                    .participants
                    .iter()
                    .filter(|p| p.alive)
                    .map(|p| p.uuid)
                    .collect();
                let viewers = m.all_viewers();
                if record_respawn {
                    st.pending_respawn.insert(
                        victim,
                        PendingRespawnTarget::MatchSpectator {
                            world: world_name.clone(),
                            location: spec_spawn,
                        },
                    );
                }
                EliminationOutcome::BecameSpectator {
                    match_id: mid,
                    world_name,
                    spectator_spawn: spec_spawn,
                    victim_name,
                    killer_uuid: resolved_killer,
                    killer_name,
                    alive_fighters,
                    viewers,
                }
            } else {
                let winning_team = match (alive_a > 0, alive_b > 0) {
                    (true, false) => Some(DuelTeam::A),
                    (false, true) => Some(DuelTeam::B),
                    _ => None,
                };
                m.phase = MatchPhase::Ending {
                    ticks_remaining: cfg.ending_ticks(),
                    winning_team,
                };
                let replay_started = m.replay_started;
                m.replay_finalized = true;

                despawn_pearls(&m.world_name, &mut m.active_pearls, None, server);
                for p in &mut m.participants {
                    p.pearl_cooldown_ticks = 0;
                    if p.alive {
                        p.final_hp = server.get_player(p.uuid).map_or(20.0, |s| s.health);
                        p.final_pots = if m.mode == DuelMode::NoDebuff {
                            count_remaining_splash_heals(server, p.uuid)
                        } else {
                            0
                        };
                    }
                }

                if record_respawn {
                    st.pending_respawn
                        .insert(victim, PendingRespawnTarget::Lobby);
                }

                let (winners, losers) = match winning_team {
                    Some(wt) => (m.team_members(wt), m.team_members(wt.opposite())),
                    None => (Vec::new(), Vec::new()),
                };
                let winner_hp_pots: Vec<(String, f32, usize)> = m
                    .participants
                    .iter()
                    .filter(|p| winning_team == Some(p.team) && p.alive)
                    .map(|p| (p.username.clone(), p.final_hp, p.final_pots))
                    .collect();
                let hits_summary: Vec<(String, u32)> = m
                    .participants
                    .iter()
                    .map(|p| (p.username.clone(), p.hits_landed))
                    .collect();
                let alive_fighters: Vec<Uuid> = m
                    .participants
                    .iter()
                    .filter(|p| p.alive)
                    .map(|p| p.uuid)
                    .collect();
                let viewers = m.all_viewers();
                let mode = m.mode;
                let is_private = m.is_private;
                let world_name = m.world_name.clone();
                let spectator_spawn = m.template.spectator_spawn.to_location();
                EliminationOutcome::MatchConcluded {
                    match_id: mid,
                    world_name,
                    spectator_spawn,
                    mode,
                    is_private,
                    replay_started,
                    killer_uuid: resolved_killer,
                    winning_team,
                    winners,
                    losers,
                    alive_fighters,
                    viewers,
                    winner_hp_pots,
                    hits_summary,
                }
            }
        };

        // Reset victim fire, XP & combat modifiers outside lock.
        server.set_fire_ticks(victim, 0);
        server.set_experience(victim, 0.0, 0, 0);
        reset_combat_modifiers(server, victim);

        match outcome {
            EliminationOutcome::BecameSpectator {
                match_id,
                world_name,
                spectator_spawn,
                victim_name,
                killer_uuid,
                killer_name,
                alive_fighters,
                viewers,
            } => {
                if let Some(replay) = self.replay_api() {
                    replay.record_custom_event(
                        &world_name,
                        "elimination",
                        killer_uuid,
                        Some(victim),
                        &format!("{cause:?}"),
                    );
                }
                self.unhide_spectators_for_viewer(server, victim);
                if server.player_world(victim).as_deref() == Some(world_name.as_str()) {
                    server.set_health(victim, 20.0, 20);
                    server.clear_potion_effects(victim);
                    let _ = server.set_gamemode(victim, GameMode::Adventure);
                    equip_spectator_tools(server, victim);
                    self.hide_spectator_from_fighters(server, victim, &alive_fighters);
                    server.anticheat_exempt_ticks(victim, 20);
                    let _ = server.teleport_player(victim, spectator_spawn);
                }

                let elim_msg = match killer_name {
                    Some(k) => i18n::msg(
                        lang,
                        format!("§c{victim_name} §7被 §e{k} §7淘汰！"),
                        format!("§c{victim_name} §7was eliminated by §e{k}§7!"),
                    ),
                    None if cause == DamageCause::Void => i18n::msg(
                        lang,
                        format!("§c{victim_name} §7掉入虚空被淘汰！"),
                        format!("§c{victim_name} §7fell into the void!"),
                    ),
                    None => i18n::msg(
                        lang,
                        format!("§c{victim_name} §7已被淘汰！"),
                        format!("§c{victim_name} §7was eliminated!"),
                    ),
                };
                for v in viewers {
                    if server.player_world(v).as_deref() == Some(world_name.as_str()) {
                        let _ = server.send_message(v, elim_msg.clone());
                    }
                }
                self.refresh_match_scoreboards(server, match_id);
            }
            EliminationOutcome::MatchConcluded {
                match_id,
                world_name,
                spectator_spawn,
                mode,
                is_private,
                replay_started,
                killer_uuid,
                winning_team,
                winners,
                losers,
                alive_fighters,
                viewers,
                winner_hp_pots,
                hits_summary,
            } => {
                if let Some(replay) = self.replay_api() {
                    if replay_started {
                        replay.record_custom_event(
                            &world_name,
                            "elimination",
                            killer_uuid,
                            Some(victim),
                            &format!("{cause:?}"),
                        );
                        let winner_names: Vec<&str> =
                            winners.iter().map(|(_, n)| n.as_str()).collect();
                        let summary_text = if winner_names.is_empty() {
                            "Draw".to_string()
                        } else {
                            format!("Winner: {}", winner_names.join(", "))
                        };
                        replay.finish_recording(&world_name, &summary_text);
                    } else {
                        replay.abort_recording(&world_name);
                    }
                }

                if cause == DamageCause::Void
                    && server.player_world(victim).as_deref() == Some(world_name.as_str())
                {
                    let _ = server.set_gamemode(victim, GameMode::Adventure);
                    server.set_player_flight(victim, true, true);
                    server.set_invisible(victim, true);
                    self.unhide_spectators_for_viewer(server, victim);
                    self.hide_spectator_from_fighters(server, victim, &alive_fighters);
                    server.anticheat_movement_exempt_ticks(victim, 20);
                    let _ = server.teleport_player(victim, spectator_spawn);
                }

                self.finish_match_concluded(
                    server,
                    &cfg,
                    match_id,
                    &world_name,
                    mode,
                    is_private,
                    winning_team,
                    &winners,
                    &losers,
                    &viewers,
                    &winner_hp_pots,
                    &hits_summary,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_match_concluded(
        &self,
        server: &dyn ServerHandle,
        cfg: &DuelsConfig,
        match_id: MatchId,
        world_name: &str,
        mode: DuelMode,
        is_private: bool,
        winning_team: Option<DuelTeam>,
        winners: &[(Uuid, String)],
        losers: &[(Uuid, String)],
        viewers: &[Uuid],
        winner_hp_pots: &[(String, f32, usize)],
        hits_summary: &[(String, u32)],
    ) {
        let lang = server.language();

        // Reset XP, fire & all combat modifiers for participants still in this match world.
        for (u, _) in winners.iter().chain(losers.iter()) {
            if server.player_world(*u).as_deref() == Some(world_name) {
                server.set_fire_ticks(*u, 0);
                server.set_experience(*u, 0.0, 0, 0);
                reset_combat_modifiers(server, *u);
            }
        }

        let elo_deltas = if winning_team.is_some() && !is_private {
            self.storage.record_match(
                mode,
                winners,
                losers,
                cfg.elo_k_factor,
                cfg.elo_initial,
                cfg.elo_floor,
            )
        } else {
            Vec::new()
        };

        {
            let mut st = self.state.lock();
            if let Some(m) = st.matches.get_mut(&match_id) {
                m.elo_deltas = elo_deltas;
            }
        }

        let winner_names: Vec<String> = winners.iter().map(|(_, n)| n.clone()).collect();
        let winner_line = if winner_hp_pots.is_empty() || mode == DuelMode::Boxing {
            if winner_names.is_empty() {
                lang.tr("§e结果：平局", "§eResult: Draw").to_string()
            } else if lang.is_en() {
                format!("§aWinner: §f{}", winner_names.join(", "))
            } else {
                format!("§a胜者：§f{}", winner_names.join(", "))
            }
        } else {
            let parts: Vec<String> = winner_hp_pots
                .iter()
                .map(|(name, hp, pots)| {
                    if mode == DuelMode::NoDebuff {
                        if lang.is_en() {
                            format!("§f{name} §c{hp:.1} HP §7({pots} pots)")
                        } else {
                            format!("§f{name} §c{hp:.1} 血 §7(剩余 {pots} 瓶治疗)")
                        }
                    } else if lang.is_en() {
                        format!("§f{name} §c{hp:.1} HP")
                    } else {
                        format!("§f{name} §c{hp:.1} 血")
                    }
                })
                .collect();
            if lang.is_en() {
                format!("§aWinner: {}", parts.join("§7, "))
            } else {
                format!("§a胜者：{}", parts.join("§7, "))
            }
        };

        let hits_parts: Vec<String> = hits_summary
            .iter()
            .map(|(n, h)| format!("§f{n}§7: §e{h}"))
            .collect();
        let hits_line = if lang.is_en() {
            format!("§7Hits landed: {}", hits_parts.join(" §8| "))
        } else {
            format!("§7命中次数：{}", hits_parts.join(" §8| "))
        };

        let summary_msg = i18n::format_post_match_summary(lang, mode, &winner_line, &hits_line);

        let winner_set: HashSet<Uuid> = winners.iter().map(|(u, _)| *u).collect();
        let loser_set: HashSet<Uuid> = losers.iter().map(|(u, _)| *u).collect();

        for &viewer in viewers {
            if server.player_world(viewer).as_deref() != Some(world_name) {
                continue;
            }
            let loc = server
                .get_player(viewer)
                .map(|p| p.location)
                .unwrap_or_else(|| Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
            let (title, subtitle, sound) = if winning_team.is_none() {
                (
                    lang.tr("§e§l平局", "§e§lDRAW"),
                    lang.tr("§7时间耗尽，本局平局", "§7Time expired — draw"),
                    "random.orb",
                )
            } else if winner_set.contains(&viewer) {
                (
                    lang.tr("§a§l胜利！", "§a§lVICTORY"),
                    lang.tr("§7你赢得了本场决斗", "§7You won the duel!"),
                    "random.levelup",
                )
            } else if loser_set.contains(&viewer) {
                (
                    lang.tr("§c§l失败", "§c§lDEFEAT"),
                    lang.tr("§7再接再厉", "§7Better luck next time!"),
                    "mob.villager.no",
                )
            } else {
                (
                    lang.tr("§e§l对局结束", "§e§lMATCH OVER"),
                    lang.tr("§7正在返回大厅...", "§7Returning to lobby..."),
                    "random.orb",
                )
            };
            let _ = server.send_title(
                viewer,
                Some(ChatComponent::from_legacy_str(title)),
                Some(ChatComponent::from_legacy_str(subtitle)),
                5,
                50,
                15,
            );
            server.play_sound(viewer, sound, loc, 1.0, 1.0);
            let _ = server.send_message(viewer, summary_msg.clone());
        }

        self.refresh_match_scoreboards(server, match_id);
        self.refresh_npc_hologram(server);
    }

    fn finalize_match(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let finalized = {
            let mut st = self.state.lock();
            let Some(mut m) = st.matches.remove(&match_id) else {
                return;
            };
            if st.world_match.get(&m.world_name) == Some(&match_id) {
                st.world_match.remove(&m.world_name);
            }

            let mut players_to_return = Vec::new();
            for p in &m.participants {
                if st.player_match.get(&p.uuid) == Some(&match_id) {
                    st.player_match.remove(&p.uuid);
                }
                st.pending_respawn.remove(&p.uuid);
                players_to_return.push(p.uuid);
            }
            for &spec in &m.spectators {
                if st.spectator_match.get(&spec) == Some(&match_id) {
                    st.spectator_match.remove(&spec);
                }
                st.pending_respawn.remove(&spec);
                players_to_return.push(spec);
            }

            let fire_positions = m.drain_all_fires();
            let modified_blocks = m.drain_modified_blocks();
            let active_pearls = std::mem::take(&mut m.active_pearls);
            let should_abort_replay = !m.replay_finalized;
            (
                m.world_name,
                players_to_return,
                fire_positions,
                modified_blocks,
                active_pearls,
                should_abort_replay,
            )
        };

        let (
            world_name,
            players_to_return,
            fire_positions,
            modified_blocks,
            mut active_pearls,
            should_abort_replay,
        ) = finalized;

        if should_abort_replay {
            if let Some(replay) = self.replay_api() {
                replay.abort_recording(&world_name);
            }
        }

        // Instant O(changes) rollback outside engine lock (Classic fires + BuildUHC blocks/liquids).
        if !modified_blocks.is_empty() || !fire_positions.is_empty() {
            let mut batch: Vec<(BlockPos, BlockState)> =
                Vec::with_capacity(modified_blocks.len() + fire_positions.len());
            batch.extend(modified_blocks);
            for pos in fire_positions {
                batch.push((pos, BlockState::AIR));
            }
            server.set_blocks_batch(&world_name, &batch);
        }
        despawn_pearls(&world_name, &mut active_pearls, None, server);
        server.despawn_world_arrows(&world_name);
        server.despawn_dropped_items_in_world(&world_name);

        // Evacuate every player still inside `world_name` BEFORE releasing the arena back to the pool.
        for uuid in players_to_return {
            let in_other_duel = {
                let st = self.state.lock();
                st.player_match.contains_key(&uuid) || st.spectator_match.contains_key(&uuid)
            };
            if !in_other_duel && server.player_world(uuid).as_deref() == Some(world_name.as_str()) {
                self.return_player_to_lobby(server, uuid);
            }
        }

        // Release arena instance back to the pool ONLY AFTER all players have been evacuated.
        {
            let mut st = self.state.lock();
            let tick = st.tick;
            st.pool.release(&world_name, tick);
        }
        self.refresh_npc_hologram(server);
    }

    // ---- 20 Hz Tick Loop ----

    /// Advances all countdowns, active matches, Classic fire expiry, NoDebuff/Combo pearl physics
    /// & cooldowns, challenge expirations, scoreboards, and idle arena reaping by 1 tick.
    pub fn tick(&self, server: &dyn ServerHandle) {
        let cfg = self.config.read().clone();
        let lang = server.language();

        struct ActiveStartPlan {
            world_name: String,
            template_dir: String,
            map_name: String,
            mode: DuelMode,
            alive_participants: Vec<Uuid>,
            all_participants: Vec<(Uuid, String, DuelTeam)>,
        }

        let mut expired_challenges = Vec::new();
        let mut countdown_notices: Vec<(String, Vec<Uuid>, u32, bool)> = Vec::new();
        let mut active_starts: Vec<ActiveStartPlan> = Vec::new();
        let mut replay_fire_expirations: Vec<(String, Vec<BlockPos>)> = Vec::new();
        let mut pearl_impacts: Vec<PearlImpact> = Vec::new();
        let mut draw_matches: Vec<MatchId> = Vec::new();
        let mut matches_to_finalize: Vec<MatchId> = Vec::new();
        let mut scoreboards_to_refresh: Vec<MatchId> = Vec::new();
        let mut queue_action_bars: Vec<(Uuid, QueueKey, usize, usize, u64)> = Vec::new();
        let mut should_refresh_npc = false;

        {
            let mut st = self.state.lock();
            st.tick = st.tick.saturating_add(1);
            let tick = st.tick;

            // 1. Expire timed-out challenges.
            st.challenges.retain(|c| {
                if tick >= c.expires_at_tick {
                    expired_challenges.push((c.challenger, c.target_name.clone()));
                    false
                } else {
                    true
                }
            });

            // 2. Tick all matches.
            let max_pearl_cd = cfg.pearl_cooldown_ticks();
            let match_ids: Vec<MatchId> = st.matches.keys().copied().collect();
            for mid in match_ids {
                let Some(m) = st.matches.get_mut(&mid) else {
                    continue;
                };
                match m.phase {
                    MatchPhase::Countdown { ticks_remaining } => {
                        let next = ticks_remaining.saturating_sub(1);
                        if next == 0 {
                            m.phase = MatchPhase::Active {
                                elapsed_ticks: 0,
                                max_ticks: cfg.max_match_ticks(),
                            };
                            m.replay_started = true;
                            active_starts.push(ActiveStartPlan {
                                world_name: m.world_name.clone(),
                                template_dir: m.template.template_dir.clone(),
                                map_name: m.template.display_name.clone(),
                                mode: m.mode,
                                alive_participants: m
                                    .participants
                                    .iter()
                                    .filter(|p| p.alive)
                                    .map(|p| p.uuid)
                                    .collect(),
                                all_participants: m
                                    .participants
                                    .iter()
                                    .map(|p| (p.uuid, p.username.clone(), p.team))
                                    .collect(),
                            });
                            countdown_notices.push((m.world_name.clone(), m.all_viewers(), 0, true));
                            scoreboards_to_refresh.push(mid);
                        } else {
                            m.phase = MatchPhase::Countdown {
                                ticks_remaining: next,
                            };
                            if next.is_multiple_of(20) {
                                countdown_notices.push((
                                    m.world_name.clone(),
                                    m.all_viewers(),
                                    next / 20,
                                    false,
                                ));
                                scoreboards_to_refresh.push(mid);
                            }
                        }
                    }
                    MatchPhase::Active {
                        elapsed_ticks,
                        max_ticks,
                    } => {
                        let next_elapsed = elapsed_ticks.saturating_add(1);
                        m.phase = MatchPhase::Active {
                            elapsed_ticks: next_elapsed,
                            max_ticks,
                        };

                        // Classic: auto-extinguish fire blocks after 8s (160t).
                        if m.mode == DuelMode::Classic && !m.placed_fires.is_empty() {
                            let expired = m.drain_expired_fires(tick);
                            if !expired.is_empty() {
                                let batch: Vec<(BlockPos, BlockState)> = expired
                                    .iter()
                                    .copied()
                                    .map(|pos| (pos, BlockState::AIR))
                                    .collect();
                                server.set_blocks_batch(&m.world_name, &batch);
                                replay_fire_expirations.push((m.world_name.clone(), expired));
                            }
                        }

                        // NoDebuff & Combo: pearl cooldown XP bar + ActionBar + 20 Hz flight physics.
                        if m.mode.uses_ender_pearls() {
                            for p in &mut m.participants {
                                if !p.alive {
                                    continue;
                                }
                                if p.pearl_cooldown_ticks > 0 {
                                    p.pearl_cooldown_ticks -= 1;
                                    if p.pearl_cooldown_ticks == 0 {
                                        server.set_experience(p.uuid, 0.0, 0, 0);
                                        let _ = server
                                            .send_action_bar(p.uuid, i18n::pearl_ready_bar(lang));
                                    } else {
                                        let progress = (p.pearl_cooldown_ticks as f32
                                            / max_pearl_cd.max(1) as f32)
                                            .clamp(0.0, 1.0);
                                        let ceil_secs = p.pearl_cooldown_ticks.div_ceil(20) as i32;
                                        server.set_experience(p.uuid, progress, ceil_secs, 0);
                                        let _ = server.send_action_bar(
                                            p.uuid,
                                            i18n::pearl_cooldown_bar(lang, p.pearl_cooldown_ticks),
                                        );
                                    }
                                }
                            }

                            if !m.active_pearls.is_empty() {
                                let alive_locs: Vec<(Uuid, Location)> = m
                                    .participants
                                    .iter()
                                    .filter(|p| p.alive)
                                    .filter_map(|p| {
                                        server
                                            .get_player(p.uuid)
                                            .filter(|s| s.world == m.world_name)
                                            .map(|s| (p.uuid, s.location))
                                    })
                                    .collect();
                                let mut impacts = tick_match_pearls(
                                    &m.world_name,
                                    &m.template.bounds,
                                    &mut m.active_pearls,
                                    &alive_locs,
                                    server,
                                );
                                pearl_impacts.append(&mut impacts);
                            }
                        }

                        if next_elapsed >= max_ticks {
                            draw_matches.push(mid);
                        } else if next_elapsed.is_multiple_of(20) {
                            scoreboards_to_refresh.push(mid);
                        }
                    }
                    MatchPhase::Ending {
                        ticks_remaining,
                        winning_team,
                    } => {
                        let next = ticks_remaining.saturating_sub(1);
                        if next == 0 {
                            matches_to_finalize.push(mid);
                        } else {
                            m.phase = MatchPhase::Ending {
                                ticks_remaining: next,
                                winning_team,
                            };
                        }
                    }
                }
            }

            // 3. Reap idle surplus instances periodically (every 100 ticks = 5s).
            if tick.is_multiple_of(100) {
                let reaped = st.pool.reap_idle(
                    server,
                    cfg.warm_instances_per_map,
                    cfg.idle_reap_ticks(),
                    tick,
                );
                if !reaped.is_empty() {
                    tracing::debug!(?reaped, "reaped idle duels arena instances");
                }
            }
            if tick.is_multiple_of(20) {
                should_refresh_npc = true;
                for (&queued_uuid, &key) in &st.player_queue {
                    let current = queue_player_count(st.queues.get(&key));
                    let needed = key.size.total_players();
                    let elapsed_secs = st
                        .queued_at
                        .get(&queued_uuid)
                        .map_or(0, |&t0| tick.saturating_sub(t0) / 20);
                    queue_action_bars.push((queued_uuid, key, current, needed, elapsed_secs));
                }
            }
        }

        // Execute deferred notifications & side effects OUTSIDE the engine lock.
        for (challenger, target_name) in expired_challenges {
            if server.get_player(challenger).is_some() {
                let _ = server.send_message(
                    challenger,
                    i18n::info_challenge_expired_sender(lang, &target_name),
                );
            }
        }

        let replay = self.replay_api();
        for start in active_starts {
            for &uuid in &start.alive_participants {
                if server.player_world(uuid).as_deref() != Some(start.world_name.as_str()) {
                    continue;
                }
                if start.mode.uses_hunger_drain() {
                    server.set_hunger_drain(uuid, true);
                }
                if start.mode.uses_zero_damage_melee() {
                    server.add_potion_effect(uuid, EFFECT_SPEED, 1, 12000);
                    server.set_player_zero_damage_melee(uuid, true);
                }
                if start.mode.uses_armor_durability_damage() {
                    server.set_player_armor_durability_damage(uuid, true);
                }
                let no_dmg = start.mode.max_no_damage_ticks();
                if no_dmg != 20 {
                    server.set_player_max_no_damage_ticks(uuid, no_dmg);
                }
            }
            if let Some(ref rep) = replay {
                let seeds: Vec<ReplayParticipantSeed> = start
                    .all_participants
                    .into_iter()
                    .map(|(uuid, username, team)| {
                        let (skin_value, skin_signature) = match server.get_player_skin(uuid) {
                            Some((val, sig)) => (Some(val), sig),
                            None => (None, None),
                        };
                        ReplayParticipantSeed {
                            uuid,
                            username,
                            team: Some(match team {
                                DuelTeam::A => "A".to_string(),
                                DuelTeam::B => "B".to_string(),
                            }),
                            skin_value,
                            skin_signature,
                        }
                    })
                    .collect();
                rep.start_recording(
                    ReplayMatchKind::Duels,
                    start.mode.short_name(),
                    &start.world_name,
                    &start.template_dir,
                    &start.map_name,
                    seeds,
                );
            }
        }

        if let Some(ref rep) = replay {
            for (world_name, expired_positions) in replay_fire_expirations {
                for pos in expired_positions {
                    rep.record_block_change(
                        &world_name,
                        pos,
                        BlockState::new(BLOCK_FIRE, 0),
                        BlockState::AIR,
                    );
                }
            }
        }

        for (world_name, viewers, secs, started) in countdown_notices {
            for v in viewers {
                if server.player_world(v).as_deref() != Some(world_name.as_str()) {
                    continue;
                }
                let loc = server
                    .get_player(v)
                    .map(|p| p.location)
                    .unwrap_or_else(|| Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
                if started {
                    let _ = server.send_title(
                        v,
                        Some(ChatComponent::from_legacy_str(
                            lang.tr("§a§l开始！", "§a§lFIGHT!"),
                        )),
                        None,
                        0,
                        20,
                        5,
                    );
                    server.play_sound(v, "note.pling", loc, 1.0, 2.0);
                } else {
                    let color = match secs {
                        1 => "§c§l",
                        2 | 3 => "§e§l",
                        _ => "§a§l",
                    };
                    let _ = server.send_title(
                        v,
                        Some(ChatComponent::from_legacy_str(&format!("{color}{secs}"))),
                        None,
                        0,
                        22,
                        4,
                    );
                    server.play_sound(v, "random.click", loc, 1.0, 1.0);
                }
            }
        }

        for impact in pearl_impacts {
            self.apply_pearl_impact(server, impact);
        }

        for mid in draw_matches {
            self.conclude_match_as_draw(server, mid);
        }

        for mid in scoreboards_to_refresh {
            self.refresh_match_scoreboards(server, mid);
        }

        for mid in matches_to_finalize {
            self.finalize_match(server, mid);
        }

        if !queue_action_bars.is_empty() {
            let services = self.attached_services();
            for (queued_uuid, key, current, needed, elapsed_secs) in queue_action_bars {
                if server.get_player(queued_uuid).is_none()
                    || self.is_in_duel_or_spectating(queued_uuid)
                {
                    continue;
                }
                if let Some(ref svc) = services {
                    if Self::is_auth_locked(svc, queued_uuid)
                        || Self::is_in_bedwars(svc, queued_uuid)
                        || Self::is_in_skywars(svc, queued_uuid)
                        || Self::is_watching_replay(svc, queued_uuid)
                    {
                        continue;
                    }
                }
                let _ = server.send_action_bar(
                    queued_uuid,
                    i18n::format_queue_action_bar(lang, key, current, needed, elapsed_secs),
                );
            }
        }

        if should_refresh_npc {
            self.refresh_npc_hologram(server);
        }
    }

    fn apply_pearl_impact(&self, server: &dyn ServerHandle, impact: PearlImpact) {
        let still_alive = {
            let st = self.state.lock();
            st.player_match
                .get(&impact.owner)
                .and_then(|mid| st.matches.get(mid))
                .is_some_and(|m| {
                    m.phase.is_active()
                        && m.world_name == impact.world
                        && m.participant(impact.owner).is_some_and(|p| p.alive)
                })
        };
        if !still_alive {
            return;
        }

        server.anticheat_movement_exempt_ticks(impact.owner, 20);
        let _ = server.teleport_player(impact.owner, impact.landing);
        server.play_sound_world(
            &impact.world,
            "mob.endermen.portal",
            impact.landing,
            1.0,
            1.0,
        );
        server.spawn_particle(
            &impact.world,
            PARTICLE_PORTAL,
            impact.landing,
            (0.3, 0.5, 0.3),
            0.1,
            20,
        );

        server.damage_player(impact.owner, impact.damage, None, DamageCause::Fall);

        if server
            .get_player(impact.owner)
            .is_some_and(|p| p.health <= 0.0)
        {
            self.eliminate_player(server, impact.owner, None, DamageCause::Fall, false);
        }
    }

    fn conclude_match_as_draw(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let ending_ticks = self.config.read().ending_ticks();
        let lang = server.language();

        let info = {
            let mut st = self.state.lock();
            let Some(m) = st.matches.get_mut(&match_id) else {
                return;
            };
            if !m.phase.is_active() {
                return;
            }
            m.phase = MatchPhase::Ending {
                ticks_remaining: ending_ticks,
                winning_team: None,
            };
            let replay_started = m.replay_started;
            m.replay_finalized = true;
            despawn_pearls(&m.world_name, &mut m.active_pearls, None, server);
            for p in &mut m.participants {
                p.pearl_cooldown_ticks = 0;
            }
            (
                m.world_name.clone(),
                m.mode,
                replay_started,
                m.all_viewers(),
                m.participants.iter().map(|p| p.uuid).collect::<Vec<_>>(),
            )
        };

        let (world_name, mode, replay_started, viewers, participants) = info;
        if let Some(replay) = self.replay_api() {
            if replay_started {
                replay.finish_recording(&world_name, "Draw (Time Limit)");
            } else {
                replay.abort_recording(&world_name);
            }
        }
        for u in participants {
            if server.player_world(u).as_deref() == Some(world_name.as_str()) {
                server.set_fire_ticks(u, 0);
                server.set_experience(u, 0.0, 0, 0);
                reset_combat_modifiers(server, u);
            }
        }
        let summary = i18n::format_post_match_summary(
            lang,
            mode,
            lang.tr("§e结果：平局（超时）", "§eResult: Draw (Time Limit)"),
            lang.tr("§7时间耗尽，本局无胜负", "§7Time limit reached — draw"),
        );
        for v in viewers {
            if server.player_world(v).as_deref() != Some(world_name.as_str()) {
                continue;
            }
            let _ = server.send_title(
                v,
                Some(ChatComponent::from_legacy_str(
                    lang.tr("§e§l平局", "§e§lDRAW"),
                )),
                Some(ChatComponent::from_legacy_str(lang.tr(
                    "§7时间耗尽",
                    "§7Time limit reached",
                ))),
                5,
                50,
                15,
            );
            let _ = server.send_message(v, summary.clone());
        }
        self.refresh_match_scoreboards(server, match_id);
        self.refresh_npc_hologram(server);
    }

    // ---- Event Handlers ----

    pub fn on_block_place(&self, server: &dyn ServerHandle, ev: &mut BlockPlaceEvent) {
        if ev.cancelled {
            return;
        }
        let fire_duration = self.config.read().classic_fire_duration_ticks();
        let replay_record: Option<(String, BlockPos, BlockState, BlockState)> = {
            let mut st = self.state.lock();
            let mid = st
                .player_match
                .get(&ev.uuid)
                .copied()
                .or_else(|| st.spectator_match.get(&ev.uuid).copied())
                .or_else(|| {
                    server
                        .player_world(ev.uuid)
                        .and_then(|w| st.world_match.get(&w).copied())
                });
            let Some(mid) = mid else {
                return;
            };
            let tick = st.tick;
            let Some(m) = st.matches.get_mut(&mid) else {
                ev.cancelled = true;
                return;
            };
            if !m.phase.is_active()
                || m.spectators.contains(&ev.uuid)
                || !m.participant(ev.uuid).is_some_and(|p| p.alive)
            {
                ev.cancelled = true;
                return;
            }

            match m.mode {
                DuelMode::Classic
                    if ev.new_state.block_id() == BLOCK_FIRE
                        && m.template.bounds.contains_fire(ev.pos) =>
                {
                    let orig = server.get_block_in(&m.world_name, ev.pos);
                    m.track_fire(ev.pos, tick + fire_duration);
                    Some((m.world_name.clone(), ev.pos, orig, ev.new_state))
                }
                DuelMode::BuildUHC
                    if is_builduhc_allowed_block(ev.new_state.block_id())
                        && m.template.bounds.contains_build(ev.pos) =>
                {
                    let orig = server.get_block_in(&m.world_name, ev.pos);
                    m.record_modified_block(ev.pos, orig);
                    Some((m.world_name.clone(), ev.pos, orig, ev.new_state))
                }
                _ => {
                    ev.cancelled = true;
                    None
                }
            }
        };

        if let Some((world_name, pos, old_state, new_state)) = replay_record {
            if let Some(replay) = self.replay_api() {
                replay.record_block_change(&world_name, pos, old_state, new_state);
            }
        }
    }

    pub fn on_block_break(&self, server: &dyn ServerHandle, ev: &mut BlockBreakEvent) {
        if ev.cancelled {
            return;
        }
        let replay_record: Option<(String, BlockPos, BlockState)> = {
            let mut st = self.state.lock();
            let mid = st
                .player_match
                .get(&ev.uuid)
                .copied()
                .or_else(|| st.spectator_match.get(&ev.uuid).copied())
                .or_else(|| {
                    server
                        .player_world(ev.uuid)
                        .and_then(|w| st.world_match.get(&w).copied())
                });
            let Some(mid) = mid else {
                return;
            };
            let Some(m) = st.matches.get_mut(&mid) else {
                ev.cancelled = true;
                return;
            };
            if !m.phase.is_active()
                || m.spectators.contains(&ev.uuid)
                || !m.participant(ev.uuid).is_some_and(|p| p.alive)
            {
                ev.cancelled = true;
                return;
            }

            match m.mode {
                DuelMode::Classic => {
                    let is_fire = ev.previous_state.block_id() == BLOCK_FIRE
                        || server.get_block_in(&m.world_name, ev.pos).block_id() == BLOCK_FIRE;
                    if is_fire {
                        m.remove_fire(ev.pos);
                        Some((m.world_name.clone(), ev.pos, ev.previous_state))
                    } else {
                        ev.cancelled = true;
                        None
                    }
                }
                DuelMode::BuildUHC => {
                    if !m.template.bounds.contains_build(ev.pos) {
                        ev.cancelled = true;
                        None
                    } else {
                        let world_block = server.get_block_in(&m.world_name, ev.pos);
                        let is_placed = m.modified_blocks.contains_key(&ev.pos);
                        let is_fire_or_liquid = ev.previous_state.block_id() == BLOCK_FIRE
                            || is_liquid_block(ev.previous_state.block_id())
                            || world_block.block_id() == BLOCK_FIRE
                            || is_liquid_block(world_block.block_id());
                        if is_placed || is_fire_or_liquid {
                            m.record_modified_block(ev.pos, ev.previous_state);
                            Some((m.world_name.clone(), ev.pos, ev.previous_state))
                        } else {
                            ev.cancelled = true;
                            None
                        }
                    }
                }
                _ => {
                    ev.cancelled = true;
                    None
                }
            }
        };

        if let Some((world_name, pos, old_state)) = replay_record {
            if let Some(replay) = self.replay_api() {
                replay.record_block_change(&world_name, pos, old_state, BlockState::AIR);
            }
        }
    }

    /// Handles right-clicking the dedicated Leave-Queue Red Bed in hotbar slot 7 (`window slot 43`)
    /// at `EventPriority::Low` (strictly after `AuthPlugin`'s `Lowest` and strictly before
    /// `LobbyPlugin`'s `Normal`).
    pub fn on_player_interact_queue_leave(
        &self,
        server: &dyn ServerHandle,
        ev: &mut PlayerInteractEvent,
    ) {
        if ev.cancelled || !ev.is_right_click {
            return;
        }
        if self.player_queue(ev.uuid).is_none() {
            return;
        }
        let Some(player) = server.get_player(ev.uuid) else {
            return;
        };
        if player.held_slot != QUEUE_LEAVE_HOTBAR_SLOT {
            return;
        }
        let has_queue_bed = server
            .get_player_slot(ev.uuid, QUEUE_LEAVE_WINDOW_SLOT)
            .as_ref()
            .is_some_and(is_queue_leave_item);
        if !has_queue_bed {
            return;
        }
        ev.cancelled = true;
        self.handle_leave(server, ev.uuid);
    }

    pub fn on_player_interact(&self, server: &dyn ServerHandle, ev: &mut PlayerInteractEvent) {
        if ev.cancelled || !ev.is_right_click {
            return;
        }
        let Some(player) = server.get_player(ev.uuid) else {
            return;
        };
        let held_slot = player.held_slot;
        let window_slot = HOTBAR_START + (held_slot as usize);
        let item = match ev
            .item
            .clone()
            .or_else(|| server.get_player_slot(ev.uuid, window_slot))
        {
            Some(it) if !it.is_empty() => it,
            _ => {
                if self.is_duel_spectator(ev.uuid) {
                    ev.cancelled = true;
                }
                return;
            }
        };

        let cfg = self.config.read().clone();
        let lang = server.language();

        enum InteractAction {
            None,
            SpectatorCompass,
            SpectatorLeaveBed,
            ResyncHeldSlot,
            GoldenHead { world_name: String },
            PearlLaunched { world_name: String, cd_ticks: u32 },
            PearlOnCooldown { remaining: u32 },
        }

        let action = {
            let mut st = self.state.lock();
            if st.spectator_match.contains_key(&ev.uuid) {
                ev.cancelled = true;
                match item.item_id {
                    ITEM_COMPASS => InteractAction::SpectatorCompass,
                    ITEM_BED => InteractAction::SpectatorLeaveBed,
                    _ => InteractAction::None,
                }
            } else if let Some(&mid) = st.player_match.get(&ev.uuid) {
                let Some(m) = st.matches.get_mut(&mid) else {
                    return;
                };
                let Some(p_idx) = m.participants.iter().position(|p| p.uuid == ev.uuid) else {
                    return;
                };
                if !m.participants[p_idx].alive {
                    ev.cancelled = true;
                    match item.item_id {
                        ITEM_COMPASS => InteractAction::SpectatorCompass,
                        ITEM_BED => InteractAction::SpectatorLeaveBed,
                        _ => InteractAction::None,
                    }
                } else if !m.phase.is_active() {
                    let blocked_item = matches!(
                        item.item_id,
                        ITEM_ENDER_PEARL
                            | ITEM_FLINT_AND_STEEL
                            | ITEM_BOW
                            | ITEM_FISHING_ROD
                            | ITEM_POTION
                            | ITEM_GOLDEN_APPLE
                            | ITEM_BUCKET
                            | ITEM_WATER_BUCKET
                            | ITEM_LAVA_BUCKET
                    );
                    if blocked_item {
                        ev.cancelled = true;
                        InteractAction::ResyncHeldSlot
                    } else {
                        InteractAction::None
                    }
                } else if m.mode == DuelMode::BuildUHC && is_golden_head(&item) {
                    ev.cancelled = true;
                    InteractAction::GoldenHead {
                        world_name: m.world_name.clone(),
                    }
                } else if m.mode.uses_ender_pearls() && item.item_id == ITEM_ENDER_PEARL {
                    ev.cancelled = true;
                    let remaining = m.participants[p_idx].pearl_cooldown_ticks;
                    if remaining > 0 {
                        InteractAction::PearlOnCooldown { remaining }
                    } else if server
                        .consume_one_from_slot_if(ev.uuid, window_slot, ITEM_ENDER_PEARL, None)
                        .is_some()
                    {
                        let cd_ticks = cfg.pearl_cooldown_ticks();
                        m.participants[p_idx].pearl_cooldown_ticks = cd_ticks;
                        let pearl = spawn_duel_pearl(
                            &m.world_name,
                            ev.uuid,
                            player.location,
                            player.entity_id,
                            server,
                        );
                        m.active_pearls.push(pearl);
                        InteractAction::PearlLaunched {
                            world_name: m.world_name.clone(),
                            cd_ticks,
                        }
                    } else {
                        InteractAction::None
                    }
                } else {
                    InteractAction::None
                }
            } else {
                InteractAction::None
            }
        };

        match action {
            InteractAction::None => {}
            InteractAction::SpectatorCompass => {
                self.open_spectator_teleporter(server, ev.uuid);
            }
            InteractAction::SpectatorLeaveBed => {
                self.handle_leave(server, ev.uuid);
            }
            InteractAction::ResyncHeldSlot => {
                let current = server.get_player_slot(ev.uuid, window_slot);
                server.set_player_slot(ev.uuid, window_slot, current);
            }
            InteractAction::GoldenHead { world_name } => {
                // Authoritatively verify the server-side slot holds a Golden Head before consuming!
                let is_real_head = server
                    .get_player_slot(ev.uuid, window_slot)
                    .as_ref()
                    .is_some_and(is_golden_head);
                if !is_real_head {
                    return;
                }
                if server
                    .consume_one_from_slot_if(ev.uuid, window_slot, ITEM_GOLDEN_APPLE, Some(0))
                    .is_none()
                {
                    return;
                }
                // Regen III (4s = 80t) + Speed II (8s = 160t) + Absorption I (2m = 2400t)
                server.add_potion_effect(ev.uuid, EFFECT_REGENERATION, 2, 80);
                server.add_potion_effect(ev.uuid, EFFECT_SPEED, 1, 160);
                server.add_potion_effect(ev.uuid, EFFECT_ABSORPTION, 0, 2400);
                server.play_sound(ev.uuid, "random.burp", player.location, 0.8, 1.0);
                server.play_sound(ev.uuid, "random.orb", player.location, 1.0, 1.2);
                if let Some(replay) = self.replay_api() {
                    replay.record_custom_event(
                        &world_name,
                        "golden_head",
                        Some(ev.uuid),
                        None,
                        "instant_heal",
                    );
                }
            }
            InteractAction::PearlOnCooldown { remaining } => {
                let _ = server.send_action_bar(ev.uuid, i18n::pearl_cooldown_bar(lang, remaining));
                let current = server.get_player_slot(ev.uuid, window_slot);
                server.set_player_slot(ev.uuid, window_slot, current);
            }
            InteractAction::PearlLaunched {
                world_name,
                cd_ticks,
            } => {
                let ceil_secs = cd_ticks.div_ceil(20) as i32;
                server.set_experience(ev.uuid, 1.0, ceil_secs, 0);
                let _ = server.send_action_bar(ev.uuid, i18n::pearl_cooldown_bar(lang, cd_ticks));
                if let Some(replay) = self.replay_api() {
                    replay.record_custom_event(
                        &world_name,
                        "pearl",
                        Some(ev.uuid),
                        None,
                        "ender_pearl",
                    );
                }
            }
        }
    }

    pub fn on_player_damage(&self, ev: &mut PlayerDamageEvent) {
        if ev.cancelled {
            return;
        }
        let st = self.state.lock();
        let victim_mid = st.player_match.get(&ev.uuid).copied();
        let victim_spec = st.spectator_match.contains_key(&ev.uuid);
        let attacker_mid = ev.attacker.and_then(|a| st.player_match.get(&a).copied());
        let attacker_spec = ev
            .attacker
            .is_some_and(|a| st.spectator_match.contains_key(&a));

        if victim_spec || attacker_spec {
            ev.cancelled = true;
            return;
        }

        let Some(mid) = victim_mid.or(attacker_mid) else {
            return;
        };
        let Some(m) = st.matches.get(&mid) else {
            return;
        };

        // Block all damage during Countdown and Ending.
        if !m.phase.is_active() {
            ev.cancelled = true;
            return;
        }

        // Cross-match or outsider interference check.
        if victim_mid != Some(mid) {
            ev.cancelled = true;
            return;
        }
        if let Some(att) = ev.attacker {
            if attacker_mid != Some(mid) {
                ev.cancelled = true;
                return;
            }
            if att != ev.uuid && m.team_of(att) == m.team_of(ev.uuid) {
                // 2v2 friendly fire protection!
                ev.cancelled = true;
                return;
            }
            if !m.participant(att).is_some_and(|p| p.alive) {
                ev.cancelled = true;
                return;
            }
        }
        if !m.participant(ev.uuid).is_some_and(|p| p.alive) {
            ev.cancelled = true;
            return;
        }

        // Bow / Archer mode: cancel melee attacks so combat is 100% pure bow & arrow!
        if m.mode == DuelMode::Bow && ev.cause == DamageCause::Melee {
            ev.cancelled = true;
        }
    }

    /// Records landed hits, combos, Bow arrow HP indicators, and Boxing 100-hit victory at
    /// `EventPriority::Monitor` after cancellations.
    pub fn on_player_damage_monitor(&self, server: &dyn ServerHandle, ev: &PlayerDamageEvent) {
        if ev.cancelled || !ev.damage.is_finite() {
            return;
        }
        let Some(attacker) = ev.attacker else {
            return;
        };
        if attacker == ev.uuid {
            return;
        }

        let cfg = self.config.read().clone();
        let lang = server.language();

        enum PostHitAction {
            None,
            BowHitIndicator {
                target_name: String,
            },
            RefreshBoxingScoreboard {
                match_id: MatchId,
            },
            BoxingWin {
                match_id: MatchId,
                world_name: String,
                is_private: bool,
                replay_started: bool,
                winning_team: DuelTeam,
                team_hits: u32,
                target_hits: u32,
                winners: Vec<(Uuid, String)>,
                losers: Vec<(Uuid, String)>,
                viewers: Vec<Uuid>,
                hits_summary: Vec<(String, u32)>,
            },
        }

        let action = {
            let mut st = self.state.lock();
            let Some(&mid) = st.player_match.get(&ev.uuid) else {
                return;
            };
            if st.player_match.get(&attacker) != Some(&mid) {
                return;
            }
            let tick = st.tick;
            let Some(m) = st.matches.get_mut(&mid) else {
                return;
            };
            if !m.phase.is_active() {
                return;
            }

            let is_boxing_melee = m.mode == DuelMode::Boxing && ev.cause == DamageCause::Melee;
            let is_zero_damage_projectile =
                ev.cause == DamageCause::Projectile && ev.damage == 0.0;
            if ev.damage <= 0.0 && !is_zero_damage_projectile && !is_boxing_melee {
                return;
            }

            let mut target_name = String::new();
            if let Some(victim) = m.participant_mut(ev.uuid) {
                victim.last_attacker = Some((attacker, tick));
                if ev.damage > 0.0 || is_boxing_melee {
                    victim.current_combo = 0;
                }
                target_name = victim.username.clone();
            }

            let counts_as_hit = is_boxing_melee
                || (ev.damage > 0.0
                    && matches!(ev.cause, DamageCause::Melee | DamageCause::Projectile));

            let mut att_team = None;
            if counts_as_hit {
                if let Some(att) = m.participant_mut(attacker) {
                    att.hits_landed = att.hits_landed.saturating_add(1);
                    att.current_combo = att.current_combo.saturating_add(1);
                    if att.current_combo > att.best_combo {
                        att.best_combo = att.current_combo;
                    }
                    att_team = Some(att.team);
                }
            }

            if is_boxing_melee {
                if let Some(team) = att_team {
                    let team_hits = m.team_hits(team);
                    let target_hits = cfg.boxing_hits_to_win;
                    if team_hits >= target_hits {
                        m.phase = MatchPhase::Ending {
                            ticks_remaining: cfg.ending_ticks(),
                            winning_team: Some(team),
                        };
                        let replay_started = m.replay_started;
                        m.replay_finalized = true;
                        let winners = m.team_members(team);
                        let losers = m.team_members(team.opposite());
                        let viewers = m.all_viewers();
                        let hits_summary: Vec<(String, u32)> = m
                            .participants
                            .iter()
                            .map(|p| (p.username.clone(), p.hits_landed))
                            .collect();
                        PostHitAction::BoxingWin {
                            match_id: mid,
                            world_name: m.world_name.clone(),
                            is_private: m.is_private,
                            replay_started,
                            winning_team: team,
                            team_hits,
                            target_hits,
                            winners,
                            losers,
                            viewers,
                            hits_summary,
                        }
                    } else {
                        PostHitAction::RefreshBoxingScoreboard { match_id: mid }
                    }
                } else {
                    PostHitAction::None
                }
            } else if m.mode == DuelMode::Bow
                && ev.cause == DamageCause::Projectile
                && ev.damage > 0.0
            {
                PostHitAction::BowHitIndicator { target_name }
            } else {
                PostHitAction::None
            }
        };

        match action {
            PostHitAction::None => {}
            PostHitAction::BowHitIndicator { target_name } => {
                let current_hp = server.get_player(ev.uuid).map_or(20.0, |p| p.health)
                    + server.get_player_absorption(ev.uuid);
                let remaining_hp = (current_hp - ev.damage).max(0.0);
                let indicator = i18n::bow_hit_health_indicator(lang, &target_name, remaining_hp);
                let _ = server.send_message(attacker, indicator.clone());
                let _ = server.send_action_bar(attacker, indicator);
            }
            PostHitAction::RefreshBoxingScoreboard { match_id } => {
                self.refresh_match_scoreboards(server, match_id);
            }
            PostHitAction::BoxingWin {
                match_id,
                world_name,
                is_private,
                replay_started,
                winning_team,
                team_hits,
                target_hits,
                winners,
                losers,
                viewers,
                hits_summary,
            } => {
                if let Some(replay) = self.replay_api() {
                    if replay_started {
                        replay.record_custom_event(
                            &world_name,
                            "boxing_win",
                            Some(attacker),
                            Some(ev.uuid),
                            &format!("{team_hits}/{target_hits}"),
                        );
                        let winner_names: Vec<&str> =
                            winners.iter().map(|(_, n)| n.as_str()).collect();
                        replay.finish_recording(
                            &world_name,
                            &format!("Winner: {} ({team_hits}/{target_hits})", winner_names.join(", ")),
                        );
                    } else {
                        replay.abort_recording(&world_name);
                    }
                }
                self.finish_match_concluded(
                    server,
                    &cfg,
                    match_id,
                    &world_name,
                    DuelMode::Boxing,
                    is_private,
                    Some(winning_team),
                    &winners,
                    &losers,
                    &viewers,
                    &[],
                    &hits_summary,
                );
            }
        }
    }

    pub fn on_player_move(&self, server: &dyn ServerHandle, ev: &mut PlayerMoveEvent) {
        if ev.cancelled {
            return;
        }
        enum MoveAction {
            None,
            SnapToSpawn(Location),
            VoidEliminate,
        }

        let action = {
            let st = self.state.lock();
            let Some(&mid) = st.player_match.get(&ev.uuid) else {
                return;
            };
            let Some(m) = st.matches.get(&mid) else {
                return;
            };
            let Some(p) = m.participant(ev.uuid) else {
                return;
            };
            if !p.alive {
                return;
            }

            match m.phase {
                MatchPhase::Countdown { .. } => {
                    let dx = ev.to.x - p.spawn_loc.x;
                    let dz = ev.to.z - p.spawn_loc.z;
                    if dx * dx + dz * dz > 0.2 * 0.2 {
                        MoveAction::SnapToSpawn(Location::new(
                            p.spawn_loc.x,
                            p.spawn_loc.y,
                            p.spawn_loc.z,
                            ev.to.yaw,
                            ev.to.pitch,
                            true,
                        ))
                    } else {
                        MoveAction::None
                    }
                }
                MatchPhase::Active { .. } => {
                    if ev.to.y < m.template.void_y {
                        MoveAction::VoidEliminate
                    } else {
                        MoveAction::None
                    }
                }
                MatchPhase::Ending { .. } => MoveAction::None,
            }
        };

        match action {
            MoveAction::None => {}
            MoveAction::SnapToSpawn(target) => {
                ev.cancelled = true;
                server.anticheat_movement_exempt_ticks(ev.uuid, 10);
                let _ = server.teleport_player(ev.uuid, target);
            }
            MoveAction::VoidEliminate => {
                self.eliminate_player(server, ev.uuid, None, DamageCause::Void, false);
            }
        }
    }

    pub fn on_player_death(&self, server: &dyn ServerHandle, ev: &mut PlayerDeathEvent) {
        let in_duel = {
            let st = self.state.lock();
            st.player_match.contains_key(&ev.uuid)
                || server
                    .player_world(ev.uuid)
                    .is_some_and(|w| st.world_match.contains_key(&w))
        };
        if !in_duel {
            return;
        }
        ev.keep_inventory = true;
        ev.death_message = None;
        server.set_fire_ticks(ev.uuid, 0);
        self.eliminate_player(server, ev.uuid, ev.killer, ev.cause, true);
    }

    pub fn on_player_respawn(&self, server: &dyn ServerHandle, ev: &mut PlayerRespawnEvent) {
        let current_world = server.player_world(ev.uuid);
        let dest = {
            let mut st = self.state.lock();
            let in_duels_world = current_world
                .as_deref()
                .is_some_and(|w| st.pool.owns_world(w) || st.world_match.contains_key(w));
            if !in_duels_world {
                st.pending_respawn.remove(&ev.uuid);
                None
            } else if let Some(target) = st.pending_respawn.remove(&ev.uuid) {
                Some(target)
            } else if let Some(&mid) = st.player_match.get(&ev.uuid) {
                match st.matches.get(&mid) {
                    Some(m) if m.phase.is_active() => Some(PendingRespawnTarget::MatchSpectator {
                        world: m.world_name.clone(),
                        location: m.template.spectator_spawn.to_location(),
                    }),
                    _ => Some(PendingRespawnTarget::Lobby),
                }
            } else {
                None
            }
        };

        match dest {
            Some(PendingRespawnTarget::MatchSpectator { world, location }) => {
                ev.respawn_world = world;
                ev.respawn_location = location;
                let alive_fighters: Vec<Uuid> = {
                    let st = self.state.lock();
                    st.player_match
                        .get(&ev.uuid)
                        .and_then(|mid| st.matches.get(mid))
                        .map(|m| {
                            m.participants
                                .iter()
                                .filter(|p| p.alive)
                                .map(|p| p.uuid)
                                .collect()
                        })
                        .unwrap_or_default()
                };
                server.set_health(ev.uuid, 20.0, 20);
                server.set_fire_ticks(ev.uuid, 0);
                reset_combat_modifiers(server, ev.uuid);
                server.set_experience(ev.uuid, 0.0, 0, 0);
                server.clear_potion_effects(ev.uuid);
                let _ = server.set_gamemode(ev.uuid, GameMode::Adventure);
                equip_spectator_tools(server, ev.uuid);
                self.unhide_spectators_for_viewer(server, ev.uuid);
                self.hide_spectator_from_fighters(server, ev.uuid, &alive_fighters);
            }
            Some(PendingRespawnTarget::Lobby) => {
                let (lobby_world, lobby_spawn) = self.lobby_destination(server);
                ev.respawn_world = lobby_world;
                ev.respawn_location = lobby_spawn;
                self.last_scoreboard.remove(&ev.uuid);
                self.reset_player_for_lobby(server, ev.uuid);
            }
            None => {}
        }
    }

    /// Cancels entity right-clicks and attacks for Adventure-mode Duels spectators, otherwise
    /// routes clicks to the Duels lobby NPC handler.
    pub fn on_player_interact_entity(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut PlayerInteractEntityEvent,
    ) {
        if ev.cancelled {
            return;
        }
        if self.is_duel_spectator(ev.uuid) {
            ev.cancelled = true;
            return;
        }
        self.on_npc_interact(server, services, ev);
    }

    /// Locks the player inventory (`window_id == 0`) for Duels spectators (external spectators and
    /// eliminated 2v2 teammates) so Compass (`345`) and Red Bed (`355`) cannot be shifted out of
    /// their hotbar slots, and prevents moving the dedicated Leave-Queue Red Bed out of slot `43`
    /// while queued (even in standalone mode without `LobbyPlugin`), while leaving external plugin
    /// GUIs (`70`/`71`/`80`/`85`) unaffected.
    pub fn on_player_inventory_click(
        &self,
        server: &dyn ServerHandle,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled || ev.window_id != 0 {
            return;
        }
        if self.is_duel_spectator(ev.uuid) {
            ev.cancelled = true;
            return;
        }
        if self.player_queue(ev.uuid).is_some()
            && server
                .get_player_slot(ev.uuid, QUEUE_LEAVE_WINDOW_SLOT)
                .as_ref()
                .is_some_and(is_queue_leave_item)
            && (ev.slot == QUEUE_LEAVE_WINDOW_SLOT as i16
                || (ev.mode == 2 && ev.button == QUEUE_LEAVE_HOTBAR_SLOT as i8)
                || ev.clicked_item.as_ref().is_some_and(is_queue_leave_item))
        {
            ev.cancelled = true;
        }
    }

    /// Blocks item pickups for Duels spectators (external and eliminated), non-active duel phases,
    /// and non-participant outsiders inside pooled Duels worlds.
    pub fn on_player_pickup_item(
        &self,
        server: &dyn ServerHandle,
        ev: &mut PlayerPickupItemEvent,
    ) {
        if ev.cancelled {
            return;
        }
        let st = self.state.lock();
        if st.spectator_match.contains_key(&ev.uuid) {
            ev.cancelled = true;
            return;
        }
        if let Some(&mid) = st.player_match.get(&ev.uuid) {
            if st.matches.get(&mid).is_some_and(|m| {
                !m.phase.is_active() || !m.participant(ev.uuid).is_some_and(|p| p.alive)
            }) {
                ev.cancelled = true;
            }
            return;
        }
        if server
            .player_world(ev.uuid)
            .is_some_and(|w| st.pool.owns_world(&w) || st.world_match.contains_key(&w))
        {
            ev.cancelled = true;
        }
    }

    pub fn on_player_drop_item(&self, server: &dyn ServerHandle, ev: &mut PlayerDropItemEvent) {
        if ev.cancelled {
            return;
        }
        let (block_match, is_queued) = {
            let st = self.state.lock();
            let block = st.player_match.contains_key(&ev.uuid)
                || st.spectator_match.contains_key(&ev.uuid)
                || server
                    .player_world(ev.uuid)
                    .is_some_and(|w| st.pool.owns_world(&w));
            (block, st.player_queue.contains_key(&ev.uuid))
        };
        if block_match {
            ev.cancelled = true;
            return;
        }
        if is_queued
            && (is_queue_leave_item(&ev.item)
                || server
                    .get_player_slot(ev.uuid, ev.slot)
                    .as_ref()
                    .is_some_and(is_queue_leave_item))
        {
            ev.cancelled = true;
        }
    }

    pub fn on_player_shoot_bow(&self, ev: &mut PlayerShootBowEvent) {
        if ev.cancelled {
            return;
        }
        let st = self.state.lock();
        if st.spectator_match.contains_key(&ev.uuid) {
            ev.cancelled = true;
            return;
        }
        if let Some(&mid) = st.player_match.get(&ev.uuid) {
            if st.matches.get(&mid).is_some_and(|m| {
                !m.phase.is_active() || !m.participant(ev.uuid).is_some_and(|p| p.alive)
            }) {
                ev.cancelled = true;
            }
        }
    }

    pub fn on_player_item_consume(&self, ev: &mut PlayerItemConsumeEvent) {
        if ev.cancelled {
            return;
        }
        let st = self.state.lock();
        if st.spectator_match.contains_key(&ev.uuid) {
            ev.cancelled = true;
            return;
        }
        if let Some(&mid) = st.player_match.get(&ev.uuid) {
            if st.matches.get(&mid).is_some_and(|m| {
                !m.phase.is_active() || !m.participant(ev.uuid).is_some_and(|p| p.alive)
            }) {
                ev.cancelled = true;
            }
        }
    }

    pub fn on_player_quit(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.clear_open_guis_for_player(uuid);
        self.last_scoreboard.remove(&uuid);
        self.clear_hidden_pairs_for(server, uuid);
        self.npc_click_cooldowns.lock().remove(&uuid);
        reset_combat_modifiers(server, uuid);
        server.set_player_flight(uuid, false, false);
        server.set_invisible(uuid, false);

        let (should_forfeit, dequeued_party) = {
            let mut st = self.state.lock();
            let dequeued_party = remove_from_queue_with_mates_locked(&mut st, uuid);
            st.challenges
                .retain(|c| c.challenger != uuid && c.target != uuid);
            st.pending_respawn.remove(&uuid);

            if let Some(spec_mid) = st.spectator_match.remove(&uuid) {
                if let Some(m) = st.matches.get_mut(&spec_mid) {
                    m.spectators.remove(&uuid);
                }
            }

            let forfeit = if let Some(&mid) = st.player_match.get(&uuid) {
                match st.matches.get(&mid) {
                    Some(m) if m.phase.is_in_progress() => true,
                    Some(_) => {
                        st.player_match.remove(&uuid);
                        if let Some(m) = st.matches.get_mut(&mid) {
                            despawn_pearls(&m.world_name, &mut m.active_pearls, Some(uuid), server);
                        }
                        false
                    }
                    None => {
                        st.player_match.remove(&uuid);
                        false
                    }
                }
            } else {
                false
            };
            (forfeit, dequeued_party)
        };

        if let Some((qkey, leaver_name, mates)) = dequeued_party {
            if !mates.is_empty() {
                let lang = server.language();
                let label = qkey.display_label(lang);
                let who = if leaver_name.is_empty() {
                    lang.tr("队员", "A teammate").to_string()
                } else {
                    leaver_name
                };
                let notice = i18n::msg(
                    lang,
                    format!("§e队友 §f{who} §e已离线，你已自动退出 §f{label} §e排队。"),
                    format!(
                        "§eYour party teammate §f{who} §edisconnected; you were removed from the §f{label} §equeue."
                    ),
                );
                for mate in mates {
                    self.clear_queue_leave_item(server, mate);
                    let _ = server.send_message(mate, notice.clone());
                    if let Some(snap) = server.get_player(mate) {
                        server.play_sound(mate, "random.click", snap.location, 0.8, 0.85);
                    }
                }
            }
        }

        if should_forfeit {
            self.eliminate_player(server, uuid, None, DamageCause::Custom, false);
            let mut st = self.state.lock();
            st.player_match.remove(&uuid);
            st.pending_respawn.remove(&uuid);
        }
        self.refresh_npc_hologram(server);
    }

    pub fn on_player_world_change(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        from_world: &str,
        to_world: &str,
    ) {
        if from_world == to_world {
            return;
        }
        // Always clear any stale open Duels GUI sessions whenever the player changes worlds.
        self.clear_open_guis_for_player(uuid);
        if self.is_internal_transfer(uuid) {
            return;
        }
        let to_is_lobby = self.is_lobby_world(to_world);

        enum WorldChangeAction {
            None,
            Forfeit,
            Ending,
            StopSpectate,
            LeftDuelsWorld,
        }

        let (action, dequeued) = {
            let mut st = self.state.lock();
            st.pending_respawn.remove(&uuid);

            // Moving between lobbies (e.g. Main Lobby <-> Duels Lobby) preserves the queue!
            // Moving into any non-lobby world auto-dequeues cleanly.
            let dequeued = if !to_is_lobby {
                remove_from_queue_with_mates_locked(&mut st, uuid)
            } else {
                None
            };

            let action = if let Some(&mid) = st.player_match.get(&uuid) {
                if let Some(m) = st.matches.get(&mid) {
                    if m.world_name == from_world && to_world != m.world_name {
                        if m.phase.is_in_progress() {
                            if m.participant(uuid).is_some_and(|p| p.alive) {
                                WorldChangeAction::Forfeit
                            } else {
                                st.player_match.remove(&uuid);
                                WorldChangeAction::Ending
                            }
                        } else {
                            st.player_match.remove(&uuid);
                            WorldChangeAction::Ending
                        }
                    } else {
                        WorldChangeAction::None
                    }
                } else {
                    WorldChangeAction::None
                }
            } else if let Some(&spec_mid) = st.spectator_match.get(&uuid) {
                if st
                    .matches
                    .get(&spec_mid)
                    .is_some_and(|m| m.world_name == from_world && to_world != m.world_name)
                {
                    st.spectator_match.remove(&uuid);
                    if let Some(m) = st.matches.get_mut(&spec_mid) {
                        m.spectators.remove(&uuid);
                    }
                    WorldChangeAction::StopSpectate
                } else {
                    WorldChangeAction::None
                }
            } else if st.pool.owns_world(from_world) || st.world_match.contains_key(from_world) {
                WorldChangeAction::LeftDuelsWorld
            } else {
                WorldChangeAction::None
            };
            (action, dequeued)
        };

        if let Some((qkey, leaver_name, mates)) = dequeued {
            self.clear_queue_leave_item(server, uuid);
            let displaced = mates
                .into_iter()
                .map(|m| (m, qkey, leaver_name.clone()))
                .collect();
            self.cleanup_displaced_queue_mates(server, displaced);
        }

        match action {
            WorldChangeAction::None => {}
            WorldChangeAction::Forfeit => {
                self.clean_unmanaged_duel_exit(server, uuid);
                self.eliminate_player(server, uuid, None, DamageCause::Custom, false);
                let mut st = self.state.lock();
                st.player_match.remove(&uuid);
                st.pending_respawn.remove(&uuid);
            }
            WorldChangeAction::Ending
            | WorldChangeAction::StopSpectate
            | WorldChangeAction::LeftDuelsWorld => {
                self.clean_unmanaged_duel_exit(server, uuid);
            }
        }
        self.refresh_npc_hologram(server);
    }

    /// Runs at `EventPriority::Monitor` (strictly AFTER `LobbyPlugin`'s `EventPriority::High`
    /// lobby hotbar equip) so queued players switching between lobbies (`duels_lobby` <->
    /// `bw_lobby` <-> `bedwars_lobby`) immediately re-equip the Leave-Queue Red Bed in slot `43`
    /// and refresh their live queue ActionBar.
    pub fn on_player_world_change_monitor(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        from_world: &str,
        to_world: &str,
    ) {
        if from_world == to_world || self.is_internal_transfer(uuid) {
            return;
        }
        if !self.is_lobby_world(to_world) {
            return;
        }
        let queue_snapshot = {
            let st = self.state.lock();
            st.player_queue.get(&uuid).copied().map(|key| {
                let current = queue_player_count(st.queues.get(&key));
                let needed = key.size.total_players();
                let elapsed_secs = st
                    .queued_at
                    .get(&uuid)
                    .map_or(0, |&t0| st.tick.saturating_sub(t0) / 20);
                (key, current, needed, elapsed_secs)
            })
        };
        let Some((key, current, needed, elapsed_secs)) = queue_snapshot else {
            return;
        };
        let equipped = self.equip_queue_leave_item(server, services, uuid, key);
        if equipped
            || (server.get_player(uuid).is_some()
                && !self.is_in_duel_or_spectating(uuid)
                && !Self::is_auth_locked(services, uuid)
                && !Self::is_in_bedwars(services, uuid)
                && !Self::is_in_skywars(services, uuid)
                && !Self::is_watching_replay(services, uuid))
        {
            let _ = server.send_action_bar(
                uuid,
                i18n::format_queue_action_bar(
                    server.language(),
                    key,
                    current,
                    needed,
                    elapsed_secs,
                ),
            );
        }
    }

    // ---- Sidebar Scoreboard ----

    pub fn refresh_match_scoreboards(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let lang = server.language();
        let (footer, initial_elo, boxing_target) = {
            let cfg = self.config.read();
            (
                cfg.scoreboard_footer.clone(),
                cfg.elo_initial,
                cfg.boxing_hits_to_win,
            )
        };

        let snapshot = {
            let st = self.state.lock();
            let Some(m) = st.matches.get(&match_id) else {
                return;
            };
            let participants: Vec<(Uuid, String, DuelTeam, bool, u32)> = m
                .participants
                .iter()
                .map(|p| (p.uuid, p.username.clone(), p.team, p.alive, p.current_combo))
                .collect();
            let hits_a = m.team_hits(DuelTeam::A);
            let hits_b = m.team_hits(DuelTeam::B);
            let viewers = m.all_viewers();
            (
                m.world_name.clone(),
                m.mode,
                m.team_size,
                m.template.display_name.clone(),
                m.phase,
                participants,
                hits_a,
                hits_b,
                viewers,
            )
        };

        let (world_name, mode, size, map_name, phase, participants, hits_a, hits_b, viewers) =
            snapshot;
        let title = lang.tr("§6§l决斗竞技场", "§6§lDUELS");

        let time_line = match phase {
            MatchPhase::Countdown { ticks_remaining } => {
                let s = ticks_remaining.div_ceil(20);
                if lang.is_en() {
                    format!("§7Starting: §e{s}s")
                } else {
                    format!("§7倒计时：§e{s}秒")
                }
            }
            MatchPhase::Active { elapsed_ticks, .. } => {
                let mmss = i18n::format_duration_mmss(elapsed_ticks / 20);
                if lang.is_en() {
                    format!("§7Time: §f{mmss}")
                } else {
                    format!("§7用时：§f{mmss}")
                }
            }
            MatchPhase::Ending { .. } => {
                lang.tr("§7状态：§a已结束", "§7Status: §aEnded").to_string()
            }
        };

        for viewer in viewers {
            if server.player_world(viewer).as_deref() != Some(world_name.as_str()) {
                continue;
            }
            let viewer_entry = participants.iter().find(|(u, _, _, _, _)| *u == viewer);
            let viewer_team = viewer_entry.map(|(_, _, t, _, _)| *t);
            let viewer_combo = viewer_entry.map_or(0, |(_, _, _, _, c)| *c);

            let stats = self.storage.get_or_default(viewer, "", initial_elo);
            let mode_stats = stats.for_mode(mode);

            let mode_line = if lang.is_en() {
                format!("§7Mode: §e{} {}", mode.short_name(), size.label())
            } else {
                format!("§7模式：§e{} {}", mode.short_name(), size.label())
            };
            let map_line = if lang.is_en() {
                format!("§7Map: §f{map_name}")
            } else {
                format!("§7地图：§f{map_name}")
            };
            let stats_line = if lang.is_en() {
                format!(
                    "§7Wins: §a{} §7(Streak §d{}§7)",
                    mode_stats.wins, mode_stats.streak
                )
            } else {
                format!(
                    "§7胜场：§a{} §7(连胜 §d{}§7)",
                    mode_stats.wins, mode_stats.streak
                )
            };

            let lines = if mode == DuelMode::Boxing {
                match viewer_team {
                    Some(my_team) => {
                        let (my_hits, opp_hits) = if my_team == DuelTeam::A {
                            (hits_a, hits_b)
                        } else {
                            (hits_b, hits_a)
                        };
                        let diff = i64::from(my_hits) - i64::from(opp_hits);
                        let diff_str = if diff >= 0 {
                            format!("+{diff}")
                        } else {
                            format!("{diff}")
                        };
                        let (your_line, opp_line, combo_line) = if lang.is_en() {
                            (
                                format!("§7Your Hits: §a{my_hits} / {boxing_target}"),
                                format!("§7Opp Hits: §c{opp_hits} / {boxing_target} ({diff_str})"),
                                format!("§7Combo: §b{viewer_combo}"),
                            )
                        } else {
                            (
                                format!("§7我方命中：§a{my_hits} / {boxing_target}"),
                                format!("§7对方命中：§c{opp_hits} / {boxing_target} ({diff_str})"),
                                format!("§7连击数：§b{viewer_combo}"),
                            )
                        };
                        vec![
                            "§1".to_string(),
                            mode_line,
                            map_line,
                            "§2".to_string(),
                            your_line,
                            opp_line,
                            combo_line,
                            time_line.clone(),
                            "§3".to_string(),
                            stats_line,
                            "§4".to_string(),
                            footer.clone(),
                        ]
                    }
                    None => {
                        let score_line = if lang.is_en() {
                            format!("§aA: {hits_a}/{boxing_target} §7vs §cB: {hits_b}/{boxing_target}")
                        } else {
                            format!("§aA队: {hits_a}/{boxing_target} §7vs §cB队: {hits_b}/{boxing_target}")
                        };
                        vec![
                            "§1".to_string(),
                            mode_line,
                            map_line,
                            "§2".to_string(),
                            score_line,
                            time_line.clone(),
                            "§3".to_string(),
                            stats_line,
                            "§4".to_string(),
                            footer.clone(),
                        ]
                    }
                }
            } else {
                let opponent_line = match viewer_team {
                    Some(my_team) => {
                        let opp_team = my_team.opposite();
                        let opp_names: Vec<&str> = participants
                            .iter()
                            .filter(|(_, _, t, _, _)| *t == opp_team)
                            .map(|(_, n, _, _, _)| n.as_str())
                            .collect();
                        let opp_alive = participants
                            .iter()
                            .filter(|(_, _, t, a, _)| *t == opp_team && *a)
                            .count();
                        if size == TeamSize::OneVOne {
                            let opp = opp_names.first().copied().unwrap_or("-");
                            if lang.is_en() {
                                format!("§7Opponent: §c{opp}")
                            } else {
                                format!("§7对手：§c{opp}")
                            }
                        } else if lang.is_en() {
                            format!("§7Enemies Alive: §c{opp_alive}/{}", opp_names.len())
                        } else {
                            format!("§7敌方存活：§c{opp_alive}/{}", opp_names.len())
                        }
                    }
                    None => {
                        let alive_a = participants
                            .iter()
                            .filter(|(_, _, t, a, _)| *t == DuelTeam::A && *a)
                            .count();
                        let alive_b = participants
                            .iter()
                            .filter(|(_, _, t, a, _)| *t == DuelTeam::B && *a)
                            .count();
                        if lang.is_en() {
                            format!("§aTeam A: {alive_a} §7vs §cTeam B: {alive_b}")
                        } else {
                            format!("§aA队: {alive_a} §7vs §cB队: {alive_b}")
                        }
                    }
                };
                vec![
                    "§1".to_string(),
                    mode_line,
                    map_line,
                    "§2".to_string(),
                    opponent_line,
                    time_line.clone(),
                    "§3".to_string(),
                    stats_line,
                    "§4".to_string(),
                    footer.clone(),
                ]
            };

            if self
                .last_scoreboard
                .get(&viewer)
                .is_some_and(|prev| prev.0 == title && prev.1 == lines)
            {
                continue;
            }
            server.set_sidebar_scoreboard(viewer, title, &lines);
            self.last_scoreboard
                .insert(viewer, (title.to_string(), lines));
        }
    }

    /// Aborts all active matches cleanly on plugin shutdown, returning players to lobby,
    /// rolling back modified blocks & fire, closing open GUIs, and unloading empty pooled worlds.
    pub fn shutdown_all(&self, server: &dyn ServerHandle) {
        self.despawn_lobby_npc(server);

        for uuid in self.open_selectors.write().drain() {
            server.close_window(uuid, crate::DUELS_SELECTOR_WINDOW_ID);
        }
        for uuid in self.open_kit_pickers.write().drain() {
            server.close_window(uuid, DUELS_KIT_PICKER_WINDOW_ID);
        }
        for (uuid, _) in self.open_kit_editors.write().drain() {
            server.close_window(uuid, DUELS_KIT_EDITOR_WINDOW_ID);
        }
        for (uuid, _) in self.open_spectator_tps.write().drain() {
            server.close_window(uuid, DUELS_SPECTATOR_TP_WINDOW_ID);
        }

        let match_ids: Vec<MatchId> = self.state.lock().matches.keys().copied().collect();
        for mid in match_ids {
            self.finalize_match(server, mid);
        }

        let queued_uuids: Vec<Uuid> = {
            let mut st = self.state.lock();
            let queued: Vec<Uuid> = st.player_queue.keys().copied().collect();
            st.queues.clear();
            st.player_queue.clear();
            st.queued_at.clear();
            st.challenges.clear();
            st.pending_respawn.clear();
            st.pool.unload_all_empty(server);
            queued
        };
        for uid in queued_uuids {
            self.clear_queue_leave_item(server, uid);
        }

        let remaining_hidden: Vec<(Uuid, Uuid)> =
            self.spectator_hidden_pairs.lock().drain().collect();
        for (viewer, target) in remaining_hidden {
            let _ = server.set_player_hidden(viewer, target, false);
        }
        self.last_scoreboard.clear();
        self.npc_click_cooldowns.lock().clear();
    }
}

// ---- Cross-DSO `DuelsApi` Implementation ----

impl DuelsApi for DuelsRuntime {
    fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        st.player_match.contains_key(&uuid)
            || st.spectator_match.contains_key(&uuid)
            || st.player_queue.contains_key(&uuid)
    }

    fn is_in_active_duel(&self, uuid: Uuid) -> bool {
        self.is_in_any_duel(uuid)
    }

    fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        DuelsRuntime::player_match_world(self, uuid)
    }

    fn live_counts(&self) -> (usize, usize) {
        DuelsRuntime::live_counts(self)
    }

    fn mode_live_counts(&self, mode_key: &str) -> (usize, usize) {
        DuelMode::parse(mode_key).map_or((0, 0), |mode| self.mode_counts(mode))
    }

    fn open_mode_selector(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.open_selector_gui(server, uuid)
    }

    fn open_kit_editor(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        mode_key: Option<&str>,
    ) -> bool {
        match mode_key {
            Some(key) => match DuelMode::parse(key) {
                Some(mode) => self.open_kit_editor_gui(server, uuid, mode),
                None => false,
            },
            None => self.open_kit_picker_gui(server, uuid),
        }
    }

    fn enqueue_mode_default(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        mode_key: &str,
    ) -> bool {
        let Some(mode) = DuelMode::parse(mode_key) else {
            return false;
        };
        let size = services
            .get::<Arc<dyn SocialApi>>()
            .and_then(|s| s.party_of(uuid))
            .filter(|p| {
                let mut seen = HashSet::new();
                p.members
                    .iter()
                    .copied()
                    .filter(|&m| seen.insert(m) && server.get_player(m).is_some())
                    .count()
                    == 2
            })
            .map_or(TeamSize::OneVOne, |_| TeamSize::TwoVTwo);
        let key = QueueKey::new(mode, size);
        if self.player_queue(uuid) == Some(key) {
            if Self::is_auth_locked(services, uuid) {
                let _ = server.send_message(uuid, i18n::err_auth_locked(server.language()));
                return false;
            }
            self.handle_leave(server, uuid);
            return true;
        }
        self.enqueue_player(server, services, uuid, key)
    }

    fn start_party_duel(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        leader: Uuid,
        team_a: Vec<Uuid>,
        team_b: Vec<Uuid>,
        mode_key: &str,
    ) -> Result<(), String> {
        self.start_private_party_duel(server, services, leader, team_a, team_b, mode_key)
    }

    fn player_wins_and_streak(&self, uuid: Uuid) -> (u32, u32) {
        self.storage.wins_and_streak(uuid)
    }
}

struct MatchLaunchPlan {
    match_id: MatchId,
    world_name: String,
    map_display_name: String,
    mode: DuelMode,
    team_size: TeamSize,
    transfers: Vec<(Uuid, Location)>,
}

fn queue_player_count(q: Option<&VecDeque<QueueUnit>>) -> usize {
    q.map_or(0, |dq| dq.iter().map(|u| u.members.len()).sum())
}

fn remove_from_queue_with_mates_locked(
    st: &mut DuelsEngineState,
    uuid: Uuid,
) -> Option<(QueueKey, String, Vec<Uuid>)> {
    let key = st.player_queue.remove(&uuid)?;
    st.queued_at.remove(&uuid);
    let mut leaver_name = String::new();
    let mut removed_teammates = Vec::new();
    if let Some(q) = st.queues.get_mut(&key) {
        q.retain(|unit| {
            if unit.members.iter().any(|(u, _)| *u == uuid) {
                for (u, name) in &unit.members {
                    if *u == uuid {
                        leaver_name = name.clone();
                    } else {
                        removed_teammates.push(*u);
                    }
                }
                false
            } else {
                true
            }
        });
    }
    for &mate in &removed_teammates {
        st.player_queue.remove(&mate);
        st.queued_at.remove(&mate);
    }
    Some((key, leaver_name, removed_teammates))
}

fn remove_from_queue_locked(st: &mut DuelsEngineState, uuid: Uuid) -> Option<QueueKey> {
    remove_from_queue_with_mates_locked(st, uuid).map(|(key, _, _)| key)
}

struct PoppedMatch {
    units: Vec<QueueUnit>,
    team_a: Vec<(Uuid, String)>,
    team_b: Vec<(Uuid, String)>,
    queued_at: Vec<(Uuid, u64)>,
}

fn pop_matched_teams_locked(st: &mut DuelsEngineState, key: QueueKey) -> Option<PoppedMatch> {
    let q = st.queues.get_mut(&key)?;
    match key.size {
        TeamSize::OneVOne => {
            let solo_count = q.iter().filter(|u| u.members.len() == 1).count();
            if solo_count < 2 {
                return None;
            }
            let u1 = pop_first_matching(q, |u| u.members.len() == 1)?;
            let u2 = pop_first_matching(q, |u| u.members.len() == 1)?;
            let mut queued_at = Vec::with_capacity(2);
            for (pid, _) in u1.members.iter().chain(u2.members.iter()) {
                st.player_queue.remove(pid);
                if let Some(t) = st.queued_at.remove(pid) {
                    queued_at.push((*pid, t));
                }
            }
            let team_a = u1.members.clone();
            let team_b = u2.members.clone();
            Some(PoppedMatch {
                units: vec![u1, u2],
                team_a,
                team_b,
                queued_at,
            })
        }
        TeamSize::TwoVTwo => {
            let p2 = q.iter().filter(|u| u.members.len() == 2).count();
            let p1 = q.iter().filter(|u| u.members.len() == 1).count();
            if p2 + (p1 / 2) < 2 {
                return None;
            }
            let mut picked_units = Vec::with_capacity(4);
            let team_a = pop_one_2v2_team(q, &mut picked_units)?;
            let team_b = pop_one_2v2_team(q, &mut picked_units)?;
            let mut queued_at = Vec::with_capacity(4);
            for (pid, _) in team_a.iter().chain(team_b.iter()) {
                st.player_queue.remove(pid);
                if let Some(t) = st.queued_at.remove(pid) {
                    queued_at.push((*pid, t));
                }
            }
            Some(PoppedMatch {
                units: picked_units,
                team_a,
                team_b,
                queued_at,
            })
        }
    }
}

fn pop_first_matching(
    q: &mut VecDeque<QueueUnit>,
    pred: impl Fn(&QueueUnit) -> bool,
) -> Option<QueueUnit> {
    let pos = q.iter().position(pred)?;
    q.remove(pos)
}

fn pop_one_2v2_team(
    q: &mut VecDeque<QueueUnit>,
    picked_units: &mut Vec<QueueUnit>,
) -> Option<Vec<(Uuid, String)>> {
    let front_is_party = q.front().is_some_and(|u| u.members.len() == 2);
    let solo_count = q.iter().filter(|u| u.members.len() == 1).count();
    if front_is_party || solo_count < 2 {
        let party = pop_first_matching(q, |u| u.members.len() == 2)?;
        let members = party.members.clone();
        picked_units.push(party);
        Some(members)
    } else {
        let s1 = pop_first_matching(q, |u| u.members.len() == 1)?;
        let s2 = pop_first_matching(q, |u| u.members.len() == 1)?;
        let mut members = Vec::with_capacity(2);
        members.extend(s1.members.iter().cloned());
        members.extend(s2.members.iter().cloned());
        picked_units.push(s1);
        picked_units.push(s2);
        Some(members)
    }
}

#[allow(clippy::too_many_arguments)]
fn create_match_locked(
    st: &mut DuelsEngineState,
    server: &dyn ServerHandle,
    cfg: &DuelsConfig,
    mode: DuelMode,
    team_size: TeamSize,
    team_a: Vec<(Uuid, String)>,
    team_b: Vec<(Uuid, String)>,
    is_private: bool,
) -> anyhow::Result<MatchLaunchPlan> {
    let tick = st.tick;
    let (world_name, template): (String, ArenaTemplateConfig) =
        st.pool
            .acquire(server, &cfg.arenas, cfg.max_instances_per_map, tick)?;

    let match_id = st.next_match_id;
    st.next_match_id = st.next_match_id.saturating_add(1);

    let team_a_len = team_a.len();
    let team_b_len = team_b.len();
    let mut participants = Vec::with_capacity(team_a_len + team_b_len);
    let mut transfers = Vec::with_capacity(team_a_len + team_b_len);

    for (idx, (uuid, username)) in team_a.into_iter().enumerate() {
        let spawn = template.team_spawn_location(true, idx, team_a_len);
        transfers.push((uuid, spawn));
        participants.push(MatchParticipant {
            uuid,
            username,
            team: DuelTeam::A,
            spawn_loc: spawn,
            alive: true,
            hits_landed: 0,
            current_combo: 0,
            best_combo: 0,
            last_attacker: None,
            pearl_cooldown_ticks: 0,
            final_hp: 20.0,
            final_pots: 0,
        });
        st.player_match.insert(uuid, match_id);
        st.pending_respawn.remove(&uuid);
    }
    for (idx, (uuid, username)) in team_b.into_iter().enumerate() {
        let spawn = template.team_spawn_location(false, idx, team_b_len);
        transfers.push((uuid, spawn));
        participants.push(MatchParticipant {
            uuid,
            username,
            team: DuelTeam::B,
            spawn_loc: spawn,
            alive: true,
            hits_landed: 0,
            current_combo: 0,
            best_combo: 0,
            last_attacker: None,
            pearl_cooldown_ticks: 0,
            final_hp: 20.0,
            final_pots: 0,
        });
        st.player_match.insert(uuid, match_id);
        st.pending_respawn.remove(&uuid);
    }

    let map_display_name = template.display_name.clone();
    st.world_match.insert(world_name.clone(), match_id);
    st.matches.insert(
        match_id,
        DuelMatch {
            id: match_id,
            world_name: world_name.clone(),
            template,
            mode,
            team_size,
            is_private,
            phase: MatchPhase::Countdown {
                ticks_remaining: cfg.countdown_ticks(),
            },
            participants,
            spectators: HashSet::new(),
            placed_fires: Vec::new(),
            modified_blocks: HashMap::new(),
            active_pearls: Vec::new(),
            elo_deltas: Vec::new(),
            replay_started: false,
            replay_finalized: false,
        },
    );

    Ok(MatchLaunchPlan {
        match_id,
        world_name,
        map_display_name,
        mode,
        team_size,
        transfers,
    })
}
