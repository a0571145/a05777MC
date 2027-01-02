//! Comprehensive unit & `MockServerHandle` integration tests for `a05777mc-social`.

use crate::*;
use a05777mc_bedwars_api::extensions::{
    CosmeticHook, CustomTrapHandler, PartyHook, PlaceholderProvider, ScoreboardProvider,
    ShopCategoryProvider, ShopItemDef, SpecialItemHandler, StatsStorageBackend, TeamUpgradeHandler,
};
use a05777mc_bedwars_api::models::{ArenaConfig, ArenaId, BedwarsMode, TeamColor};
use a05777mc_bedwars_api::stats::{
    ArenaSnapshot, BedwarsPlayerStats, LeaderboardEntry, LeaderboardMetric,
};
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    AuthApi, BanSnapshot, BungeeApi, CommandContext, CommandDispatchResult, CommandHandler,
    CommandRegistry, CommandSender, CommandSpec, DefaultPermissionManager, DuelsApi, EventBus,
    InventoryClickEvent, InventoryCloseEvent, LobbyApi, LobbyKind, ModerationApi, MuteSnapshot,
    PermissionProvider, PlayerChatEvent, PlayerJoinEvent, PlayerQuitEvent, PlayerSnapshot,
    PlayerWorldChangeEvent, Plugin, PluginContext, ReplayApi, ReplayMatchKind,
    ReplayParticipantSeed, ServerHandle, ServiceRegistry, SkywarsApi, SocialApi, TaskScheduler,
};
use a05777mc_types::{BlockPos, BlockState, EntityId, Location, ServerLanguage};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

// =============================================================================
// Mock Service Implementations
// =============================================================================

#[derive(Default)]
struct MockAuthApi {
    locked: Mutex<HashSet<Uuid>>,
}

impl AuthApi for MockAuthApi {
    fn is_authenticated(&self, uuid: Uuid) -> bool {
        !self.locked.lock().contains(&uuid)
    }

    fn is_locked(&self, uuid: Uuid) -> bool {
        self.locked.lock().contains(&uuid)
    }

    fn is_registered(&self, _username: &str) -> bool {
        true
    }
}

#[derive(Default)]
struct MockModerationApi {
    mutes: Mutex<HashMap<Uuid, MuteSnapshot>>,
}

impl ModerationApi for MockModerationApi {
    fn active_mute(&self, uuid: Uuid) -> Option<MuteSnapshot> {
        self.mutes.lock().get(&uuid).cloned()
    }

    fn active_tempban(&self, _uuid: Option<Uuid>, _username: Option<&str>) -> Option<BanSnapshot> {
        None
    }

    fn remove_tempban_by_target(&self, _target: &str) -> bool {
        false
    }

    fn open_reports_count(&self) -> usize {
        0
    }
}

#[derive(Default)]
struct MockLobbyApi {
    sent: Mutex<Vec<(Uuid, LobbyKind)>>,
}

impl LobbyApi for MockLobbyApi {
    fn main_lobby_world(&self) -> String {
        "lobby".to_string()
    }

    fn bedwars_lobby_world(&self) -> Option<String> {
        Some("bedwars_lobby".to_string())
    }

    fn duels_lobby_world(&self) -> Option<String> {
        Some("duels_lobby".to_string())
    }

    fn skywars_lobby_world(&self) -> Option<String> {
        Some("skywars_lobby".to_string())
    }

    fn is_lobby_world(&self, world: &str) -> bool {
        self.lobby_kind_of(world).is_some()
    }

    fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
        match world {
            "lobby" => Some(LobbyKind::Main),
            "bedwars_lobby" => Some(LobbyKind::BedWars),
            "duels_lobby" => Some(LobbyKind::Duels),
            "skywars_lobby" => Some(LobbyKind::SkyWars),
            _ => None,
        }
    }

    fn send_to_lobby(&self, server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
        self.sent.lock().push((uuid, kind));
        let world = match kind {
            LobbyKind::Main => "lobby",
            LobbyKind::BedWars => "bedwars_lobby",
            LobbyKind::Duels => "duels_lobby",
            LobbyKind::SkyWars => "skywars_lobby",
        };
        server.transfer_player_world(uuid, world, Location::default())
    }
}

#[derive(Default)]
struct MockSkywarsApi {
    busy: Mutex<HashSet<Uuid>>,
}

impl SkywarsApi for MockSkywarsApi {
    fn is_in_skywars(&self, uuid: Uuid) -> bool {
        self.busy.lock().contains(&uuid)
    }

    fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
        self.busy.lock().contains(&uuid)
    }

    fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        self.is_in_skywars(uuid)
            .then(|| "skywars_arena_1".to_string())
    }

    fn live_counts(&self) -> (usize, usize) {
        (self.busy.lock().len(), 0)
    }

    fn mode_live_counts(&self, _mode_key: &str) -> usize {
        self.busy.lock().len()
    }

    fn join_mode(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _uuid: Uuid,
        _mode_key: &str,
    ) -> bool {
        false
    }

    fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn open_kit_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn open_perk_manager(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn player_wins_and_kills(&self, _uuid: Uuid) -> (u32, u32) {
        (0, 0)
    }
}

type PartyDuelCall = (Uuid, Vec<Uuid>, Vec<Uuid>, String);

#[derive(Default)]
struct MockDuelsApi {
    busy: Mutex<HashSet<Uuid>>,
    party_duel_calls: Mutex<Vec<PartyDuelCall>>,
    fail_with: Mutex<Option<String>>,
}

impl DuelsApi for MockDuelsApi {
    fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
        self.busy.lock().contains(&uuid)
    }

    fn is_in_active_duel(&self, uuid: Uuid) -> bool {
        self.busy.lock().contains(&uuid)
    }

    fn player_match_world(&self, uuid: Uuid) -> Option<String> {
        self.busy
            .lock()
            .contains(&uuid)
            .then(|| "duels_arena_1".to_string())
    }

    fn live_counts(&self) -> (usize, usize) {
        (0, 0)
    }

    fn mode_live_counts(&self, _mode_key: &str) -> (usize, usize) {
        (0, 0)
    }

    fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
        false
    }

    fn open_kit_editor(
        &self,
        _server: &dyn ServerHandle,
        _uuid: Uuid,
        _mode_key: Option<&str>,
    ) -> bool {
        false
    }

    fn enqueue_mode_default(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        _uuid: Uuid,
        _mode_key: &str,
    ) -> bool {
        false
    }

    fn start_party_duel(
        &self,
        _server: &dyn ServerHandle,
        _services: &ServiceRegistry,
        leader: Uuid,
        team_a: Vec<Uuid>,
        team_b: Vec<Uuid>,
        mode_key: &str,
    ) -> Result<(), String> {
        if let Some(err) = self.fail_with.lock().clone() {
            return Err(err);
        }
        self.party_duel_calls
            .lock()
            .push((leader, team_a, team_b, mode_key.to_string()));
        Ok(())
    }

    fn player_wins_and_streak(&self, _uuid: Uuid) -> (u32, u32) {
        (0, 0)
    }
}

#[derive(Default)]
struct MockReplayApi {
    watching: Mutex<HashSet<Uuid>>,
}

impl ReplayApi for MockReplayApi {
    fn start_recording(
        &self,
        _kind: ReplayMatchKind,
        _mode: &str,
        _arena_world: &str,
        _template_dir: &str,
        _map_name: &str,
        _participants: Vec<ReplayParticipantSeed>,
    ) -> Option<String> {
        None
    }

    fn record_block_change(
        &self,
        _arena_world: &str,
        _pos: BlockPos,
        _old_state: BlockState,
        _new_state: BlockState,
    ) {
    }

    fn record_custom_event(
        &self,
        _arena_world: &str,
        _kind: &str,
        _actor: Option<Uuid>,
        _target: Option<Uuid>,
        _detail: &str,
    ) {
    }

    fn finish_recording(&self, _arena_world: &str, _winner_summary: &str) -> Option<String> {
        None
    }

    fn abort_recording(&self, _arena_world: &str) {}

