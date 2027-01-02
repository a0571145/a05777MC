//! Core Solo SkyWars runtime: arena pooling, 3×4×3 glass cages, countdown + fast-start,
//! tiered chest fills & refills, Doom sudden death, 8 kits, 6 perks, chest break loot spill,
//! ore auto-smelt, Ender Pearl & TNT physics, kill attribution, death drops, soft spectators,
//! ReplayApi, LobbyApi, SocialApi, mutual exclusion, and cross-DSO `SkywarsApi`.

use crate::config::SkywarsConfig;
use crate::gui::{SKYWARS_KIT_WINDOW_ID, SKYWARS_PERK_WINDOW_ID, SKYWARS_SELECTOR_WINDOW_ID};
use crate::i18n;
use crate::kits::{
    equip_kit, equip_waiting_hotbar, SkywarsKit, SkywarsMode, BLOCK_ANVIL, BLOCK_CHEST,
    BLOCK_COAL_ORE, BLOCK_COBBLESTONE, BLOCK_DIAMOND_ORE, BLOCK_DIRT, BLOCK_ENCHANTING_TABLE,
    BLOCK_GOLD_ORE, BLOCK_GRASS, BLOCK_IRON_ORE, BLOCK_LOG, BLOCK_LOG2, BLOCK_OAK_PLANKS,
    BLOCK_OBSIDIAN, BLOCK_SAND, BLOCK_SANDSTONE, BLOCK_STONE, BLOCK_TNT, BLOCK_WOOL, HOTBAR_START,
    ITEM_BED, ITEM_BLAZE_POWDER, ITEM_BOW, ITEM_COAL, ITEM_COBBLESTONE, ITEM_COMPASS,
    ITEM_DIAMOND, ITEM_DIAMOND_PICKAXE, ITEM_DIRT, ITEM_EGG, ITEM_ENDER_PEARL, ITEM_EXP_BOTTLE,
    ITEM_FLINT_AND_STEEL, ITEM_GOLDEN_APPLE, ITEM_GOLD_INGOT, ITEM_GOLD_PICKAXE, ITEM_IRON_INGOT,
    ITEM_IRON_PICKAXE, ITEM_LAVA_BUCKET, ITEM_LOG2, ITEM_OAK_LOG, ITEM_OAK_PLANKS, ITEM_PAPER,
    ITEM_POTION, ITEM_SAND, ITEM_SANDSTONE, ITEM_SNOWBALL, ITEM_STONE_PICKAXE, ITEM_TNT,
    ITEM_WATER_BUCKET, ITEM_WOODEN_PICKAXE, ITEM_WOOL, WAITING_SLOT_KIT_BOW,
    WAITING_SLOT_LEAVE_BED, WAITING_SLOT_PERK_BLAZE,
};
use crate::loot::{fill_arena_chests, RefillStage};
use crate::match_state::{
    build_cage_batch, clear_all_cages_batch, clear_cage_batch, MatchId, MatchPhase,
    PendingRespawnTarget, SkywarsMatch, SkywarsParticipant, CAGE_DROP_FALL_IMMUNITY_TICKS,
    DOOM_DAMAGE_AMOUNT, DOOM_DAMAGE_INTERVAL_TICKS, DOOM_SAFE_RADIUS,
    EARLY_ABANDON_MIN_ACTIVE_TICKS,
};
use crate::pearl::{
    despawn_pearls, despawn_tnts, spawn_skywars_pearl, spawn_skywars_tnt, tick_match_pearls,
    tick_match_tnts, PearlImpact, TntDetonation, PARTICLE_PORTAL,
};
use crate::perks::{
    apply_arrow_hit_perks, apply_kill_perks, pearl_landing_damage_for, SkywarsPerk,
};
use crate::pool::ArenaPool;
use crate::spectator::{
    equip_spectator_tools, SKYWARS_SPECTATOR_TP_WINDOW_ID, SPECTATOR_TOOL_COMPASS_SLOT,
    SPECTATOR_TOOL_LEAVE_BED_SLOT, SPECTATOR_TOOL_PLAY_AGAIN_SLOT,
};
use crate::stats::SkywarsStorage;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, DamageCause, DuelsApi, InventoryClickEvent,
    LobbyApi, LobbyKind, PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerItemConsumeEvent, PlayerMoveEvent,
    PlayerPickupItemEvent, PlayerRespawnEvent, PlayerShootBowEvent, ReplayApi, ReplayMatchKind,
    ReplayParticipantSeed, ServerHandle, ServiceRegistry, SkywarsApi, SocialApi,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, GameMode, ItemStack, Location, ServerLanguage,
};
use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default)]
pub(crate) struct SkywarsEngineState {
    pub tick: u64,
    pub next_match_id: MatchId,
    pub pool: ArenaPool,
    pub matches: HashMap<MatchId, SkywarsMatch>,
    pub player_match: HashMap<Uuid, MatchId>,
    pub spectator_match: HashMap<Uuid, MatchId>,
    pub world_match: HashMap<String, MatchId>,
    pub pending_respawn: HashMap<Uuid, PendingRespawnTarget>,
}

/// Shared thread-safe runtime powering [`crate::SkywarsPlugin`].
pub struct SkywarsRuntime {
    pub config: RwLock<SkywarsConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub language: RwLock<ServerLanguage>,
    pub storage: Arc<SkywarsStorage>,
    pub(crate) services: RwLock<Option<Arc<ServiceRegistry>>>,
    pub(crate) state: Mutex<SkywarsEngineState>,
    pub open_selectors: RwLock<HashSet<Uuid>>,
    pub open_kit_guis: RwLock<HashSet<Uuid>>,
    pub open_perk_guis: RwLock<HashSet<Uuid>>,
    pub open_spectator_tps: RwLock<HashMap<Uuid, (MatchId, Vec<Uuid>)>>,
    pub last_scoreboard: DashMap<Uuid, (String, Vec<String>)>,
    pending_transfers: DashMap<Uuid, u32>,
    spectator_hidden_pairs: Mutex<HashSet<(Uuid, Uuid)>>,
}

impl SkywarsRuntime {
    pub fn new(
        config: SkywarsConfig,
        config_path: Option<PathBuf>,
        storage: Arc<SkywarsStorage>,
    ) -> Self {
        Self {
            config: RwLock::new(config),
            config_path: RwLock::new(config_path),
            language: RwLock::new(ServerLanguage::Zh),
            storage,
            services: RwLock::new(None),
            state: Mutex::new(SkywarsEngineState {
                next_match_id: 1,
                ..Default::default()
            }),
            open_selectors: RwLock::new(HashSet::new()),
            open_kit_guis: RwLock::new(HashSet::new()),
            open_perk_guis: RwLock::new(HashSet::new()),
            open_spectator_tps: RwLock::new(HashMap::new()),
            last_scoreboard: DashMap::new(),
            pending_transfers: DashMap::new(),
            spectator_hidden_pairs: Mutex::new(HashSet::new()),
        }
    }

    pub fn set_language(&self, lang: ServerLanguage) {
        *self.language.write() = lang;
    }

    pub fn language(&self) -> ServerLanguage {
        *self.language.read()
    }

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

