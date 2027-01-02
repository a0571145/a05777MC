//! Runtime state, 4-tier lobby routing (`LobbyApi`), multi-world NPC/hologram management,
//! tailored per-lobby hotbars, Game Selector (`window_id = 40`) & Lobby Switcher
//! (`window_id = 41`) Chest GUIs, per-lobby sidebar scoreboards, and action dispatch for
//! `a05777mc-lobby`.

use crate::config::{LobbyConfig, LobbyNpcConfig};
use a05777mc_bedwars_api::{BedwarsApi, BedwarsMode, BedwarsPlayerStats, LeaderboardMetric};
use a05777mc_plugin::{
    BungeeApi, DuelsApi, LobbyApi, LobbyKind, ReplayApi, ServerHandle, ServiceRegistry,
    SkywarsApi, SocialApi,
};
use a05777mc_types::{
    hide_flags, ChatColor, ChatComponent, EntityId, GameMode, HologramSpec, ItemStack, Location,
    NpcSpec, ServerLanguage,
};
use chrono::Local;
use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tracing::warn;
use uuid::Uuid;

/// Chest GUI window ID opened by the BedWars Game Selector compass.
pub const GAME_SELECTOR_WINDOW_ID: u8 = 40;
/// Number of chest rows in the BedWars Game Selector GUI (`27` slots).
pub const GAME_SELECTOR_ROWS: u8 = 3;
/// Chest GUI window ID opened by the 4-Tier Lobby & Game Switcher compass / Eye of Ender.
pub const LOBBY_SWITCHER_WINDOW_ID: u8 = 41;
/// Number of chest rows in the Lobby Switcher GUI (`27` slots).
pub const LOBBY_SWITCHER_ROWS: u8 = 3;
/// Native world chest GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_CHEST: u8 = 50;
/// Native personal ender chest GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_ENDER_CHEST: u8 = 51;
/// Native 3x3 crafting table GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_CRAFTING_TABLE: u8 = 52;
/// Native enchanting table GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_ENCHANTING_TABLE: u8 = 53;
/// Native anvil GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_ANVIL: u8 = 54;

/// Hotbar window slots (MC 1.8.9 player window `36..=44`).
pub const SLOT_GAME_SELECTOR: usize = 36;
pub const SLOT_QUICK_PLAY: usize = 37;
pub const SLOT_LOBBY_SWITCHER: usize = 38;
pub const SLOT_STATS: usize = 40;
pub const SLOT_VISIBILITY: usize = 44;

/// Semantic aliases for Main Hub, Duels Lobby, and SkyWars Lobby hotbar slots.
pub const SLOT_MAIN_SWITCHER: usize = 36;
pub const SLOT_MAIN_FRIENDS: usize = 37;
pub const SLOT_MAIN_PARTY: usize = 38;
pub const SLOT_REPLAYS: usize = 40;
pub const SLOT_DUELS_SELECTOR: usize = 36;
pub const SLOT_DUELS_KIT_EDITOR: usize = 37;
pub const SLOT_SKYWARS_SELECTOR: usize = 36;
pub const SLOT_SKYWARS_KITS: usize = 37;