    fn lock_replay(&self, _replay_id: &str, _reason: &str) -> bool {
        false
    }

    fn active_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
        None
    }

    fn latest_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
        None
    }

    fn is_watching_replay(&self, uuid: Uuid) -> bool {
        self.watching.lock().contains(&uuid)
    }
}

#[derive(Default)]
struct MockBedwarsApi {
    arenas: Mutex<HashMap<Uuid, ArenaId>>,
    party_hook: Mutex<Option<Arc<dyn PartyHook>>>,
}

impl BedwarsApi for MockBedwarsApi {
    fn join_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn join_mode(&self, _player_uuid: Uuid, _mode: BedwarsMode) -> anyhow::Result<ArenaId> {
        Ok("bw_1".to_string())
    }
    fn quick_join(&self, _player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        Ok("bw_1".to_string())
    }
    fn leave_arena(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn rejoin_arena(&self, _player_uuid: Uuid) -> anyhow::Result<ArenaId> {
        Ok("bw_1".to_string())
    }
    fn spectate_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn force_start(&self, _arena_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn force_stop(&self, _arena_id: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn arenas(&self) -> Vec<ArenaSnapshot> {
        Vec::new()
    }
    fn get_arena(&self, _arena_id: &str) -> Option<ArenaSnapshot> {
        None
    }
    fn online_in_mode(&self, _mode: BedwarsMode) -> usize {
        0
    }
    fn total_playing(&self) -> usize {
        0
    }
    fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId> {
        self.arenas.lock().get(&player_uuid).cloned()
    }
    fn player_team(&self, _player_uuid: Uuid) -> Option<TeamColor> {
        None
    }
    fn get_stats(&self, _player_uuid: Uuid) -> Option<BedwarsPlayerStats> {
        None
    }
    fn top_leaderboard(
        &self,
        _metric: LeaderboardMetric,
        _limit: usize,
    ) -> Vec<LeaderboardEntry> {
        Vec::new()
    }
    fn open_item_shop(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn open_upgrades_shop(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn open_quick_buy_editor(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
        Ok(())
    }
    fn register_shop_item(&self, _item: ShopItemDef) {}
    fn register_shop_category(&self, _provider: Arc<dyn ShopCategoryProvider>) {}
    fn register_team_upgrade(&self, _handler: Arc<dyn TeamUpgradeHandler>) {}
    fn register_trap_handler(&self, _handler: Arc<dyn CustomTrapHandler>) {}
    fn register_special_item_handler(&self, _handler: Arc<dyn SpecialItemHandler>) {}
    fn register_cosmetic_hook(&self, _hook: Arc<dyn CosmeticHook>) {}
    fn register_scoreboard_provider(&self, _provider: Arc<dyn ScoreboardProvider>) {}
    fn register_placeholder_provider(&self, _provider: Arc<dyn PlaceholderProvider>) {}
    fn set_party_hook(&self, hook: Arc<dyn PartyHook>) {
        *self.party_hook.lock() = Some(hook);
    }
    fn set_stats_storage(&self, _backend: Arc<dyn StatsStorageBackend>) {}
    fn register_arena(&self, _config: ArenaConfig) -> anyhow::Result<()> {
        Ok(())
    }
    fn reload_arenas(&self) -> anyhow::Result<usize> {
        Ok(0)
    }
}

struct DummyCoreTellCommand;

impl CommandHandler for DummyCoreTellCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tell".to_string(),
            aliases: vec!["msg".to_string(), "w".to_string()],
            description: "core tell".to_string(),
            usage: "/tell <p> <m>".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        ctx.reply(a05777mc_types::ChatComponent::text("CORE_TELL_HIT"));
        Ok(())
    }
}

// =============================================================================
// Test Harness
// =============================================================================

struct Harness {
    _tmp: TempDir,
    data_path: PathBuf,
    plugin: SocialPlugin,
    server: Arc<MockServerHandle>,
    events: Arc<EventBus>,
    commands: Arc<CommandRegistry>,
    scheduler: Arc<TaskScheduler>,
    permissions: Arc<DefaultPermissionManager>,
    services: Arc<ServiceRegistry>,
    auth: Arc<MockAuthApi>,
    moderation: Arc<MockModerationApi>,
    lobby: Arc<MockLobbyApi>,
    duels: Arc<MockDuelsApi>,
    skywars: Arc<MockSkywarsApi>,
    replay: Arc<MockReplayApi>,
    bedwars: Arc<MockBedwarsApi>,
}

impl Harness {
    fn new(config: SocialConfig, lang: ServerLanguage) -> Self {
        Self::new_with_options(config, lang, true, false)
    }

    fn new_with_options(
        config: SocialConfig,
        lang: ServerLanguage,
        register_bedwars_before_enable: bool,
        register_core_tell: bool,
    ) -> Self {
        let tmp = TempDir::new().expect("tempdir");
        let data_path = tmp.path().join("social.json");
        let plugin = SocialPlugin::with_config(config, data_path.clone());

        let server = Arc::new(MockServerHandle::with_language(lang));
        for world in [
            "lobby",
            "bedwars_lobby",
            "duels_lobby",
            "skywars_lobby",
            "bw_arena_1",
        ] {
            let _ = server.load_world(world, tmp.path(), "flat");
        }
        let events = Arc::new(EventBus::new());
        server.attach_event_bus(Arc::clone(&events));
        let services = Arc::new(ServiceRegistry::new());
        let commands = Arc::new(CommandRegistry::with_services(Arc::clone(&services)));
        let scheduler = Arc::new(TaskScheduler::new());
        let permissions = Arc::new(DefaultPermissionManager::new());

        if register_core_tell {
            commands.register("a05777mc", Arc::new(DummyCoreTellCommand));
        }

        let auth = Arc::new(MockAuthApi::default());
        let moderation = Arc::new(MockModerationApi::default());
        let lobby = Arc::new(MockLobbyApi::default());
        let duels = Arc::new(MockDuelsApi::default());
        let skywars = Arc::new(MockSkywarsApi::default());
        let replay = Arc::new(MockReplayApi::default());
        let bedwars = Arc::new(MockBedwarsApi::default());

        services.register(Arc::clone(&auth) as Arc<dyn AuthApi>);
        services.register(Arc::clone(&moderation) as Arc<dyn ModerationApi>);
        services.register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);
        services.register(Arc::clone(&duels) as Arc<dyn DuelsApi>);
        services.register(Arc::clone(&skywars) as Arc<dyn SkywarsApi>);
        services.register(Arc::clone(&replay) as Arc<dyn ReplayApi>);
        if register_bedwars_before_enable {
            services.register(Arc::clone(&bedwars) as Arc<dyn BedwarsApi>);
        }

        let ctx = PluginContext {
            plugin_id: "a05777mc-social".to_string(),
            data_dir: tmp.path().to_path_buf(),
            server: Arc::clone(&server) as Arc<dyn ServerHandle>,
            events: Arc::clone(&events),
            commands: Arc::clone(&commands),
            scheduler: Arc::clone(&scheduler),
            permissions: Arc::clone(&permissions) as Arc<dyn PermissionProvider>,
            bungee: BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
            services: Arc::clone(&services),
        };
        plugin.on_enable(&ctx).expect("on_enable must succeed");

        Self {
            _tmp: tmp,
            data_path,
            plugin,
            server,
            events,
            commands,
            scheduler,
            permissions,
            services,
            auth,
            moderation,
            lobby,
            duels,
            skywars,
            replay,
            bedwars,
        }
    }

    fn ctx(&self) -> PluginContext {
        PluginContext {
            plugin_id: "a05777mc-social".to_string(),
            data_dir: self._tmp.path().to_path_buf(),
            server: Arc::clone(&self.server) as Arc<dyn ServerHandle>,
            events: Arc::clone(&self.events),
            commands: Arc::clone(&self.commands),
            scheduler: Arc::clone(&self.scheduler),
            permissions: Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>,
            bungee: BungeeApi::new(Arc::clone(&self.server) as Arc<dyn ServerHandle>),
            services: Arc::clone(&self.services),
        }
    }

    fn add_player(&self, id: i32, name: &str, world: &str) -> Uuid {
        let uuid = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
        let mut snap = PlayerSnapshot::new(EntityId(id), uuid, name, Location::default(), addr);
        snap.world = world.to_string();
        self.server.add_player(snap);
        uuid
    }

    fn dispatch(&self, uuid: Uuid, name: &str, line: &str) -> CommandDispatchResult {
        self.commands.dispatch_with_services(
            CommandSender::Player {
                uuid,
                name: name.to_string(),
            },
            line,
            Arc::clone(&self.server) as Arc<dyn ServerHandle>,
            Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>,
            BungeeApi::new(Arc::clone(&self.server) as Arc<dyn ServerHandle>),
            Arc::clone(&self.services),
        )
    }

    fn messages_for(&self, uuid: Uuid) -> Vec<String> {
        self.server
            .sent_messages()
            .into_iter()
            .filter(|(id, _)| *id == uuid)
            .map(|(_, c)| c.to_plain_text())
            .collect()
    }
}

// =============================================================================
// Tests
// =============================================================================

#[test]
fn config_files_parse_cleanly_and_sanitize_and_forbid_prohibited_terms() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");

    let zh_path = root.join(DEFAULT_CONFIG_PATH);
    let en_path = root.join(DEFAULT_CONFIG_EN_PATH);
    assert!(zh_path.is_file(), "config/social.toml must exist");
    assert!(en_path.is_file(), "config/social.en.toml must exist");

    let zh_raw = std::fs::read_to_string(&zh_path).unwrap();
    let en_raw = std::fs::read_to_string(&en_path).unwrap();
    for raw in [&zh_raw, &en_raw] {
        assert!(!raw.to_ascii_uppercase().contains("ELO"));
        assert!(!raw.contains("匹配机制"));
    }

    let zh_cfg = SocialConfig::load_or_default(&zh_path).expect("parse social.toml");
    let en_cfg = SocialConfig::load_or_default(&en_path).expect("parse social.en.toml");
    assert_eq!(zh_cfg, en_cfg);
    assert_eq!(zh_cfg.max_friends, 100);
    assert_eq!(zh_cfg.max_party_size, 8);
    assert_eq!(zh_cfg.default_party_duel_mode, "classic");

    let dirty = SocialConfig {
        max_friends: 0,
        friend_request_expiry_secs: 1,
        max_party_size: 1,
        party_offline_grace_secs: 0, // 0 must stay 0 (immediate leave)
        default_party_duel_mode: "  ".to_string(),
        ..SocialConfig::default()
    }
    .sanitized();
    assert_eq!(dirty.max_friends, 1);
    assert_eq!(dirty.friend_request_expiry_secs, 5);
    assert_eq!(dirty.max_party_size, 2);
    assert_eq!(dirty.party_offline_grace_secs, 0);
    assert_eq!(dirty.default_party_duel_mode, "classic");
}

#[test]
fn plugin_registers_social_api_and_bedwars_party_hook_immediately_and_deferred() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::Zh);
    let meta = h.plugin.metadata();
    assert_eq!(meta.id, "a05777mc-social");
    assert_eq!(meta.name, "Social");

    // SocialApi is registered
    let social_api = h
        .services
        .get::<Arc<dyn SocialApi>>()
        .expect("SocialApi must be registered on enable");

    // BedwarsApi PartyHook was automatically registered on enable
    let hook = h
        .bedwars
        .party_hook
        .lock()
        .clone()
        .expect("BedWars PartyHook must be registered automatically");

    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");
    assert_eq!(social_api.party_members_or_self(alice), vec![alice]);
    assert_eq!(hook.party_members(alice), None);
    assert_eq!(hook.party_leader(alice), None);

    assert_eq!(
        h.dispatch(alice, "Alice", "/p invite Bob"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.dispatch(bob, "Bob", "/p accept"),
        CommandDispatchResult::Executed
    );

    assert_eq!(social_api.party_leader(bob), Some(alice));
    assert_eq!(social_api.party_members_or_self(bob), vec![alice, bob]);
    assert_eq!(hook.party_leader(bob), Some(alice));
    assert_eq!(hook.party_members(bob), Some(vec![alice, bob]));

    // Disable cleans up SocialApi
    h.plugin.on_disable(&h.ctx()).expect("on_disable");
    assert!(h.services.get::<Arc<dyn SocialApi>>().is_none());

    // Deferred registration when BedWars loads AFTER Social
    let h2 = Harness::new_with_options(SocialConfig::default(), ServerLanguage::En, false, false);
    assert!(h2.bedwars.party_hook.lock().is_none());
    h2.services
        .register(Arc::clone(&h2.bedwars) as Arc<dyn BedwarsApi>);
    h2.plugin
        .runtime()
        .tick_at(h2.server.as_ref(), &h2.services, Instant::now());
    assert!(
        h2.bedwars.party_hook.lock().is_some(),
        "deferred tick must install BedWars PartyHook once BedwarsApi appears"
    );
}