    /// Returns `true` if `AuthApi` reports `uuid` as unauthenticated or locked.
    pub fn is_auth_locked(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|auth| !auth.is_authenticated(uuid) || auth.is_locked(uuid))
    }

    /// Returns `true` if `BedwarsApi` reports `uuid` as currently in a BedWars arena.
    pub fn is_in_bedwars(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn BedwarsApi>>()
            .is_some_and(|bw| bw.player_arena(uuid).is_some())
    }

    /// Returns `true` if `DuelsApi` reports `uuid` as currently in a Duels match or queue.
    pub fn is_in_duels(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn DuelsApi>>()
            .is_some_and(|duels| duels.is_in_duel_or_queue(uuid))
    }

    /// Returns `true` if `ReplayApi` reports `uuid` as currently watching a replay session.
    pub fn is_watching_replay(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn ReplayApi>>()
            .is_some_and(|replay| replay.is_watching_replay(uuid))
    }

    /// Enforces Auth / BedWars / Duels / Replay mutual exclusion and notifies `uuid` on rejection.
    pub fn check_mutual_exclusion(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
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
        if Self::is_in_duels(services, uuid) {
            let _ = server.send_message(uuid, i18n::err_in_duels(lang));
            return false;
        }
        if Self::is_watching_replay(services, uuid) {
            let _ = server.send_message(uuid, i18n::err_watching_replay(lang));
            return false;
        }
        true
    }

    pub(crate) fn check_can_open_gui(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        allow_waiting_cage: bool,
    ) -> bool {
        if let Some(services) = self.attached_services() {
            if !self.check_mutual_exclusion(server, &services, uuid) {
                return false;
            }
        }
        let st = self.state.lock();
        if let Some(&mid) = st.player_match.get(&uuid) {
            if let Some(m) = st.matches.get(&mid) {
                if allow_waiting_cage && m.phase.is_waiting_or_countdown() {
                    return true;
                }
                let _ = server.send_message(uuid, i18n::err_already_in_skywars(server.language()));
                return false;
            }
        }
        if !allow_waiting_cage && st.spectator_match.contains_key(&uuid) {
            return true;
        }
        true
    }

    /// Pre-warms pooled arena worlds for all templates present on disk.
    pub fn prewarm_arenas(&self, server: &dyn ServerHandle) -> usize {
        let cfg = self.config.read().clone();
        let mut st = self.state.lock();
        let tick = st.tick;
        st.pool
            .prewarm(server, &cfg.arenas, cfg.warm_instances_per_map, tick)
    }

    /// Returns `true` if `uuid` is currently in any SkyWars match (participant or spectator).
    pub fn is_in_skywars(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        st.player_match.contains_key(&uuid) || st.spectator_match.contains_key(&uuid)
    }

    /// Returns `true` if `uuid` is currently an active (non-spectating) participant in a waiting,
    /// countdown, or active SkyWars match.
    pub fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        let Some(&mid) = st.player_match.get(&uuid) else {
            return false;
        };
        st.matches.get(&mid).is_some_and(|m| {
            m.phase.is_waiting_or_countdown()
                || (m.phase.is_active() && m.participant(uuid).is_some_and(|p| p.alive))
        })
    }

    /// Returns `true` if `uuid` is currently spectating a SkyWars match (external spectator OR
    /// eliminated `!alive` participant).
    pub fn is_skywars_spectator(&self, uuid: Uuid) -> bool {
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

    /// Returns `true` if `uuid` is currently inside a Waiting or Countdown glass cage.
    pub fn is_in_waiting_cage(&self, uuid: Uuid) -> bool {
        let st = self.state.lock();
        let Some(&mid) = st.player_match.get(&uuid) else {
            return false;
        };
        st.matches
            .get(&mid)
            .is_some_and(|m| m.phase.is_waiting_or_countdown())
    }

    /// Returns the arena world name of `uuid`'s current SkyWars match (participant or spectator).
    pub fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        let st = self.state.lock();
        let mid = st
            .player_match
            .get(&uuid)
            .copied()
            .or_else(|| st.spectator_match.get(&uuid).copied())?;
        st.matches.get(&mid).map(|m| m.world_name.clone())
    }

    /// Returns `(playing, waiting)` live player counts across all SkyWars matches.
    pub fn live_counts(&self) -> (usize, usize) {
        let st = self.state.lock();
        let mut playing = 0usize;
        let mut waiting = 0usize;
        for m in st.matches.values() {
            match m.phase {
                MatchPhase::Waiting | MatchPhase::Countdown { .. } => {
                    waiting += m.participants.len();
                }
                MatchPhase::Active { .. } => {
                    playing += m.alive_count();
                }
                MatchPhase::Ending { .. } => {}
            }
        }
        (playing, waiting)
    }

    /// Returns total live player count for `mode` across waiting, countdown, and active matches.
    pub fn mode_player_count(&self, mode: SkywarsMode) -> usize {
        let st = self.state.lock();
        st.matches
            .values()
            .filter(|m| m.mode == mode && !m.phase.is_ending())
            .map(|m| match m.phase {
                MatchPhase::Active { .. } => m.alive_count(),
                _ => m.participants.len(),
            })
            .sum()
    }

    /// Returns all currently pooled arena world names (useful for diagnostics & tests).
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

    /// Persists `kit` for `uuid` and updates their live waiting-cage match participant if waiting.
    pub fn select_kit_for_player(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        username: &str,
        kit: SkywarsKit,
    ) {
        self.storage.set_selected_kit(uuid, username, kit);
        let refresh_mid = {
            let mut st = self.state.lock();
            if let Some(&mid) = st.player_match.get(&uuid) {
                if let Some(m) = st.matches.get_mut(&mid) {
                    if m.phase.is_waiting_or_countdown() {
                        if let Some(p) = m.participant_mut(uuid) {
                            p.kit = kit;
                        }
                        Some(mid)
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        };
        let lang = server.language();
        let _ = server.send_message(uuid, i18n::info_kit_selected(lang, kit));
        if let Some(snap) = server.get_player(uuid) {
            server.play_sound(uuid, "random.orb", snap.location, 0.8, 1.2);
        }
        if let Some(mid) = refresh_mid {
            self.refresh_match_scoreboards(server, mid);
        }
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

    fn clear_open_guis_for_player(&self, server: &dyn ServerHandle, uuid: Uuid) {
        if self.open_selectors.write().remove(&uuid) {
            server.close_window(uuid, SKYWARS_SELECTOR_WINDOW_ID);
        }
        if self.open_kit_guis.write().remove(&uuid) {
            server.close_window(uuid, SKYWARS_KIT_WINDOW_ID);
        }
        if self.open_perk_guis.write().remove(&uuid) {
            server.close_window(uuid, SKYWARS_PERK_WINDOW_ID);
        }
        if self.open_spectator_tps.write().remove(&uuid).is_some() {
            server.close_window(uuid, SKYWARS_SPECTATOR_TP_WINDOW_ID);
        }
    }

    fn fallback_lobby_destination(&self, server: &dyn ServerHandle) -> (String, Location) {
        let cfg = self.config.read();
        if let Some(lobby) = self.lobby_api() {
            if let Some(sw_lobby) = lobby.skywars_lobby_world() {
                if server.world_names().iter().any(|w| w == &sw_lobby) {
                    let loc = server
                        .world_spawn_location(&sw_lobby)
                        .unwrap_or_else(|| cfg.fallback_lobby_spawn.to_location());
                    return (sw_lobby, loc);
                }
            }
        }
        let world = if server
            .world_names()
            .iter()
            .any(|w| w == &cfg.fallback_lobby_world)
        {
            cfg.fallback_lobby_world.clone()
        } else {
            server
                .world_names()
                .into_iter()
                .find(|w| !w.starts_with("skywars_"))
                .unwrap_or_else(|| cfg.fallback_lobby_world.clone())
        };
        let loc = server
            .world_spawn_location(&world)
            .unwrap_or_else(|| cfg.fallback_lobby_spawn.to_location());
        (world, loc)
    }

    fn reset_player_state(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.clear_open_guis_for_player(server, uuid);
        server.close_window(uuid, 0);
        self.last_scoreboard.remove(&uuid);
        self.clear_hidden_pairs_for(server, uuid);
        server.set_health(uuid, 20.0, 20);
        server.set_food_saturation(uuid, 20.0);
        server.set_hunger_drain(uuid, false);
        server.set_player_flight(uuid, false, false);
        server.set_invisible(uuid, false);
        server.set_fire_ticks(uuid, 0);
        server.clear_potion_effects(uuid);
        server.set_experience(uuid, 0.0, 0, 0);
        server.clear_inventory(uuid);
        let _ = server.set_gamemode(uuid, GameMode::Adventure);
        server.clear_sidebar_scoreboard(uuid);
    }

    /// Cleans all SkyWars state and returns `uuid` cleanly to `LobbyKind::SkyWars` (with fallback
    /// to `fallback_lobby_world`).
    pub fn return_player_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.state.lock().pending_respawn.remove(&uuid);
        self.reset_player_state(server, uuid);

        if server.get_player(uuid).is_none() {
            return;
        }
        server.anticheat_exempt_ticks(uuid, 40);
        self.begin_internal_transfer(uuid);
        let routed = self
            .lobby_api()
            .is_some_and(|lobby| lobby.send_to_lobby(server, uuid, LobbyKind::SkyWars));
        if !routed {
            let (world, spawn) = self.fallback_lobby_destination(server);
            if server.player_world(uuid).as_deref() != Some(world.as_str()) {
                let _ = server.transfer_player_world(uuid, &world, spawn);
            } else {
                let _ = server.teleport_player(uuid, spawn);
            }
        }
        self.end_internal_transfer(uuid);
    }

    // ---- Joining & Glass Cage Waiting Phase ----

    /// Joins `uuid` (or their online party when leader) into a `Waiting`/`Countdown` Solo SkyWars
    /// arena of `mode`, placing each player inside an individual `3×4×3` glass cage.
    pub fn join_skywars_mode(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        mode: SkywarsMode,
    ) -> bool {
        let lang = server.language();
        if !self.check_mutual_exclusion(server, services, uuid) {
            return false;
        }
        let Some(player) = server.get_player(uuid) else {
            return false;
        };

        let cfg = self.config.read().clone();

        // Resolve optional party members (friends/party join the same Solo lobby together).
        let incoming: Vec<(Uuid, String)> = if let Some(social) = services.get::<Arc<dyn SocialApi>>()
        {
            if let Some(party) = social.party_of(uuid) {
                let mut online = Vec::new();
                for m in party.members {
                    if !online.contains(&m) && server.get_player(m).is_some() {
                        online.push(m);
                    }
                }
                if online.len() > 1 {
                    if party.leader != uuid {
                        let _ = server.send_message(
                            uuid,
                            i18n::msg(
                                lang,
                                "§c你在队伍中，请由队长带领加入空岛战争。",
                                "§cOnly the party leader can join SkyWars for the party.",
                            ),
                        );
                        return false;
                    }
                    let max_players = cfg.max_players;
                    if online.len() > max_players {
                        let _ = server.send_message(
                            uuid,
                            i18n::msg(
                                lang,
                                format!("§c当前队伍人数 ({}) 超过了单局上限 ({max_players})。", online.len()),
                                format!("§cYour party ({}) exceeds the arena max players ({max_players}).", online.len()),
                            ),
                        );
                        return false;
                    }
                    let mut list = Vec::with_capacity(online.len());
                    for member in online {
                        let Some(snap) = server.get_player(member) else {
                            continue;
                        };
                        list.push((member, snap.username));
                    }
                    list
                } else {
                    vec![(uuid, player.username.clone())]
                }
            } else {
                vec![(uuid, player.username.clone())]
            }
        } else {
            vec![(uuid, player.username.clone())]
        };

        if incoming.is_empty() || incoming.len() > cfg.max_players {
            return false;
        }

        // Validate EVERY member BEFORE calling `detach_spectator_without_lobby` on ANY member
        // so a rejection on one member never strands another member inside a live arena.
        for &(member, ref member_name) in &incoming {
            if member != uuid && !self.check_mutual_exclusion(server, services, member) {
                return false;
            }
            if self.is_in_active_skywars(member) {
                if incoming.len() > 1 && member != uuid {
                    let _ = server.send_message(
                        uuid,
                        i18n::msg(
                            lang,
                            format!("§c队员 {member_name} 当前已经在空岛战争房间中。"),
                            format!("§cParty member {member_name} is already in SkyWars."),
                        ),
                    );
                } else {
                    let _ = server.send_message(uuid, i18n::err_already_in_skywars(lang));
                }
                return false;
            }
            if self.is_in_skywars(member) && !self.is_skywars_spectator(member) {
                let _ = server.send_message(uuid, i18n::err_already_in_skywars(lang));
                return false;
            }
        }

        // Detach any spectating members cleanly and track them so ANY failure before
        // `transfer_player_world` succeeds returns them to lobby instead of stranding them.
        let mut detached_spectators: Vec<Uuid> = Vec::new();
        for &(member, _) in &incoming {
            if self.is_skywars_spectator(member)
                && self.detach_spectator_without_lobby(server, member).is_some()
            {
                detached_spectators.push(member);
            }
        }

        struct JoinPlacement {
            uuid: Uuid,
            username: String,
            spawn_slot: usize,
            spawn_loc: Location,
            cage_blocks: Vec<(BlockPos, BlockState)>,
        }

        struct JoiningInFlightGuard<'a> {
            runtime: &'a SkywarsRuntime,
            match_id: MatchId,
            active: bool,
        }

        impl<'a> JoiningInFlightGuard<'a> {
            fn new(runtime: &'a SkywarsRuntime, match_id: MatchId) -> Self {
                Self {
                    runtime,
                    match_id,
                    active: true,
                }
            }

            fn release(mut self) {
                self.release_inner();
            }

            fn release_inner(&mut self) {
                if self.active {
                    self.active = false;
                    let mut st = self.runtime.state.lock();
                    if let Some(m) = st.matches.get_mut(&self.match_id) {
                        m.joining_in_flight = m.joining_in_flight.saturating_sub(1);
                    }
                }
            }
        }

        impl Drop for JoiningInFlightGuard<'_> {
            fn drop(&mut self) {
                self.release_inner();
            }
        }

        struct JoinPlan {
            match_id: MatchId,
            world_name: String,
            placements: Vec<JoinPlacement>,
            max_players: usize,
            countdown_started_secs: Option<u32>,
            fast_shortened_secs: Option<u32>,
            was_already_countdown: bool,
        }

        enum JoinPlanErr {
            AlreadyInSkywars,
            PoolExhausted(String),
            CapacityExceeded(usize),
            Aborted,
        }

        let plan_res: Result<JoinPlan, JoinPlanErr> = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            if incoming
                .iter()
                .any(|(m, _)| st.player_match.contains_key(m) || st.spectator_match.contains_key(m))
            {
                Err(JoinPlanErr::AlreadyInSkywars)
            } else if incoming.iter().any(|(m, _)| server.get_player(*m).is_none()) {
                Err(JoinPlanErr::Aborted)
            } else {
                // Pick the most populated open Waiting/Countdown arena of `mode` with enough slots
                // bounded by BOTH `cfg.max_players` and `m.template.spawns.len()`.
                let target_mid = st
                    .matches
                    .values()
                    .filter(|m| {
                        let cap = cfg.max_players.min(m.template.spawns.len());
                        m.mode == mode
                            && m.phase.is_waiting_or_countdown()
                            && !m.participants.is_empty()
                            && m.participants.len() + incoming.len() <= cap
                    })
                    .max_by_key(|m| (m.participants.len(), std::cmp::Reverse(m.id)))
                    .map(|m| m.id);

                let acquired: Result<(MatchId, Option<String>), JoinPlanErr> = match target_mid {
                    Some(id) => Ok((id, None)),
                    None => {
                        let tick = st.tick;
                        match st.pool.acquire(
                            server,
                            &cfg.arenas,
                            cfg.max_instances_per_map,
                            tick,
                        ) {
                            Ok((world_name, template)) => {
                                let cap = cfg.max_players.min(template.spawns.len());
                                if incoming.len() > cap {
                                    st.pool.release(&world_name, tick);
                                    Err(JoinPlanErr::CapacityExceeded(cap))
                                } else {
                                    let new_id = st.next_match_id;
                                    st.next_match_id = st.next_match_id.saturating_add(1);
                                    st.world_match.insert(world_name.clone(), new_id);
                                    st.matches.insert(
                                        new_id,
                                        SkywarsMatch::new(
                                            new_id,
                                            world_name.clone(),
                                            template,
                                            mode,
                                            tick,
                                        ),
                                    );
                                    Ok((new_id, Some(world_name)))
                                }
                            }
                            Err(err) => Err(JoinPlanErr::PoolExhausted(err.to_string())),
                        }
                    }
                };

                match acquired {
                    Err(err) => Err(err),
                    Ok((mid, newly_created_world)) => {
                        let m = st.matches.get_mut(&mid).expect("match exists");
                        let cap = cfg.max_players.min(m.template.spawns.len());
                        let mut placements = Vec::with_capacity(incoming.len());
                        let mut inserted_uuids = Vec::with_capacity(incoming.len());
                        let mut inserted_mod_keys: Vec<BlockPos> = Vec::new();
                        let mut aborted = m.participants.len() + incoming.len() > cap;

                        if !aborted {
                            for (member_uuid, member_name) in incoming {
                                if server.get_player(member_uuid).is_none() {
                                    aborted = true;
                                    break;
                                }
                                let Some(slot) = m.next_free_spawn_slot(cap) else {
                                    aborted = true;
                                    break;
                                };
                                let sp = m.template.spawns[slot].clone();
                                let loc = sp.to_location();
                                let cage_blocks = build_cage_batch(&sp);
                                for &(pos, _) in &cage_blocks {
                                    if !m.modified_blocks.contains_key(&pos) {
                                        let orig = server.get_block_in(&m.world_name, pos);
                                        m.modified_blocks.insert(pos, orig);
                                        inserted_mod_keys.push(pos);
                                    }
                                }
                                let kit = self.storage.selected_kit(member_uuid);
                                m.participants.push(SkywarsParticipant {
                                    uuid: member_uuid,
                                    username: member_name.clone(),
                                    spawn_slot: slot,
                                    spawn_loc: loc,
                                    alive: true,
                                    kills: 0,
                                    kit,
                                    last_attacker: None,
                                    fall_immune_until_tick: 0,
                                    placement: 0,
                                    counted_game_played: false,
                                });
                                st.player_match.insert(member_uuid, mid);
                                inserted_uuids.push(member_uuid);
                                placements.push(JoinPlacement {
                                    uuid: member_uuid,
                                    username: member_name,
                                    spawn_slot: slot,
                                    spawn_loc: loc,
                                    cage_blocks,
                                });
                            }
                        }

                        if aborted {
                            // Atomically roll back every participant/cage mutation from this batch.
                            for u in &inserted_uuids {
                                st.player_match.remove(u);
                            }
                            m.participants.retain(|p| !inserted_uuids.contains(&p.uuid));
                            for pos in inserted_mod_keys {
                                m.modified_blocks.remove(&pos);
                            }
                            if let Some(created_world) = newly_created_world {
                                st.matches.remove(&mid);
                                st.world_match.remove(&created_world);
                                let tick = st.tick;
                                st.pool.release(&created_world, tick);
                            }
                            Err(JoinPlanErr::Aborted)
                        } else {
                            for u in &inserted_uuids {
                                st.pending_respawn.remove(u);
                            }
                            let total_players = m.participants.len();
                            let was_already_countdown =
                                matches!(m.phase, MatchPhase::Countdown { .. });
                            let mut countdown_started_secs = None;
                            let mut fast_shortened_secs = None;
                            let fast_ticks = cfg.fast_countdown_ticks();

                            match m.phase {
                                MatchPhase::Waiting if total_players >= cfg.min_players => {
                                    let ticks = if total_players >= cfg.fast_countdown_threshold {
                                        fast_ticks
                                    } else {
                                        cfg.countdown_ticks()
                                    };
                                    m.phase = MatchPhase::Countdown {
                                        ticks_remaining: ticks,
                                    };
                                    countdown_started_secs = Some(ticks.div_ceil(20));
                                }
                                MatchPhase::Countdown { ticks_remaining }
                                    if total_players >= cfg.fast_countdown_threshold
                                        && ticks_remaining > fast_ticks =>
                                {
                                    m.phase = MatchPhase::Countdown {
                                        ticks_remaining: fast_ticks,
                                    };
                                    fast_shortened_secs = Some(cfg.fast_countdown_seconds);
                                }
                                _ => {}
                            }

                            m.joining_in_flight = m.joining_in_flight.saturating_add(1);

                            Ok(JoinPlan {
                                match_id: mid,
                                world_name: m.world_name.clone(),
                                placements,
                                max_players: cap,
                                countdown_started_secs,
                                fast_shortened_secs,
                                was_already_countdown,
                            })
                        }
                    }
                }
            }
        };

        let plan = match plan_res {
            Ok(plan) => plan,
            Err(err) => {
                for &m in &detached_spectators {
                    self.return_player_to_lobby(server, m);
                }
                match err {
                    JoinPlanErr::AlreadyInSkywars => {
                        let _ = server.send_message(uuid, i18n::err_already_in_skywars(lang));
                    }
                    JoinPlanErr::PoolExhausted(msg) => {
                        let _ = server.send_message(
                            uuid,
                            i18n::msg(
                                lang,
                                format!("§c暂时没有可用的空岛战争竞技场：{msg}"),
                                format!("§cNo SkyWars arena available: {msg}"),
                            ),
                        );
                    }
                    JoinPlanErr::CapacityExceeded(cap) => {
                        let _ = server.send_message(
                            uuid,
                            i18n::msg(
                                lang,
                                format!("§c当前人数超过了该竞技场的出生点上限 ({cap})。"),
                                format!("§cParty size exceeds this arena's spawn capacity ({cap})."),
                            ),
                        );
                    }
                    JoinPlanErr::Aborted => {}
                }
                return false;
            }
        };

        // Ensure `joining_in_flight` is ALWAYS decremented even on early return or transfer failure.
        let join_flight_guard = JoiningInFlightGuard::new(self, plan.match_id);

        // Place glass cages & transfer players outside the engine lock, re-checking `m.phase`
        // before and after transfer so even `/sw forcestart` cannot race a joiner into a rebuilt
        // glass cage or Adventure waiting hotbar.
        let mut transferred_members: Vec<(Uuid, String)> = Vec::with_capacity(plan.placements.len());
        let mut match_emptied = false;
        let mut countdown_aborted_by_transfer_failure = false;

        enum MemberJoinPhase {
            WaitingCage,
            AlreadyActive { kit: SkywarsKit },
            Aborted,
        }

        enum PostTransferPhase {
            StillWaiting,
            BecameActive {
                kit: SkywarsKit,
                cage_clear: Vec<(BlockPos, BlockState)>,
            },
            EndedOrRemoved,
        }

        for pl in &plan.placements {
            let member_uuid = pl.uuid;
            let spawn_loc = pl.spawn_loc;
            let cage_blocks = &pl.cage_blocks;

            let pre_phase = {
                let st = self.state.lock();
                if st.player_match.get(&member_uuid) != Some(&plan.match_id) {
                    MemberJoinPhase::Aborted
                } else if let Some(m) = st.matches.get(&plan.match_id) {
                    if m.phase.is_waiting_or_countdown() {
                        MemberJoinPhase::WaitingCage
                    } else if m.phase.is_active()
                        && m.participant(member_uuid).is_some_and(|p| p.alive)
                    {
                        let kit = m
                            .participant(member_uuid)
                            .map_or(SkywarsKit::Default, |p| p.kit);
                        MemberJoinPhase::AlreadyActive { kit }
                    } else {
                        MemberJoinPhase::Aborted
                    }
                } else {
                    MemberJoinPhase::Aborted
                }
            };

            let started_in_active = match pre_phase {
                MemberJoinPhase::Aborted => {
                    if detached_spectators.contains(&member_uuid) {
                        self.return_player_to_lobby(server, member_uuid);
                    }
                    continue;
                }
                MemberJoinPhase::WaitingCage => {
                    server.set_blocks_batch(&plan.world_name, cage_blocks);
                    self.clear_open_guis_for_player(server, member_uuid);
                    server.close_window(member_uuid, 0);
                    self.clear_hidden_pairs_for(server, member_uuid);
                    server.set_health(member_uuid, 20.0, 20);
                    server.set_food_saturation(member_uuid, 20.0);
                    server.set_hunger_drain(member_uuid, false);
                    server.set_player_flight(member_uuid, false, false);
                    server.set_invisible(member_uuid, false);
                    server.set_fire_ticks(member_uuid, 0);
                    server.clear_potion_effects(member_uuid);
                    server.set_experience(member_uuid, 0.0, 0, 0);
                    let _ = server.set_gamemode(member_uuid, GameMode::Adventure);
                    equip_waiting_hotbar(server, member_uuid, lang);
                    false
                }
                MemberJoinPhase::AlreadyActive { kit } => {
                    self.clear_open_guis_for_player(server, member_uuid);
                    server.close_window(member_uuid, 0);
                    self.clear_hidden_pairs_for(server, member_uuid);
                    server.set_health(member_uuid, 20.0, 20);
                    server.set_food_saturation(member_uuid, 20.0);
                    server.set_hunger_drain(member_uuid, true);
                    server.set_player_flight(member_uuid, false, false);
                    server.set_invisible(member_uuid, false);
                    server.set_fire_ticks(member_uuid, 0);
                    server.clear_potion_effects(member_uuid);
                    server.set_experience(member_uuid, 0.0, 0, 0);
                    let _ = server.set_gamemode(member_uuid, GameMode::Survival);
                    equip_kit(server, member_uuid, kit);
                    server.anticheat_movement_exempt_ticks(member_uuid, 40);
                    true
                }
            };

            server.anticheat_exempt_ticks(member_uuid, 40);
            self.begin_internal_transfer(member_uuid);
            let transferred = server.transfer_player_world(member_uuid, &plan.world_name, spawn_loc);
            self.end_internal_transfer(member_uuid);

            if !transferred {
                enum TransferFailAction {
                    WaitingCleanup {
                        cage_clear: Vec<(BlockPos, BlockState)>,
                        empty_now: bool,
                        cancelled_cd: bool,
                    },
                    EliminateActive,
                    None,
                }
                let cleanup = {
                    let mut guard = self.state.lock();
                    let st = &mut *guard;
                    if st.player_match.get(&member_uuid) != Some(&plan.match_id) {
                        TransferFailAction::None
                    } else if let Some(m) = st.matches.get_mut(&plan.match_id) {
                        if m.phase.is_waiting_or_countdown() {
                            st.player_match.remove(&member_uuid);
                            st.pending_respawn.remove(&member_uuid);
                            let mut cage_clear = Vec::new();
                            if let Some(idx) =
                                m.participants.iter().position(|p| p.uuid == member_uuid)
                            {
                                let removed = m.participants.remove(idx);
                                if let Some(sp) = m.template.spawns.get(removed.spawn_slot) {
                                    cage_clear = clear_cage_batch(sp);
                                }
                            }
                            let remaining = m.participants.len();
                            let mut cancelled_cd = false;
                            if matches!(m.phase, MatchPhase::Countdown { .. })
                                && remaining < cfg.min_players
                            {
                                m.phase = MatchPhase::Waiting;
                                cancelled_cd = true;
                            }
                            TransferFailAction::WaitingCleanup {
                                cage_clear,
                                empty_now: remaining == 0,
                                cancelled_cd,
                            }
                        } else if m.phase.is_active()
                            && m.participant(member_uuid).is_some_and(|p| p.alive)
                        {
                            TransferFailAction::EliminateActive
                        } else {
                            st.player_match.remove(&member_uuid);
                            st.pending_respawn.remove(&member_uuid);
                            TransferFailAction::None
                        }
                    } else {
                        st.player_match.remove(&member_uuid);
                        st.pending_respawn.remove(&member_uuid);
                        TransferFailAction::None
                    }
                };
                match cleanup {
                    TransferFailAction::WaitingCleanup {
                        cage_clear,
                        empty_now,
                        cancelled_cd,
                    } => {
                        if !cage_clear.is_empty() {
                            server.set_blocks_batch(&plan.world_name, &cage_clear);
                        }
                        if cancelled_cd {
                            countdown_aborted_by_transfer_failure = true;
                        }
                        if empty_now {
                            match_emptied = true;
                        }
                    }
                    TransferFailAction::EliminateActive => {
                        self.eliminate_player_internal(
                            server,
                            member_uuid,
                            None,
                            DamageCause::Custom,
                            false,
                            false,
                            true,
                        );
                        let mut st = self.state.lock();
                        if st.player_match.get(&member_uuid) == Some(&plan.match_id) {
                            st.player_match.remove(&member_uuid);
                            st.pending_respawn.remove(&member_uuid);
                        }
                    }
                    TransferFailAction::None => {}
                }
                if detached_spectators.contains(&member_uuid) {
                    self.return_player_to_lobby(server, member_uuid);
                }
            } else {
                let post_phase = {
                    let st = self.state.lock();
                    if st.player_match.get(&member_uuid) != Some(&plan.match_id) {
                        PostTransferPhase::EndedOrRemoved
                    } else if let Some(m) = st.matches.get(&plan.match_id) {
                        if m.phase.is_waiting_or_countdown() {
                            PostTransferPhase::StillWaiting
                        } else if m.phase.is_active()
                            && m.participant(member_uuid).is_some_and(|p| p.alive)
                        {
                            let kit = m
                                .participant(member_uuid)
                                .map_or(SkywarsKit::Default, |p| p.kit);
                            let cage_clear = m
                                .template
                                .spawns
                                .get(pl.spawn_slot)
                                .map(clear_cage_batch)
                                .unwrap_or_default();
                            PostTransferPhase::BecameActive { kit, cage_clear }
                        } else {
                            PostTransferPhase::EndedOrRemoved
                        }
                    } else {
                        PostTransferPhase::EndedOrRemoved
                    }
                };
                match post_phase {
                    PostTransferPhase::StillWaiting => {
                        transferred_members.push((member_uuid, pl.username.clone()));
                    }
                    PostTransferPhase::BecameActive { kit, cage_clear } => {
                        // A concurrent `/sw forcestart` launched while this player was mid-transfer:
                        // ensure their cage is shattered and they are in Survival with their kit.
                        if !started_in_active {
                            server.anticheat_movement_exempt_ticks(member_uuid, 40);
                            if !cage_clear.is_empty() {
                                server.set_blocks_batch(&plan.world_name, &cage_clear);
                            }
                            self.clear_open_guis_for_player(server, member_uuid);
                            server.close_window(member_uuid, 0);
                            server.set_hunger_drain(member_uuid, true);
                            let _ = server.set_gamemode(member_uuid, GameMode::Survival);
                            equip_kit(server, member_uuid, kit);
                        }
                        transferred_members.push((member_uuid, pl.username.clone()));
                    }
                    PostTransferPhase::EndedOrRemoved => {
                        {
                            let mut st = self.state.lock();
                            if st.player_match.get(&member_uuid) == Some(&plan.match_id) {
                                st.player_match.remove(&member_uuid);
                                st.pending_respawn.remove(&member_uuid);
                            }
                        }
                        self.return_player_to_lobby(server, member_uuid);
                    }
                }
            }
        }

        join_flight_guard.release();

        if self.finalize_match_if_empty_waiting(server, plan.match_id) || match_emptied {
            return false;
        }

        if transferred_members.is_empty() {
            self.refresh_match_scoreboards(server, plan.match_id);
            return false;
        }

        let post_snapshot = {
            let st = self.state.lock();
            st.matches.get(&plan.match_id).map(|m| {
                (
                    m.participants.len(),
                    m.all_viewers(),
                    matches!(m.phase, MatchPhase::Countdown { .. }),
                )
            })
        };

        if let Some((live_total, viewers_after, still_in_countdown)) = post_snapshot {
            for (_, member_name) in &transferred_members {
                let join_msg = i18n::info_joined_arena(
                    lang,
                    member_name,
                    live_total,
                    plan.max_players,
                );
                for &viewer in &viewers_after {
                    let _ = server.send_message(viewer, join_msg.clone());
                }
            }

            if still_in_countdown {
                if let Some(secs) = plan.countdown_started_secs {
                    let notice = i18n::msg(
                        lang,
                        format!("§a人数已就绪！对局将在 §e{secs} §a秒后开始。"),
                        format!("§aGame starting in §e{secs} §aseconds!"),
                    );
                    for &viewer in &viewers_after {
                        let _ = server.send_message(viewer, notice.clone());
                    }
                } else if let Some(secs) = plan.fast_shortened_secs {
                    let notice = i18n::msg(
                        lang,
                        format!("§e人数充足！倒计时已加速至 §c{secs} §e秒！"),
                        format!("§eArena filling fast! Countdown shortened to §c{secs} §eseconds!"),
                    );
                    for &viewer in &viewers_after {
                        let _ = server.send_message(viewer, notice.clone());
                    }
                }
            } else if plan.was_already_countdown && countdown_aborted_by_transfer_failure {
                let cancel_msg = i18n::msg(
                    lang,
                    "§c人数不足，倒计时已取消，继续等待玩家加入。",
                    "§cNot enough players! Countdown cancelled.",
                );
                for &viewer in &viewers_after {
                    let _ = server.send_message(viewer, cancel_msg.clone());
                }
            }
        }

        self.refresh_match_scoreboards(server, plan.match_id);
        transferred_members.iter().any(|(u, _)| *u == uuid)
    }

    /// Launches a Waiting/Countdown arena immediately (`GO!`): shatters all 12 glass cages,
    /// sets Survival mode, grants 60-tick cage-drop fall immunity + 40-tick anticheat movement
    /// exemption, equips kits, fills all 36 island chests + 6 mid chests, and starts ReplayApi.
    fn launch_match_go(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let lang = server.language();

        struct GoPlan {
            world_name: String,
            mode: SkywarsMode,
            template: crate::config::SkywarsArenaTemplate,
            salt: u64,
            participants: Vec<(Uuid, String, SkywarsKit)>,
            viewers: Vec<Uuid>,
        }

        let plan = {
            let mut st = self.state.lock();
            let now_tick = st.tick;
            let Some(m) = st.matches.get_mut(&match_id) else {
                return;
            };
            if !m.phase.is_waiting_or_countdown() {
                return;
            }
            m.phase = MatchPhase::Active {
                elapsed_ticks: 0,
                refill_1_done: false,
                refill_2_done: false,
                doom_started: false,
            };
            let salt = m.rng.next_u64();
            let mut participants = Vec::with_capacity(m.participants.len());
            for p in &mut m.participants {
                p.alive = true;
                p.fall_immune_until_tick = now_tick + CAGE_DROP_FALL_IMMUNITY_TICKS;
                p.kit = self.storage.selected_kit(p.uuid);
                participants.push((p.uuid, p.username.clone(), p.kit));
            }
            GoPlan {
                world_name: m.world_name.clone(),
                mode: m.mode,
                template: m.template.clone(),
                salt,
                participants,
                viewers: m.all_viewers(),
            }
        };

        // 1. Grant 40-tick anticheat movement exemption BEFORE shattering cages so immediate
        //    cage-drop movement packets cannot trip anti-cheat checks.
        for &(uuid, _, _) in &plan.participants {
            server.anticheat_movement_exempt_ticks(uuid, 40);
        }

        // 2. Atomically clear ALL 12 glass cages to AIR!
        let clear_batch = clear_all_cages_batch(&plan.template);
        server.set_blocks_batch(&plan.world_name, &clear_batch);

        // 3. Clear any stale world chests and fill all 36 island chests + 6 mid chests!
        server.clear_world_containers(&plan.world_name);
        fill_arena_chests(
            server,
            &plan.world_name,
            &plan.template,
            plan.mode,
            RefillStage::Initial,
            match_id,
            plan.salt,
        );

        // 4. Equip kits and switch participants to Survival mode, re-verifying under lock that
        //    each participant is still alive in this active match and physically inside the arena
        //    world so a departed player never receives Survival mode or SkyWars items in lobby!
        for &(uuid, _, kit) in &plan.participants {
            let still_active_alive = {
                let st = self.state.lock();
                st.player_match.get(&uuid) == Some(&match_id)
                    && st.matches.get(&match_id).is_some_and(|m| {
                        m.phase.is_active() && m.participant(uuid).is_some_and(|p| p.alive)
                    })
            };
            if !still_active_alive
                || server.player_world(uuid).as_deref() != Some(plan.world_name.as_str())
            {
                continue;
            }
            self.clear_open_guis_for_player(server, uuid);
            server.close_window(uuid, 0);
            server.set_health(uuid, 20.0, 20);
            server.set_food_saturation(uuid, 20.0);
            server.set_hunger_drain(uuid, true);
            server.set_fire_ticks(uuid, 0);
            server.clear_potion_effects(uuid);
            server.set_experience(uuid, 0.0, 0, 0);
            server.set_player_flight(uuid, false, false);
            server.set_invisible(uuid, false);
            let _ = server.set_gamemode(uuid, GameMode::Survival);
            equip_kit(server, uuid, kit);
        }

        // 5. Start ReplayApi recording ONLY if the match is still Active and not already finalized!
        if let Some(replay) = self.replay_api() {
            let should_start_replay = {
                let mut st = self.state.lock();
                st.matches.get_mut(&match_id).is_some_and(|m| {
                    if m.phase.is_active() && !m.replay_finalized {
                        m.replay_started = true;
                        true
                    } else {
                        false
                    }
                })
            };
            if should_start_replay {
                let seeds: Vec<ReplayParticipantSeed> = plan
                    .participants
                    .iter()
                    .map(|(uuid, username, _)| {
                        let (skin_value, skin_signature) = match server.get_player_skin(*uuid) {
                            Some((val, sig)) => (Some(val), sig),
                            None => (None, None),
                        };
                        ReplayParticipantSeed {
                            uuid: *uuid,
                            username: username.clone(),
                            team: None,
                            skin_value,
                            skin_signature,
                        }
                    })
                    .collect();
                let _ = replay.start_recording(
                    ReplayMatchKind::SkyWars,
                    plan.mode.key(),
                    &plan.world_name,
                    &plan.template.template_dir,
                    &plan.template.display_name,
                    seeds,
                );
            }
        }

        // 6. Broadcast GO! title, chat, and sound!
        let still_active = {
            let st = self.state.lock();
            st.matches
                .get(&match_id)
                .is_some_and(|m| m.phase.is_active())
        };
        if still_active {
            let go_chat = i18n::msg(
                lang,
                format!(
                    "§a§l玻璃笼已碎裂，空岛战争开始！§7地图：§f{} §8| §7模式：§e{}",
                    plan.template.display_name,
                    plan.mode.display_name(lang)
                ),
                format!(
                    "§a§lCages opened! SkyWars has begun! §7Map: §f{} §8| §7Mode: §e{}",
                    plan.template.display_name,
                    plan.mode.display_name(lang)
                ),
            );
            for &v in &plan.viewers {
                if server.player_world(v).as_deref() != Some(plan.world_name.as_str()) {
                    continue;
                }
                let loc = server
                    .get_player(v)
                    .map(|p| p.location)
                    .unwrap_or_else(|| plan.template.spectator_spawn.to_location());
                let _ = server.send_title(
                    v,
                    Some(ChatComponent::from_legacy_str(lang.tr("§a§l开始！", "§a§lGO!"))),
                    Some(ChatComponent::from_legacy_str(lang.tr(
                        "§e搜刮宝箱，成为最后的幸存者！",
                        "§eLoot chests and be the last player standing!",
                    ))),
                    0,
                    30,
                    10,
                );
                let _ = server.send_message(v, go_chat.clone());
                server.play_sound(v, "note.pling", loc, 1.0, 2.0);
            }
        }

        self.refresh_match_scoreboards(server, match_id);
    }

    // ---- 20 Hz Tick Engine ----

    /// Advances all active SkyWars matches by 1 tick (20 Hz).
    pub fn tick(&self, server: &dyn ServerHandle) {
        let cfg = self.config.read().clone();
        let lang = server.language();

        let mut countdown_notices: Vec<(String, Vec<Uuid>, u32)> = Vec::new();
        let mut matches_to_go: Vec<MatchId> = Vec::new();
        let mut refill_actions: Vec<(MatchId, RefillStage)> = Vec::new();
        let mut doom_start_notices: Vec<(String, Vec<Uuid>)> = Vec::new();
        let mut doom_damage_targets: Vec<(Uuid, String)> = Vec::new();
        let mut draw_matches: Vec<MatchId> = Vec::new();
        let mut matches_to_finalize: Vec<MatchId> = Vec::new();
        let mut scoreboards_to_refresh: Vec<MatchId> = Vec::new();
        let mut pearl_impacts: Vec<PearlImpact> = Vec::new();
        let mut tnt_detonations: Vec<TntDetonation> = Vec::new();

        {
            let mut st = self.state.lock();
            st.tick = st.tick.saturating_add(1);
            let tick = st.tick;

            let match_ids: Vec<MatchId> = st.matches.keys().copied().collect();
            for mid in match_ids {
                let Some(m) = st.matches.get_mut(&mid) else {
                    continue;
                };

                match m.phase.clone() {
                    MatchPhase::Waiting => {
                        if tick.is_multiple_of(20) {
                            scoreboards_to_refresh.push(mid);
                        }
                    }
                    MatchPhase::Countdown { ticks_remaining } => {
                        let next = ticks_remaining.saturating_sub(1);
                        if next == 0 {
                            if m.joining_in_flight > 0 {
                                // Defer GO! launch until all in-flight join transfers finish.
                                m.phase = MatchPhase::Countdown { ticks_remaining: 1 };
                            } else {
                                matches_to_go.push(mid);
                            }
                        } else {
                            m.phase = MatchPhase::Countdown {
                                ticks_remaining: next,
                            };
                            if next.is_multiple_of(20) {
                                let secs = next / 20;
                                if secs <= 5 || secs == 10 {
                                    countdown_notices.push((
                                        m.world_name.clone(),
                                        m.all_viewers(),
                                        secs,
                                    ));
                                }
                                scoreboards_to_refresh.push(mid);
                            }
                        }
                    }
                    MatchPhase::Active {
                        elapsed_ticks,
                        mut refill_1_done,
                        mut refill_2_done,
                        mut doom_started,
                    } => {
                        let next_elapsed = elapsed_ticks.saturating_add(1);

                        // Refill 1 (`180s`)
                        if !refill_1_done && next_elapsed >= cfg.refill_1_ticks() {
                            refill_1_done = true;
                            refill_actions.push((mid, RefillStage::Refill1));
                        }

                        // Refill 2 (`300s`)
                        if !refill_2_done && next_elapsed >= cfg.refill_2_ticks() {
                            refill_2_done = true;
                            refill_actions.push((mid, RefillStage::Refill2));
                        }

                        // Doom sudden death (`420s`)
                        if !doom_started && next_elapsed >= cfg.doom_ticks() {
                            doom_started = true;
                            doom_start_notices.push((m.world_name.clone(), m.all_viewers()));
                        }

                        // Doom shrink damage outside r > 18 from (0.5, 0.5) every 40 ticks
                        if doom_started
                            && (next_elapsed - cfg.doom_ticks())
                                .is_multiple_of(DOOM_DAMAGE_INTERVAL_TICKS)
                        {
                            for p in &m.participants {
                                if !p.alive {
                                    continue;
                                }
                                if let Some(snap) = server
                                    .get_player(p.uuid)
                                    .filter(|s| s.world == m.world_name)
                                {
                                    let dx = snap.location.x - 0.5;
                                    let dz = snap.location.z - 0.5;
                                    if dx * dx + dz * dz > DOOM_SAFE_RADIUS * DOOM_SAFE_RADIUS {
                                        doom_damage_targets.push((p.uuid, m.world_name.clone()));
                                    }
                                }
                            }
                        }

                        // 20 Hz Ender Pearl physics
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
                                mid,
                                &m.world_name,
                                &m.template.bounds,
                                &mut m.active_pearls,
                                &alive_locs,
                                server,
                            );
                            pearl_impacts.append(&mut impacts);
                        }

                        // 20 Hz Primed TNT physics
                        if !m.active_tnts.is_empty() {
                            let mut dets =
                                tick_match_tnts(mid, &m.world_name, &mut m.active_tnts, server);
                            tnt_detonations.append(&mut dets);
                        }

                        m.phase = MatchPhase::Active {
                            elapsed_ticks: next_elapsed,
                            refill_1_done,
                            refill_2_done,
                            doom_started,
                        };

                        if next_elapsed >= cfg.max_match_ticks() {
                            draw_matches.push(mid);
                        } else if next_elapsed.is_multiple_of(20) {
                            scoreboards_to_refresh.push(mid);
                        }
                    }
                    MatchPhase::Ending {
                        ticks_remaining,
                        winner,
                    } => {
                        let next = ticks_remaining.saturating_sub(1);
                        if next == 0 {
                            matches_to_finalize.push(mid);
                        } else {
                            m.phase = MatchPhase::Ending {
                                ticks_remaining: next,
                                winner,
                            };
                        }
                    }
                }
            }

            if tick.is_multiple_of(100) {
                let reaped = st.pool.reap_idle(
                    server,
                    cfg.warm_instances_per_map,
                    cfg.idle_reap_ticks(),
                    tick,
                );
                if !reaped.is_empty() {
                    tracing::debug!(?reaped, "reaped idle skywars arena instances");
                }
            }
        }

        // Execute deferred notifications and state transitions outside lock.
        for (world_name, viewers, secs) in countdown_notices {
            let color = match secs {
                1 => "§c§l",
                2 | 3 => "§e§l",
                _ => "§a§l",
            };
            for v in viewers {
                if server.player_world(v).as_deref() != Some(world_name.as_str()) {
                    continue;
                }
                let loc = server
                    .get_player(v)
                    .map(|p| p.location)
                    .unwrap_or_else(|| Location::new(0.5, 76.0, 0.5, 0.0, 0.0, true));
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

        for mid in matches_to_go {
            self.launch_match_go(server, mid);
        }

        for (mid, stage) in refill_actions {
            self.execute_chest_refill(server, mid, stage);
        }

        for (world_name, viewers) in doom_start_notices {
            if let Some(replay) = self.replay_api() {
                replay.record_custom_event(&world_name, "doom", None, None, "sudden_death_start");
            }
            let chat = i18n::msg(
                lang,
                "§4§l末日降临！§c中心岛半径 18 格以外区域开始持续扣血，快向中心聚集！",
                "§4§lSUDDEN DEATH! §cArea outside 18 blocks from Mid now deals damage — head to Mid!",
            );
            for v in viewers {
                if server.player_world(v).as_deref() != Some(world_name.as_str()) {
                    continue;
                }
                let loc = server
                    .get_player(v)
                    .map(|p| p.location)
                    .unwrap_or_else(|| Location::new(0.5, 76.0, 0.5, 0.0, 0.0, true));
                let _ = server.send_title(
                    v,
                    Some(ChatComponent::from_legacy_str(
                        lang.tr("§4§l末日降临！", "§4§lDOOM!"),
                    )),
                    Some(ChatComponent::from_legacy_str(lang.tr(
                        "§c请立即前往中心岛！",
                        "§cMove toward Mid immediately!",
                    ))),
                    5,
                    45,
                    10,
                );
                let _ = server.send_message(v, chat.clone());
                server.play_sound(v, "mob.enderdragon.growl", loc, 1.0, 0.9);
            }
        }

        for (victim_uuid, _world_name) in doom_damage_targets {
            let _ = server.send_action_bar(
                victim_uuid,
                ChatComponent::from_legacy_str(lang.tr(
                    "§4§l末日缩圈伤害！§c快返回中心岛（距离 ≤ 18 格）！",
                    "§4§lDOOM DAMAGE! §cReturn to Mid (within 18 blocks)!",
                )),
            );
            server.damage_player(victim_uuid, DOOM_DAMAGE_AMOUNT, None, DamageCause::Custom);
            if server
                .get_player(victim_uuid)
                .is_some_and(|p| p.health <= 0.0)
            {
                self.eliminate_player(server, victim_uuid, None, DamageCause::Custom, false, true);
            }
        }

        for impact in pearl_impacts {
            self.apply_pearl_impact(server, impact);
        }

        for det in tnt_detonations {
            self.apply_tnt_detonation(server, det);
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
    }

    fn execute_chest_refill(&self, server: &dyn ServerHandle, match_id: MatchId, stage: RefillStage) {
        let lang = server.language();
        let snapshot = {
            let mut st = self.state.lock();
            let Some(m) = st.matches.get_mut(&match_id) else {
                return;
            };
            if !m.phase.is_active() {
                return;
            }
            let salt = m.rng.next_u64();
            (
                m.world_name.clone(),
                m.template.clone(),
                m.mode,
                salt,
                m.all_viewers(),
            )
        };
        let (world_name, template, mode, salt, viewers) = snapshot;

        fill_arena_chests(server, &world_name, &template, mode, stage, match_id, salt);

        let (title_text, sub_text, chat_msg, event_kind) = match stage {
            RefillStage::Refill1 => (
                lang.tr("§6§l宝箱已刷新！", "§6§lCHESTS REFILLED!"),
                lang.tr("§e所有完好宝箱已补充高阶物资", "§eAll intact chests have been refilled"),
                i18n::msg(
                    lang,
                    "§6§l第一次宝箱刷新完成！§e完好宝箱已补充升级战利品！",
                    "§6§lRefill #1 complete! §eAll intact chests have been upgraded!",
                ),
                "refill_1",
            ),
            RefillStage::Refill2 => (
                lang.tr("§c§l终极宝箱刷新！", "§c§lMEGA REFILL!"),
                lang.tr(
                    "§e全部完好宝箱已升级为中心岛级物资！",
                    "§eAll intact chests upgraded to Mid-tier loot!",
                ),
                i18n::msg(
                    lang,
                    "§c§l第二次宝箱刷新完成！§e所有完好宝箱均已升级为中心岛级战利品！",
                    "§c§lRefill #2 complete! §eAll intact chests now contain Mid-tier loot!",
                ),
                "refill_2",
            ),
            RefillStage::Initial => return,
        };

        if let Some(replay) = self.replay_api() {
            replay.record_custom_event(&world_name, event_kind, None, None, mode.key());
        }

        for v in viewers {
            if server.player_world(v).as_deref() != Some(world_name.as_str()) {
                continue;
            }
            let loc = server
                .get_player(v)
                .map(|p| p.location)
                .unwrap_or_else(|| template.spectator_spawn.to_location());
            let _ = server.send_title(
                v,
                Some(ChatComponent::from_legacy_str(title_text)),
                Some(ChatComponent::from_legacy_str(sub_text)),
                5,
                40,
                10,
            );
            let _ = server.send_message(v, chat_msg.clone());
            server.play_sound(v, "random.chestopen", loc, 1.0, 1.1);
        }
    }

    pub(crate) fn apply_pearl_impact(&self, server: &dyn ServerHandle, impact: PearlImpact) {
        let still_alive = {
            let st = self.state.lock();
            st.player_match
                .get(&impact.owner)
                .and_then(|mid| st.matches.get(mid))
                .is_some_and(|m| {
                    m.id == impact.match_id
                        && m.phase.is_active()
                        && m.world_name == impact.world
                        && m.participant(impact.owner).is_some_and(|p| p.alive)
                })
        };
        if !still_alive
            || server.player_world(impact.owner).as_deref() != Some(impact.world.as_str())
        {
            return;
        }

        let unlock_cfg = self.config.read().perk_unlock_games.clone();
        let enabled_perks = self.storage.effective_enabled_perks(impact.owner, &unlock_cfg);
        let damage = pearl_landing_damage_for(&enabled_perks);

        if server.player_world(impact.owner).as_deref() != Some(impact.world.as_str()) {
            return;
        }
        server.anticheat_exempt_ticks(impact.owner, 30);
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

        if damage > 0.0
            && server.player_world(impact.owner).as_deref() == Some(impact.world.as_str())
        {
            server.damage_player(impact.owner, damage, None, DamageCause::Custom);
            if server
                .get_player(impact.owner)
                .is_some_and(|p| p.health <= 0.0)
            {
                self.eliminate_player(
                    server,
                    impact.owner,
                    None,
                    DamageCause::Custom,
                    false,
                    true,
                );
            }
        }
    }

    pub(crate) fn apply_tnt_detonation(&self, server: &dyn ServerHandle, det: TntDetonation) {
        let (mid, template, alive_players) = {
            let st = self.state.lock();
            let Some(&mid) = st.world_match.get(&det.world) else {
                return;
            };
            if mid != det.match_id {
                return;
            }
            let Some(m) = st.matches.get(&mid) else {
                return;
            };
            if !m.phase.is_active() {
                return;
            }
            (mid, m.template.clone(), m.alive_uuids())
        };

        let cx = det.pos.x.floor() as i32;
        let cy = det.pos.y.floor() as i32;
        let cz = det.pos.z.floor() as i32;
        let mut destroyed: Vec<(BlockPos, BlockState)> = Vec::new();
        let mut spilled_items: Vec<(Location, ItemStack)> = Vec::new();

        for dx in -2..=2 {
            for dy in -2..=2 {
                for dz in -2..=2 {
                    if dx * dx + dy * dy + dz * dz > 6 {
                        continue;
                    }
                    let pos = BlockPos::new(cx + dx, cy + dy, cz + dz);
                    if !template.can_build_at(pos) {
                        continue;
                    }
                    let state = server.get_block_in(&det.world, pos);
                    let id = state.block_id();
                    if state.is_air()
                        || matches!(
                            id,
                            7 | BLOCK_OBSIDIAN | BLOCK_ENCHANTING_TABLE | BLOCK_ANVIL | 166
                        )
                    {
                        continue;
                    }
                    if id == BLOCK_CHEST {
                        let drop_loc = Location::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y) + 0.5,
                            f64::from(pos.z) + 0.5,
                            0.0,
                            0.0,
                            false,
                        );
                        for item in server
                            .take_world_chest_contents(&det.world, pos)
                            .into_iter()
                            .flatten()
                        {
                            if !item.is_empty() {
                                spilled_items.push((drop_loc, item));
                            }
                        }
                    }
                    destroyed.push((pos, state));
                }
            }
        }

        if !destroyed.is_empty() {
            let still_active_match = {
                let mut st = self.state.lock();
                if st.world_match.get(&det.world) == Some(&mid) {
                    if let Some(m) = st.matches.get_mut(&mid) {
                        if m.phase.is_active() {
                            for &(pos, orig) in &destroyed {
                                m.record_modified_block(pos, orig);
                            }
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if !still_active_match {
                return;
            }
            let air_batch: Vec<(BlockPos, BlockState)> =
                destroyed.iter().map(|&(p, _)| (p, BlockState::AIR)).collect();
            server.set_blocks_batch(&det.world, &air_batch);
            if let Some(replay) = self.replay_api() {
                for &(pos, orig) in &destroyed {
                    replay.record_block_change(&det.world, pos, orig, BlockState::AIR);
                }
            }
            for (loc, item) in spilled_items {
                server.spawn_dropped_item(&det.world, loc, item);
            }
        }

        let mut impulses = Vec::new();
        let mut damaged_players = Vec::new();
        for pid in alive_players {
            let Some(snap) = server.get_player(pid).filter(|p| p.world == det.world) else {
                continue;
            };
            let dx = snap.location.x - det.pos.x;
            let dy = (snap.location.y + 0.9) - det.pos.y;
            let dz = snap.location.z - det.pos.z;
            let dist = (dx * dx + dy * dy + dz * dz).sqrt();
            if dist <= 5.0 {
                let exposure = (1.0 - dist / 5.0).clamp(0.15, 1.0);
                let inv_d = if dist > 1e-4 { 1.0 / dist } else { 0.0 };
                impulses.push((
                    pid,
                    dx * inv_d * exposure * 1.1,
                    (0.45 + dy * inv_d * 0.4) * exposure,
                    dz * inv_d * exposure * 1.1,
                    15u32,
                ));
                let dmg = (exposure as f32) * 10.0;
                damaged_players.push((pid, dmg));
            }
        }

        let affected_positions: Vec<BlockPos> = destroyed.iter().map(|&(p, _)| p).collect();
        server.spawn_explosion_detailed(
            &det.world,
            det.pos,
            3.0,
            &affected_positions,
            &impulses,
        );

        for (pid, dmg) in damaged_players {
            let attacker = if pid == det.owner { None } else { Some(det.owner) };
            server.damage_player(pid, dmg, attacker, DamageCause::Explosion);
            if server.get_player(pid).is_some_and(|p| p.health <= 0.0) {
                self.eliminate_player(server, pid, attacker, DamageCause::Explosion, false, true);
            }
        }
    }

    fn notify_newly_unlocked_perks(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        newly_unlocked: &[SkywarsPerk],
    ) {
        if newly_unlocked.is_empty() || server.get_player(uuid).is_none() {
            return;
        }
        let lang = server.language();
        let games_played = self.storage.games_played(uuid);
        for &perk in newly_unlocked {
            let _ = server.send_message(uuid, i18n::info_perk_unlocked(lang, perk, games_played));
        }
        if let Some(snap) = server.get_player(uuid) {
            server.play_sound(uuid, "random.levelup", snap.location, 0.9, 1.2);
        }
    }

    // ---- Elimination, Kill Attribution, Perks & Victory ----

    /// Eliminates an alive participant, resolves 12-second kill attribution, triggers killer perks,
    /// records stats & ReplayApi events, enters soft spectator mode, and checks victory!
    pub fn eliminate_player(
        &self,
        server: &dyn ServerHandle,
        victim_uuid: Uuid,
        explicit_killer: Option<Uuid>,
        cause: DamageCause,
        from_death_event: bool,
        enter_spectator: bool,
    ) {
        self.eliminate_player_internal(
            server,
            victim_uuid,
            explicit_killer,
            cause,
            from_death_event,
            enter_spectator,
            !enter_spectator,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn eliminate_player_internal(
        &self,
        server: &dyn ServerHandle,
        victim_uuid: Uuid,
        explicit_killer: Option<Uuid>,
        cause: DamageCause,
        from_death_event: bool,
        enter_spectator: bool,
        voluntary_leave: bool,
    ) {
        let lang = server.language();
        let (ending_ticks, unlock_cfg) = {
            let cfg = self.config.read();
            (cfg.ending_ticks(), cfg.perk_unlock_games.clone())
        };

        struct ElimOutcome {
            match_id: MatchId,
            world_name: String,
            mode: SkywarsMode,
            map_name: String,
            spectator_spawn: Location,
            victim_name: String,
            killer: Option<(Uuid, String)>,
            count_victim_game: bool,
            count_winner_game: bool,
            remaining_alive: Vec<Uuid>,
            viewers: Vec<Uuid>,
            winner: Option<(Uuid, String)>,
            top_killers: Vec<(String, u32)>,
            replay_started: bool,
        }

        let outcome = {
            let mut st = self.state.lock();
            let now_tick = st.tick;
            let Some(&mid) = st.player_match.get(&victim_uuid) else {
                return;
            };
            let Some(m) = st.matches.get_mut(&mid) else {
                return;
            };
            let MatchPhase::Active { elapsed_ticks, .. } = m.phase else {
                return;
            };
            let Some(v_idx) = m.participants.iter().position(|p| p.uuid == victim_uuid) else {
                return;
            };
            if !m.participants[v_idx].alive {
                return;
            }

            let alive_before = m.alive_count();
            let victim_name = m.participants[v_idx].username.clone();
            let resolved_killer_uuid = explicit_killer
                .filter(|&k| k != victim_uuid && m.participant(k).is_some())
                .or_else(|| m.resolve_recent_attacker(victim_uuid, now_tick));

            m.participants[v_idx].alive = false;
            m.participants[v_idx].placement = alive_before;

            let killer = if let Some(k_uuid) = resolved_killer_uuid {
                if let Some(kp) = m.participant_mut(k_uuid) {
                    kp.kills = kp.kills.saturating_add(1);
                    Some((kp.uuid, kp.username.clone()))
                } else {
                    None
                }
            } else {
                None
            };

            // Anti-farm guard: voluntary early abandon (< 10s active with no enemy kill credit)
            // still records deaths/losses, but does NOT increment `games_played`.
            let is_early_abandon = voluntary_leave
                && killer.is_none()
                && elapsed_ticks < EARLY_ABANDON_MIN_ACTIVE_TICKS;
            let count_victim_game = if !m.participants[v_idx].counted_game_played && !is_early_abandon
            {
                m.participants[v_idx].counted_game_played = true;
                true
            } else {
                false
            };

            despawn_pearls(&m.world_name, &mut m.active_pearls, Some(victim_uuid), server);

            let remaining_alive = m.alive_uuids();
            let spec_spawn = m.template.spectator_spawn.to_location();
            let world_name = m.world_name.clone();

            let mut winner = None;
            let mut count_winner_game = false;
            let mut top_killers = Vec::new();
            let mut replay_started = false;

            if remaining_alive.len() <= 1 {
                winner = remaining_alive.first().and_then(|&w_uuid| {
                    m.participant(w_uuid)
                        .map(|p| (p.uuid, p.username.clone()))
                });
                if let Some((w_uuid, _)) = winner {
                    if let Some(wp) = m.participant_mut(w_uuid) {
                        wp.placement = 1;
                        if !wp.counted_game_played {
                            wp.counted_game_played = true;
                            count_winner_game = true;
                        }
                    }
                }
                m.phase = MatchPhase::Ending {
                    ticks_remaining: ending_ticks,
                    winner: winner.clone(),
                };
                replay_started = m.replay_started;
                m.replay_finalized = true;
                despawn_pearls(&m.world_name, &mut m.active_pearls, None, server);
                despawn_tnts(&m.world_name, &mut m.active_tnts, server);
                top_killers = m
                    .participants
                    .iter()
                    .filter(|p| p.kills > 0)
                    .map(|p| (p.username.clone(), p.kills))
                    .collect();
                top_killers.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            }

            if from_death_event && enter_spectator {
                st.pending_respawn.insert(
                    victim_uuid,
                    PendingRespawnTarget::MatchSpectator {
                        world: world_name.clone(),
                        location: spec_spawn,
                    },
                );
            }

            let m = st.matches.get(&mid).expect("match exists");
            ElimOutcome {
                match_id: mid,
                world_name,
                mode: m.mode,
                map_name: m.template.display_name.clone(),
                spectator_spawn: spec_spawn,
                victim_name,
                killer,
                count_victim_game,
                count_winner_game,
                remaining_alive,
                viewers: m.all_viewers(),
                winner,
                top_killers,
                replay_started,
            }
        };

        // 1. Persist stats, apply killer perks (`Bulldozer`, `Juggernaut`, `Nourishment`),
        //    and grant +35 combat XP to an alive killer.
        let victim_unlocked = self.storage.record_elimination(
            (victim_uuid, &outcome.victim_name),
            outcome.killer.as_ref().map(|(u, n)| (*u, n.as_str())),
            outcome.count_victim_game,
            &unlock_cfg,
        );
        if let Some((k_uuid, _)) = &outcome.killer {
            if outcome.remaining_alive.contains(k_uuid) {
                let enabled = self.storage.effective_enabled_perks(*k_uuid, &unlock_cfg);
                apply_kill_perks(server, *k_uuid, &enabled);
                server.add_experience(*k_uuid, 35);
            }
        }

        // 2. Broadcast kill feed & record ReplayApi custom event.
        let feed = i18n::format_kill_feed(
            lang,
            &outcome.victim_name,
            outcome.killer.as_ref().map(|(_, n)| n.as_str()),
            cause,
        );
        for &v in &outcome.viewers {
            if server.player_world(v).as_deref() != Some(outcome.world_name.as_str()) {
                continue;
            }
            let _ = server.send_message(v, feed.clone());
        }
        if let Some(replay) = self.replay_api() {
            replay.record_custom_event(
                &outcome.world_name,
                "kill",
                outcome.killer.as_ref().map(|(u, _)| *u),
                Some(victim_uuid),
                &format!("{cause:?}"),
            );
        }

        // 3. Transition victim to soft spectator immediately if eliminated inside the arena
        //    outside `PlayerDeathEvent` (e.g. void fall / doom / pearl / TNT elimination).
        //    Never equip spectator tools, hide pairs, teleport, or flash spectator title on
        //    unmanaged world-change, `/sw leave`, or disconnect (`enter_spectator == false`).
        if !from_death_event
            && enter_spectator
            && server.get_player(victim_uuid).is_some()
            && server.player_world(victim_uuid).as_deref() == Some(outcome.world_name.as_str())
        {
            self.clear_open_guis_for_player(server, victim_uuid);
            server.close_window(victim_uuid, 0);
            server.set_health(victim_uuid, 20.0, 20);
            server.set_food_saturation(victim_uuid, 20.0);
            server.set_hunger_drain(victim_uuid, false);
            server.set_fire_ticks(victim_uuid, 0);
            server.clear_potion_effects(victim_uuid);
            server.set_experience(victim_uuid, 0.0, 0, 0);
            equip_spectator_tools(server, victim_uuid);
            self.unhide_spectators_for_viewer(server, victim_uuid);
            self.hide_spectator_from_fighters(server, victim_uuid, &outcome.remaining_alive);
            server.anticheat_exempt_ticks(victim_uuid, 30);
            let _ = server.teleport_player(victim_uuid, outcome.spectator_spawn);
            let _ = server.send_title(
                victim_uuid,
                Some(ChatComponent::from_legacy_str(
                    lang.tr("§c§l你被淘汰了！", "§c§lYOU DIED!"),
                )),
                Some(ChatComponent::from_legacy_str(lang.tr(
                    "§7已进入观战模式，右键纸张可再来一局",
                    "§7Now spectating — right-click Paper to Play Again",
                ))),
                5,
                45,
                10,
            );
        }

        // 4. Conclude match if <= 1 player remains alive!
        let mut winner_unlocked: Option<(Uuid, Vec<SkywarsPerk>)> = None;
        if outcome.remaining_alive.len() <= 1 {
            if let Some((w_uuid, ref w_name)) = outcome.winner {
                if outcome.count_winner_game {
                    let newly = self.storage.record_win(w_uuid, w_name, &unlock_cfg);
                    if !newly.is_empty() {
                        winner_unlocked = Some((w_uuid, newly));
                    }
                }
            }
            if let Some(replay) = self.replay_api() {
                if outcome.replay_started {
                    let summary_txt = match &outcome.winner {
                        Some((_, w)) => format!("Winner: {w}"),
                        None => "Draw".to_string(),
                    };
                    let _ = replay.finish_recording(&outcome.world_name, &summary_txt);
                } else {
                    replay.abort_recording(&outcome.world_name);
                }
            }
            let summary = i18n::format_post_match_summary(
                lang,
                outcome.mode,
                &outcome.map_name,
                outcome.winner.as_ref().map(|(_, n)| n.as_str()),
                &outcome.top_killers,
            );
            for &v in &outcome.viewers {
                if server.player_world(v).as_deref() != Some(outcome.world_name.as_str()) {
                    continue;
                }
                let is_winner = outcome.winner.as_ref().is_some_and(|(w, _)| *w == v);
                if is_winner {
                    let _ = server.send_title(
                        v,
                        Some(ChatComponent::from_legacy_str(
                            lang.tr("§6§l大获全胜！", "§6§lVICTORY!"),
                        )),
                        Some(ChatComponent::from_legacy_str(lang.tr(
                            "§e你是本局空岛战争的最后幸存者！",
                            "§eYou are the last player standing!",
                        ))),
                        5,
                        60,
                        15,
                    );
                    if let Some(snap) = server.get_player(v) {
                        server.play_sound(v, "random.levelup", snap.location, 1.0, 1.0);
                    }
                } else if let Some((_, ref w_name)) = outcome.winner {
                    let _ = server.send_title(
                        v,
                        Some(ChatComponent::from_legacy_str(
                            lang.tr("§c§l对局结束", "§c§lGAME OVER"),
                        )),
                        Some(ChatComponent::from_legacy_str(&if lang.is_en() {
                            format!("§6Winner: §f{w_name}")
                        } else {
                            format!("§6胜者：§f{w_name}")
                        })),
                        5,
                        50,
                        15,
                    );
                }
                let _ = server.send_message(v, summary.clone());
            }
        }

        // 5. Announce any newly unlocked perks in chat (placed after match summary for visibility).
        self.notify_newly_unlocked_perks(server, victim_uuid, &victim_unlocked);
        if let Some((w_uuid, ref newly)) = winner_unlocked {
            self.notify_newly_unlocked_perks(server, w_uuid, newly);
        }

        self.refresh_match_scoreboards(server, outcome.match_id);
    }

    fn conclude_match_as_draw(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let (ending_ticks, unlock_cfg) = {
            let cfg = self.config.read();
            (cfg.ending_ticks(), cfg.perk_unlock_games.clone())
        };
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
                winner: None,
            };
            let replay_started = m.replay_started;
            m.replay_finalized = true;
            despawn_pearls(&m.world_name, &mut m.active_pearls, None, server);
            despawn_tnts(&m.world_name, &mut m.active_tnts, server);
            let mut draw_participants: Vec<(Uuid, String)> = Vec::new();
            for p in &mut m.participants {
                if p.alive && !p.counted_game_played {
                    p.counted_game_played = true;
                    draw_participants.push((p.uuid, p.username.clone()));
                }
            }
            let mut top_killers: Vec<(String, u32)> = m
                .participants
                .iter()
                .filter(|p| p.kills > 0)
                .map(|p| (p.username.clone(), p.kills))
                .collect();
            top_killers.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            (
                m.world_name.clone(),
                m.mode,
                m.template.display_name.clone(),
                replay_started,
                m.all_viewers(),
                top_killers,
                draw_participants,
            )
        };

        let (
            world_name,
            mode,
            map_name,
            replay_started,
            viewers,
            top_killers,
            draw_participants,
        ) = info;

        let mut draw_unlocks: Vec<(Uuid, Vec<SkywarsPerk>)> = Vec::new();
        for (p_uuid, p_name) in draw_participants {
            let newly = self.storage.record_draw(p_uuid, &p_name, &unlock_cfg);
            if !newly.is_empty() {
                draw_unlocks.push((p_uuid, newly));
            }
        }

        if let Some(replay) = self.replay_api() {
            if replay_started {
                let _ = replay.finish_recording(&world_name, "Draw (Time Limit)");
            } else {
                replay.abort_recording(&world_name);
            }
        }

        let summary = i18n::format_post_match_summary(lang, mode, &map_name, None, &top_killers);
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
                    "§7时间耗尽，本局无胜负",
                    "§7Time limit reached — draw",
                ))),
                5,
                50,
                15,
            );
            let _ = server.send_message(v, summary.clone());
        }
        for (p_uuid, newly) in draw_unlocks {
            self.notify_newly_unlocked_perks(server, p_uuid, &newly);
        }
        self.refresh_match_scoreboards(server, match_id);
    }

    /// Atomically verifies under `self.state.lock()` that `match_id` is still an empty
    /// Waiting/Countdown arena with no in-flight joiners before removing and finalizing it.
    ///
    /// Returns `true` if `match_id` was finalized, or `false` if it was already gone, no longer
    /// waiting/countdown, repopulated by a concurrent joiner, or still has an in-flight joiner.
    pub(crate) fn finalize_match_if_empty_waiting(
        &self,
        server: &dyn ServerHandle,
        match_id: MatchId,
    ) -> bool {
        self.finalize_match_with_guard(server, match_id, true)
    }

    /// Tears down `match_id`, returns all remaining players & spectators to `LobbyKind::SkyWars`,
    /// rolls back every tracked modified block, clears world chests & drops, and releases the
    /// pooled arena back to [`ArenaPool`].
    pub fn finalize_match(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let _ = self.finalize_match_with_guard(server, match_id, false);
    }

    fn finalize_match_with_guard(
        &self,
        server: &dyn ServerHandle,
        match_id: MatchId,
        require_empty_waiting: bool,
    ) -> bool {
        let removed = {
            let mut st = self.state.lock();
            if require_empty_waiting {
                let still_empty_waiting = st.matches.get(&match_id).is_some_and(|m| {
                    m.phase.is_waiting_or_countdown()
                        && m.participants.is_empty()
                        && m.joining_in_flight == 0
                });
                if !still_empty_waiting {
                    return false;
                }
            }
            let Some(m) = st.matches.remove(&match_id) else {
                return false;
            };
            st.world_match.remove(&m.world_name);
            let mut everyone = Vec::new();
            for p in &m.participants {
                if st.player_match.get(&p.uuid) == Some(&match_id) {
                    st.player_match.remove(&p.uuid);
                    st.pending_respawn.remove(&p.uuid);
                    everyone.push(p.uuid);
                }
            }
            for &s in &m.spectators {
                if st.spectator_match.get(&s) == Some(&match_id) {
                    st.spectator_match.remove(&s);
                    st.pending_respawn.remove(&s);
                    if !everyone.contains(&s) {
                        everyone.push(s);
                    }
                }
            }
            (m, everyone)
        };

        let (mut m, everyone) = removed;

        despawn_pearls(&m.world_name, &mut m.active_pearls, None, server);
        despawn_tnts(&m.world_name, &mut m.active_tnts, server);

        if m.replay_started && !m.replay_finalized {
            if let Some(replay) = self.replay_api() {
                replay.abort_recording(&m.world_name);
            }
        }

        // Return all participants & spectators cleanly to SkyWars Lobby!
        for uid in everyone {
            self.return_player_to_lobby(server, uid);
        }

        // Roll back ALL modified blocks (including glass cages, mined ores, broken chests, TNT holes)
        // and clear all world chests, dropped items, and arrows!
        if !m.modified_blocks.is_empty() {
            let restore: Vec<(BlockPos, BlockState)> =
                m.modified_blocks.into_iter().collect();
            server.set_blocks_batch(&m.world_name, &restore);
        }
        server.clear_world_containers(&m.world_name);
        server.despawn_dropped_items_in_world(&m.world_name);
        server.despawn_world_arrows(&m.world_name);

        // Release pooled arena ONLY once it is 100% empty, rolled back, and wiped clean!
        {
            let mut st = self.state.lock();
            let tick = st.tick;
            st.pool.release(&m.world_name, tick);
        }
        true
    }

    // ---- Leave, Spectate & Play Again ----

    fn detach_spectator_without_lobby(&self, server: &dyn ServerHandle, uuid: Uuid) -> Option<SkywarsMode> {
        let mode = {
            let mut st = self.state.lock();
            if let Some(spec_mid) = st.spectator_match.remove(&uuid) {
                if let Some(m) = st.matches.get_mut(&spec_mid) {
                    m.spectators.remove(&uuid);
                    Some(m.mode)
                } else {
                    None
                }
            } else if let Some(&mid) = st.player_match.get(&uuid) {
                let is_dead_or_ending = st.matches.get(&mid).is_some_and(|m| {
                    m.phase.is_ending() || m.participant(uuid).is_some_and(|p| !p.alive)
                });
                if is_dead_or_ending {
                    st.player_match.remove(&uuid);
                    st.pending_respawn.remove(&uuid);
                    st.matches.get(&mid).map(|m| m.mode)
                } else {
                    None
                }
            } else {
                None
            }
        };
        if mode.is_some() {
            self.reset_player_state(server, uuid);
        }
        mode
    }

    /// Handles clicking the Play Again Paper (`slot 43`) in spectator hotbar.
    pub fn handle_play_again(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let Some(mode) = self.detach_spectator_without_lobby(server, uuid) else {
            return;
        };
        let services = self
            .attached_services()
            .unwrap_or_else(|| Arc::new(ServiceRegistry::new()));
        if !self.join_skywars_mode(server, &services, uuid, mode) {
            self.return_player_to_lobby(server, uuid);
        }
    }

    /// Handles `/sw leave` or clicking Leave Arena / Return to Lobby Red Bed (`slot 44`).
    pub fn handle_leave(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let lang = server.language();

        enum LeaveAction {
            NotInMatch,
            LeftWaiting {
                match_id: MatchId,
                world_name: String,
                cage_clear: Vec<(BlockPos, BlockState)>,
                player_name: String,
                remaining_count: usize,
                max_players: usize,
                viewers: Vec<Uuid>,
                countdown_cancelled: bool,
                empty_now: bool,
            },
            EliminateAndExit,
            DetachAndExit,
        }

        let cfg_min = self.config.read().min_players;
        let cfg_max = self.config.read().max_players;

        let action = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            st.pending_respawn.remove(&uuid);
            if let Some(spec_mid) = st.spectator_match.remove(&uuid) {
                if let Some(m) = st.matches.get_mut(&spec_mid) {
                    m.spectators.remove(&uuid);
                }
                LeaveAction::DetachAndExit
            } else if let Some(&mid) = st.player_match.get(&uuid) {
                if let Some(m) = st.matches.get_mut(&mid) {
                    if m.phase.is_waiting_or_countdown() {
                        st.player_match.remove(&uuid);
                        let mut player_name = String::new();
                        let mut cage_clear = Vec::new();
                        if let Some(idx) = m.participants.iter().position(|p| p.uuid == uuid) {
                            let removed = m.participants.remove(idx);
                            player_name = removed.username;
                            if let Some(sp) = m.template.spawns.get(removed.spawn_slot) {
                                cage_clear = clear_cage_batch(sp);
                            }
                        }
                        let remaining_count = m.participants.len();
                        let mut countdown_cancelled = false;
                        if matches!(m.phase, MatchPhase::Countdown { .. })
                            && remaining_count < cfg_min
                        {
                            m.phase = MatchPhase::Waiting;
                            countdown_cancelled = true;
                        }
                        LeaveAction::LeftWaiting {
                            match_id: mid,
                            world_name: m.world_name.clone(),
                            cage_clear,
                            player_name,
                            remaining_count,
                            max_players: cfg_max,
                            viewers: m.all_viewers(),
                            countdown_cancelled,
                            empty_now: remaining_count == 0,
                        }
                    } else if m.phase.is_active()
                        && m.participant(uuid).is_some_and(|p| p.alive)
                    {
                        LeaveAction::EliminateAndExit
                    } else {
                        st.player_match.remove(&uuid);
                        LeaveAction::DetachAndExit
                    }
                } else {
                    st.player_match.remove(&uuid);
                    LeaveAction::NotInMatch
                }
            } else {
                LeaveAction::NotInMatch
            }
        };

        match action {
            LeaveAction::NotInMatch => {
                let _ = server.send_message(uuid, i18n::err_not_in_skywars(lang));
            }
            LeaveAction::LeftWaiting {
                match_id,
                world_name,
                cage_clear,
                player_name,
                remaining_count,
                max_players,
                viewers,
                countdown_cancelled,
                empty_now,
            } => {
                if !cage_clear.is_empty() {
                    server.set_blocks_batch(&world_name, &cage_clear);
                }
                self.return_player_to_lobby(server, uuid);
                let _ = server.send_message(
                    uuid,
                    i18n::msg(
                        lang,
                        "§e已离开空岛战争房间并返回大厅。",
                        "§eLeft the SkyWars arena and returned to the lobby.",
                    ),
                );
                if empty_now {
                    self.finalize_match_if_empty_waiting(server, match_id);
                } else {
                    let leave_msg =
                        i18n::info_left_waiting(lang, &player_name, remaining_count, max_players);
                    for v in &viewers {
                        let _ = server.send_message(*v, leave_msg.clone());
                    }
                    if countdown_cancelled {
                        let cancel_msg = i18n::msg(
                            lang,
                            "§c人数不足，倒计时已取消，继续等待玩家加入。",
                            "§cNot enough players! Countdown cancelled.",
                        );
                        for v in &viewers {
                            let _ = server.send_message(*v, cancel_msg.clone());
                        }
                    }
                    self.refresh_match_scoreboards(server, match_id);
                }
            }
            LeaveAction::EliminateAndExit => {
                self.eliminate_player_internal(
                    server,
                    uuid,
                    None,
                    DamageCause::Custom,
                    false,
                    false,
                    true,
                );
                {
                    let mut st = self.state.lock();
                    st.player_match.remove(&uuid);
                    st.pending_respawn.remove(&uuid);
                }
                self.return_player_to_lobby(server, uuid);
                let _ = server.send_message(
                    uuid,
                    i18n::msg(
                        lang,
                        "§e你已退出本局空岛战争并返回大厅。",
                        "§eYou left the SkyWars match and returned to the lobby.",
                    ),
                );
            }
            LeaveAction::DetachAndExit => {
                self.return_player_to_lobby(server, uuid);
                let _ = server.send_message(
                    uuid,
                    i18n::msg(
                        lang,
                        "§e已退出观战并返回空岛大厅。",
                        "§eLeft spectating and returned to the SkyWars Lobby.",
                    ),
                );
            }
        }
    }

    /// Joins `viewer_uuid` as a soft spectator into the ongoing SkyWars match of `target_name`.
    pub fn spectate_player(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        viewer_uuid: Uuid,
        target_name: &str,
    ) -> bool {
        let lang = server.language();
        if !self.check_mutual_exclusion(server, services, viewer_uuid) {
            return false;
        }
        if self.is_in_active_skywars(viewer_uuid) {
            let _ = server.send_message(viewer_uuid, i18n::err_already_in_skywars(lang));
            return false;
        }
        let Some(target) = server.get_player_by_name(target_name) else {
            let _ = server.send_message(
                viewer_uuid,
                i18n::msg(
                    lang,
                    format!("§c未找到在线玩家：{target_name}"),
                    format!("§cPlayer not found: {target_name}"),
                ),
            );
            return false;
        };
        if target.uuid == viewer_uuid {
            let _ = server.send_message(
                viewer_uuid,
                i18n::msg(lang, "§c你不能观战自己。", "§cYou cannot spectate yourself."),
            );
            return false;
        }

        // Validate target's match is active BEFORE detaching an existing spectator so a failed
        // `/sw spectate` never strands the viewer in their previous arena.
        {
            let st = self.state.lock();
            let Some(&mid) = st.player_match.get(&target.uuid) else {
                drop(st);
                let _ = server.send_message(
                    viewer_uuid,
                    i18n::msg(
                        lang,
                        format!("§c玩家 {} 当前不在进行中的空岛战争对局中。", target.username),
                        format!("§c{} is not currently in a SkyWars match.", target.username),
                    ),
                );
                return false;
            };
            let Some(m) = st.matches.get(&mid) else {
                return false;
            };
            if !m.phase.is_active() {
                drop(st);
                let _ = server.send_message(
                    viewer_uuid,
                    i18n::msg(
                        lang,
                        "§c该对局尚未开始或已经结束，无法观战。",
                        "§cThat match is not currently active.",
                    ),
                );
                return false;
            }
        }

        let was_detached = self.is_skywars_spectator(viewer_uuid)
            && self
                .detach_spectator_without_lobby(server, viewer_uuid)
                .is_some();

        let target_info = {
            let mut st = self.state.lock();
            let Some(&mid) = st.player_match.get(&target.uuid) else {
                drop(st);
                if was_detached {
                    self.return_player_to_lobby(server, viewer_uuid);
                }
                let _ = server.send_message(
                    viewer_uuid,
                    i18n::msg(
                        lang,
                        format!("§c玩家 {} 当前不在进行中的空岛战争对局中。", target.username),
                        format!("§c{} is not currently in a SkyWars match.", target.username),
                    ),
                );
                return false;
            };
            let Some(m) = st.matches.get_mut(&mid) else {
                drop(st);
                if was_detached {
                    self.return_player_to_lobby(server, viewer_uuid);
                }
                return false;
            };
            if !m.phase.is_active() {
                drop(st);
                if was_detached {
                    self.return_player_to_lobby(server, viewer_uuid);
                }
                let _ = server.send_message(
                    viewer_uuid,
                    i18n::msg(
                        lang,
                        "§c该对局尚未开始或已经结束，无法观战。",
                        "§cThat match is not currently active.",
                    ),
                );
                return false;
            }
            m.spectators.insert(viewer_uuid);
            let world_name = m.world_name.clone();
            let spawn = m.template.spectator_spawn.to_location();
            let alive = m.alive_uuids();
            st.spectator_match.insert(viewer_uuid, mid);
            (mid, world_name, spawn, alive)
        };

        let (mid, world_name, spec_spawn, alive_fighters) = target_info;
        self.clear_open_guis_for_player(server, viewer_uuid);
        server.close_window(viewer_uuid, 0);
        server.set_health(viewer_uuid, 20.0, 20);
        server.set_food_saturation(viewer_uuid, 20.0);
        server.set_hunger_drain(viewer_uuid, false);
        server.set_fire_ticks(viewer_uuid, 0);
        server.clear_potion_effects(viewer_uuid);
        server.set_experience(viewer_uuid, 0.0, 0, 0);
        equip_spectator_tools(server, viewer_uuid);
        self.hide_spectator_from_fighters(server, viewer_uuid, &alive_fighters);

        server.anticheat_exempt_ticks(viewer_uuid, 40);
        self.begin_internal_transfer(viewer_uuid);
        let transferred = server.transfer_player_world(viewer_uuid, &world_name, spec_spawn);
        self.end_internal_transfer(viewer_uuid);
        if !transferred {
            {
                let mut st = self.state.lock();
                if st.spectator_match.get(&viewer_uuid) == Some(&mid) {
                    st.spectator_match.remove(&viewer_uuid);
                }
                if let Some(m) = st.matches.get_mut(&mid) {
                    m.spectators.remove(&viewer_uuid);
                }
            }
            if was_detached {
                self.return_player_to_lobby(server, viewer_uuid);
            } else {
                self.reset_player_state(server, viewer_uuid);
            }
            return false;
        }

        let _ = server.send_message(
            viewer_uuid,
            i18n::msg(
                lang,
                format!("§a正在观战 §f{} §a所在的空岛战争对局。", target.username),
                format!("§aNow spectating §f{}§a's SkyWars match.", target.username),
            ),
        );
        self.refresh_match_scoreboards(server, mid);
        true
    }

    // ---- Admin Force Start / Force Stop ----

    /// Admin force-start: immediately launches a Waiting/Countdown match (requires `>= 2` players).
    pub fn force_start(
        &self,
        server: &dyn ServerHandle,
        sender_uuid: Option<Uuid>,
        target_world: Option<&str>,
    ) -> Result<String, String> {
        let lang = server.language();
        let target_mid = {
            let st = self.state.lock();
            if let Some(world) = target_world {
                st.world_match.get(world).copied()
            } else if let Some(u) = sender_uuid {
                st.player_match.get(&u).copied().or_else(|| {
                    st.matches
                        .values()
                        .find(|m| m.phase.is_waiting_or_countdown())
                        .map(|m| m.id)
                })
            } else {
                st.matches
                    .values()
                    .find(|m| m.phase.is_waiting_or_countdown())
                    .map(|m| m.id)
            }
        };
        let Some(mid) = target_mid else {
            return Err(lang
                .tr("§c未找到可强制开始的等待房间。", "§cNo waiting SkyWars arena found.")
                .to_string());
        };
        let world_name = {
            let st = self.state.lock();
            let Some(m) = st.matches.get(&mid) else {
                return Err(lang
                    .tr("§c房间不存在。", "§cArena not found.")
                    .to_string());
            };
            if !m.phase.is_waiting_or_countdown() {
                return Err(lang
                    .tr("§c该房间已经开始或正在结束。", "§cThat arena has already started or ended.")
                    .to_string());
            }
            if m.participants.len() < 2 {
                return Err(lang
                    .tr(
                        "§c至少需要 2 名玩家才能强制开始空岛战争。",
                        "§cAt least 2 players are required to force-start SkyWars.",
                    )
                    .to_string());
            }
            m.world_name.clone()
        };
        self.launch_match_go(server, mid);
        Ok(world_name)
    }

    /// Admin force-stop: immediately ends and rolls back the targeted (or caller's) SkyWars match.
    pub fn force_stop(
        &self,
        server: &dyn ServerHandle,
        sender_uuid: Option<Uuid>,
        target_world: Option<&str>,
    ) -> Result<String, String> {
        let lang = server.language();
        let found = {
            let st = self.state.lock();
            let mid = if let Some(world) = target_world {
                st.world_match.get(world).copied()
            } else if let Some(u) = sender_uuid {
                st.player_match
                    .get(&u)
                    .copied()
                    .or_else(|| st.spectator_match.get(&u).copied())
                    .or_else(|| st.matches.keys().next().copied())
            } else {
                st.matches.keys().next().copied()
            };
            mid.and_then(|id| st.matches.get(&id).map(|m| (id, m.world_name.clone())))
        };
        let Some((mid, world_name)) = found else {
            return Err(lang
                .tr("§c未找到正在运行的空岛战争房间。", "§cNo active SkyWars arena found.")
                .to_string());
        };
        self.finalize_match(server, mid);
        Ok(world_name)
    }

    // ---- Event Handlers ----

    pub fn on_block_place(&self, server: &dyn ServerHandle, ev: &mut BlockPlaceEvent) {
        if ev.cancelled {
            return;
        }
        enum PlaceOutcome {
            RecordReplay(String, BlockPos, BlockState, BlockState),
            PrimeTnt {
                match_id: MatchId,
                world_name: String,
                pos: BlockPos,
            },
        }

        let outcome = {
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
                if server
                    .player_world(ev.uuid)
                    .is_some_and(|w| st.pool.owns_world(&w))
                {
                    ev.cancelled = true;
                }
                return;
            };
            let Some(m) = st.matches.get_mut(&mid) else {
                ev.cancelled = true;
                return;
            };
            if !m.phase.is_active()
                || m.spectators.contains(&ev.uuid)
                || !m.participant(ev.uuid).is_some_and(|p| p.alive)
                || !m.template.can_build_at(ev.pos)
            {
                ev.cancelled = true;
                return;
            }

            if ev.new_state.block_id() == BLOCK_TNT {
                ev.cancelled = true;
                PlaceOutcome::PrimeTnt {
                    match_id: mid,
                    world_name: m.world_name.clone(),
                    pos: ev.pos,
                }
            } else {
                let orig = server.get_block_in(&m.world_name, ev.pos);
                m.record_modified_block(ev.pos, orig);
                PlaceOutcome::RecordReplay(m.world_name.clone(), ev.pos, orig, ev.new_state)
            }
        };

        match outcome {
            PlaceOutcome::RecordReplay(world_name, pos, old_state, new_state) => {
                if let Some(replay) = self.replay_api() {
                    replay.record_block_change(&world_name, pos, old_state, new_state);
                }
            }
            PlaceOutcome::PrimeTnt {
                match_id: orig_mid,
                world_name,
                pos,
            } => {
                let consumed = server.get_player(ev.uuid).is_some_and(|p| {
                    let slot = HOTBAR_START + (p.held_slot as usize);
                    server
                        .consume_one_from_slot_if(ev.uuid, slot, ITEM_TNT, None)
                        .is_some()
                });
                if consumed {
                    let tnt = spawn_skywars_tnt(&world_name, ev.uuid, pos, server);
                    let entity_id = tnt.entity_id;
                    let registered = {
                        let mut st = self.state.lock();
                        if st.world_match.get(&world_name) == Some(&orig_mid) {
                            if let Some(m) = st.matches.get_mut(&orig_mid) {
                                if m.phase.is_active() {
                                    m.active_tnts.push(tnt);
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    };
                    if !registered && entity_id.0 != 0 {
                        server.despawn_entity(&world_name, entity_id);
                    }
                }
            }
        }
    }

    /// Handles block breaking inside SkyWars arenas:
    /// - Blocks breaking during Waiting/Countdown/Ending or by spectators/outsiders
    /// - Tracks `modified_blocks` (first-write-wins) & records to `ReplayApi`
    /// - Chest break (`54`): calls `server.take_world_chest_contents` and spawns all non-empty items
    /// - Ore auto-smelt: Iron Ore (`15`) -> Iron Ingot (`265`), Diamond Ore (`56`) -> Diamond (`264`),
    ///   Coal Ore (`16`) -> Coal (`263`), Gold Ore (`14`) -> Gold Ingot (`266`)
    pub fn on_block_break(&self, server: &dyn ServerHandle, ev: &mut BlockBreakEvent) {
        if ev.cancelled {
            return;
        }
        let world_name = {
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
                if server
                    .player_world(ev.uuid)
                    .is_some_and(|w| st.pool.owns_world(&w))
                {
                    ev.cancelled = true;
                }
                return;
            };
            let Some(m) = st.matches.get_mut(&mid) else {
                ev.cancelled = true;
                return;
            };
            if !m.phase.is_active()
                || m.spectators.contains(&ev.uuid)
                || !m.participant(ev.uuid).is_some_and(|p| p.alive)
                || !m.template.can_build_at(ev.pos)
            {
                ev.cancelled = true;
                return;
            }
            m.record_modified_block(ev.pos, ev.previous_state);
            m.world_name.clone()
        };

        if let Some(replay) = self.replay_api() {
            replay.record_block_change(&world_name, ev.pos, ev.previous_state, BlockState::AIR);
        }

        let drop_loc = Location::new(
            f64::from(ev.pos.x) + 0.5,
            f64::from(ev.pos.y) + 0.5,
            f64::from(ev.pos.z) + 0.5,
            0.0,
            0.0,
            false,
        );
        let id = ev.previous_state.block_id();
        let meta = i16::from(ev.previous_state.metadata());

        if id == BLOCK_CHEST {
            let contents = server.take_world_chest_contents(&world_name, ev.pos);
            for item in contents.into_iter().flatten() {
                if !item.is_empty() {
                    server.spawn_dropped_item(&world_name, drop_loc, item);
                }
            }
            return;
        }

        let held_item_id = server
            .get_player(ev.uuid)
            .and_then(|p| server.get_player_slot(ev.uuid, HOTBAR_START + (p.held_slot as usize)))
            .filter(|it| !it.is_empty())
            .map(|it| it.item_id);

        let (drop_item, ore_xp) = match id {
            // Ore auto-smelt enforcing vanilla Minecraft pickaxe harvest tiers (+ XP on success):
            // - Coal Ore (16): any pickaxe (270 | 285 | 274 | 257 | 278) -> +10 XP
            // - Iron Ore (15): Stone+ pickaxe (274 | 257 | 278) -> +15 XP
            // - Gold Ore (14): Iron+ pickaxe (257 | 278) -> +20 XP
            // - Diamond Ore (56): Iron+ pickaxe (257 | 278) -> +35 XP
            BLOCK_COAL_ORE => {
                if matches!(
                    held_item_id,
                    Some(
                        ITEM_WOODEN_PICKAXE
                            | ITEM_GOLD_PICKAXE
                            | ITEM_STONE_PICKAXE
                            | ITEM_IRON_PICKAXE
                            | ITEM_DIAMOND_PICKAXE
                    )
                ) {
                    (Some(ItemStack::new(ITEM_COAL, 1, 0)), 10)
                } else {
                    (None, 0)
                }
            }
            BLOCK_IRON_ORE => {
                if matches!(
                    held_item_id,
                    Some(ITEM_STONE_PICKAXE | ITEM_IRON_PICKAXE | ITEM_DIAMOND_PICKAXE)
                ) {
                    (Some(ItemStack::new(ITEM_IRON_INGOT, 1, 0)), 15)
                } else {
                    (None, 0)
                }
            }
            BLOCK_GOLD_ORE => {
                if matches!(
                    held_item_id,
                    Some(ITEM_IRON_PICKAXE | ITEM_DIAMOND_PICKAXE)
                ) {
                    (Some(ItemStack::new(ITEM_GOLD_INGOT, 1, 0)), 20)
                } else {
                    (None, 0)
                }
            }
            BLOCK_DIAMOND_ORE => {
                if matches!(
                    held_item_id,
                    Some(ITEM_IRON_PICKAXE | ITEM_DIAMOND_PICKAXE)
                ) {
                    (Some(ItemStack::new(ITEM_DIAMOND, 1, 0)), 35)
                } else {
                    (None, 0)
                }
            }
            // Standard harvestable blocks
            BLOCK_STONE | BLOCK_COBBLESTONE => (Some(ItemStack::new(ITEM_COBBLESTONE, 1, 0)), 0),
            BLOCK_OAK_PLANKS => (Some(ItemStack::new(ITEM_OAK_PLANKS, 1, meta)), 0),
            BLOCK_LOG => (Some(ItemStack::new(ITEM_OAK_LOG, 1, meta & 3)), 0),
            BLOCK_LOG2 => (Some(ItemStack::new(ITEM_LOG2, 1, meta & 3)), 0),
            BLOCK_GRASS | BLOCK_DIRT => (Some(ItemStack::new(ITEM_DIRT, 1, 0)), 0),
            BLOCK_SAND => (Some(ItemStack::new(ITEM_SAND, 1, meta)), 0),
            BLOCK_SANDSTONE => (Some(ItemStack::new(ITEM_SANDSTONE, 1, meta)), 0),
            BLOCK_WOOL => (Some(ItemStack::new(ITEM_WOOL, 1, meta)), 0),
            _ => (None, 0),
        };
        if let Some(item) = drop_item {
            server.spawn_dropped_item(&world_name, drop_loc, item);
        }
        if ore_xp > 0 {
            server.add_experience(ev.uuid, ore_xp);
        }
    }

    pub fn on_player_interact(&self, server: &dyn ServerHandle, ev: &mut PlayerInteractEvent) {
        if ev.cancelled || !ev.is_right_click {
            return;
        }
        let Some(player) = server.get_player(ev.uuid) else {
            return;
        };
        let window_slot = HOTBAR_START + (player.held_slot as usize);
        let item = ev
            .item
            .clone()
            .or_else(|| server.get_player_slot(ev.uuid, window_slot))
            .filter(|it| !it.is_empty());

        enum InteractAction {
            None,
            OpenKits,
            OpenPerks,
            LeaveArena,
            SpectatorCompass,
            SpectatorPlayAgain,
            SpectatorLeaveBed,
            ResyncHeldSlot,
            PearlLaunched { world_name: String },
        }

        let action = {
            let mut st = self.state.lock();
            if st.spectator_match.contains_key(&ev.uuid) {
                ev.cancelled = true;
                match item.as_ref().map(|i| i.item_id) {
                    Some(ITEM_COMPASS) => InteractAction::SpectatorCompass,
                    Some(ITEM_PAPER) => InteractAction::SpectatorPlayAgain,
                    Some(ITEM_BED) => InteractAction::SpectatorLeaveBed,
                    _ => match window_slot {
                        SPECTATOR_TOOL_COMPASS_SLOT => InteractAction::SpectatorCompass,
                        SPECTATOR_TOOL_PLAY_AGAIN_SLOT => InteractAction::SpectatorPlayAgain,
                        SPECTATOR_TOOL_LEAVE_BED_SLOT => InteractAction::SpectatorLeaveBed,
                        _ => InteractAction::None,
                    },
                }
            } else if let Some(&mid) = st.player_match.get(&ev.uuid) {
                let Some(m) = st.matches.get_mut(&mid) else {
                    return;
                };
                let Some(p) = m.participant(ev.uuid) else {
                    return;
                };
                if !p.alive {
                    ev.cancelled = true;
                    match item.as_ref().map(|i| i.item_id) {
                        Some(ITEM_COMPASS) => InteractAction::SpectatorCompass,
                        Some(ITEM_PAPER) => InteractAction::SpectatorPlayAgain,
                        Some(ITEM_BED) => InteractAction::SpectatorLeaveBed,
                        _ => InteractAction::None,
                    }
                } else if m.phase.is_waiting_or_countdown() {
                    ev.cancelled = true;
                    match (window_slot, item.as_ref().map(|i| i.item_id)) {
                        (WAITING_SLOT_KIT_BOW, Some(ITEM_BOW)) => InteractAction::OpenKits,
                        (WAITING_SLOT_PERK_BLAZE, Some(ITEM_BLAZE_POWDER)) => {
                            InteractAction::OpenPerks
                        }
                        (WAITING_SLOT_LEAVE_BED, Some(ITEM_BED)) => InteractAction::LeaveArena,
                        (_, Some(ITEM_SNOWBALL | ITEM_EGG | ITEM_ENDER_PEARL | ITEM_EXP_BOTTLE | ITEM_WATER_BUCKET | ITEM_LAVA_BUCKET | ITEM_FLINT_AND_STEEL | ITEM_POTION | ITEM_GOLDEN_APPLE | ITEM_BOW)) => {
                            InteractAction::ResyncHeldSlot
                        }
                        _ => InteractAction::None,
                    }
                } else if !m.phase.is_active() {
                    ev.cancelled = true;
                    InteractAction::ResyncHeldSlot
                } else if item.as_ref().is_some_and(|i| i.item_id == ITEM_ENDER_PEARL) {
                    let opening_container = ev.clicked_block.is_some_and(|pos| {
                        matches!(
                            server.get_block_in(&m.world_name, pos).block_id(),
                            BLOCK_CHEST | 58 | BLOCK_ENCHANTING_TABLE | BLOCK_ANVIL | 130 | 146
                        )
                    }) && !server.is_player_sneaking(ev.uuid);
                    if opening_container {
                        InteractAction::None
                    } else {
                        ev.cancelled = true;
                        if server
                            .consume_one_from_slot_if(ev.uuid, window_slot, ITEM_ENDER_PEARL, None)
                            .is_some()
                        {
                            let pearl = spawn_skywars_pearl(
                                &m.world_name,
                                ev.uuid,
                                player.location,
                                player.entity_id,
                                server,
                            );
                            m.active_pearls.push(pearl);
                            InteractAction::PearlLaunched {
                                world_name: m.world_name.clone(),
                            }
                        } else {
                            InteractAction::None
                        }
                    }
                } else {
                    InteractAction::None
                }
            } else {
                if server
                    .player_world(ev.uuid)
                    .is_some_and(|w| st.pool.owns_world(&w) || st.world_match.contains_key(&w))
                {
                    ev.cancelled = true;
                }
                InteractAction::None
            }
        };

        match action {
            InteractAction::None => {}
            InteractAction::OpenKits => {
                self.open_kit_selector_gui(server, ev.uuid);
            }
            InteractAction::OpenPerks => {
                self.open_perk_manager_gui(server, ev.uuid);
            }
            InteractAction::LeaveArena | InteractAction::SpectatorLeaveBed => {
                self.handle_leave(server, ev.uuid);
            }
            InteractAction::SpectatorCompass => {
                self.open_spectator_teleporter(server, ev.uuid);
            }
            InteractAction::SpectatorPlayAgain => {
                self.handle_play_again(server, ev.uuid);
            }
            InteractAction::ResyncHeldSlot => {
                let current = server.get_player_slot(ev.uuid, window_slot);
                server.set_player_slot(ev.uuid, window_slot, current);
            }
            InteractAction::PearlLaunched { world_name } => {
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
        if !m.phase.is_active() {
            ev.cancelled = true;
            return;
        }
        if victim_mid != Some(mid) {
            ev.cancelled = true;
            return;
        }
        if let Some(att) = ev.attacker {
            let Some(att_p) = m.participant(att) else {
                ev.cancelled = true;
                return;
            };
            let afterlife_ranged = !att_p.alive
                && matches!(ev.cause, DamageCause::Projectile | DamageCause::Explosion);
            if !afterlife_ranged && (attacker_mid != Some(mid) || !att_p.alive) {
                ev.cancelled = true;
                return;
            }
        }
        let Some(victim) = m.participant(ev.uuid) else {
            ev.cancelled = true;
            return;
        };
        if !victim.alive {
            ev.cancelled = true;
            return;
        }
        // 60-tick cage-drop fall immunity after GO!
        if ev.cause == DamageCause::Fall && st.tick < victim.fall_immune_until_tick {
            ev.cancelled = true;
        }
    }

    /// Tracks 12-second kill attribution (including 0-damage Snowballs/Eggs/Fishing Rods!)
    /// and triggers arrow-hit perks (`ArrowRecovery` 25%, `BlazingArrows` 15%).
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

        let arrow_rolls = {
            let mut st = self.state.lock();
            let Some(&mid) = st.player_match.get(&ev.uuid) else {
                return;
            };
            let tick = st.tick;
            let Some(m) = st.matches.get_mut(&mid) else {
                return;
            };
            if !m.phase.is_active() {
                return;
            }
            let Some(attacker_alive) = m.participant(attacker).map(|p| p.alive) else {
                return;
            };
            if let Some(victim) = m.participant_mut(ev.uuid) {
                if !victim.alive {
                    return;
                }
                victim.last_attacker = Some((attacker, tick));
            }
            // Arrow hits deal `damage > 0.0` with `DamageCause::Projectile`
            // (Snowballs/Eggs/Fishing Rods deal `0.0` damage).
            // Never give recovered arrows to an eliminated/departed shooter.
            if ev.cause == DamageCause::Projectile && ev.damage > 0.0 {
                let r1 = if attacker_alive {
                    (m.rng.next_u64() % 100) as u32
                } else {
                    100
                };
                let r2 = (m.rng.next_u64() % 100) as u32;
                Some((r1, r2))
            } else {
                None
            }
        };

        if let Some((recovery_roll, blazing_roll)) = arrow_rolls {
            let unlock_cfg = self.config.read().perk_unlock_games.clone();
            let enabled = self.storage.effective_enabled_perks(attacker, &unlock_cfg);
            let _ = apply_arrow_hit_perks(
                server,
                attacker,
                ev.uuid,
                &enabled,
                recovery_roll,
                blazing_roll,
            );
        }
    }

    pub fn on_player_move(&self, server: &dyn ServerHandle, ev: &mut PlayerMoveEvent) {
        if ev.cancelled {
            return;
        }
        enum MoveAction {
            None,
            SnapToCage(Location),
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
                MatchPhase::Waiting | MatchPhase::Countdown { .. } => {
                    let dx = ev.to.x - p.spawn_loc.x;
                    let dz = ev.to.z - p.spawn_loc.z;
                    if dx * dx + dz * dz > 1.2 * 1.2 || ev.to.y < p.spawn_loc.y - 0.5 {
                        MoveAction::SnapToCage(Location::new(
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
            MoveAction::SnapToCage(target) => {
                ev.cancelled = true;
                server.anticheat_movement_exempt_ticks(ev.uuid, 10);
                let _ = server.teleport_player(ev.uuid, target);
            }
            MoveAction::VoidEliminate => {
                self.eliminate_player(server, ev.uuid, None, DamageCause::Void, false, true);
            }
        }
    }

    /// Handles land deaths (`!is_void`): drops victim's non-empty inventory, armor, and cursor
    /// items via `server.spawn_dropped_item`, suppresses default death message, and invokes
    /// elimination.
    pub fn on_player_death(&self, server: &dyn ServerHandle, ev: &mut PlayerDeathEvent) {
        let death_ctx = {
            let st = self.state.lock();
            if let Some(&mid) = st.player_match.get(&ev.uuid) {
                st.matches.get(&mid).map(|m| {
                    let is_active_alive = m.phase.is_active()
                        && m.participant(ev.uuid).is_some_and(|p| p.alive);
                    (m.world_name.clone(), is_active_alive)
                })
            } else if let Some(&mid) = st.spectator_match.get(&ev.uuid) {
                st.matches.get(&mid).map(|m| (m.world_name.clone(), false))
            } else {
                server
                    .player_world(ev.uuid)
                    .filter(|w| st.world_match.contains_key(w))
                    .map(|w| (w, false))
            }
        };
        let Some((world_name, is_active_alive)) = death_ctx else {
            return;
        };

        let is_void = ev.cause == DamageCause::Void;
        if is_active_alive && !is_void {
            if let Some(snap) = server.get_player(ev.uuid) {
                let inv = server.get_player_inventory(ev.uuid);
                for item in inv.into_iter().skip(5).take(40).flatten() {
                    if !item.is_empty() {
                        server.spawn_dropped_item(&world_name, snap.location, item);
                    }
                }
                if let Some(cursor) = server.get_player_cursor_item(ev.uuid) {
                    if !cursor.is_empty() {
                        server.spawn_dropped_item(&world_name, snap.location, cursor);
                    }
                }
            }
        }

        ev.keep_inventory = true;
        ev.death_message = None;
        if is_active_alive {
            // Clear slots BEFORE closing window so `return_cursor_item` inside `close_window`
            // never overflows a full 36-slot inventory into `drop_returned_overflow_items`, then
            // clear again immediately after so any returned cursor/crafting item is wiped too.
            server.clear_inventory(ev.uuid);
            server.close_window(ev.uuid, 0);
            server.clear_inventory(ev.uuid);
            server.set_fire_ticks(ev.uuid, 0);
            self.eliminate_player(server, ev.uuid, ev.killer, ev.cause, true, true);
        } else {
            server.set_fire_ticks(ev.uuid, 0);
        }
    }

    pub fn on_player_respawn(&self, server: &dyn ServerHandle, ev: &mut PlayerRespawnEvent) {
        let current_world = server.player_world(ev.uuid);
        let dest = {
            let mut st = self.state.lock();
            let in_sw_world = current_world
                .as_deref()
                .is_some_and(|w| st.pool.owns_world(w) || st.world_match.contains_key(w));
            if !in_sw_world {
                st.pending_respawn.remove(&ev.uuid);
                None
            } else if let Some(target) = st.pending_respawn.remove(&ev.uuid) {
                Some(target)
            } else if let Some(&mid) = st.player_match.get(&ev.uuid) {
                match st.matches.get(&mid) {
                    Some(m) => Some(PendingRespawnTarget::MatchSpectator {
                        world: m.world_name.clone(),
                        location: m.template.spectator_spawn.to_location(),
                    }),
                    None => Some(PendingRespawnTarget::Lobby),
                }
            } else {
                None
            }
        };

        match dest {
            Some(PendingRespawnTarget::MatchSpectator { world, location }) => {
                ev.respawn_world = world;
                ev.respawn_location = location;
                let alive_fighters = {
                    let st = self.state.lock();
                    st.player_match
                        .get(&ev.uuid)
                        .and_then(|mid| st.matches.get(mid))
                        .map(|m| m.alive_uuids())
                        .unwrap_or_default()
                };
                server.set_health(ev.uuid, 20.0, 20);
                server.set_food_saturation(ev.uuid, 20.0);
                server.set_hunger_drain(ev.uuid, false);
                server.set_fire_ticks(ev.uuid, 0);
                server.clear_potion_effects(ev.uuid);
                server.set_experience(ev.uuid, 0.0, 0, 0);
                equip_spectator_tools(server, ev.uuid);
                self.unhide_spectators_for_viewer(server, ev.uuid);
                self.hide_spectator_from_fighters(server, ev.uuid, &alive_fighters);
                let lang = server.language();
                let _ = server.send_title(
                    ev.uuid,
                    Some(ChatComponent::from_legacy_str(
                        lang.tr("§c§l你被淘汰了！", "§c§lYOU DIED!"),
                    )),
                    Some(ChatComponent::from_legacy_str(lang.tr(
                        "§7已进入观战模式，右键纸张可再来一局",
                        "§7Now spectating — right-click Paper to Play Again",
                    ))),
                    5,
                    45,
                    10,
                );
            }
            Some(PendingRespawnTarget::Lobby) => {
                let (lobby_world, lobby_spawn) = self.fallback_lobby_destination(server);
                ev.respawn_world = lobby_world;
                ev.respawn_location = lobby_spawn;
                self.reset_player_state(server, ev.uuid);
            }
            None => {}
        }
    }

    pub fn on_player_inventory_click(&self, ev: &mut InventoryClickEvent) {
        if ev.cancelled
            || (SKYWARS_SELECTOR_WINDOW_ID..=SKYWARS_SPECTATOR_TP_WINDOW_ID)
                .contains(&ev.window_id)
        {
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

    pub fn on_player_interact_entity(&self, ev: &mut PlayerInteractEntityEvent) {
        if ev.cancelled {
            return;
        }
        if self.is_skywars_spectator(ev.uuid) || self.is_in_waiting_cage(ev.uuid) {
            ev.cancelled = true;
        }
    }

    pub fn on_player_drop_item(&self, server: &dyn ServerHandle, ev: &mut PlayerDropItemEvent) {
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

    pub fn on_player_pickup_item(&self, server: &dyn ServerHandle, ev: &mut PlayerPickupItemEvent) {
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

    /// Blocks BedWars join/reconnect while in a SkyWars match (detaches smoothly if only spectating).
    pub fn on_bedwars_join_arena(
        &self,
        server: &dyn ServerHandle,
        player_uuid: Uuid,
        cancelled: &mut bool,
    ) {
        if *cancelled {
            return;
        }
        if self.is_in_active_skywars(player_uuid) {
            *cancelled = true;
            let _ = server.send_message(
                player_uuid,
                i18n::err_bedwars_blocked_in_skywars(server.language()),
            );
        } else if self.is_skywars_spectator(player_uuid) {
            self.detach_spectator_without_lobby(server, player_uuid);
        }
    }

    pub fn on_player_quit(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.clear_open_guis_for_player(server, uuid);
        self.last_scoreboard.remove(&uuid);
        self.clear_hidden_pairs_for(server, uuid);
        server.set_player_flight(uuid, false, false);
        server.set_invisible(uuid, false);
        server.set_hunger_drain(uuid, false);

        enum QuitAction {
            None,
            LeftWaiting {
                match_id: MatchId,
                world_name: String,
                cage_clear: Vec<(BlockPos, BlockState)>,
                empty_now: bool,
            },
            EliminateActive,
        }

        let cfg_min = self.config.read().min_players;
        let action = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            st.pending_respawn.remove(&uuid);
            if let Some(spec_mid) = st.spectator_match.remove(&uuid) {
                if let Some(m) = st.matches.get_mut(&spec_mid) {
                    m.spectators.remove(&uuid);
                }
                QuitAction::None
            } else if let Some(&mid) = st.player_match.get(&uuid) {
                if let Some(m) = st.matches.get_mut(&mid) {
                    if m.phase.is_waiting_or_countdown() {
                        st.player_match.remove(&uuid);
                        let mut cage_clear = Vec::new();
                        if let Some(idx) = m.participants.iter().position(|p| p.uuid == uuid) {
                            let removed = m.participants.remove(idx);
                            if let Some(sp) = m.template.spawns.get(removed.spawn_slot) {
                                cage_clear = clear_cage_batch(sp);
                            }
                        }
                        if matches!(m.phase, MatchPhase::Countdown { .. })
                            && m.participants.len() < cfg_min
                        {
                            m.phase = MatchPhase::Waiting;
                        }
                        QuitAction::LeftWaiting {
                            match_id: mid,
                            world_name: m.world_name.clone(),
                            cage_clear,
                            empty_now: m.participants.is_empty(),
                        }
                    } else if m.phase.is_active()
                        && m.participant(uuid).is_some_and(|p| p.alive)
                    {
                        QuitAction::EliminateActive
                    } else {
                        st.player_match.remove(&uuid);
                        QuitAction::None
                    }
                } else {
                    st.player_match.remove(&uuid);
                    QuitAction::None
                }
            } else {
                QuitAction::None
            }
        };

        match action {
            QuitAction::None => {}
            QuitAction::LeftWaiting {
                match_id,
                world_name,
                cage_clear,
                empty_now,
            } => {
                if !cage_clear.is_empty() {
                    server.set_blocks_batch(&world_name, &cage_clear);
                }
                if empty_now {
                    self.finalize_match_if_empty_waiting(server, match_id);
                } else {
                    self.refresh_match_scoreboards(server, match_id);
                }
            }
            QuitAction::EliminateActive => {
                self.eliminate_player_internal(
                    server,
                    uuid,
                    None,
                    DamageCause::Custom,
                    false,
                    false,
                    true,
                );
                let mut st = self.state.lock();
                st.player_match.remove(&uuid);
                st.pending_respawn.remove(&uuid);
            }
        }
    }

    /// Handles unmanaged `PlayerWorldChangeEvent` at `EventPriority::Low` so leaving a SkyWars
    /// arena via external commands (`/lobby`, `/tp`, etc.) cleanly restores flight/invisibility/
    /// hidden-pairs and updates match state.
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
        self.clear_open_guis_for_player(server, uuid);
        if self.is_internal_transfer(uuid) {
            return;
        }

        enum WorldChangeAction {
            None,
            LeftWaiting {
                match_id: MatchId,
                world_name: String,
                cage_clear: Vec<(BlockPos, BlockState)>,
                empty_now: bool,
            },
            EliminateActive,
            CleanOnly,
        }

        let cfg_min = self.config.read().min_players;
        let action = {
            let mut guard = self.state.lock();
            let st = &mut *guard;
            st.pending_respawn.remove(&uuid);
            if let Some(&mid) = st.player_match.get(&uuid) {
                if let Some(m) = st.matches.get_mut(&mid) {
                    if m.world_name == from_world && to_world != m.world_name {
                        if m.phase.is_waiting_or_countdown() {
                            st.player_match.remove(&uuid);
                            let mut cage_clear = Vec::new();
                            if let Some(idx) = m.participants.iter().position(|p| p.uuid == uuid) {
                                let removed = m.participants.remove(idx);
                                if let Some(sp) = m.template.spawns.get(removed.spawn_slot) {
                                    cage_clear = clear_cage_batch(sp);
                                }
                            }
                            if matches!(m.phase, MatchPhase::Countdown { .. })
                                && m.participants.len() < cfg_min
                            {
                                m.phase = MatchPhase::Waiting;
                            }
                            WorldChangeAction::LeftWaiting {
                                match_id: mid,
                                world_name: m.world_name.clone(),
                                cage_clear,
                                empty_now: m.participants.is_empty(),
                            }
                        } else if m.phase.is_active()
                            && m.participant(uuid).is_some_and(|p| p.alive)
                        {
                            WorldChangeAction::EliminateActive
                        } else {
                            st.player_match.remove(&uuid);
                            WorldChangeAction::CleanOnly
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
                    WorldChangeAction::CleanOnly
                } else {
                    WorldChangeAction::None
                }
            } else if st.pool.owns_world(from_world) || st.world_match.contains_key(from_world) {
                WorldChangeAction::CleanOnly
            } else {
                WorldChangeAction::None
            }
        };

        match action {
            WorldChangeAction::None => {}
            WorldChangeAction::LeftWaiting {
                match_id,
                world_name,
                cage_clear,
                empty_now,
            } => {
                if !cage_clear.is_empty() {
                    server.set_blocks_batch(&world_name, &cage_clear);
                }
                self.reset_player_state(server, uuid);
                if empty_now {
                    self.finalize_match_if_empty_waiting(server, match_id);
                } else {
                    self.refresh_match_scoreboards(server, match_id);
                }
            }
            WorldChangeAction::EliminateActive => {
                self.eliminate_player_internal(
                    server,
                    uuid,
                    None,
                    DamageCause::Custom,
                    false,
                    false,
                    true,
                );
                {
                    let mut st = self.state.lock();
                    st.player_match.remove(&uuid);
                    st.pending_respawn.remove(&uuid);
                }
                self.reset_player_state(server, uuid);
            }
            WorldChangeAction::CleanOnly => {
                self.reset_player_state(server, uuid);
            }
        }
    }

    // ---- Sidebar Scoreboard ----

    pub fn refresh_match_scoreboards(&self, server: &dyn ServerHandle, match_id: MatchId) {
        let lang = server.language();
        let cfg = self.config.read().clone();

        let snapshot = {
            let st = self.state.lock();
            let Some(m) = st.matches.get(&match_id) else {
                return;
            };
            let participants: Vec<(Uuid, u32, SkywarsKit)> = m
                .participants
                .iter()
                .map(|p| (p.uuid, p.kills, p.kit))
                .collect();
            (
                m.world_name.clone(),
                m.mode,
                m.template.display_name.clone(),
                m.phase.clone(),
                m.participants.len(),
                m.alive_count(),
                participants,
                m.all_viewers(),
            )
        };

        let (world_name, mode, map_name, phase, total_players, alive_count, participants, viewers) =
            snapshot;
        let title = lang.tr("§b§l空岛战争", "§b§lSKYWARS");

        let event_line = match phase {
            MatchPhase::Waiting => lang
                .tr("§7状态：§e等待玩家...", "§7Status: §eWaiting...")
                .to_string(),
            MatchPhase::Countdown { ticks_remaining } => {
                let s = ticks_remaining.div_ceil(20);
                if lang.is_en() {
                    format!("§7Starting: §a{s}s")
                } else {
                    format!("§7倒计时：§a{s}秒")
                }
            }
            MatchPhase::Active {
                elapsed_ticks,
                refill_1_done,
                refill_2_done,
                doom_started,
            } => {
                let elapsed_secs = elapsed_ticks / 20;
                if !refill_1_done {
                    let rem = cfg.refill_1_seconds.saturating_sub(elapsed_secs);
                    let mmss = i18n::format_duration_mmss(rem);
                    if lang.is_en() {
                        format!("§7Refill 1: §a{mmss}")
                    } else {
                        format!("§7首次刷新：§a{mmss}")
                    }
                } else if !refill_2_done {
                    let rem = cfg.refill_2_seconds.saturating_sub(elapsed_secs);
                    let mmss = i18n::format_duration_mmss(rem);
                    if lang.is_en() {
                        format!("§7Refill 2: §e{mmss}")
                    } else {
                        format!("§7二次刷新：§e{mmss}")
                    }
                } else if !doom_started {
                    let rem = cfg.doom_seconds.saturating_sub(elapsed_secs);
                    let mmss = i18n::format_duration_mmss(rem);
                    if lang.is_en() {
                        format!("§7Doom: §c{mmss}")
                    } else {
                        format!("§7末日降临：§c{mmss}")
                    }
                } else {
                    let rem = cfg.max_match_seconds.saturating_sub(elapsed_secs);
                    let mmss = i18n::format_duration_mmss(rem);
                    if lang.is_en() {
                        format!("§4Doom Active: §f{mmss}")
                    } else {
                        format!("§4末日缩圈：§f{mmss}")
                    }
                }
            }
            MatchPhase::Ending { .. } => {
                lang.tr("§7状态：§a对局已结束", "§7Status: §aEnded").to_string()
            }
        };

        for viewer in viewers {
            if server.player_world(viewer).as_deref() != Some(world_name.as_str()) {
                continue;
            }
            let (my_kills, my_kit) = participants
                .iter()
                .find(|(u, _, _)| *u == viewer)
                .map(|(_, k, kit)| (*k, *kit))
                .unwrap_or_else(|| (0, self.storage.selected_kit(viewer)));

            let players_line = if phase.is_waiting_or_countdown() {
                if lang.is_en() {
                    format!("§7Players: §a{total_players}/{}", cfg.max_players)
                } else {
                    format!("§7人数：§a{total_players}/{}", cfg.max_players)
                }
            } else if lang.is_en() {
                format!("§7Players Left: §a{alive_count}")
            } else {
                format!("§7存活人数：§a{alive_count}")
            };

            let kills_line = if lang.is_en() {
                format!("§7Kills: §e{my_kills}")
            } else {
                format!("§7击杀：§e{my_kills}")
            };
            let kit_line = if lang.is_en() {
                format!("§7Kit: §b{}", my_kit.display_name(lang))
            } else {
                format!("§7职业：§b{}", my_kit.display_name(lang))
            };
            let mode_line = if lang.is_en() {
                format!("§7Mode: §e{}", mode.short_label(lang))
            } else {
                format!("§7模式：§e{}", mode.short_label(lang))
            };
            let map_line = if lang.is_en() {
                format!("§7Map: §f{map_name}")
            } else {
                format!("§7地图：§f{map_name}")
            };

            let lines = vec![
                "§1".to_string(),
                event_line.clone(),
                "§2".to_string(),
                players_line,
                kills_line,
                kit_line,
                "§3".to_string(),
                mode_line,
                map_line,
                "§4".to_string(),
                cfg.scoreboard_footer.clone(),
            ];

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

    /// Cleanly tears down all matches, closes all open GUIs, restores hidden pairs, and unloads
    /// empty pooled worlds on plugin shutdown.
    pub fn shutdown_all(&self, server: &dyn ServerHandle) {
        for uuid in self.open_selectors.write().drain() {
            server.close_window(uuid, SKYWARS_SELECTOR_WINDOW_ID);
        }
        for uuid in self.open_kit_guis.write().drain() {
            server.close_window(uuid, SKYWARS_KIT_WINDOW_ID);
        }
        for uuid in self.open_perk_guis.write().drain() {
            server.close_window(uuid, SKYWARS_PERK_WINDOW_ID);
        }
        for (uuid, _) in self.open_spectator_tps.write().drain() {
            server.close_window(uuid, SKYWARS_SPECTATOR_TP_WINDOW_ID);
        }

        let match_ids: Vec<MatchId> = self.state.lock().matches.keys().copied().collect();
        for mid in match_ids {
            self.finalize_match(server, mid);
        }

        {
            let mut st = self.state.lock();
            st.pending_respawn.clear();
            st.pool.unload_all_empty(server);
        }

        let remaining_hidden: Vec<(Uuid, Uuid)> =
            self.spectator_hidden_pairs.lock().drain().collect();
        for (viewer, target) in remaining_hidden {
            let _ = server.set_player_hidden(viewer, target, false);
        }
        self.last_scoreboard.clear();
    }
}

// ---- Cross-DSO `SkywarsApi` Implementation ----

impl SkywarsApi for SkywarsRuntime {
    fn is_in_skywars(&self, uuid: Uuid) -> bool {
        SkywarsRuntime::is_in_skywars(self, uuid)
    }

    fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
        SkywarsRuntime::is_in_active_skywars(self, uuid)
    }

    fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        SkywarsRuntime::player_match_world(self, uuid)
    }

    fn live_counts(&self) -> (usize, usize) {
        SkywarsRuntime::live_counts(self)
    }

    fn mode_live_counts(&self, mode_key: &str) -> usize {
        SkywarsMode::parse(mode_key).map_or(0, |mode| self.mode_player_count(mode))
    }

    fn join_mode(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        mode_key: &str,
    ) -> bool {
        let Some(mode) = SkywarsMode::parse(mode_key) else {
            return false;
        };
        self.join_skywars_mode(server, services, uuid, mode)
    }

    fn open_mode_selector(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.open_mode_selector_gui(server, uuid)
    }

    fn open_kit_selector(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.open_kit_selector_gui(server, uuid)
    }

    fn open_perk_manager(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.open_perk_manager_gui(server, uuid)
    }

    fn player_wins_and_kills(&self, uuid: Uuid) -> (u32, u32) {
        self.storage.wins_and_kills(uuid)
    }
}
