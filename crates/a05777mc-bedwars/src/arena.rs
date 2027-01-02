//! Single-arena runtime state machine, generator/phase progression, combat/bed-break,
//! map-block protection, O(changes) rollback, and live sidebar/tablist rendering.

pub use crate::shop::BEDWARS_SPECTATOR_TP_WINDOW_ID;

use crate::shop::{
    build_shop_categories_localized, check_permanent_gear_guard, consume_currency,
    count_currency_with_cursor, deliver_paid_shop_item, enchant_player_swords,
    equip_spectator_hotbar, equip_team_armor_with_prot, execute_approved_shop_purchase,
    give_currency_chunks, grant_spawn_kit_with_upgrades, is_category_tab_slot,
    is_locked_bedwars_item, open_quick_buy_editor_gui_state, open_shop_gui,
    play_shop_feedback_sound, update_shop_gui, validate_shop_purchase_def, OpenShopView,
    PlayerGearState, QUICK_BUY_EDITOR_WINDOW_ID, SHOP_WINDOW_ID, UPGRADES_WINDOW_ID,
};
use crate::special_items::{
    absorb_water_around_tracked, block_overlaps_any_player, detonate_explosion_v2_tracked,
    is_solid_collision, look_vector, plan_popup_tower_blocks, point_in_expanded_player_aabb,
    tick_bridge_eggs_v2_tracked, ActiveArenaMob, ActiveBedbugSnowball, ActiveBridgeEgg,
    ActiveDragon, ActiveEnderPearl, ActiveFireball, ActivePopupTower, ActiveTntFuse,
    ArenaBlockTracker, ArenaMobKind, ExplosionKind,
};
use crate::stats::FileStatsStorage;
use crate::upgrades::{
    can_commit_prepared_upgrade, commit_prepared_upgrade, commit_trap_trigger, open_upgrades_gui,
    prepare_team_upgrade, update_upgrades_gui, upgrade_id_for_slot, PendingTrapTrigger,
    PreparedUpgrade, TeamUpgradesState,
};
use chrono::Utc;
use parking_lot::{Mutex, RwLock};
use a05777mc_bedwars_api::{
    ArenaConfig, ArenaId, ArenaSnapshot, ArenaState, BedwarsArenaResetEvent,
    BedwarsArenaStateChangeEvent, BedwarsBedBreakEvent, BedwarsGameEndEvent,
    BedwarsGameStartEvent, BedwarsGeneratorUpgradeEvent, BedwarsGlobalConfig,
    BedwarsPlayerKillEvent, BedwarsPlayerLeaveArenaEvent, BedwarsPlayerRespawnEvent,
    BedwarsPlayerStats, BedwarsTeamEliminatedEvent, CosmeticHook, Currency, CustomTrapHandler,
    ForgeRatesOverride, GamePhase, GeneratorType, KillCause, PartyHook, PlaceholderProvider,
    ScoreboardProvider, ShopCategoryProvider, ShopItemDef, SpecialItemHandler, SpecialItemKind,
    StatsStorageBackend, TeamColor, TeamSnapshot, TeamUpgradeHandler,
};
use a05777mc_plugin::{
    DamageCause, ReplayApi, ReplayParticipantSeed, ServerHandle, ServiceRegistry, SocialApi,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatColor, ChatComponent, Direction, EntityId, GameMode, HologramSpec,
    ItemStack, Location, NpcSpec, ServerLanguage,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use uuid::Uuid;

/// Potion effect IDs used by BedWars items, upgrades, traps, and addons that must be cleared on
/// death, arena leave, join, and reset (also explicitly removed for `MockServerHandle` tests).
const BEDWARS_POTION_EFFECT_IDS: [i8; 9] = [1, 2, 3, 4, 8, 10, 14, 15, 22];
/// Server window ID for native 3×3 Crafting Table windows (`a05777mc_server::WINDOW_ID_CRAFTING_TABLE`).
const WINDOW_ID_CRAFTING_TABLE: u8 = 52;
/// Server window ID for native Enchanting Table windows (`a05777mc_server::WINDOW_ID_ENCHANTING_TABLE`).
const WINDOW_ID_ENCHANTING_TABLE: u8 = 53;
/// Server window ID for native Anvil windows (`a05777mc_server::WINDOW_ID_ANVIL`).
const WINDOW_ID_ANVIL: u8 = 54;
/// Vanilla block ID for Crafting Table (`minecraft:crafting_table`).
const BLOCK_CRAFTING_TABLE: u16 = 58;
/// Vanilla block ID for Enchanting Table (`minecraft:enchanting_table`).
const BLOCK_ENCHANTING_TABLE: u16 = 116;
/// Vanilla block ID for Anvil (`minecraft:anvil`).
const BLOCK_ANVIL: u16 = 145;

fn clear_player_potion_effects(server: &dyn ServerHandle, uuid: Uuid) {
    server.clear_potion_effects(uuid);
    for effect_id in BEDWARS_POTION_EFFECT_IDS {
        server.remove_potion_effect(uuid, effect_id);
    }
}

/// Shared extension hooks registered through [`a05777mc_bedwars_api::BedwarsApi`].
pub struct ExtensionHooks {
    pub shop_items: Vec<ShopItemDef>,
    pub arena_shop_items: Vec<(Vec<String>, ShopItemDef)>,
    pub shop_categories: Vec<Arc<dyn ShopCategoryProvider>>,
    pub team_upgrades: Vec<Arc<dyn TeamUpgradeHandler>>,
    pub trap_handlers: Vec<Arc<dyn CustomTrapHandler>>,
    pub special_item_handlers: Vec<Arc<dyn SpecialItemHandler>>,
    pub cosmetics: Vec<Arc<dyn CosmeticHook>>,
    pub scoreboard_provider: Option<Arc<dyn ScoreboardProvider>>,
    pub placeholder_providers: Vec<Arc<dyn PlaceholderProvider>>,
    pub party_hook: Option<Arc<dyn PartyHook>>,
    pub services: Option<Arc<ServiceRegistry>>,
    pub stats_storage: Arc<dyn StatsStorageBackend>,
    pub stats_io_lock: Mutex<()>,
}

impl ExtensionHooks {
    /// Creates default hooks backed by [`FileStatsStorage`].
    pub fn new(default_storage: Arc<FileStatsStorage>) -> Self {
        Self {
            shop_items: Vec::new(),
            arena_shop_items: Vec::new(),
            shop_categories: Vec::new(),
            team_upgrades: Vec::new(),
            trap_handlers: Vec::new(),
            special_item_handlers: Vec::new(),
            cosmetics: Vec::new(),
            scoreboard_provider: None,
            placeholder_providers: Vec::new(),
            party_hook: None,
            services: None,
            stats_storage: default_storage as Arc<dyn StatsStorageBackend>,
            stats_io_lock: Mutex::new(()),
        }
    }

    /// Returns `true` if a [`ReplayApi`] service is registered in `services`.
    pub fn has_replay_api(&self) -> bool {
        self.services
            .as_ref()
            .is_some_and(|s| s.get::<Arc<dyn ReplayApi>>().is_some())
    }

    /// Returns the registered [`SocialApi`] service, if any.
    pub fn social_api(&self) -> Option<Arc<dyn SocialApi>> {
        self.services
            .as_ref()
            .and_then(|s| s.get::<Arc<dyn SocialApi>>())
    }

    /// Atomically updates and saves stats for `uuid` across concurrent arenas.
    pub fn update_stats<F>(&self, uuid: Uuid, username: &str, f: F) -> anyhow::Result<BedwarsPlayerStats>
    where
        F: FnOnce(&mut BedwarsPlayerStats),
    {
        let _guard = self.stats_io_lock.lock();
        let mut stats = self.stats_storage.load_stats(uuid, username)?;
        f(&mut stats);
        self.stats_storage.save_stats(&stats)?;
        Ok(stats)
    }

    /// Returns global shop items combined with arena-scoped items enabled for `arena_id`.
    pub fn shop_items_for_arena(&self, arena_id: &str) -> Vec<ShopItemDef> {
        let mut items = self.shop_items.clone();
        for (arena_ids, def) in &self.arena_shop_items {
            if arena_ids.iter().any(|id| id.eq_ignore_ascii_case(arena_id)) {
                items.push(def.clone());
            }
        }
        items
    }
}

/// Interactive NPC role within an arena.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ArenaNpcRole {
    ItemShop,
    TeamUpgrades,
}

#[derive(Clone, Debug)]
struct MatchPlayerState {
    uuid: Uuid,
    username: String,
    team: Option<TeamColor>,
    alive: bool,
    spectator: bool,
    gear: PlayerGearState,
    respawn_ticks_left: Option<u64>,
    last_damager: Option<(Uuid, u64)>,
    trap_immune_ticks: u64,
    invis_ticks_left: u64,
    spawn_protection_ticks: u32,
    last_invis_pos: Option<(f64, f64, f64)>,
    kills: u32,
    final_kills: u32,
    beds_broken: u32,
    loss_recorded: bool,
}

#[derive(Clone, Debug)]
struct TeamRuntime {
    color: TeamColor,
    bed_foot: BlockPos,
    bed_head: BlockPos,
    bed_foot_orig: BlockState,
    bed_head_orig: BlockState,
    spawn: Location,
    forge: Location,
    shop_npc: Location,
    upgrade_npc: Location,
    bed_alive: bool,
    eliminated: bool,
    upgrades: TeamUpgradesState,
    forge_override: Option<ForgeRatesOverride>,
    forge_iron_secs: u64,
    forge_gold_secs: u64,
    forge_emerald_secs: u64,
    forge_iron_ticks: u64,
    forge_gold_ticks: u64,
    forge_emerald_ticks: u64,
    trap_cooldown_ticks: u64,
}

#[derive(Clone, Debug)]
struct DiamondEmeraldGenRuntime {
    gen_type: GeneratorType,
    location: Location,
    initial_tier: u8,
    tier: u8,
    last_rendered_tier: u8,
    countdown_secs: u64,
    hologram_ids: Vec<EntityId>,
}

/// Candidate generator resource spawn collected under lock so `BedwarsGeneratorSpawnEvent`
/// can fire outside `Mutex<ArenaRuntime>`.
#[derive(Clone, Debug)]
pub struct PendingGeneratorSpawn {
    pub arena_id: String,
    pub world: String,
    pub generator_type: GeneratorType,
    pub team: Option<TeamColor>,
    pub location: Location,
    pub item: ItemStack,
    pub nearby_recipients: Vec<Uuid>,
}

/// Per-player cached sidebar `(title, lines)` used to suppress redundant scoreboard packets.
pub type SidebarCache = Arc<Mutex<HashMap<Uuid, (String, Vec<String>)>>>;

/// Snapshot batch prepared under lock so custom `ScoreboardProvider::build_sidebar` can execute
/// outside `Mutex<ArenaRuntime>`.
#[derive(Clone)]
pub struct ScoreboardRenderBatch {
    pub arena_id: String,
    pub snapshot: ArenaSnapshot,
    pub state: ArenaState,
    pub phase: GamePhase,
    pub players: Vec<(Uuid, Option<TeamColor>, u32, u32, u32)>,
    pub custom_provider: Option<Arc<dyn ScoreboardProvider>>,
    pub last_rendered_sidebar: SidebarCache,
}

/// Outcome of validating a block break under arena lock.
pub enum BlockBreakPlan {
    Reject,
    AllowPlaced,
    NeedsBedEvent(BedBreakCandidate),
}

/// Custom team upgrade hook invocation returned after committing under arena lock.
pub struct CommittedUpgradeHook {
    pub handler: Arc<dyn TeamUpgradeHandler>,
    pub level: u8,
    pub team_players: Vec<Uuid>,
}

/// Plan returned by [`ArenaRuntime::prepare_block_break`] when breaking a bed requires an external event.
pub struct BedBreakCandidate {
    pub event: BedwarsBedBreakEvent,
    pub team: TeamColor,
}

/// Action plan for placing a special tactical block (`AutoTnt`, `PopupTower`, `Sponge`).
pub enum BlockPlaceOutcome {
    Allowed,
    Rejected,
    NeedsSpecialEvent {
        kind: SpecialItemKind,
        pos: BlockPos,
        block_loc: Location,
        prev_state: BlockState,
    },
}

/// Plan returned by [`ArenaRuntime::prepare_special_interact`].
pub struct PreparedSpecialInteract {
    pub arena_id: String,
    pub team: TeamColor,
    pub location: Location,
    pub held_slot: u8,
}

/// Outcome of validating a ground item pickup inside an arena.
pub enum PickupPlan {
    Cancel,
    Allow(Vec<Uuid>),
}

/// Action plan for clicking a slot inside the Shop / Upgrades / Quick Buy chest GUI.
pub enum InventoryClickPlan {
    Handled(bool),
    ShopPurchase {
        arena_id: String,
        item_id: String,
        display_name: String,
        currency: Currency,
        cost: u8,
        expected_pickaxe_tier: u8,
        expected_axe_tier: u8,
        target_hotbar: Option<u8>,
    },
    QuickBuyShiftToggle {
        arena_id: String,
        team: TeamColor,
        username: String,
        gear: PlayerGearState,
        category_id: String,
        slot_idx: usize,
        item_id: String,
        display_name: String,
    },
    UpgradePurchase {
        arena_id: String,
        team: TeamColor,
        plan: PreparedUpgrade,
    },
    QuickBuyClick {
        arena_id: String,
        team: TeamColor,
        username: String,
        gear: PlayerGearState,
        slot_idx: usize,
        selected_item_id: Option<String>,
        page: usize,
    },
}

/// Outcome of phase-1 shop purchase commit under arena lock so custom
/// [`ShopCategoryProvider::on_purchase`] callbacks always execute outside the arena mutex.
pub enum ShopPurchaseCommitPlan {
    /// Purchase finished (committed or rejected) atomically under lock.
    Completed(bool),
    /// Currency has been deducted after all lock-side checks; invoke custom providers outside lock,
    /// then either refresh shop (`Ok(true)`), refund (`Err`), or deliver built-in item (`Ok(false)`).
    NeedsCustomProviders {
        arena_id: String,
        def: ShopItemDef,
        providers: Vec<Arc<dyn ShopCategoryProvider>>,
    },
}

/// Reconnect reservation stored when a player disconnects mid-match.
#[derive(Clone, Debug)]
pub struct DisconnectedPlayer {
    pub arena_id: ArenaId,
    pub username: String,
    pub team: TeamColor,
    pub gear: PlayerGearState,
    pub kills: u32,
    pub final_kills: u32,
    pub beds_broken: u32,
    pub loss_recorded: bool,
    pub was_alive_at_disconnect: bool,
    pub expires_at_tick: u64,
}

/// Side effects collected while mutating [`ArenaRuntime`] so [`crate::manager::BedwarsManager`]
/// can execute them after dropping the arena lock (preventing re-entrant lock deadlocks).
pub enum DeferredEffect {
    TransferWorld {
        uuid: Uuid,
        world: String,
        location: Location,
        gamemode: Option<GameMode>,
        clear_inv: bool,
        health: Option<(f32, i32)>,
        grant_kit: Option<(TeamColor, PlayerGearState, u8, u8)>,
        equip_spectator_items: bool,
        arena_id: Option<ArenaId>,
        only_in_lobby_state: bool,
        seq: u64,
    },
    ReturnToLobby {
        uuid: Uuid,
        fallback_world: String,
        fallback_location: Location,
        seq: u64,
    },
    ReplayStart {
        mode: String,
        arena_world: String,
        template_dir: String,
        map_name: String,
        participants: Vec<ReplayParticipantSeed>,
    },
    ReplayBlockChange {
        arena_world: String,
        pos: BlockPos,
        old_state: BlockState,
        new_state: BlockState,
    },
    ReplayCustomEvent {
        arena_world: String,
        kind: &'static str,
        actor: Option<Uuid>,
        target: Option<Uuid>,
        detail: String,
    },
    ReplayFinish {
        arena_world: String,
        winner_summary: String,
    },
    ReplayAbort {
        arena_world: String,
    },
    DamagePlayer {
        uuid: Uuid,
        amount: f32,
        attacker: Option<Uuid>,
        cause: DamageCause,
    },
    CosmeticKill {
        hook: Arc<dyn CosmeticHook>,
        arena_id: ArenaId,
        killer: Uuid,
        victim: Uuid,
        loc: Location,
        is_final: bool,
    },
    CosmeticBedBreak {
        hook: Arc<dyn CosmeticHook>,
        arena_id: ArenaId,
        breaker: Uuid,
        team: TeamColor,
        loc: Location,
    },
    CosmeticVictory {
        hook: Arc<dyn CosmeticHook>,
        arena_id: ArenaId,
        winners: Vec<Uuid>,
        world: String,
    },
    ArenaStateChange(BedwarsArenaStateChangeEvent),
    GameStart(BedwarsGameStartEvent),
    GameEnd(BedwarsGameEndEvent),
    PlayerLeave(BedwarsPlayerLeaveArenaEvent),
    PlayerKill(BedwarsPlayerKillEvent),
    PlayerRespawn(BedwarsPlayerRespawnEvent),
    TeamEliminated(BedwarsTeamEliminatedEvent),
    GeneratorUpgrade(BedwarsGeneratorUpgradeEvent),
    ArenaReset(BedwarsArenaResetEvent),
}

/// Number of consecutive idle ticks (120 seconds at 20 Hz) before an empty loaded arena
/// despawns static entities, unloads its world, and shrinks transient collections.
pub const IDLE_WORLD_UNLOAD_TICKS: u64 = 2_400;

/// Complete runtime instance for a single BedWars arena.
pub struct ArenaRuntime {
    pub config: ArenaConfig,
    pub state: ArenaState,
    pub phase: GamePhase,
    world_loaded: bool,
    tick_counter: u64,
    idle_ticks: u64,
    phase_offset: u64,
    dirty_membership: bool,
    dirty_snapshot: bool,
    last_indexed_players: Vec<(Uuid, Option<TeamColor>)>,
    last_indexed_disconnected: Vec<Uuid>,
    last_rendered_sidebar: SidebarCache,
    match_elapsed_secs: u64,
    countdown_secs: Option<u64>,
    ending_secs_left: u64,
    diamond_tier: u8,
    emerald_tier: u8,
    started_solo_debug: bool,
    players: HashMap<Uuid, MatchPlayerState>,
    spectators: HashSet<Uuid>,
    /// Active `(alive_viewer, permanent_spectator)` visibility-hidden pairs maintained so
    /// Adventure-mode permanent spectators are completely invisible to alive players.
    spectator_hidden_pairs: HashSet<(Uuid, Uuid)>,
    disconnected: HashMap<Uuid, DisconnectedPlayer>,
    teams: HashMap<TeamColor, TeamRuntime>,
    generators: Vec<DiamondEmeraldGenRuntime>,
    npc_roles: HashMap<EntityId, (ArenaNpcRole, Location)>,
    npc_holograms: Vec<Vec<EntityId>>,
    spawned_entities: HashSet<EntityId>,
    open_guis: HashMap<Uuid, OpenShopView>,
    block_tracker: ArenaBlockTracker,
    active_fireballs: Vec<ActiveFireball>,
    last_fireball_tick: HashMap<Uuid, u64>,
    active_tnts: Vec<ActiveTntFuse>,
    active_pearls: Vec<ActiveEnderPearl>,
    active_eggs: Vec<ActiveBridgeEgg>,
    active_towers: Vec<ActivePopupTower>,
    active_sponges: Vec<(BlockPos, u32)>,
    water_sources: HashSet<BlockPos>,
    managed_water_blocks: HashMap<BlockPos, u8>,
    pending_water_spread: VecDeque<(BlockPos, u8)>,
    active_bedbugs: Vec<ActiveBedbugSnowball>,
    active_mobs: Vec<ActiveArenaMob>,
    active_dragons: Vec<ActiveDragon>,
    forge_split_eids: HashMap<EntityId, (TeamColor, i8)>,
    last_shout_tick: HashMap<Uuid, u64>,
    replay_recording_active: bool,
    transfer_epoch_bumps: Vec<Uuid>,
    pending_effects: Vec<DeferredEffect>,
}

impl ArenaRuntime {
    /// Creates a new [`ArenaRuntime`] in `Waiting` (or `Disabled` if `config.enabled == false`).
    pub fn new(config: ArenaConfig) -> Self {
        let state = if config.enabled {
            ArenaState::Waiting
        } else {
            ArenaState::Disabled
        };
        Self {
            config,
            state,
            phase: GamePhase::Initial,
            world_loaded: false,
            tick_counter: 0,
            idle_ticks: 0,
            phase_offset: 0,
            dirty_membership: true,
            dirty_snapshot: true,
            last_indexed_players: Vec::new(),
            last_indexed_disconnected: Vec::new(),
            last_rendered_sidebar: Arc::new(Mutex::new(HashMap::new())),
            match_elapsed_secs: 0,
            countdown_secs: None,
            ending_secs_left: 0,
            diamond_tier: 1,
            emerald_tier: 1,
            started_solo_debug: false,
            players: HashMap::new(),
            spectators: HashSet::new(),
            spectator_hidden_pairs: HashSet::new(),
            disconnected: HashMap::new(),
            teams: HashMap::new(),
            generators: Vec::new(),
            npc_roles: HashMap::new(),
            npc_holograms: Vec::new(),
            spawned_entities: HashSet::new(),
            open_guis: HashMap::new(),
            block_tracker: ArenaBlockTracker::new(),
            active_fireballs: Vec::new(),
            last_fireball_tick: HashMap::new(),
            active_tnts: Vec::new(),
            active_pearls: Vec::new(),
            active_eggs: Vec::new(),
            active_towers: Vec::new(),
            active_sponges: Vec::new(),
            water_sources: HashSet::new(),
            managed_water_blocks: HashMap::new(),
            pending_water_spread: VecDeque::new(),
            active_bedbugs: Vec::new(),
            active_mobs: Vec::new(),
            active_dragons: Vec::new(),
            forge_split_eids: HashMap::new(),
            last_shout_tick: HashMap::new(),
            replay_recording_active: false,
            transfer_epoch_bumps: Vec::new(),
            pending_effects: Vec::new(),
        }
    }

    fn push_replay_block_change(
        &mut self,
        pos: BlockPos,
        old_state: BlockState,
        new_state: BlockState,
    ) {
        if self.replay_recording_active && old_state != new_state {
            self.pending_effects.push(DeferredEffect::ReplayBlockChange {
                arena_world: self.config.world_name.clone(),
                pos,
                old_state,
                new_state,
            });
        }
    }

    fn push_replay_custom_event(
        &mut self,
        kind: &'static str,
        actor: Option<Uuid>,
        target: Option<Uuid>,
        detail: impl Into<String>,
    ) {
        if self.replay_recording_active {
            self.pending_effects.push(DeferredEffect::ReplayCustomEvent {
                arena_world: self.config.world_name.clone(),
                kind,
                actor,
                target,
                detail: detail.into(),
            });
        }
    }

    /// Drains all deferred external callbacks/transfers accumulated during locked mutation.
    pub fn take_effects(&mut self) -> Vec<DeferredEffect> {
        std::mem::take(&mut self.pending_effects)
    }

    /// Drains player UUIDs whose in-world teleports should invalidate earlier queued `TransferWorld`s.
    pub fn take_transfer_epoch_bumps(&mut self) -> Vec<Uuid> {
        std::mem::take(&mut self.transfer_epoch_bumps)
    }

    /// Sets this arena's 1 Hz stagger phase offset (`0..20`).
    pub fn set_phase_offset(&mut self, offset: u64) {
        self.phase_offset = offset % 20;
    }

    /// Returns this arena's 1 Hz stagger phase offset (`0..20`).
    pub fn phase_offset(&self) -> u64 {
        self.phase_offset
    }

    #[inline]
    pub(crate) fn mark_membership_dirty(&mut self) {
        self.dirty_membership = true;
        self.dirty_snapshot = true;
    }

    #[inline]
    pub(crate) fn mark_snapshot_dirty(&mut self) {
        self.dirty_snapshot = true;
    }

    pub(crate) fn take_dirty_flags(&mut self) -> (bool, bool) {
        let m = self.dirty_membership;
        let s = self.dirty_snapshot;
        self.dirty_membership = false;
        self.dirty_snapshot = false;
        (m, s)
    }

    pub(crate) fn take_last_indexed(&mut self) -> (Vec<(Uuid, Option<TeamColor>)>, Vec<Uuid>) {
        (
            std::mem::take(&mut self.last_indexed_players),
            std::mem::take(&mut self.last_indexed_disconnected),
        )
    }

    pub(crate) fn set_last_indexed(
        &mut self,
        players: Vec<(Uuid, Option<TeamColor>)>,
        disconnected: Vec<Uuid>,
    ) {
        self.last_indexed_players = players;
        self.last_indexed_disconnected = disconnected;
    }

    /// Returns `true` if `uuid` is a currently alive, non-spectator combatant in this arena.
    pub fn is_alive_player(&self, uuid: Uuid) -> bool {
        !self.spectators.contains(&uuid)
            && self
                .players
                .get(&uuid)
                .is_some_and(|p| p.alive && !p.spectator)
    }

    /// Returns the arena's spectator spawn location (falling back to waiting lobby).
    pub fn spectator_spawn_location(&self) -> Location {
        self.config
            .spectator_spawn
            .unwrap_or(self.config.waiting_lobby)
            .to_location()
    }

    /// Returns all active player and spectator UUIDs in this arena with their assigned team.
    pub fn player_assignments(&self) -> Vec<(Uuid, Option<TeamColor>)> {
        let mut out: Vec<(Uuid, Option<TeamColor>)> = self
            .players
            .values()
            .map(|p| (p.uuid, p.team))
            .collect();
        for &spec in &self.spectators {
            if !self.players.contains_key(&spec) {
                out.push((spec, None));
            }
        }
        out
    }

    /// Returns all UUIDs currently holding an active reconnect reservation in this arena.
    pub fn disconnected_uuids(&self) -> Vec<Uuid> {
        self.disconnected.keys().copied().collect()
    }

    /// Ensures the arena world is lazily loaded and original bed block states + NPCs/holograms exist.
    pub fn ensure_world_ready(
        &mut self,
        config_root: &Path,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.idle_ticks = 0;
        if !self.world_loaded {
            if !server.world_names().contains(&self.config.world_name) {
                let raw_dir = Path::new(&self.config.world_dir);
                let resolved_dir = if raw_dir.is_absolute() {
                    raw_dir.to_path_buf()
                } else {
                    config_root.join(raw_dir)
                };
                server.load_world_readonly(&self.config.world_name, &resolved_dir, "empty")?;
            }
            self.world_loaded = true;
        }
        if self.teams.is_empty() {
            self.init_teams_and_entities(server);
        }
        Ok(())
    }

    /// Returns `true` when this arena has no active state, players, timers, or deferred effects.
    pub fn is_idle(&self) -> bool {
        matches!(self.state, ArenaState::Waiting | ArenaState::Disabled)
            && self.players.is_empty()
            && self.spectators.is_empty()
            && self.disconnected.is_empty()
            && self.active_fireballs.is_empty()
            && self.active_tnts.is_empty()
            && self.active_pearls.is_empty()
            && self.active_eggs.is_empty()
            && self.active_towers.is_empty()
            && self.active_sponges.is_empty()
            && self.pending_water_spread.is_empty()
            && self.active_bedbugs.is_empty()
            && self.active_mobs.is_empty()
            && self.active_dragons.is_empty()
            && self.pending_effects.is_empty()
    }

    /// Advances the internal tick counter for an idle arena without cloning snapshots.
    pub fn bump_idle_tick(&mut self) {
        self.tick_counter += 1;
    }

    /// Advances an idle arena by 1 tick; after [`IDLE_WORLD_UNLOAD_TICKS`] (120s) of being empty
    /// with a loaded world, despawns static NPCs/holograms, unloads the world, and shrinks maps.
    pub fn tick_idle(&mut self, server: &dyn ServerHandle) {
        self.tick_counter += 1;
        if !self.world_loaded {
            return;
        }
        self.idle_ticks += 1;
        if self.idle_ticks >= IDLE_WORLD_UNLOAD_TICKS {
            self.despawn_static_entities(server);
            let _ = server.unload_world(&self.config.world_name);
            self.world_loaded = false;
            self.idle_ticks = 0;
            self.teams.clear();
            self.generators.clear();
            self.shrink_transient_collections();
        }
    }

    fn shrink_transient_collections(&mut self) {
        self.players.clear();
        self.players.shrink_to(0);
        self.spectators.clear();
        self.spectators.shrink_to(0);
        self.spectator_hidden_pairs.clear();
        self.spectator_hidden_pairs.shrink_to(0);
        self.disconnected.clear();
        self.disconnected.shrink_to(0);
        self.teams.shrink_to(0);
        self.generators.shrink_to(0);
        self.npc_roles.clear();
        self.npc_roles.shrink_to(0);
        self.npc_holograms.clear();
        self.npc_holograms.shrink_to(0);
        self.spawned_entities.clear();
        self.spawned_entities.shrink_to(0);
        self.open_guis.clear();
        self.open_guis.shrink_to(0);
        self.block_tracker.shrink_to_zero();
        self.active_fireballs.clear();
        self.active_fireballs.shrink_to(0);
        self.last_fireball_tick.clear();
        self.last_fireball_tick.shrink_to(0);
        self.active_tnts.clear();
        self.active_tnts.shrink_to(0);
        self.active_pearls.clear();
        self.active_pearls.shrink_to(0);
        self.active_eggs.clear();
        self.active_eggs.shrink_to(0);
        self.active_towers.clear();
        self.active_towers.shrink_to(0);
        self.active_sponges.clear();
        self.active_sponges.shrink_to(0);
        self.water_sources.clear();
        self.water_sources.shrink_to(0);
        self.managed_water_blocks.clear();
        self.managed_water_blocks.shrink_to(0);
        self.pending_water_spread.clear();
        self.pending_water_spread.shrink_to(0);
        self.active_bedbugs.clear();
        self.active_bedbugs.shrink_to(0);
        self.active_mobs.clear();
        self.active_mobs.shrink_to(0);
        self.active_dragons.clear();
        self.active_dragons.shrink_to(0);
        self.forge_split_eids.clear();
        self.forge_split_eids.shrink_to(0);
        self.last_shout_tick.clear();
        self.last_shout_tick.shrink_to(0);
        let mut sb = self.last_rendered_sidebar.lock();
        sb.clear();
        sb.shrink_to(0);
    }

    fn init_teams_and_entities(&mut self, server: &dyn ServerHandle) {
        let world = self.config.world_name.clone();
        self.teams.clear();
        for team_cfg in &self.config.teams {
            let bed_foot = team_cfg.bed_foot.to_block_pos();
            let bed_head = team_cfg.bed_head.to_block_pos();
            let bed_foot_orig = server.get_block_in(&world, bed_foot);
            let bed_head_orig = server.get_block_in(&world, bed_head);

            let shop_loc = team_cfg.shop_npc.to_location();
            let upg_loc = team_cfg.upgrade_npc.to_location();

            self.teams.insert(
                team_cfg.color,
                TeamRuntime {
                    color: team_cfg.color,
                    bed_foot,
                    bed_head,
                    bed_foot_orig,
                    bed_head_orig,
                    spawn: team_cfg.spawn.to_location(),
                    forge: team_cfg.forge.to_location(),
                    shop_npc: shop_loc,
                    upgrade_npc: upg_loc,
                    bed_alive: true,
                    eliminated: false,
                    upgrades: TeamUpgradesState::default(),
                    forge_override: None,
                    forge_iron_secs: 0,
                    forge_gold_secs: 0,
                    forge_emerald_secs: 0,
                    forge_iron_ticks: 0,
                    forge_gold_ticks: 0,
                    forge_emerald_ticks: 0,
                    trap_cooldown_ticks: 0,
                },
            );

            let lang = server.language();
            let shop_title = lang.tr("§e§l物品商店", "§e§lITEM SHOP");
            let shop_subtitle = lang.tr("§7右键打开商店", "§7Right-click to open");
            let upg_title = lang.tr("§b§l团队升级", "§b§lTEAM UPGRADES");
            let upg_subtitle = lang.tr("§7右键打开升级与陷阱", "§7Right-click for upgrades");

            let (shop_skin_val, shop_skin_sig) = crate::npc_skins::item_shop_skin();
            let mut shop_spec = NpcSpec::new(
                format!("bw:{}:shop:{}", self.config.id, team_cfg.color.display_name()),
                shop_title,
                &world,
                shop_loc,
            );
            shop_spec.skin_value = Some(shop_skin_val.to_string());
            shop_spec.skin_signature = Some(shop_skin_sig.to_string());
            let shop_id = server.spawn_npc(shop_spec);
            self.npc_roles
                .insert(shop_id, (ArenaNpcRole::ItemShop, shop_loc));
            let shop_holo_loc = Location::new(shop_loc.x, shop_loc.y + 2.2, shop_loc.z, 0.0, 0.0, false);
            let shop_holo_ids = server.spawn_hologram(HologramSpec::new(
                format!(
                    "bw:{}:shop_holo:{}",
                    self.config.id,
                    team_cfg.color.display_name()
                ),
                &world,
                shop_holo_loc,
                vec![shop_title.to_string(), shop_subtitle.to_string()],
            ));
            if !shop_holo_ids.is_empty() {
                self.npc_holograms.push(shop_holo_ids);
            }

            let (upg_skin_val, upg_skin_sig) = crate::npc_skins::team_upgrades_skin();
            let mut upg_spec = NpcSpec::new(
                format!(
                    "bw:{}:upgrade:{}",
                    self.config.id,
                    team_cfg.color.display_name()
                ),
                upg_title,
                &world,
                upg_loc,
            );
            upg_spec.skin_value = Some(upg_skin_val.to_string());
            upg_spec.skin_signature = Some(upg_skin_sig.to_string());
            let upg_id = server.spawn_npc(upg_spec);
            self.npc_roles
                .insert(upg_id, (ArenaNpcRole::TeamUpgrades, upg_loc));
            let upg_holo_loc = Location::new(upg_loc.x, upg_loc.y + 2.2, upg_loc.z, 0.0, 0.0, false);
            let upg_holo_ids = server.spawn_hologram(HologramSpec::new(
                format!(
                    "bw:{}:upgrade_holo:{}",
                    self.config.id,
                    team_cfg.color.display_name()
                ),
                &world,
                upg_holo_loc,
                vec![upg_title.to_string(), upg_subtitle.to_string()],
            ));
            if !upg_holo_ids.is_empty() {
                self.npc_holograms.push(upg_holo_ids);
            }
        }

        let lang = server.language();
        self.generators.clear();
        for (idx, d) in self.config.diamond_generators.iter().enumerate() {
            let init_tier = d.tier_override.unwrap_or(1).max(1);
            let countdown = generator_period_secs(GeneratorType::Diamond, init_tier);
            let lines = generator_hologram_lines(GeneratorType::Diamond, init_tier, countdown, lang);
            let loc = d.to_location();
            let holo_loc = Location::new(loc.x, loc.y + 2.2, loc.z, 0.0, 0.0, false);
            let holo_ids = server.spawn_hologram(HologramSpec::new(
                format!("bw:{}:diamond:{idx}", self.config.id),
                &world,
                holo_loc,
                lines.to_vec(),
            ));
            self.generators.push(DiamondEmeraldGenRuntime {
                gen_type: GeneratorType::Diamond,
                location: loc,
                initial_tier: init_tier,
                tier: init_tier,
                last_rendered_tier: init_tier,
                countdown_secs: countdown,
                hologram_ids: holo_ids,
            });
        }
        for (idx, e) in self.config.emerald_generators.iter().enumerate() {
            let init_tier = e.tier_override.unwrap_or(1).max(1);
            let countdown = generator_period_secs(GeneratorType::Emerald, init_tier);
            let lines = generator_hologram_lines(GeneratorType::Emerald, init_tier, countdown, lang);
            let loc = e.to_location();
            let holo_loc = Location::new(loc.x, loc.y + 2.2, loc.z, 0.0, 0.0, false);
            let holo_ids = server.spawn_hologram(HologramSpec::new(
                format!("bw:{}:emerald:{idx}", self.config.id),
                &world,
                holo_loc,
                lines.to_vec(),
            ));
            self.generators.push(DiamondEmeraldGenRuntime {
                gen_type: GeneratorType::Emerald,
                location: loc,
                initial_tier: init_tier,
                tier: init_tier,
                last_rendered_tier: init_tier,
                countdown_secs: countdown,
                hologram_ids: holo_ids,
            });
        }
        self.mark_snapshot_dirty();
    }

    /// Returns a live [`ArenaSnapshot`] of this arena.
    pub fn snapshot(&self, schedule: &a05777mc_bedwars_api::PhaseScheduleConfig) -> ArenaSnapshot {
        let mut team_snaps: Vec<TeamSnapshot> = if self.teams.is_empty() {
            self.config
                .teams
                .iter()
                .map(|t| TeamSnapshot {
                    color: t.color,
                    alive_players: Vec::new(),
                    total_players: Vec::new(),
                    bed_alive: true,
                    eliminated: false,
                    forge_level: 0,
                    sharpness: 0,
                    protection: 0,
                    haste: 0,
                    heal_pool: false,
                    dragon_buff: false,
                    trap_queue: Vec::new(),
                })
                .collect()
        } else {
            self.teams
                .values()
                .map(|t| {
                    let total_players: Vec<Uuid> = self
                        .players
                        .values()
                        .filter(|p| p.team == Some(t.color))
                        .map(|p| p.uuid)
                        .collect();
                    let alive_players: Vec<Uuid> = self
                        .players
                        .values()
                        .filter(|p| p.team == Some(t.color) && !p.spectator)
                        .map(|p| p.uuid)
                        .collect();
                    TeamSnapshot {
                        color: t.color,
                        alive_players,
                        total_players,
                        bed_alive: t.bed_alive,
                        eliminated: t.eliminated,
                        forge_level: t.upgrades.iron_forge,
                        sharpness: t.upgrades.sharpness,
                        protection: t.upgrades.reinforced_armor,
                        haste: t.upgrades.maniac_miner,
                        heal_pool: t.upgrades.heal_pool,
                        dragon_buff: t.upgrades.dragon_buff,
                        trap_queue: t.upgrades.trap_queue.clone(),
                    }
                })
                .collect()
        };
        team_snaps.sort_by_key(|t| t.color);

        ArenaSnapshot {
            id: self.config.id.clone(),
            display_name: self.config.display_name.clone(),
            mode: self.config.mode.clone(),
            state: self.state,
            phase: self.phase,
            phase_remaining_secs: self.next_phase_remaining_secs(schedule),
            countdown_secs: self.countdown_secs,
            player_count: self.players.len(),
            max_players: self.config.max_players,
            spectator_count: self.spectators.len(),
            teams: team_snaps,
        }
    }