#[test]
fn friends_full_lifecycle_limits_notifications_and_persistence() {
    let cfg = SocialConfig {
        max_friends: 2,
        friend_request_expiry_secs: 60,
        friends_list_page_size: 2,
        ..SocialConfig::default()
    };
    let h = Harness::new(cfg, ServerLanguage::Zh);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "bedwars_lobby");
    let carol = h.add_player(3, "Carol", "duels_lobby");
    let dave = h.add_player(4, "Dave", "lobby");

    // Self-add blocked
    h.dispatch(alice, "Alice", "/f add Alice");
    assert!(!h.plugin.runtime().are_friends(alice, alice));
    assert!(h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("不能添加自己")));

    // Add + Accept with omitted arg (handles latest!)
    h.dispatch(alice, "Alice", "/f add Bob");
    h.dispatch(bob, "Bob", "/f accept");
    assert!(h.plugin.runtime().are_friends(alice, bob));
    assert!(h.plugin.runtime().are_friends(bob, alice));

    // Duplicate add blocked
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/f add Bob");
    assert!(h.messages_for(alice).iter().any(|m| m.contains("已经是好友")));

    // Decline flow
    h.dispatch(carol, "Carol", "/f add Bob");
    h.dispatch(bob, "Bob", "/f decline");
    assert!(!h.plugin.runtime().are_friends(bob, carol));

    // Add Carol -> Alice now has 2 friends (at max_friends = 2)
    h.dispatch(alice, "Alice", "/f add Carol");
    h.dispatch(carol, "Carol", "/f accept Alice");
    assert!(h.plugin.runtime().are_friends(alice, carol));
    assert_eq!(h.plugin.runtime().friends_of(alice).len(), 2);

    // 3rd friend blocked by max_friends = 2
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/f add Dave");
    assert!(h.messages_for(alice).iter().any(|m| m.contains("上限")));
    assert!(!h.plugin.runtime().are_friends(alice, dave));

    // Online/Offline friend join/quit notifications
    h.server.clear_recorded();
    h.events.fire(&mut PlayerJoinEvent {
        uuid: bob,
        username: "Bob".to_string(),
        join_message: None,
    });
    assert!(h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("[好友]") && m.contains("Bob") && m.contains("上线了")));

    h.server.clear_recorded();
    h.server.remove_player(carol);
    h.events.fire(&mut PlayerQuitEvent {
        uuid: carol,
        username: "Carol".to_string(),
        quit_message: None,
    });
    assert!(h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("[好友]") && m.contains("Carol") && m.contains("下线了")));

    // /f list shows online friend (Bob in BedWars Lobby) and offline friend (Carol)
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/f list 1");
    let list_msgs = h.messages_for(alice).join("\n");
    assert!(list_msgs.contains("Bob") && list_msgs.contains("起床战争大厅"));
    assert!(list_msgs.contains("Carol") && list_msgs.contains("离线"));
    assert_eq!(
        h.plugin
            .runtime()
            .online_friends_count(h.server.as_ref(), alice),
        1
    );

    // Atomic JSON persistence round-trip
    assert!(h.data_path.is_file(), "data/social.json must be written");
    let reloaded = SocialStorage::new(h.data_path.clone());
    reloaded.load().expect("reload social.json");
    assert!(reloaded.are_friends(alice, bob));
    assert!(reloaded.are_friends(alice, carol));
    assert_eq!(reloaded.username_of(carol).as_deref(), Some("Carol"));

    // Remove offline friend (Carol) works via persisted username
    h.dispatch(alice, "Alice", "/f remove Carol");
    assert!(!h.plugin.runtime().are_friends(alice, carol));
    assert!(!h.plugin.runtime().are_friends(carol, alice));

    // Request expiry test
    let t0 = Instant::now();
    h.plugin
        .runtime()
        .friend_add_at(h.server.as_ref(), alice, "Dave", t0);
    assert_eq!(
        h.plugin.runtime().incoming_friend_requests(dave, t0).len(),
        1
    );
    h.plugin
        .runtime()
        .tick_at(h.server.as_ref(), &h.services, t0 + Duration::from_secs(61));
    assert!(h
        .plugin
        .runtime()
        .incoming_friend_requests(dave, t0 + Duration::from_secs(61))
        .is_empty());
}