/// 0-indexed hotbar slot (`0..=8`) holding the slot-36 primary selector item.
pub const HOTBAR_SLOT_GAME_SELECTOR: u8 = (SLOT_GAME_SELECTOR - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the slot-37 secondary item.
pub const HOTBAR_SLOT_QUICK_PLAY: u8 = (SLOT_QUICK_PLAY - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the slot-38 Lobby Switcher / Party item.
pub const HOTBAR_SLOT_LOBBY_SWITCHER: u8 = (SLOT_LOBBY_SWITCHER - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the slot-40 Stats / Replays item.
pub const HOTBAR_SLOT_STATS: u8 = (SLOT_STATS - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the slot-44 Player Visibility dye.
pub const HOTBAR_SLOT_VISIBILITY: u8 = (SLOT_VISIBILITY - 36) as u8;

/// Maximum 3D interaction reach (in blocks) allowed for clicking a Lobby NPC.
pub const LOBBY_NPC_MAX_REACH: f64 = 6.5;
const LOBBY_NPC_MAX_REACH_SQ: f64 = LOBBY_NPC_MAX_REACH * LOBBY_NPC_MAX_REACH;

/// Per-player cooldown between lobby visibility dye toggles (`500ms` / 10 ticks).
pub const VISIBILITY_TOGGLE_COOLDOWN: Duration = Duration::from_millis(500);

/// Per-`(player, npc_key)` cooldown between lobby NPC clicks (`300ms` / 6 ticks) to suppress spam.
pub const NPC_CLICK_COOLDOWN: Duration = Duration::from_millis(300);

/// MC 1.8.9 item IDs used in lobby hotbars and Chest GUIs.
pub const ITEM_ANVIL: i16 = 145;
pub const ITEM_BOW: i16 = 261;
pub const ITEM_DIAMOND_SWORD: i16 = 276;
pub const ITEM_FEATHER: i16 = 288;
pub const ITEM_PAPER: i16 = 339;
pub const ITEM_BOOK: i16 = 340;
pub const ITEM_COMPASS: i16 = 345;
pub const ITEM_CLOCK: i16 = 347;
pub const ITEM_DYE: i16 = 351;
pub const ITEM_BED: i16 = 355;
pub const ITEM_EYE_OF_ENDER: i16 = 381;
pub const ITEM_EMERALD: i16 = 388;
pub const ITEM_NETHER_STAR: i16 = 399;

/// Effective UI profile (hotbar + scoreboard + tablist) for a lobby tier.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LobbyProfile {
    /// 4-tier Main Hub (`bw_lobby` when sub-lobbies are enabled).
    MainHub,
    /// BedWars Exclusive Lobby (`bedwars_lobby`).
    BedWars,
    /// Duels Exclusive Lobby (`duels_lobby`).
    Duels,
    /// SkyWars Exclusive Lobby (`skywars_lobby`).
    SkyWars,
    /// Backwards-compatible single-lobby BedWars mode (all sub-lobbies `None`).
    LegacySingleBedWars,
}

/// Builds the BedWars Lobby hotbar Game Selector compass item (slot 36, Chinese default).
pub fn lobby_hotbar_game_selector() -> ItemStack {
    lobby_hotbar_game_selector_localized(ServerLanguage::Zh)
}

/// Builds the localized BedWars Lobby hotbar Game Selector compass item (slot 36).
pub fn lobby_hotbar_game_selector_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_COMPASS, 1, 0)
            .with_display(
                "§a§l游戏选择 §7(右键点击)",
                [
                    "§7打开起床战争模式选择菜单",
                    "§7支持经典模式与极速起床玩法",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_COMPASS, 1, 0)
            .with_display(
                "§a§lGame Selector §7(Right Click)",
                [
                    "§7Open the BedWars mode selector",
                    "§7Classic modes & Rush mode available",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the BedWars Lobby hotbar Quick Play Nether Star item (slot 37, Chinese default).
pub fn lobby_hotbar_quick_play() -> ItemStack {
    lobby_hotbar_quick_play_localized(ServerLanguage::Zh)
}

/// Builds the localized BedWars Lobby hotbar Quick Play Nether Star item (slot 37).
pub fn lobby_hotbar_quick_play_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_NETHER_STAR, 1, 0)
            .with_display(
                "§b§l快速加入 §7(右键点击)",
                ["§7一键加入当前最佳起床战争对局"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_NETHER_STAR, 1, 0)
            .with_display(
                "§b§lQuick Play §7(Right Click)",
                ["§7Instantly join the best available BedWars match"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the BedWars Lobby hotbar Personal Stats emerald item (slot 40, Chinese default).
pub fn lobby_hotbar_stats() -> ItemStack {
    lobby_hotbar_stats_localized(ServerLanguage::Zh)
}

/// Builds the localized BedWars Lobby hotbar Personal Stats emerald item (slot 40).
pub fn lobby_hotbar_stats_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_EMERALD, 1, 0)
            .with_display(
                "§e§l个人战绩 §7(右键点击)",
                ["§7查看你的起床战争生涯战绩与胜场排行榜"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_EMERALD, 1, 0)
            .with_display(
                "§e§lMy Stats §7(Right Click)",
                ["§7View your BedWars lifetime stats & leaderboard"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Main Hub hotbar Lobby & Game Switcher compass item (slot 36).
pub fn lobby_hotbar_main_switcher_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_COMPASS, 1, 0)
            .with_display(
                "§6§l大厅与游戏选择 §7(右键点击)",
                [
                    "§7快速切换主大厅、起床、决斗与空岛大厅",
                    "§7并访问好友、组队与对局录像",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_COMPASS, 1, 0)
            .with_display(
                "§6§lLobby & Game Switcher §7(Right Click)",
                [
                    "§7Switch between Main, BedWars, Duels & SkyWars",
                    "§7Plus Friends, Party & Match Replays",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Main Hub hotbar Friends book item (slot 37).
pub fn lobby_hotbar_friends_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_BOOK, 1, 0)
            .with_display(
                "§a§l好友列表 §7(右键点击)",
                ["§7查看在线好友与管理好友请求"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_BOOK, 1, 0)
            .with_display(
                "§a§lFriends §7(Right Click)",
                ["§7View online friends and friend requests"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Main Hub hotbar Party paper item (slot 38).
pub fn lobby_hotbar_party_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_PAPER, 1, 0)
            .with_display(
                "§b§l组队管理 §7(右键点击)",
                ["§7创建队伍、邀请好友或一键传送队员"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_PAPER, 1, 0)
            .with_display(
                "§b§lParty §7(Right Click)",
                ["§7Create a party, invite friends, or warp members"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Match Replays clock item (slot 40 in Main Hub, Duels Lobby, and SkyWars Lobby).
pub fn lobby_hotbar_replays_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_CLOCK, 1, 0)
            .with_display(
                "§d§l对局录像回放 §7(右键点击)",
                ["§7浏览并回放最近的起床、决斗与空岛对局录像"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_CLOCK, 1, 0)
            .with_display(
                "§d§lMatch Replays §7(Right Click)",
                ["§7Browse BedWars, Duels & SkyWars replays"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Sub-Lobby hotbar Lobby Switcher Eye of Ender item (slot 38 in BedWars, Duels & SkyWars lobbies).
pub fn lobby_hotbar_lobby_switcher_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
            .with_display(
                "§6§l切换大厅 §7(右键点击)",
                ["§7打开大厅切换菜单（主大厅 / 起床 / 决斗 / 空岛）"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
            .with_display(
                "§6§lLobby Switcher §7(Right Click)",
                ["§7Open the Lobby Switcher (Main / BedWars / Duels / SkyWars)"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Duels Lobby hotbar Duels Mode Selector Diamond Sword item (slot 36).
pub fn lobby_hotbar_duels_selector_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
            .with_display(
                "§c§l决斗模式选择 §7(右键点击)",
                ["§7打开 7 大 1v1 / 2v2 决斗模式选择菜单"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
            .with_display(
                "§c§lDuels Mode Selector §7(Right Click)",
                ["§7Open the 7-mode 1v1 / 2v2 Duels selector"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the Duels Lobby hotbar Duels Kit Layout Editor Anvil item (slot 37).
pub fn lobby_hotbar_duels_kit_editor_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_ANVIL, 1, 0)
            .with_display(
                "§e§l装备布局编辑器 §7(右键点击)",
                ["§7自定义每个决斗模式的背包与快捷栏排布"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_ANVIL, 1, 0)
            .with_display(
                "§e§lKit Layout Editor §7(Right Click)",
                ["§7Customize your inventory layout for every mode"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the SkyWars Lobby hotbar SkyWars Mode Selector Feather item (slot 36).
pub fn lobby_hotbar_skywars_selector_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_FEATHER, 1, 0)
            .with_display(
                "§b§l空岛模式选择 §7(右键点击)",
                ["§7打开空岛战争普通与疯狂单人模式选择菜单"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_FEATHER, 1, 0)
            .with_display(
                "§b§lSkyWars Mode Selector §7(Right Click)",
                ["§7Open the SkyWars Normal & Insane Solo selector"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the SkyWars Lobby hotbar SkyWars Kits Bow item (slot 37).
pub fn lobby_hotbar_skywars_kits_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_BOW, 1, 0)
            .with_display(
                "§a§l空岛职业选择 §7(右键点击)",
                ["§7选择你的空岛战争开局职业装备"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_BOW, 1, 0)
            .with_display(
                "§a§lSkyWars Kits §7(Right Click)",
                ["§7Select your starting SkyWars kit"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the lobby hotbar Player Visibility toggle dye item (slot 44, Chinese default).
pub fn lobby_hotbar_visibility(hidden: bool) -> ItemStack {
    lobby_hotbar_visibility_localized(hidden, ServerLanguage::Zh)
}

/// Builds the localized lobby hotbar Player Visibility toggle dye item (slot 44).
pub fn lobby_hotbar_visibility_localized(hidden: bool, lang: ServerLanguage) -> ItemStack {
    match (hidden, lang) {
        (true, ServerLanguage::Zh) => ItemStack::new(ITEM_DYE, 1, 8)
            .with_display(
                "§f玩家可见性：§c已隐藏 §7(右键切换)",
                ["§7当前已隐藏大厅内的其他玩家", "§e右键点击重新显示其他玩家"],
            )
            .with_hide_flags(hide_flags::ALL),
        (false, ServerLanguage::Zh) => ItemStack::new(ITEM_DYE, 1, 10)
            .with_display(
                "§f玩家可见性：§a已显示 §7(右键切换)",
                ["§7当前可以看到大厅内的其他玩家", "§e右键点击隐藏其他玩家"],
            )
            .with_hide_flags(hide_flags::ALL),
        (true, ServerLanguage::En) => ItemStack::new(ITEM_DYE, 1, 8)
            .with_display(
                "§fPlayers: §cHidden §7(Right Click)",
                [
                    "§7Other lobby players are currently hidden",
                    "§eRight-click to show players",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
        (false, ServerLanguage::En) => ItemStack::new(ITEM_DYE, 1, 10)
            .with_display(
                "§fPlayers: §aVisible §7(Right Click)",
                [
                    "§7Other lobby players are currently visible",
                    "§eRight-click to hide players",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Runtime handle for a spawned Lobby NPC and its floating hologram entities.
#[derive(Clone, Debug)]
pub struct SpawnedLobbyNpc {
    pub id: String,
    pub world: String,
    pub lobby_kind: LobbyKind,
    pub name: String,
    pub entity_id: EntityId,
    pub action: String,
    pub location: Location,
    pub look_at_players: bool,
    pub base_hologram_lines: Vec<String>,
    pub hologram_entity_ids: Vec<EntityId>,
    pub last_rendered_lines: Vec<String>,
    pub last_yaw_byte: i8,
    pub last_pitch_byte: i8,
}

type LobbySwitcherRenderKey = (
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    Option<LobbyKind>,
    ServerLanguage,
);

/// Shared thread-safe state for [`crate::LobbyPlugin`].
pub struct LobbyRuntime {
    pub config: RwLock<LobbyConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub language: RwLock<ServerLanguage>,
    pub npcs: RwLock<Vec<SpawnedLobbyNpc>>,
    pub hidden_players: RwLock<HashSet<Uuid>>,
    pub visibility_cooldowns: RwLock<HashMap<Uuid, Instant>>,
    pub npc_click_cooldowns: RwLock<HashMap<(Uuid, String), Instant>>,
    pub open_selectors: RwLock<HashSet<Uuid>>,
    pub open_lobby_switchers: RwLock<HashSet<Uuid>>,
    pub pending_lobby_transfers: RwLock<HashSet<Uuid>>,
    /// Last rendered sidebar `(title, lines)` per lobby player to suppress unchanged packet storms.
    pub last_scoreboard: DashMap<Uuid, (String, Vec<String>)>,
    /// Last rendered `(mode_counts, language)` per open BedWars Game Selector viewer.
    pub(crate) selector_rendered_state: DashMap<Uuid, ([usize; 7], ServerLanguage)>,
    /// Last rendered counts/tier/lang per open Lobby Switcher viewer.
    pub(crate) lobby_switcher_rendered_state: DashMap<Uuid, LobbySwitcherRenderKey>,
    /// Serializes NPC spawn/despawn/config reload lifecycle transitions to prevent leaked ghost
    /// NPCs and ArmorStand holograms under concurrent `/npc reload`, `/setlobby`, or disable calls.
    pub(crate) npc_lifecycle_lock: Mutex<()>,
}

/// Cross-DSO [`LobbyApi`] service registered in [`ServiceRegistry`] as `Arc<dyn LobbyApi>`.
pub struct LobbyApiService {
    runtime: Arc<LobbyRuntime>,
    services: Weak<ServiceRegistry>,
}

impl LobbyApiService {
    pub fn new(runtime: Arc<LobbyRuntime>, services: &Arc<ServiceRegistry>) -> Self {
        Self {
            runtime,
            services: Arc::downgrade(services),
        }
    }
}

impl LobbyApi for LobbyApiService {
    fn main_lobby_world(&self) -> String {
        self.runtime.world_name()
    }

    fn bedwars_lobby_world(&self) -> Option<String> {
        self.runtime.bedwars_lobby_world()
    }

    fn duels_lobby_world(&self) -> Option<String> {
        self.runtime.duels_lobby_world()
    }

    fn skywars_lobby_world(&self) -> Option<String> {
        self.runtime.skywars_lobby_world()
    }

    fn is_lobby_world(&self, world: &str) -> bool {
        self.runtime.is_lobby_world(world)
    }

    fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
        self.runtime.lobby_kind_of(world)
    }

    fn send_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
        let services = self
            .services
            .upgrade()
            .unwrap_or_else(|| Arc::new(ServiceRegistry::new()));
        self.runtime
            .send_player_to_lobby_kind(server, &services, uuid, kind)
    }
}

impl LobbyRuntime {
    pub fn new(config: LobbyConfig, config_path: Option<PathBuf>) -> Self {
        Self {
            config: RwLock::new(config),
            config_path: RwLock::new(config_path),
            language: RwLock::new(ServerLanguage::Zh),
            npcs: RwLock::new(Vec::new()),
            hidden_players: RwLock::new(HashSet::new()),
            visibility_cooldowns: RwLock::new(HashMap::new()),
            npc_click_cooldowns: RwLock::new(HashMap::new()),
            open_selectors: RwLock::new(HashSet::new()),
            open_lobby_switchers: RwLock::new(HashSet::new()),
            pending_lobby_transfers: RwLock::new(HashSet::new()),
            last_scoreboard: DashMap::new(),
            selector_rendered_state: DashMap::new(),
            lobby_switcher_rendered_state: DashMap::new(),
            npc_lifecycle_lock: Mutex::new(()),
        }
    }

    pub fn language(&self) -> ServerLanguage {
        *self.language.read()
    }

    /// Returns the Main Lobby world name.
    pub fn world_name(&self) -> String {
        self.config.read().world_name.clone()
    }

    /// Returns the BedWars Exclusive Lobby world name, if configured and enabled.
    pub fn bedwars_lobby_world(&self) -> Option<String> {
        self.config
            .read()
            .active_bedwars_lobby()
            .map(|sub| sub.world_name.clone())
    }

    /// Returns the Duels Exclusive Lobby world name, if configured and enabled.
    pub fn duels_lobby_world(&self) -> Option<String> {
        self.config
            .read()
            .active_duels_lobby()
            .map(|sub| sub.world_name.clone())
    }

    /// Returns the SkyWars Exclusive Lobby world name, if configured and enabled.
    pub fn skywars_lobby_world(&self) -> Option<String> {
        self.config
            .read()
            .active_skywars_lobby()
            .map(|sub| sub.world_name.clone())
    }

    /// Returns `true` when at least one sub-lobby (`bedwars_lobby`, `duels_lobby`, or
    /// `skywars_lobby`) is active.
    pub fn has_sub_lobbies(&self) -> bool {
        self.config.read().has_sub_lobbies()
    }

    /// Returns `true` if `world` is any active lobby world (Main, BedWars, Duels, or SkyWars).
    pub fn is_lobby_world(&self, world: &str) -> bool {
        self.config.read().is_lobby_world(world)
    }

    /// Returns the [`LobbyKind`] for `world`, if it is an active lobby world.
    pub fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
        self.config.read().lobby_kind_of(world)
    }

    /// Returns the world name configured for `kind`, if active.
    pub fn world_name_for_kind(&self, kind: LobbyKind) -> Option<String> {
        self.config
            .read()
            .lobby_world_info(kind)
            .map(|(w, _, _, _, _)| w.to_string())
    }

    /// Returns the Main Lobby spawn location.
    pub fn spawn_location(&self) -> Location {
        self.config.read().spawn.to_location()
    }

    /// Returns the spawn location for `kind`, if active.
    pub fn spawn_location_for_kind(&self, kind: LobbyKind) -> Option<Location> {
        self.config
            .read()
            .lobby_world_info(kind)
            .map(|(_, _, spawn, _, _)| spawn.to_location())
    }

    /// Returns the effective UI profile for `kind` (distinguishing 4-tier Main Hub vs legacy
    /// single-lobby BedWars mode).
    pub fn effective_profile(&self, kind: LobbyKind) -> LobbyProfile {
        match kind {
            LobbyKind::Main => {
                if self.has_sub_lobbies() {
                    LobbyProfile::MainHub
                } else {
                    LobbyProfile::LegacySingleBedWars
                }
            }
            LobbyKind::BedWars => LobbyProfile::BedWars,
            LobbyKind::Duels => LobbyProfile::Duels,
            LobbyKind::SkyWars => LobbyProfile::SkyWars,
        }
    }

    pub fn active_npcs(&self) -> Vec<SpawnedLobbyNpc> {
        self.npcs.read().clone()
    }

    pub fn is_player_hidden(&self, uuid: Uuid) -> bool {
        self.hidden_players.read().contains(&uuid)
    }

    /// Loads (read-only), sets world spawn, and calls [`ServerHandle::register_lobby_world`]
    /// for the Main Lobby and every active sub-lobby (`bedwars_lobby`, `duels_lobby`,
    /// `skywars_lobby`).
    pub fn load_and_register_all_lobby_worlds(&self, server: &dyn ServerHandle) {
        let entries: Vec<(String, String, Location)> = {
            let cfg = self.config.read();
            let mut list = Vec::with_capacity(4);
            list.push((
                cfg.world_name.clone(),
                cfg.world_dir.clone(),
                cfg.spawn.to_location(),
            ));
            if let Some(bw) = cfg.active_bedwars_lobby() {
                list.push((
                    bw.world_name.clone(),
                    bw.world_dir.clone(),
                    bw.spawn.to_location(),
                ));
            }
            if let Some(duels) = cfg.active_duels_lobby() {
                list.push((
                    duels.world_name.clone(),
                    duels.world_dir.clone(),
                    duels.spawn.to_location(),
                ));
            }
            if let Some(skywars) = cfg.active_skywars_lobby() {
                list.push((
                    skywars.world_name.clone(),
                    skywars.world_dir.clone(),
                    skywars.spawn.to_location(),
                ));
            }
            list
        };

        for (world_name, world_dir, spawn) in entries {
            if world_name.trim().is_empty() {
                continue;
            }
            if !world_dir.trim().is_empty() {
                if let Err(err) =
                    server.load_world_readonly(&world_name, Path::new(&world_dir), "empty")
                {
                    warn!("Could not load lobby world '{world_name}' from '{world_dir}': {err}");
                }
            } else if !server.world_names().iter().any(|w| w == &world_name) {
                warn!(
                    "Lobby world '{world_name}' is not loaded and `world_dir` is empty; configure `world_dir` in lobby.toml to auto-load it"
                );
            }
            server.set_world_spawn_location(&world_name, spawn);
            server.register_lobby_world(&world_name);
        }
    }

    /// Spawns all NPCs and floating holograms defined across all active lobbies in `self.config`.
    ///
    /// Strictly serialized by `npc_lifecycle_lock` so concurrent `/npc reload`, `/setlobby`,
    /// or `despawn_all_npcs` calls cannot interleave and leak ghost NPCs or holograms.
    pub fn spawn_all_npcs(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let _lifecycle_guard = self.npc_lifecycle_lock.lock();
        self.spawn_all_npcs_locked(server, services);
    }

    pub(crate) fn spawn_all_npcs_locked(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
    ) {
        self.despawn_all_npcs_locked(server);

        let cfg = self.config.read().clone();
        let lang = server.language();
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let duels_api = services.get::<Arc<dyn DuelsApi>>();
        let skywars_api = services.get::<Arc<dyn SkywarsApi>>();

        let mut tier_batches: Vec<(LobbyKind, String, Vec<LobbyNpcConfig>)> = Vec::with_capacity(4);
        tier_batches.push((LobbyKind::Main, cfg.world_name.clone(), cfg.npcs.clone()));
        if let Some(bw) = cfg.active_bedwars_lobby() {
            tier_batches.push((LobbyKind::BedWars, bw.world_name.clone(), bw.npcs.clone()));
        }
        if let Some(duels) = cfg.active_duels_lobby() {
            tier_batches.push((
                LobbyKind::Duels,
                duels.world_name.clone(),
                duels.npcs.clone(),
            ));
        }
        if let Some(skywars) = cfg.active_skywars_lobby() {
            tier_batches.push((
                LobbyKind::SkyWars,
                skywars.world_name.clone(),
                skywars.npcs.clone(),
            ));
        }

        let total_npcs: usize = tier_batches.iter().map(|(_, _, list)| list.len()).sum();
        let mut spawned = Vec::with_capacity(total_npcs);

        for (lobby_kind, world_name, npcs) in tier_batches {
            for npc_cfg in &npcs {
                let loc = npc_cfg.to_location();
                let rendered_lines = render_npc_hologram_lines(
                    &npc_cfg.hologram_lines,
                    &npc_cfg.action,
                    bw_api.as_deref(),
                    duels_api.as_deref(),
                    skywars_api.as_deref(),
                    lang,
                );

                let (skin_value, skin_signature) = crate::npc_skins::resolve_lobby_npc_skin(
                    &npc_cfg.id,
                    npc_cfg.skin_name.as_deref(),
                    npc_cfg.skin_value.as_deref(),
                    npc_cfg.skin_signature.as_deref(),
                );
                let spec = NpcSpec {
                    id: npc_cfg.id.clone(),
                    name: npc_cfg.name.clone(),
                    world: world_name.clone(),
                    location: loc,
                    skin_value,
                    skin_signature,
                    hologram_lines: rendered_lines.clone(),
                    look_at_players: npc_cfg.look_at_players,
                };
                let entity_id = server.spawn_npc(spec);

                let holo_loc = Location::new(loc.x, loc.y + 2.2, loc.z, 0.0, 0.0, false);
                let holo_ids = server.spawn_hologram(HologramSpec::new(
                    format!("lobby_holo_{}_{}", world_name, npc_cfg.id),
                    &world_name,
                    holo_loc,
                    rendered_lines.clone(),
                ));

                spawned.push(SpawnedLobbyNpc {
                    id: npc_cfg.id.clone(),
                    world: world_name.clone(),
                    lobby_kind,
                    name: npc_cfg.name.clone(),
                    entity_id,
                    action: npc_cfg.action.clone(),
                    location: loc,
                    look_at_players: npc_cfg.look_at_players,
                    base_hologram_lines: npc_cfg.hologram_lines.clone(),
                    hologram_entity_ids: holo_ids,
                    last_rendered_lines: rendered_lines,
                    last_yaw_byte: angle_to_byte(loc.yaw),
                    last_pitch_byte: angle_to_byte(loc.pitch),
                });
            }
        }

        *self.npcs.write() = spawned;
    }

    /// Despawns all tracked lobby NPCs and holograms across every lobby tier.
    pub fn despawn_all_npcs(&self, server: &dyn ServerHandle) {
        let _lifecycle_guard = self.npc_lifecycle_lock.lock();
        self.despawn_all_npcs_locked(server);
    }

    fn despawn_all_npcs_locked(&self, server: &dyn ServerHandle) {
        let old_npcs: Vec<SpawnedLobbyNpc> = self.npcs.write().drain(..).collect();
        for npc in old_npcs {
            server.despawn_npc(npc.entity_id);
            if !npc.hologram_entity_ids.is_empty() {
                server.despawn_hologram(&npc.hologram_entity_ids);
            }
        }
    }

    /// Updates live player-count lines on NPC holograms across all 4 lobbies when counts change.
    pub fn refresh_holograms(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let lang = server.language();
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let duels_api = services.get::<Arc<dyn DuelsApi>>();
        let skywars_api = services.get::<Arc<dyn SkywarsApi>>();
        let mut npcs = self.npcs.write();
        for npc in npcs.iter_mut() {
            if npc.hologram_entity_ids.is_empty() {
                continue;
            }
            let new_lines = render_npc_hologram_lines(
                &npc.base_hologram_lines,
                &npc.action,
                bw_api.as_deref(),
                duels_api.as_deref(),
                skywars_api.as_deref(),
                lang,
            );
            if new_lines != npc.last_rendered_lines {
                server.update_hologram(&npc.hologram_entity_ids, &new_lines);
                npc.last_rendered_lines = new_lines;
            }
        }
    }

    /// Rotates NPCs with `look_at_players == true` toward the nearest player in the same lobby
    /// world within 10 blocks, emitting packets only when the protocol-quantized `(yaw, pitch)`
    /// changes.
    pub fn update_npc_looks(&self, server: &dyn ServerHandle) {
        let active_worlds = self.config.read().active_lobby_worlds();
        let mut players_by_world: HashMap<String, Vec<Location>> = HashMap::new();
        for (_, world_name) in active_worlds {
            let locs: Vec<Location> = server
                .online_players_in_world(&world_name)
                .into_iter()
                .map(|p| p.location)
                .collect();
            if !locs.is_empty() {
                players_by_world.insert(world_name, locs);
            }
        }
        if players_by_world.is_empty() {
            return;
        }

        let mut npcs = self.npcs.write();
        for npc in npcs.iter_mut() {
            if !npc.look_at_players {
                continue;
            }
            let Some(world_players) = players_by_world.get(&npc.world) else {
                continue;
            };
            let mut best: Option<(f64, Location)> = None;
            for &loc in world_players {
                let dist_sq = npc.location.distance_squared(&loc);
                if dist_sq <= 100.0 && best.as_ref().is_none_or(|(b, _)| dist_sq < *b) {
                    best = Some((dist_sq, loc));
                }
            }
            if let Some((_, target)) = best {
                let (yaw, pitch) = look_angles(npc.location, target);
                let yaw_byte = angle_to_byte(yaw);
                let pitch_byte = angle_to_byte(pitch);
                if yaw_byte != npc.last_yaw_byte || pitch_byte != npc.last_pitch_byte {
                    npc.last_yaw_byte = yaw_byte;
                    npc.last_pitch_byte = pitch_byte;
                    server.update_npc_look(npc.entity_id, yaw, pitch);
                }
            }
        }
    }

    /// Transfers/teleports `uuid` to the Main Lobby spawn, restoring lobby state.
    pub fn send_player_to_lobby(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let _ = self.send_player_to_lobby_kind(server, services, uuid, LobbyKind::Main);
    }

    /// Transfers/teleports `uuid` to the lobby world corresponding to `kind`, restoring that
    /// lobby's Adventure mode, health/food, tailored hotbar, scoreboard, tablist, and visibility.
    ///
    /// Returns `true` if `kind` is active and the player was transferred/teleported.
    pub fn send_player_to_lobby_kind(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        kind: LobbyKind,
    ) -> bool {
        let Some((world_name, spawn)) = ({
            let cfg = self.config.read();
            cfg.lobby_world_info(kind)
                .map(|(w, _, s, _, _)| (w.to_string(), s.to_location()))
        }) else {
            return false;
        };

        let Some(snap) = server.get_player(uuid) else {
            return false;
        };

        self.close_open_lobby_guis(server, uuid);
        server.anticheat_exempt_ticks(uuid, 40);

        if snap.world != world_name {
            // Clear Spectator/Survival gamemode, invisibility, and flight BEFORE cross-world
            // transfer so destination lobby viewers never see a translucent Spectator/invisible
            // flash on `SpawnPlayer` and `Respawn` packets carry `Adventure` immediately.
            // (Leave inventory intact until `EventPriority::Low` departure listeners run so
            // BedWars combat-log loot transfer still works before wiping arena items.)
            server.set_player_flight(uuid, false, false);
            if snap.invisible {
                server.set_invisible(uuid, false);
            }
            if snap.gamemode != GameMode::Adventure {
                let _ = server.set_gamemode(uuid, GameMode::Adventure);
            }
            self.pending_lobby_transfers.write().insert(uuid);
            let transferred = server.transfer_player_world(uuid, &world_name, spawn);
            let handled_by_event = !self.pending_lobby_transfers.write().remove(&uuid);
            if !transferred {
                return false;
            }
            if !handled_by_event {
                self.apply_lobby_state_for_kind(server, services, uuid, kind);
            }
            true
        } else {
            let _ = server.teleport_player(uuid, spawn);
            self.apply_lobby_state_for_kind(server, services, uuid, kind);
            true
        }
    }

    /// Applies lobby state on `PlayerJoinEvent`, transferring/teleporting to the Main Lobby
    /// only when the joining player is not already spawned at the exact hub spawn.
    pub fn send_player_to_lobby_on_join(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let cfg = self.config.read().clone();
        let spawn = cfg.spawn.to_location();

        server.anticheat_exempt_ticks(uuid, 40);
        if server.player_world(uuid).as_deref() != Some(&cfg.world_name) {
            self.pending_lobby_transfers.write().insert(uuid);
            let transferred = server.transfer_player_world(uuid, &cfg.world_name, spawn);
            let handled_by_event = !self.pending_lobby_transfers.write().remove(&uuid);
            if transferred && !handled_by_event {
                self.apply_lobby_state_for_kind(server, services, uuid, LobbyKind::Main);
            }
        } else {
            let already_at_spawn = server.get_player(uuid).is_some_and(|p| {
                p.location.distance_squared(&spawn) <= 0.05 * 0.05
                    && (p.location.yaw - spawn.yaw).abs() < 0.5
                    && (p.location.pitch - spawn.pitch).abs() < 0.5
            });
            if !already_at_spawn {
                let _ = server.teleport_player(uuid, spawn);
            }
            self.apply_lobby_state_for_kind(server, services, uuid, LobbyKind::Main);
        }
    }

    /// Applies lobby state for the player's current lobby world (defaulting to `LobbyKind::Main`).
    pub fn apply_lobby_state(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let kind = server
            .player_world(uuid)
            .and_then(|w| self.lobby_kind_of(&w))
            .unwrap_or(LobbyKind::Main);
        self.apply_lobby_state_for_kind(server, services, uuid, kind);
    }

    /// Applies Adventure mode, health/food, tailored per-lobby hotbar, per-lobby scoreboard,
    /// tablist header/footer, and visibility preferences for `kind` without teleporting.
    pub fn apply_lobby_state_for_kind(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        kind: LobbyKind,
    ) {
        let _ = server.set_gamemode(uuid, GameMode::Adventure);
        server.set_health(uuid, 20.0, 20);
        server.clear_potion_effects(uuid);
        server.set_invisible(uuid, false);
        self.equip_lobby_hotbar_for_kind(server, uuid, kind);
        self.last_scoreboard.remove(&uuid);
        self.update_player_scoreboard_for_kind(server, services, uuid, kind);

        let lang = server.language();
        let footer = self.config.read().scoreboard_footer.clone();
        let header = match self.effective_profile(kind) {
            LobbyProfile::MainHub => lang.tr(
                "§e§la05777MC §7• §6主大厅",
                "§e§la05777MC §7• §6Main Lobby",
            ),
            LobbyProfile::BedWars | LobbyProfile::LegacySingleBedWars => lang.tr(
                "§e§la05777MC §7• §b起床战争大厅",
                "§e§la05777MC §7• §bBedWars Lobby",
            ),
            LobbyProfile::Duels => lang.tr(
                "§e§la05777MC §7• §c决斗竞技大厅",
                "§e§la05777MC §7• §cDuels Lobby",
            ),
            LobbyProfile::SkyWars => lang.tr(
                "§e§la05777MC §7• §b空岛战争大厅",
                "§e§la05777MC §7• §bSkyWars Lobby",
            ),
        };
        server.set_tablist_header_footer(
            uuid,
            ChatComponent::from_legacy_str(header),
            ChatComponent::from_legacy_str(&footer),
        );

        let world_name = self
            .world_name_for_kind(kind)
            .unwrap_or_else(|| self.world_name());
        self.sync_visibility_on_enter_world(server, uuid, &world_name);
    }

    /// Closes any open Lobby Chest GUIs (`GAME_SELECTOR_WINDOW_ID = 40` or
    /// `LOBBY_SWITCHER_WINDOW_ID = 41`) tracked for `uuid`.
    pub fn close_open_lobby_guis(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.selector_rendered_state.remove(&uuid);
        if self.open_selectors.write().remove(&uuid) {
            server.close_window(uuid, GAME_SELECTOR_WINDOW_ID);
        }
        self.lobby_switcher_rendered_state.remove(&uuid);
        if self.open_lobby_switchers.write().remove(&uuid) {
            server.close_window(uuid, LOBBY_SWITCHER_WINDOW_ID);
        }
    }

    /// Synchronizes hidden-player visibility whenever `uuid` enters a lobby world.
    pub fn sync_visibility_on_enter(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let world_name = server
            .player_world(uuid)
            .unwrap_or_else(|| self.world_name());
        self.sync_visibility_on_enter_world(server, uuid, &world_name);
    }

    fn sync_visibility_on_enter_world(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        world_name: &str,
    ) {
        let (entering_is_hiding, hidden_snapshot) = {
            let set = self.hidden_players.read();
            if set.is_empty() {
                return;
            }
            (set.contains(&uuid), set.clone())
        };
        let lobby_players = server.online_players_in_world(world_name);
        if lobby_players.is_empty() {
            return;
        }
        let mut hide_for_entering = if entering_is_hiding {
            Vec::with_capacity(lobby_players.len())
        } else {
            Vec::new()
        };
        for other in &lobby_players {
            if other.uuid == uuid {
                continue;
            }
            if hidden_snapshot.contains(&other.uuid) {
                server.set_player_hidden(other.uuid, uuid, true);
            }
            if entering_is_hiding {
                hide_for_entering.push(other.uuid);
            }
        }
        if !hide_for_entering.is_empty() {
            let _ = server.set_players_hidden_batch(uuid, &hide_for_entering, true);
        }
    }

    /// Reveals all player pairs involving `uuid` when leaving a lobby world or disconnecting.
    pub fn clear_visibility_pairs(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let (viewer_hides_others, hidden_snapshot) = {
            let set = self.hidden_players.read();
            if set.is_empty() {
                return;
            }
            (set.contains(&uuid), set.clone())
        };
        if viewer_hides_others {
            let targets: Vec<Uuid> = server
                .online_players()
                .into_iter()
                .map(|p| p.uuid)
                .filter(|&other_uuid| other_uuid != uuid)
                .collect();
            if !targets.is_empty() {
                let _ = server.set_players_hidden_batch(uuid, &targets, false);
            }
        }
        for other_viewer in hidden_snapshot {
            if other_viewer != uuid && server.get_player(other_viewer).is_some() {
                server.set_player_hidden(other_viewer, uuid, false);
            }
        }
    }

    /// Reveals every hidden player pair tracked in `self.hidden_players` and clears the set
    /// (called on plugin disable so no player stays permanently invisible).
    pub fn unhide_all_players(&self, server: &dyn ServerHandle) {
        let viewers: Vec<Uuid> = self.hidden_players.write().drain().collect();
        if viewers.is_empty() {
            return;
        }
        let online_uuids: Vec<Uuid> = server.online_players().into_iter().map(|p| p.uuid).collect();
        for viewer in viewers {
            let targets: Vec<Uuid> = online_uuids
                .iter()
                .copied()
                .filter(|&other| other != viewer)
                .collect();
            if !targets.is_empty() {
                let _ = server.set_players_hidden_batch(viewer, &targets, false);
            }
        }
    }

    /// Clears and equips the lobby hotbar appropriate for `uuid`'s current lobby world.
    pub fn equip_lobby_hotbar(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let kind = server
            .player_world(uuid)
            .and_then(|w| self.lobby_kind_of(&w))
            .unwrap_or(LobbyKind::Main);
        self.equip_lobby_hotbar_for_kind(server, uuid, kind);
    }

    /// Clears and equips the tailored hotbar for `kind`.
    pub fn equip_lobby_hotbar_for_kind(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        kind: LobbyKind,
    ) {
        let lang = server.language();
        server.clear_inventory(uuid);
        let hidden = self.is_player_hidden(uuid);

        match self.effective_profile(kind) {
            LobbyProfile::MainHub => {
                server.set_player_slot(
                    uuid,
                    SLOT_MAIN_SWITCHER,
                    Some(lobby_hotbar_main_switcher_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_MAIN_FRIENDS,
                    Some(lobby_hotbar_friends_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_MAIN_PARTY,
                    Some(lobby_hotbar_party_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_REPLAYS,
                    Some(lobby_hotbar_replays_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_VISIBILITY,
                    Some(lobby_hotbar_visibility_localized(hidden, lang)),
                );
            }
            LobbyProfile::BedWars => {
                server.set_player_slot(
                    uuid,
                    SLOT_GAME_SELECTOR,
                    Some(lobby_hotbar_game_selector_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_QUICK_PLAY,
                    Some(lobby_hotbar_quick_play_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_LOBBY_SWITCHER,
                    Some(lobby_hotbar_lobby_switcher_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_STATS,
                    Some(lobby_hotbar_stats_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_VISIBILITY,
                    Some(lobby_hotbar_visibility_localized(hidden, lang)),
                );
            }
            LobbyProfile::Duels => {
                server.set_player_slot(
                    uuid,
                    SLOT_DUELS_SELECTOR,
                    Some(lobby_hotbar_duels_selector_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_DUELS_KIT_EDITOR,
                    Some(lobby_hotbar_duels_kit_editor_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_LOBBY_SWITCHER,
                    Some(lobby_hotbar_lobby_switcher_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_REPLAYS,
                    Some(lobby_hotbar_replays_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_VISIBILITY,
                    Some(lobby_hotbar_visibility_localized(hidden, lang)),
                );
            }
            LobbyProfile::SkyWars => {
                server.set_player_slot(
                    uuid,
                    SLOT_SKYWARS_SELECTOR,
                    Some(lobby_hotbar_skywars_selector_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_SKYWARS_KITS,
                    Some(lobby_hotbar_skywars_kits_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_LOBBY_SWITCHER,
                    Some(lobby_hotbar_lobby_switcher_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_REPLAYS,
                    Some(lobby_hotbar_replays_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_VISIBILITY,
                    Some(lobby_hotbar_visibility_localized(hidden, lang)),
                );
            }
            LobbyProfile::LegacySingleBedWars => {
                server.set_player_slot(
                    uuid,
                    SLOT_GAME_SELECTOR,
                    Some(lobby_hotbar_game_selector_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_QUICK_PLAY,
                    Some(lobby_hotbar_quick_play_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_STATS,
                    Some(lobby_hotbar_stats_localized(lang)),
                );
                server.set_player_slot(
                    uuid,
                    SLOT_VISIBILITY,
                    Some(lobby_hotbar_visibility_localized(hidden, lang)),
                );
            }
        }
    }

    /// Attempts to toggle player visibility preference for `uuid`, respecting the per-player
    /// [`VISIBILITY_TOGGLE_COOLDOWN`] (`500ms` / 10 ticks). Returns `Some(now_hidden)` when the
    /// toggle executed or `None` if suppressed by cooldown.
    pub fn try_toggle_visibility(&self, server: &dyn ServerHandle, uuid: Uuid) -> Option<bool> {
        let now = Instant::now();
        {
            let mut cooldowns = self.visibility_cooldowns.write();
            if let Some(last) = cooldowns.get(&uuid) {
                if now.duration_since(*last) < VISIBILITY_TOGGLE_COOLDOWN {
                    return None;
                }
            }
            cooldowns.insert(uuid, now);
        }

        let now_hidden = {
            let mut set = self.hidden_players.write();
            if set.contains(&uuid) {
                set.remove(&uuid);
                false
            } else {
                set.insert(uuid);
                true
            }
        };

        let world_name = server
            .player_world(uuid)
            .unwrap_or_else(|| self.world_name());
        let targets: Vec<Uuid> = server
            .online_players_in_world(&world_name)
            .into_iter()
            .map(|p| p.uuid)
            .filter(|&other_uuid| other_uuid != uuid)
            .collect();
        if !targets.is_empty() {
            let _ = server.set_players_hidden_batch(uuid, &targets, now_hidden);
        }

        let lang = server.language();
        server.set_player_slot(
            uuid,
            SLOT_VISIBILITY,
            Some(lobby_hotbar_visibility_localized(now_hidden, lang)),
        );
        let sound_loc = server
            .get_player(uuid)
            .map(|p| p.location)
            .unwrap_or_else(|| {
                self.lobby_kind_of(&world_name)
                    .and_then(|k| self.spawn_location_for_kind(k))
                    .unwrap_or_else(|| self.spawn_location())
            });
        server.play_sound(
            uuid,
            "random.click",
            sound_loc,
            1.0,
            if now_hidden { 0.8 } else { 1.2 },
        );
        let msg = if now_hidden {
            ChatComponent::text(lang.tr(
                "已隐藏大厅玩家（再次右键染料可重新显示）。",
                "Lobby players are now hidden (right-click dye again to show).",
            ))
            .color(ChatColor::Red)
        } else {
            ChatComponent::text(lang.tr("已显示大厅玩家。", "Lobby players are now visible."))
                .color(ChatColor::Green)
        };
        let _ = server.send_message(uuid, msg);
        Some(now_hidden)
    }

    /// Toggles player visibility preference for `uuid`, updating hotbar slot 44 and hiding/showing
    /// all other players currently in the same lobby world (subject to [`VISIBILITY_TOGGLE_COOLDOWN`]).
    pub fn toggle_visibility(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.try_toggle_visibility(server, uuid)
            .unwrap_or_else(|| self.is_player_hidden(uuid))
    }

    /// Opens the 27-slot BedWars Game Selector Chest GUI (`window_id = 40`).
    pub fn open_game_selector(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.open_game_selector_inner(server, None, uuid);
    }

    /// Opens the 27-slot BedWars Game Selector Chest GUI (`window_id = 40`) enriched with live
    /// per-mode online counts from [`BedwarsApi`] when available.
    pub fn open_game_selector_with_services(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        self.open_game_selector_inner(server, bw_api.as_deref(), uuid);
    }

    /// Opens the 27-slot Lobby Switcher Chest GUI (`window_id = 41`) showing Main Hub, BedWars
    /// Lobby, Duels Lobby, SkyWars Lobby, Friends, Party, and Match Replays with live player counts.
    pub fn open_lobby_switcher(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let lang = server.language();
        let online_total = server.online_player_count();
        let bw_playing = services
            .get::<Arc<dyn BedwarsApi>>()
            .map_or(0, |a| a.total_playing());
        let (duels_playing, duels_queued) = services
            .get::<Arc<dyn DuelsApi>>()
            .map_or((0, 0), |a| a.live_counts());
        let (sw_playing, sw_waiting) = services
            .get::<Arc<dyn SkywarsApi>>()
            .map_or((0, 0), |a| a.live_counts());
        let current_kind = server
            .player_world(uuid)
            .and_then(|w| self.lobby_kind_of(&w));
        let items = build_lobby_switcher_items(
            online_total,
            bw_playing,
            duels_playing,
            duels_queued,
            sw_playing,
            sw_waiting,
            current_kind,
            lang,
        );
        if server.open_chest_gui(
            uuid,
            LOBBY_SWITCHER_WINDOW_ID,
            ChatComponent::from_legacy_str(lang.tr(
                "§8大厅与游戏切换",
                "§8Lobby & Game Switcher",
            )),
            LOBBY_SWITCHER_ROWS,
            items,
        ) {
            self.open_lobby_switchers.write().insert(uuid);
            self.lobby_switcher_rendered_state.insert(
                uuid,
                (
                    online_total,
                    bw_playing,
                    duels_playing,
                    duels_queued,
                    sw_playing,
                    sw_waiting,
                    current_kind,
                    lang,
                ),
            );
        }
    }

    /// Refreshes all currently open BedWars Game Selector GUIs (`window_id = 40`) in-place
    /// without resetting the cursor, closing any tracked selector whose player has left lobby worlds.
    pub fn refresh_open_selectors(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let viewers: Vec<Uuid> = {
            let open = self.open_selectors.read();
            if open.is_empty() {
                return;
            }
            open.iter().copied().collect()
        };

        let mut active_viewers = Vec::with_capacity(viewers.len());
        let mut stale = Vec::new();
        for uuid in viewers {
            match server.player_world(uuid) {
                Some(ref w) if self.is_lobby_world(w) => active_viewers.push(uuid),
                Some(_) => stale.push((uuid, true)),
                None => stale.push((uuid, false)),
            }
        }

        if !active_viewers.is_empty() {
            let lang = server.language();
            let bw_api = services.get::<Arc<dyn BedwarsApi>>();
            let counts = selector_mode_counts(bw_api.as_deref());
            let changed_viewers: Vec<Uuid> = active_viewers
                .into_iter()
                .filter(|uuid| {
                    self.selector_rendered_state
                        .get(uuid)
                        .is_none_or(|prev| *prev != (counts, lang))
                })
                .collect();

            if !changed_viewers.is_empty() {
                let items = build_game_selector_items_from_counts(counts, lang);
                for uuid in changed_viewers {
                    if server.update_chest_gui(
                        uuid,
                        GAME_SELECTOR_WINDOW_ID,
                        GAME_SELECTOR_ROWS,
                        items.clone(),
                    ) {
                        self.selector_rendered_state.insert(uuid, (counts, lang));
                    } else {
                        stale.push((uuid, false));
                    }
                }
            }
        }

        if !stale.is_empty() {
            let mut open = self.open_selectors.write();
            for (uuid, should_close) in stale {
                self.selector_rendered_state.remove(&uuid);
                if open.remove(&uuid) && should_close {
                    server.close_window(uuid, GAME_SELECTOR_WINDOW_ID);
                }
            }
        }
    }

    /// Refreshes all currently open Lobby Switcher GUIs (`window_id = 41`) in-place when counts,
    /// current lobby tier, or language change, closing stale viewers that left lobby worlds.
    pub fn refresh_open_lobby_switchers(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
    ) {
        let viewers: Vec<Uuid> = {
            let open = self.open_lobby_switchers.read();
            if open.is_empty() {
                return;
            }
            open.iter().copied().collect()
        };

        let mut active_viewers: Vec<(Uuid, Option<LobbyKind>)> = Vec::with_capacity(viewers.len());
        let mut stale = Vec::new();
        for uuid in viewers {
            match server.player_world(uuid) {
                Some(ref w) => match self.lobby_kind_of(w) {
                    Some(kind) => active_viewers.push((uuid, Some(kind))),
                    None => stale.push((uuid, true)),
                },
                None => stale.push((uuid, false)),
            }
        }

        if !active_viewers.is_empty() {
            let lang = server.language();
            let online_total = server.online_player_count();
            let bw_playing = services
                .get::<Arc<dyn BedwarsApi>>()
                .map_or(0, |a| a.total_playing());
            let (duels_playing, duels_queued) = services
                .get::<Arc<dyn DuelsApi>>()
                .map_or((0, 0), |a| a.live_counts());
            let (sw_playing, sw_waiting) = services
                .get::<Arc<dyn SkywarsApi>>()
                .map_or((0, 0), |a| a.live_counts());

            for (uuid, current_kind) in active_viewers {
                let key = (
                    online_total,
                    bw_playing,
                    duels_playing,
                    duels_queued,
                    sw_playing,
                    sw_waiting,
                    current_kind,
                    lang,
                );
                if self
                    .lobby_switcher_rendered_state
                    .get(&uuid)
                    .is_some_and(|prev| *prev == key)
                {
                    continue;
                }
                let items = build_lobby_switcher_items(
                    online_total,
                    bw_playing,
                    duels_playing,
                    duels_queued,
                    sw_playing,
                    sw_waiting,
                    current_kind,
                    lang,
                );
                if server.update_chest_gui(
                    uuid,
                    LOBBY_SWITCHER_WINDOW_ID,
                    LOBBY_SWITCHER_ROWS,
                    items,
                ) {
                    self.lobby_switcher_rendered_state.insert(uuid, key);
                } else {
                    stale.push((uuid, false));
                }
            }
        }

        if !stale.is_empty() {
            let mut open = self.open_lobby_switchers.write();
            for (uuid, should_close) in stale {
                self.lobby_switcher_rendered_state.remove(&uuid);
                if open.remove(&uuid) && should_close {
                    server.close_window(uuid, LOBBY_SWITCHER_WINDOW_ID);
                }
            }
        }
    }

    fn open_game_selector_inner(
        &self,
        server: &dyn ServerHandle,
        bw_api: Option<&dyn BedwarsApi>,
        uuid: Uuid,
    ) {
        let lang = server.language();
        let counts = selector_mode_counts(bw_api);
        let items = build_game_selector_items_from_counts(counts, lang);
        if server.open_chest_gui(
            uuid,
            GAME_SELECTOR_WINDOW_ID,
            ChatComponent::from_legacy_str(lang.tr(
                "§8起床战争 · 模式选择",
                "§8BedWars • Mode Selector",
            )),
            GAME_SELECTOR_ROWS,
            items,
        ) {
            self.open_selectors.write().insert(uuid);
            self.selector_rendered_state.insert(uuid, (counts, lang));
        }
    }

    /// Renders and sends the appropriate sidebar scoreboard for `uuid`'s current lobby world.
    pub fn update_player_scoreboard(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let kind = server
            .player_world(uuid)
            .and_then(|w| self.lobby_kind_of(&w))
            .unwrap_or(LobbyKind::Main);
        self.update_player_scoreboard_for_kind(server, services, uuid, kind);
    }

    /// Renders and sends the sidebar scoreboard for `uuid` tailored to `kind`.
    pub fn update_player_scoreboard_for_kind(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
        kind: LobbyKind,
    ) {
        let lang = server.language();
        let (cfg_title, cfg_footer, profile) = {
            let cfg = self.config.read();
            let title = cfg
                .lobby_world_info(kind)
                .map(|(_, _, _, _, t)| t.to_string())
                .unwrap_or_else(|| cfg.scoreboard_title.clone());
            let profile = match kind {
                LobbyKind::Main => {
                    if cfg.has_sub_lobbies() {
                        LobbyProfile::MainHub
                    } else {
                        LobbyProfile::LegacySingleBedWars
                    }
                }
                LobbyKind::BedWars => LobbyProfile::BedWars,
                LobbyKind::Duels => LobbyProfile::Duels,
                LobbyKind::SkyWars => LobbyProfile::SkyWars,
            };
            (title, cfg.scoreboard_footer.clone(), profile)
        };

        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let duels_api = services.get::<Arc<dyn DuelsApi>>();
        let skywars_api = services.get::<Arc<dyn SkywarsApi>>();
        let social_api = services.get::<Arc<dyn SocialApi>>();
        let online_count = server.online_player_count();
        let bw_playing = bw_api.as_ref().map_or(0, |api| api.total_playing());
        let (duels_playing, duels_queued) = duels_api
            .as_ref()
            .map_or((0, 0), |api| api.live_counts());
        let (sw_playing, sw_waiting) = skywars_api
            .as_ref()
            .map_or((0, 0), |api| api.live_counts());
        let date_str = Local::now().format("%m/%d/%y").to_string();

        self.send_player_scoreboard_with_context(
            server,
            uuid,
            profile,
            bw_api.as_deref(),
            duels_api.as_deref(),
            skywars_api.as_deref(),
            social_api.as_deref(),
            lang,
            &cfg_title,
            &cfg_footer,
            online_count,
            bw_playing,
            duels_playing,
            duels_queued,
            sw_playing,
            sw_waiting,
            &date_str,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn send_player_scoreboard_with_context(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        profile: LobbyProfile,
        bw_api: Option<&dyn BedwarsApi>,
        duels_api: Option<&dyn DuelsApi>,
        skywars_api: Option<&dyn SkywarsApi>,
        social_api: Option<&dyn SocialApi>,
        lang: ServerLanguage,
        cfg_title: &str,
        cfg_footer: &str,
        online_count: usize,
        bw_playing: usize,
        duels_playing: usize,
        duels_queued: usize,
        sw_playing: usize,
        sw_waiting: usize,
        date_str: &str,
    ) {
        let (title, lines) = match profile {
            LobbyProfile::MainHub => {
                let online_friends = social_api
                    .map_or(0, |api| api.online_friends_count(server, uuid));
                match lang {
                    ServerLanguage::Zh => (
                        if cfg_title.trim().is_empty() {
                            "§6§l主大厅"
                        } else {
                            cfg_title
                        },
                        vec![
                            format!("§7{date_str} §8主大厅-1"),
                            "§1".to_string(),
                            format!("在线玩家: §a{online_count}"),
                            format!("在线好友: §d{online_friends}"),
                            "§2".to_string(),
                            format!("起床战争: §e{bw_playing} 人游玩中"),
                            format!("决斗竞技: §c{duels_playing} 人对战中"),
                            format!("空岛战争: §b{sw_playing} 人游玩中"),
                            "§3".to_string(),
                            "§7点击指南针切换大厅".to_string(),
                            cfg_footer.to_string(),
                            "§7by a05777".to_string(),
                        ],
                    ),
                    ServerLanguage::En => {
                        let title = if cfg_title.trim().is_empty() || cfg_title == "§6§l主大厅"
                        {
                            "§6§lMain Lobby"
                        } else {
                            cfg_title
                        };
                        (
                            title,
                            vec![
                                format!("§7{date_str} §8Hub-1"),
                                "§1".to_string(),
                                format!("Online Players: §a{online_count}"),
                                format!("Online Friends: §d{online_friends}"),
                                "§2".to_string(),
                                format!("BedWars: §e{bw_playing} Playing"),
                                format!("Duels: §c{duels_playing} Playing"),
                                format!("SkyWars: §b{sw_playing} Playing"),
                                "§3".to_string(),
                                "§7Use Compass to Switch".to_string(),
                                cfg_footer.to_string(),
                                "§7by a05777".to_string(),
                            ],
                        )
                    }
                }
            }
            LobbyProfile::BedWars | LobbyProfile::LegacySingleBedWars => {
                let stats = bw_api
                    .and_then(|api| api.get_stats(uuid))
                    .unwrap_or_else(|| BedwarsPlayerStats::new(uuid, ""));

                match lang {
                    ServerLanguage::Zh => (
                        if cfg_title.trim().is_empty() {
                            "§e§l起床战争大厅"
                        } else {
                            cfg_title
                        },
                        vec![
                            format!("§7{date_str} §8大厅-1"),
                            "§1".to_string(),
                            format!(
                                "等级: §b{}★ §7[{}]",
                                stats.level,
                                stats.localized_prestige(lang)
                            ),
                            "§2".to_string(),
                            format!("硬币: §6{}", stats.coins),
                            format!("胜场: §a{}", stats.wins),
                            format!("最终击杀: §b{}", stats.final_kills),
                            format!("拆床数: §e{}", stats.beds_broken),
                            format!("连胜: §d{}", stats.winstreak),
                            "§3".to_string(),
                            format!("在线人数: §a{online_count} §7(游戏中: §e{bw_playing}§7)"),
                            cfg_footer.to_string(),
                            "§7by a05777".to_string(),
                        ],
                    ),
                    ServerLanguage::En => {
                        let title =
                            if cfg_title.trim().is_empty() || cfg_title == "§e§l起床战争大厅" {
                                "§e§lBedWars Lobby"
                            } else {
                                cfg_title
                            };
                        (
                            title,
                            vec![
                                format!("§7{date_str} §8Lobby-1"),
                                "§1".to_string(),
                                format!(
                                    "Level: §b{}★ §7[{}]",
                                    stats.level,
                                    stats.localized_prestige(lang)
                                ),
                                "§2".to_string(),
                                format!("Coins: §6{}", stats.coins),
                                format!("Wins: §a{}", stats.wins),
                                format!("Final Kills: §b{}", stats.final_kills),
                                format!("Beds Broken: §e{}", stats.beds_broken),
                                format!("Winstreak: §d{}", stats.winstreak),
                                "§3".to_string(),
                                format!("Online: §a{online_count} §7(Playing: §e{bw_playing}§7)"),
                                cfg_footer.to_string(),
                                "§7by a05777".to_string(),
                            ],
                        )
                    }
                }
            }
            LobbyProfile::Duels => {
                let (wins, streak) = duels_api
                    .map_or((0, 0), |api| api.player_wins_and_streak(uuid));
                match lang {
                    ServerLanguage::Zh => (
                        if cfg_title.trim().is_empty() {
                            "§c§l决斗竞技大厅"
                        } else {
                            cfg_title
                        },
                        vec![
                            format!("§7{date_str} §8决斗-1"),
                            "§1".to_string(),
                            format!("胜场: §a{wins}"),
                            format!("连胜: §e{streak}"),
                            "§2".to_string(),
                            format!("对战中: §c{duels_playing}"),
                            format!("排队中: §b{duels_queued}"),
                            "§3".to_string(),
                            format!("在线人数: §a{online_count}"),
                            cfg_footer.to_string(),
                            "§7by a05777".to_string(),
                        ],
                    ),
                    ServerLanguage::En => {
                        let title =
                            if cfg_title.trim().is_empty() || cfg_title == "§c§l决斗竞技大厅" {
                                "§c§lDuels Lobby"
                            } else {
                                cfg_title
                            };
                        (
                            title,
                            vec![
                                format!("§7{date_str} §8Duels-1"),
                                "§1".to_string(),
                                format!("Wins: §a{wins}"),
                                format!("Streak: §e{streak}"),
                                "§2".to_string(),
                                format!("Playing: §c{duels_playing}"),
                                format!("Queued: §b{duels_queued}"),
                                "§3".to_string(),
                                format!("Online: §a{online_count}"),
                                cfg_footer.to_string(),
                                "§7by a05777".to_string(),
                            ],
                        )
                    }
                }
            }
            LobbyProfile::SkyWars => {
                let (wins, kills) = skywars_api
                    .map_or((0, 0), |api| api.player_wins_and_kills(uuid));
                match lang {
                    ServerLanguage::Zh => (
                        if cfg_title.trim().is_empty() {
                            "§b§l空岛战争大厅"
                        } else {
                            cfg_title
                        },
                        vec![
                            format!("§7{date_str} §8空岛-1"),
                            "§1".to_string(),
                            "大厅: §b空岛战争大厅".to_string(),
                            format!("胜场: §a{wins}"),
                            format!("击杀: §e{kills}"),
                            "§2".to_string(),
                            format!("游玩中: §b{sw_playing}"),
                            format!("等待中: §e{sw_waiting}"),
                            "§3".to_string(),
                            format!("在线人数: §a{online_count}"),
                            cfg_footer.to_string(),
                            "§7by a05777".to_string(),
                        ],
                    ),
                    ServerLanguage::En => {
                        let title =
                            if cfg_title.trim().is_empty() || cfg_title == "§b§l空岛战争大厅" {
                                "§b§lSkyWars Lobby"
                            } else {
                                cfg_title
                            };
                        (
                            title,
                            vec![
                                format!("§7{date_str} §8SkyWars-1"),
                                "§1".to_string(),
                                "Lobby: §bSkyWars Lobby".to_string(),
                                format!("Wins: §a{wins}"),
                                format!("Kills: §e{kills}"),
                                "§2".to_string(),
                                format!("Playing: §b{sw_playing}"),
                                format!("Waiting: §e{sw_waiting}"),
                                "§3".to_string(),
                                format!("Online: §a{online_count}"),
                                cfg_footer.to_string(),
                                "§7by a05777".to_string(),
                            ],
                        )
                    }
                }
            }
        };

        if self
            .last_scoreboard
            .get(&uuid)
            .is_some_and(|prev| prev.0 == title && prev.1 == lines)
        {
            return;
        }
        server.set_sidebar_scoreboard(uuid, title, &lines);
        self.last_scoreboard
            .insert(uuid, (title.to_string(), lines));
    }

    /// Refreshes sidebar scoreboards for all players across every active lobby world, hoisting
    /// shared queries outside the loop and skipping players whose rendered sidebar is unchanged.
    pub fn refresh_all_scoreboards(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let (tiers, cfg_footer, has_subs) = {
            let cfg = self.config.read();
            let mut list: Vec<(LobbyKind, String, String)> = Vec::with_capacity(4);
            list.push((
                LobbyKind::Main,
                cfg.world_name.clone(),
                cfg.scoreboard_title.clone(),
            ));
            if let Some(bw) = cfg.active_bedwars_lobby() {
                list.push((
                    LobbyKind::BedWars,
                    bw.world_name.clone(),
                    bw.scoreboard_title.clone(),
                ));
            }
            if let Some(duels) = cfg.active_duels_lobby() {
                list.push((
                    LobbyKind::Duels,
                    duels.world_name.clone(),
                    duels.scoreboard_title.clone(),
                ));
            }
            if let Some(skywars) = cfg.active_skywars_lobby() {
                list.push((
                    LobbyKind::SkyWars,
                    skywars.world_name.clone(),
                    skywars.scoreboard_title.clone(),
                ));
            }
            (list, cfg.scoreboard_footer.clone(), cfg.has_sub_lobbies())
        };

        let mut world_batches: Vec<(LobbyProfile, String, Vec<Uuid>)> = Vec::new();
        for (kind, world_name, title) in tiers {
            let players: Vec<Uuid> = server
                .online_players_in_world(&world_name)
                .into_iter()
                .map(|p| p.uuid)
                .collect();
            if !players.is_empty() {
                let profile = match kind {
                    LobbyKind::Main => {
                        if has_subs {
                            LobbyProfile::MainHub
                        } else {
                            LobbyProfile::LegacySingleBedWars
                        }
                    }
                    LobbyKind::BedWars => LobbyProfile::BedWars,
                    LobbyKind::Duels => LobbyProfile::Duels,
                    LobbyKind::SkyWars => LobbyProfile::SkyWars,
                };
                world_batches.push((profile, title, players));
            }
        }
        if world_batches.is_empty() {
            return;
        }

        let online_count = server.online_player_count();
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let duels_api = services.get::<Arc<dyn DuelsApi>>();
        let skywars_api = services.get::<Arc<dyn SkywarsApi>>();
        let social_api = services.get::<Arc<dyn SocialApi>>();
        let bw_playing = bw_api.as_ref().map_or(0, |api| api.total_playing());
        let (duels_playing, duels_queued) = duels_api
            .as_ref()
            .map_or((0, 0), |api| api.live_counts());
        let (sw_playing, sw_waiting) = skywars_api
            .as_ref()
            .map_or((0, 0), |api| api.live_counts());
        let date_str = Local::now().format("%m/%d/%y").to_string();
        let lang = server.language();

        for (profile, cfg_title, players) in world_batches {
            for uuid in players {
                self.send_player_scoreboard_with_context(
                    server,
                    uuid,
                    profile,
                    bw_api.as_deref(),
                    duels_api.as_deref(),
                    skywars_api.as_deref(),
                    social_api.as_deref(),
                    lang,
                    &cfg_title,
                    &cfg_footer,
                    online_count,
                    bw_playing,
                    duels_playing,
                    duels_queued,
                    sw_playing,
                    sw_waiting,
                    &date_str,
                );
            }
        }
    }

    /// Dispatches a lobby action triggered by clicking an NPC, hotbar item, or Chest GUI slot.
    pub fn execute_action(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        bungee: &BungeeApi,
        uuid: Uuid,
        action: &str,
    ) {
        let lang = server.language();
        let action = action.trim();
        if let Some(target_server) = action.strip_prefix("bungee:") {
            let target = target_server.trim();
            if let Err(err) = bungee.connect_player(uuid, target) {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::text(if lang.is_en() {
                        format!("Failed to connect to server {target}: {err}")
                    } else {
                        format!("无法跨服传送至 {target}：{err}")
                    })
                    .color(ChatColor::Red),
                );
            }
            return;
        }

        match action {
            "goto_main" | "lobby_main" => {
                if self.send_player_to_lobby_kind(server, services, uuid, LobbyKind::Main) {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "已传送至主大厅！",
                            "Teleported to the Main Lobby!",
                        ))
                        .color(ChatColor::Green),
                    );
                } else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "主大厅当前暂不可用。",
                            "Main Lobby is currently unavailable.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "goto_bedwars" | "lobby_bedwars" => {
                if self.send_player_to_lobby_kind(server, services, uuid, LobbyKind::BedWars) {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "已传送至起床战争大厅！",
                            "Teleported to the BedWars Lobby!",
                        ))
                        .color(ChatColor::Green),
                    );
                } else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "起床战争大厅当前未启用。",
                            "BedWars Lobby is currently unavailable.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "goto_duels" | "lobby_duels" => {
                if self.send_player_to_lobby_kind(server, services, uuid, LobbyKind::Duels) {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "已传送至决斗竞技大厅！",
                            "Teleported to the Duels Lobby!",
                        ))
                        .color(ChatColor::Green),
                    );
                } else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "决斗竞技大厅当前未启用。",
                            "Duels Lobby is currently unavailable.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "goto_skywars" | "lobby_skywars" => {
                if self.send_player_to_lobby_kind(server, services, uuid, LobbyKind::SkyWars) {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "已传送至空岛战争大厅！",
                            "Teleported to the SkyWars Lobby!",
                        ))
                        .color(ChatColor::Green),
                    );
                } else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "空岛战争大厅当前未启用。",
                            "SkyWars Lobby is currently unavailable.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "open_friends" => {
                let opened = services
                    .get::<Arc<dyn SocialApi>>()
                    .is_some_and(|api| api.open_friends_gui(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "好友系统当前暂不可用，请稍后再试。",
                            "Friends service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "open_party" => {
                let opened = services
                    .get::<Arc<dyn SocialApi>>()
                    .is_some_and(|api| api.open_party_gui(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "组队系统当前暂不可用，请稍后再试。",
                            "Party service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "open_replays" | "duels_replays" | "replays" | "skywars_replays" => {
                let opened = services
                    .get::<Arc<dyn ReplayApi>>()
                    .is_some_and(|api| api.open_replay_browser(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "录像回放系统当前暂不可用，请稍后再试。",
                            "Replay browser is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "skywars_selector" | "skywars_mode_selector" => {
                let opened = services
                    .get::<Arc<dyn SkywarsApi>>()
                    .is_some_and(|api| api.open_mode_selector(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "空岛战争服务当前暂不可用，请稍后再试。",
                            "SkyWars service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "skywars_kits" => {
                let opened = services
                    .get::<Arc<dyn SkywarsApi>>()
                    .is_some_and(|api| api.open_kit_selector(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "空岛职业系统当前暂不可用，请稍后再试。",
                            "SkyWars Kits service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "skywars_perks" => {
                let opened = services
                    .get::<Arc<dyn SkywarsApi>>()
                    .is_some_and(|api| api.open_perk_manager(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "空岛天赋系统当前暂不可用，请稍后再试。",
                            "SkyWars Perks service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            _ if skywars_mode_for_action(action).is_some() => {
                let mode_key = skywars_mode_for_action(action).unwrap();
                let Some(sw_api) = services.get::<Arc<dyn SkywarsApi>>() else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "空岛战争服务当前暂不可用，请稍后再试。",
                            "SkyWars service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return;
                };
                let _ = sw_api.join_mode(server, services, uuid, mode_key);
            }
            "duels_mode_selector" => {
                let opened = services
                    .get::<Arc<dyn DuelsApi>>()
                    .is_some_and(|api| api.open_mode_selector(server, uuid));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "决斗服务当前暂不可用，请稍后再试。",
                            "Duels service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            "duels_kit_editor" => {
                let opened = services
                    .get::<Arc<dyn DuelsApi>>()
                    .is_some_and(|api| api.open_kit_editor(server, uuid, None));
                if !opened {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "决斗装备布局编辑器当前暂不可用，请稍后再试。",
                            "Duels Kit Editor is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                }
            }
            _ if duels_mode_for_action(action).is_some() => {
                let mode_key = duels_mode_for_action(action).unwrap();
                let Some(duels_api) = services.get::<Arc<dyn DuelsApi>>() else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "决斗服务当前暂不可用，请稍后再试。",
                            "Duels service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return;
                };
                let _ = duels_api.enqueue_mode_default(server, services, uuid, mode_key);
            }
            "stats" => {
                self.send_stats_and_leaderboard(server, services, uuid);
            }
            _ if mode_for_join_action(action).is_some()
                || action == "quick_join"
                || action == "quick_buy" =>
            {
                let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "起床战争服务当前暂不可用，请稍后再试。",
                            "BedWars service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return;
                };

                let result =
                    if let Some((mode, label)) = mode_for_join_action_localized(action, lang) {
                        bw_api.join_mode(uuid, mode).map(|arena| {
                            if lang.is_en() {
                                format!("Joined {label} arena: {arena}!")
                            } else {
                                format!("已加入{label}房间：{arena}！")
                            }
                        })
                    } else if action == "quick_join" {
                        bw_api.quick_join(uuid).map(|arena| {
                            if lang.is_en() {
                                format!("Quick-joined BedWars arena: {arena}!")
                            } else {
                                format!("已快速加入对局：{arena}！")
                            }
                        })
                    } else {
                        bw_api.open_quick_buy_editor(uuid).map(|()| {
                            lang.tr("已打开快捷购买配置界面。", "Opened Quick Buy editor.")
                                .to_string()
                        })
                    };

                match result {
                    Ok(msg) => {
                        let _ = server.send_message(
                            uuid,
                            ChatComponent::text(msg).color(ChatColor::Green),
                        );
                    }
                    Err(err) => {
                        let _ = server.send_message(
                            uuid,
                            ChatComponent::text(if lang.is_en() {
                                format!("Action failed: {err}")
                            } else {
                                format!("操作失败：{err}")
                            })
                            .color(ChatColor::Red),
                        );
                    }
                }
            }
            other => {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::text(if lang.is_en() {
                        format!("Unknown lobby NPC action: {other}")
                    } else {
                        format!("未知的大厅 NPC 动作：{other}")
                    })
                    .color(ChatColor::Red),
                );
            }
        }
    }

    /// Formats and sends the player's BedWars lifetime stats and the Top 5 Wins leaderboard.
    pub fn send_stats_and_leaderboard(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let lang = server.language();
        let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
            let _ = server.send_message(
                uuid,
                ChatComponent::text(lang.tr(
                    "起床战争战绩服务当前暂不可用。",
                    "BedWars stats service is currently unavailable.",
                ))
                .color(ChatColor::Red),
            );
            return;
        };

        let stats = bw_api
            .get_stats(uuid)
            .unwrap_or_else(|| BedwarsPlayerStats::new(uuid, lang.tr("玩家", "Player")));
        let top = bw_api.top_leaderboard(LeaderboardMetric::Wins, 5);
        let prestige = stats.localized_prestige(lang);

        let stats_msg = if lang.is_en() {
            format!(
                "§e§l=== Your BedWars Stats ===\n\
                 §7Level: §b{}★ [{}] §8| §7Coins: §6{}\n\
                 §7Wins: §a{} §8| §7Losses: §c{} §8| §7WLR: §e{:.2}\n\
                 §7Kills: §f{} §8| §7Final Kills: §b{} §8| §7FKDR: §e{:.2}\n\
                 §7Beds Broken: §e{} §8| §7Winstreak: §d{} §7(Best: {})",
                stats.level,
                prestige,
                stats.coins,
                stats.wins,
                stats.losses,
                stats.wlr(),
                stats.kills,
                stats.final_kills,
                stats.fkdr(),
                stats.beds_broken,
                stats.winstreak,
                stats.best_winstreak
            )
        } else {
            format!(
                "§e§l=== 你的起床战争战绩 ===\n\
                 §7等级: §b{}★ [{}] §8| §7硬币: §6{}\n\
                 §7胜场: §a{} §8| §7败场: §c{} §8| §7胜率(WLR): §e{:.2}\n\
                 §7击杀: §f{} §8| §7最终击杀: §b{} §8| §7FKDR: §e{:.2}\n\
                 §7拆床数: §e{} §8| §7连胜: §d{} §7(最高: {})",
                stats.level,
                prestige,
                stats.coins,
                stats.wins,
                stats.losses,
                stats.wlr(),
                stats.kills,
                stats.final_kills,
                stats.fkdr(),
                stats.beds_broken,
                stats.winstreak,
                stats.best_winstreak
            )
        };
        let _ = server.send_message(uuid, ChatComponent::from_legacy_str(&stats_msg));

        let mut lb_lines = vec![lang
            .tr(
                "§6§l=== 胜场排行榜 Top 5 ===",
                "§6§l=== Top 5 Wins Leaderboard ===",
            )
            .to_string()];
        if top.is_empty() {
            lb_lines.push(
                lang.tr("§7暂无排行榜战绩记录。", "§7No leaderboard records yet.")
                    .to_string(),
            );
        } else {
            for entry in top {
                if lang.is_en() {
                    lb_lines.push(format!(
                        "§e#{} §b[{}★] §f{} §7- §a{} Wins",
                        entry.rank, entry.level, entry.username, entry.value
                    ));
                } else {
                    lb_lines.push(format!(
                        "§e#{} §b[{}★] §f{} §7- §a{} 胜",
                        entry.rank, entry.level, entry.username, entry.value
                    ));
                }
            }
        }
        let _ = server.send_message(uuid, ChatComponent::from_legacy_str(&lb_lines.join("\n")));
    }

    /// Maps an NPC `EntityId` or `npc_id` string to its configured action.
    pub fn resolve_npc_action(&self, entity_id: EntityId, npc_id: Option<&str>) -> Option<String> {
        self.resolve_npc_action_and_location(entity_id, npc_id)
            .map(|(action, _)| action)
    }

    /// Maps an NPC `EntityId` or `npc_id` string to its `(id, action, location)` across all worlds.
    pub fn resolve_npc_click_target(
        &self,
        entity_id: EntityId,
        npc_id: Option<&str>,
    ) -> Option<(String, String, Location)> {
        let npcs = self.npcs.read();
        npcs.iter()
            .find(|n| n.entity_id == entity_id || npc_id.is_some_and(|id| id == n.id))
            .map(|n| (n.id.clone(), n.action.clone(), n.location))
    }

    /// Maps an NPC `EntityId` or `npc_id` string inside `world` to its `(id, action, location)`.
    pub fn resolve_npc_click_target_in_world(
        &self,
        world: &str,
        entity_id: EntityId,
        npc_id: Option<&str>,
    ) -> Option<(String, String, Location)> {
        let npcs = self.npcs.read();
        npcs.iter()
            .find(|n| {
                n.world == world && (n.entity_id == entity_id || npc_id.is_some_and(|id| id == n.id))
            })
            .map(|n| (n.id.clone(), n.action.clone(), n.location))
    }

    /// Maps an NPC `EntityId` or `npc_id` string to its `(action, location)`.
    pub fn resolve_npc_action_and_location(
        &self,
        entity_id: EntityId,
        npc_id: Option<&str>,
    ) -> Option<(String, Location)> {
        self.resolve_npc_click_target(entity_id, npc_id)
            .map(|(_, action, loc)| (action, loc))
    }

    /// Enforces [`NPC_CLICK_COOLDOWN`] per `(uuid, npc_key)`. Returns `true` when the click is
    /// allowed and records the timestamp, or `false` when suppressed as rapid duplicate spam.
    pub fn try_acquire_npc_click_cooldown(&self, uuid: Uuid, npc_key: &str) -> bool {
        let now = Instant::now();
        let mut cooldowns = self.npc_click_cooldowns.write();
        let key = (uuid, npc_key.to_string());
        if let Some(last) = cooldowns.get(&key) {
            if now.duration_since(*last) < NPC_CLICK_COOLDOWN {
                return false;
            }
        }
        cooldowns.insert(key, now);
        true
    }

    /// Removes all NPC click cooldown entries belonging to `uuid`.
    pub fn clear_npc_click_cooldowns(&self, uuid: Uuid) {
        self.npc_click_cooldowns
            .write()
            .retain(|(player_uuid, _), _| *player_uuid != uuid);
    }

    /// Returns `true` when `player_loc` is within [`LOBBY_NPC_MAX_REACH`] (`<= 6.5` blocks) of
    /// `npc_loc`.
    pub fn is_within_npc_reach(player_loc: Location, npc_loc: Location) -> bool {
        let dist_sq = player_loc.distance_squared(&npc_loc);
        dist_sq.is_finite() && dist_sq <= LOBBY_NPC_MAX_REACH_SQ
    }
}

fn selector_mode_counts(bw_api: Option<&dyn BedwarsApi>) -> [usize; 7] {
    [
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Custom("rush".to_string()))),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Solo)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Doubles)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Trios)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Quads)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Custom("4v4".to_string()))),
        bw_api.map_or(0, |a| a.total_playing()),
    ]
}

/// Builds the 27-slot Lobby Switcher Chest GUI (`window_id = 41`) items across all 4 lobby tiers
/// (row 1: slots `10` Main Hub, `12` BedWars, `14` Duels, `16` SkyWars; row 2: utility icons).
#[allow(clippy::too_many_arguments)]
fn build_lobby_switcher_items(
    online_total: usize,
    bw_playing: usize,
    duels_playing: usize,
    duels_queued: usize,
    sw_playing: usize,
    sw_waiting: usize,
    current_kind: Option<LobbyKind>,
    lang: ServerLanguage,
) -> Vec<(usize, ItemStack)> {
    if lang.is_en() {
        return vec![
            (
                10,
                ItemStack::new(ITEM_NETHER_STAR, 1, 0)
                    .with_display(
                        "§6§lMain Lobby",
                        [
                            "§7Return to the server Main Hub".to_string(),
                            format!("§7Server Online: §a{online_total}"),
                            String::new(),
                            if current_kind == Some(LobbyKind::Main) {
                                "§a✔ You are currently here".to_string()
                            } else {
                                "§e▸ Click to enter Main Lobby!".to_string()
                            },
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                12,
                ItemStack::new(ITEM_BED, 1, 14)
                    .with_display(
                        "§e§lBedWars Lobby",
                        [
                            "§7Solo • Doubles • Quads • Rush Mode".to_string(),
                            format!("§7Currently Playing: §a{bw_playing}"),
                            String::new(),
                            if current_kind == Some(LobbyKind::BedWars) {
                                "§a✔ You are currently here".to_string()
                            } else {
                                "§e▸ Click to enter BedWars Lobby!".to_string()
                            },
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                14,
                ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                    .with_display(
                        "§c§lDuels Lobby",
                        [
                            "§77 Classic 1v1 / 2v2 PvP Modes".to_string(),
                            format!("§7Playing: §a{duels_playing} §7| Queued: §e{duels_queued}"),
                            String::new(),
                            if current_kind == Some(LobbyKind::Duels) {
                                "§a✔ You are currently here".to_string()
                            } else {
                                "§e▸ Click to enter Duels Lobby!".to_string()
                            },
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                16,
                ItemStack::new(ITEM_FEATHER, 1, 0)
                    .with_display(
                        "§b§lSkyWars Lobby",
                        [
                            "§7Normal Solo • Insane Solo • Kits & Perks".to_string(),
                            format!("§7Playing: §a{sw_playing} §7| Waiting: §e{sw_waiting}"),
                            String::new(),
                            if current_kind == Some(LobbyKind::SkyWars) {
                                "§a✔ You are currently here".to_string()
                            } else {
                                "§e▸ Click to enter SkyWars Lobby!".to_string()
                            },
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                21,
                ItemStack::new(ITEM_BOOK, 1, 0)
                    .with_display(
                        "§a§lFriends",
                        [
                            "§7View online friends and requests",
                            "",
                            "§e▸ Click to open Friends!",
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                22,
                ItemStack::new(ITEM_PAPER, 1, 0)
                    .with_display(
                        "§b§lParty",
                        [
                            "§7Manage your party members & warps",
                            "",
                            "§e▸ Click to open Party!",
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                23,
                ItemStack::new(ITEM_CLOCK, 1, 0)
                    .with_display(
                        "§d§lMatch Replays",
                        [
                            "§7Browse & watch recent match replays",
                            "",
                            "§e▸ Click to open Replays!",
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
        ];
    }

    vec![
        (
            10,
            ItemStack::new(ITEM_NETHER_STAR, 1, 0)
                .with_display(
                    "§6§l主大厅",
                    [
                        "§7返回服务器主大厅中心".to_string(),
                        format!("§7当前在线：§a{online_total} 人"),
                        String::new(),
                        if current_kind == Some(LobbyKind::Main) {
                            "§a✔ 你当前位于此大厅".to_string()
                        } else {
                            "§e▸ 点击传送至主大厅！".to_string()
                        },
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            12,
            ItemStack::new(ITEM_BED, 1, 14)
                .with_display(
                    "§e§l起床战争大厅",
                    [
                        "§7单人 • 双人 • 四人 • 极速起床".to_string(),
                        format!("§7正在游玩：§a{bw_playing} 人"),
                        String::new(),
                        if current_kind == Some(LobbyKind::BedWars) {
                            "§a✔ 你当前位于此大厅".to_string()
                        } else {
                            "§e▸ 点击进入起床战争大厅！".to_string()
                        },
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            14,
            ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                .with_display(
                    "§c§l决斗竞技大厅",
                    [
                        "§77 大经典 1v1 / 2v2 PvP 玩法".to_string(),
                        format!("§7对战中：§a{duels_playing} 人 §7| 排队中：§e{duels_queued} 人"),
                        String::new(),
                        if current_kind == Some(LobbyKind::Duels) {
                            "§a✔ 你当前位于此大厅".to_string()
                        } else {
                            "§e▸ 点击进入决斗竞技大厅！".to_string()
                        },
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            16,
            ItemStack::new(ITEM_FEATHER, 1, 0)
                .with_display(
                    "§b§l空岛战争大厅",
                    [
                        "§7普通单人 • 疯狂单人 • 职业与天赋".to_string(),
                        format!("§7游玩中：§a{sw_playing} 人 §7| 等待中：§e{sw_waiting} 人"),
                        String::new(),
                        if current_kind == Some(LobbyKind::SkyWars) {
                            "§a✔ 你当前位于此大厅".to_string()
                        } else {
                            "§e▸ 点击进入空岛战争大厅！".to_string()
                        },
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            21,
            ItemStack::new(ITEM_BOOK, 1, 0)
                .with_display(
                    "§a§l好友列表",
                    [
                        "§7查看在线好友与好友请求",
                        "",
                        "§e▸ 点击打开好友界面！",
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            22,
            ItemStack::new(ITEM_PAPER, 1, 0)
                .with_display(
                    "§b§l组队管理",
                    [
                        "§7管理队伍成员与一键传送",
                        "",
                        "§e▸ 点击打开组队界面！",
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            23,
            ItemStack::new(ITEM_CLOCK, 1, 0)
                .with_display(
                    "§d§l对局录像回放",
                    [
                        "§7浏览并回放近期起床、决斗与空岛对局",
                        "",
                        "§e▸ 点击打开录像列表！",
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
    ]
}

/// Builds the 27-slot BedWars Game Selector GUI items from pre-queried per-mode online counts.
fn build_game_selector_items_from_counts(
    counts: [usize; 7],
    lang: ServerLanguage,
) -> Vec<(usize, ItemStack)> {
    let [rush_online, solo_online, doubles_online, trios_online, quads_online, four_v_four_online, total_playing] =
        counts;

    if lang.is_en() {
        return vec![
            (
                4,
                ItemStack::new(ITEM_FEATHER, 1, 0)
                    .with_display(
                        "§b§lBedWars • Rush Mode",
                        [
                            "§7Auto Bed-Wrap • Max Forge • Fast Bridge".to_string(),
                            format!("§7Currently Playing: §a{rush_online}"),
                            String::new(),
                            "§eClick to join Rush Mode!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                10,
                ItemStack::new(ITEM_BED, 1, 14)
                    .with_display(
                        "§c§lBedWars • Solo",
                        [
                            "§78 Teams • 1 Player Each".to_string(),
                            format!("§7Currently Playing: §a{solo_online}"),
                            String::new(),
                            "§eClick to join Solo!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                12,
                ItemStack::new(ITEM_BED, 1, 3)
                    .with_display(
                        "§b§lBedWars • Doubles",
                        [
                            "§78 Teams • 2 Players Each".to_string(),
                            format!("§7Currently Playing: §a{doubles_online}"),
                            String::new(),
                            "§eClick to join Doubles!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                14,
                ItemStack::new(ITEM_BED, 1, 4)
                    .with_display(
                        "§e§lBedWars • 4v4v4v4",
                        [
                            "§74 Teams • 4 Players Each".to_string(),
                            format!("§7Currently Playing: §a{quads_online}"),
                            String::new(),
                            "§eClick to join 4v4v4v4!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                16,
                ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
                    .with_display(
                        "§6§lQuick Join",
                        [
                            "§7Automatically join the fastest-starting arena".to_string(),
                            format!("§7Total Playing: §a{total_playing}"),
                            String::new(),
                            "§eClick to Quick Join!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                20,
                ItemStack::new(ITEM_BED, 1, 5)
                    .with_display(
                        "§a§lBedWars • 3v3v3v3",
                        [
                            "§74 Teams • 3 Players Each".to_string(),
                            format!("§7Currently Playing: §a{trios_online}"),
                            String::new(),
                            "§eClick to join 3v3v3v3!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                22,
                ItemStack::new(ITEM_EMERALD, 1, 0)
                    .with_display(
                        "§a§lStats & Leaderboard",
                        [
                            "§7View lifetime Wins, Kills, Beds & Top 5",
                            "",
                            "§eClick to view stats!",
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                24,
                ItemStack::new(ITEM_BED, 1, 10)
                    .with_display(
                        "§d§lBedWars • 4v4 Duel",
                        [
                            "§72 Teams • 4 Players Each".to_string(),
                            format!("§7Currently Playing: §a{four_v_four_online}"),
                            String::new(),
                            "§eClick to join 4v4!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
        ];
    }

    vec![
        (
            4,
            ItemStack::new(ITEM_FEATHER, 1, 0)
                .with_display(
                    "§b§l极速起床 §7(Rush)",
                    [
                        "§7自动三层包床 • 满级熔炉 • 极速搭桥".to_string(),
                        format!("§7当前在线：§a{rush_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入极速起床！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            10,
            ItemStack::new(ITEM_BED, 1, 14)
                .with_display(
                    "§c§l起床战争 · 单人模式",
                    [
                        "§78 支队伍 · 每队 1 人".to_string(),
                        format!("§7当前在线：§a{solo_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入单人模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            12,
            ItemStack::new(ITEM_BED, 1, 3)
                .with_display(
                    "§b§l起床战争 · 双人模式",
                    [
                        "§78 支队伍 · 每队 2 人".to_string(),
                        format!("§7当前在线：§a{doubles_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入双人模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            14,
            ItemStack::new(ITEM_BED, 1, 4)
                .with_display(
                    "§e§l起床战争 · 4v4v4v4",
                    [
                        "§74 支队伍 · 每队 4 人".to_string(),
                        format!("§7当前在线：§a{quads_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入 4v4v4v4 模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            16,
            ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
                .with_display(
                    "§6§l快速加入对局",
                    [
                        "§7自动为你选择最快开局的房间".to_string(),
                        format!("§7当前游戏人数：§a{total_playing} 人"),
                        String::new(),
                        "§e点击快速加入！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            20,
            ItemStack::new(ITEM_BED, 1, 5)
                .with_display(
                    "§a§l起床战争 · 3v3v3v3",
                    [
                        "§74 支队伍 · 每队 3 人".to_string(),
                        format!("§7当前在线：§a{trios_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入 3v3v3v3 模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            22,
            ItemStack::new(ITEM_EMERALD, 1, 0)
                .with_display(
                    "§a§l个人战绩与排行榜",
                    [
                        "§7查看生涯胜场、击杀、拆床数据与 Top 5 排行",
                        "",
                        "§e点击查看战绩！",
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            24,
            ItemStack::new(ITEM_BED, 1, 10)
                .with_display(
                    "§d§l起床战争 · 4v4 对决",
                    [
                        "§72 支队伍 · 每队 4 人".to_string(),
                        format!("§7当前在线：§a{four_v_four_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入 4v4 对决模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
    ]
}

/// Maps a Duels Lobby NPC action to its canonical `DuelsApi` `mode_key`.
pub fn duels_mode_for_action(action: &str) -> Option<&'static str> {
    match action {
        "duels_classic" => Some("classic"),
        "duels_nodebuff" => Some("nodebuff"),
        "duels_builduhc" => Some("builduhc"),
        "duels_boxing" => Some("boxing"),
        "duels_bow" => Some("bow"),
        "duels_op" => Some("op"),
        "duels_combo" => Some("combo"),
        _ => None,
    }
}

/// Maps a SkyWars Lobby NPC action to its canonical `SkywarsApi` `mode_key`.
pub fn skywars_mode_for_action(action: &str) -> Option<&'static str> {
    match action {
        "skywars_normal" => Some("normal"),
        "skywars_insane" => Some("insane"),
        _ => None,
    }
}

/// Maps a lobby mode-join action to `(BedwarsMode, Chinese success label)`.
pub fn mode_for_join_action(action: &str) -> Option<(BedwarsMode, &'static str)> {
    mode_for_join_action_localized(action, ServerLanguage::Zh)
}

/// Maps a lobby mode-join action to `(BedwarsMode, localized success label)`.
pub fn mode_for_join_action_localized(
    action: &str,
    lang: ServerLanguage,
) -> Option<(BedwarsMode, &'static str)> {
    match (action, lang) {
        ("join_solo", ServerLanguage::Zh) => Some((BedwarsMode::Solo, "起床战争单人")),
        ("join_doubles", ServerLanguage::Zh) => Some((BedwarsMode::Doubles, "起床战争双人")),
        ("join_trios", ServerLanguage::Zh) => Some((BedwarsMode::Trios, "起床战争 3v3v3v3")),
        ("join_quads", ServerLanguage::Zh) => Some((BedwarsMode::Quads, "起床战争 4v4v4v4")),
        ("join_4v4", ServerLanguage::Zh) => {
            Some((BedwarsMode::Custom("4v4".to_string()), "起床战争 4v4 对决"))
        }
        ("join_rush", ServerLanguage::Zh) => {
            Some((BedwarsMode::Custom("rush".to_string()), "极速起床"))
        }
        ("join_solo", ServerLanguage::En) => Some((BedwarsMode::Solo, "BedWars Solo")),
        ("join_doubles", ServerLanguage::En) => Some((BedwarsMode::Doubles, "BedWars Doubles")),
        ("join_trios", ServerLanguage::En) => Some((BedwarsMode::Trios, "BedWars 3v3v3v3")),
        ("join_quads", ServerLanguage::En) => Some((BedwarsMode::Quads, "BedWars 4v4v4v4")),
        ("join_4v4", ServerLanguage::En) => {
            Some((BedwarsMode::Custom("4v4".to_string()), "BedWars 4v4"))
        }
        ("join_rush", ServerLanguage::En) => {
            Some((BedwarsMode::Custom("rush".to_string()), "BedWars Rush"))
        }
        _ => None,
    }
}

/// Maps a slot index inside the 27-slot BedWars Game Selector Chest GUI (`window_id = 40`) to an action.
pub fn selector_action_for_slot(slot: i16) -> Option<&'static str> {
    match slot {
        4 => Some("join_rush"),
        10 => Some("join_solo"),
        12 => Some("join_doubles"),
        14 => Some("join_quads"),
        16 => Some("quick_join"),
        20 => Some("join_trios"),
        22 => Some("stats"),
        24 => Some("join_4v4"),
        _ => None,
    }
}

/// Maps a slot index inside the 27-slot Lobby Switcher Chest GUI (`window_id = 41`) to an action.
pub fn lobby_switcher_action_for_slot(slot: i16) -> Option<&'static str> {
    match slot {
        10 => Some("goto_main"),
        12 => Some("goto_bedwars"),
        14 => Some("goto_duels"),
        16 => Some("lobby_skywars"),
        21 => Some("open_friends"),
        22 => Some("open_party"),
        23 => Some("open_replays"),
        _ => None,
    }
}

fn render_npc_hologram_lines(
    base: &[String],
    action: &str,
    bw_api: Option<&dyn BedwarsApi>,
    duels_api: Option<&dyn DuelsApi>,
    skywars_api: Option<&dyn SkywarsApi>,
    lang: ServerLanguage,
) -> Vec<String> {
    let mut lines = base.to_vec();
    if let Some((mode, _)) = mode_for_join_action(action) {
        let n = bw_api.map_or(0, |a| a.online_in_mode(mode));
        lines.push(if lang.is_en() {
            format!("§a{n} Playing")
        } else {
            format!("§a{n} 人正在游玩")
        });
    } else if action == "quick_join" || action == "goto_bedwars" || action == "lobby_bedwars" {
        let n = bw_api.map_or(0, |a| a.total_playing());
        lines.push(if lang.is_en() {
            format!("§a{n} Playing")
        } else {
            format!("§a{n} 人正在游玩")
        });
    } else if action == "goto_duels" || action == "lobby_duels" {
        let (playing, queued) = duels_api.map_or((0, 0), |a| a.live_counts());
        lines.push(if lang.is_en() {
            format!("§a{playing} Playing §7| §e{queued} Queued")
        } else {
            format!("§a{playing} 人对战中 §7| §e{queued} 人排队中")
        });
    } else if let Some(mode_key) = duels_mode_for_action(action) {
        let (playing, queued) = duels_api.map_or((0, 0), |a| a.mode_live_counts(mode_key));
        lines.push(if lang.is_en() {
            format!("§a{playing} Playing §7| §e{queued} Queued")
        } else {
            format!("§a{playing} 人对战中 §7| §e{queued} 人排队中")
        });
    } else if action == "goto_skywars" || action == "lobby_skywars" {
        let (playing, waiting) = skywars_api.map_or((0, 0), |a| a.live_counts());
        lines.push(if lang.is_en() {
            format!("§a{playing} Playing §7| §e{waiting} Waiting")
        } else {
            format!("§a{playing} 人游玩中 §7| §e{waiting} 人等待中")
        });
    } else if let Some(mode_key) = skywars_mode_for_action(action) {
        let n = skywars_api.map_or(0, |a| a.mode_live_counts(mode_key));
        lines.push(if lang.is_en() {
            format!("§a{n} Playing")
        } else {
            format!("§a{n} 人正在游玩")
        });
    }
    lines
}

fn look_angles(from: Location, to: Location) -> (f32, f32) {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dz = to.z - from.z;
    let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
    let yaw = ((-dx).atan2(dz).to_degrees()) as f32;
    let pitch = (-(dy.atan2(horiz)).to_degrees()) as f32;
    (yaw, pitch)
}

fn angle_to_byte(deg: f32) -> i8 {
    (deg.rem_euclid(360.0) * (256.0 / 360.0)).floor() as u8 as i8
}