    fn next_phase_remaining_secs(&self, schedule: &a05777mc_bedwars_api::PhaseScheduleConfig) -> u64 {
        let target = match self.phase {
            GamePhase::Initial => schedule.diamond_ii_secs,
            GamePhase::DiamondII => schedule.emerald_ii_secs,
            GamePhase::EmeraldII => schedule.diamond_iii_secs,
            GamePhase::DiamondIII => schedule.emerald_iii_secs,
            GamePhase::EmeraldIII => schedule.bed_destruction_secs,
            GamePhase::BedDestruction => schedule.sudden_death_secs,
            GamePhase::SuddenDeath | GamePhase::GameEnd => schedule.game_over_secs,
        };
        target.saturating_sub(self.match_elapsed_secs)
    }

    /// Returns `true` if `uuid` is playing or spectating in this arena.
    pub fn contains_player(&self, uuid: Uuid) -> bool {
        self.players.contains_key(&uuid) || self.spectators.contains(&uuid)
    }

    /// Returns the assigned [`TeamColor`] for `uuid`.
    pub fn player_team(&self, uuid: Uuid) -> Option<TeamColor> {
        self.players.get(&uuid).and_then(|p| p.team)
    }

    /// Returns the [`ArenaNpcRole`] if `entity_id` belongs to an NPC in this arena.
    pub fn npc_role(&self, entity_id: EntityId) -> Option<ArenaNpcRole> {
        self.npc_roles.get(&entity_id).map(|(role, _)| *role)
    }

    /// Returns `(role, location)` if `entity_id` belongs to an NPC in this arena.
    pub fn npc_info(&self, entity_id: EntityId) -> Option<(ArenaNpcRole, Location)> {
        self.npc_roles.get(&entity_id).copied()
    }

    /// Returns `true` if `player_uuid` is within `max_dist` blocks of any arena team NPC
    /// matching `role_filter` (or any shop/upgrade NPC if `None`).
    pub fn is_near_npc(
        &self,
        player_uuid: Uuid,
        role_filter: Option<ArenaNpcRole>,
        max_dist: f64,
        server: &dyn ServerHandle,
    ) -> bool {
        let Some(snap) = server.get_player(player_uuid) else {
            return false;
        };
        if snap.world != self.config.world_name {
            return false;
        }
        let max_sq = max_dist * max_dist;
        for &(role, loc) in self.npc_roles.values() {
            if role_filter.is_some_and(|r| r != role) {
                continue;
            }
            if snap.location.distance_squared(&loc) <= max_sq {
                return true;
            }
        }
        for team in self.teams.values() {
            if role_filter.is_none_or(|r| r == ArenaNpcRole::ItemShop)
                && snap.location.distance_squared(&team.shop_npc) <= max_sq
            {
                return true;
            }
            if role_filter.is_none_or(|r| r == ArenaNpcRole::TeamUpgrades)
                && snap.location.distance_squared(&team.upgrade_npc) <= max_sq
            {
                return true;
            }
        }
        false
    }

    /// Records combat credit (`victim` last damaged by `attacker`) for external addons (e.g. custom kill attribution).
    pub fn record_combat_credit(&mut self, victim: Uuid, attacker: Uuid) {
        if self.state != ArenaState::Playing || victim == attacker {
            return;
        }
        let att_team = match self.players.get(&attacker) {
            Some(a) if !a.spectator => a.team,
            _ => return,
        };
        if let Some(v) = self.players.get_mut(&victim) {
            if !v.spectator && v.alive && (att_team.is_none() || v.team != att_team) {
                v.last_damager = Some((attacker, self.tick_counter));
            }
        }
    }

    /// Returns `true` if placing a block at `pos` is forbidden (out-of-bounds or protected zone).
    pub fn is_protected_placement(&self, pos: BlockPos) -> bool {
        !self.is_within_bounds(pos) || self.is_in_protected_zone(pos)
    }

    /// Checks and records `/bw shout` 60-second cooldown for `player_uuid`.
    /// Returns `Ok(())` if allowed, or `Err(remaining_secs)` if still on cooldown.
    pub fn check_and_record_shout_cooldown(&mut self, player_uuid: Uuid) -> Result<(), u64> {
        const SHOUT_COOLDOWN_TICKS: u64 = 60 * 20;
        if let Some(&last_tick) = self.last_shout_tick.get(&player_uuid) {
            let elapsed = self.tick_counter.saturating_sub(last_tick);
            if elapsed < SHOUT_COOLDOWN_TICKS {
                let rem_secs = (SHOUT_COOLDOWN_TICKS - elapsed).div_ceil(20);
                return Err(rem_secs);
            }
        }
        self.last_shout_tick.insert(player_uuid, self.tick_counter);
        Ok(())
    }

    /// Records a team forge dropped item entity ID and exact spawned count so only genuine
    /// team forge drops split on pickup and merged stacks can never duplicate currency.
    pub fn record_forge_split_entity(&mut self, entity_id: EntityId, team: TeamColor, count: i8) {
        if entity_id.0 != 0 && count > 0 {
            self.forge_split_eids.insert(entity_id, (team, count));
        }
    }

    /// Returns `true` if `player_uuid` is currently on the 10-tick Fireball throw cooldown.
    pub fn is_fireball_on_cooldown(&self, player_uuid: Uuid) -> bool {
        self.last_fireball_tick
            .get(&player_uuid)
            .is_some_and(|&t| self.tick_counter.saturating_sub(t) < 10)
    }

    /// Returns any pending reconnect reservation for `uuid`.
    pub fn has_reconnect(&self, uuid: Uuid) -> bool {
        self.disconnected.contains_key(&uuid)
    }

    /// Returns `true` if `uuid` is currently spectating this arena (either dedicated or eliminated).
    pub fn is_spectator(&self, uuid: Uuid) -> bool {
        self.spectators.contains(&uuid)
            || self.players.get(&uuid).is_some_and(|p| p.spectator)
    }

    /// Hides a permanent soft-spectator from every non-permanent-spectator participant in this arena.
    fn hide_spectator_from_alive_players(&mut self, spectator: Uuid, server: &dyn ServerHandle) {
        let viewers: Vec<Uuid> = self
            .players
            .values()
            .filter(|p| p.uuid != spectator && !p.spectator)
            .map(|p| p.uuid)
            .collect();
        for viewer in viewers {
            if self.spectator_hidden_pairs.insert((viewer, spectator)) {
                let _ = server.set_player_hidden(viewer, spectator, true);
            }
        }
    }

    /// Hides every permanent soft-spectator in this arena from `viewer` (e.g. on join/start/respawn).
    fn hide_all_permanent_spectators_from(&mut self, viewer: Uuid, server: &dyn ServerHandle) {
        let specs: Vec<Uuid> = self
            .spectators
            .iter()
            .copied()
            .chain(
                self.players
                    .values()
                    .filter(|p| p.spectator)
                    .map(|p| p.uuid),
            )
            .filter(|&s| s != viewer)
            .collect();
        for spec in specs {
            if self.spectator_hidden_pairs.insert((viewer, spec)) {
                let _ = server.set_player_hidden(viewer, spec, true);
            }
        }
    }

    /// Reveals previously hidden permanent spectators to `viewer` when `viewer` becomes a permanent spectator.
    fn unhide_spectators_for_viewer(&mut self, viewer: Uuid, server: &dyn ServerHandle) {
        let mut to_unhide = Vec::new();
        self.spectator_hidden_pairs.retain(|&(v, t)| {
            if v == viewer {
                to_unhide.push(t);
                false
            } else {
                true
            }
        });
        for target in to_unhide {
            let _ = server.set_player_hidden(viewer, target, false);
        }
    }

    /// Restores every BedWars-managed hidden-player visibility pair involving `uuid`.
    fn clear_hidden_pairs_for(&mut self, uuid: Uuid, server: &dyn ServerHandle) {
        let mut to_unhide = Vec::new();
        self.spectator_hidden_pairs.retain(|&(v, t)| {
            if v == uuid || t == uuid {
                to_unhide.push((v, t));
                false
            } else {
                true
            }
        });
        for (viewer, target) in to_unhide {
            let _ = server.set_player_hidden(viewer, target, false);
        }
    }

    /// Restores every BedWars-managed hidden-player visibility pair in this arena (used on reset).
    fn clear_all_hidden_pairs(&mut self, server: &dyn ServerHandle) {
        let pairs: Vec<(Uuid, Uuid)> = self.spectator_hidden_pairs.drain().collect();
        for (viewer, target) in pairs {
            let _ = server.set_player_hidden(viewer, target, false);
        }
    }

    /// Returns `(team_color, spawn, forge)` for every configured team.
    pub fn team_spawns_and_forges(&self) -> Vec<(TeamColor, Location, Location)> {
        self.config
            .teams
            .iter()
            .map(|t| (t.color, t.spawn.to_location(), t.forge.to_location()))
            .collect()
    }

    /// Records world entity IDs spawned externally (e.g., generator drops) so reset despawns them.
    pub fn record_spawned_entities(&mut self, entity_ids: &[EntityId]) {
        for &eid in entity_ids {
            if eid.0 != 0 {
                self.spawned_entities.insert(eid);
            }
        }
    }

    /// Despawns arena NPCs and generator holograms (used on plugin disable or arena replacement).
    pub fn despawn_static_entities(&mut self, server: &dyn ServerHandle) {
        for eid in self.npc_roles.keys().copied().collect::<Vec<_>>() {
            if eid.0 != 0 {
                server.despawn_npc(eid);
            }
        }
        self.npc_roles.clear();
        for ids in self.npc_holograms.drain(..) {
            if !ids.is_empty() {
                server.despawn_hologram(&ids);
            }
        }
        for gen_rt in &mut self.generators {
            if !gen_rt.hologram_ids.is_empty() {
                server.despawn_hologram(&gen_rt.hologram_ids);
                gen_rt.hologram_ids.clear();
            }
        }
    }

    /// Validates join eligibility for `slots_needed` player(s) and prepares the arena world
    /// before firing `BedwarsPlayerJoinArenaEvent`.
    pub fn prepare_join_slots(
        &mut self,
        slots_needed: usize,
        config_root: &Path,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if !matches!(self.state, ArenaState::Waiting | ArenaState::Starting) {
            if lang.is_en() {
                anyhow::bail!(
                    "Arena '{}' is not joinable right now (state: {:?})",
                    self.config.id,
                    self.state
                );
            }
            anyhow::bail!("地图 '{}' 当前不可加入（状态：{:?}）", self.config.id, self.state);
        }
        let needed = slots_needed.max(1);
        if self.players.len() + needed > self.config.max_players {
            if needed > 1 {
                if lang.is_en() {
                    anyhow::bail!(
                        "Arena '{}' does not have enough space for your party (needs {needed} slots)",
                        self.config.id
                    );
                }
                anyhow::bail!(
                    "地图 '{}' 剩余空位不足以容纳全队（需要 {needed} 个空位）",
                    self.config.id
                );
            }
            if lang.is_en() {
                anyhow::bail!("Arena '{}' is full", self.config.id);
            }
            anyhow::bail!("地图 '{}' 人数已满", self.config.id);
        }
        self.ensure_world_ready(config_root, server)
    }

    /// Returns `true` if this arena is joinable and has room for `slots_needed` additional players.
    pub fn has_capacity_for(&self, slots_needed: usize) -> bool {
        matches!(self.state, ArenaState::Waiting | ArenaState::Starting)
            && self.players.len() + slots_needed <= self.config.max_players
    }

    /// Validates join eligibility and prepares the arena world before firing `BedwarsPlayerJoinArenaEvent`.
    pub fn prepare_join(
        &mut self,
        config_root: &Path,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.prepare_join_slots(1, config_root, server)
    }