#[test]
fn private_messages_reply_aliases_core_tell_override_and_mute_blocking() {
    let h = Harness::new_with_options(SocialConfig::default(), ServerLanguage::En, true, true);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");

    // /msg & /r flow
    assert_eq!(
        h.dispatch(alice, "Alice", "/msg Bob hello there"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .messages_for(bob)
        .iter()
        .any(|m| m.contains("From Alice") && m.contains("hello there")));
    assert!(h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("To Bob") && m.contains("hello there")));

    h.server.clear_recorded();
    assert_eq!(
        h.dispatch(bob, "Bob", "/r hey back"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("From Bob") && m.contains("hey back")));

    // /tell overrides core /tell (does NOT hit DummyCoreTellCommand)
    h.server.clear_recorded();
    assert_eq!(
        h.dispatch(alice, "Alice", "/tell Bob via tell"),
        CommandDispatchResult::Executed
    );
    assert!(!h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("CORE_TELL_HIT")));
    assert!(h
        .messages_for(bob)
        .iter()
        .any(|m| m.contains("via tell")));

    // /w & /whisper aliases
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/whisper Bob quiet msg");
    assert!(h
        .messages_for(bob)
        .iter()
        .any(|m| m.contains("quiet msg")));

    // Muted player blocked on /msg, /tell, and /r with remaining time
    let future_exp = chrono::Utc::now().timestamp() + 305;
    h.moderation.mutes.lock().insert(
        alice,
        MuteSnapshot {
            uuid: alice,
            reason: "Spam".to_string(),
            expires_unix_secs: Some(future_exp),
            issued_by: "Mod".to_string(),
        },
    );

    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/msg Bob blocked dm");
    assert!(h.messages_for(bob).is_empty());
    let alice_msgs = h.messages_for(alice).join("\n");
    assert!(alice_msgs.contains("muted"));
    assert!(alice_msgs.contains("Spam"));
    assert!(alice_msgs.contains("m"));

    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/r blocked reply");
    assert!(h.messages_for(bob).is_empty());
    assert!(h.messages_for(alice).iter().any(|m| m.contains("muted")));

    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/tell Bob blocked tell");
    assert!(h.messages_for(bob).is_empty());
    assert!(h.messages_for(alice).iter().any(|m| m.contains("muted")));
}

#[test]
fn party_lifecycle_shorthand_limits_kick_promote_leave_disband_and_chat() {
    let cfg = SocialConfig {
        max_party_size: 3,
        ..SocialConfig::default()
    };
    let h = Harness::new(cfg, ServerLanguage::Zh);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");
    let carol = h.add_player(3, "Carol", "lobby");
    let _dave = h.add_player(4, "Dave", "lobby");

    // Shorthand `/p Bob` auto-creates party and invites Bob
    h.dispatch(alice, "Alice", "/p Bob");
    assert_eq!(h.plugin.runtime().party_leader(alice), Some(alice));
    h.dispatch(bob, "Bob", "/p accept");
    assert_eq!(h.plugin.runtime().party_leader(bob), Some(alice));

    // Invite Carol -> reaches max_party_size (3)
    h.dispatch(alice, "Alice", "/p invite Carol");
    h.dispatch(carol, "Carol", "/p accept Alice");
    assert_eq!(h.plugin.runtime().party_members_or_self(alice).len(), 3);

    // 4th invite blocked by max_party_size
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/p invite Dave");
    assert!(h.messages_for(alice).iter().any(|m| m.contains("人数已满")));

    // Non-leader kick rejected
    h.server.clear_recorded();
    h.dispatch(bob, "Bob", "/p kick Carol");
    assert!(h.messages_for(bob).iter().any(|m| m.contains("只有队长")));
    assert_eq!(h.plugin.runtime().party_members_or_self(alice).len(), 3);

    // /pc delivers party chat to all 3 members
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/pc 一起打起床");
    for uid in [alice, bob, carol] {
        assert!(h
            .messages_for(uid)
            .iter()
            .any(|m| m.contains("[队聊]") && m.contains("一起打起床")));
    }

    // /p chat toggle routes PlayerChatEvent to party chat and cancels global chat
    h.dispatch(bob, "Bob", "/p chat");
    h.server.clear_recorded();
    let mut chat_ev = PlayerChatEvent {
        uuid: bob,
        username: "Bob".to_string(),
        message: "走起！".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut chat_ev);
    assert!(chat_ev.cancelled, "toggled party chat must cancel global chat");
    assert!(h
        .messages_for(alice)
        .iter()
        .any(|m| m.contains("走起！")));

    // Muted player blocked in /pc and toggled PlayerChatEvent (still cancelled!)
    h.moderation.mutes.lock().insert(
        bob,
        MuteSnapshot {
            uuid: bob,
            reason: "Toxicity".to_string(),
            expires_unix_secs: None,
            issued_by: "Admin".to_string(),
        },
    );
    h.server.clear_recorded();
    h.dispatch(bob, "Bob", "/pc muted party msg");
    assert!(h.messages_for(alice).is_empty());
    assert!(h
        .messages_for(bob)
        .iter()
        .any(|m| m.contains("禁言") && m.contains("永久")));

    h.server.clear_recorded();
    let mut muted_chat = PlayerChatEvent {
        uuid: bob,
        username: "Bob".to_string(),
        message: "muted toggled msg".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut muted_chat);
    assert!(muted_chat.cancelled);
    assert!(h.messages_for(alice).is_empty());

    // Leader kick Carol
    h.dispatch(alice, "Alice", "/p kick Carol");
    assert!(h.plugin.runtime().party_of(carol).is_none());

    // Leader promote Bob -> Bob becomes leader
    h.dispatch(alice, "Alice", "/p promote Bob");
    assert_eq!(h.plugin.runtime().party_leader(alice), Some(bob));

    // Leader Bob leaves -> Alice is auto-promoted back to leader!
    h.dispatch(bob, "Bob", "/p leave");
    assert!(h.plugin.runtime().party_of(bob).is_none());
    assert_eq!(h.plugin.runtime().party_leader(alice), Some(alice));

    // Alice disbands -> party removed
    h.dispatch(alice, "Alice", "/p disband");
    assert!(h.plugin.runtime().party_of(alice).is_none());
}

#[test]
fn party_disconnect_grace_and_all_offline_disband() {
    // 1. With grace = 60s
    let cfg = SocialConfig {
        party_offline_grace_secs: 60,
        ..SocialConfig::default()
    };
    let h = Harness::new(cfg, ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");

    h.dispatch(alice, "Alice", "/p invite Bob");
    h.dispatch(bob, "Bob", "/p accept");

    let t0 = Instant::now();
    h.server.remove_player(alice);
    h.plugin.runtime().on_player_quit_at(
        h.server.as_ref(),
        &PlayerQuitEvent {
            uuid: alice,
            username: "Alice".to_string(),
            quit_message: None,
        },
        t0,
    );
    // Still in grace period, party exists and BedWars PartyHook excludes offline Alice
    assert_eq!(h.plugin.runtime().party_leader(bob), Some(alice));
    let hook = h.bedwars.party_hook.lock().clone().unwrap();
    assert_eq!(hook.party_members(bob), Some(vec![bob]));

    // After 61s, Alice times out and Bob is automatically promoted!
    h.plugin
        .runtime()
        .tick_at(h.server.as_ref(), &h.services, t0 + Duration::from_secs(61));
    assert!(h.plugin.runtime().party_of(alice).is_none());
    assert_eq!(h.plugin.runtime().party_leader(bob), Some(bob));

    // When remaining member Bob also quits, party disbands immediately (no ghost party!)
    h.server.remove_player(bob);
    h.plugin.runtime().on_player_quit_at(
        h.server.as_ref(),
        &PlayerQuitEvent {
            uuid: bob,
            username: "Bob".to_string(),
            quit_message: None,
        },
        t0 + Duration::from_secs(62),
    );
    assert!(h.plugin.runtime().party_of(bob).is_none());

    // 2. With grace = 0 (immediate clean leave & auto-promote)
    let h0 = Harness::new(
        SocialConfig {
            party_offline_grace_secs: 0,
            ..SocialConfig::default()
        },
        ServerLanguage::En,
    );
    let a = h0.add_player(1, "A", "lobby");
    let b = h0.add_player(2, "B", "lobby");
    h0.dispatch(a, "A", "/p invite B");
    h0.dispatch(b, "B", "/p accept");
    h0.server.remove_player(a);
    h0.events.fire(&mut PlayerQuitEvent {
        uuid: a,
        username: "A".to_string(),
        quit_message: None,
    });
    assert!(h0.plugin.runtime().party_of(a).is_none());
    assert_eq!(h0.plugin.runtime().party_leader(b), Some(b));
}

#[test]
fn party_warp_and_auto_follow_across_three_tier_lobbies_skipping_busy_members() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::Zh);
    let leader = h.add_player(1, "Leader", "lobby");
    let idle = h.add_player(2, "Idle", "lobby");
    let bw_busy = h.add_player(3, "BwBusy", "lobby");
    let duel_busy = h.add_player(4, "DuelBusy", "lobby");
    let replay_busy = h.add_player(5, "ReplayBusy", "lobby");
    let locked_member = h.add_player(6, "Locked", "lobby");

    for (u, name) in [
        (idle, "Idle"),
        (bw_busy, "BwBusy"),
        (duel_busy, "DuelBusy"),
        (replay_busy, "ReplayBusy"),
        (locked_member, "Locked"),
    ] {
        h.dispatch(leader, "Leader", &format!("/p invite {name}"));
        h.dispatch(u, name, "/p accept");
    }

    h.bedwars.arenas.lock().insert(bw_busy, "bw_solo_1".into());
    h.duels.busy.lock().insert(duel_busy);
    h.replay.watching.lock().insert(replay_busy);
    h.auth.locked.lock().insert(locked_member);

    // 1. Auto-follow: Leader switches Main Lobby -> BedWars Lobby
    h.lobby.sent.lock().clear();
    assert!(h
        .server
        .transfer_player_world(leader, "bedwars_lobby", Location::default()));

    // ONLY Idle should auto-follow to BedWars Lobby!
    assert_eq!(*h.lobby.sent.lock(), vec![(idle, LobbyKind::BedWars)]);
    assert_eq!(
        h.server.player_world(idle).as_deref(),
        Some("bedwars_lobby")
    );
    assert_eq!(h.server.player_world(bw_busy).as_deref(), Some("lobby"));
    assert_eq!(h.server.player_world(duel_busy).as_deref(), Some("lobby"));
    assert_eq!(h.server.player_world(replay_busy).as_deref(), Some("lobby"));
    assert_eq!(
        h.server.player_world(locked_member).as_deref(),
        Some("lobby")
    );

    // 2. Auto-follow: Leader switches BedWars Lobby -> Duels Lobby
    h.lobby.sent.lock().clear();
    assert!(h
        .server
        .transfer_player_world(leader, "duels_lobby", Location::default()));
    assert_eq!(*h.lobby.sent.lock(), vec![(idle, LobbyKind::Duels)]);

    // 3. Auto-follow does NOT trigger when moving to a non-lobby arena world
    h.lobby.sent.lock().clear();
    assert!(h
        .server
        .transfer_player_world(leader, "bw_arena_1", Location::default()));
    assert!(h.lobby.sent.lock().is_empty());

    // 4. /p warp rejected in non-lobby world
    h.server.clear_recorded();
    h.dispatch(leader, "Leader", "/p warp");
    assert!(h.messages_for(leader).iter().any(|m| m.contains("大厅")));

    // 5. Move leader to Main Lobby and idle stays in Duels Lobby -> /p warp pulls idle back
    assert!(h
        .server
        .transfer_player_world(leader, "lobby", Location::default()));
    h.lobby.sent.lock().clear();
    h.dispatch(leader, "Leader", "/p warp");
    assert_eq!(*h.lobby.sent.lock(), vec![(idle, LobbyKind::Main)]);
    assert_eq!(h.server.player_world(idle).as_deref(), Some("lobby"));
}

#[test]
fn party_duel_splits_2_3_and_4_players_and_calls_duels_api() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::En);
    let p1 = h.add_player(1, "P1", "duels_lobby");
    let p2 = h.add_player(2, "P2", "duels_lobby");
    let p3 = h.add_player(3, "P3", "duels_lobby");
    let p4 = h.add_player(4, "P4", "duels_lobby");

    // Solo party fails (<2 members)
    h.plugin.runtime().create_solo_party(h.server.as_ref(), p1);
    h.dispatch(p1, "P1", "/p duel");
    assert!(h.duels.party_duel_calls.lock().is_empty());

    // 2 players -> 1v1 default "classic"
    h.dispatch(p1, "P1", "/p invite P2");
    h.dispatch(p2, "P2", "/p accept");
    h.dispatch(p1, "P1", "/p duel");
    {
        let calls = h.duels.party_duel_calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, p1);
        assert_eq!(calls[0].1, vec![p1]);
        assert_eq!(calls[0].2, vec![p2]);
        assert_eq!(calls[0].3, "classic");
    }

    // 3 players -> 1v2 (n/2 vs n - n/2) with explicit "uhc"
    h.dispatch(p1, "P1", "/p invite P3");
    h.dispatch(p3, "P3", "/p accept");
    h.dispatch(p1, "P1", "/p duel uhc");
    {
        let calls = h.duels.party_duel_calls.lock();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1].1, vec![p1]);
        assert_eq!(calls[1].2, vec![p2, p3]);
        assert_eq!(calls[1].3, "uhc");
    }

    // 4 players -> 2v2 with "nodebuff"
    h.dispatch(p1, "P1", "/p invite P4");
    h.dispatch(p4, "P4", "/p accept");
    h.dispatch(p1, "P1", "/p duel nodebuff");
    {
        let calls = h.duels.party_duel_calls.lock();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[2].1, vec![p1, p2]);
        assert_eq!(calls[2].2, vec![p3, p4]);
        assert_eq!(calls[2].3, "nodebuff");
    }

    // Non-leader rejected
    h.dispatch(p2, "P2", "/p duel classic");
    assert_eq!(h.duels.party_duel_calls.lock().len(), 3);
}