    /// Commits `player_uuid` into the waiting/starting arena lobby after event approval.
    pub fn commit_join(
        &mut self,
        player_uuid: Uuid,
        player_name: &str,
        global: &BedwarsGlobalConfig,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if server.get_player(player_uuid).is_none() {
            if lang.is_en() {
                anyhow::bail!("Player is offline and cannot join arena '{}'", self.config.id);
            }
            anyhow::bail!("玩家已离线，无法加入地图 '{}'", self.config.id);
        }
        if self.players.contains_key(&player_uuid) {
            if lang.is_en() {
                anyhow::bail!("You are already in this BedWars arena");
            }
            anyhow::bail!("你已经在该起床战争房间中");
        }
        if !matches!(self.state, ArenaState::Waiting | ArenaState::Starting) {
            if lang.is_en() {
                anyhow::bail!(
                    "Arena '{}' is not joinable right now (state: {:?})",
                    self.config.id,
                    self.state
                );
            }
            anyhow::bail!("地图 '{}' 当前不可加入（状态：{:?}）", self.config.id, self.state);
        }
        if self.players.len() >= self.config.max_players {
            if lang.is_en() {
                anyhow::bail!("Arena '{}' is full", self.config.id);
            }
            anyhow::bail!("地图 '{}' 人数已满", self.config.id);
        }

        self.force_close_and_clear_inventory(player_uuid, server);
        clear_player_potion_effects(server, player_uuid);
        server.set_player_flight(player_uuid, false, false);
        server.set_invisible(player_uuid, false);
        server.clear_player_ender_chest(player_uuid);
        self.hide_all_permanent_spectators_from(player_uuid, server);

        self.idle_ticks = 0;
        self.players.insert(
            player_uuid,
            MatchPlayerState {
                uuid: player_uuid,
                username: player_name.to_string(),
                team: None,
                alive: true,
                spectator: false,
                gear: PlayerGearState::default(),
                respawn_ticks_left: None,
                last_damager: None,
                trap_immune_ticks: 0,
                invis_ticks_left: 0,
                spawn_protection_ticks: 0,
                last_invis_pos: None,
                kills: 0,
                final_kills: 0,
                beds_broken: 0,
                loss_recorded: false,
            },
        );
        self.mark_membership_dirty();

        self.pending_effects.push(DeferredEffect::TransferWorld {
            uuid: player_uuid,
            world: self.config.world_name.clone(),
            location: self.config.waiting_lobby.to_location(),
            gamemode: Some(GameMode::Adventure),
            clear_inv: true,
            health: Some((20.0, 20)),
            grant_kit: None,
            equip_spectator_items: false,
            arena_id: Some(self.config.id.clone()),
            only_in_lobby_state: true,
            seq: 0,
        });

        let join_msg = if lang.is_en() {
            format!(
                "§e{player_name} has joined (§b{}/{}§e)!",
                self.players.len(),
                self.config.max_players
            )
        } else {
            format!(
                "§e{player_name} 加入了游戏（{}/{}）！",
                self.players.len(),
                self.config.max_players
            )
        };
        self.broadcast_arena_chat(server, ChatComponent::from_legacy_str(&join_msg));

        let min_req = self.config.min_players.max(2);
        let mut started_or_shortened = false;
        if self.state == ArenaState::Waiting && self.players.len() >= min_req {
            self.transition_state(ArenaState::Starting);
            self.countdown_secs = Some(global.countdown_seconds);
            started_or_shortened = true;
        }

        if self.state == ArenaState::Starting
            && self.players.len() >= (self.config.max_players * 3 / 4).max(min_req)
        {
            if let Some(rem) = self.countdown_secs {
                if rem > global.fast_countdown_seconds {
                    self.countdown_secs = Some(global.fast_countdown_seconds);
                    started_or_shortened = true;
                }
            }
        }
        if started_or_shortened {
            if let Some(rem) = self.countdown_secs {
                if rem <= 5 || rem == 10 || rem == 20 {
                    let cd_msg = if lang.is_en() {
                        if rem == 1 {
                            "§eThe game starts in §c1 §esecond!".to_string()
                        } else {
                            format!("§eThe game starts in §c{rem} §eseconds!")
                        }
                    } else {
                        format!("§e游戏将在 §c{rem} §e秒后开始！")
                    };
                    self.broadcast_arena_chat(server, ChatComponent::from_legacy_str(&cd_msg));
                    let pitch = if rem <= 3 { 1.5 } else { 1.0 };
                    for &pid in self.players.keys() {
                        if let Some(snap) = server.get_player(pid) {
                            server.play_sound(pid, "note.pling", snap.location, 1.0, pitch);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Validates spectator eligibility and ensures the target world is ready BEFORE leaving
    /// any previous arena.
    pub fn prepare_spectator(
        &mut self,
        player_uuid: Uuid,
        config_root: &Path,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if server.get_player(player_uuid).is_none() {
            if lang.is_en() {
                anyhow::bail!("Player is offline and cannot spectate arena '{}'", self.config.id);
            }
            anyhow::bail!("玩家已离线，无法观战地图 '{}'", self.config.id);
        }
        if self.disconnected.contains_key(&player_uuid) {
            if lang.is_en() {
                anyhow::bail!(
                    "You have an active reconnect slot in arena '{}' (use /bw rejoin instead)",
                    self.config.id
                );
            }
            anyhow::bail!(
                "你在地图 '{}' 拥有重连保留席位，无法观战该对局（请使用 /bw rejoin 重连）",
                self.config.id
            );
        }
        if matches!(
            self.state,
            ArenaState::Disabled | ArenaState::Restarting | ArenaState::Waiting
        ) {
            if lang.is_en() {
                anyhow::bail!(
                    "Arena '{}' cannot be spectated right now (state: {:?})",
                    self.config.id,
                    self.state
                );
            }
            anyhow::bail!(
                "地图 '{}' 当前不可观战（状态：{:?}）",
                self.config.id,
                self.state
            );
        }
        self.ensure_world_ready(config_root, server)
    }

    /// Adds `player_uuid` as a spectator in this arena, optionally spawning directly at `custom_spawn`.
    pub fn join_spectator_at(
        &mut self,
        player_uuid: Uuid,
        custom_spawn: Option<Location>,
        config_root: &Path,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.prepare_spectator(player_uuid, config_root, server)?;
        let spawn = custom_spawn.unwrap_or_else(|| self.spectator_spawn_location());
        self.force_close_and_clear_inventory(player_uuid, server);
        clear_player_potion_effects(server, player_uuid);
        self.idle_ticks = 0;
        self.spectators.insert(player_uuid);
        // Hide the permanent soft-spectator from every alive player BEFORE world transfer
        // so alive fighters never see a 1-frame visible flash when the spectator arrives!
        self.hide_spectator_from_alive_players(player_uuid, server);
        self.mark_membership_dirty();
        self.refresh_tablist(server);
        self.pending_effects.push(DeferredEffect::TransferWorld {
            uuid: player_uuid,
            world: self.config.world_name.clone(),
            location: spawn,
            gamemode: Some(GameMode::Adventure),
            clear_inv: true,
            health: Some((20.0, 20)),
            grant_kit: None,
            equip_spectator_items: true,
            arena_id: Some(self.config.id.clone()),
            only_in_lobby_state: false,
            seq: 0,
        });
        Ok(())
    }

    /// Adds `player_uuid` as a spectator in this arena at the arena's spectator spawn.
    pub fn join_spectator(
        &mut self,
        player_uuid: Uuid,
        config_root: &Path,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.join_spectator_at(player_uuid, None, config_root, server)
    }

    /// Returns sorted usernames of all currently alive players in this arena.
    pub fn alive_player_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .players
            .values()
            .filter(|p| p.alive && !p.spectator)
            .map(|p| p.username.clone())
            .collect();
        names.sort();
        names
    }

    /// Returns the live arena location of an alive player in this arena, if online in the arena world.
    pub fn alive_player_location(
        &self,
        target_uuid: Uuid,
        server: &dyn ServerHandle,
    ) -> Option<Location> {
        let p = self.players.get(&target_uuid)?;
        if !p.alive || p.spectator {
            return None;
        }
        let snap = server.get_player(target_uuid)?;
        if snap.world != self.config.world_name {
            return None;
        }
        Some(snap.location)
    }

    /// Opens the BedWars Spectator Teleporter Chest GUI (`window_id = 4`) listing every alive player.
    pub fn open_spectator_teleporter(
        &mut self,
        spectator_uuid: Uuid,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if !self.is_spectator(spectator_uuid) {
            anyhow::bail!(
                "{}",
                lang.tr("只有观战者才能打开观战传送菜单", "Only spectators can open the teleporter menu.")
            );
        }
        let mut alive: Vec<(Uuid, String, Option<TeamColor>)> = self
            .players
            .values()
            .filter(|p| p.alive && !p.spectator)
            .map(|p| (p.uuid, p.username.clone(), p.team))
            .collect();
        alive.sort_by(|a, b| a.2.cmp(&b.2).then(a.1.cmp(&b.1)));

        let rows = (alive.len().max(1).div_ceil(9)).clamp(3, 6) as u8;
        let max_slots = usize::from(rows) * 9;
        let mut items: Vec<(usize, ItemStack)> = Vec::with_capacity(alive.len().max(1));
        let mut targets: Vec<(usize, Uuid)> = Vec::with_capacity(alive.len());

        if alive.is_empty() {
            items.push((
                13,
                ItemStack::new(166, 1, 0).with_display(
                    lang.tr("§c暂无存活玩家", "§cNo Alive Players"),
                    [lang.tr(
                        "§7当前对局中没有可传送的存活玩家",
                        "§7There are no alive players to teleport to.",
                    )],
                ),
            ));
        } else {
            for (slot, (target_uuid, username, team_opt)) in
                alive.into_iter().take(max_slots).enumerate()
            {
                let hp = server
                    .get_player(target_uuid)
                    .map(|s| s.health)
                    .unwrap_or(20.0);
                let display_name = match team_opt {
                    Some(team) => format!(
                        "{}[{}] {}",
                        team.color_code(),
                        team.localized_short_code(lang),
                        username
                    ),
                    None => format!("§f{username}"),
                };
                let team_lore = match team_opt {
                    Some(team) => {
                        if lang.is_en() {
                            format!(
                                "§7Team: {}{} Team",
                                team.color_code(),
                                team.localized_display_name(lang)
                            )
                        } else {
                            format!("§7队伍：{}{}", team.color_code(), team.display_name())
                        }
                    }
                    None => lang.tr("§7队伍：无", "§7Team: None").to_string(),
                };
                let hp_lore = if lang.is_en() {
                    format!("§7Health: §c{hp:.1} §4❤")
                } else {
                    format!("§7生命值：§c{hp:.1} §4❤")
                };
                let click_lore = lang
                    .tr("§e点击传送至该玩家", "§eClick to teleport!")
                    .to_string();
                let skull = ItemStack::new(397, 1, 3)
                    .with_display(display_name, [team_lore, hp_lore, click_lore]);
                items.push((slot, skull));
                targets.push((slot, target_uuid));
            }
        }

        let title = ChatComponent::from_legacy_str(lang.tr(
            "§8传送观战玩家",
            "§8Teleport to Player",
        ));
        server.open_chest_gui(
            spectator_uuid,
            BEDWARS_SPECTATOR_TP_WINDOW_ID,
            title,
            rows,
            items,
        );
        self.open_guis
            .insert(spectator_uuid, OpenShopView::SpectatorTeleporter { targets });
        Ok(())
    }

    /// Teleports a spectator directly near an alive target player in this arena.
    pub fn teleport_spectator_to_player(
        &mut self,
        spectator_uuid: Uuid,
        target_uuid: Uuid,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if !self.is_spectator(spectator_uuid) {
            anyhow::bail!(
                "{}",
                lang.tr("只有观战者才能传送观战玩家", "Only spectators can teleport to players.")
            );
        }
        let Some(target) = self.players.get(&target_uuid).cloned() else {
            anyhow::bail!(
                "{}",
                lang.tr("目标玩家不在当前对局中", "Target player is not in this match.")
            );
        };
        if !target.alive || target.spectator {
            if lang.is_en() {
                anyhow::bail!("Player '{}' is not currently alive.", target.username);
            }
            anyhow::bail!("玩家 '{}' 当前未处于存活状态", target.username);
        }
        let Some(snap) = server.get_player(target_uuid) else {
            if lang.is_en() {
                anyhow::bail!("Player '{}' is offline.", target.username);
            }
            anyhow::bail!("玩家 '{}' 已离线", target.username);
        };
        if snap.world != self.config.world_name {
            if lang.is_en() {
                anyhow::bail!("Player '{}' is not currently in this arena world.", target.username);
            }
            anyhow::bail!("玩家 '{}' 当前不在该竞技场世界中", target.username);
        }
        let dest = Location::new(
            snap.location.x,
            snap.location.y + 1.0,
            snap.location.z,
            snap.location.yaw,
            snap.location.pitch,
            false,
        );
        server.anticheat_movement_exempt_ticks(spectator_uuid, 20);
        let _ = server.teleport_player(spectator_uuid, dest);
        let color = target.team.map(|t| t.color_code()).unwrap_or("§f");
        let msg = if lang.is_en() {
            format!("§aTeleported to {color}{}§a!", target.username)
        } else {
            format!("§a已传送至玩家 {color}{}§a！", target.username)
        };
        let _ = server.send_message(spectator_uuid, ChatComponent::from_legacy_str(&msg));
        Ok(())
    }

    /// Teleports a spectator directly near an alive target player matched case-insensitively by username.
    pub fn teleport_spectator_to_name(
        &mut self,
        spectator_uuid: Uuid,
        target_name: &str,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if !self.is_spectator(spectator_uuid) {
            anyhow::bail!(
                "{}",
                lang.tr("只有观战者才能传送观战玩家", "Only spectators can teleport to players.")
            );
        }
        let target_uuid = self
            .players
            .values()
            .find(|p| p.alive && !p.spectator && p.username.eq_ignore_ascii_case(target_name))
            .map(|p| p.uuid)
            .ok_or_else(|| {
                if lang.is_en() {
                    anyhow::anyhow!("No alive player named '{target_name}' found in this arena.")
                } else {
                    anyhow::anyhow!("当前对局中未找到存活的玩家 '{target_name}'")
                }
            })?;
        self.teleport_spectator_to_player(spectator_uuid, target_uuid, server)
    }

    /// Marks `pos` as a plugin/player-placed block so players can break it and reset cleans it up.
    pub fn register_placed_block(&mut self, pos: BlockPos) -> bool {
        self.block_tracker.record_change(pos, BlockState::AIR, true);
        true
    }

    /// Marks `pos` as a plugin/player-placed block, capturing replaceable pre-placement blocks
    /// (water/tall-grass/snow/etc.) from `server` when called prior to replacement while keeping
    /// `BlockState::AIR` rollback semantics when called after placing solid blocks, and draining
    /// any overwritten tracked water source.
    pub fn register_placed_block_with_server(
        &mut self,
        pos: BlockPos,
        server: &dyn ServerHandle,
    ) -> bool {
        let world = self.config.world_name.clone();
        self.register_placed_block_in_world(&world, pos, server);
        true
    }

    /// Registers a batch of plugin/player-placed blocks under a single arena lock acquisition.
    pub fn register_placed_blocks_batch_with_server(
        &mut self,
        positions: &[BlockPos],
        server: &dyn ServerHandle,
    ) {
        if positions.is_empty() {
            return;
        }
        let world = self.config.world_name.clone();
        for &pos in positions {
            self.register_placed_block_in_world(&world, pos, server);
        }
    }

    fn register_placed_block_in_world(
        &mut self,
        world: &str,
        pos: BlockPos,
        server: &dyn ServerHandle,
    ) {
        let current = server.get_block_in(world, pos);
        let original = if matches!(
            current.block_id(),
            0 | 8 | 9 | 10 | 11 | 31 | 32 | 51 | 78 | 106
        ) {
            current
        } else {
            BlockState::AIR
        };
        self.block_tracker.record_change(pos, original, true);
        let removed_source = self.water_sources.remove(&pos);
        let removed_managed = self.managed_water_blocks.remove(&pos).is_some();
        if removed_source || removed_managed {
            self.drain_unfed_water(world, pos, server);
        }
    }

    /// Returns `(team_color, bed_foot, bed_head)` for all active teams whose bed is still alive.
    pub fn team_beds(&self) -> Vec<(TeamColor, BlockPos, BlockPos)> {
        let mut out: Vec<(TeamColor, BlockPos, BlockPos)> = self
            .teams
            .values()
            .filter(|t| !t.eliminated && t.bed_alive)
            .map(|t| (t.color, t.bed_foot, t.bed_head))
            .collect();
        out.sort_by_key(|(c, _, _)| *c);
        out
    }

    /// Overrides the per-team forge spawn intervals, batch amounts, and caps.
    pub fn set_team_forge_rates(&mut self, team: TeamColor, rates: ForgeRatesOverride) -> bool {
        let Some(team_rt) = self.teams.get_mut(&team) else {
            return false;
        };
        team_rt.forge_override = Some(rates);
        team_rt.forge_iron_ticks = 0;
        team_rt.forge_gold_ticks = 0;
        team_rt.forge_emerald_ticks = 0;
        true
    }

    /// Sets a built-in or custom team upgrade level directly on `team`.
    pub fn set_team_upgrade_level(
        &mut self,
        team: TeamColor,
        upgrade_id: &str,
        level: u8,
        server: &dyn ServerHandle,
    ) -> bool {
        let Some(team_rt) = self.teams.get_mut(&team) else {
            return false;
        };
        let mut sharp_applied = None;
        let mut prot_applied = None;
        match upgrade_id {
            "sharpness" => {
                let lvl = level.min(1);
                team_rt.upgrades.sharpness = lvl;
                sharp_applied = (lvl > 0).then_some(lvl);
            }
            "reinforced_armor" | "armor" => {
                let lvl = level.min(4);
                team_rt.upgrades.reinforced_armor = lvl;
                prot_applied = Some(lvl);
            }
            "maniac_miner" | "miner" => {
                team_rt.upgrades.maniac_miner = level.min(2);
                let members: Vec<Uuid> = self
                    .players
                    .values()
                    .filter(|p| p.team == Some(team) && !p.spectator && p.alive)
                    .map(|p| p.uuid)
                    .collect();
                for mate in members {
                    if level == 0 {
                        server.remove_potion_effect(mate, 3);
                    } else {
                        server.add_potion_effect(mate, 3, (level.min(2) - 1) as i8, 20 * 60 * 60);
                    }
                }
            }
            "iron_forge" | "forge" => {
                team_rt.upgrades.iron_forge = level.min(4);
            }
            "heal_pool" => {
                team_rt.upgrades.heal_pool = level > 0;
            }
            "dragon_buff" | "dragon" => {
                team_rt.upgrades.dragon_buff = level > 0;
            }
            other => {
                team_rt
                    .upgrades
                    .custom_levels
                    .insert(other.to_string(), level);
            }
        }
        if let Some(lvl) = sharp_applied {
            let members: Vec<Uuid> = self
                .players
                .values()
                .filter(|p| p.team == Some(team) && !p.spectator && p.alive)
                .map(|p| p.uuid)
                .collect();
            for mate in members {
                enchant_player_swords(server, mate, lvl);
            }
        }
        if let Some(prot) = prot_applied {
            let members: Vec<(Uuid, u8)> = self
                .players
                .values()
                .filter(|p| p.team == Some(team) && !p.spectator && p.alive)
                .map(|p| (p.uuid, p.gear.armor_tier))
                .collect();
            for (mate, armor_tier) in members {
                equip_team_armor_with_prot(server, mate, team, armor_tier, prot);
            }
        }
        self.mark_snapshot_dirty();
        true
    }

    fn close_player_open_gui(&mut self, player_uuid: Uuid, server: &dyn ServerHandle) {
        if let Some(view) = self.open_guis.remove(&player_uuid) {
            let wid = match view {
                OpenShopView::ItemShop { .. } => SHOP_WINDOW_ID,
                OpenShopView::UpgradesShop => UPGRADES_WINDOW_ID,
                OpenShopView::QuickBuyEditor { .. } => QUICK_BUY_EDITOR_WINDOW_ID,
                OpenShopView::SpectatorTeleporter { .. } => BEDWARS_SPECTATOR_TP_WINDOW_ID,
            };
            server.close_window(player_uuid, wid);
        }
    }

    /// Force-closes all open GUI/chest/inventory windows and wipes both inventory and cursor items
    /// (clearing before closing prevents `return_cursor_item` from dropping onto the ground when full,
    /// and clearing after closing wipes anything returned from cursor).
    fn force_close_and_clear_inventory(&mut self, player_uuid: Uuid, server: &dyn ServerHandle) {
        server.clear_inventory(player_uuid);
        self.close_player_open_gui(player_uuid, server);
        server.close_window(player_uuid, 0);
        server.clear_inventory(player_uuid);
    }

    fn record_player_loss_once(
        uuid: Uuid,
        username: &str,
        loss_recorded: &mut bool,
        hooks: &Arc<RwLock<ExtensionHooks>>,
    ) {
        if *loss_recorded {
            return;
        }
        *loss_recorded = true;
        let hooks_guard = hooks.read();
        let _ = hooks_guard.update_stats(uuid, username, |st| {
            st.losses += 1;
            st.games_played += 1;
            st.winstreak = 0;
        });
    }

    fn evict_disconnected_player(
        pid: Uuid,
        mut disc: DisconnectedPlayer,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        clear_player_potion_effects(server, pid);
        server.clear_player_ender_chest(pid);
        Self::record_player_loss_once(pid, &disc.username, &mut disc.loss_recorded, hooks);
    }

    fn clear_player_pearls(&mut self, owner: Uuid, server: &dyn ServerHandle) {
        let world = self.config.world_name.clone();
        self.active_pearls.retain(|pearl| {
            if pearl.owner == owner {
                if pearl.entity_id.0 != 0 {
                    server.despawn_entity(&world, pearl.entity_id);
                }
                false
            } else {
                true
            }
        });
    }

    fn transfer_kill_loot_and_ding(
        &self,
        victim_uuid: Uuid,
        killer_uuid: Uuid,
        server: &dyn ServerHandle,
    ) {
        if let Some(ksnap) = server.get_player(killer_uuid) {
            server.play_sound(killer_uuid, "random.orb", ksnap.location, 1.0, 1.5);
        }
        // Only transfer loot if killer is currently alive and not a spectator
        let killer_alive = self
            .players
            .get(&killer_uuid)
            .is_some_and(|k| k.alive && !k.spectator);
        if !killer_alive {
            return;
        }
        for currency in [
            Currency::Iron,
            Currency::Gold,
            Currency::Diamond,
            Currency::Emerald,
        ] {
            let rem = count_currency_with_cursor(server, victim_uuid, currency);
            if rem > 0 {
                give_currency_chunks(server, killer_uuid, currency, rem);
                let _ = server.send_message(
                    killer_uuid,
                    ChatComponent::from_legacy_str(&format!(
                        "{}+{} {}",
                        currency.color_code(),
                        rem,
                        currency.localized_display_name(server.language())
                    )),
                );
            }
        }
    }

    /// Removes `player_uuid` from the arena and queues return to `lobby_world`.
    pub fn leave_player(
        &mut self,
        player_uuid: Uuid,
        is_disconnect: bool,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        self.leave_player_internal(player_uuid, is_disconnect, !is_disconnect, global, hooks, server);
    }

    /// Removes `player_uuid` from the arena without queueing a return-to-lobby transfer
    /// (used for unmanaged external world departures where the player has already left the world).
    pub fn leave_player_without_transfer(
        &mut self,
        player_uuid: Uuid,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        self.leave_player_internal(player_uuid, false, false, global, hooks, server);
    }

    fn leave_player_internal(
        &mut self,
        player_uuid: Uuid,
        is_disconnect: bool,
        send_to_lobby: bool,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        self.clear_player_pearls(player_uuid, server);
        self.last_rendered_sidebar.lock().remove(&player_uuid);
        if self.spectators.remove(&player_uuid) && !self.players.contains_key(&player_uuid) {
            self.mark_membership_dirty();
            self.force_close_and_clear_inventory(player_uuid, server);
            self.pending_effects.push(DeferredEffect::PlayerLeave(
                BedwarsPlayerLeaveArenaEvent {
                    arena_id: self.config.id.clone(),
                    player_uuid,
                    was_spectator: true,
                },
            ));
            let name = server
                .get_player(player_uuid)
                .map(|s| s.username)
                .unwrap_or_default();
            if !name.is_empty() {
                self.remove_player_tablist_entries(player_uuid, &name, None, server);
            }
            self.clear_hidden_pairs_for(player_uuid, server);
            clear_player_potion_effects(server, player_uuid);
            server.set_player_flight(player_uuid, false, false);
            server.set_invisible(player_uuid, false);
            server.clear_sidebar_scoreboard(player_uuid);
            if send_to_lobby {
                self.queue_send_to_lobby(player_uuid, global, server);
            }
            return;
        }

        let Some(mut player) = self.players.remove(&player_uuid) else {
            self.force_close_and_clear_inventory(player_uuid, server);
            return;
        };
        self.mark_membership_dirty();

        let was_playing = self.state == ArenaState::Playing && !player.spectator;
        let bed_alive = player
            .team
            .and_then(|tc| self.teams.get(&tc))
            .is_some_and(|t| t.bed_alive);
        let is_final_quit = !bed_alive || !is_disconnect;

        // Combat-log anti-exploit: award kill/final-kill & loot (including cursor items) BEFORE clearing inv
        if was_playing && player.alive {
            let credit_ticks = global.kill_credit_seconds * 20;
            let recent_killer = player
                .last_damager
                .filter(|(_, tick)| self.tick_counter.saturating_sub(*tick) <= credit_ticks)
                .map(|(uid, _)| uid);

            if let Some(kid) = recent_killer {
                let killer_info = self
                    .players
                    .get(&kid)
                    .map(|k| (kid, k.username.clone(), k.team));
                if let Some((kid, ref kname, kteam)) = killer_info {
                    self.transfer_kill_loot_and_ding(player_uuid, kid, server);
                    if let Some(k_mut) = self.players.get_mut(&kid) {
                        if is_final_quit {
                            k_mut.final_kills += 1;
                        } else {
                            k_mut.kills += 1;
                        }
                    }
                    {
                        let hooks_guard = hooks.read();
                        let _ = hooks_guard.update_stats(kid, kname, |kst| {
                            if is_final_quit {
                                kst.final_kills += 1;
                                kst.coins += global.rewards.final_kill_coins;
                                kst.add_xp(global.rewards.final_kill_xp);
                            } else {
                                kst.kills += 1;
                                kst.coins += global.rewards.kill_coins;
                                kst.add_xp(global.rewards.kill_xp);
                            }
                        });
                    }
                    let victim_team = player.team.unwrap_or(TeamColor::Red);
                    self.pending_effects
                        .push(DeferredEffect::PlayerKill(BedwarsPlayerKillEvent {
                            arena_id: self.config.id.clone(),
                            victim_uuid: player_uuid,
                            victim_name: player.username.clone(),
                            victim_team,
                            killer_uuid: Some(kid),
                            killer_name: Some(kname.clone()),
                            killer_team: kteam,
                            cause: KillCause::Disconnect,
                            is_final_kill: is_final_quit,
                        }));
                    self.push_replay_custom_event(
                        if is_final_quit { "final_kill" } else { "kill" },
                        Some(kid),
                        Some(player_uuid),
                        "Disconnect",
                    );
                    let msg = format_death_message(
                        &player.username,
                        victim_team,
                        Some((kname.as_str(), kteam)),
                        KillCause::Disconnect,
                        is_final_quit,
                        server.language(),
                    );
                    self.broadcast_arena_chat(server, ChatComponent::from_legacy_str(&msg));
                }
                let hooks_guard = hooks.read();
                let _ = hooks_guard.update_stats(player_uuid, &player.username, |vst| {
                    vst.deaths += 1;
                    if is_final_quit {
                        vst.final_deaths += 1;
                    }
                });
            }
        }

        // Force-close all windows (shop, chests, inventory) and wipe inventory + cursor items
        self.force_close_and_clear_inventory(player_uuid, server);

        // Record loss & winstreak reset for ANY permanent departure during an active match
        // (including respawning players using `/bw leave` to dodge a loss, and final-killed
        // spectators leaving before their team finishes).
        if self.state == ArenaState::Playing && (is_final_quit || player.spectator) {
            Self::record_player_loss_once(
                player_uuid,
                &player.username,
                &mut player.loss_recorded,
                hooks,
            );
        }

        if is_disconnect && was_playing {
            if let Some(team_color) = player.team {
                if self.teams.get(&team_color).is_some_and(|t| t.bed_alive) {
                    self.remove_player_tablist_entries(
                        player_uuid,
                        &player.username,
                        player.team,
                        server,
                    );
                    self.clear_hidden_pairs_for(player_uuid, server);
                    clear_player_potion_effects(server, player_uuid);
                    server.set_player_flight(player_uuid, false, false);
                    server.set_invisible(player_uuid, false);
                    self.disconnected.insert(
                        player_uuid,
                        DisconnectedPlayer {
                            arena_id: self.config.id.clone(),
                            username: player.username.clone(),
                            team: team_color,
                            gear: player.gear.clone(),
                            kills: player.kills,
                            final_kills: player.final_kills,
                            beds_broken: player.beds_broken,
                            loss_recorded: player.loss_recorded,
                            was_alive_at_disconnect: player.alive,
                            expires_at_tick: self.tick_counter + global.reconnect_grace_seconds * 20,
                        },
                    );
                    self.pending_effects.push(DeferredEffect::PlayerLeave(
                        BedwarsPlayerLeaveArenaEvent {
                            arena_id: self.config.id.clone(),
                            player_uuid,
                            was_spectator: false,
                        },
                    ));
                    return;
                }
            }
        }

        self.pending_effects.push(DeferredEffect::PlayerLeave(
            BedwarsPlayerLeaveArenaEvent {
                arena_id: self.config.id.clone(),
                player_uuid,
                was_spectator: player.spectator,
            },
        ));

        self.remove_player_tablist_entries(player_uuid, &player.username, player.team, server);
        self.clear_hidden_pairs_for(player_uuid, server);
        clear_player_potion_effects(server, player_uuid);
        server.set_player_flight(player_uuid, false, false);
        server.set_invisible(player_uuid, false);
        server.clear_sidebar_scoreboard(player_uuid);
        server.clear_player_ender_chest(player_uuid);
        if send_to_lobby {
            self.queue_send_to_lobby(player_uuid, global, server);
        }

        let min_req = self.config.min_players.max(2);
        if self.state == ArenaState::Starting && self.players.len() < min_req {
            self.countdown_secs = None;
            self.transition_state(ArenaState::Waiting);
        } else if self.state == ArenaState::Playing {
            if !player.spectator {
                if let Some(team_color) = player.team {
                    player.spectator = true;
                    self.check_team_elimination_and_victory(team_color, global, hooks, server);
                }
            }
            if self.players.is_empty() && self.disconnected.is_empty() && self.state == ArenaState::Playing {
                self.finish_match(None, global, hooks, server);
            }
        }
    }

    /// Validates an active reconnect reservation before firing `BedwarsReconnectEvent`.
    pub fn prepare_rejoin(
        &self,
        player_uuid: Uuid,
        lang: ServerLanguage,
    ) -> anyhow::Result<TeamColor> {
        if self.state != ArenaState::Playing {
            if lang.is_en() {
                anyhow::bail!("Arena '{}' is not currently in progress", self.config.id);
            }
            anyhow::bail!("地图 '{}' 当前未在进行游戏中", self.config.id);
        }
        let Some(reservation) = self.disconnected.get(&player_uuid) else {
            anyhow::bail!(
                "{}",
                lang.tr("未找到有效的重连保留席位", "No active reconnect slot found")
            );
        };
        if self.tick_counter > reservation.expires_at_tick {
            anyhow::bail!(
                "{}",
                lang.tr("重连保护时间已过期", "Your reconnect window has expired")
            );
        }
        if !self.teams.get(&reservation.team).is_some_and(|t| t.bed_alive) {
            anyhow::bail!(
                "{}",
                lang.tr(
                    "你的床已被摧毁，无法重连复活",
                    "Your bed has been destroyed — you can no longer rejoin"
                )
            );
        }
        Ok(reservation.team)
    }

    /// Completes reconnecting `player_uuid` to their active match slot after event approval.
    /// Applies tool downgrade and places the player into a 5s spectator respawn at team spawn.
    pub fn commit_rejoin(
        &mut self,
        player_uuid: Uuid,
        player_name: &str,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if server.get_player(player_uuid).is_none() {
            if lang.is_en() {
                anyhow::bail!("Player is offline and cannot rejoin arena '{}'", self.config.id);
            }
            anyhow::bail!("玩家已离线，无法重连地图 '{}'", self.config.id);
        }
        if self.state != ArenaState::Playing {
            if lang.is_en() {
                anyhow::bail!("Arena '{}' is not currently in progress", self.config.id);
            }
            anyhow::bail!("地图 '{}' 当前未在进行游戏中", self.config.id);
        }
        let Some(reservation) = self.disconnected.remove(&player_uuid) else {
            anyhow::bail!(
                "{}",
                lang.tr("未找到有效的重连保留席位", "No active reconnect slot found")
            );
        };
        self.mark_membership_dirty();
        if self.tick_counter > reservation.expires_at_tick {
            let team = reservation.team;
            Self::evict_disconnected_player(player_uuid, reservation, hooks, server);
            self.check_team_elimination_and_victory(team, global, hooks, server);
            anyhow::bail!(
                "{}",
                lang.tr("重连保护时间已过期", "Your reconnect window has expired")
            );
        }
        if !self.teams.get(&reservation.team).is_some_and(|t| t.bed_alive) {
            let team = reservation.team;
            Self::evict_disconnected_player(player_uuid, reservation, hooks, server);
            self.check_team_elimination_and_victory(team, global, hooks, server);
            anyhow::bail!(
                "{}",
                lang.tr(
                    "你的床已被摧毁，无法重连复活",
                    "Your bed has been destroyed — you can no longer rejoin"
                )
            );
        }

        let spawn = self
            .teams
            .get(&reservation.team)
            .map(|t| t.spawn)
            .unwrap_or_else(|| self.config.waiting_lobby.to_location());
        let mut gear = reservation.gear.clone();
        if reservation.was_alive_at_disconnect {
            gear.apply_death_downgrade();
        }
        let respawn_ticks = global.respawn_seconds * 20;

        self.force_close_and_clear_inventory(player_uuid, server);
        clear_player_potion_effects(server, player_uuid);
        server.set_player_flight(player_uuid, false, false);
        server.set_invisible(player_uuid, false);
        self.hide_all_permanent_spectators_from(player_uuid, server);

        self.idle_ticks = 0;
        self.players.insert(
            player_uuid,
            MatchPlayerState {
                uuid: player_uuid,
                username: player_name.to_string(),
                team: Some(reservation.team),
                alive: false,
                spectator: false,
                gear,
                respawn_ticks_left: Some(respawn_ticks),
                last_damager: None,
                trap_immune_ticks: 0,
                invis_ticks_left: 0,
                spawn_protection_ticks: 0,
                last_invis_pos: None,
                kills: reservation.kills,
                final_kills: reservation.final_kills,
                beds_broken: reservation.beds_broken,
                loss_recorded: reservation.loss_recorded,
            },
        );
        self.refresh_tablist(server);
        let subtitle = if lang.is_en() {
            format!("§eRespawning in §c{} §eseconds...", global.respawn_seconds)
        } else {
            format!("§e将在 §c{} §e秒后复活...", global.respawn_seconds)
        };
        let _ = server.send_title(
            player_uuid,
            Some(
                ChatComponent::text(lang.tr("重连成功！", "RECONNECTED!"))
                    .color(ChatColor::Green)
                    .bold(true),
            ),
            Some(ChatComponent::from_legacy_str(&subtitle)),
            5,
            30,
            5,
        );
        self.pending_effects.push(DeferredEffect::TransferWorld {
            uuid: player_uuid,
            world: self.config.world_name.clone(),
            location: spawn,
            gamemode: Some(GameMode::Spectator),
            clear_inv: true,
            health: Some((20.0, 20)),
            grant_kit: None,
            equip_spectator_items: false,
            arena_id: Some(self.config.id.clone()),
            only_in_lobby_state: false,
            seq: 0,
        });
        Ok(())
    }

    /// Evacuates all waiting/starting players & spectators, cancels countdowns, and transitions
    /// this arena cleanly to [`ArenaState::Disabled`].
    pub fn disable_from_lobby(
        &mut self,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        if !matches!(self.state, ArenaState::Waiting | ArenaState::Starting) {
            return;
        }
        let lang = server.language();
        self.countdown_secs = None;
        self.broadcast_arena_chat(
            server,
            ChatComponent::from_legacy_str(lang.tr(
                "§c该地图已被管理员禁用，已将你送回大厅。",
                "§cThis arena was disabled by an administrator. Returning you to the lobby.",
            )),
        );
        self.transition_state(ArenaState::Disabled);
        let player_ids: Vec<Uuid> = self.players.keys().copied().collect();
        for pid in player_ids {
            self.leave_player(pid, false, global, hooks, server);
        }
        let spec_ids: Vec<Uuid> = self.spectators.iter().copied().collect();
        for sid in spec_ids {
            self.leave_player(sid, false, global, hooks, server);
        }
    }

    /// Transitions this arena from [`ArenaState::Disabled`] back to [`ArenaState::Waiting`].
    pub fn enable_from_disabled(&mut self) {
        if self.state == ArenaState::Disabled {
            self.transition_state(ArenaState::Waiting);
        }
    }

    /// Forces the arena to start immediately if at least 1 player is present.
    pub fn force_start(
        &mut self,
        config_root: &Path,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if self.players.is_empty() {
            if lang.is_en() {
                anyhow::bail!("Cannot force-start empty arena '{}'", self.config.id);
            }
            anyhow::bail!("无法强制开始空房间 '{}'", self.config.id);
        }
        if !matches!(self.state, ArenaState::Waiting | ArenaState::Starting) {
            if lang.is_en() {
                anyhow::bail!(
                    "Arena '{}' is in state {:?} and cannot be started",
                    self.config.id,
                    self.state
                );
            }
            anyhow::bail!("地图 '{}' 当前状态为 {:?}，无法开始", self.config.id, self.state);
        }
        self.start_match(config_root, hooks, server)?;
        Ok(())
    }

    /// Forces an active arena to end and perform rollback immediately.
    pub fn force_stop(
        &mut self,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        if self.replay_recording_active {
            self.replay_recording_active = false;
            self.pending_effects.push(DeferredEffect::ReplayAbort {
                arena_world: self.config.world_name.clone(),
            });
        }
        if self.state == ArenaState::Playing {
            self.finish_match(None, global, hooks, server);
        }
        self.perform_reset(global, server);
    }

    fn start_match(
        &mut self,
        config_root: &Path,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.ensure_world_ready(config_root, server)?;
        self.transition_state(ArenaState::Playing);
        self.phase = GamePhase::Initial;
        self.countdown_secs = None;
        self.match_elapsed_secs = 0;
        self.diamond_tier = 1;
        self.emerald_tier = 1;
        self.spawned_entities.clear();
        self.forge_split_eids.clear();

        self.assign_teams_party_aware(hooks);
        self.mark_membership_dirty();

        let world = self.config.world_name.clone();
        if hooks.read().has_replay_api() {
            self.replay_recording_active = true;
            let raw_dir = Path::new(&self.config.world_dir);
            let template_dir = if raw_dir.is_absolute() {
                self.config.world_dir.clone()
            } else {
                let candidate = config_root.join(raw_dir);
                if config_root != Path::new(".") && candidate.is_dir() {
                    candidate.display().to_string()
                } else {
                    self.config.world_dir.clone()
                }
            };
            let mut participant_seeds: Vec<ReplayParticipantSeed> = self
                .players
                .values()
                .map(|p| {
                    let (skin_value, skin_signature) = match server.get_player_skin(p.uuid) {
                        Some((val, sig)) => (Some(val), sig),
                        None => (None, None),
                    };
                    ReplayParticipantSeed {
                        uuid: p.uuid,
                        username: p.username.clone(),
                        team: p
                            .team
                            .map(|t| t.localized_display_name(ServerLanguage::En).to_string()),
                        skin_value,
                        skin_signature,
                    }
                })
                .collect();
            participant_seeds.sort_by(|a, b| a.username.cmp(&b.username).then(a.uuid.cmp(&b.uuid)));
            self.pending_effects.push(DeferredEffect::ReplayStart {
                mode: self.config.mode.as_str().to_string(),
                arena_world: world.clone(),
                template_dir,
                map_name: self.config.display_name.clone(),
                participants: participant_seeds,
            });
        } else {
            self.replay_recording_active = false;
        }

        let mut active_teams = Vec::new();
        let team_colors: Vec<TeamColor> = self.teams.keys().copied().collect();

        for color in team_colors {
            let member_count = self
                .players
                .values()
                .filter(|p| p.team == Some(color))
                .count();
            let mut removed_bed: Option<((BlockPos, BlockState), (BlockPos, BlockState))> = None;
            if let Some(team) = self.teams.get_mut(&color) {
                if member_count == 0 {
                    team.bed_alive = false;
                    team.eliminated = true;
                    self.block_tracker
                        .record_change(team.bed_foot, team.bed_foot_orig, false);
                    self.block_tracker
                        .record_change(team.bed_head, team.bed_head_orig, false);
                    removed_bed = Some((
                        (team.bed_foot, team.bed_foot_orig),
                        (team.bed_head, team.bed_head_orig),
                    ));
                    server.set_blocks_batch(
                        &world,
                        &[
                            (team.bed_foot, BlockState::AIR),
                            (team.bed_head, BlockState::AIR),
                        ],
                    );
                } else {
                    team.bed_alive = true;
                    team.eliminated = false;
                    active_teams.push(color);
                }
            }
            if let Some(((foot, foot_orig), (head, head_orig))) = removed_bed {
                self.push_replay_block_change(foot, foot_orig, BlockState::AIR);
                self.push_replay_block_change(head, head_orig, BlockState::AIR);
            }
        }
        active_teams.sort();
        self.started_solo_debug = active_teams.len() <= 1;

        let player_ids: Vec<Uuid> = self.players.keys().copied().collect();
        for pid in &player_ids {
            let Some((team, gear)) = self
                .players
                .get(pid)
                .map(|p| (p.team.unwrap_or(TeamColor::Red), p.gear.clone()))
            else {
                continue;
            };
            let spawn = self
                .teams
                .get(&team)
                .map(|t| t.spawn)
                .unwrap_or_else(|| self.config.waiting_lobby.to_location());
            self.force_close_and_clear_inventory(*pid, server);
            server.set_player_flight(*pid, false, false);
            self.hide_all_permanent_spectators_from(*pid, server);
            if server.player_world(*pid).as_deref() == Some(world.as_str()) {
                self.transfer_epoch_bumps.push(*pid);
                server.anticheat_exempt_ticks(*pid, 60);
                if server.get_player(*pid).is_some_and(|p| p.invisible) {
                    server.set_invisible(*pid, false);
                }
                let _ = server.teleport_player(*pid, spawn);
                let _ = server.set_gamemode(*pid, GameMode::Survival);
                server.set_health(*pid, 20.0, 20);
                grant_spawn_kit_with_upgrades(server, *pid, team, &gear, 0, 0);
            } else {
                // Player has not finished their waiting-lobby TransferWorld yet; supersede it
                // cleanly with a direct match-spawn TransferWorld (HIGHER transfer_seq).
                self.pending_effects.push(DeferredEffect::TransferWorld {
                    uuid: *pid,
                    world: world.clone(),
                    location: spawn,
                    gamemode: Some(GameMode::Survival),
                    clear_inv: true,
                    health: Some((20.0, 20)),
                    grant_kit: Some((team, gear, 0, 0)),
                    equip_spectator_items: false,
                    arena_id: Some(self.config.id.clone()),
                    only_in_lobby_state: false,
                    seq: 0,
                });
            }
            let lang = server.language();
            let _ = server.send_title(
                *pid,
                Some(
                    ChatComponent::text(lang.tr("游戏开始！", "GAME STARTED!"))
                        .color(ChatColor::Green)
                        .bold(true),
                ),
                Some(
                    ChatComponent::text(lang.tr(
                        "保护好你的床，摧毁敌人的床！",
                        "Protect your bed and destroy the enemy beds!",
                    ))
                    .color(ChatColor::Gray),
                ),
                5,
                45,
                10,
            );
        }
        self.broadcast_arena_chat(
            server,
            ChatComponent::from_legacy_str(server.language().tr(
                "§a§l游戏开始！ §7保护好你的床，摧毁敌人的床！",
                "§a§lGAME STARTED! §7Protect your bed and destroy the enemy beds!",
            )),
        );

        self.refresh_tablist(server);
        self.pending_effects
            .push(DeferredEffect::GameStart(BedwarsGameStartEvent {
                arena_id: self.config.id.clone(),
                mode: self.config.mode.clone(),
                teams: active_teams,
                player_count: self.players.len(),
            }));
        Ok(())
    }

    fn assign_teams_party_aware(&mut self, hooks: &Arc<RwLock<ExtensionHooks>>) {
        let mut available_colors: Vec<TeamColor> = self.teams.keys().copied().collect();
        available_colors.sort();
        if available_colors.is_empty() {
            return;
        }

        let (party_hook, social_api) = {
            let g = hooks.read();
            (g.party_hook.clone(), g.social_api())
        };
        let mut unassigned: HashSet<Uuid> = self.players.keys().copied().collect();
        let mut groups: Vec<Vec<Uuid>> = Vec::new();

        let sorted_ids: Vec<Uuid> = {
            let mut ids: Vec<Uuid> = unassigned.iter().copied().collect();
            ids.sort();
            ids
        };

        for pid in sorted_ids {
            if !unassigned.contains(&pid) {
                continue;
            }
            let mut group = vec![pid];
            let members_opt = party_hook
                .as_ref()
                .and_then(|hook| hook.party_members(pid))
                .or_else(|| {
                    social_api
                        .as_ref()
                        .and_then(|social| social.party_of(pid).map(|snap| snap.members))
                });
            if let Some(members) = members_opt {
                for member in members {
                    if member != pid && unassigned.contains(&member) {
                        group.push(member);
                    }
                }
            }
            for m in &group {
                unassigned.remove(m);
            }
            groups.push(group);
        }

        // Assign largest parties first so party members stay together on the least-filled team.
        groups.sort_by_key(|a| std::cmp::Reverse(a.len()));
        let mut team_counts: HashMap<TeamColor, usize> =
            available_colors.iter().map(|&c| (c, 0)).collect();

        for group in groups {
            let team_size = self.config.team_size.max(1);
            if let Some(&best_team) = available_colors
                .iter()
                .filter(|&&c| team_counts[&c] + group.len() <= team_size)
                .min_by_key(|&&c| team_counts[&c])
            {
                for pid in group {
                    if let Some(p) = self.players.get_mut(&pid) {
                        p.team = Some(best_team);
                        *team_counts.get_mut(&best_team).unwrap() += 1;
                    }
                }
            } else {
                for pid in group {
                    let target = *available_colors
                        .iter()
                        .min_by_key(|&&c| team_counts[&c])
                        .unwrap();
                    if let Some(p) = self.players.get_mut(&pid) {
                        p.team = Some(target);
                        *team_counts.get_mut(&target).unwrap() += 1;
                    }
                }
            }
        }

        // Never leave >= 2 players stacked onto a single team with zero opponents.
        let populated = team_counts.values().filter(|&&c| c > 0).count();
        if populated <= 1 && self.players.len() >= 2 && available_colors.len() >= 2 {
            let mut ids: Vec<Uuid> = self.players.keys().copied().collect();
            ids.sort();
            for (idx, pid) in ids.into_iter().enumerate() {
                let color = available_colors[idx % available_colors.len()];
                if let Some(p) = self.players.get_mut(&pid) {
                    p.team = Some(color);
                }
            }
        }
    }

    /// Executes 1-tick (20 Hz) arena updates: respawns, invis expiry & footsteps, flying Fireballs,
    /// Primed TNT, Ender Pearls, Bridge Eggs, progressive Pop-Up Towers, Sponges, bounded Water flow,
    /// Bedbug snowballs, Silverfish/Iron Golem AI, Sudden Death Dragons, Compass tracker, and traps.
    /// Returns pending trap triggers and override-forge spawns whose events fire outside the arena lock.
    pub fn tick_fast(
        &mut self,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> (Vec<PendingTrapTrigger>, Vec<PendingGeneratorSpawn>) {
        self.tick_counter += 1;
        self.idle_ticks = 0;
        if self.state != ArenaState::Playing {
            return (Vec::new(), Vec::new());
        }

        let world = self.config.world_name.clone();

        // 1. Tick player timers (spawn protection, trap immunity, invisibility + footsteps, respawns)
        let mut respawn_ready = Vec::new();
        let emit_footsteps = self.tick_counter.is_multiple_of(6);
        for p in self.players.values_mut() {
            if p.trap_immune_ticks > 0 {
                p.trap_immune_ticks -= 1;
            }
            if p.spawn_protection_ticks > 0 {
                p.spawn_protection_ticks -= 1;
            }
            if p.invis_ticks_left > 0 {
                p.invis_ticks_left -= 1;
                if p.invis_ticks_left == 0 {
                    p.last_invis_pos = None;
                    server.remove_potion_effect(p.uuid, 14);
                    server.set_invisible(p.uuid, false);
                } else if emit_footsteps && p.alive && !p.spectator {
                    if let Some(snap) = server.get_player(p.uuid) {
                        if snap.world == world {
                            let cur = (snap.location.x, snap.location.y, snap.location.z);
                            let moved = p.last_invis_pos.is_some_and(|(ox, _, oz)| {
                                let dx = cur.0 - ox;
                                let dz = cur.2 - oz;
                                dx * dx + dz * dz > 0.0025
                            });
                            p.last_invis_pos = Some(cur);
                            if moved && snap.location.on_ground && !server.is_player_sneaking(p.uuid)
                            {
                                server.spawn_particle(
                                    &world,
                                    28,
                                    Location::new(
                                        snap.location.x,
                                        snap.location.y + 0.05,
                                        snap.location.z,
                                        0.0,
                                        0.0,
                                        true,
                                    ),
                                    (0.15, 0.0, 0.15),
                                    0.0,
                                    1,
                                );
                            }
                        }
                    }
                }
            } else {
                p.last_invis_pos = None;
            }
            if let Some(rem) = p.respawn_ticks_left.as_mut() {
                if *rem == 0 {
                    respawn_ready.push(p.uuid);
                } else {
                    if (*rem).is_multiple_of(20) {
                        let secs = (*rem / 20).max(1);
                        let lang = server.language();
                        let subtitle = if lang.is_en() {
                            if secs == 1 {
                                "§eYou will respawn in §c1 §esecond!".to_string()
                            } else {
                                format!("§eYou will respawn in §c{secs} §eseconds!")
                            }
                        } else {
                            format!("§e将在 §c{secs} §e秒后复活...")
                        };
                        let _ = server.send_title(
                            p.uuid,
                            Some(
                                ChatComponent::text(lang.tr("你阵亡了！", "YOU DIED!"))
                                    .color(ChatColor::Red)
                                    .bold(true),
                            ),
                            Some(ChatComponent::from_legacy_str(&subtitle)),
                            0,
                            25,
                            5,
                        );
                    }
                    *rem -= 1;
                }
            }
        }
        if !respawn_ready.is_empty() {
            self.mark_snapshot_dirty();
        }
        for pid in respawn_ready {
            if let Some((team, gear)) = self.players.get_mut(&pid).map(|p| {
                p.respawn_ticks_left = None;
                p.alive = true;
                p.spectator = false;
                p.spawn_protection_ticks = 40;
                (p.team.unwrap_or(TeamColor::Red), p.gear.clone())
            }) {
                let (spawn, sharp, prot, mm) = self
                    .teams
                    .get(&team)
                    .map(|t| {
                        (
                            t.spawn,
                            t.upgrades.sharpness,
                            t.upgrades.reinforced_armor,
                            t.upgrades.maniac_miner,
                        )
                    })
                    .unwrap_or_else(|| (self.config.waiting_lobby.to_location(), 0, 0, 0));
                self.force_close_and_clear_inventory(pid, server);
                self.transfer_epoch_bumps.push(pid);
                server.anticheat_exempt_ticks(pid, 40);
                server.set_player_flight(pid, false, false);
                if server.get_player(pid).is_some_and(|p| p.invisible) {
                    server.set_invisible(pid, false);
                }
                self.hide_all_permanent_spectators_from(pid, server);
                let _ = server.teleport_player(pid, spawn);
                let _ = server.set_gamemode(pid, GameMode::Survival);
                server.set_health(pid, 20.0, 20);
                grant_spawn_kit_with_upgrades(server, pid, team, &gear, sharp, prot);
                if mm > 0 {
                    server.add_potion_effect(pid, 3, (mm - 1) as i8, 20 * 60 * 60);
                }
                self.pending_effects.push(DeferredEffect::PlayerRespawn(
                    BedwarsPlayerRespawnEvent {
                        arena_id: self.config.id.clone(),
                        player_uuid: pid,
                        team,
                        spawn_location: spawn,
                    },
                ));
            }
        }

        // 2. Tick flying Fireballs
        if !self.active_fireballs.is_empty() {
            self.tick_fireballs(&world, server);
        }

        // 3. Tick Primed TNT entities (gravity, drag, settling, 52-tick fuse)
        if !self.active_tnts.is_empty() {
            self.tick_tnts(&world, server);
        }

        // 4. Tick flying Ender Pearls
        if !self.active_pearls.is_empty() {
            self.tick_pearls(&world, server);
        }

        // 5. Tick Bridge Eggs with arena bounds, protected zones & player AABB avoidance
        if !self.active_eggs.is_empty() {
            let bounds = Some((
                self.config.bounds_min.to_block_pos(),
                self.config.bounds_max.to_block_pos(),
            ));
            let (protected_centers, bed_blocks) = self.protected_zones();
            let player_locs = self.alive_player_locations(&world, server);
            let placed = tick_bridge_eggs_v2_tracked(
                &world,
                &mut self.active_eggs,
                bounds,
                &protected_centers,
                &bed_blocks,
                &player_locs,
                &mut self.block_tracker,
                server,
            );
            for (pos, old_state, new_state) in placed {
                self.push_replay_block_change(pos, old_state, new_state);
            }
        }

        // 6. Tick progressive Pop-Up Towers (3 blocks/tick)
        if !self.active_towers.is_empty() {
            self.tick_popup_towers(&world, server);
        }

        // 7. Tick Sponge auto-removal timers (20 ticks)
        if !self.active_sponges.is_empty() {
            self.tick_sponges(&world, server);
        }

        // 8. Tick bounded 4 Hz Water flow (every 5 ticks)
        if !self.pending_water_spread.is_empty() && self.tick_counter.is_multiple_of(5) {
            self.tick_water_flow(&world, server);
        }

        // 9. Tick Bedbug Snowballs
        if !self.active_bedbugs.is_empty() {
            self.tick_bedbug_snowballs(&world, server);
        }

        // 10. Tick Arena Mobs (Silverfish & Iron Golems)
        if !self.active_mobs.is_empty() {
            self.tick_arena_mobs(&world, server);
        }

        // 11. Tick Sudden Death Ender Dragons
        if !self.active_dragons.is_empty() {
            self.tick_dragons(&world, server);
        }

        // 12. Update Compass Trackers every 10 ticks
        if self.tick_counter.is_multiple_of(10) {
            self.tick_compass_trackers(&world, server);
        }

        // 13. Collect candidate trap triggers (event + custom handler run outside arena lock).
        // Decrement trap cooldowns first and collect ONLY armed teams so arenas without active
        // traps skip `hooks.read()`, `server.get_player()`, and the proximity loop entirely.
        let mut armed_teams: Vec<(TeamColor, Location)> = Vec::new();
        for team_rt in self.teams.values_mut() {
            if team_rt.trap_cooldown_ticks > 0 {
                team_rt.trap_cooldown_ticks -= 1;
            }
            if !team_rt.eliminated
                && team_rt.trap_cooldown_ticks == 0
                && !team_rt.upgrades.trap_queue.is_empty()
            {
                armed_teams.push((
                    team_rt.color,
                    Location::new(
                        f64::from(team_rt.bed_foot.x) + 0.5,
                        f64::from(team_rt.bed_foot.y) + 0.5,
                        f64::from(team_rt.bed_foot.z) + 0.5,
                        0.0,
                        0.0,
                        true,
                    ),
                ));
            }
        }

        let mut trap_candidates = Vec::new();
        if !armed_teams.is_empty() && self.tick_counter.is_multiple_of(4) {
            let mut triggered_teams: HashSet<TeamColor> = HashSet::new();
            let mut custom_traps_cache: Option<Vec<Arc<dyn CustomTrapHandler>>> = None;

            for p in self.players.values() {
                if p.spectator || !p.alive || p.trap_immune_ticks > 0 {
                    continue;
                }
                let Some(snap) = server.get_player(p.uuid) else {
                    continue;
                };
                if snap.world != world {
                    continue;
                }
                let loc = snap.location;
                for &(target_color, bed_loc) in &armed_teams {
                    if Some(target_color) == p.team || triggered_teams.contains(&target_color) {
                        continue;
                    }
                    // Check distance FIRST before collecting defenders or cloning trap handlers.
                    if bed_loc.distance_squared(&loc) > 64.0 {
                        continue;
                    }
                    let defenders: Vec<Uuid> = self
                        .players
                        .values()
                        .filter(|m| m.team == Some(target_color) && !m.spectator)
                        .map(|m| m.uuid)
                        .collect();
                    if defenders.is_empty() {
                        continue;
                    }
                    if let Some(team) = self.teams.get(&target_color) {
                        let trap = team.upgrades.trap_queue[0].clone();
                        let custom_handler = match &trap {
                            a05777mc_bedwars_api::TrapType::Custom(cid) => {
                                let handlers = custom_traps_cache
                                    .get_or_insert_with(|| hooks.read().trap_handlers.clone());
                                handlers.iter().find(|t| t.id() == cid).cloned()
                            }
                            _ => None,
                        };
                        trap_candidates.push(PendingTrapTrigger {
                            arena_id: self.config.id.clone(),
                            target_team: target_color,
                            bed_loc,
                            intruder_uuid: p.uuid,
                            intruder_name: p.username.clone(),
                            intruder_team: p.team,
                            trap,
                            defenders,
                            custom_handler,
                        });
                        triggered_teams.insert(target_color);
                    }
                }
            }
        }

        // 14. Expire stale reconnect reservations: evict ALL expired entries first, then eliminate
        // empty teams and check victory once so simultaneous expiries never crown a phantom winner.
        let mut expired = Vec::new();
        for (&pid, disc) in &self.disconnected {
            if self.tick_counter > disc.expires_at_tick {
                expired.push(pid);
            }
        }
        let mut expired_teams = Vec::new();
        for pid in expired {
            if let Some(disc) = self.disconnected.remove(&pid) {
                self.mark_membership_dirty();
                let team = disc.team;
                Self::evict_disconnected_player(pid, disc, hooks, server);
                if !expired_teams.contains(&team) {
                    expired_teams.push(team);
                }
            }
        }
        if !expired_teams.is_empty() && self.state == ArenaState::Playing {
            if self.players.is_empty() && self.disconnected.is_empty() {
                self.finish_match(None, global, hooks, server);
            } else {
                let mut any_eliminated = false;
                for team in expired_teams {
                    if self.state != ArenaState::Playing {
                        break;
                    }
                    if self.eliminate_team_if_empty(team, global, hooks, server) {
                        any_eliminated = true;
                    }
                }
                if any_eliminated && self.state == ArenaState::Playing {
                    self.check_victory_after_elimination(global, hooks, server);
                }
            }
        }

        // 15. Tick custom per-team forge overrides
        let mut pending_spawns = Vec::new();
        if self
            .teams
            .values()
            .any(|t| !t.eliminated && t.forge_override.is_some())
        {
            self.collect_override_forge_spawns(&mut pending_spawns, server);
        }
        (trap_candidates, pending_spawns)
    }

    fn is_within_expanded_bounds(&self, loc: &Location, pad: f64) -> bool {
        loc.x >= f64::from(self.config.bounds_min.x) - pad
            && loc.x <= f64::from(self.config.bounds_max.x) + pad
            && loc.y >= (f64::from(self.config.bounds_min.y) - pad).min(self.config.void_y - pad)
            && loc.y <= f64::from(self.config.bounds_max.y) + pad
            && loc.z >= f64::from(self.config.bounds_min.z) - pad
            && loc.z <= f64::from(self.config.bounds_max.z) + pad
    }

    fn alive_players_with_teams(&self) -> Vec<(Uuid, Option<TeamColor>)> {
        self.players
            .values()
            .filter(|p| !p.spectator && p.alive)
            .map(|p| (p.uuid, p.team))
            .collect()
    }

    fn alive_player_locations(&self, world: &str, server: &dyn ServerHandle) -> Vec<Location> {
        self.players
            .values()
            .filter(|p| !p.spectator && p.alive)
            .filter_map(|p| {
                server
                    .get_player(p.uuid)
                    .filter(|s| s.world == world)
                    .map(|s| s.location)
            })
            .collect()
    }

    fn tick_fireballs(&mut self, world: &str, server: &dyn ServerHandle) {
        let arena_players = self.alive_players_with_teams();
        let player_snaps: Vec<(Uuid, Option<TeamColor>, Location)> = arena_players
            .iter()
            .filter_map(|&(pid, team)| {
                let snap = server.get_player(pid)?;
                (snap.world == world).then_some((pid, team, snap.location))
            })
            .collect();

        let mut detonations: Vec<(Location, Uuid, TeamColor)> = Vec::new();
        let active = std::mem::take(&mut self.active_fireballs);
        let mut remaining = Vec::with_capacity(active.len());

        for mut fb in active {
            let prev = fb.pos;
            let seg_len = (fb.vx * fb.vx + fb.vy * fb.vy + fb.vz * fb.vz).sqrt();
            let steps = ((seg_len / 0.35).ceil() as usize).max(1);

            let mut impact: Option<Location> = None;
            let mut last_air = prev;

            for step in 1..=steps {
                let frac = step as f64 / steps as f64;
                let sx = prev.x + fb.vx * frac;
                let sy = prev.y + fb.vy * frac;
                let sz = prev.z + fb.vz * frac;
                let bp = BlockPos::new(
                    sx.floor() as i32,
                    sy.floor() as i32,
                    sz.floor() as i32,
                );
                let state = server.get_block_in(world, bp);
                if is_solid_collision(state) {
                    impact = Some(last_air);
                    break;
                }
                // Check alive non-spectator player AABBs expanded by 0.35 blocks
                let mut hit_player = false;
                for &(pid, p_team, ploc) in &player_snaps {
                    if pid == fb.owner && fb.age_ticks < 2 {
                        continue;
                    }
                    if pid != fb.owner && p_team == Some(fb.owner_team) {
                        continue;
                    }
                    if point_in_expanded_player_aabb(sx, sy, sz, &ploc, 0.35) {
                        hit_player = true;
                        break;
                    }
                }
                if hit_player {
                    impact = Some(Location::new(sx, sy, sz, prev.yaw, prev.pitch, false));
                    break;
                }
                last_air = Location::new(sx, sy, sz, prev.yaw, prev.pitch, false);
            }

            if let Some(center) = impact {
                if fb.entity_id.0 != 0 {
                    server.despawn_entity(world, fb.entity_id);
                }
                detonations.push((center, fb.owner, fb.owner_team));
                continue;
            }

            fb.pos = Location::new(
                prev.x + fb.vx,
                prev.y + fb.vy,
                prev.z + fb.vz,
                prev.yaw,
                prev.pitch,
                false,
            );
            fb.age_ticks += 1;
            fb.ticks_remaining = fb.ticks_remaining.saturating_sub(1);

            if fb.ticks_remaining == 0 || !self.is_within_expanded_bounds(&fb.pos, 16.0) {
                if fb.entity_id.0 != 0 {
                    server.despawn_entity(world, fb.entity_id);
                }
                continue;
            }

            if fb.entity_id.0 != 0 {
                server.move_entity(world, fb.entity_id, fb.pos, Some((fb.vx, fb.vy, fb.vz)));
            }
            if fb.age_ticks.is_multiple_of(2) {
                server.spawn_particle(world, 26, fb.pos, (0.06, 0.06, 0.06), 0.01, 2);
            }
            remaining.push(fb);
        }

        self.active_fireballs = remaining;
        for (center, owner, owner_team) in detonations {
            let (pending_dmg, broken_blocks) = detonate_explosion_v2_tracked(
                world,
                center,
                ExplosionKind::Fireball,
                Some(owner),
                Some(owner_team),
                &mut self.block_tracker,
                &arena_players,
                server,
            );
            for (pos, old_state) in broken_blocks {
                self.push_replay_block_change(pos, old_state, BlockState::AIR);
            }
            for (victim, amount, attacker, cause) in pending_dmg {
                self.pending_effects.push(DeferredEffect::DamagePlayer {
                    uuid: victim,
                    amount,
                    attacker,
                    cause,
                });
            }
        }
    }

    fn tick_tnts(&mut self, world: &str, server: &dyn ServerHandle) {
        let arena_players = self.alive_players_with_teams();
        let mut detonated: Vec<(Location, Uuid, TeamColor)> = Vec::new();
        let mut remaining = Vec::with_capacity(self.active_tnts.len());

        for mut tnt in self.active_tnts.drain(..) {
            // Apply gravity, collision settling, and drag (MC 1.8.9 EntityTNTPrimed physics)
            tnt.vy -= 0.04;

            let next_x = tnt.pos.x + tnt.vx;
            let bx = BlockPos::new(
                next_x.floor() as i32,
                tnt.pos.y.floor() as i32,
                tnt.pos.z.floor() as i32,
            );
            if is_solid_collision(server.get_block_in(world, bx)) {
                tnt.vx = 0.0;
            } else {
                tnt.pos.x = next_x;
            }

            let next_z = tnt.pos.z + tnt.vz;
            let bz = BlockPos::new(
                tnt.pos.x.floor() as i32,
                tnt.pos.y.floor() as i32,
                next_z.floor() as i32,
            );
            if is_solid_collision(server.get_block_in(world, bz)) {
                tnt.vz = 0.0;
            } else {
                tnt.pos.z = next_z;
            }

            let next_y = tnt.pos.y + tnt.vy;
            if tnt.vy < 0.0 {
                let by = BlockPos::new(
                    tnt.pos.x.floor() as i32,
                    next_y.floor() as i32,
                    tnt.pos.z.floor() as i32,
                );
                if is_solid_collision(server.get_block_in(world, by)) {
                    tnt.pos.y = f64::from(by.y + 1);
                    tnt.vy = 0.0;
                    tnt.vx *= 0.7;
                    tnt.vz *= 0.7;
                    tnt.pos.on_ground = true;
                } else {
                    tnt.pos.y = next_y;
                    tnt.pos.on_ground = false;
                }
            } else if tnt.vy > 0.0 {
                let by = BlockPos::new(
                    tnt.pos.x.floor() as i32,
                    (next_y + 0.98).floor() as i32,
                    tnt.pos.z.floor() as i32,
                );
                if is_solid_collision(server.get_block_in(world, by)) {
                    tnt.vy = 0.0;
                } else {
                    tnt.pos.y = next_y;
                    tnt.pos.on_ground = false;
                }
            }

            tnt.vx *= 0.98;
            tnt.vy *= 0.98;
            tnt.vz *= 0.98;

            // Despawn silently if TNT falls deep into the void
            if tnt.pos.y < self.config.void_y - 16.0 || tnt.pos.y < 0.0 {
                if tnt.entity_id.0 != 0 {
                    server.despawn_entity(world, tnt.entity_id);
                }
                continue;
            }

            if tnt.ticks_remaining <= 1 {
                if tnt.entity_id.0 != 0 {
                    server.despawn_entity(world, tnt.entity_id);
                }
                let center = Location::new(
                    tnt.pos.x,
                    tnt.pos.y + 0.49,
                    tnt.pos.z,
                    0.0,
                    0.0,
                    tnt.pos.on_ground,
                );
                detonated.push((center, tnt.owner, tnt.owner_team));
            } else {
                tnt.ticks_remaining -= 1;
                if tnt.entity_id.0 != 0 {
                    server.move_entity(
                        world,
                        tnt.entity_id,
                        tnt.pos,
                        Some((tnt.vx, tnt.vy, tnt.vz)),
                    );
                }
                if tnt.ticks_remaining.is_multiple_of(4) {
                    server.spawn_particle(
                        world,
                        11,
                        Location::new(tnt.pos.x, tnt.pos.y + 1.0, tnt.pos.z, 0.0, 0.0, false),
                        (0.05, 0.05, 0.05),
                        0.01,
                        1,
                    );
                }
                remaining.push(tnt);
            }
        }

        self.active_tnts = remaining;
        for (center, owner, owner_team) in detonated {
            let (pending_dmg, broken_blocks) = detonate_explosion_v2_tracked(
                world,
                center,
                ExplosionKind::Tnt,
                Some(owner),
                Some(owner_team),
                &mut self.block_tracker,
                &arena_players,
                server,
            );
            for (pos, old_state) in broken_blocks {
                self.push_replay_block_change(pos, old_state, BlockState::AIR);
            }
            for (victim, amount, attacker, cause) in pending_dmg {
                self.pending_effects.push(DeferredEffect::DamagePlayer {
                    uuid: victim,
                    amount,
                    attacker,
                    cause,
                });
            }
        }
    }

    fn tick_pearls(&mut self, world: &str, server: &dyn ServerHandle) {
        let active = std::mem::take(&mut self.active_pearls);
        let mut remaining = Vec::with_capacity(active.len());
        for mut pearl in active {
            // Cancel if owner left, died, or became spectator
            let owner_alive = self
                .players
                .get(&pearl.owner)
                .is_some_and(|p| p.alive && !p.spectator);
            if !owner_alive {
                if pearl.entity_id.0 != 0 {
                    server.despawn_entity(world, pearl.entity_id);
                }
                continue;
            }

            let prev = pearl.pos;
            let seg_len = (pearl.vx * pearl.vx + pearl.vy * pearl.vy + pearl.vz * pearl.vz).sqrt();
            let steps = ((seg_len / 0.45).ceil() as usize).max(1);

            let mut landed: Option<(Location, BlockPos, (f64, f64, f64))> = None;
            let mut last_air = prev;
            for step in 1..=steps {
                let frac = step as f64 / steps as f64;
                let sx = prev.x + pearl.vx * frac;
                let sy = prev.y + pearl.vy * frac;
                let sz = prev.z + pearl.vz * frac;
                let bp = BlockPos::new(
                    sx.floor() as i32,
                    sy.floor() as i32,
                    sz.floor() as i32,
                );
                let state = server.get_block_in(world, bp);
                if is_solid_collision(state) {
                    let rx = last_air.x - (f64::from(bp.x) + 0.5);
                    let ry = last_air.y - (f64::from(bp.y) + 0.5);
                    let rz = last_air.z - (f64::from(bp.z) + 0.5);
                    let normal = if ry.abs() >= rx.abs() && ry.abs() >= rz.abs() {
                        (0.0, if ry >= 0.0 { 1.0 } else { -1.0 }, 0.0)
                    } else if rx.abs() >= rz.abs() {
                        (if rx >= 0.0 { 1.0 } else { -1.0 }, 0.0, 0.0)
                    } else {
                        (0.0, 0.0, if rz >= 0.0 { 1.0 } else { -1.0 })
                    };
                    landed = Some((Location::new(sx, sy, sz, prev.yaw, prev.pitch, false), bp, normal));
                    break;
                }
                last_air = Location::new(sx, sy, sz, prev.yaw, prev.pitch, false);
            }

            if let Some((hit_pos, hit_bp, (nx, ny, nz))) = landed {
                if pearl.entity_id.0 != 0 {
                    server.despawn_entity(world, pearl.entity_id);
                }
                let mut lx = hit_pos.x + nx * 0.35;
                let mut ly = hit_pos.y + ny * 0.35;
                let mut lz = hit_pos.z + nz * 0.35;

                if ny > 0.5 {
                    let above = BlockPos::new(hit_bp.x, hit_bp.y + 1, hit_bp.z);
                    if !is_solid_collision(server.get_block_in(world, above)) {
                        ly = f64::from(hit_bp.y + 1);
                    }
                } else if ny < -0.5 {
                    ly = f64::from(hit_bp.y) - 1.85;
                } else {
                    // Wall clutch: push cleanly 0.35 blocks outside the struck face (no floor required!)
                    if nx > 0.5 {
                        lx = lx.max(f64::from(hit_bp.x) + 1.35);
                    } else if nx < -0.5 {
                        lx = lx.min(f64::from(hit_bp.x) - 0.35);
                    }
                    if nz > 0.5 {
                        lz = lz.max(f64::from(hit_bp.z) + 1.35);
                    } else if nz < -0.5 {
                        lz = lz.min(f64::from(hit_bp.z) - 0.35);
                    }
                    let feet_bp = BlockPos::new(
                        lx.floor() as i32,
                        ly.floor() as i32,
                        lz.floor() as i32,
                    );
                    if is_solid_collision(server.get_block_in(world, feet_bp)) {
                        ly = f64::from(feet_bp.y + 1);
                    }
                }

                let land_bp = BlockPos::new(lx.floor() as i32, ly.floor() as i32, lz.floor() as i32);
                if self.is_within_bounds(land_bp) && land_bp.y > 0 && land_bp.y < 254 {
                    let (yaw, pitch) = server
                        .get_player(pearl.owner)
                        .map(|s| (s.location.yaw, s.location.pitch))
                        .unwrap_or((prev.yaw, prev.pitch));
                    let land_loc = Location::new(lx, ly, lz, yaw, pitch, false);
                    server.anticheat_exempt_ticks(pearl.owner, 25);
                    let _ = server.teleport_player(pearl.owner, land_loc);
                    self.pending_effects.push(DeferredEffect::DamagePlayer {
                        uuid: pearl.owner,
                        amount: 5.0,
                        attacker: None,
                        cause: DamageCause::Fall,
                    });
                    server.play_sound_world(world, "mob.endermen.portal", land_loc, 1.0, 1.0);
                    server.spawn_particle(world, 24, land_loc, (0.3, 0.5, 0.3), 0.1, 20);
                }
                continue;
            }

            pearl.pos = Location::new(
                prev.x + pearl.vx,
                prev.y + pearl.vy,
                prev.z + pearl.vz,
                prev.yaw,
                prev.pitch,
                false,
            );
            pearl.vx *= 0.99;
            pearl.vy = pearl.vy * 0.99 - 0.03;
            pearl.vz *= 0.99;
            pearl.ticks_remaining = pearl.ticks_remaining.saturating_sub(1);

            if pearl.ticks_remaining == 0 || !self.is_within_expanded_bounds(&pearl.pos, 16.0) {
                if pearl.entity_id.0 != 0 {
                    server.despawn_entity(world, pearl.entity_id);
                }
                continue;
            }
            if pearl.entity_id.0 != 0 {
                server.move_entity(
                    world,
                    pearl.entity_id,
                    pearl.pos,
                    Some((pearl.vx, pearl.vy, pearl.vz)),
                );
            }
            remaining.push(pearl);
        }
        self.active_pearls = remaining;
    }

    fn tick_popup_towers(&mut self, world: &str, server: &dyn ServerHandle) {
        let player_locs = self.alive_player_locations(world, server);
        let alive_snaps: Vec<(Uuid, Location)> = self
            .players
            .values()
            .filter(|p| !p.spectator && p.alive)
            .filter_map(|p| {
                server
                    .get_player(p.uuid)
                    .filter(|s| s.world == world)
                    .map(|s| (p.uuid, s.location))
            })
            .collect();

        let mut batch: Vec<(BlockPos, BlockState)> = Vec::new();
        let mut placed_positions: Vec<BlockPos> = Vec::new();
        let mut grace_players: HashSet<Uuid> = HashSet::new();

        let mut towers = std::mem::take(&mut self.active_towers);
        for tower in &mut towers {
            let mut placed_this_tick = 0usize;
            while placed_this_tick < 3 {
                let Some((pos, state)) = tower.queue.pop_front() else {
                    break;
                };
                if !self.is_within_bounds(pos)
                    || self.is_in_protected_zone(pos)
                    || block_overlaps_any_player(pos, &player_locs)
                {
                    continue;
                }
                let existing = server.get_block_in(world, pos);
                if !existing.is_air() {
                    continue;
                }
                self.block_tracker.record_change(pos, existing, true);
                self.push_replay_block_change(pos, existing, state);
                batch.push((pos, state));
                placed_positions.push(pos);
                placed_this_tick += 1;
            }
            if placed_this_tick > 0 {
                let origin_loc = Location::new(
                    f64::from(tower.origin.x) + 0.5,
                    f64::from(tower.origin.y) + 0.5,
                    f64::from(tower.origin.z) + 0.5,
                    0.0,
                    0.0,
                    true,
                );
                for &(pid, ploc) in &alive_snaps {
                    // Full 5x5x6 tower top corners/battlements reach dist_sq ~50.25 from origin
                    if ploc.distance_squared(&origin_loc) <= 64.0 {
                        grace_players.insert(pid);
                    }
                }
            }
        }

        towers.retain(|t| !t.queue.is_empty());
        self.active_towers = towers;

        if !batch.is_empty() {
            server.set_blocks_batch(world, &batch);
            server.notify_block_placed_for_anticheat(world, &placed_positions);
            if let Some(&last_pos) = placed_positions.last() {
                let loc = Location::new(
                    f64::from(last_pos.x) + 0.5,
                    f64::from(last_pos.y) + 0.5,
                    f64::from(last_pos.z) + 0.5,
                    0.0,
                    0.0,
                    true,
                );
                server.play_sound_world(world, "mob.chicken.plop", loc, 0.8, 1.2);
            }
            for pid in grace_players {
                server.anticheat_movement_exempt_ticks(pid, 8);
            }
        }
    }

    fn tick_sponges(&mut self, world: &str, server: &dyn ServerHandle) {
        let mut to_remove = Vec::new();
        self.active_sponges.retain_mut(|(pos, ticks)| {
            if *ticks <= 1 {
                to_remove.push(*pos);
                false
            } else {
                *ticks -= 1;
                true
            }
        });
        for pos in to_remove {
            let current = server.get_block_in(world, pos);
            if current.block_id() == 19 {
                self.block_tracker.record_break(pos, current);
                self.push_replay_block_change(pos, current, BlockState::AIR);
                server.set_block_in(world, pos, BlockState::AIR);
                let loc = Location::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                    0.0,
                    0.0,
                    true,
                );
                server.spawn_particle(world, 0, loc, (0.4, 0.4, 0.4), 0.04, 10);
            }
        }
    }

    fn tick_water_flow(&mut self, world: &str, server: &dyn ServerHandle) {
        let mut batch: Vec<(BlockPos, BlockState)> = Vec::new();
        let mut queued_in_wave: HashMap<BlockPos, u8> = HashMap::new();
        let mut next_wave: Vec<(BlockPos, u8)> = Vec::new();
        let wave_budget = self.pending_water_spread.len().min(16);
        for _ in 0..wave_budget {
            let Some((pos, level)) = self.pending_water_spread.pop_front() else {
                break;
            };
            let cur = server.get_block_in(world, pos);
            if !matches!(cur.block_id(), 8 | 9) {
                continue;
            }

            // Downward flow (bounded by arena bounds & void_y)
            let below = pos.offset(Direction::Down);
            let below_state = server.get_block_in(world, below);
            let below_is_water = matches!(below_state.block_id(), 8 | 9);
            let below_is_replaceable = below_state.is_air() || below_is_water;
            if below_state.is_air()
                && !queued_in_wave.contains_key(&below)
                && f64::from(below.y) >= self.config.void_y
                && self.is_within_bounds(below)
                && !self.is_in_protected_zone(below)
            {
                self.block_tracker.record_change(below, below_state, false);
                let falling = BlockState::new(8, 8);
                self.push_replay_block_change(below, below_state, falling);
                self.managed_water_blocks.insert(below, 8);
                queued_in_wave.insert(below, 8);
                batch.push((below, falling));
                next_wave.push((below, 0));
            }

            // Horizontal spread (max 7 blocks) when resting on a solid block (or from source)
            if !below_is_replaceable && level < 7 {
                let next_level = level + 1;
                for dir in [
                    Direction::North,
                    Direction::South,
                    Direction::East,
                    Direction::West,
                ] {
                    let n = pos.offset(dir);
                    if !self.is_within_bounds(n) || self.is_in_protected_zone(n) {
                        continue;
                    }
                    if queued_in_wave
                        .get(&n)
                        .is_some_and(|&existing_lvl| existing_lvl <= next_level)
                    {
                        continue;
                    }
                    let existing = server.get_block_in(world, n);
                    let can_flow = existing.is_air()
                        || (existing.block_id() == 8
                            && existing.metadata() < 8
                            && existing.metadata() > next_level);
                    if can_flow {
                        self.block_tracker.record_change(n, existing, false);
                        let flow_state = BlockState::new(8, next_level);
                        self.push_replay_block_change(n, existing, flow_state);
                        self.managed_water_blocks.insert(n, next_level);
                        queued_in_wave.insert(n, next_level);
                        batch.push((n, flow_state));
                        next_wave.push((n, next_level));
                    }
                }
            }
        }
        if !batch.is_empty() {
            server.set_blocks_batch(world, &batch);
        }
        self.pending_water_spread.extend(next_wave);
    }

    fn drain_unfed_water(&mut self, world: &str, start: BlockPos, server: &dyn ServerHandle) {
        // BFS from all remaining active water_sources to find still-fed water blocks
        let mut fed: HashSet<BlockPos> = HashSet::new();
        let mut queue: VecDeque<BlockPos> = VecDeque::new();
        for &src in &self.water_sources {
            if matches!(server.get_block_in(world, src).block_id(), 8 | 9) {
                fed.insert(src);
                queue.push_back(src);
            }
        }
        while let Some(p) = queue.pop_front() {
            for dir in [
                Direction::Down,
                Direction::North,
                Direction::South,
                Direction::East,
                Direction::West,
            ] {
                let n = p.offset(dir);
                if self.managed_water_blocks.contains_key(&n) && fed.insert(n) {
                    queue.push_back(n);
                }
            }
        }
        let mut to_clear = Vec::new();
        self.managed_water_blocks.retain(|&pos, _| {
            if fed.contains(&pos) {
                true
            } else {
                to_clear.push(pos);
                false
            }
        });
        let mut batch = Vec::with_capacity(to_clear.len());
        for pos in to_clear {
            let cur = server.get_block_in(world, pos);
            if matches!(cur.block_id(), 8 | 9) {
                self.block_tracker.record_break(pos, cur);
                self.push_replay_block_change(pos, cur, BlockState::AIR);
                batch.push((pos, BlockState::AIR));
            }
        }
        let _ = start;
        if !batch.is_empty() {
            server.set_blocks_batch(world, &batch);
        }
    }

    fn format_mob_nametag(mob: &ActiveArenaMob, lang: ServerLanguage) -> String {
        let label = match mob.kind {
            ArenaMobKind::Silverfish => lang.tr("床虱", "Bedbug"),
            ArenaMobKind::IronGolem => lang.tr("梦境守护者", "Dream Defender"),
        };
        let secs = mob.ticks_remaining.div_ceil(20);
        format!(
            "{}[{}] {} §c♥{:.0} §7({secs}s)",
            mob.team.color_code(),
            mob.team.localized_short_code(lang),
            label,
            mob.health.ceil().max(1.0)
        )
    }

    fn spawn_arena_mob(
        &mut self,
        world: &str,
        kind: ArenaMobKind,
        owner: Uuid,
        team: TeamColor,
        loc: Location,
        server: &dyn ServerHandle,
    ) {
        let (mob_type, max_hp, ttl) = match kind {
            ArenaMobKind::Silverfish => (60_u8, 8.0_f32, 300_u32),
            ArenaMobKind::IronGolem => (99_u8, 100.0_f32, 4800_u32),
        };
        let mut mob = ActiveArenaMob {
            entity_id: EntityId(0),
            kind,
            owner,
            team,
            pos: loc,
            vy: 0.0,
            health: max_hp,
            max_health: max_hp,
            ticks_remaining: ttl,
            attack_cooldown: 10,
            hurt_cooldown: 0,
        };
        let tag = Self::format_mob_nametag(&mob, server.language());
        let eid = server.spawn_mob(world, mob_type, loc, Some(tag));
        mob.entity_id = eid;
        self.active_mobs.push(mob);
    }

    fn tick_bedbug_snowballs(&mut self, world: &str, server: &dyn ServerHandle) {
        let player_snaps: Vec<(Uuid, Option<TeamColor>, Location)> = self
            .players
            .values()
            .filter(|p| !p.spectator && p.alive)
            .filter_map(|p| {
                let snap = server.get_player(p.uuid)?;
                (snap.world == world).then_some((p.uuid, p.team, snap.location))
            })
            .collect();

        let mut spawns: Vec<(Uuid, TeamColor, Location)> = Vec::new();
        let active = std::mem::take(&mut self.active_bedbugs);
        let mut remaining = Vec::with_capacity(active.len());

        for mut sb in active {
            let prev = sb.pos;
            let seg_len = (sb.vx * sb.vx + sb.vy * sb.vy + sb.vz * sb.vz).sqrt();
            let steps = ((seg_len / 0.45).ceil() as usize).max(1);
            let mut hit_loc: Option<Location> = None;
            let mut last_air = prev;

            for step in 1..=steps {
                let frac = step as f64 / steps as f64;
                let sx = prev.x + sb.vx * frac;
                let sy = prev.y + sb.vy * frac;
                let sz = prev.z + sb.vz * frac;
                let bp = BlockPos::new(
                    sx.floor() as i32,
                    sy.floor() as i32,
                    sz.floor() as i32,
                );
                if is_solid_collision(server.get_block_in(world, bp)) {
                    hit_loc = Some(Location::new(last_air.x, last_air.y, last_air.z, 0.0, 0.0, true));
                    break;
                }
                let hit_enemy = player_snaps.iter().any(|&(pid, p_team, ploc)| {
                    pid != sb.owner
                        && p_team != Some(sb.team)
                        && point_in_expanded_player_aabb(sx, sy, sz, &ploc, 0.25)
                });
                if hit_enemy {
                    hit_loc = Some(Location::new(sx, sy, sz, 0.0, 0.0, false));
                    break;
                }
                last_air = Location::new(sx, sy, sz, prev.yaw, prev.pitch, false);
            }

            if let Some(impact) = hit_loc {
                if sb.entity_id.0 != 0 {
                    server.despawn_entity(world, sb.entity_id);
                }
                spawns.push((sb.owner, sb.team, impact));
                continue;
            }

            sb.pos = Location::new(
                prev.x + sb.vx,
                prev.y + sb.vy,
                prev.z + sb.vz,
                prev.yaw,
                prev.pitch,
                false,
            );
            sb.vx *= 0.99;
            sb.vy = sb.vy * 0.99 - 0.03;
            sb.vz *= 0.99;
            sb.ticks_remaining = sb.ticks_remaining.saturating_sub(1);

            if sb.ticks_remaining == 0 || !self.is_within_expanded_bounds(&sb.pos, 16.0) {
                if sb.entity_id.0 != 0 {
                    server.despawn_entity(world, sb.entity_id);
                }
                continue;
            }
            if sb.entity_id.0 != 0 {
                server.move_entity(world, sb.entity_id, sb.pos, Some((sb.vx, sb.vy, sb.vz)));
            }
            remaining.push(sb);
        }

        self.active_bedbugs = remaining;
        for (owner, team, loc) in spawns {
            self.spawn_arena_mob(world, ArenaMobKind::Silverfish, owner, team, loc, server);
        }
    }

    fn tick_arena_mobs(&mut self, world: &str, server: &dyn ServerHandle) {
        let visible_players: Vec<(Uuid, Option<TeamColor>, Location)> = self
            .players
            .values()
            .filter(|p| !p.spectator && p.alive && p.invis_ticks_left == 0)
            .filter_map(|p| {
                let snap = server.get_player(p.uuid)?;
                (snap.world == world && !snap.invisible).then_some((p.uuid, p.team, snap.location))
            })
            .collect();

        let mut remaining = Vec::with_capacity(self.active_mobs.len());
        for mut mob in self.active_mobs.drain(..) {
            if mob.ticks_remaining <= 1 || mob.health <= 0.0 || mob.pos.y < self.config.void_y {
                if mob.entity_id.0 != 0 {
                    server.despawn_entity(world, mob.entity_id);
                }
                continue;
            }
            mob.ticks_remaining -= 1;
            if mob.attack_cooldown > 0 {
                mob.attack_cooldown -= 1;
            }
            if mob.hurt_cooldown > 0 {
                mob.hurt_cooldown -= 1;
            }

            // Nearest visible enemy within 14 blocks
            let target = visible_players
                .iter()
                .filter(|(_, p_team, _)| *p_team != Some(mob.team))
                .filter_map(|&(pid, _, ploc)| {
                    let d_sq = mob.pos.distance_squared(&ploc);
                    (d_sq <= 196.0).then_some((pid, ploc, d_sq))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));

            let (speed, reach) = match mob.kind {
                ArenaMobKind::Silverfish => (0.22_f64, 1.6_f64),
                ArenaMobKind::IronGolem => (0.15_f64, 2.3_f64),
            };

            if let Some((target_id, target_loc, dist_sq)) = target {
                let dx = target_loc.x - mob.pos.x;
                let dz = target_loc.z - mob.pos.z;
                let horiz = (dx * dx + dz * dz).sqrt();
                if horiz > 1e-4 {
                    mob.pos.yaw = (-dx).atan2(dz).to_degrees() as f32;
                    let ux = dx / horiz;
                    let uz = dz / horiz;

                    if horiz > reach * 0.65 {
                        let nx = mob.pos.x + ux * speed;
                        let nz = mob.pos.z + uz * speed;
                        let foot_bp = BlockPos::new(
                            nx.floor() as i32,
                            mob.pos.y.floor() as i32,
                            nz.floor() as i32,
                        );
                        if mob_space_clear(world, foot_bp.x, foot_bp.y, foot_bp.z, mob.kind, server)
                        {
                            mob.pos.x = nx;
                            mob.pos.z = nz;
                        } else if mob.pos.on_ground {
                            let head_y = mob.pos.y.floor() as i32
                                + if mob.kind == ArenaMobKind::IronGolem { 3 } else { 2 };
                            let ceiling_clear = !is_solid_collision(server.get_block_in(
                                world,
                                BlockPos::new(
                                    mob.pos.x.floor() as i32,
                                    head_y,
                                    mob.pos.z.floor() as i32,
                                ),
                            ));
                            if ceiling_clear
                                && mob_space_clear(
                                    world,
                                    foot_bp.x,
                                    foot_bp.y + 1,
                                    foot_bp.z,
                                    mob.kind,
                                    server,
                                )
                            {
                                mob.vy = 0.42;
                                mob.pos.on_ground = false;
                            }
                        }
                    }

                    if dist_sq <= reach * reach && mob.attack_cooldown == 0 {
                        match mob.kind {
                            ArenaMobKind::Silverfish => {
                                mob.attack_cooldown = 20;
                                self.pending_effects.push(DeferredEffect::DamagePlayer {
                                    uuid: target_id,
                                    amount: 2.0,
                                    attacker: Some(mob.owner),
                                    cause: DamageCause::Mob,
                                });
                            }
                            ArenaMobKind::IronGolem => {
                                mob.attack_cooldown = 25;
                                self.pending_effects.push(DeferredEffect::DamagePlayer {
                                    uuid: target_id,
                                    amount: 6.5,
                                    attacker: Some(mob.owner),
                                    cause: DamageCause::Mob,
                                });
                                server.apply_velocity_with_grace(
                                    target_id,
                                    ux * 0.35,
                                    0.52,
                                    uz * 0.35,
                                    20,
                                );
                                if mob.entity_id.0 != 0 {
                                    server.send_entity_status(world, mob.entity_id, 4);
                                }
                                server.play_sound_world(
                                    world,
                                    "mob.irongolem.throw",
                                    mob.pos,
                                    1.0,
                                    1.0,
                                );
                            }
                        }
                    }
                } else if dist_sq <= reach * reach && mob.attack_cooldown == 0 {
                    match mob.kind {
                        ArenaMobKind::Silverfish => {
                            mob.attack_cooldown = 20;
                            self.pending_effects.push(DeferredEffect::DamagePlayer {
                                uuid: target_id,
                                amount: 2.0,
                                attacker: Some(mob.owner),
                                cause: DamageCause::Mob,
                            });
                        }
                        ArenaMobKind::IronGolem => {
                            mob.attack_cooldown = 25;
                            self.pending_effects.push(DeferredEffect::DamagePlayer {
                                uuid: target_id,
                                amount: 6.5,
                                attacker: Some(mob.owner),
                                cause: DamageCause::Mob,
                            });
                            server.apply_velocity_with_grace(target_id, 0.0, 0.52, 0.0, 20);
                            if mob.entity_id.0 != 0 {
                                server.send_entity_status(world, mob.entity_id, 4);
                            }
                            server.play_sound_world(world, "mob.irongolem.throw", mob.pos, 1.0, 1.0);
                        }
                    }
                }
            }

            // Gravity & ground settling
            mob.vy = (mob.vy - 0.08) * 0.98;
            let next_y = mob.pos.y + mob.vy;
            if mob.vy <= 0.0 {
                let by = BlockPos::new(
                    mob.pos.x.floor() as i32,
                    next_y.floor() as i32,
                    mob.pos.z.floor() as i32,
                );
                if is_solid_collision(server.get_block_in(world, by)) {
                    mob.pos.y = f64::from(by.y + 1);
                    mob.vy = 0.0;
                    mob.pos.on_ground = true;
                } else {
                    mob.pos.y = next_y;
                    mob.pos.on_ground = false;
                }
            } else {
                let head_h = if mob.kind == ArenaMobKind::IronGolem { 2.9 } else { 1.0 };
                let ceil_bp = BlockPos::new(
                    mob.pos.x.floor() as i32,
                    (next_y + head_h).floor() as i32,
                    mob.pos.z.floor() as i32,
                );
                if is_solid_collision(server.get_block_in(world, ceil_bp)) {
                    mob.vy = 0.0;
                } else {
                    mob.pos.y = next_y;
                }
                mob.pos.on_ground = false;
            }

            if mob.entity_id.0 != 0 {
                server.move_entity(world, mob.entity_id, mob.pos, None);
                if mob.ticks_remaining.is_multiple_of(20) {
                    server.update_mob_name(
                        world,
                        mob.entity_id,
                        Self::format_mob_nametag(&mob, server.language()),
                    );
                }
            }
            remaining.push(mob);
        }
        self.active_mobs = remaining;
    }

    fn tick_dragons(&mut self, world: &str, server: &dyn ServerHandle) {
        let center_x = f64::from(self.config.bounds_min.x + self.config.bounds_max.x) * 0.5;
        let center_z = f64::from(self.config.bounds_min.z + self.config.bounds_max.z) * 0.5;
        let orbit_y = self
            .config
            .spectator_spawn
            .unwrap_or(self.config.waiting_lobby)
            .y
            .min(f64::from(self.config.bounds_max.y) - 6.0);

        let player_snaps: Vec<(Uuid, Option<TeamColor>, Location)> = self
            .players
            .values()
            .filter(|p| !p.spectator && p.alive)
            .filter_map(|p| {
                let snap = server.get_player(p.uuid)?;
                (snap.world == world).then_some((p.uuid, p.team, snap.location))
            })
            .collect();

        let mut broken_batch = Vec::new();
        let mut replay_broken = Vec::new();
        let mut water_drain_origin: Option<BlockPos> = None;
        for dragon in &mut self.active_dragons {
            dragon.hit_cooldown.retain(|_, cd| {
                if *cd > 1 {
                    *cd -= 1;
                    true
                } else {
                    false
                }
            });

            // Periodically pick an enemy player to dive toward
            if dragon.dive_ticks == 0 && self.tick_counter.is_multiple_of(100) {
                let candidate = player_snaps
                    .iter()
                    .filter(|(_, pt, _)| *pt != Some(dragon.team) || self.started_solo_debug)
                    .min_by(|a, b| {
                        dragon
                            .pos
                            .distance_squared(&a.2)
                            .total_cmp(&dragon.pos.distance_squared(&b.2))
                    });
                if let Some((pid, _, _)) = candidate {
                    dragon.dive_target = Some(*pid);
                    dragon.dive_ticks = 60;
                }
            }

            let target_loc = if dragon.dive_ticks > 0 {
                dragon.dive_ticks -= 1;
                dragon
                    .dive_target
                    .and_then(|tid| player_snaps.iter().find(|(u, _, _)| *u == tid))
                    .map(|(_, _, loc)| Location::new(loc.x, loc.y + 1.0, loc.z, 0.0, 0.0, false))
            } else {
                dragon.dive_target = None;
                None
            };

            let goal = if let Some(tloc) = target_loc {
                tloc
            } else {
                dragon.angle += 0.05;
                let radius = 26.0;
                Location::new(
                    center_x + dragon.angle.cos() * radius,
                    orbit_y,
                    center_z + dragon.angle.sin() * radius,
                    0.0,
                    0.0,
                    false,
                )
            };

            let dx = goal.x - dragon.pos.x;
            let dy = goal.y - dragon.pos.y;
            let dz = goal.z - dragon.pos.z;
            let dist = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-4);
            let step = 0.85_f64.min(dist);
            let ux = dx / dist;
            let uy = dy / dist;
            let uz = dz / dist;
            dragon.pos.x += ux * step;
            dragon.pos.y += uy * step;
            dragon.pos.z += uz * step;
            dragon.pos.yaw = (-ux).atan2(uz).to_degrees() as f32;

            if dragon.entity_id.0 != 0 {
                server.move_entity(world, dragon.entity_id, dragon.pos, None);
            }

            // Destroy player-placed blocks in the dragon's 3×3×3 flight path
            let cbp = dragon.pos.block_pos();
            for bx in -1..=1 {
                for by in -1..=1 {
                    for bz in -1..=1 {
                        let bp = BlockPos::new(cbp.x + bx, cbp.y + by, cbp.z + bz);
                        if self.block_tracker.is_player_placed(bp) {
                            let cur = server.get_block_in(world, bp);
                            if !cur.is_air() {
                                self.block_tracker.record_break(bp, cur);
                                replay_broken.push((bp, cur));
                                broken_batch.push((bp, BlockState::AIR));
                            }
                            let removed_src = self.water_sources.remove(&bp);
                            let removed_managed = self.managed_water_blocks.remove(&bp).is_some();
                            self.active_sponges.retain(|(p, _)| *p != bp);
                            if removed_src || removed_managed {
                                water_drain_origin = Some(bp);
                            }
                        }
                    }
                }
            }

            // Knockback + damage to players struck by dragon
            for &(pid, _, ploc) in &player_snaps {
                if dragon.hit_cooldown.contains_key(&pid) {
                    continue;
                }
                if dragon.pos.distance_squared(&ploc) <= 12.25 {
                    dragon.hit_cooldown.insert(pid, 20);
                    server.apply_velocity_with_grace(pid, ux * 1.1, 0.65, uz * 1.1, 30);
                    self.pending_effects.push(DeferredEffect::DamagePlayer {
                        uuid: pid,
                        amount: 6.0,
                        attacker: None,
                        cause: DamageCause::Mob,
                    });
                    server.play_sound_world(world, "mob.enderdragon.wings", dragon.pos, 1.0, 1.0);
                }
            }
        }
        if !broken_batch.is_empty() {
            server.set_blocks_batch(world, &broken_batch);
        }
        for (bp, cur) in replay_broken {
            self.push_replay_block_change(bp, cur, BlockState::AIR);
        }
        if let Some(origin) = water_drain_origin {
            self.drain_unfed_water(world, origin, server);
        }
    }

    fn tick_compass_trackers(&self, world: &str, server: &dyn ServerHandle) {
        let alive: Vec<(Uuid, String, Option<TeamColor>, bool, Location)> = self
            .players
            .values()
            .filter(|p| !p.spectator && p.alive)
            .filter_map(|p| {
                let snap = server.get_player(p.uuid)?;
                (snap.world == world).then_some((
                    p.uuid,
                    p.username.clone(),
                    p.team,
                    p.invis_ticks_left > 0 || snap.invisible,
                    snap.location,
                ))
            })
            .collect();

        for &(pid, _, p_team, _, ploc) in &alive {
            let nearest = alive
                .iter()
                .filter(|(eid, _, e_team, e_invis, _)| {
                    *eid != pid && *e_team != p_team && !*e_invis
                })
                .min_by(|a, b| ploc.distance_squared(&a.4).total_cmp(&ploc.distance_squared(&b.4)));

            if let Some((_, ename, e_team, _, eloc)) = nearest {
                server.set_compass_target(pid, eloc.block_pos());
                let enemy_beds_gone = self
                    .teams
                    .values()
                    .filter(|t| !t.eliminated && Some(t.color) != p_team)
                    .all(|t| !t.bed_alive);
                let target_bed_gone = e_team
                    .and_then(|tc| self.teams.get(&tc))
                    .is_some_and(|t| !t.bed_alive);
                if enemy_beds_gone || target_bed_gone {
                    let dist = ploc.distance_squared(eloc).sqrt().round() as u32;
                    let color = e_team.map(|t| t.color_code()).unwrap_or("§f");
                    let tracking_msg = if server.language().is_en() {
                        format!("§7Tracking: {color}§l{ename} §7- §a{dist}m")
                    } else {
                        format!("§7追踪：{color}§l{ename} §7- §a{dist}m")
                    };
                    let _ = server.send_action_bar(
                        pid,
                        ChatComponent::from_legacy_str(&tracking_msg),
                    );
                }
            }
        }
    }

    /// Handles left-click / attack entity interactions inside this arena:
    /// 1. Fireball deflection (punching an incoming fireball within 6.5 blocks redirects it!).
    /// 2. Attacking enemy Bedbugs / Dream Defenders (damage, hurt/death status, despawn).
    /// 3. Attacking Shop/Upgrades NPCs within 6.5 blocks (opens GUI, cancels attack).
    pub fn handle_entity_attack(
        &mut self,
        attacker_uuid: Uuid,
        target_entity_id: EntityId,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.is_spectator(attacker_uuid) {
            return true;
        }
        if self.state != ArenaState::Playing {
            return false;
        }
        let Some(attacker) = self.players.get(&attacker_uuid).cloned() else {
            return false;
        };
        if attacker.spectator || !attacker.alive {
            return true;
        }
        let Some(att_snap) = server.get_player(attacker_uuid) else {
            return false;
        };
        if att_snap.world != self.config.world_name {
            return false;
        }
        let world = self.config.world_name.clone();
        let eye_y = att_snap.location.y
            + if server.is_player_sneaking(attacker_uuid) {
                1.27
            } else {
                1.62
            };
        let eye_loc = Location::new(
            att_snap.location.x,
            eye_y,
            att_snap.location.z,
            att_snap.location.yaw,
            att_snap.location.pitch,
            false,
        );
        let att_team = attacker.team.unwrap_or(TeamColor::Red);

        // 1. Fireball deflection within <= 6.5 blocks of attacker eye
        if let Some(fb) = self
            .active_fireballs
            .iter_mut()
            .find(|fb| fb.entity_id == target_entity_id)
        {
            if eye_loc.distance_squared(&fb.pos) <= 6.5 * 6.5 {
                let (dx, dy, dz) = look_vector(att_snap.location.yaw, att_snap.location.pitch);
                fb.vx = dx * 1.35;
                fb.vy = dy * 1.35;
                fb.vz = dz * 1.35;
                fb.owner = attacker_uuid;
                fb.owner_team = att_team;
                fb.ticks_remaining = 100;
                fb.age_ticks = 0;
                if fb.entity_id.0 != 0 {
                    server.set_entity_velocity(&world, fb.entity_id, fb.vx, fb.vy, fb.vz);
                }
                server.play_sound_world(&world, "mob.ghast.fireball", fb.pos, 1.0, 1.2);
                server.play_sound_world(&world, "random.bow", fb.pos, 1.0, 1.0);
                return true;
            }
            return false;
        }

        // 2. Attacking Bedbug / Dream Defender mobs within <= 6.5 blocks
        if let Some(idx) = self
            .active_mobs
            .iter()
            .position(|m| m.entity_id == target_entity_id)
        {
            let mob_pos = self.active_mobs[idx].pos;
            let mob_center = Location::new(mob_pos.x, mob_pos.y + 0.8, mob_pos.z, 0.0, 0.0, false);
            if eye_loc.distance_squared(&mob_center) > 6.5 * 6.5 {
                return false;
            }
            if self.active_mobs[idx].team == att_team {
                return true; // Protect allied mobs from friendly fire
            }
            if self.active_mobs[idx].hurt_cooldown > 0 {
                return true; // Authentic 10-tick hurt invulnerability frames
            }
            let held_slot = 36 + usize::from(att_snap.held_slot);
            let held_item = server.get_player_slot(attacker_uuid, held_slot);
            let base_dmg: f32 = match held_item.as_ref().map(|s| s.item_id) {
                Some(268) | Some(283) => 4.0,
                Some(272) => 5.0,
                Some(267) => 6.0,
                Some(276) => 7.0,
                Some(271) | Some(286) => 3.0,
                Some(275) => 4.0,
                Some(258) => 5.0,
                Some(279) => 6.0,
                _ => 1.0,
            };
            let is_sword = held_item
                .as_ref()
                .is_some_and(|s| matches!(s.item_id, 268 | 272 | 267 | 276 | 283));
            let sharp_bonus = if is_sword {
                let nbt_sharp = held_item
                    .as_ref()
                    .and_then(|s| s.enchants().into_iter().find(|&(id, _)| id == 16))
                    .map(|(_, lvl)| f32::from(lvl))
                    .unwrap_or(0.0);
                let team_sharp = self
                    .teams
                    .get(&att_team)
                    .map(|t| f32::from(t.upgrades.sharpness))
                    .unwrap_or(0.0);
                1.25 * nbt_sharp.max(team_sharp)
            } else {
                0.0
            };
            let dmg = base_dmg + sharp_bonus;

            let (dx, _, dz) = look_vector(att_snap.location.yaw, 0.0);
            let mob = &mut self.active_mobs[idx];
            mob.health -= dmg;
            mob.hurt_cooldown = 10;
            let kb_y = mob.pos.y.floor() as i32;
            let kb_x = mob.pos.x + dx * 0.4;
            if mob_space_clear(
                &world,
                kb_x.floor() as i32,
                kb_y,
                mob.pos.z.floor() as i32,
                mob.kind,
                server,
            ) {
                mob.pos.x = kb_x;
            }
            let kb_z = mob.pos.z + dz * 0.4;
            if mob_space_clear(
                &world,
                mob.pos.x.floor() as i32,
                kb_y,
                kb_z.floor() as i32,
                mob.kind,
                server,
            ) {
                mob.pos.z = kb_z;
            }
            mob.vy = 0.25;
            if mob.entity_id.0 != 0 {
                server.send_entity_status(&world, mob.entity_id, 2);
            }
            let hit_sound = match mob.kind {
                ArenaMobKind::Silverfish => "mob.silverfish.hit",
                ArenaMobKind::IronGolem => "mob.irongolem.hit",
            };
            server.play_sound_world(&world, hit_sound, mob.pos, 1.0, 1.0);

            if mob.health <= 0.0 {
                let eid = mob.entity_id;
                let death_pos = mob.pos;
                if eid.0 != 0 {
                    server.send_entity_status(&world, eid, 3);
                    server.despawn_entity(&world, eid);
                }
                let death_sound = match mob.kind {
                    ArenaMobKind::Silverfish => "mob.silverfish.kill",
                    ArenaMobKind::IronGolem => "mob.irongolem.death",
                };
                server.play_sound_world(&world, death_sound, death_pos, 1.0, 1.0);
                self.active_mobs.remove(idx);
            } else if mob.entity_id.0 != 0 {
                let tag = Self::format_mob_nametag(mob, server.language());
                server.update_mob_name(&world, mob.entity_id, tag);
                server.move_entity(&world, mob.entity_id, mob.pos, None);
            }
            return true;
        }

        // 3. Left-clicking an arena Shop/Upgrades NPC within 6.5 blocks opens GUI safely
        if let Some((role, npc_loc)) = self.npc_info(target_entity_id) {
            if att_snap.location.distance_squared(&npc_loc) <= 6.5 * 6.5 {
                match role {
                    ArenaNpcRole::ItemShop => {
                        let _ = self.open_shop(attacker_uuid, hooks, server);
                    }
                    ArenaNpcRole::TeamUpgrades => {
                        let _ = self.open_upgrades(attacker_uuid, hooks, server);
                    }
                }
            }
            return true;
        }

        false
    }

    /// Commits a non-cancelled trap trigger under lock; returns custom handler to run outside lock.
    pub fn commit_trap_trigger_under_lock(
        &mut self,
        candidate: &PendingTrapTrigger,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> Option<Arc<dyn CustomTrapHandler>> {
        if self.state != ArenaState::Playing {
            return None;
        }
        // Re-verify intruder is still alive, non-spectator, and not trap-immune (e.g. drank Magic Milk)
        let intruder_valid = !self.spectators.contains(&candidate.intruder_uuid)
            && self
                .players
                .get(&candidate.intruder_uuid)
                .is_some_and(|p| {
                    !p.spectator
                        && p.alive
                        && p.trap_immune_ticks == 0
                        && p.team != Some(candidate.target_team)
                });
        if !intruder_valid {
            return None;
        }
        let custom_traps = hooks.read().trap_handlers.clone();
        let notify_defenders: Vec<Uuid> = self
            .players
            .values()
            .filter(|m| m.team == Some(candidate.target_team) && !m.spectator)
            .map(|m| m.uuid)
            .collect();
        if notify_defenders.is_empty() {
            return None;
        }
        let alive_defenders: Vec<Uuid> = self
            .players
            .values()
            .filter(|m| m.team == Some(candidate.target_team) && !m.spectator && m.alive)
            .map(|m| m.uuid)
            .collect();
        let team = self.teams.get_mut(&candidate.target_team)?;
        if team.eliminated || team.trap_cooldown_ticks > 0 {
            return None;
        }
        let (trap, custom) = commit_trap_trigger(
            candidate,
            &mut team.upgrades,
            &alive_defenders,
            &notify_defenders,
            &custom_traps,
            server,
        )?;
        team.trap_cooldown_ticks = 200;
        self.mark_snapshot_dirty();
        if matches!(trap, a05777mc_bedwars_api::TrapType::Alarm) {
            if let Some(intruder) = self.players.get_mut(&candidate.intruder_uuid) {
                intruder.invis_ticks_left = 0;
                intruder.last_invis_pos = None;
            }
        }
        for &mate in &alive_defenders {
            self.refresh_open_upgrades(mate, hooks, server);
        }
        custom
    }

    /// Executes 1-second (1 Hz) arena updates: countdowns, phases, generators, heal pool, scoreboards.
    pub fn tick_1s(
        &mut self,
        config_root: &Path,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> (Vec<PendingGeneratorSpawn>, Option<ScoreboardRenderBatch>) {
        let mut pending_spawns = Vec::new();
        let mut scoreboard_batch = None;
        match self.state {
            ArenaState::Waiting => {
                scoreboard_batch = Some(self.build_scoreboard_batch(&global.phase_schedule, hooks));
            }
            ArenaState::Starting => {
                let min_req = self.config.min_players.max(2);
                if self.players.len() < min_req {
                    self.countdown_secs = None;
                    self.transition_state(ArenaState::Waiting);
                } else if let Some(rem) = self.countdown_secs {
                    if rem <= 1 {
                        let _ = self.start_match(config_root, hooks, server);
                    } else {
                        let next = rem - 1;
                        self.countdown_secs = Some(next);
                        self.mark_snapshot_dirty();
                        if next <= 5 || next == 10 || next == 20 {
                            let cd_msg = if server.language().is_en() {
                                if next == 1 {
                                    "§eThe game starts in §c1 §esecond!".to_string()
                                } else {
                                    format!("§eThe game starts in §c{next} §eseconds!")
                                }
                            } else {
                                format!("§e游戏将在 §c{next} §e秒后开始！")
                            };
                            self.broadcast_arena_chat(
                                server,
                                ChatComponent::from_legacy_str(&cd_msg),
                            );
                            let pitch = if next <= 3 { 1.5 } else { 1.0 };
                            for &pid in self.players.keys() {
                                if let Some(snap) = server.get_player(pid) {
                                    server.play_sound(pid, "note.pling", snap.location, 1.0, pitch);
                                }
                            }
                        }
                    }
                }
                scoreboard_batch = Some(self.build_scoreboard_batch(&global.phase_schedule, hooks));
            }
            ArenaState::Playing => {
                self.match_elapsed_secs += 1;
                self.mark_snapshot_dirty();
                self.advance_phases(global, hooks, server);
                if self.state == ArenaState::Playing {
                    self.collect_forge_spawns(&mut pending_spawns, server);
                    self.collect_diamond_emerald_spawns(&mut pending_spawns, server);
                    self.tick_heal_pools(server);
                    if self.match_elapsed_secs.is_multiple_of(5) {
                        let world = self.config.world_name.clone();
                        self.spawned_entities
                            .retain(|&eid| server.get_entity_location(&world, eid).is_some());
                        self.forge_split_eids
                            .retain(|&eid, _| server.get_entity_location(&world, eid).is_some());
                    }
                }
                scoreboard_batch = Some(self.build_scoreboard_batch(&global.phase_schedule, hooks));
            }
            ArenaState::Ending => {
                if self.ending_secs_left == 0 {
                    self.perform_reset(global, server);
                } else {
                    self.ending_secs_left -= 1;
                }
            }
            ArenaState::Disabled | ArenaState::Restarting => {}
        }
        (pending_spawns, scoreboard_batch)
    }

    fn protected_zones(&self) -> (Vec<Location>, Vec<BlockPos>) {
        let mut centers = Vec::with_capacity(self.teams.len() * 4 + self.generators.len());
        let mut beds = Vec::with_capacity(self.teams.len() * 2);
        for team in self.teams.values() {
            centers.push(team.spawn);
            centers.push(team.forge);
            centers.push(team.shop_npc);
            centers.push(team.upgrade_npc);
            if team.bed_alive {
                beds.push(team.bed_foot);
                beds.push(team.bed_head);
            }
        }
        for gen_rt in &self.generators {
            centers.push(gen_rt.location);
        }
        (centers, beds)
    }

    fn advance_phases(
        &mut self,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        let sched = &global.phase_schedule;
        let t = self.match_elapsed_secs;
        let lang = server.language();

        if self.phase < GamePhase::DiamondII && t >= sched.diamond_ii_secs {
            self.phase = GamePhase::DiamondII;
            self.diamond_tier = 2;
            self.upgrade_generators(GeneratorType::Diamond, 2, 23);
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "钻石生成点已升级至 II 级！",
                    "Diamond Generators have been upgraded to Tier II!",
                ))
                .color(ChatColor::Aqua),
            );
        }
        if self.phase < GamePhase::EmeraldII && t >= sched.emerald_ii_secs {
            self.phase = GamePhase::EmeraldII;
            self.emerald_tier = 2;
            self.upgrade_generators(GeneratorType::Emerald, 2, 50);
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "绿宝石生成点已升级至 II 级！",
                    "Emerald Generators have been upgraded to Tier II!",
                ))
                .color(ChatColor::DarkGreen),
            );
        }
        if self.phase < GamePhase::DiamondIII && t >= sched.diamond_iii_secs {
            self.phase = GamePhase::DiamondIII;
            self.diamond_tier = 3;
            self.upgrade_generators(GeneratorType::Diamond, 3, 12);
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "钻石生成点已升级至 III 级！",
                    "Diamond Generators have been upgraded to Tier III!",
                ))
                .color(ChatColor::Aqua),
            );
        }
        if self.phase < GamePhase::EmeraldIII && t >= sched.emerald_iii_secs {
            self.phase = GamePhase::EmeraldIII;
            self.emerald_tier = 3;
            self.upgrade_generators(GeneratorType::Emerald, 3, 35);
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "绿宝石生成点已升级至 III 级！",
                    "Emerald Generators have been upgraded to Tier III!",
                ))
                .color(ChatColor::DarkGreen),
            );
        }
        if self.phase < GamePhase::BedDestruction && t >= sched.bed_destruction_secs {
            self.phase = GamePhase::BedDestruction;
            let world = self.config.world_name.clone();
            let mut batch = Vec::new();
            let mut replay_beds = Vec::new();
            let mut destroyed_bed_teams = Vec::new();
            for team in self.teams.values_mut() {
                if team.bed_alive {
                    team.bed_alive = false;
                    destroyed_bed_teams.push(team.color);
                    self.block_tracker
                        .record_change(team.bed_foot, team.bed_foot_orig, false);
                    self.block_tracker
                        .record_change(team.bed_head, team.bed_head_orig, false);
                    replay_beds.push((team.bed_foot, team.bed_foot_orig));
                    replay_beds.push((team.bed_head, team.bed_head_orig));
                    batch.push((team.bed_foot, BlockState::AIR));
                    batch.push((team.bed_head, BlockState::AIR));
                }
            }
            destroyed_bed_teams.sort();
            if !batch.is_empty() {
                server.set_blocks_batch(&world, &batch);
            }
            for (pos, orig) in replay_beds {
                self.push_replay_block_change(pos, orig, BlockState::AIR);
            }
            if !destroyed_bed_teams.is_empty() {
                self.push_replay_custom_event("bed_destruction", None, None, "all_beds_destroyed");
            }
            let fallback_loc = self.config.waiting_lobby.to_location();
            for pid in self.players.keys().chain(self.spectators.iter()) {
                let loc = server
                    .get_player(*pid)
                    .map(|s| s.location)
                    .unwrap_or(fallback_loc);
                server.play_sound(*pid, "mob.wither.death", loc, 1.0, 1.0);
                let _ = server.send_title(
                    *pid,
                    Some(
                        ChatComponent::text(lang.tr("全图床已自毁！", "ALL BEDS DESTROYED!"))
                            .color(ChatColor::Red)
                            .bold(true),
                    ),
                    Some(
                        ChatComponent::text(lang.tr(
                            "所有队伍的床已被摧毁！",
                            "All beds have been destroyed!",
                        ))
                        .color(ChatColor::White),
                    ),
                    5,
                    50,
                    10,
                );
            }
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "全图所有队伍的床已被系统摧毁！",
                    "All beds have been destroyed! You will no longer respawn!",
                ))
                .color(ChatColor::Red)
                .bold(true),
            );
            let mut any_eliminated = false;
            for team_color in destroyed_bed_teams {
                if self.state != ArenaState::Playing {
                    break;
                }
                if self.eliminate_team_if_empty(team_color, global, hooks, server) {
                    any_eliminated = true;
                }
            }
            if any_eliminated && self.state == ArenaState::Playing {
                self.check_victory_after_elimination(global, hooks, server);
            }
            if self.state != ArenaState::Playing {
                return;
            }
        }
        if self.phase < GamePhase::SuddenDeath && t >= sched.sudden_death_secs {
            self.phase = GamePhase::SuddenDeath;
            let world = self.config.world_name.clone();
            let spawn_loc = self
                .config
                .spectator_spawn
                .unwrap_or(self.config.waiting_lobby)
                .to_location();
            let mut dragon_idx = 0usize;
            for team in self.teams.values() {
                if !team.eliminated {
                    let count = if team.upgrades.dragon_buff { 2 } else { 1 };
                    for idx in 0..count {
                        let dragon_name = if lang.is_en() {
                            format!("{} Dragon #{}", team.color.localized_display_name(lang), idx + 1)
                        } else {
                            format!("{} 末影龙 #{}", team.color.display_name(), idx + 1)
                        };
                        let eid = server.spawn_mob(
                            &world,
                            63,
                            spawn_loc,
                            Some(dragon_name),
                        );
                        if eid.0 != 0 {
                            self.active_dragons.push(ActiveDragon {
                                entity_id: eid,
                                team: team.color,
                                pos: spawn_loc,
                                angle: (dragon_idx as f64) * 1.57,
                                dive_target: None,
                                dive_ticks: 0,
                                hit_cooldown: HashMap::new(),
                            });
                            dragon_idx += 1;
                        }
                    }
                }
            }
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "绝杀时刻！末影龙已降临战场！",
                    "SUDDEN DEATH! Ender Dragons have been unleashed!",
                ))
                .color(ChatColor::DarkRed)
                .bold(true),
            );
        }
        if self.phase < GamePhase::GameEnd && t >= sched.game_over_secs {
            self.phase = GamePhase::GameEnd;
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(lang.tr(
                    "对局时间已耗尽，本场平局结束！",
                    "Time has run out! The game ended in a draw!",
                ))
                .color(ChatColor::Yellow)
                .bold(true),
            );
            self.finish_match(None, global, hooks, server);
        }
    }

    fn upgrade_generators(&mut self, gen_type: GeneratorType, new_tier: u8, new_period: u64) {
        for gen_rt in &mut self.generators {
            if gen_rt.gen_type == gen_type {
                gen_rt.tier = gen_rt.tier.max(new_tier);
                let cap_period = generator_period_secs(gen_type, gen_rt.tier).min(new_period);
                gen_rt.countdown_secs = gen_rt.countdown_secs.min(cap_period);
            }
        }
        self.pending_effects.push(DeferredEffect::GeneratorUpgrade(
            BedwarsGeneratorUpgradeEvent {
                arena_id: self.config.id.clone(),
                generator_type: gen_type,
                new_tier,
            },
        ));
    }

    fn collect_forge_spawns(
        &mut self,
        out: &mut Vec<PendingGeneratorSpawn>,
        server: &dyn ServerHandle,
    ) {
        let world = self.config.world_name.clone();

        for team in self.teams.values_mut() {
            if team.eliminated || team.forge_override.is_some() {
                continue;
            }
            let level = team.upgrades.iron_forge;
            let iron_period = 1;
            let iron_amount = match level {
                0 => 1,
                1 | 2 => 2,
                _ => 3,
            };
            let gold_period = match level {
                0 => 5,
                1 => 4,
                2 => 3,
                3 => 2,
                _ => 2,
            };

            team.forge_iron_secs += 1;
            if team.forge_iron_secs >= iron_period {
                team.forge_iron_secs = 0;
                let amt = capped_forge_amount(
                    server,
                    &world,
                    team.forge,
                    Currency::Iron.item_id(),
                    iron_amount,
                    48,
                );
                if amt > 0 {
                    out.push(PendingGeneratorSpawn {
                        arena_id: self.config.id.clone(),
                        world: world.clone(),
                        generator_type: GeneratorType::TeamIron,
                        team: Some(team.color),
                        location: team.forge,
                        item: ItemStack::new(Currency::Iron.item_id(), amt, 0),
                        nearby_recipients: Vec::new(),
                    });
                }
            }

            team.forge_gold_secs += 1;
            if team.forge_gold_secs >= gold_period {
                team.forge_gold_secs = 0;
                let amt = capped_forge_amount(
                    server,
                    &world,
                    team.forge,
                    Currency::Gold.item_id(),
                    1,
                    16,
                );
                if amt > 0 {
                    out.push(PendingGeneratorSpawn {
                        arena_id: self.config.id.clone(),
                        world: world.clone(),
                        generator_type: GeneratorType::TeamGold,
                        team: Some(team.color),
                        location: team.forge,
                        item: ItemStack::new(Currency::Gold.item_id(), amt, 0),
                        nearby_recipients: Vec::new(),
                    });
                }
            }

            if level >= 3 {
                let emerald_period = if level >= 4 { 10 } else { 15 };
                team.forge_emerald_secs += 1;
                if team.forge_emerald_secs >= emerald_period {
                    team.forge_emerald_secs = 0;
                    let amt = capped_forge_amount(
                        server,
                        &world,
                        team.forge,
                        Currency::Emerald.item_id(),
                        1,
                        4,
                    );
                    if amt > 0 {
                        out.push(PendingGeneratorSpawn {
                            arena_id: self.config.id.clone(),
                            world: world.clone(),
                            generator_type: GeneratorType::TeamEmerald,
                            team: Some(team.color),
                            location: team.forge,
                            item: ItemStack::new(Currency::Emerald.item_id(), amt, 0),
                            nearby_recipients: Vec::new(),
                        });
                    }
                }
            }
        }
    }

    fn collect_override_forge_spawns(
        &mut self,
        out: &mut Vec<PendingGeneratorSpawn>,
        server: &dyn ServerHandle,
    ) {
        let world = self.config.world_name.clone();

        for team in self.teams.values_mut() {
            if team.eliminated {
                continue;
            }
            let Some(ovr) = team.forge_override else {
                continue;
            };

            if ovr.iron_cap > 0 && ovr.iron_amount > 0 {
                team.forge_iron_ticks += 1;
                if team.forge_iron_ticks >= ovr.iron_ticks.max(1) {
                    team.forge_iron_ticks = 0;
                    let amt = capped_forge_amount(
                        server,
                        &world,
                        team.forge,
                        Currency::Iron.item_id(),
                        ovr.iron_amount,
                        ovr.iron_cap as u32,
                    );
                    if amt > 0 {
                        out.push(PendingGeneratorSpawn {
                            arena_id: self.config.id.clone(),
                            world: world.clone(),
                            generator_type: GeneratorType::TeamIron,
                            team: Some(team.color),
                            location: team.forge,
                            item: ItemStack::new(Currency::Iron.item_id(), amt, 0),
                            nearby_recipients: Vec::new(),
                        });
                    }
                }
            }

            if ovr.gold_cap > 0 && ovr.gold_amount > 0 {
                team.forge_gold_ticks += 1;
                if team.forge_gold_ticks >= ovr.gold_ticks.max(1) {
                    team.forge_gold_ticks = 0;
                    let amt = capped_forge_amount(
                        server,
                        &world,
                        team.forge,
                        Currency::Gold.item_id(),
                        ovr.gold_amount,
                        ovr.gold_cap as u32,
                    );
                    if amt > 0 {
                        out.push(PendingGeneratorSpawn {
                            arena_id: self.config.id.clone(),
                            world: world.clone(),
                            generator_type: GeneratorType::TeamGold,
                            team: Some(team.color),
                            location: team.forge,
                            item: ItemStack::new(Currency::Gold.item_id(), amt, 0),
                            nearby_recipients: Vec::new(),
                        });
                    }
                }
            }

            if let Some(em_ticks) = ovr.emerald_ticks {
                if ovr.emerald_cap > 0 && ovr.emerald_amount > 0 {
                    team.forge_emerald_ticks += 1;
                    if team.forge_emerald_ticks >= em_ticks.max(1) {
                        team.forge_emerald_ticks = 0;
                        let amt = capped_forge_amount(
                            server,
                            &world,
                            team.forge,
                            Currency::Emerald.item_id(),
                            ovr.emerald_amount,
                            ovr.emerald_cap as u32,
                        );
                        if amt > 0 {
                            out.push(PendingGeneratorSpawn {
                                arena_id: self.config.id.clone(),
                                world: world.clone(),
                                generator_type: GeneratorType::TeamEmerald,
                                team: Some(team.color),
                                location: team.forge,
                                item: ItemStack::new(Currency::Emerald.item_id(), amt, 0),
                                nearby_recipients: Vec::new(),
                            });
                        }
                    }
                }
            }
        }
    }

    fn collect_diamond_emerald_spawns(
        &mut self,
        out: &mut Vec<PendingGeneratorSpawn>,
        server: &dyn ServerHandle,
    ) {
        let world = self.config.world_name.clone();
        let lang = server.language();
        for gen_rt in &mut self.generators {
            if gen_rt.countdown_secs <= 1 {
                let (item_id, cap) = match gen_rt.gen_type {
                    GeneratorType::Diamond => (
                        Currency::Diamond.item_id(),
                        if self.config.team_size >= 3 { 8_u32 } else { 4_u32 },
                    ),
                    _ => (
                        Currency::Emerald.item_id(),
                        if self.config.team_size >= 3 { 4_u32 } else { 2_u32 },
                    ),
                };
                let period = generator_period_secs(gen_rt.gen_type, gen_rt.tier);
                let ground = server.count_dropped_items_near(&world, gen_rt.location, 3.0, item_id);
                if ground < cap {
                    out.push(PendingGeneratorSpawn {
                        arena_id: self.config.id.clone(),
                        world: world.clone(),
                        generator_type: gen_rt.gen_type,
                        team: None,
                        location: gen_rt.location,
                        item: ItemStack::new(item_id, 1, 0),
                        nearby_recipients: Vec::new(),
                    });
                }
                gen_rt.countdown_secs = period;
            } else {
                gen_rt.countdown_secs -= 1;
            }

            if gen_rt.tier != gen_rt.last_rendered_tier || gen_rt.hologram_ids.len() < 2 {
                let lines = generator_hologram_lines(
                    gen_rt.gen_type,
                    gen_rt.tier,
                    gen_rt.countdown_secs,
                    lang,
                );
                server.update_hologram(&gen_rt.hologram_ids, &lines);
                gen_rt.last_rendered_tier = gen_rt.tier;
            } else {
                // Only line 1 (countdown) changes on normal 1s ticks; Tier line 0 is static.
                let line = generator_countdown_line(gen_rt.countdown_secs, lang);
                server.update_hologram(&gen_rt.hologram_ids[1..2], std::slice::from_ref(&line));
            }
        }
    }

    fn tick_heal_pools(&self, server: &dyn ServerHandle) {
        let world = &self.config.world_name;
        for team in self.teams.values() {
            if !team.eliminated && team.upgrades.heal_pool {
                server.spawn_particle(
                    world,
                    21,
                    Location::new(team.spawn.x, team.spawn.y + 1.0, team.spawn.z, 0.0, 0.0, false),
                    (2.5, 1.0, 2.5),
                    0.0,
                    6,
                );
            }
        }
        for p in self.players.values() {
            if p.spectator || !p.alive {
                continue;
            }
            let Some(team_color) = p.team else { continue };
            let Some(team) = self.teams.get(&team_color) else {
                continue;
            };
            if !team.upgrades.heal_pool {
                continue;
            }
            if let Some(snap) = server.get_player(p.uuid) {
                if snap.world == *world && snap.location.distance_squared(&team.spawn) <= 100.0 {
                    server.add_potion_effect_if_stronger(p.uuid, 10, 0, 60);
                }
            }
        }
    }

    fn build_scoreboard_batch(
        &self,
        schedule: &a05777mc_bedwars_api::PhaseScheduleConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
    ) -> ScoreboardRenderBatch {
        let snap = self.snapshot(schedule);
        let custom_provider = hooks.read().scoreboard_provider.clone();
        let mut players: Vec<(Uuid, Option<TeamColor>, u32, u32, u32)> = self
            .players
            .values()
            .map(|p| (p.uuid, p.team, p.kills, p.final_kills, p.beds_broken))
            .collect();
        for &spec in &self.spectators {
            if !self.players.contains_key(&spec) {
                players.push((spec, None, 0, 0, 0));
            }
        }
        ScoreboardRenderBatch {
            arena_id: self.config.id.clone(),
            snapshot: snap,
            state: self.state,
            phase: self.phase,
            players,
            custom_provider,
            last_rendered_sidebar: Arc::clone(&self.last_rendered_sidebar),
        }
    }

    /// Renders sidebar scoreboards outside `Mutex<ArenaRuntime>` using shared precomputed
    /// templates and per-player diff caching so unchanged sidebars emit 0 packets.
    /// Keeps 8-team sidebars strictly `<= 15` lines to fit within Minecraft 1.8.9's sidebar limit.
    pub fn render_scoreboard_batch(batch: &ScoreboardRenderBatch, server: &dyn ServerHandle) {
        if batch.players.is_empty() {
            return;
        }
        let lang = server.language();
        let date_str = Utc::now().format("%m/%d/%y").to_string();
        let snap = &batch.snapshot;
        let sb_title = lang.tr("§e§l起床战争", "§e§lBED WARS");

        let send_if_changed = |pid: Uuid, title: &str, lines: Vec<String>| {
            let mut cache = batch.last_rendered_sidebar.lock();
            if cache
                .get(&pid)
                .is_some_and(|(prev_t, prev_l)| prev_t == title && *prev_l == lines)
            {
                return;
            }
            server.set_sidebar_scoreboard(pid, title, &lines);
            cache.insert(pid, (title.to_string(), lines));
        };

        if batch.state != ArenaState::Playing {
            let status_line = match (batch.state, snap.countdown_secs) {
                (ArenaState::Starting, Some(rem)) => {
                    if lang.is_en() {
                        format!("§fStarting in: §a{rem}s")
                    } else {
                        format!("§f即将开始：§a{rem}秒")
                    }
                }
                _ => lang.tr("§f状态：§a等待玩家中...", "§fWaiting...").to_string(),
            };
            let shared_lines = if lang.is_en() {
                vec![
                    format!("§7{date_str}  §8{}", batch.arena_id),
                    String::new(),
                    format!("§fMap: §a{}", snap.localized_display_name(lang)),
                    format!("§fPlayers: §a{}/{}", snap.player_count, snap.max_players),
                    " ".to_string(),
                    status_line,
                    format!("§fMode: §a{}", snap.mode.localized_display_name(lang)),
                    "  ".to_string(),
                    "§etest.rustmc.dev".to_string(),
                    "§7by a05777".to_string(),
                ]
            } else {
                vec![
                    format!("§7{date_str}  §8{}", batch.arena_id),
                    String::new(),
                    format!("§f地图：§a{}", snap.display_name),
                    format!("§f玩家：§a{}/{}", snap.player_count, snap.max_players),
                    " ".to_string(),
                    status_line,
                    format!("§f模式：§a{}", snap.mode.display_name()),
                    "  ".to_string(),
                    "§etest.rustmc.dev".to_string(),
                    "§7by a05777".to_string(),
                ]
            };
            for &(pid, _, _, _, _) in &batch.players {
                send_if_changed(pid, sb_title, shared_lines.clone());
            }
            return;
        }

        if let Some(ref provider) = batch.custom_provider {
            for &(pid, p_team, kills, final_kills, beds_broken) in &batch.players {
                let (title, lines) = provider.build_sidebar(
                    snap,
                    pid,
                    p_team,
                    kills,
                    final_kills,
                    beds_broken,
                );
                send_if_changed(pid, &title, lines);
            }
            return;
        }

        // Precompute shared Playing sidebar template once per arena; patch only the personal
        // `(YOU)` marker and kills/beds lines per player.
        let compact = snap.teams.len() > 4;
        let event_line = if lang.is_en() {
            format!(
                "§f{}: §a{}",
                batch.phase.localized_next_event_name(lang),
                format_mm_ss(snap.phase_remaining_secs)
            )
        } else {
            format!(
                "§f{}：§a{}",
                batch.phase.next_event_name(),
                format_mm_ss(snap.phase_remaining_secs)
            )
        };
        let mut template = if compact {
            vec![
                format!("§7{date_str}  §8{}", batch.arena_id),
                event_line,
            ]
        } else {
            vec![
                format!("§7{date_str}  §8{}", batch.arena_id),
                String::new(),
                event_line,
                " ".to_string(),
            ]
        };
        let team_start_idx = template.len();
        for ts in &snap.teams {
            let status = if ts.eliminated {
                "§c✘".to_string()
            } else if ts.bed_alive {
                "§a✔".to_string()
            } else {
                format!("§e{}", ts.alive_players.len())
            };
            let team_line = if lang.is_en() {
                format!(
                    "{}[{}] §f{}: {}",
                    ts.color.color_code(),
                    ts.color.localized_short_code(lang),
                    ts.color.localized_display_name(lang),
                    status
                )
            } else {
                format!(
                    "{}[{}] §f{}：{}",
                    ts.color.color_code(),
                    ts.color.short_code(),
                    ts.color.display_name(),
                    status
                )
            };
            template.push(team_line);
        }
        let stats_start_idx;
        if compact {
            template.push(" ".to_string());
            stats_start_idx = template.len();
            template.push(String::new());
            template.push(String::new());
            template.push("§etest.rustmc.dev".to_string());
            template.push("§7by a05777".to_string());
        } else {
            template.push("  ".to_string());
            stats_start_idx = template.len();
            template.push(String::new());
            template.push(String::new());
            template.push(String::new());
            template.push("   ".to_string());
            template.push("§etest.rustmc.dev".to_string());
            template.push("§7by a05777".to_string());
        }
        let you_suffix = lang.tr(" §7(你)", " §7(YOU)");

        for &(pid, p_team, kills, final_kills, beds_broken) in &batch.players {
            let mut lines = template.clone();
            if let Some(team_color) = p_team {
                if let Some(offset) = snap.teams.iter().position(|t| t.color == team_color) {
                    lines[team_start_idx + offset].push_str(you_suffix);
                }
            }
            if compact {
                if lang.is_en() {
                    lines[stats_start_idx] =
                        format!("§fKills: §a{kills} §7| §fFinals: §a{final_kills}");
                    lines[stats_start_idx + 1] = format!("§fBeds Broken: §a{beds_broken}");
                } else {
                    lines[stats_start_idx] =
                        format!("§f击杀数：§a{kills} §7| §f终杀：§a{final_kills}");
                    lines[stats_start_idx + 1] = format!("§f拆床数：§a{beds_broken}");
                }
            } else if lang.is_en() {
                lines[stats_start_idx] = format!("§fKills: §a{kills}");
                lines[stats_start_idx + 1] = format!("§fFinal Kills: §a{final_kills}");
                lines[stats_start_idx + 2] = format!("§fBeds Broken: §a{beds_broken}");
            } else {
                lines[stats_start_idx] = format!("§f击杀数：§a{kills}");
                lines[stats_start_idx + 1] = format!("§f最终击杀：§a{final_kills}");
                lines[stats_start_idx + 2] = format!("§f拆床数：§a{beds_broken}");
            }
            send_if_changed(pid, sb_title, lines);
        }
    }

    fn tablist_team_key(team: TeamColor) -> String {
        format!("bw_{}", team.color_code().trim_start_matches('§'))
    }

    fn remove_player_tablist_entries(
        &self,
        leaving_uuid: Uuid,
        leaving_name: &str,
        leaving_team: Option<TeamColor>,
        server: &dyn ServerHandle,
    ) {
        if let Some(lt) = leaving_team {
            let l_key = Self::tablist_team_key(lt);
            server.remove_tablist_team_entry(leaving_uuid, &l_key, leaving_name);
            for viewer in self.players.keys().chain(self.spectators.iter()) {
                if *viewer != leaving_uuid {
                    server.remove_tablist_team_entry(*viewer, &l_key, leaving_name);
                }
            }
        }
        for other in self.players.values() {
            if let Some(ot) = other.team {
                let o_key = Self::tablist_team_key(ot);
                server.remove_tablist_team_entry(leaving_uuid, &o_key, &other.username);
            }
        }
    }

    fn refresh_tablist(&self, server: &dyn ServerHandle) {
        let viewers: Vec<Uuid> = self
            .players
            .keys()
            .chain(self.spectators.iter())
            .copied()
            .collect();
        let lang = server.language();
        for &viewer in &viewers {
            for p in self.players.values() {
                if let Some(team) = p.team {
                    let prefix = format!(
                        "{}[{}] ",
                        team.color_code(),
                        team.localized_short_code(lang)
                    );
                    let team_key = Self::tablist_team_key(team);
                    server.set_tablist_team_ex(
                        viewer,
                        &team_key,
                        &p.username,
                        &prefix,
                        "",
                        team.scoreboard_color_id(),
                        true,
                    );
                }
            }
        }
    }

    /// Outcome of validating a block break under arena lock.
    pub fn prepare_block_break(
        &mut self,
        player_uuid: Uuid,
        pos: BlockPos,
        previous_state: BlockState,
        server: &dyn ServerHandle,
    ) -> BlockBreakPlan {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return BlockBreakPlan::Reject;
        }
        let Some(breaker) = self.players.get(&player_uuid).cloned() else {
            return BlockBreakPlan::Reject;
        };
        if breaker.spectator || !breaker.alive {
            return BlockBreakPlan::Reject;
        }

        // Only treat `(bed_foot | bed_head)` as a bed hit while that team's bed is still alive;
        // once broken, players must be allowed to break blocks they placed on top of old bed spots.
        let hit_team = self
            .teams
            .values()
            .find(|t| t.bed_alive && (t.bed_foot == pos || t.bed_head == pos))
            .map(|t| t.color);

        let lang = server.language();
        if let Some(bed_team) = hit_team {
            if Some(bed_team) == breaker.team {
                let _ = server.send_message(
                    player_uuid,
                    ChatComponent::text(lang.tr(
                        "不能破坏自己队伍的床！",
                        "You can't destroy your own bed!",
                    ))
                    .color(ChatColor::Red),
                );
                return BlockBreakPlan::Reject;
            }
            return BlockBreakPlan::NeedsBedEvent(BedBreakCandidate {
                event: BedwarsBedBreakEvent {
                    arena_id: self.config.id.clone(),
                    team: bed_team,
                    breaker_uuid: player_uuid,
                    breaker_name: breaker.username,
                    breaker_team: breaker.team,
                    cancelled: false,
                },
                team: bed_team,
            });
        }

        if self.block_tracker.is_player_placed(pos) || self.water_sources.contains(&pos) {
            self.block_tracker.record_break(pos, previous_state);
            self.active_sponges.retain(|(p, _)| *p != pos);
            self.push_replay_block_change(pos, previous_state, BlockState::AIR);
            let removed_source = self.water_sources.remove(&pos);
            let removed_managed = self.managed_water_blocks.remove(&pos).is_some();
            if removed_source || removed_managed {
                let world = self.config.world_name.clone();
                self.drain_unfed_water(&world, pos, server);
            }
            return BlockBreakPlan::AllowPlaced;
        }

        let _ = server.send_message(
            player_uuid,
            ChatComponent::text(lang.tr(
                "只能破坏玩家放置的方块！",
                "You can only break blocks placed by a player!",
            ))
            .color(ChatColor::Red),
        );
        BlockBreakPlan::Reject
    }

    /// Commits a non-cancelled bed break under arena lock and checks team elimination.
    pub fn commit_bed_break(
        &mut self,
        player_uuid: Uuid,
        bed_team: TeamColor,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing {
            return false;
        }
        let Some(breaker) = self.players.get(&player_uuid).cloned() else {
            return false;
        };
        if breaker.spectator || !breaker.alive || Some(bed_team) == breaker.team {
            return false;
        }
        let Some(team_rt) = self.teams.get_mut(&bed_team) else {
            return false;
        };
        if !team_rt.bed_alive {
            return false;
        }
        team_rt.bed_alive = false;
        let foot = team_rt.bed_foot;
        let head = team_rt.bed_head;
        let foot_orig = team_rt.bed_foot_orig;
        let head_orig = team_rt.bed_head_orig;
        self.mark_snapshot_dirty();

        let world = self.config.world_name.clone();
        self.block_tracker.record_change(foot, foot_orig, false);
        self.block_tracker.record_change(head, head_orig, false);
        server.set_blocks_batch(&world, &[(foot, BlockState::AIR), (head, BlockState::AIR)]);
        self.push_replay_block_change(foot, foot_orig, BlockState::AIR);
        self.push_replay_block_change(head, head_orig, BlockState::AIR);
        self.push_replay_custom_event(
            "bed_break",
            Some(player_uuid),
            None,
            bed_team.localized_display_name(ServerLanguage::En),
        );

        if let Some(p_mut) = self.players.get_mut(&player_uuid) {
            p_mut.beds_broken += 1;
        }

        {
            let hooks_guard = hooks.read();
            let _ = hooks_guard.update_stats(player_uuid, &breaker.username, |st| {
                st.beds_broken += 1;
                st.coins += global.rewards.bed_break_coins;
                st.add_xp(global.rewards.bed_break_xp);
            });
        }

        let bed_loc = Location::new(
            f64::from(foot.x) + 0.5,
            f64::from(foot.y) + 0.5,
            f64::from(foot.z) + 0.5,
            0.0,
            0.0,
            true,
        );
        let cosmetics = hooks.read().cosmetics.clone();
        for hook in cosmetics {
            self.pending_effects.push(DeferredEffect::CosmeticBedBreak {
                hook,
                arena_id: self.config.id.clone(),
                breaker: player_uuid,
                team: bed_team,
                loc: bed_loc,
            });
        }

        let lang = server.language();
        let bed_msg = if lang.is_en() {
            format!(
                "BED DESTRUCTION > {} Bed was destroyed by {}!",
                bed_team.localized_display_name(lang),
                breaker.username
            )
        } else {
            format!(
                "床已被摧毁 > {}的床被 {} 破坏了！",
                bed_team.display_name(),
                breaker.username
            )
        };
        self.broadcast_arena_chat(
            server,
            ChatComponent::text(bed_msg)
                .color(ChatColor::White)
                .bold(true),
        );

        for pid in self.players.keys().chain(self.spectators.iter()) {
            let loc = server
                .get_player(*pid)
                .map(|s| s.location)
                .unwrap_or(bed_loc);
            server.play_sound(*pid, "mob.wither.death", loc, 1.0, 1.0);
        }

        for member in self.players.values().filter(|m| m.team == Some(bed_team)) {
            let _ = server.send_title(
                member.uuid,
                Some(
                    ChatComponent::text(lang.tr("床已被摧毁！", "BED DESTROYED!"))
                        .color(ChatColor::Red)
                        .bold(true),
                ),
                Some(
                    ChatComponent::text(lang.tr(
                        "死亡后将无法复活！",
                        "You will no longer respawn!",
                    ))
                    .color(ChatColor::White),
                ),
                5,
                50,
                10,
            );
            let loc = server
                .get_player(member.uuid)
                .map(|s| s.location)
                .unwrap_or(bed_loc);
            server.play_sound(member.uuid, "mob.enderdragon.growl", loc, 1.0, 1.0);
        }

        // Immediately check elimination if the victim team currently has no alive online members
        self.check_team_elimination_and_victory(bed_team, global, hooks, server);
        true
    }

    /// Validates block placement under arena lock; returns special event plan if placing TNT/Tower/Sponge.
    pub fn prepare_block_place(
        &mut self,
        player_uuid: Uuid,
        pos: BlockPos,
        new_state: BlockState,
        server: &dyn ServerHandle,
    ) -> BlockPlaceOutcome {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return BlockPlaceOutcome::Rejected;
        }
        let Some(player) = self.players.get(&player_uuid).cloned() else {
            return BlockPlaceOutcome::Rejected;
        };
        if player.spectator || !player.alive {
            return BlockPlaceOutcome::Rejected;
        }

        let lang = server.language();
        if !self.is_within_bounds(pos) {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(lang.tr(
                    "不能在竞技场边界外放置方块！",
                    "You can't place blocks outside the arena bounds!",
                ))
                .color(ChatColor::Red),
            );
            return BlockPlaceOutcome::Rejected;
        }

        if self.is_in_protected_zone(pos) {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(lang.tr(
                    "不能在出生点、床或资源点附近放置方块！",
                    "You can't place blocks near a spawn, bed, or generator!",
                ))
                .color(ChatColor::Red),
            );
            return BlockPlaceOutcome::Rejected;
        }

        let block_loc = Location::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
            0.0,
            0.0,
            true,
        );

        let world = self.config.world_name.clone();
        let prev = server.get_block_in(&world, pos);

        let special_kind = match new_state.block_id() {
            46 => Some(SpecialItemKind::AutoTnt),
            54 => Some(SpecialItemKind::PopupTower),
            19 => Some(SpecialItemKind::Sponge),
            _ => None,
        };
        if let Some(kind) = special_kind {
            return BlockPlaceOutcome::NeedsSpecialEvent {
                kind,
                pos,
                block_loc,
                prev_state: prev,
            };
        }

        self.block_tracker.record_change(pos, prev, true);
        self.push_replay_block_change(pos, prev, new_state);
        let removed_source = self.water_sources.remove(&pos);
        let removed_managed = self.managed_water_blocks.remove(&pos).is_some();
        if removed_source || removed_managed {
            self.drain_unfed_water(&world, pos, server);
        }
        BlockPlaceOutcome::Allowed
    }

    /// Commits a non-cancelled special block placement (`AutoTnt`, `PopupTower`, `Sponge`).
    /// Returns `true` if raw `BlockPlaceEvent` should be cancelled (TNT spawns a PrimedTnt entity;
    /// Pop-up Tower leaves no chest).
    pub fn commit_special_block_place(
        &mut self,
        player_uuid: Uuid,
        pos: BlockPos,
        kind: SpecialItemKind,
        prev_state: BlockState,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing {
            return true;
        }
        let Some(player) = self.players.get(&player_uuid).cloned() else {
            return true;
        };
        if player.spectator || !player.alive {
            return true;
        }
        let world = self.config.world_name.clone();
        let team = player.team.unwrap_or(TeamColor::Red);
        match kind {
            SpecialItemKind::AutoTnt => {
                if !consume_held_item_by_id(server, player_uuid, 46, None) {
                    return true;
                }
                let spawn_loc = Location::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y),
                    f64::from(pos.z) + 0.5,
                    0.0,
                    0.0,
                    false,
                );
                let eid = server.spawn_object(&world, 50, spawn_loc, (0.0, 0.2, 0.0), 0);
                server.play_sound_world(&world, "game.tnt.primed", spawn_loc, 1.0, 1.0);
                self.active_tnts.push(ActiveTntFuse {
                    entity_id: eid,
                    pos: spawn_loc,
                    vx: 0.0,
                    vy: 0.2,
                    vz: 0.0,
                    owner: player_uuid,
                    owner_team: team,
                    ticks_remaining: 52,
                });
                true
            }
            SpecialItemKind::PopupTower => {
                let bounds = Some((
                    self.config.bounds_min.to_block_pos(),
                    self.config.bounds_max.to_block_pos(),
                ));
                let (protected_centers, bed_blocks) = self.protected_zones();
                let player_locs = self.alive_player_locations(&world, server);
                let player_yaw = server
                    .get_player(player_uuid)
                    .map(|s| s.location.yaw)
                    .unwrap_or(0.0);
                let planned = plan_popup_tower_blocks(
                    &world,
                    pos,
                    team,
                    player_yaw,
                    bounds,
                    &protected_centers,
                    &bed_blocks,
                    &player_locs,
                    server,
                );
                if planned.is_empty() {
                    return true;
                }
                if !consume_held_item_by_id(server, player_uuid, 54, None) {
                    return true;
                }
                self.active_towers.push(ActivePopupTower {
                    owner: player_uuid,
                    origin: pos,
                    queue: VecDeque::from(planned),
                });
                true
            }
            SpecialItemKind::Sponge => {
                let absorbed =
                    absorb_water_around_tracked(&world, pos, &mut self.block_tracker, server);
                for &(wpos, old_water) in &absorbed {
                    self.water_sources.remove(&wpos);
                    self.managed_water_blocks.remove(&wpos);
                    self.push_replay_block_change(wpos, old_water, BlockState::AIR);
                }
                let removed_self_src = self.water_sources.remove(&pos);
                let removed_self_managed = self.managed_water_blocks.remove(&pos).is_some();
                if !absorbed.is_empty() || removed_self_src || removed_self_managed {
                    self.drain_unfed_water(&world, pos, server);
                }
                // Record AFTER absorption/draining so placing Sponge directly onto water still
                // keeps `pos` marked as player-placed (breakable + rolled back on reset).
                self.block_tracker.record_change(pos, prev_state, true);
                self.push_replay_block_change(pos, prev_state, BlockState::new(19, 0));
                let block_loc = Location::new(
                    f64::from(pos.x) + 0.5,
                    f64::from(pos.y) + 0.5,
                    f64::from(pos.z) + 0.5,
                    0.0,
                    0.0,
                    true,
                );
                server.play_sound_world(&world, "liquid.splash", block_loc, 1.0, 1.0);
                server.spawn_particle(&world, 0, block_loc, (0.6, 0.6, 0.6), 0.05, 16);
                self.active_sponges.push((pos, 20));
                false
            }
            _ => false,
        }
    }

    /// Validates whether `player_uuid` can use a right-click special item right now.
    pub fn prepare_special_interact(
        &self,
        player_uuid: Uuid,
        server: &dyn ServerHandle,
    ) -> Option<PreparedSpecialInteract> {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return None;
        }
        let player = self.players.get(&player_uuid)?;
        if player.spectator || !player.alive {
            return None;
        }
        let snap = server.get_player(player_uuid)?;
        Some(PreparedSpecialInteract {
            arena_id: self.config.id.clone(),
            team: player.team.unwrap_or(TeamColor::Red),
            location: snap.location,
            held_slot: snap.held_slot,
        })
    }

    /// Executes a non-cancelled built-in special item interaction under arena lock.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_special_item(
        &mut self,
        player_uuid: Uuid,
        kind: SpecialItemKind,
        loc: Location,
        held_slot: u8,
        item_id: i16,
        clicked_block: Option<BlockPos>,
        face: Option<Direction>,
        server: &dyn ServerHandle,
    ) -> bool {
        self.execute_special_item_with_damage(
            player_uuid,
            kind,
            loc,
            held_slot,
            item_id,
            default_expected_damage(kind, item_id),
            clicked_block,
            face,
            server,
        )
    }

    /// Executes a non-cancelled built-in special item interaction under arena lock with exact
    /// `(item_id, item_damage)` atomic consumption BEFORE executing side effects.
    #[allow(clippy::too_many_arguments)]
    pub fn execute_special_item_with_damage(
        &mut self,
        player_uuid: Uuid,
        kind: SpecialItemKind,
        loc: Location,
        held_slot: u8,
        item_id: i16,
        item_damage: Option<i16>,
        clicked_block: Option<BlockPos>,
        face: Option<Direction>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return false;
        }
        let Some(player) = self.players.get(&player_uuid).cloned() else {
            return false;
        };
        if player.spectator || !player.alive {
            return false;
        }
        let team = player.team.unwrap_or(TeamColor::Red);
        let world = self.config.world_name.clone();
        let eye_y = loc.y
            + if server.is_player_sneaking(player_uuid) {
                1.27
            } else {
                1.62
            };
        let shooter_eid = server
            .get_player(player_uuid)
            .map(|s| s.entity_id)
            .unwrap_or(EntityId(0));

        match kind {
            SpecialItemKind::Fireball => {
                if self.is_fireball_on_cooldown(player_uuid) {
                    return true;
                }
                if !consume_held_item_matching(server, player_uuid, held_slot, 385, item_damage) {
                    return true;
                }
                self.last_fireball_tick.insert(player_uuid, self.tick_counter);
                let (dx, dy, dz) = look_vector(loc.yaw, loc.pitch);
                let eye_pos = Location::new(loc.x, eye_y, loc.z, loc.yaw, loc.pitch, false);
                let mut spawn_pos = Location::new(
                    loc.x + dx * 0.72,
                    eye_y + dy * 0.72,
                    loc.z + dz * 0.72,
                    loc.yaw,
                    loc.pitch,
                    false,
                );
                // If player is pressed directly against a solid wall, spawn at eye_pos so step 1 impacts the wall face
                if is_solid_collision(server.get_block_in(&world, spawn_pos.block_pos())) {
                    spawn_pos = eye_pos;
                }
                let (vx, vy, vz) = (dx * 1.25, dy * 1.25, dz * 1.25);
                let eid =
                    server.spawn_object(&world, 63, spawn_pos, (vx, vy, vz), shooter_eid.0);
                server.play_sound_world(&world, "mob.ghast.fireball", spawn_pos, 1.0, 1.0);
                self.active_fireballs.push(ActiveFireball {
                    entity_id: eid,
                    owner: player_uuid,
                    owner_team: team,
                    pos: spawn_pos,
                    vx,
                    vy,
                    vz,
                    ticks_remaining: 120,
                    age_ticks: 0,
                });
            }
            SpecialItemKind::BridgeEgg => {
                if !consume_held_item_matching(server, player_uuid, held_slot, 344, item_damage) {
                    return true;
                }
                let (dx, dy, dz) = look_vector(loc.yaw, loc.pitch);
                let eye_pos = Location::new(loc.x, eye_y, loc.z, loc.yaw, loc.pitch, false);
                let (vx, vy, vz) = (dx * 1.4, dy * 1.4, dz * 1.4);
                let eid =
                    server.spawn_object(&world, 62, eye_pos, (vx, vy, vz), shooter_eid.0);
                server.play_sound_world(&world, "random.bow", eye_pos, 0.5, 0.4);
                self.active_eggs.push(ActiveBridgeEgg {
                    entity_id: eid,
                    owner: player_uuid,
                    team,
                    pos: eye_pos,
                    vx,
                    vy,
                    vz,
                    ticks_remaining: 30,
                    pending_blocks: Vec::new(),
                });
            }
            SpecialItemKind::Bedbug => {
                let expected_dmg = item_damage.or_else(|| default_expected_damage(kind, item_id));
                if !consume_held_item_matching(server, player_uuid, held_slot, item_id, expected_dmg)
                {
                    return true;
                }
                let (dx, dy, dz) = look_vector(loc.yaw, loc.pitch);
                let eye_pos = Location::new(loc.x, eye_y, loc.z, loc.yaw, loc.pitch, false);
                let (vx, vy, vz) = (dx * 1.5, dy * 1.5, dz * 1.5);
                let eid =
                    server.spawn_object(&world, 61, eye_pos, (vx, vy, vz), shooter_eid.0);
                server.play_sound_world(&world, "random.bow", eye_pos, 0.5, 0.4);
                self.active_bedbugs.push(ActiveBedbugSnowball {
                    entity_id: eid,
                    owner: player_uuid,
                    team,
                    pos: eye_pos,
                    vx,
                    vy,
                    vz,
                    ticks_remaining: 80,
                });
            }
            SpecialItemKind::DreamDefender => {
                let spawn_loc = match (clicked_block, face) {
                    (Some(bp), Some(dir)) => {
                        let target = bp.offset(dir);
                        Location::new(
                            f64::from(target.x) + 0.5,
                            f64::from(target.y),
                            f64::from(target.z) + 0.5,
                            loc.yaw,
                            0.0,
                            true,
                        )
                    }
                    _ => loc,
                };
                if !self.is_within_bounds(spawn_loc.block_pos()) {
                    let _ = server.send_message(
                        player_uuid,
                        ChatComponent::text(server.language().tr(
                            "不能在竞技场边界外召唤梦境守护者！",
                            "You can't spawn a Dream Defender outside the arena bounds!",
                        ))
                        .color(ChatColor::Red),
                    );
                    return true;
                }
                let expected_dmg = item_damage.or_else(|| default_expected_damage(kind, item_id));
                if !consume_held_item_matching(server, player_uuid, held_slot, item_id, expected_dmg)
                {
                    return true;
                }
                self.spawn_arena_mob(
                    &world,
                    ArenaMobKind::IronGolem,
                    player_uuid,
                    team,
                    spawn_loc,
                    server,
                );
            }
            SpecialItemKind::InvisibilityPotion
            | SpecialItemKind::SpeedPotion
            | SpecialItemKind::JumpPotion
            | SpecialItemKind::MagicMilk
            | SpecialItemKind::GoldenApple
            | SpecialItemKind::AutoTnt
            | SpecialItemKind::PopupTower
            | SpecialItemKind::Sponge
            | SpecialItemKind::EnderPearl
            | SpecialItemKind::WaterBucket
            | SpecialItemKind::Custom => {
                return false;
            }
        }
        true
    }

    /// Executes a BedWars consumable item after the authentic 32-tick eat/drink animation completes
    /// (`PlayerItemConsumeEvent`): Golden Apple, Speed II, Jump V, Invisibility, or Magic Milk.
    pub fn execute_consumable(
        &mut self,
        player_uuid: Uuid,
        kind: SpecialItemKind,
        slot: usize,
        item_id: i16,
        server: &dyn ServerHandle,
    ) -> bool {
        self.execute_consumable_with_damage(
            player_uuid,
            kind,
            slot,
            item_id,
            default_expected_damage(kind, item_id),
            server,
        )
    }

    /// Executes a BedWars consumable item with exact `(item_id, item_damage)` atomic consumption
    /// BEFORE applying potion/milk effects.
    pub fn execute_consumable_with_damage(
        &mut self,
        player_uuid: Uuid,
        kind: SpecialItemKind,
        slot: usize,
        item_id: i16,
        item_damage: Option<i16>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return false;
        }
        let Some(player) = self.players.get(&player_uuid) else {
            return false;
        };
        if player.spectator || !player.alive {
            return false;
        }
        let expected_dmg = item_damage.or_else(|| default_expected_damage(kind, item_id));

        match kind {
            SpecialItemKind::GoldenApple => {
                if !consume_slot_or_item_id(server, player_uuid, slot, item_id, expected_dmg) {
                    return true;
                }
                // Authentic 1.8.9 Golden Apple: Regen II (100t) + Absorption I (2400t), NO instant +4 HP hack!
                server.add_potion_effect(player_uuid, 10, 1, 100);
                server.add_potion_effect(player_uuid, 22, 0, 2400);
                true
            }
            SpecialItemKind::SpeedPotion => {
                if !consume_slot_or_item_id(server, player_uuid, slot, item_id, expected_dmg) {
                    return true;
                }
                server.add_potion_effect(player_uuid, 1, 1, 900);
                true
            }
            SpecialItemKind::JumpPotion => {
                if !consume_slot_or_item_id(server, player_uuid, slot, item_id, expected_dmg) {
                    return true;
                }
                server.add_potion_effect(player_uuid, 8, 4, 900);
                true
            }
            SpecialItemKind::InvisibilityPotion => {
                if !consume_slot_or_item_id(server, player_uuid, slot, item_id, expected_dmg) {
                    return true;
                }
                server.add_potion_effect(player_uuid, 14, 0, 600);
                server.set_invisible(player_uuid, true);
                if let Some(p_mut) = self.players.get_mut(&player_uuid) {
                    p_mut.invis_ticks_left = 600;
                    p_mut.last_invis_pos = server
                        .get_player(player_uuid)
                        .map(|s| (s.location.x, s.location.y, s.location.z));
                }
                true
            }
            SpecialItemKind::MagicMilk => {
                if !consume_slot_or_item_id(server, player_uuid, slot, item_id, expected_dmg) {
                    return true;
                }
                if let Some(p_mut) = self.players.get_mut(&player_uuid) {
                    p_mut.trap_immune_ticks = 600;
                }
                let _ = server.send_message(
                    player_uuid,
                    ChatComponent::text(server.language().tr(
                        "已饮用魔法牛奶！获得 30 秒陷阱免疫效果。",
                        "You drank Magic Milk! You won't trigger traps for 30 seconds.",
                    ))
                    .color(ChatColor::Aqua),
                );
                true
            }
            _ => false,
        }
    }

    fn is_within_bounds(&self, pos: BlockPos) -> bool {
        pos.x >= self.config.bounds_min.x
            && pos.x <= self.config.bounds_max.x
            && pos.y >= self.config.bounds_min.y
            && pos.y <= self.config.bounds_max.y
            && pos.z >= self.config.bounds_min.z
            && pos.z <= self.config.bounds_max.z
    }

    /// Returns `true` if the block at `pos` in this arena is a chest (`54`/`146`) or ender chest (`130`).
    pub fn is_container_block(&self, pos: BlockPos, server: &dyn ServerHandle) -> bool {
        matches!(
            server.get_block_in(&self.config.world_name, pos).block_id(),
            54 | 130 | 146
        )
    }

    /// Returns `true` if the block at `pos` in this arena is a Crafting Table (`58`).
    pub fn is_crafting_table_block(&self, pos: BlockPos, server: &dyn ServerHandle) -> bool {
        server.get_block_in(&self.config.world_name, pos).block_id() == BLOCK_CRAFTING_TABLE
    }

    /// Returns `true` if the block at `pos` in this arena is an Enchanting Table (`116`).
    pub fn is_enchanting_table_block(&self, pos: BlockPos, server: &dyn ServerHandle) -> bool {
        server.get_block_in(&self.config.world_name, pos).block_id() == BLOCK_ENCHANTING_TABLE
    }

    /// Returns `true` if the block at `pos` in this arena is an Anvil (`145`).
    pub fn is_anvil_block(&self, pos: BlockPos, server: &dyn ServerHandle) -> bool {
        server.get_block_in(&self.config.world_name, pos).block_id() == BLOCK_ANVIL
    }

    /// Validates right-clicking a chest (`54`/`146`) or ender chest (`130`) inside this arena.
    /// Returns `true` if the interaction must be cancelled (non-playing/spectator/dead players,
    /// or enemy players attempting to open an alive team's base chest within 16 blocks of spawn/forge
    /// when closer to that enemy base than their own).
    pub fn should_cancel_container_interact(
        &self,
        player_uuid: Uuid,
        pos: BlockPos,
        server: &dyn ServerHandle,
    ) -> bool {
        self.should_cancel_container_interact_with_item(player_uuid, pos, None, server)
    }

    /// Same as [`Self::should_cancel_container_interact`], skipping enemy-chest cancellation when
    /// the player is sneaking with a non-empty held item (block/water placement against chest).
    pub fn should_cancel_container_interact_with_item(
        &self,
        player_uuid: Uuid,
        pos: BlockPos,
        event_item: Option<&ItemStack>,
        server: &dyn ServerHandle,
    ) -> bool {
        let block_id = server.get_block_in(&self.config.world_name, pos).block_id();
        if !matches!(block_id, 54 | 130 | 146) {
            return false;
        }
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return true;
        }
        let Some(player) = self.players.get(&player_uuid) else {
            return true;
        };
        if player.spectator || !player.alive {
            return true;
        }
        if block_id == 130 {
            return false;
        }
        // Sneaking with a non-empty item places/uses that item against the chest rather than opening it.
        if server.is_player_sneaking(player_uuid) {
            let holding_item = event_item.is_some_and(|s| !s.is_empty())
                || server.get_player(player_uuid).is_some_and(|snap| {
                    let held_idx = 36 + usize::from(snap.held_slot);
                    server
                        .get_player_slot(player_uuid, held_idx)
                        .is_some_and(|s| !s.is_empty())
                });
            if holding_item {
                return false;
            }
        }
        let chest_loc = Location::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
            0.0,
            0.0,
            true,
        );
        let own_dist_sq = player
            .team
            .and_then(|tc| self.teams.get(&tc))
            .map(|own| {
                chest_loc
                    .distance_squared(&own.spawn)
                    .min(chest_loc.distance_squared(&own.forge))
            })
            .unwrap_or(f64::INFINITY);
        let blocked_enemy_chest = self.teams.values().any(|team| {
            if team.eliminated || Some(team.color) == player.team {
                return false;
            }
            let enemy_dist_sq = chest_loc
                .distance_squared(&team.spawn)
                .min(chest_loc.distance_squared(&team.forge));
            enemy_dist_sq <= 256.0 && enemy_dist_sq < own_dist_sq
        });
        if blocked_enemy_chest {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(server.language().tr(
                    "不能打开尚未被淘汰的敌方队伍箱子！",
                    "You can't open this chest until its team is eliminated!",
                ))
                .color(ChatColor::Red),
            );
            return true;
        }
        false
    }

    fn is_in_protected_zone(&self, pos: BlockPos) -> bool {
        let block_loc = Location::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 0.5,
            f64::from(pos.z) + 0.5,
            0.0,
            0.0,
            true,
        );
        const NPC_GEN_RADIUS_SQ: f64 = 1.5 * 1.5;
        let in_team_zone = self.teams.values().any(|team| {
            let shop_head = Location::new(
                team.shop_npc.x,
                team.shop_npc.y + 1.0,
                team.shop_npc.z,
                0.0,
                0.0,
                true,
            );
            let upgrade_head = Location::new(
                team.upgrade_npc.x,
                team.upgrade_npc.y + 1.0,
                team.upgrade_npc.z,
                0.0,
                0.0,
                true,
            );
            (team.bed_alive && (team.bed_foot == pos || team.bed_head == pos))
                || block_loc.distance_squared(&team.spawn) <= 4.0
                || block_loc.distance_squared(&team.forge) <= 4.0
                || block_loc.distance_squared(&team.shop_npc) <= NPC_GEN_RADIUS_SQ
                || block_loc.distance_squared(&shop_head) <= NPC_GEN_RADIUS_SQ
                || block_loc.distance_squared(&team.upgrade_npc) <= NPC_GEN_RADIUS_SQ
                || block_loc.distance_squared(&upgrade_head) <= NPC_GEN_RADIUS_SQ
        });
        if in_team_zone {
            return true;
        }
        self.generators
            .iter()
            .any(|g| block_loc.distance_squared(&g.location) <= NPC_GEN_RADIUS_SQ)
    }

    /// Launches a real flying Ender Pearl (`368`) entity simulated at 20 Hz with wall-clutch landing.
    pub fn execute_ender_pearl(
        &mut self,
        player_uuid: Uuid,
        loc: Location,
        held_slot: u8,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return false;
        }
        let Some(player) = self.players.get(&player_uuid) else {
            return false;
        };
        if player.spectator || !player.alive {
            return false;
        }
        if !consume_held_item_matching(server, player_uuid, held_slot, 368, None) {
            return true;
        }
        let world = self.config.world_name.clone();
        let eye_y = loc.y
            + if server.is_player_sneaking(player_uuid) {
                1.27
            } else {
                1.62
            };
        let eye_pos = Location::new(loc.x, eye_y, loc.z, loc.yaw, loc.pitch, false);
        let (dx, dy, dz) = look_vector(loc.yaw, loc.pitch);
        let (vx, vy, vz) = (dx * 1.5, dy * 1.5, dz * 1.5);
        let shooter_eid = server
            .get_player(player_uuid)
            .map(|s| s.entity_id)
            .unwrap_or(EntityId(0));
        let eid = server.spawn_object(&world, 65, eye_pos, (vx, vy, vz), shooter_eid.0);
        server.play_sound_world(&world, "random.bow", eye_pos, 0.5, 0.4);
        self.active_pearls.push(ActiveEnderPearl {
            entity_id: eid,
            owner: player_uuid,
            pos: eye_pos,
            vx,
            vy,
            vz,
            ticks_remaining: 100,
        });
        true
    }

    /// Executes a Water Bucket (`326`) placement against `(clicked_block, face)` and schedules bounded 4 Hz flow.
    pub fn execute_water_bucket(
        &mut self,
        player_uuid: Uuid,
        clicked_block: Option<BlockPos>,
        face: Option<Direction>,
        held_slot: u8,
        server: &dyn ServerHandle,
    ) -> bool {
        let (Some(clicked), Some(face_dir)) = (clicked_block, face) else {
            return false;
        };
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return false;
        }
        let Some(player) = self.players.get(&player_uuid) else {
            return false;
        };
        if player.spectator || !player.alive {
            return false;
        }

        let target_pos = clicked.offset(face_dir);
        let lang = server.language();
        if target_pos.y <= 0 || target_pos.y >= 255 || !self.is_within_bounds(target_pos) {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(lang.tr(
                    "不能在竞技场边界外放置方块！",
                    "You can't place blocks outside the arena bounds!",
                ))
                .color(ChatColor::Red),
            );
            return true;
        }
        if self.is_in_protected_zone(target_pos) {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(lang.tr(
                    "不能在出生点、床或资源点附近放置方块！",
                    "You can't place blocks near a spawn, bed, or generator!",
                ))
                .color(ChatColor::Red),
            );
            return true;
        }

        let world = self.config.world_name.clone();
        let existing = server.get_block_in(&world, target_pos);
        let replaceable = matches!(existing.block_id(), 0 | 8 | 9 | 10 | 11 | 31 | 32 | 51 | 78 | 106);
        if !replaceable {
            return true;
        }

        if !replace_held_item_by_id(server, player_uuid, held_slot, 326, ItemStack::new(325, 1, 0))
        {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(lang.tr(
                    "背包已满，无法放置水桶！",
                    "Your inventory is full — cannot place water bucket!",
                ))
                .color(ChatColor::Red),
            );
            return true;
        }
        self.block_tracker.record_change(target_pos, existing, true);
        let water_source = BlockState::new(9, 0);
        server.set_block_in(&world, target_pos, water_source);
        self.push_replay_block_change(target_pos, existing, water_source);
        let target_loc = Location::new(
            f64::from(target_pos.x) + 0.5,
            f64::from(target_pos.y) + 0.5,
            f64::from(target_pos.z) + 0.5,
            0.0,
            0.0,
            true,
        );
        server.play_sound_world(&world, "liquid.splash", target_loc, 1.0, 1.0);
        self.water_sources.insert(target_pos);
        self.managed_water_blocks.insert(target_pos, 0);
        self.pending_water_spread.push_back((target_pos, 0));
        true
    }

    /// Picks up a placed water source (`9:0`) with an Empty Bucket (`325`), draining unfed water and swapping `325 -> 326`.
    pub fn execute_empty_bucket(
        &mut self,
        player_uuid: Uuid,
        clicked_block: Option<BlockPos>,
        face: Option<Direction>,
        held_slot: u8,
        server: &dyn ServerHandle,
    ) -> bool {
        let Some(clicked) = clicked_block else {
            return false;
        };
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return false;
        }
        let Some(player) = self.players.get(&player_uuid) else {
            return false;
        };
        if player.spectator || !player.alive {
            return false;
        }

        let world = self.config.world_name.clone();
        let mut candidates = vec![clicked];
        if let Some(dir) = face {
            candidates.push(clicked.offset(dir));
        }

        let target = candidates.into_iter().find(|&pos| {
            let st = server.get_block_in(&world, pos);
            st.block_id() == 9
                && st.metadata() == 0
                && (self.water_sources.contains(&pos) || self.block_tracker.is_player_placed(pos))
        });

        let Some(water_pos) = target else {
            return false;
        };

        if !replace_held_item_by_id(server, player_uuid, held_slot, 325, ItemStack::new(326, 1, 0))
        {
            let _ = server.send_message(
                player_uuid,
                ChatComponent::text(server.language().tr(
                    "背包已满，无法装水！",
                    "Your inventory is full — cannot scoop up water!",
                ))
                .color(ChatColor::Red),
            );
            return true;
        }
        let existing = server.get_block_in(&world, water_pos);
        self.block_tracker.record_break(water_pos, existing);
        server.set_block_in(&world, water_pos, BlockState::AIR);
        self.push_replay_block_change(water_pos, existing, BlockState::AIR);
        self.water_sources.remove(&water_pos);
        self.managed_water_blocks.remove(&water_pos);
        self.drain_unfed_water(&world, water_pos, server);
        let loc = Location::new(
            f64::from(water_pos.x) + 0.5,
            f64::from(water_pos.y) + 0.5,
            f64::from(water_pos.z) + 0.5,
            0.0,
            0.0,
            true,
        );
        server.play_sound_world(&world, "liquid.splash", loc, 1.0, 1.2);
        true
    }

    /// Validates ground pickup rules (non-playing/spectator/dead cannot pick up drops).
    pub fn plan_player_pickup(
        &self,
        player_uuid: Uuid,
        _item: &ItemStack,
        _server: &dyn ServerHandle,
    ) -> PickupPlan {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return PickupPlan::Cancel;
        }
        let Some(player) = self.players.get(&player_uuid) else {
            return PickupPlan::Cancel;
        };
        if player.spectator || !player.alive {
            return PickupPlan::Cancel;
        }
        PickupPlan::Allow(Vec::new())
    }

    /// Anti-dupe Hypixel forge splitting: ONLY splits `item` to nearby teammates if `entity_id`
    /// was explicitly spawned by `picker_team`'s team forge (`forge_split_eids`), clamping the
    /// granted stack size to `item.count.min(recorded_count)` so merged ground stacks can NEVER
    /// duplicate currency.
    pub fn commit_forge_split_pickup(
        &mut self,
        player_uuid: Uuid,
        entity_id: EntityId,
        item: &ItemStack,
        server: &dyn ServerHandle,
    ) -> Option<(Vec<Uuid>, ItemStack)> {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return None;
        }
        let player = self.players.get(&player_uuid)?;
        if player.spectator || !player.alive {
            return None;
        }
        if entity_id.0 != 0 {
            self.spawned_entities.remove(&entity_id);
        }
        if !matches!(item.item_id, 265 | 266 | 388) || item.is_empty() {
            self.forge_split_eids.remove(&entity_id);
            return None;
        }
        let picker_team = player.team?;
        let (recorded_team, recorded_count) = self.forge_split_eids.remove(&entity_id)?;
        if recorded_team != picker_team || recorded_count <= 0 {
            return None;
        }
        let grant_count = item.count.min(recorded_count);
        if grant_count <= 0 {
            return None;
        }
        let team_rt = self.teams.get(&picker_team)?;
        let picker_snap = server.get_player(player_uuid)?;
        let world = &self.config.world_name;
        if picker_snap.world != *world
            || picker_snap.location.distance_squared(&team_rt.forge) > 6.25
        {
            return None;
        }
        let targets: Vec<Uuid> = self
            .players
            .values()
            .filter(|m| {
                m.uuid != player_uuid && m.team == Some(picker_team) && !m.spectator && m.alive
            })
            .filter_map(|m| {
                let snap = server.get_player(m.uuid)?;
                (snap.world == *world && snap.location.distance_squared(&team_rt.forge) <= 6.25)
                    .then_some(m.uuid)
            })
            .collect();
        if targets.is_empty() {
            return None;
        }
        let mut clamped_item = item.clone();
        clamped_item.count = grant_count;
        Some((targets, clamped_item))
    }

    /// Opens the Item Shop chest GUI for `player_uuid`.
    pub fn open_shop(
        &mut self,
        player_uuid: Uuid,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.open_shop_category(player_uuid, "quick_buy", hooks, server)
    }

    /// Opens a specific category tab in the Item Shop GUI for `player_uuid`.
    pub fn open_shop_category(
        &mut self,
        player_uuid: Uuid,
        category_id: &str,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if self.state != ArenaState::Playing {
            anyhow::bail!(
                "{}",
                lang.tr(
                    "只有对局进行中才能使用物品商店",
                    "You can only use the Item Shop during an active match"
                )
            );
        }
        if self.spectators.contains(&player_uuid) {
            anyhow::bail!(
                "{}",
                lang.tr("观战者无法使用物品商店", "Spectators cannot use the Item Shop")
            );
        }
        let p = self
            .players
            .get(&player_uuid)
            .ok_or_else(|| anyhow::anyhow!("{}", lang.tr("玩家不在该房间中", "Player is not in this arena")))?;
        if p.spectator || !p.alive {
            anyhow::bail!(
                "{}",
                lang.tr(
                    "阵亡或观战状态无法使用物品商店",
                    "You cannot use the Item Shop while dead or spectating"
                )
            );
        }
        let team = p.team.unwrap_or(TeamColor::Red);
        let hooks_guard = hooks.read();
        let stats = hooks_guard
            .stats_storage
            .load_stats(player_uuid, &p.username)
            .unwrap_or_else(|_| BedwarsPlayerStats::new(player_uuid, &p.username));
        let cats = build_shop_categories_localized(
            player_uuid,
            team,
            &p.gear,
            &stats,
            &hooks_guard.shop_items_for_arena(&self.config.id),
            &hooks_guard.shop_categories,
            lang,
        );
        open_shop_gui(server, player_uuid, category_id, &p.gear, &cats);
        self.open_guis.insert(
            player_uuid,
            OpenShopView::ItemShop {
                category_id: category_id.to_string(),
            },
        );
        Ok(())
    }

    /// Updates the player's currently open Item Shop GUI in-place via `update_chest_gui`
    /// without recentering the cursor.
    pub fn refresh_open_shop(
        &mut self,
        player_uuid: Uuid,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        let Some(OpenShopView::ItemShop { category_id }) = self.open_guis.get(&player_uuid).cloned()
        else {
            return;
        };
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return;
        }
        let Some(p) = self.players.get(&player_uuid) else {
            return;
        };
        if p.spectator || !p.alive {
            return;
        }
        let team = p.team.unwrap_or(TeamColor::Red);
        let hooks_guard = hooks.read();
        let stats = hooks_guard
            .stats_storage
            .load_stats(player_uuid, &p.username)
            .unwrap_or_else(|_| BedwarsPlayerStats::new(player_uuid, &p.username));
        let cats = build_shop_categories_localized(
            player_uuid,
            team,
            &p.gear,
            &stats,
            &hooks_guard.shop_items_for_arena(&self.config.id),
            &hooks_guard.shop_categories,
            server.language(),
        );
        update_shop_gui(server, player_uuid, &category_id, &p.gear, &cats);
    }

    /// Opens the Team Upgrades & Traps GUI for `player_uuid`.
    pub fn open_upgrades(
        &mut self,
        player_uuid: Uuid,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if self.state != ArenaState::Playing {
            anyhow::bail!(
                "{}",
                lang.tr(
                    "只有对局进行中才能打开团队升级",
                    "You can only open Team Upgrades during an active match"
                )
            );
        }
        if self.spectators.contains(&player_uuid) {
            anyhow::bail!(
                "{}",
                lang.tr("观战者无法打开团队升级", "Spectators cannot open Team Upgrades")
            );
        }
        let p = self
            .players
            .get(&player_uuid)
            .ok_or_else(|| anyhow::anyhow!("{}", lang.tr("玩家不在该房间中", "Player is not in this arena")))?;
        if p.spectator || !p.alive {
            anyhow::bail!(
                "{}",
                lang.tr(
                    "阵亡或观战状态无法打开团队升级",
                    "You cannot open Team Upgrades while dead or spectating"
                )
            );
        }
        let team_color = p.team.unwrap_or(TeamColor::Red);
        let team_rt = self
            .teams
            .get(&team_color)
            .ok_or_else(|| anyhow::anyhow!("{}", lang.tr("未找到所属队伍", "Could not find your team")))?;
        let hooks_guard = hooks.read();
        open_upgrades_gui(
            server,
            player_uuid,
            &team_rt.upgrades,
            &hooks_guard.team_upgrades,
            &hooks_guard.trap_handlers,
        );
        self.open_guis.insert(player_uuid, OpenShopView::UpgradesShop);
        Ok(())
    }

    /// Updates `player_uuid`'s already-open Team Upgrades GUI in-place via `update_chest_gui`.
    pub fn refresh_open_upgrades(
        &mut self,
        player_uuid: Uuid,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        if !matches!(self.open_guis.get(&player_uuid), Some(OpenShopView::UpgradesShop)) {
            return;
        }
        let Some(p) = self.players.get(&player_uuid) else {
            return;
        };
        if self.state != ArenaState::Playing || p.spectator || !p.alive {
            return;
        }
        let team_color = p.team.unwrap_or(TeamColor::Red);
        let Some(team_rt) = self.teams.get(&team_color) else {
            return;
        };
        let hooks_guard = hooks.read();
        update_upgrades_gui(
            server,
            player_uuid,
            &team_rt.upgrades,
            &hooks_guard.team_upgrades,
            &hooks_guard.trap_handlers,
        );
    }

    /// Opens the Quick Buy Editor GUI for `player_uuid` with an optional pre-selected catalog item.
    pub fn open_quick_buy_editor_with_selection(
        &mut self,
        player_uuid: Uuid,
        selected_item_id: Option<String>,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        let lang = server.language();
        if self.spectators.contains(&player_uuid) {
            anyhow::bail!(
                "{}",
                lang.tr("观战者无法编辑快捷购买", "Spectators cannot edit Quick Buy")
            );
        }
        let p = self
            .players
            .get(&player_uuid)
            .ok_or_else(|| anyhow::anyhow!("{}", lang.tr("玩家不在该房间中", "Player is not in this arena")))?;
        if p.spectator {
            anyhow::bail!(
                "{}",
                lang.tr("观战状态无法编辑快捷购买", "You cannot edit Quick Buy while spectating")
            );
        }
        let team = p.team.unwrap_or(TeamColor::Red);
        let hooks_guard = hooks.read();
        let stats = hooks_guard
            .stats_storage
            .load_stats(player_uuid, &p.username)
            .unwrap_or_else(|_| BedwarsPlayerStats::new(player_uuid, &p.username));
        let cats = build_shop_categories_localized(
            player_uuid,
            team,
            &p.gear,
            &stats,
            &hooks_guard.shop_items_for_arena(&self.config.id),
            &hooks_guard.shop_categories,
            lang,
        );
        open_quick_buy_editor_gui_state(
            server,
            player_uuid,
            &stats,
            &cats,
            selected_item_id.as_deref(),
            0,
        );
        self.open_guis.insert(
            player_uuid,
            OpenShopView::QuickBuyEditor {
                selected_item_id,
                page: 0,
            },
        );
        Ok(())
    }

    /// Opens the Quick Buy Editor GUI for `player_uuid`.
    pub fn open_quick_buy_editor(
        &mut self,
        player_uuid: Uuid,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> anyhow::Result<()> {
        self.open_quick_buy_editor_with_selection(player_uuid, None, hooks, server)
    }

    /// Inspects a chest GUI click under arena lock (legacy default button=0, mode=0 wrapper).
    pub fn plan_inventory_click(
        &mut self,
        player_uuid: Uuid,
        window_id: u8,
        slot: i16,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> InventoryClickPlan {
        self.plan_inventory_click_ex(player_uuid, window_id, slot, 0, 0, hooks, server)
    }

    /// Inspects an inventory/chest GUI click with `(button, mode)` under arena lock.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_inventory_click_ex(
        &mut self,
        player_uuid: Uuid,
        window_id: u8,
        slot: i16,
        button: i8,
        mode: i8,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> InventoryClickPlan {
        self.plan_inventory_click_with_item(
            player_uuid,
            window_id,
            slot,
            button,
            mode,
            None,
            hooks,
            server,
        )
    }

    /// Inspects an inventory/chest GUI click with `(button, mode, clicked_item)` under arena lock:
    /// - Blocks 2×2 crafting grid/output slots `0..=4` on `window_id == 0`, 3×3 Crafting Table
    ///   windows (`window_id == 52`), Enchanting Table windows (`window_id == 53`), and Anvil
    ///   windows (`window_id == 54`) for all BedWars arena players.
    /// - Locks armor slots `5..=8` on `window_id == 0` during active matches.
    /// - Blocks moving/depositing locked permanent BedWars items into world chests / ender chests
    ///   across all click sources (`clicked_item`, cursor item, `mode == 2` hotbar swap, `slot >= 27`).
    /// - Supports `mode == 2` (`button in 0..=8`) direct hotbar slot purchases.
    /// - Supports `mode == 1` shift-click Quick Buy bind/unbind.
    /// - Cancels without buying on `mode == 3 | 4 | 5 | 6` or out-of-range slots.
    #[allow(clippy::too_many_arguments)]
    pub fn plan_inventory_click_with_item(
        &mut self,
        player_uuid: Uuid,
        window_id: u8,
        slot: i16,
        button: i8,
        mode: i8,
        clicked_item: Option<&ItemStack>,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> InventoryClickPlan {
        if window_id == 0 {
            if self.is_spectator(player_uuid) {
                return InventoryClickPlan::Handled(true);
            }
            if (0..=4).contains(&slot) && self.contains_player(player_uuid) {
                return InventoryClickPlan::Handled(true);
            }
            if self.state == ArenaState::Playing
                && (5..=8).contains(&slot)
                && self
                    .players
                    .get(&player_uuid)
                    .is_some_and(|p| !p.spectator && p.alive)
            {
                return InventoryClickPlan::Handled(true);
            }
            return InventoryClickPlan::Handled(false);
        }

        // Guard BedWars Spectator Teleporter GUI (`window_id == 4`): ALWAYS cancel clicks to
        // prevent item theft, close window, and teleport spectator to the clicked alive player.
        if window_id == BEDWARS_SPECTATOR_TP_WINDOW_ID {
            let targets_opt = match self.open_guis.get(&player_uuid) {
                Some(OpenShopView::SpectatorTeleporter { targets }) => Some(targets.clone()),
                _ => None,
            };
            if let Some(targets) = targets_opt {
                if self.is_spectator(player_uuid) && slot >= 0 && !matches!(mode, 3..=6) {
                    if let Some(&(_, target_uuid)) =
                        targets.iter().find(|&&(s, _)| s == slot as usize)
                    {
                        self.open_guis.remove(&player_uuid);
                        server.close_window(player_uuid, BEDWARS_SPECTATOR_TP_WINDOW_ID);
                        let _ = self.teleport_spectator_to_player(player_uuid, target_uuid, server);
                    }
                }
            }
            return InventoryClickPlan::Handled(true);
        }

        // Only treat the click as a BedWars shop/upgrade/quick-buy GUI when `window_id` matches
        // the player's currently tracked BedWars GUI. World chests (50), Ender chests (51), and any
        // non-matching container window MUST ALWAYS run locked-gear protection (even if `open_guis`
        // holds a stale entry!), and Crafting Table (52) / Enchanting Table (53) / Anvil (54) are
        // unconditionally blocked inside arenas.
        let matched_gui_view = self.open_guis.get(&player_uuid).cloned().filter(|view| {
            matches!(
                (window_id, view),
                (SHOP_WINDOW_ID, OpenShopView::ItemShop { .. })
                    | (UPGRADES_WINDOW_ID, OpenShopView::UpgradesShop)
                    | (QUICK_BUY_EDITOR_WINDOW_ID, OpenShopView::QuickBuyEditor { .. })
            )
        });
        let Some(view) = matched_gui_view else {
            if matches!(
                window_id,
                WINDOW_ID_CRAFTING_TABLE | WINDOW_ID_ENCHANTING_TABLE | WINDOW_ID_ANVIL
            ) {
                return InventoryClickPlan::Handled(self.contains_player(player_uuid));
            }
            if !matches!(window_id, 50 | 51) {
                return InventoryClickPlan::Handled(false);
            }
            if self.state != ArenaState::Playing {
                return InventoryClickPlan::Handled(true);
            }
            if self.spectators.contains(&player_uuid)
                || self
                    .players
                    .get(&player_uuid)
                    .is_none_or(|p| p.spectator || !p.alive)
            {
                return InventoryClickPlan::Handled(true);
            }
            if clicked_item.is_some_and(|s| is_locked_bedwars_item(s.item_id)) {
                return InventoryClickPlan::Handled(true);
            }
            if server
                .get_player_cursor_item(player_uuid)
                .is_some_and(|s| is_locked_bedwars_item(s.item_id))
            {
                return InventoryClickPlan::Handled(true);
            }
            if mode == 2 && (0..=8).contains(&button) {
                let hotbar_slot = 36 + (button as usize);
                if server
                    .get_player_slot(player_uuid, hotbar_slot)
                    .is_some_and(|s| is_locked_bedwars_item(s.item_id))
                {
                    return InventoryClickPlan::Handled(true);
                }
            }
            if (27..63).contains(&slot) {
                let inv_slot = (slot as usize) - 27 + 9;
                if server
                    .get_player_slot(player_uuid, inv_slot)
                    .is_some_and(|s| is_locked_bedwars_item(s.item_id))
                {
                    return InventoryClickPlan::Handled(true);
                }
            }
            return InventoryClickPlan::Handled(false);
        };
        if self.spectators.contains(&player_uuid) {
            return InventoryClickPlan::Handled(false);
        }
        let Some(player) = self.players.get(&player_uuid).cloned() else {
            return InventoryClickPlan::Handled(false);
        };
        let team = player.team.unwrap_or(TeamColor::Red);

        // Cancel invalid slots or unsupported click modes (clone/drop/drag/double-click) without buying
        if !(0..54).contains(&slot) || matches!(mode, 3..=6) {
            return InventoryClickPlan::Handled(true);
        }
        let slot_idx = slot as usize;

        match (window_id, view) {
            (SHOP_WINDOW_ID, OpenShopView::ItemShop { category_id }) => {
                if self.state != ArenaState::Playing || player.spectator || !player.alive {
                    return InventoryClickPlan::Handled(true);
                }
                let (extra_items, extra_cats, storage) = {
                    let g = hooks.read();
                    (
                        g.shop_items_for_arena(&self.config.id),
                        g.shop_categories.clone(),
                        Arc::clone(&g.stats_storage),
                    )
                };
                let stats = storage
                    .load_stats(player_uuid, &player.username)
                    .unwrap_or_else(|_| BedwarsPlayerStats::new(player_uuid, &player.username));
                let cats = build_shop_categories_localized(
                    player_uuid,
                    team,
                    &player.gear,
                    &stats,
                    &extra_items,
                    &extra_cats,
                    server.language(),
                );

                if is_category_tab_slot(slot_idx) {
                    if mode == 0 {
                        if let Some(tab) = cats.iter().find(|c| c.slot == slot_idx) {
                            let _ = self.open_shop_category(player_uuid, &tab.id, hooks, server);
                        }
                    }
                    return InventoryClickPlan::Handled(true);
                }

                if let Some(active) = cats.iter().find(|c| c.id == category_id) {
                    if let Some(target_item) = active.items.iter().find(|it| it.slot == Some(slot_idx))
                    {
                        if mode == 1 {
                            return InventoryClickPlan::QuickBuyShiftToggle {
                                arena_id: self.config.id.clone(),
                                team,
                                username: player.username,
                                gear: player.gear,
                                category_id,
                                slot_idx,
                                item_id: target_item.id.clone(),
                                display_name: target_item.display_name.clone(),
                            };
                        }
                        let target_hotbar = if mode == 2 {
                            if (0..=8).contains(&button) {
                                Some(button as u8)
                            } else {
                                return InventoryClickPlan::Handled(true);
                            }
                        } else if mode == 0 {
                            None
                        } else {
                            return InventoryClickPlan::Handled(true);
                        };
                        if !validate_shop_purchase_def(player_uuid, target_item, &player.gear, server)
                        {
                            return InventoryClickPlan::Handled(true);
                        }
                        return InventoryClickPlan::ShopPurchase {
                            arena_id: self.config.id.clone(),
                            item_id: target_item.id.clone(),
                            display_name: target_item.display_name.clone(),
                            currency: target_item.currency,
                            cost: target_item.cost,
                            expected_pickaxe_tier: player.gear.pickaxe_tier,
                            expected_axe_tier: player.gear.axe_tier,
                            target_hotbar,
                        };
                    }
                }
                InventoryClickPlan::Handled(true)
            }
            (UPGRADES_WINDOW_ID, OpenShopView::UpgradesShop) => {
                if self.state != ArenaState::Playing || player.spectator || !player.alive {
                    return InventoryClickPlan::Handled(true);
                }
                if !matches!(mode, 0 | 1) {
                    return InventoryClickPlan::Handled(true);
                }
                let (custom_upgrades, custom_traps) = {
                    let g = hooks.read();
                    (g.team_upgrades.clone(), g.trap_handlers.clone())
                };
                let resolved_id: Option<String> = upgrade_id_for_slot(slot_idx)
                    .map(str::to_owned)
                    .or_else(|| {
                        custom_upgrades
                            .iter()
                            .find(|h| h.definition().slot == slot_idx)
                            .map(|h| h.definition().id)
                    })
                    .or_else(|| {
                        slot_idx
                            .checked_sub(32)
                            .and_then(|idx| custom_traps.get(idx))
                            .map(|t| t.id().to_string())
                    });

                if let Some(upgrade_id) = resolved_id {
                    if let Some(team_rt) = self.teams.get(&team) {
                        if let Some(plan) = prepare_team_upgrade(
                            player_uuid,
                            &upgrade_id,
                            &team_rt.upgrades,
                            &custom_upgrades,
                            &custom_traps,
                            server,
                        ) {
                            return InventoryClickPlan::UpgradePurchase {
                                arena_id: self.config.id.clone(),
                                team,
                                plan,
                            };
                        }
                    }
                }
                InventoryClickPlan::Handled(true)
            }
            (
                QUICK_BUY_EDITOR_WINDOW_ID,
                OpenShopView::QuickBuyEditor {
                    selected_item_id,
                    page,
                },
            ) => InventoryClickPlan::QuickBuyClick {
                arena_id: self.config.id.clone(),
                team,
                username: player.username,
                gear: player.gear,
                slot_idx,
                selected_item_id,
                page,
            },
            _ => InventoryClickPlan::Handled(false),
        }
    }

    /// Stores updated permanent gear after an external `purchase_shop_item` completed cleanly.
    pub fn commit_shop_gear(&mut self, player_uuid: Uuid, gear: PlayerGearState) {
        if self.state == ArenaState::Playing {
            if let Some(p_mut) = self.players.get_mut(&player_uuid) {
                if !p_mut.spectator {
                    p_mut.gear = gear;
                }
            }
        }
    }

    /// Begins an event-approved shop item purchase atomically under arena lock:
    /// re-verifies `state == Playing && p.alive && !p.spectator`, verifies tiered tool state has
    /// not raced, reads live `sharpness`/`reinforced_armor`, and either completes built-in
    /// purchases immediately (when no custom `ShopCategoryProvider`s exist) OR deducts currency
    /// and returns [`ShopPurchaseCommitPlan::NeedsCustomProviders`] so custom `on_purchase`
    /// callbacks always execute OUTSIDE `arena_arc.lock()` (zero re-entrant deadlocks).
    #[allow(clippy::too_many_arguments)]
    pub fn begin_shop_purchase_under_lock(
        &mut self,
        player_uuid: Uuid,
        item_id: &str,
        charge_currency: Currency,
        charge_cost: u8,
        expected_pickaxe_tier: u8,
        expected_axe_tier: u8,
        target_hotbar: Option<u8>,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> ShopPurchaseCommitPlan {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return ShopPurchaseCommitPlan::Completed(false);
        }
        let Some(player) = self.players.get(&player_uuid).cloned() else {
            return ShopPurchaseCommitPlan::Completed(false);
        };
        if player.spectator || !player.alive {
            return ShopPurchaseCommitPlan::Completed(false);
        }
        if item_id == "pickaxe_upgrade" && player.gear.pickaxe_tier != expected_pickaxe_tier {
            self.refresh_open_shop(player_uuid, hooks, server);
            return ShopPurchaseCommitPlan::Completed(false);
        }
        if item_id == "axe_upgrade" && player.gear.axe_tier != expected_axe_tier {
            self.refresh_open_shop(player_uuid, hooks, server);
            return ShopPurchaseCommitPlan::Completed(false);
        }

        let team = player.team.unwrap_or(TeamColor::Red);
        let (sharpness_level, protection_level) = self
            .teams
            .get(&team)
            .map(|t| (t.upgrades.sharpness, t.upgrades.reinforced_armor))
            .unwrap_or((0, 0));

        let (extra_items, extra_cats, storage) = {
            let g = hooks.read();
            (
                g.shop_items_for_arena(&self.config.id),
                g.shop_categories.clone(),
                Arc::clone(&g.stats_storage),
            )
        };
        let stats = storage
            .load_stats(player_uuid, &player.username)
            .unwrap_or_else(|_| BedwarsPlayerStats::new(player_uuid, &player.username));
        let lang = server.language();
        let cats = build_shop_categories_localized(
            player_uuid,
            team,
            &player.gear,
            &stats,
            &extra_items,
            &extra_cats,
            lang,
        );
        let Some(def) = cats
            .iter()
            .skip(1)
            .flat_map(|c| c.items.iter())
            .find(|it| it.id == item_id)
            .cloned()
        else {
            return ShopPurchaseCommitPlan::Completed(false);
        };

        if extra_cats.is_empty() {
            let mut live_gear = player.gear;
            let ok = execute_approved_shop_purchase(
                &self.config.id,
                player_uuid,
                team,
                &def,
                charge_currency,
                charge_cost,
                &mut live_gear,
                sharpness_level,
                protection_level,
                target_hotbar,
                &[],
                server,
            )
            .unwrap_or(false);

            if ok {
                if let Some(p_mut) = self.players.get_mut(&player_uuid) {
                    if !p_mut.spectator && p_mut.alive {
                        p_mut.gear = live_gear;
                    }
                }
                self.refresh_open_shop(player_uuid, hooks, server);
            }
            return ShopPurchaseCommitPlan::Completed(ok);
        }

        if !check_permanent_gear_guard(player_uuid, &def.id, &player.gear, server) {
            return ShopPurchaseCommitPlan::Completed(false);
        }
        if !consume_currency(server, player_uuid, charge_currency, charge_cost) {
            let err = if lang.is_en() {
                format!(
                    "You need {} {} to buy {}!",
                    charge_cost,
                    charge_currency.localized_display_name(lang),
                    def.display_name
                )
            } else {
                format!(
                    "购买 {} 需要 {} {}！",
                    def.display_name,
                    charge_cost,
                    charge_currency.display_name()
                )
            };
            let _ = server.send_message(player_uuid, ChatComponent::text(err).color(ChatColor::Red));
            play_shop_feedback_sound(server, player_uuid, false);
            return ShopPurchaseCommitPlan::Completed(false);
        }

        ShopPurchaseCommitPlan::NeedsCustomProviders {
            arena_id: self.config.id.clone(),
            def,
            providers: extra_cats,
        }
    }

    /// Completes delivery of an already-paid non-custom shop item after all custom
    /// [`ShopCategoryProvider`]s returned `Ok(false)`, re-verifying alive/playing state and live
    /// upgrades under lock (refunding ONLY if the buyer is still alive in this playing arena).
    #[allow(clippy::too_many_arguments)]
    pub fn finish_paid_shop_purchase_under_lock(
        &mut self,
        player_uuid: Uuid,
        def: &ShopItemDef,
        charge_currency: Currency,
        charge_cost: u8,
        expected_pickaxe_tier: u8,
        expected_axe_tier: u8,
        target_hotbar: Option<u8>,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return false;
        }
        let Some(player) = self.players.get(&player_uuid).cloned() else {
            return false;
        };
        if player.spectator || !player.alive {
            return false;
        }
        let raced = (def.id == "pickaxe_upgrade" && player.gear.pickaxe_tier != expected_pickaxe_tier)
            || (def.id == "axe_upgrade" && player.gear.axe_tier != expected_axe_tier)
            || !check_permanent_gear_guard(player_uuid, &def.id, &player.gear, server);
        if raced {
            if charge_cost > 0 {
                give_currency_chunks(server, player_uuid, charge_currency, usize::from(charge_cost));
            }
            play_shop_feedback_sound(server, player_uuid, false);
            self.refresh_open_shop(player_uuid, hooks, server);
            return false;
        }
        let team = player.team.unwrap_or(TeamColor::Red);
        let (sharpness_level, protection_level) = self
            .teams
            .get(&team)
            .map(|t| (t.upgrades.sharpness, t.upgrades.reinforced_armor))
            .unwrap_or((0, 0));
        let mut live_gear = player.gear;
        let ok = deliver_paid_shop_item(
            player_uuid,
            team,
            def,
            charge_currency,
            charge_cost,
            &mut live_gear,
            sharpness_level,
            protection_level,
            target_hotbar,
            server,
        );
        if ok {
            if let Some(p_mut) = self.players.get_mut(&player_uuid) {
                if !p_mut.spectator && p_mut.alive {
                    p_mut.gear = live_gear;
                }
            }
            self.refresh_open_shop(player_uuid, hooks, server);
        }
        ok
    }

    /// Commits an event-approved shop item purchase atomically under arena lock (legacy helper
    /// preserved for direct callers when no re-entrant custom providers are involved).
    #[allow(clippy::too_many_arguments)]
    pub fn commit_shop_purchase_under_lock(
        &mut self,
        player_uuid: Uuid,
        item_id: &str,
        charge_currency: Currency,
        charge_cost: u8,
        expected_pickaxe_tier: u8,
        expected_axe_tier: u8,
        target_hotbar: Option<u8>,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        match self.begin_shop_purchase_under_lock(
            player_uuid,
            item_id,
            charge_currency,
            charge_cost,
            expected_pickaxe_tier,
            expected_axe_tier,
            target_hotbar,
            hooks,
            server,
        ) {
            ShopPurchaseCommitPlan::Completed(ok) => ok,
            ShopPurchaseCommitPlan::NeedsCustomProviders {
                arena_id,
                def,
                providers,
            } => {
                for provider in &providers {
                    match provider.on_purchase(&arena_id, player_uuid, &def.id, server) {
                        Ok(true) => {
                            play_shop_feedback_sound(server, player_uuid, true);
                            self.refresh_open_shop(player_uuid, hooks, server);
                            return true;
                        }
                        Ok(false) => {}
                        Err(_) => {
                            if charge_cost > 0 {
                                give_currency_chunks(
                                    server,
                                    player_uuid,
                                    charge_currency,
                                    usize::from(charge_cost),
                                );
                            }
                            play_shop_feedback_sound(server, player_uuid, false);
                            self.refresh_open_shop(player_uuid, hooks, server);
                            return false;
                        }
                    }
                }
                self.finish_paid_shop_purchase_under_lock(
                    player_uuid,
                    &def,
                    charge_currency,
                    charge_cost,
                    expected_pickaxe_tier,
                    expected_axe_tier,
                    target_hotbar,
                    hooks,
                    server,
                )
            }
        }
    }

    /// Atomically validates exact expected upgrade/trap state, deducts `charged_cost` diamonds,
    /// and commits `plan` under arena lock. Returns `None` if raced-full, buyer is no longer
    /// alive, or currency is insufficient (never deducting diamonds on raced/stale commits), or
    /// `Some(optional_custom_hook)` when committed so custom `on_apply` runs outside the lock.
    pub fn commit_upgrade_purchase_under_lock(
        &mut self,
        player_uuid: Uuid,
        team: TeamColor,
        plan: &PreparedUpgrade,
        charged_cost: u8,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> Option<Option<CommittedUpgradeHook>> {
        if self.state != ArenaState::Playing || self.spectators.contains(&player_uuid) {
            return None;
        }
        let buyer_valid = self
            .players
            .get(&player_uuid)
            .is_some_and(|p| p.alive && !p.spectator && p.team == Some(team));
        if !buyer_valid {
            return None;
        }
        let state_matches = self
            .teams
            .get(&team)
            .is_some_and(|t| can_commit_prepared_upgrade(plan, &t.upgrades));
        if !state_matches {
            self.refresh_open_upgrades(player_uuid, hooks, server);
            return None;
        }
        if !consume_currency(server, player_uuid, Currency::Diamond, charged_cost) {
            return None;
        }
        let (custom_upgrades, custom_traps) = {
            let g = hooks.read();
            (g.team_upgrades.clone(), g.trap_handlers.clone())
        };
        let alive_team_players: Vec<Uuid> = self
            .players
            .values()
            .filter(|p| p.team == Some(team) && !p.spectator && p.alive)
            .map(|p| p.uuid)
            .collect();
        let notify_team_players: Vec<Uuid> = self
            .players
            .values()
            .filter(|p| p.team == Some(team) && !p.spectator)
            .map(|p| p.uuid)
            .collect();
        let team_rt = self.teams.get_mut(&team)?;
        let Some(custom_hook) = commit_prepared_upgrade(
            team,
            plan,
            &mut team_rt.upgrades,
            &alive_team_players,
            &notify_team_players,
            &custom_upgrades,
            &custom_traps,
            server,
        ) else {
            if charged_cost > 0 {
                give_currency_chunks(server, player_uuid, Currency::Diamond, usize::from(charged_cost));
            }
            self.refresh_open_upgrades(player_uuid, hooks, server);
            return None;
        };
        if plan.upgrade_id == "reinforced_armor" {
            let prot = team_rt.upgrades.reinforced_armor;
            for p in self.players.values() {
                if p.team == Some(team) && !p.spectator && p.alive {
                    equip_team_armor_with_prot(server, p.uuid, team, p.gear.armor_tier, prot);
                }
            }
        }
        for &mate in &alive_team_players {
            self.refresh_open_upgrades(mate, hooks, server);
        }
        self.mark_snapshot_dirty();
        Some(custom_hook.map(|(handler, level)| CommittedUpgradeHook {
            handler,
            level,
            team_players: alive_team_players,
        }))
    }

    /// Updates open Quick Buy Editor view state for `player_uuid`.
    pub fn update_quick_buy_view(&mut self, player_uuid: Uuid, view: OpenShopView) {
        if self.players.contains_key(&player_uuid) {
            self.open_guis.insert(player_uuid, view);
        }
    }

    /// Cleans up open GUI tracking when a player closes a window.
    pub fn handle_inventory_close(&mut self, player_uuid: Uuid) {
        self.open_guis.remove(&player_uuid);
    }

    /// Handles player movement (waiting-lobby void rescue, spectator void rescue, and match void-kill).
    /// Returns `true` if `PlayerMoveEvent` should be cancelled to suppress stale position overwrites.
    pub fn handle_player_move(
        &mut self,
        player_uuid: Uuid,
        to: Location,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        if server.player_world(player_uuid).as_deref() != Some(self.config.world_name.as_str()) {
            return false;
        }
        if to.y >= self.config.void_y {
            return false;
        }
        if matches!(self.state, ArenaState::Waiting | ArenaState::Starting) {
            if self.players.contains_key(&player_uuid) || self.spectators.contains(&player_uuid) {
                server.anticheat_exempt_ticks(player_uuid, 40);
                let _ = server.teleport_player(player_uuid, self.config.waiting_lobby.to_location());
                return true;
            }
            return false;
        }
        if self.state == ArenaState::Ending {
            if self.players.contains_key(&player_uuid) || self.spectators.contains(&player_uuid) {
                let safe_loc = self
                    .config
                    .spectator_spawn
                    .unwrap_or(self.config.waiting_lobby)
                    .to_location();
                server.anticheat_exempt_ticks(player_uuid, 40);
                let _ = server.teleport_player(player_uuid, safe_loc);
                return true;
            }
            return false;
        }
        if self.state != ArenaState::Playing {
            return false;
        }
        if self.spectators.contains(&player_uuid) {
            let spec_loc = self
                .config
                .spectator_spawn
                .unwrap_or(self.config.waiting_lobby)
                .to_location();
            server.anticheat_exempt_ticks(player_uuid, 40);
            let _ = server.teleport_player(player_uuid, spec_loc);
            return true;
        }
        if let Some(p) = self.players.get(&player_uuid) {
            if p.alive && !p.spectator {
                self.kill_player(player_uuid, KillCause::Void, global, hooks, server);
                return true;
            }
            let spec_loc = self
                .config
                .spectator_spawn
                .unwrap_or(self.config.waiting_lobby)
                .to_location();
            server.anticheat_exempt_ticks(player_uuid, 40);
            let _ = server.teleport_player(player_uuid, spec_loc);
            return true;
        }
        false
    }

    /// Handles incoming player damage: prevents lobby/friendly-fire/spectator/spawn-protected hits,
    /// applies non-duplicated Sharpness (sword-only without existing NBT Sharpness) & Knockback Stick
    /// impulse, preserves invisibility on Fall damage, tracks last damager, and handles lethal hits.
    /// Returns `true` if raw damage should be cancelled.
    #[allow(clippy::too_many_arguments)]
    pub fn handle_player_damage(
        &mut self,
        victim_uuid: Uuid,
        attacker: Option<Uuid>,
        damage: &mut f32,
        cause: DamageCause,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing {
            return true;
        }
        if self.spectators.contains(&victim_uuid) {
            return true;
        }
        let Some(victim) = self.players.get(&victim_uuid).cloned() else {
            return false;
        };
        if victim.spectator || !victim.alive {
            return true;
        }
        // Spawn protection (40 ticks on respawn) blocks non-void damage while on the team spawn pad
        // (<= 4 blocks from spawn); leaving the spawn pad immediately ends spawn protection.
        if victim.spawn_protection_ticks > 0 && cause != DamageCause::Void {
            let near_spawn = victim
                .team
                .and_then(|c| self.teams.get(&c))
                .zip(server.get_player(victim_uuid))
                .is_none_or(|(team_rt, snap)| {
                    snap.location.distance_squared(&team_rt.spawn) <= 16.0
                });
            if near_spawn {
                return true;
            }
            if let Some(v_mut) = self.players.get_mut(&victim_uuid) {
                v_mut.spawn_protection_ticks = 0;
            }
        }
        let mut att_team: Option<TeamColor> = None;
        if let Some(att_uuid) = attacker {
            let is_self_blast = att_uuid == victim_uuid
                && matches!(cause, DamageCause::Explosion | DamageCause::Fire);
            if !is_self_blast {
                if self.spectators.contains(&att_uuid) {
                    return true;
                }
                if let Some(att) = self.players.get(&att_uuid) {
                    if att.team.is_some() && att.team == victim.team {
                        return true;
                    }
                    // Only reject dead/spectator attackers for direct Melee swings so already-launched
                    // TNT/Fireballs/Arrows/Mobs from a recently-killed owner still deal damage & credit!
                    if cause == DamageCause::Melee && (att.spectator || !att.alive) {
                        return true;
                    }
                    att_team = att.team;
                }
                // Attacking someone immediately clears an alive attacker's spawn protection
                if let Some(att_mut) = self.players.get_mut(&att_uuid) {
                    if att_mut.alive && !att_mut.spectator {
                        att_mut.spawn_protection_ticks = 0;
                    }
                }
            }
        }

        // Coordinate with a05777mc-server core combat:
        // - Armor + Protection reduction is already computed authentically by a05777mc-server (no double reduction!).
        // - Team Sharpness (+1.25) is added ONLY if attacker holds a sword WITHOUT enchant id=16 in NBT.
        let mut kb_stick_velocity: Option<(f64, f64, f64)> = None;
        if cause == DamageCause::Melee {
            if let Some(att_uuid) = attacker {
                if let Some(att_snap) = server.get_player(att_uuid) {
                    let held_idx = 36 + usize::from(att_snap.held_slot);
                    if let Some(held) = server.get_player_slot(att_uuid, held_idx) {
                        if matches!(held.item_id, 268 | 272 | 267 | 276 | 283) {
                            let has_nbt_sharp = held.enchants().iter().any(|&(id, _)| id == 16);
                            if !has_nbt_sharp {
                                if let Some(at) = att_team {
                                    let sharp = self
                                        .teams
                                        .get(&at)
                                        .map(|t| t.upgrades.sharpness)
                                        .unwrap_or(0);
                                    if sharp > 0 {
                                        let raw_bonus = 1.25 * f32::from(sharp);
                                        let defense_mult =
                                            victim_armor_defense_multiplier(server, victim_uuid);
                                        *damage += raw_bonus * defense_mult;
                                    }
                                }
                            }
                        } else if held.item_id == 280 {
                            let (dx, _, dz) =
                                crate::special_items::look_vector(att_snap.location.yaw, 0.0);
                            let vx = dx * 0.78;
                            let vy = 0.36;
                            let vz = dz * 0.78;
                            kb_stick_velocity = Some((vx, vy, vz));
                        }
                    }
                }
            }
        }

        if let Some(att_uuid) = attacker {
            if att_uuid != victim_uuid {
                if let Some(v_mut) = self.players.get_mut(&victim_uuid) {
                    v_mut.last_damager = Some((att_uuid, self.tick_counter));
                }
            }
        }
        // Breaking invisibility ONLY on non-Fall combat/hostile damage (Ender Pearl & Fall preserve invis!)
        if !matches!(cause, DamageCause::Fall) {
            let was_invis = if let Some(v_mut) = self.players.get_mut(&victim_uuid) {
                let active = v_mut.invis_ticks_left > 0;
                v_mut.invis_ticks_left = 0;
                v_mut.last_invis_pos = None;
                active
            } else {
                false
            };
            if was_invis {
                server.remove_potion_effect(victim_uuid, 14);
                server.set_invisible(victim_uuid, false);
            }
        }

        if let Some(snap) = server.get_player(victim_uuid) {
            let absorption = server.get_player_absorption(victim_uuid);
            let effective_hp = snap.health
                + if absorption.is_finite() {
                    absorption.max(0.0)
                } else {
                    0.0
                };
            if effective_hp - *damage <= 0.0 {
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
                self.kill_player(victim_uuid, kill_cause, global, hooks, server);
                return true;
            }
        }
        if let Some((vx, vy, vz)) = kb_stick_velocity {
            server.apply_velocity_with_grace(victim_uuid, vx, vy, vz, 20);
        }
        false
    }

    /// Processes a player death (triggered by void, lethal hit, or [`a05777mc_plugin::PlayerDeathEvent`]).
    pub fn kill_player(
        &mut self,
        victim_uuid: Uuid,
        cause: KillCause,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        if self.state != ArenaState::Playing {
            return;
        }
        let Some(victim_prev) = self.players.get(&victim_uuid).cloned() else {
            return;
        };
        if victim_prev.spectator || !victim_prev.alive {
            return;
        }
        let victim_team = victim_prev.team.unwrap_or(TeamColor::Red);
        let bed_alive = self.teams.get(&victim_team).is_some_and(|t| t.bed_alive);
        let is_final_kill = !bed_alive;

        // Cancel victim's in-flight Ender Pearls
        self.clear_player_pearls(victim_uuid, server);

        // 10s last-damager attribution
        let credit_ticks = global.kill_credit_seconds * 20;
        let killer_uuid = victim_prev
            .last_damager
            .filter(|(_, tick)| self.tick_counter.saturating_sub(*tick) <= credit_ticks)
            .map(|(uid, _)| uid);
        let killer_info = killer_uuid.and_then(|kid| {
            self.players
                .get(&kid)
                .map(|k| (kid, k.username.clone(), k.team))
        });

        // Transfer victim's currencies (INCLUDING cursor item!) BEFORE force-closing windows & clearing inv
        if let Some((kid, _, _)) = &killer_info {
            self.transfer_kill_loot_and_ding(victim_uuid, *kid, server);
        }

        // Update victim state (clearing trap immunity, spawn protection, invisibility)
        if let Some(v_mut) = self.players.get_mut(&victim_uuid) {
            v_mut.alive = false;
            v_mut.last_damager = None;
            v_mut.invis_ticks_left = 0;
            v_mut.last_invis_pos = None;
            v_mut.trap_immune_ticks = 0;
            v_mut.spawn_protection_ticks = 0;
            v_mut.gear.apply_death_downgrade();
            if is_final_kill {
                v_mut.spectator = true;
                v_mut.respawn_ticks_left = None;
            } else {
                v_mut.respawn_ticks_left = Some(global.respawn_seconds * 20);
            }
        }
        if is_final_kill {
            self.mark_snapshot_dirty();
        }
        clear_player_potion_effects(server, victim_uuid);
        server.set_invisible(victim_uuid, false);

        // Record deaths / final_deaths only (losses/games_played/winstreak are recorded exact-once
        // upon team elimination or match end so final-killed teammates whose team wins still win!)
        {
            let hooks_guard = hooks.read();
            let _ = hooks_guard.update_stats(victim_uuid, &victim_prev.username, |vst| {
                vst.deaths += 1;
                if is_final_kill {
                    vst.final_deaths += 1;
                }
            });
        }

        if let Some((kid, ref kname, _)) = killer_info {
            if let Some(k_mut) = self.players.get_mut(&kid) {
                if is_final_kill {
                    k_mut.final_kills += 1;
                } else {
                    k_mut.kills += 1;
                }
            }
            {
                let hooks_guard = hooks.read();
                let _ = hooks_guard.update_stats(kid, kname, |kst| {
                    if is_final_kill {
                        kst.final_kills += 1;
                        kst.coins += global.rewards.final_kill_coins;
                        kst.add_xp(global.rewards.final_kill_xp);
                    } else {
                        kst.kills += 1;
                        kst.coins += global.rewards.kill_coins;
                        kst.add_xp(global.rewards.kill_xp);
                    }
                });
            }
            if let Some(snap) = server.get_player(victim_uuid) {
                let cosmetics = hooks.read().cosmetics.clone();
                for hook in cosmetics {
                    self.pending_effects.push(DeferredEffect::CosmeticKill {
                        hook,
                        arena_id: self.config.id.clone(),
                        killer: kid,
                        victim: victim_uuid,
                        loc: snap.location,
                        is_final: is_final_kill,
                    });
                }
            }
        }

        // Eject any passenger/vehicle riding relation BEFORE teleporting to spectator spawn
        if let Some(vehicle) = server.get_vehicle(victim_uuid) {
            let _ = server.eject_passenger(vehicle);
        }
        let _ = server.eject_passenger(victim_uuid);

        // Force-close ALL open windows (chests/shop/player inv) and wipe inventory + cursor
        self.force_close_and_clear_inventory(victim_uuid, server);
        let spec_loc = self.spectator_spawn_location();
        self.transfer_epoch_bumps.push(victim_uuid);
        server.anticheat_exempt_ticks(victim_uuid, 40);
        if is_final_kill {
            // Hypixel-style soft-spectator mode (`GameMode::Adventure` + flight + invisible +
            // hidden from alive players) keeps the Compass & Red Bed hotbar visible and usable
            // on vanilla 1.8.9–26.4 clients.
            self.unhide_spectators_for_viewer(victim_uuid, server);
            self.hide_spectator_from_alive_players(victim_uuid, server);
            let _ = server.set_gamemode(victim_uuid, GameMode::Adventure);
            server.set_player_flight(victim_uuid, true, true);
            server.set_invisible(victim_uuid, true);
            let _ = server.teleport_player(victim_uuid, spec_loc);
            server.set_health(victim_uuid, 20.0, 20);
            equip_spectator_hotbar(server, victim_uuid);
        } else {
            // Temporary 5s respawners stay in `GameMode::Spectator` (no hotbar needed).
            let _ = server.set_gamemode(victim_uuid, GameMode::Spectator);
            let _ = server.teleport_player(victim_uuid, spec_loc);
            server.set_health(victim_uuid, 20.0, 20);
        }

        let killer_name = killer_info.as_ref().map(|(_, n, _)| n.clone());
        let killer_team = killer_info.as_ref().and_then(|(_, _, t)| *t);

        self.pending_effects
            .push(DeferredEffect::PlayerKill(BedwarsPlayerKillEvent {
                arena_id: self.config.id.clone(),
                victim_uuid,
                victim_name: victim_prev.username.clone(),
                victim_team,
                killer_uuid: killer_info.as_ref().map(|(id, _, _)| *id),
                killer_name: killer_name.clone(),
                killer_team,
                cause,
                is_final_kill,
            }));
        self.push_replay_custom_event(
            if is_final_kill { "final_kill" } else { "kill" },
            killer_info.as_ref().map(|(id, _, _)| *id),
            Some(victim_uuid),
            format!("{cause:?}"),
        );

        let msg_text = format_death_message(
            &victim_prev.username,
            victim_team,
            killer_name.as_deref().map(|n| (n, killer_team)),
            cause,
            is_final_kill,
            server.language(),
        );
        self.broadcast_arena_chat(server, ChatComponent::from_legacy_str(&msg_text));

        if is_final_kill {
            self.check_team_elimination_and_victory(victim_team, global, hooks, server);
        }
    }

    fn check_team_elimination_and_victory(
        &mut self,
        victim_team: TeamColor,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        if self.state != ArenaState::Playing {
            return;
        }
        if self.players.is_empty() && self.disconnected.is_empty() {
            self.finish_match(None, global, hooks, server);
            return;
        }
        if self.eliminate_team_if_empty(victim_team, global, hooks, server) {
            self.check_victory_after_elimination(global, hooks, server);
        }
    }

    fn eliminate_team_if_empty(
        &mut self,
        victim_team: TeamColor,
        _global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) -> bool {
        if self.state != ArenaState::Playing {
            return false;
        }

        let bed_alive = self.teams.get(&victim_team).is_some_and(|t| t.bed_alive);
        if !bed_alive {
            // Reconnect reservations cannot return once their bed is destroyed: clear ender chest & record loss!
            let mut evicted_disc = Vec::new();
            self.disconnected.retain(|&pid, d| {
                if d.team == victim_team {
                    evicted_disc.push((pid, d.clone()));
                    false
                } else {
                    true
                }
            });
            if !evicted_disc.is_empty() {
                self.mark_membership_dirty();
            }
            for (pid, disc) in evicted_disc {
                Self::evict_disconnected_player(pid, disc, hooks, server);
            }
        }
        let any_alive_online = self
            .players
            .values()
            .any(|p| p.team == Some(victim_team) && !p.spectator);
        let any_reconnecting = bed_alive
            && self
                .disconnected
                .values()
                .any(|d| d.team == victim_team && self.tick_counter <= d.expires_at_tick);

        if any_alive_online || any_reconnecting {
            return false;
        }

        let world = self.config.world_name.clone();
        let mut destroy_bed_batch = Vec::new();
        let mut replay_beds = Vec::new();
        let mut newly_eliminated = false;
        if let Some(team_rt) = self.teams.get_mut(&victim_team) {
            if team_rt.bed_alive {
                team_rt.bed_alive = false;
                self.block_tracker
                    .record_change(team_rt.bed_foot, team_rt.bed_foot_orig, false);
                self.block_tracker
                    .record_change(team_rt.bed_head, team_rt.bed_head_orig, false);
                replay_beds.push((team_rt.bed_foot, team_rt.bed_foot_orig));
                replay_beds.push((team_rt.bed_head, team_rt.bed_head_orig));
                destroy_bed_batch.push((team_rt.bed_foot, BlockState::AIR));
                destroy_bed_batch.push((team_rt.bed_head, BlockState::AIR));
            }
            if !team_rt.eliminated {
                team_rt.eliminated = true;
                newly_eliminated = true;
            }
        }
        if !destroy_bed_batch.is_empty() {
            server.set_blocks_batch(&world, &destroy_bed_batch);
        }
        for (pos, orig) in replay_beds {
            self.push_replay_block_change(pos, orig, BlockState::AIR);
        }
        if !newly_eliminated {
            return false;
        }
        self.mark_snapshot_dirty();

        // Record exact-once loss/games_played/winstreak reset for every member of the eliminated team
        for p in self.players.values_mut() {
            if p.team == Some(victim_team) {
                Self::record_player_loss_once(p.uuid, &p.username, &mut p.loss_recorded, hooks);
            }
        }
        let mut evicted_disc = Vec::new();
        self.disconnected.retain(|&pid, d| {
            if d.team == victim_team {
                evicted_disc.push((pid, d.clone()));
                false
            } else {
                true
            }
        });
        if !evicted_disc.is_empty() {
            self.mark_membership_dirty();
        }
        for (pid, disc) in evicted_disc {
            Self::evict_disconnected_player(pid, disc, hooks, server);
        }

        let remaining: Vec<TeamColor> = self
            .teams
            .values()
            .filter(|t| !t.eliminated)
            .map(|t| t.color)
            .collect();
        let lang = server.language();
        let elim_msg = if lang.is_en() {
            format!(
                "TEAM ELIMINATED > {} Team has been eliminated!",
                victim_team.localized_display_name(lang)
            )
        } else {
            format!(
                "队伍淘汰 > {}已被完全淘汰！",
                victim_team.display_name()
            )
        };
        self.broadcast_arena_chat(
            server,
            ChatComponent::text(elim_msg)
                .color(ChatColor::Red)
                .bold(true),
        );
        self.pending_effects.push(DeferredEffect::TeamEliminated(
            BedwarsTeamEliminatedEvent {
                arena_id: self.config.id.clone(),
                team: victim_team,
                remaining_teams: remaining,
            },
        ));
        self.push_replay_custom_event(
            "team_eliminated",
            None,
            None,
            victim_team.localized_display_name(ServerLanguage::En),
        );
        true
    }

    fn check_victory_after_elimination(
        &mut self,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        if self.state != ArenaState::Playing {
            return;
        }
        let remaining: Vec<TeamColor> = self
            .teams
            .values()
            .filter(|t| !t.eliminated)
            .map(|t| t.color)
            .collect();
        if remaining.is_empty() || (remaining.len() <= 1 && !self.started_solo_debug) {
            let winner = remaining.into_iter().next();
            self.finish_match(winner, global, hooks, server);
        }
    }

    fn finish_match(
        &mut self,
        winning_team: Option<TeamColor>,
        global: &BedwarsGlobalConfig,
        hooks: &Arc<RwLock<ExtensionHooks>>,
        server: &dyn ServerHandle,
    ) {
        self.transition_state(ArenaState::Ending);
        self.ending_secs_left = 5;

        let winners: Vec<Uuid> = match winning_team {
            Some(wt) => self
                .players
                .values()
                .filter(|p| p.team == Some(wt))
                .map(|p| p.uuid)
                .collect(),
            None => Vec::new(),
        };

        // Record exact-once losses for any non-winning team members not yet recorded (e.g. GameEnd draw)
        for p in self.players.values_mut() {
            if p.team.is_some() && p.team != winning_team {
                Self::record_player_loss_once(p.uuid, &p.username, &mut p.loss_recorded, hooks);
            }
        }
        for (&pid, disc) in self.disconnected.iter_mut() {
            if Some(disc.team) != winning_team {
                Self::record_player_loss_once(pid, &disc.username, &mut disc.loss_recorded, hooks);
            }
        }

        let lang = server.language();
        {
            let hooks_guard = hooks.read();
            for &wid in &winners {
                if let Some(p) = self.players.get(&wid) {
                    if p.loss_recorded {
                        continue;
                    }
                    let mut leveled_up: Option<(u32, String)> = None;
                    let _ = hooks_guard.update_stats(wid, &p.username, |st| {
                        st.wins += 1;
                        st.games_played += 1;
                        st.winstreak += 1;
                        if st.winstreak > st.best_winstreak {
                            st.best_winstreak = st.winstreak;
                        }
                        st.coins += global.rewards.win_coins;
                        let gained =
                            st.add_xp(global.rewards.win_xp + global.rewards.participation_xp);
                        if gained > 0 {
                            leveled_up =
                                Some((st.level, st.localized_prestige(lang).to_string()));
                        }
                    });
                    let reward_sub = if lang.is_en() {
                        format!(
                            "+{} Coins, +{} BedWars XP",
                            global.rewards.win_coins, global.rewards.win_xp
                        )
                    } else {
                        format!(
                            "+{} 硬币，+{} 经验",
                            global.rewards.win_coins, global.rewards.win_xp
                        )
                    };
                    let _ = server.send_title(
                        wid,
                        Some(
                            ChatComponent::text(lang.tr("胜利！", "VICTORY!"))
                                .color(ChatColor::Gold)
                                .bold(true),
                        ),
                        Some(ChatComponent::text(reward_sub).color(ChatColor::Green)),
                        10,
                        80,
                        10,
                    );
                    if let Some((lvl, prestige)) = leveled_up {
                        let lvl_msg = if lang.is_en() {
                            format!(
                                "§a§lLEVEL UP! §fYou reached §b{lvl}☆ §7({prestige})!"
                            )
                        } else {
                            format!(
                                "§a§l升级！ §f你已晋升至 §b{lvl}☆ §7（{prestige}）！"
                            )
                        };
                        let _ = server.send_message(wid, ChatComponent::from_legacy_str(&lvl_msg));
                    }
                }
            }
        }

        if let Some(wt) = winning_team {
            let win_msg = if lang.is_en() {
                format!(
                    "VICTORY! {} Team won the BedWars game!",
                    wt.localized_display_name(lang)
                )
            } else {
                format!("胜利！{}赢得了本场起床战争的胜利！", wt.display_name())
            };
            self.broadcast_arena_chat(
                server,
                ChatComponent::text(win_msg)
                    .color(ChatColor::Gold)
                    .bold(true),
            );
        }

        let cosmetics = hooks.read().cosmetics.clone();
        for hook in cosmetics {
            self.pending_effects.push(DeferredEffect::CosmeticVictory {
                hook,
                arena_id: self.config.id.clone(),
                winners: winners.clone(),
                world: self.config.world_name.clone(),
            });
        }

        if self.replay_recording_active {
            self.replay_recording_active = false;
            let winner_summary = match winning_team {
                Some(wt) => {
                    let mut names: Vec<String> = winners
                        .iter()
                        .filter_map(|wid| self.players.get(wid).map(|p| p.username.clone()))
                        .collect();
                    names.sort();
                    let team_label = wt.localized_display_name(ServerLanguage::En);
                    if names.is_empty() {
                        format!("{team_label} Team")
                    } else {
                        format!("{team_label} Team ({})", names.join(", "))
                    }
                }
                None => "Draw".to_string(),
            };
            self.pending_effects.push(DeferredEffect::ReplayFinish {
                arena_world: self.config.world_name.clone(),
                winner_summary,
            });
        }

        self.pending_effects
            .push(DeferredEffect::GameEnd(BedwarsGameEndEvent {
                arena_id: self.config.id.clone(),
                winning_team,
                winners,
                duration_secs: self.match_elapsed_secs,
            }));
    }

    fn perform_reset(&mut self, global: &BedwarsGlobalConfig, server: &dyn ServerHandle) {
        if self.replay_recording_active {
            self.replay_recording_active = false;
            self.pending_effects.push(DeferredEffect::ReplayAbort {
                arena_world: self.config.world_name.clone(),
            });
        }
        self.transition_state(ArenaState::Restarting);

        let all_players: Vec<(Uuid, Option<String>, Option<TeamColor>)> = self
            .players
            .values()
            .map(|p| (p.uuid, Some(p.username.clone()), p.team))
            .chain(
                self.spectators
                    .iter()
                    .filter(|u| !self.players.contains_key(u))
                    .map(|u| (*u, server.get_player(*u).map(|s| s.username), None)),
            )
            .collect();
        self.clear_all_hidden_pairs(server);
        for (pid, name_opt, team_opt) in all_players {
            self.force_close_and_clear_inventory(pid, server);
            if let Some(name) = name_opt {
                self.remove_player_tablist_entries(pid, &name, team_opt, server);
            }
            clear_player_potion_effects(server, pid);
            server.set_player_flight(pid, false, false);
            server.set_invisible(pid, false);
            server.clear_sidebar_scoreboard(pid);
            server.clear_player_ender_chest(pid);
            self.queue_send_to_lobby(pid, global, server);
        }
        for disc_pid in self.disconnected.keys() {
            clear_player_potion_effects(server, *disc_pid);
            server.clear_player_ender_chest(*disc_pid);
        }
        let world = self.config.world_name.clone();
        server.clear_world_containers(&world);
        server.despawn_dropped_items_in_world(&world);
        server.despawn_world_arrows(&world);
        for eid in self.spawned_entities.drain() {
            if eid.0 != 0 {
                server.despawn_entity(&world, eid);
            }
        }
        for fb in self.active_fireballs.drain(..) {
            if fb.entity_id.0 != 0 {
                server.despawn_entity(&world, fb.entity_id);
            }
        }
        for tnt in self.active_tnts.drain(..) {
            if tnt.entity_id.0 != 0 {
                server.despawn_entity(&world, tnt.entity_id);
            }
        }
        for pearl in self.active_pearls.drain(..) {
            if pearl.entity_id.0 != 0 {
                server.despawn_entity(&world, pearl.entity_id);
            }
        }
        for egg in self.active_eggs.drain(..) {
            if egg.entity_id.0 != 0 {
                server.despawn_entity(&world, egg.entity_id);
            }
        }
        for sb in self.active_bedbugs.drain(..) {
            if sb.entity_id.0 != 0 {
                server.despawn_entity(&world, sb.entity_id);
            }
        }
        for mob in self.active_mobs.drain(..) {
            if mob.entity_id.0 != 0 {
                server.despawn_entity(&world, mob.entity_id);
            }
        }
        for dragon in self.active_dragons.drain(..) {
            if dragon.entity_id.0 != 0 {
                server.despawn_entity(&world, dragon.entity_id);
            }
        }
        self.players.clear();
        self.spectators.clear();
        self.disconnected.clear();
        self.open_guis.clear();
        self.last_fireball_tick.clear();
        self.active_towers.clear();
        self.active_sponges.clear();
        self.water_sources.clear();
        self.managed_water_blocks.clear();
        self.pending_water_spread.clear();
        self.forge_split_eids.clear();
        self.last_shout_tick.clear();
        self.last_rendered_sidebar.lock().clear();

        let restored = self.block_tracker.rollback(&self.config.world_name, server);
        for team in self.teams.values_mut() {
            team.bed_alive = true;
            team.eliminated = false;
            team.upgrades = TeamUpgradesState::default();
            team.forge_override = None;
            team.forge_iron_secs = 0;
            team.forge_gold_secs = 0;
            team.forge_emerald_secs = 0;
            team.forge_iron_ticks = 0;
            team.forge_gold_ticks = 0;
            team.forge_emerald_ticks = 0;
            team.trap_cooldown_ticks = 0;
        }
        let lang = server.language();
        for gen_rt in &mut self.generators {
            gen_rt.tier = gen_rt.initial_tier;
            gen_rt.last_rendered_tier = gen_rt.tier;
            gen_rt.countdown_secs = generator_period_secs(gen_rt.gen_type, gen_rt.tier);
            let lines = generator_hologram_lines(
                gen_rt.gen_type,
                gen_rt.tier,
                gen_rt.countdown_secs,
                lang,
            );
            server.update_hologram(&gen_rt.hologram_ids, &lines);
        }
        self.phase = GamePhase::Initial;
        self.match_elapsed_secs = 0;
        self.countdown_secs = None;
        self.diamond_tier = 1;
        self.emerald_tier = 1;
        self.started_solo_debug = false;
        self.mark_membership_dirty();

        self.pending_effects
            .push(DeferredEffect::ArenaReset(BedwarsArenaResetEvent {
                arena_id: self.config.id.clone(),
                restored_blocks: restored,
            }));

        let target = if self.config.enabled {
            ArenaState::Waiting
        } else {
            ArenaState::Disabled
        };
        self.transition_state(target);
    }

    fn transition_state(&mut self, new_state: ArenaState) {
        let old_state = self.state;
        if old_state == new_state {
            return;
        }
        self.state = new_state;
        self.mark_snapshot_dirty();
        self.pending_effects
            .push(DeferredEffect::ArenaStateChange(BedwarsArenaStateChangeEvent {
                arena_id: self.config.id.clone(),
                old_state,
                new_state,
            }));
    }

    /// Broadcasts a chat message to all players and spectators in this arena.
    pub fn broadcast_arena_chat(&self, server: &dyn ServerHandle, msg: ChatComponent) {
        for pid in self.players.keys().chain(self.spectators.iter()) {
            let _ = server.send_message(*pid, msg.clone());
        }
    }

    /// Broadcasts a chat message exclusively to members of `team`.
    pub fn broadcast_team_chat(
        &self,
        server: &dyn ServerHandle,
        team: TeamColor,
        msg: ChatComponent,
    ) {
        for p in self.players.values() {
            if p.team == Some(team) {
                let _ = server.send_message(p.uuid, msg.clone());
            }
        }
    }

    /// Broadcasts a chat message exclusively to spectators in this arena.
    pub fn broadcast_spectator_chat(&self, server: &dyn ServerHandle, msg: ChatComponent) {
        for &spec in &self.spectators {
            let _ = server.send_message(spec, msg.clone());
        }
        for p in self.players.values() {
            if p.spectator && !self.spectators.contains(&p.uuid) {
                let _ = server.send_message(p.uuid, msg.clone());
            }
        }
    }

    fn queue_send_to_lobby(
        &mut self,
        uuid: Uuid,
        global: &BedwarsGlobalConfig,
        server: &dyn ServerHandle,
    ) {
        let location = server
            .world_spawn_location(&global.lobby_world)
            .unwrap_or_else(|| Location::new(0.5, 65.0, 0.5, 180.0, 0.0, true));
        self.pending_effects.push(DeferredEffect::ReturnToLobby {
            uuid,
            fallback_world: global.lobby_world.clone(),
            fallback_location: location,
            seq: 0,
        });
    }

    /// Gives external tests or admin tools direct read access to player-placed block check.
    pub fn is_player_placed_block(&self, pos: BlockPos) -> bool {
        self.block_tracker.is_player_placed(pos)
    }
}

fn format_death_message(
    victim_name: &str,
    victim_team: TeamColor,
    killer: Option<(&str, Option<TeamColor>)>,
    cause: KillCause,
    is_final_kill: bool,
    lang: ServerLanguage,
) -> String {
    let v = format!("{}{}", victim_team.color_code(), victim_name);
    let suffix = if is_final_kill {
        lang.tr(" §b§l最终击杀！", " §b§lFINAL KILL!")
    } else {
        ""
    };
    match killer {
        Some((kname, kteam)) => {
            let k = format!(
                "{}{}",
                kteam.map(|t| t.color_code()).unwrap_or("§f"),
                kname
            );
            let body = if lang.is_en() {
                match cause {
                    KillCause::Void => format!("{v} §7was knocked into the void by {k}§7."),
                    KillCause::Projectile => format!("{v} §7was shot by {k}§7."),
                    KillCause::Explosion => format!("{v} §7was blown up by {k}§7."),
                    KillCause::Fire => format!("{v} §7was fireballed by {k}§7."),
                    KillCause::Fall => format!("{v} §7was knocked off a cliff by {k}§7."),
                    KillCause::Mob => format!("{v} §7was killed by {k}§7's mob."),
                    KillCause::Disconnect => {
                        format!("{v} §7disconnected during combat with {k}§7.")
                    }
                    KillCause::Melee | KillCause::Custom => format!("{v} §7was killed by {k}§7."),
                }
            } else {
                match cause {
                    KillCause::Void => format!("{v} §7被 {k} §7打入了虚空！"),
                    KillCause::Projectile => format!("{v} §7被 {k} §7一箭射杀！"),
                    KillCause::Explosion => format!("{v} §7被 {k} §7用 TNT 炸死了！"),
                    KillCause::Fire => format!("{v} §7被 {k} §7用火球炸死了！"),
                    KillCause::Fall => format!("{v} §7被 {k} §7摔落致死！"),
                    KillCause::Mob => format!("{v} §7被 {k} §7的召唤生物击杀了！"),
                    KillCause::Disconnect => format!("{v} §7在战斗中退出，击杀归属 {k}§7！"),
                    KillCause::Melee | KillCause::Custom => format!("{v} §7被 {k} §7击杀了！"),
                }
            };
            format!("{body}{suffix}")
        }
        None => {
            let body = if lang.is_en() {
                match cause {
                    KillCause::Void => format!("{v} §7fell into the void."),
                    KillCause::Fall => format!("{v} §7fell to their death."),
                    KillCause::Explosion => format!("{v} §7blew up."),
                    KillCause::Fire => format!("{v} §7was blown up by a fireball."),
                    KillCause::Disconnect => format!("{v} §7disconnected."),
                    _ => format!("{v} §7died."),
                }
            } else {
                match cause {
                    KillCause::Void => format!("{v} §7坠入了虚空！"),
                    KillCause::Fall => format!("{v} §7摔死了！"),
                    KillCause::Explosion => format!("{v} §7被炸死了！"),
                    KillCause::Fire => format!("{v} §7被火球炸死了！"),
                    KillCause::Disconnect => format!("{v} §7断线阵亡了！"),
                    _ => format!("{v} §7阵亡了！"),
                }
            };
            format!("{body}{suffix}")
        }
    }
}

const fn default_expected_damage(kind: SpecialItemKind, item_id: i16) -> Option<i16> {
    match (kind, item_id) {
        (SpecialItemKind::Bedbug, 383) => Some(60),
        (SpecialItemKind::DreamDefender, 383) => Some(99),
        (SpecialItemKind::SpeedPotion, 373) => Some(8226),
        (SpecialItemKind::JumpPotion, 373) => Some(8203),
        (SpecialItemKind::InvisibilityPotion, 373) => Some(8206),
        _ => None,
    }
}

fn consume_slot_or_inventory_if(
    server: &dyn ServerHandle,
    uuid: Uuid,
    preferred_slot: Option<usize>,
    expected_item_id: i16,
    expected_damage: Option<i16>,
) -> bool {
    if let Some(slot_idx) = preferred_slot {
        if server
            .consume_one_from_slot_if(uuid, slot_idx, expected_item_id, expected_damage)
            .is_some()
        {
            return true;
        }
    }
    for slot_idx in 9..45 {
        if preferred_slot == Some(slot_idx) {
            continue;
        }
        if server
            .consume_one_from_slot_if(uuid, slot_idx, expected_item_id, expected_damage)
            .is_some()
        {
            return true;
        }
    }
    false
}

fn consume_slot_or_item_id(
    server: &dyn ServerHandle,
    uuid: Uuid,
    slot_idx: usize,
    item_id: i16,
    expected_damage: Option<i16>,
) -> bool {
    if server
        .consume_one_from_slot_if(uuid, slot_idx, item_id, expected_damage)
        .is_some()
    {
        return true;
    }
    consume_held_item_by_id(server, uuid, item_id, expected_damage)
}

fn consume_held_item_by_id(
    server: &dyn ServerHandle,
    uuid: Uuid,
    target_item_id: i16,
    expected_damage: Option<i16>,
) -> bool {
    let preferred = server
        .get_player(uuid)
        .map(|snap| 36 + usize::from(snap.held_slot));
    consume_slot_or_inventory_if(server, uuid, preferred, target_item_id, expected_damage)
}

/// Atomically decrements 1 item matching `(expected_item_id, expected_damage)` from the held slot
/// first, falling back to scanning player inventory slots `9..45`. Returns `true` if consumed.
pub fn consume_held_item_matching(
    server: &dyn ServerHandle,
    uuid: Uuid,
    held_slot: u8,
    expected_item_id: i16,
    expected_damage: Option<i16>,
) -> bool {
    let slot_idx = 36 + usize::from(held_slot);
    consume_slot_or_inventory_if(server, uuid, Some(slot_idx), expected_item_id, expected_damage)
}

/// Decrements 1 from the held slot (verifying `expected_item_id` when known), falling back ONLY to
/// an exact `item_id` match in inventory so unrelated special items are never consumed by mistake.
pub fn consume_held_item_exact(
    server: &dyn ServerHandle,
    uuid: Uuid,
    held_slot: u8,
    expected_item_id: Option<i16>,
) {
    if let Some(target_id) = expected_item_id {
        let _ = consume_held_item_matching(server, uuid, held_slot, target_id, None);
        return;
    }
    let slot_idx = 36 + usize::from(held_slot);
    if let Some(stack) = server.get_player_slot(uuid, slot_idx) {
        let _ = server.consume_one_from_slot_if(uuid, slot_idx, stack.item_id, Some(stack.damage));
    }
}

/// Decrements 1 from the item currently held by `uuid`.
pub fn consume_held_item_one(server: &dyn ServerHandle, uuid: Uuid, held_slot: u8) {
    consume_held_item_exact(server, uuid, held_slot, None);
}

fn capped_forge_amount(
    server: &dyn ServerHandle,
    world: &str,
    forge: Location,
    item_id: i16,
    amount: i8,
    cap: u32,
) -> i8 {
    if amount <= 0 || cap == 0 {
        return 0;
    }
    let ground = server.count_dropped_items_near(world, forge, 3.0, item_id);
    if ground >= cap {
        return 0;
    }
    let rem = (cap - ground).min(i8::MAX as u32) as i8;
    amount.min(rem)
}

const fn generator_period_secs(gen_type: GeneratorType, tier: u8) -> u64 {
    match gen_type {
        GeneratorType::Diamond => match tier {
            1 => 30,
            2 => 23,
            _ => 12,
        },
        _ => match tier {
            1 => 65,
            2 => 50,
            _ => 35,
        },
    }
}

fn generator_countdown_line(countdown_secs: u64, lang: ServerLanguage) -> String {
    if lang.is_en() {
        format!("§7Spawns in §c{countdown_secs}s")
    } else {
        format!("§e将在 §c{countdown_secs} §e秒后生成")
    }
}

fn generator_hologram_lines(
    gen_type: GeneratorType,
    tier: u8,
    countdown_secs: u64,
    lang: ServerLanguage,
) -> [String; 2] {
    if lang.is_en() {
        let label = match gen_type {
            GeneratorType::Diamond => format!("§b§lDiamond §eTier {}", roman_tier(tier)),
            _ => format!("§2§lEmerald §eTier {}", roman_tier(tier)),
        };
        [label, generator_countdown_line(countdown_secs, lang)]
    } else {
        let label = match gen_type {
            GeneratorType::Diamond => format!("§b§l钻石 §e{} 级", roman_tier(tier)),
            _ => format!("§2§l绿宝石 §e{} 级", roman_tier(tier)),
        };
        [label, generator_countdown_line(countdown_secs, lang)]
    }
}

fn mob_space_clear(
    world: &str,
    bx: i32,
    by: i32,
    bz: i32,
    kind: ArenaMobKind,
    server: &dyn ServerHandle,
) -> bool {
    if is_solid_collision(server.get_block_in(world, BlockPos::new(bx, by, bz))) {
        return false;
    }
    if is_solid_collision(server.get_block_in(world, BlockPos::new(bx, by + 1, bz))) {
        return false;
    }
    if kind == ArenaMobKind::IronGolem
        && is_solid_collision(server.get_block_in(world, BlockPos::new(bx, by + 2, bz)))
    {
        return false;
    }
    true
}

fn victim_armor_defense_multiplier(server: &dyn ServerHandle, victim_uuid: Uuid) -> f32 {
    let mut armor_points: f32 = 0.0;
    let mut epf: i32 = 0;
    for slot in 5..=8 {
        if let Some(stack) = server.get_player_slot(victim_uuid, slot) {
            armor_points += match stack.item_id {
                298 => 1.0, // leather helmet
                299 => 3.0, // leather chestplate
                300 => 2.0, // leather leggings
                301 => 1.0, // leather boots
                302 => 2.0, // chain helmet
                303 => 5.0, // chain chestplate
                304 => 4.0, // chain leggings
                305 => 1.0, // chain boots
                306 => 2.0, // iron helmet
                307 => 6.0, // iron chestplate
                308 => 5.0, // iron leggings
                309 => 2.0, // iron boots
                310 => 3.0, // diamond helmet
                311 => 8.0, // diamond chestplate
                312 => 6.0, // diamond leggings
                313 => 3.0, // diamond boots
                314 => 2.0, // gold helmet
                315 => 5.0, // gold chestplate
                316 => 3.0, // gold leggings
                317 => 1.0, // gold boots
                _ => 0.0,
            };
            for &(id, lvl) in &stack.enchants() {
                if id == 0 && lvl > 0 {
                    let l = i32::from(lvl);
                    epf += (6 + l * l) / 3;
                }
            }
        }
    }
    let after_armor = (1.0 - armor_points.min(20.0) * 0.04).max(0.2);
    let clamped_epf = epf.min(20) as f32;
    let after_prot = (1.0 - clamped_epf * 0.04).max(0.2);
    after_armor * after_prot
}

fn replace_held_item_by_id(
    server: &dyn ServerHandle,
    uuid: Uuid,
    held_slot: u8,
    target_item_id: i16,
    replacement: ItemStack,
) -> bool {
    let slot_idx = 36 + usize::from(held_slot);
    if server.convert_one_item_in_slot(uuid, slot_idx, target_item_id, replacement.clone()) {
        return true;
    }
    for idx in 9..45 {
        if idx == slot_idx {
            continue;
        }
        if server.convert_one_item_in_slot(uuid, idx, target_item_id, replacement.clone()) {
            return true;
        }
    }
    false
}

const fn roman_tier(tier: u8) -> &'static str {
    match tier {
        1 => "I",
        2 => "II",
        3 => "III",
        _ => "IV",
    }
}

fn format_mm_ss(total_secs: u64) -> String {
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_bedwars_api::{BedwarsMode, GeneratorPointConfig, LocConfig, TeamArenaConfig, Vec3Config};
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::PlayerSnapshot;
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    fn minimal_arena_config(id: &str) -> ArenaConfig {
        ArenaConfig {
            id: id.to_string(),
            display_name: id.to_string(),
            mode: BedwarsMode::Solo,
            min_players: 2,
            max_players: 2,
            team_size: 1,
            world_name: format!("world_{id}"),
            world_dir: format!("maps/{id}"),
            waiting_lobby: LocConfig::new(0.5, 115.0, 0.5, 0.0, 0.0),
            spectator_spawn: Some(LocConfig::new(0.5, 90.0, 0.5, 0.0, 0.0)),
            bounds_min: Vec3Config::new(-50, 10, -50),
            bounds_max: Vec3Config::new(50, 130, 50),
            void_y: 35.0,
            enabled: true,
            teams: vec![
                TeamArenaConfig {
                    color: TeamColor::Red,
                    spawn: LocConfig::new(-20.5, 65.0, 0.5, 0.0, 0.0),
                    bed_foot: Vec3Config::new(-15, 65, 0),
                    bed_head: Vec3Config::new(-14, 65, 0),
                    forge: LocConfig::new(-22.5, 65.0, 0.5, 0.0, 0.0),
                    shop_npc: LocConfig::new(-20.0, 65.0, -3.0, 0.0, 0.0),
                    upgrade_npc: LocConfig::new(-20.0, 65.0, 4.0, 0.0, 0.0),
                },
                TeamArenaConfig {
                    color: TeamColor::Blue,
                    spawn: LocConfig::new(20.5, 65.0, 0.5, 180.0, 0.0),
                    bed_foot: Vec3Config::new(15, 65, 0),
                    bed_head: Vec3Config::new(14, 65, 0),
                    forge: LocConfig::new(22.5, 65.0, 0.5, 0.0, 0.0),
                    shop_npc: LocConfig::new(20.0, 65.0, -3.0, 0.0, 0.0),
                    upgrade_npc: LocConfig::new(20.0, 65.0, 4.0, 0.0, 0.0),
                },
            ],
            diamond_generators: vec![GeneratorPointConfig {
                x: 0.5,
                y: 66.0,
                z: -20.5,
                tier_override: None,
            }],
            emerald_generators: vec![],
        }
    }

    fn setup_playing_arena(id: &str) -> (ArenaRuntime, MockServerHandle, Arc<RwLock<ExtensionHooks>>, tempfile::TempDir, Uuid, Uuid) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = minimal_arena_config(id);
        let mock = MockServerHandle::new();
        mock.load_world(&cfg.world_name, dir.path(), "flat").unwrap();
        let storage = Arc::new(FileStatsStorage::open(dir.path().join("stats.json")).unwrap());
        let hooks = Arc::new(RwLock::new(ExtensionHooks::new(storage)));
        let global = BedwarsGlobalConfig::default();

        let p1 = Uuid::new_v4();
        let p2 = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            p1,
            "Alice",
            Location::new(-20.5, 65.0, 0.5, 0.0, 0.0, true),
            addr,
        ));
        mock.add_player(PlayerSnapshot::new(
            EntityId(2),
            p2,
            "Bob",
            Location::new(20.5, 65.0, 0.5, 180.0, 0.0, true),
            addr,
        ));
        let mut arena = ArenaRuntime::new(cfg.clone());
        arena.prepare_join(dir.path(), &mock).unwrap();
        arena.commit_join(p1, "Alice", &global, &mock).unwrap();
        arena.commit_join(p2, "Bob", &global, &mock).unwrap();
        mock.transfer_player_world(p1, &cfg.world_name, Location::new(-20.5, 65.0, 0.5, 0.0, 0.0, true));
        mock.transfer_player_world(p2, &cfg.world_name, Location::new(20.5, 65.0, 0.5, 180.0, 0.0, true));
        arena.start_match(dir.path(), &hooks, &mock).unwrap();
        (arena, mock, hooks, dir, p1, p2)
    }

    #[test]
    fn spawned_entities_and_forge_split_eids_prune_on_pickup_and_despawn() {
        let (mut arena, mock, hooks, dir, p1, _p2) = setup_playing_arena("prune_eids");
        let global = BedwarsGlobalConfig::default();
        let world = arena.config.world_name.clone();
        let team = arena.players.get(&p1).unwrap().team.unwrap();
        let forge = arena.teams.get(&team).unwrap().forge;

        let eid_picked = mock.spawn_dropped_item(&world, forge, ItemStack::new(264, 1, 0));
        let eid_despawned = mock.spawn_dropped_item(&world, forge, ItemStack::new(265, 1, 0));
        let eid_alive = mock.spawn_dropped_item(&world, forge, ItemStack::new(265, 1, 0));
        arena.record_spawned_entities(&[eid_picked, eid_despawned, eid_alive]);
        arena.record_forge_split_entity(eid_picked, team, 1);
        arena.record_forge_split_entity(eid_despawned, team, 1);
        arena.record_forge_split_entity(eid_alive, team, 1);
        assert_eq!(arena.spawned_entities.len(), 3);
        assert_eq!(arena.forge_split_eids.len(), 3);

        // Picking up even a non-forge diamond drop prunes it from both sets immediately
        let _ = arena.commit_forge_split_pickup(p1, eid_picked, &ItemStack::new(264, 1, 0), &mock);
        assert!(!arena.spawned_entities.contains(&eid_picked));
        assert!(!arena.forge_split_eids.contains_key(&eid_picked));

        // Despawning an entity is pruned on the periodic 5-second tick_1s sweep while live drops stay
        mock.despawn_entity(&world, eid_despawned);
        for _ in 0..5 {
            let _ = arena.tick_1s(dir.path(), &global, &hooks, &mock);
        }
        assert!(!arena.spawned_entities.contains(&eid_despawned));
        assert!(!arena.forge_split_eids.contains_key(&eid_despawned));
        assert!(arena.spawned_entities.contains(&eid_alive));
        assert!(arena.forge_split_eids.contains_key(&eid_alive));
    }

    #[test]
    fn sudden_death_dragon_destroys_water_sources_sponges_and_drains_unfed_water() {
        let (mut arena, mock, _hooks, _dir, _p1, _p2) = setup_playing_arena("dragon_water");
        let world = arena.config.world_name.clone();

        let water_src = BlockPos::new(10, 70, 10);
        let flowed_1 = BlockPos::new(11, 70, 10);
        let flowed_2 = BlockPos::new(12, 70, 10);
        let sponge_pos = BlockPos::new(10, 71, 10);

        mock.set_block_in(&world, water_src, BlockState::new(9, 0));
        mock.set_block_in(&world, flowed_1, BlockState::new(8, 1));
        mock.set_block_in(&world, flowed_2, BlockState::new(8, 2));
        mock.set_block_in(&world, sponge_pos, BlockState::new(19, 0));

        arena.block_tracker.record_change(water_src, BlockState::AIR, true);
        arena.block_tracker.record_change(flowed_1, BlockState::AIR, false);
        arena.block_tracker.record_change(flowed_2, BlockState::AIR, false);
        arena.block_tracker.record_change(sponge_pos, BlockState::AIR, true);

        arena.water_sources.insert(water_src);
        arena.managed_water_blocks.insert(water_src, 0);
        arena.managed_water_blocks.insert(flowed_1, 1);
        arena.managed_water_blocks.insert(flowed_2, 2);
        arena.active_sponges.push((sponge_pos, 15));

        // Position a Sudden Death dragon right on top of the water source & sponge
        arena.active_dragons.push(ActiveDragon {
            entity_id: EntityId(777),
            team: TeamColor::Red,
            pos: Location::new(10.5, 70.5, 10.5, 0.0, 0.0, false),
            angle: 0.0,
            dive_target: None,
            dive_ticks: 0,
            hit_cooldown: HashMap::new(),
        });

        arena.tick_dragons(&world, &mock);

        assert!(
            !arena.water_sources.contains(&water_src),
            "dragon must remove destroyed water source from water_sources"
        );
        assert!(
            !arena.active_sponges.iter().any(|(p, _)| *p == sponge_pos),
            "dragon must remove destroyed sponge from active_sponges"
        );
        assert!(
            arena.managed_water_blocks.is_empty(),
            "draining unfed water after dragon destroys source must clear managed_water_blocks"
        );
        assert!(mock.get_block_in(&world, water_src).is_air());
        assert!(mock.get_block_in(&world, sponge_pos).is_air());
        assert!(mock.get_block_in(&world, flowed_1).is_air());
        assert!(mock.get_block_in(&world, flowed_2).is_air());
    }
}