#[test]
fn friends_and_party_guis_cancel_all_clicks_execute_actions_and_clean_up() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "bedwars_lobby");
    let carol = h.add_player(3, "Carol", "lobby");

    // Make Alice & Bob friends; Carol sends pending request to Alice
    h.dispatch(alice, "Alice", "/f add Bob");
    h.dispatch(bob, "Bob", "/f accept");
    h.dispatch(carol, "Carol", "/f add Alice");

    // Open Friends GUI via `/f`
    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/f");
    let opened = h.server.opened_guis();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].window_id, FRIENDS_GUI_WINDOW_ID);
    assert_eq!(opened[0].rows, FRIENDS_GUI_ROWS);
    // Slot 0 = online friend Bob, Slot 36 = pending request from Carol
    assert!(opened[0].items.iter().any(|(slot, _)| *slot == 0));
    assert!(opened[0]
        .items
        .iter()
        .any(|(slot, _)| *slot == FRIENDS_REQUEST_ROW_START));

    // Left-click pending request at slot 36 -> cancels event & accepts Carol as friend!
    let mut accept_click = InventoryClickEvent {
        uuid: alice,
        window_id: FRIENDS_GUI_WINDOW_ID,
        slot: FRIENDS_REQUEST_ROW_START as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut accept_click);
    assert!(accept_click.cancelled);
    assert!(h.plugin.runtime().are_friends(alice, carol));

    // Left-click online friend Bob at slot 0 -> cancels event & invites Bob to party!
    let mut invite_click = InventoryClickEvent {
        uuid: alice,
        window_id: FRIENDS_GUI_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut invite_click);
    assert!(invite_click.cancelled);
    assert_eq!(h.plugin.runtime().party_leader(alice), Some(alice));
    assert!(!h
        .plugin
        .runtime()
        .pending_party_invite_leaders(bob)
        .is_empty());

    // Bob accepts -> open Party GUI (`window_id = 71`, 27 slots) via SocialApi
    h.dispatch(bob, "Bob", "/p accept");
    h.server.clear_recorded();
    let social_api = h.services.get::<Arc<dyn SocialApi>>().unwrap();
    assert!(social_api.open_party_gui(h.server.as_ref(), alice));
    let opened_p = h.server.opened_guis();
    assert_eq!(opened_p.len(), 1);
    assert_eq!(opened_p[0].window_id, PARTY_GUI_WINDOW_ID);
    assert_eq!(opened_p[0].rows, PARTY_GUI_ROWS);

    // Click empty/filler slot 1 -> STILL cancelled!
    let mut empty_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: 1,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut empty_click);
    assert!(empty_click.cancelled);

    // Click Party Duel button (slot 22) -> triggers DuelsApi::start_party_duel!
    let mut duel_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: PARTY_SLOT_DUEL as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut duel_click);
    assert!(duel_click.cancelled);
    assert_eq!(h.duels.party_duel_calls.lock().len(), 1);

    // Open Party GUI again and test InventoryCloseEvent cleanup
    assert!(social_api.open_party_gui(h.server.as_ref(), alice));
    assert!(h.plugin.runtime().open_party_guis.read().contains_key(&alice));
    h.events.fire(&mut InventoryCloseEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
    });
    assert!(!h
        .plugin
        .runtime()
        .open_party_guis
        .read()
        .contains_key(&alice));

    // Open Party GUI and click Disband (slot 26)
    assert!(social_api.open_party_gui(h.server.as_ref(), alice));
    let mut disband_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: PARTY_SLOT_DISBAND_OR_LEAVE as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut disband_click);
    assert!(disband_click.cancelled);
    assert!(h.plugin.runtime().party_of(alice).is_none());
}

#[test]
fn auth_lock_blocks_all_commands_guis_and_clicks() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::Zh);
    let alice = h.add_player(1, "Alice", "lobby");
    let _bob = h.add_player(2, "Bob", "lobby");
    h.auth.locked.lock().insert(alice);

    for cmd in [
        "/f",
        "/f add Bob",
        "/msg Bob hi",
        "/r hi",
        "/p",
        "/p invite Bob",
        "/pc hi",
    ] {
        h.server.clear_recorded();
        assert_eq!(
            h.dispatch(alice, "Alice", cmd),
            CommandDispatchResult::Executed
        );
        assert!(
            h.messages_for(alice).iter().any(|m| m.contains("登录")),
            "command {cmd} must reject auth-locked player"
        );
        assert!(h.server.opened_guis().is_empty());
    }

    let social_api = h.services.get::<Arc<dyn SocialApi>>().unwrap();
    assert!(!social_api.open_friends_gui(h.server.as_ref(), alice));
    assert!(!social_api.open_party_gui(h.server.as_ref(), alice));

    // Clicking GUI while auth-locked still cancels and closes window
    let mut click = InventoryClickEvent {
        uuid: alice,
        window_id: FRIENDS_GUI_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut click);
    assert!(click.cancelled);
    assert!(h
        .server
        .closed_windows()
        .contains(&(alice, FRIENDS_GUI_WINDOW_ID)));
}

#[test]
fn mutual_friend_add_auto_accepts_and_storage_repairs_asymmetry() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");

    // Alice adds Bob, then Bob adds Alice -> auto-accepts cleanly!
    h.dispatch(alice, "Alice", "/f add Bob");
    h.dispatch(bob, "Bob", "/f add Alice");
    assert!(h.plugin.runtime().are_friends(alice, bob));
    assert!(h.plugin.runtime().are_friends(bob, alice));

    // Verify SocialStorage::load repairs asymmetric entries and strips self-loops
    let tmp = TempDir::new().unwrap();
    let json_path = tmp.path().join("asymmetric.json");
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let raw = format!(
        r#"{{
  "version": 1,
  "usernames": {{ "{u1}": "Alpha", "{u2}": "Beta" }},
  "friends": {{ "{u1}": ["{u1}", "{u2}"] }}
}}"#
    );
    std::fs::write(&json_path, raw).unwrap();
    let storage = SocialStorage::new(json_path);
    storage.load().unwrap();
    assert!(!storage.are_friends(u1, u1), "self-loop must be stripped");
    assert!(storage.are_friends(u1, u2));
    assert!(
        storage.are_friends(u2, u1),
        "asymmetric friendship must be repaired symmetrically"
    );
}

#[test]
fn party_invite_expiry_and_reconnect_within_grace_preserves_party() {
    let cfg = SocialConfig {
        party_invite_expiry_secs: 60,
        party_offline_grace_secs: 60,
        ..SocialConfig::default()
    };
    let h = Harness::new(cfg, ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");
    let carol = h.add_player(3, "Carol", "lobby");

    // Party invite expires after 60s
    let t0 = Instant::now();
    h.plugin
        .runtime()
        .party_invite_at(h.server.as_ref(), alice, "Bob", t0);
    h.plugin
        .runtime()
        .tick_at(h.server.as_ref(), &h.services, t0 + Duration::from_secs(61));
    h.plugin
        .runtime()
        .party_accept_at(h.server.as_ref(), bob, Some("Alice"), t0 + Duration::from_secs(61));
    assert!(h.plugin.runtime().party_of(bob).is_none());

    // Re-invite Carol, Carol accepts, then Carol disconnects and reconnects within 30s grace
    h.dispatch(alice, "Alice", "/p invite Carol");
    h.dispatch(carol, "Carol", "/p accept");
    assert_eq!(h.plugin.runtime().party_members_or_self(alice).len(), 2);

    let t1 = Instant::now();
    h.server.remove_player(carol);
    h.plugin.runtime().on_player_quit_at(
        h.server.as_ref(),
        &PlayerQuitEvent {
            uuid: carol,
            username: "Carol".to_string(),
            quit_message: None,
        },
        t1,
    );

    // Tick at +30s (within 60s grace) -> Carol still in party
    h.plugin
        .runtime()
        .tick_at(h.server.as_ref(), &h.services, t1 + Duration::from_secs(30));
    assert_eq!(h.plugin.runtime().party_leader(carol), Some(alice));

    // Carol reconnects -> grace cleared; ticking past +90s keeps Carol in party!
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    let mut snap = PlayerSnapshot::new(EntityId(3), carol, "Carol", Location::default(), addr);
    snap.world = "lobby".to_string();
    h.server.add_player(snap);
    h.events.fire(&mut PlayerJoinEvent {
        uuid: carol,
        username: "Carol".to_string(),
        join_message: None,
    });
    h.plugin
        .runtime()
        .tick_at(h.server.as_ref(), &h.services, t1 + Duration::from_secs(120));
    assert_eq!(h.plugin.runtime().party_leader(carol), Some(alice));
    assert_eq!(h.plugin.runtime().party_members_or_self(alice).len(), 2);
}

#[test]
fn friends_gui_pagination_decline_and_cross_gui_navigation() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::Zh);
    let alice = h.add_player(1, "Alice", "lobby");
    let requester = h.add_player(2, "Requester", "lobby");

    // Seed 40 friends directly so pagination spans 2 pages (36 + 4)
    for i in 0..40 {
        let fid = Uuid::new_v4();
        h.plugin
            .runtime()
            .storage
            .add_friendship(alice, "Alice", fid, &format!("Friend{i:02}"), 100)
            .unwrap();
    }
    h.dispatch(requester, "Requester", "/f add Alice");

    h.server.clear_recorded();
    h.dispatch(alice, "Alice", "/f gui");
    let opened = h.server.opened_guis();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].window_id, FRIENDS_GUI_WINDOW_ID);
    assert!(opened[0]
        .items
        .iter()
        .any(|(s, _)| *s == FRIENDS_SLOT_NEXT_PAGE));

    // Right-click pending request at slot 36 -> declines request
    let mut decline_click = InventoryClickEvent {
        uuid: alice,
        window_id: FRIENDS_GUI_WINDOW_ID,
        slot: FRIENDS_REQUEST_ROW_START as i16,
        button: 1,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut decline_click);
    assert!(decline_click.cancelled);
    assert!(!h.plugin.runtime().are_friends(alice, requester));

    // Click Next Page (slot 53) -> page 1 opens with Prev Page arrow (slot 45)
    h.server.clear_recorded();
    let mut next_click = InventoryClickEvent {
        uuid: alice,
        window_id: FRIENDS_GUI_WINDOW_ID,
        slot: FRIENDS_SLOT_NEXT_PAGE as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut next_click);
    assert!(next_click.cancelled);
    let page2 = h.server.opened_guis();
    assert_eq!(page2.len(), 1);
    assert!(page2[0]
        .items
        .iter()
        .any(|(s, _)| *s == FRIENDS_SLOT_PREV_PAGE));

    // Switch from Friends GUI -> Party GUI (slot 49) -> back to Friends GUI (slot 18)
    h.server.clear_recorded();
    let mut to_party = InventoryClickEvent {
        uuid: alice,
        window_id: FRIENDS_GUI_WINDOW_ID,
        slot: FRIENDS_SLOT_OPEN_PARTY as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut to_party);
    assert!(to_party.cancelled);
    assert_eq!(h.server.opened_guis().last().unwrap().window_id, PARTY_GUI_WINDOW_ID);

    let mut back_friends = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: PARTY_SLOT_OPEN_FRIENDS as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut back_friends);
    assert!(back_friends.cancelled);
    assert_eq!(
        h.server.opened_guis().last().unwrap().window_id,
        FRIENDS_GUI_WINDOW_ID
    );
}

#[test]
fn party_gui_warp_chat_toggle_promote_kick_and_leave_clicks() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "bedwars_lobby");
    let bob = h.add_player(2, "Bob", "lobby");
    let carol = h.add_player(3, "Carol", "lobby");

    h.dispatch(alice, "Alice", "/p invite Bob");
    h.dispatch(bob, "Bob", "/p accept");
    h.dispatch(alice, "Alice", "/p invite Carol");
    h.dispatch(carol, "Carol", "/p accept");

    // Open Party GUI as leader Alice
    h.dispatch(alice, "Alice", "/p gui");

    // Click Toggle Party Chat (slot 24)
    let mut toggle_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: PARTY_SLOT_CHAT_TOGGLE as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut toggle_click);
    assert!(toggle_click.cancelled);
    assert!(h.plugin.runtime().party_chat_toggled.read().contains(&alice));

    // Right-click Carol (slot 11 = member row start + 2) -> kicks Carol
    let mut kick_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: (PARTY_MEMBER_ROW_START + 2) as i16,
        button: 1,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut kick_click);
    assert!(kick_click.cancelled);
    assert!(h.plugin.runtime().party_of(carol).is_none());

    // Click Warp Party (slot 20) -> warps Bob from lobby to bedwars_lobby!
    h.lobby.sent.lock().clear();
    let mut warp_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: PARTY_SLOT_WARP as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut warp_click);
    assert!(warp_click.cancelled);
    assert_eq!(*h.lobby.sent.lock(), vec![(bob, LobbyKind::BedWars)]);

    // Reopen Party GUI and click Leave as Leader (slot 25) -> Alice leaves and Bob is promoted!
    h.dispatch(alice, "Alice", "/p");
    let mut leave_click = InventoryClickEvent {
        uuid: alice,
        window_id: PARTY_GUI_WINDOW_ID,
        slot: PARTY_SLOT_LEAVE_AS_LEADER as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut leave_click);
    assert!(leave_click.cancelled);
    assert!(h.plugin.runtime().party_of(alice).is_none());
    assert_eq!(h.plugin.runtime().party_leader(bob), Some(bob));
}

#[test]
fn tab_completion_works_and_respects_auth_lock() {
    let h = Harness::new(SocialConfig::default(), ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "lobby");
    let bob = h.add_player(2, "Bob", "lobby");
    let sender = CommandSender::Player {
        uuid: alice,
        name: "Alice".to_string(),
    };

    let f_subs = h.commands.tab_complete_with_services(
        sender.clone(),
        "/f a",
        Arc::clone(&h.server) as Arc<dyn ServerHandle>,
        Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        BungeeApi::new(Arc::clone(&h.server) as Arc<dyn ServerHandle>),
        Arc::clone(&h.services),
    );
    assert!(f_subs.contains(&"add".to_string()));
    assert!(f_subs.contains(&"accept".to_string()));

    let msg_targets = h.commands.tab_complete_with_services(
        sender.clone(),
        "/msg B",
        Arc::clone(&h.server) as Arc<dyn ServerHandle>,
        Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        BungeeApi::new(Arc::clone(&h.server) as Arc<dyn ServerHandle>),
        Arc::clone(&h.services),
    );
    assert_eq!(msg_targets, vec!["Bob".to_string()]);

    let all_duel_modes = h.commands.tab_complete_with_services(
        sender.clone(),
        "/p duel ",
        Arc::clone(&h.server) as Arc<dyn ServerHandle>,
        Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        BungeeApi::new(Arc::clone(&h.server) as Arc<dyn ServerHandle>),
        Arc::clone(&h.services),
    );
    assert_eq!(
        all_duel_modes,
        vec![
            "bow".to_string(),
            "boxing".to_string(),
            "builduhc".to_string(),
            "classic".to_string(),
            "combo".to_string(),
            "nodebuff".to_string(),
            "op".to_string(),
        ]
    );
    assert!(!all_duel_modes.contains(&"sumo".to_string()));
    assert!(!all_duel_modes.contains(&"uhc".to_string()));

    let duel_modes = h.commands.tab_complete_with_services(
        sender.clone(),
        "/p duel c",
        Arc::clone(&h.server) as Arc<dyn ServerHandle>,
        Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        BungeeApi::new(Arc::clone(&h.server) as Arc<dyn ServerHandle>),
        Arc::clone(&h.services),
    );
    assert!(duel_modes.contains(&"classic".to_string()));
    assert!(duel_modes.contains(&"combo".to_string()));

    // Auth-locked player gets zero tab completions
    h.auth.locked.lock().insert(alice);
    let locked_comps = h.commands.tab_complete_with_services(
        sender,
        "/msg ",
        Arc::clone(&h.server) as Arc<dyn ServerHandle>,
        Arc::clone(&h.permissions) as Arc<dyn PermissionProvider>,
        BungeeApi::new(Arc::clone(&h.server) as Arc<dyn ServerHandle>),
        Arc::clone(&h.services),
    );
    assert!(locked_comps.is_empty());
    let _ = bob;
}

#[test]
fn with_paths_loads_custom_toml_and_data_path() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("custom_social.toml");
    let data_path = tmp.path().join("custom_social.json");
    std::fs::write(
        &cfg_path,
        "enabled = true\nmax_friends = 42\nmax_party_size = 6\ndefault_party_duel_mode = \"nodebuff\"\n",
    )
    .unwrap();

    let plugin = SocialPlugin::with_paths(cfg_path, data_path.clone());
    let server = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
    let events = Arc::new(EventBus::new());
    let services = Arc::new(ServiceRegistry::new());
    let commands = Arc::new(CommandRegistry::with_services(Arc::clone(&services)));
    let scheduler = Arc::new(TaskScheduler::new());
    let permissions = Arc::new(DefaultPermissionManager::new());

    let ctx = PluginContext {
        plugin_id: "a05777mc-social".to_string(),
        data_dir: tmp.path().to_path_buf(),
        server: Arc::clone(&server) as Arc<dyn ServerHandle>,
        events,
        commands,
        scheduler,
        permissions: permissions as Arc<dyn PermissionProvider>,
        bungee: BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>),
        services,
    };
    plugin.on_enable(&ctx).unwrap();
    let cfg = plugin.runtime().config.read().clone();
    assert_eq!(cfg.max_friends, 42);
    assert_eq!(cfg.max_party_size, 6);
    assert_eq!(cfg.default_party_duel_mode, "nodebuff");
    assert_eq!(plugin.runtime().storage.path(), data_path);
}

#[test]
fn world_change_clears_open_friends_and_party_guis() {
    let cfg = SocialConfig {
        party_auto_follow_lobby: false, // Ensure GUI cleanup still runs even when auto-follow is disabled!
        ..Default::default()
    };
    let h = Harness::new(cfg, ServerLanguage::En);
    let alice = h.add_player(1, "Alice", "lobby");

    // 1. Open Friends GUI -> world change must clear open_friends_guis.
    h.dispatch(alice, "Alice", "/f gui");
    assert!(h.plugin.runtime().open_friends_guis.read().contains_key(&alice));

    let mut wc1 = PlayerWorldChangeEvent {
        uuid: alice,
        from_world: "lobby".to_string(),
        to_world: "bw_arena_1".to_string(),
    };
    h.events.fire(&mut wc1);
    assert!(
        !h.plugin.runtime().open_friends_guis.read().contains_key(&alice),
        "PlayerWorldChangeEvent must clear open_friends_guis"
    );

    // 2. Open Party GUI -> world change must clear open_party_guis.
    h.dispatch(alice, "Alice", "/p gui");
    assert!(h.plugin.runtime().open_party_guis.read().contains_key(&alice));

    let mut wc2 = PlayerWorldChangeEvent {
        uuid: alice,
        from_world: "bw_arena_1".to_string(),
        to_world: "duels_lobby".to_string(),
    };
    h.events.fire(&mut wc2);
    assert!(
        !h.plugin.runtime().open_party_guis.read().contains_key(&alice),
        "PlayerWorldChangeEvent must clear open_party_guis"
    );
}

#[test]
fn bilingual_social_command_descriptions_have_no_cjk_leaks_in_english() {
    let expected_cmds = ["friend", "msg", "r", "party", "pc"];
    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let h = Harness::new(SocialConfig::default(), lang);
        let specs = h.commands.list_commands();
        for name in expected_cmds {
            let spec = specs
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("command /{name} must be registered"));
            let has_cjk = spec
                .description
                .chars()
                .any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));
            if lang.is_en() {
                assert!(
                    !has_cjk,
                    "English /{name} description leaked CJK: {}",
                    spec.description
                );
            } else {
                assert!(
                    has_cjk,
                    "Chinese /{name} description must be localized: {}",
                    spec.description
                );
            }
        }
    }
}

#[test]
fn lobby_kind_skywars_and_skywars_api_busy_guard_across_follow_warp_and_party_duel() {
    // 1. Bilingual labels & badges for LobbyKind::SkyWars and PlayerActivityStatus::InSkyWars.
    assert_eq!(
        i18n::lobby_kind_label(ServerLanguage::Zh, LobbyKind::SkyWars),
        "空岛战争大厅"
    );
    assert_eq!(
        i18n::lobby_kind_label(ServerLanguage::En, LobbyKind::SkyWars),
        "SkyWars Lobby"
    );
    assert!(i18n::format_activity_badge(
        ServerLanguage::Zh,
        &PlayerActivityStatus::Lobby(LobbyKind::SkyWars)
    )
    .contains("空岛战争大厅"));
    assert!(i18n::format_activity_badge(
        ServerLanguage::En,
        &PlayerActivityStatus::Lobby(LobbyKind::SkyWars)
    )
    .contains("SkyWars Lobby"));
    assert!(i18n::format_activity_badge(ServerLanguage::Zh, &PlayerActivityStatus::InSkyWars)
        .contains("空岛战争中"));
    assert!(i18n::format_activity_badge(ServerLanguage::En, &PlayerActivityStatus::InSkyWars)
        .contains("In SkyWars"));

    let h = Harness::new(SocialConfig::default(), ServerLanguage::En);
    let leader = h.add_player(1, "Leader", "lobby");
    let idle = h.add_player(2, "IdleMate", "lobby");
    let sw_mate = h.add_player(3, "SkyMate", "lobby");

    h.dispatch(leader, "Leader", "/p invite IdleMate");
    h.dispatch(idle, "IdleMate", "/p accept");
    h.dispatch(leader, "Leader", "/p invite SkyMate");
    h.dispatch(sw_mate, "SkyMate", "/p accept");

    // Mark SkyMate as actively inside a SkyWars match.
    h.skywars.busy.lock().insert(sw_mate);
    assert!(SocialRuntime::is_player_busy(&h.services, sw_mate));
    assert_eq!(
        h.plugin
            .runtime()
            .player_activity_status(h.server.as_ref(), Some(&h.services), sw_mate),
        PlayerActivityStatus::InSkyWars
    );

    // 2. Party auto-follow to `skywars_lobby` -> warps IdleMate via LobbyKind::SkyWars,
    //    SKIPS SkyMate who is busy in SkyWars!
    h.lobby.sent.lock().clear();
    h.server.clear_recorded();
    h.server
        .transfer_player_world(leader, "skywars_lobby", Location::default());
    assert_eq!(*h.lobby.sent.lock(), vec![(idle, LobbyKind::SkyWars)]);
    assert_eq!(h.server.player_world(idle).as_deref(), Some("skywars_lobby"));
    assert_eq!(h.server.player_world(sw_mate).as_deref(), Some("lobby"));
    assert_eq!(
        h.plugin
            .runtime()
            .player_activity_status(h.server.as_ref(), Some(&h.services), leader),
        PlayerActivityStatus::Lobby(LobbyKind::SkyWars)
    );
    let idle_msgs: Vec<String> = h
        .server
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == idle)
        .map(|(_, c)| c.to_plain_text())
        .collect();
    assert!(
        idle_msgs.iter().any(|m| m.contains("SkyWars Lobby")),
        "auto-follow message must mention SkyWars Lobby: {idle_msgs:?}"
    );

    // 3. `/p warp` from `skywars_lobby` -> warps idle lobby member, SKIPS SkyWars member!
    h.server
        .transfer_player_world(idle, "lobby", Location::default());
    h.lobby.sent.lock().clear();
    h.server.clear_recorded();
    h.dispatch(leader, "Leader", "/p warp");
    assert_eq!(*h.lobby.sent.lock(), vec![(idle, LobbyKind::SkyWars)]);
    assert_eq!(h.server.player_world(sw_mate).as_deref(), Some("lobby"));

    // 4. `/p duel`: SkyWars member is skipped (only Leader + IdleMate participate);
    //    if Leader is in SkyWars, `/p duel` is blocked completely!
    h.duels.party_duel_calls.lock().clear();
    h.dispatch(leader, "Leader", "/p duel classic");
    {
        let calls = h.duels.party_duel_calls.lock();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, leader);
        assert_eq!(calls[0].1, vec![leader]);
        assert_eq!(calls[0].2, vec![idle]);
    }

    h.duels.party_duel_calls.lock().clear();
    h.skywars.busy.lock().insert(leader);
    h.dispatch(leader, "Leader", "/p duel classic");
    assert!(
        h.duels.party_duel_calls.lock().is_empty(),
        "party leader in SkyWars must not be able to start a party duel"
    );
}
