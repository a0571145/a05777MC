//! Comprehensive unit and `MockServerHandle` integration tests for `a05777mc-moderation`.

use crate::*;
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    AuthApi, BungeeApi, CommandDispatchResult, CommandRegistry, CommandSender,
    DefaultPermissionManager, EventBus, EventPriority, InventoryClickEvent, InventoryCloseEvent,
    ModerationApi, PlayerChatEvent, PlayerCommandPreprocessEvent, PlayerJoinEvent,
    PlayerPreLoginEvent, PlayerQuitEvent, PlayerSnapshot, PlayerWorldChangeEvent, Plugin,
    PluginContext, ReplayApi, ReplayMatchKind, ReplayParticipantSeed, ServerHandle,
    ServiceRegistry, TaskScheduler,
};
use a05777mc_types::{
    offline_uuid, BlockPos, BlockState, ChatColor, EntityId, GameProfile, Location, ServerLanguage,
};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

// ---- Mock AuthApi ----

#[derive(Default)]
struct MockAuth {
    locked: Mutex<HashSet<Uuid>>,
}

impl MockAuth {
    fn set_locked(&self, uuid: Uuid, is_locked: bool) {
        let mut guard = self.locked.lock();
        if is_locked {
            guard.insert(uuid);
        } else {
            guard.remove(&uuid);
        }
    }
}

impl AuthApi for MockAuth {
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

// ---- Mock ReplayApi ----

#[derive(Default)]
struct MockReplay {
    active: Mutex<HashMap<Uuid, String>>,
    latest: Mutex<HashMap<Uuid, String>>,
    locked_calls: Mutex<Vec<(String, String)>>,
    watch_calls: Mutex<Vec<(Uuid, String)>>,
    watch_error: Mutex<Option<String>>,
}

impl ReplayApi for MockReplay {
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

    fn lock_replay(&self, replay_id: &str, reason: &str) -> bool {
        self.locked_calls
            .lock()
            .push((replay_id.to_string(), reason.to_string()));
        true
    }

    fn active_replay_for_player(&self, uuid: Uuid) -> Option<String> {
        self.active.lock().get(&uuid).cloned()
    }

    fn latest_replay_for_player(&self, uuid: Uuid) -> Option<String> {
        self.latest.lock().get(&uuid).cloned()
    }

    fn is_watching_replay(&self, _uuid: Uuid) -> bool {
        false
    }

    fn start_watching_replay(
        &self,
        _server: &dyn ServerHandle,
        uuid: Uuid,
        replay_id: &str,
    ) -> Result<(), String> {
        if let Some(ref err) = *self.watch_error.lock() {
            return Err(err.clone());
        }
        self.watch_calls
            .lock()
            .push((uuid, replay_id.to_string()));
        Ok(())
    }
}

// ---- Test Harness ----

struct TestHarness {
    _tmp: tempfile::TempDir,
    data_path: PathBuf,
    server: Arc<MockServerHandle>,
    events: Arc<EventBus>,
    commands: Arc<CommandRegistry>,
    scheduler: Arc<TaskScheduler>,
    permissions: Arc<DefaultPermissionManager>,
    bungee: BungeeApi,
    services: Arc<ServiceRegistry>,
    ctx: PluginContext,
    plugin: ModerationPlugin,
}

impl TestHarness {
    fn new(lang: ServerLanguage) -> Self {
        Self::with_config(ModerationConfig::default_for_language(lang), lang)
    }

    fn with_config(cfg: ModerationConfig, lang: ServerLanguage) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_path = tmp.path().join("moderation.json");
        let plugin = ModerationPlugin::with_config(cfg, data_path.clone());
        Self::build(tmp, data_path, plugin, lang)
    }

    fn with_paths(config_path: PathBuf, data_path: PathBuf, lang: ServerLanguage) -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let plugin = ModerationPlugin::with_paths(config_path, data_path.clone());
        Self::build(tmp, data_path, plugin, lang)
    }

    fn build(
        tmp: tempfile::TempDir,
        data_path: PathBuf,
        plugin: ModerationPlugin,
        lang: ServerLanguage,
    ) -> Self {
        let server = Arc::new(MockServerHandle::with_language(lang));
        let events = Arc::new(EventBus::new());
        server.attach_event_bus(Arc::clone(&events));
        let services = Arc::new(ServiceRegistry::new());
        let commands = Arc::new(CommandRegistry::with_services(Arc::clone(&services)));
        let scheduler = Arc::new(TaskScheduler::new());
        let permissions = Arc::new(DefaultPermissionManager::new());
        let bungee = BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>);

        let ctx = PluginContext {
            plugin_id: plugin.metadata().id,
            data_dir: tmp.path().to_path_buf(),
            server: Arc::clone(&server) as Arc<dyn ServerHandle>,
            events: Arc::clone(&events),
            commands: Arc::clone(&commands),
            scheduler: Arc::clone(&scheduler),
            permissions: Arc::clone(&permissions) as Arc<dyn a05777mc_plugin::PermissionProvider>,
            bungee: bungee.clone(),
            services: Arc::clone(&services),
        };

        plugin.runtime().set_clock_for_test(Some(1_700_000_000));
        plugin.on_enable(&ctx).expect("on_enable must succeed");

        Self {
            _tmp: tmp,
            data_path,
            server,
            events,
            commands,
            scheduler,
            permissions,
            bungee,
            services,
            ctx,
            plugin,
        }
    }

    fn add_player(&self, name: &str, world: &str) -> Uuid {
        let uuid = offline_uuid(name);
        let mut snap = PlayerSnapshot::new(
            EntityId(100 + self.server.online_players().len() as i32),
            uuid,
            name,
            Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        );
        snap.world = world.to_string();
        self.server.add_player(snap);
        let mut join = PlayerJoinEvent {
            uuid,
            username: name.to_string(),
            join_message: None,
        };
        self.events.fire(&mut join);
        uuid
    }

    fn dispatch(&self, sender: CommandSender, line: &str) -> CommandDispatchResult {
        self.commands.dispatch_with_services(
            sender,
            line,
            Arc::clone(&self.server) as Arc<dyn ServerHandle>,
            Arc::clone(&self.permissions) as Arc<dyn a05777mc_plugin::PermissionProvider>,
            self.bungee.clone(),
            Arc::clone(&self.services),
        )
    }

    fn tab_complete(&self, sender: CommandSender, line: &str) -> Vec<String> {
        self.commands.tab_complete_with_services(
            sender,
            line,
            Arc::clone(&self.server) as Arc<dyn ServerHandle>,
            Arc::clone(&self.permissions) as Arc<dyn a05777mc_plugin::PermissionProvider>,
            self.bungee.clone(),
            Arc::clone(&self.services),
        )
    }

    fn player_messages_plain(&self, uuid: Uuid) -> Vec<String> {
        self.server
            .sent_messages()
            .into_iter()
            .filter(|(u, _)| *u == uuid)
            .map(|(_, c)| c.to_plain_text())
            .collect()
    }

    fn console_messages_plain(&self) -> Vec<String> {
        self.server
            .console_messages()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect()
    }

    fn api(&self) -> Arc<dyn ModerationApi> {
        self.services
            .get::<Arc<dyn ModerationApi>>()
            .expect("ModerationApi service must be registered")
    }
}

fn player_sender(uuid: Uuid, name: &str) -> CommandSender {
    CommandSender::Player {
        uuid,
        name: name.to_string(),
    }
}

// ---- Tests ----

#[test]
fn plugin_lifecycle_service_registration_and_config_files_load() {
    let h = TestHarness::new(ServerLanguage::En);
    assert_eq!(h.plugin.metadata().id, "a05777mc-moderation");
    assert_eq!(h.plugin.metadata().name, "Moderation");
    assert_eq!(REPORT_GUI_WINDOW_ID, 80);

    // Service must be registered on enable.
    let api = h.api();
    assert_eq!(api.open_reports_count(), 0);

    // Disable removes service & persists cleanly.
    h.plugin.on_disable(&h.ctx).expect("on_disable");
    assert!(h.services.get::<Arc<dyn ModerationApi>>().is_none());
    assert!(h.data_path.is_file());

    // Shipped config files in repo root must parse cleanly.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let zh_cfg = ModerationConfig::load_or_default(
        &workspace_root.join("config/moderation.toml"),
        ServerLanguage::Zh,
    )
    .expect("config/moderation.toml must parse");
    assert!(zh_cfg.enabled);
    assert_eq!(zh_cfg.report_cooldown_secs, 60);
    assert_eq!(zh_cfg.max_history_entries, 2000);
    assert_eq!(zh_cfg.max_closed_reports, 1000);

    let en_cfg = ModerationConfig::load_or_default(
        &workspace_root.join("config/moderation.en.toml"),
        ServerLanguage::En,
    )
    .expect("config/moderation.en.toml must parse");
    assert!(en_cfg.enabled);
    assert_eq!(en_cfg.report_cooldown_secs, 60);
    assert_eq!(en_cfg.max_history_entries, 2000);
    assert_eq!(en_cfg.max_closed_reports, 1000);
}

#[test]
fn mute_chat_blocking_expiry_and_unmute_flow() {
    let h = TestHarness::new(ServerLanguage::En);
    let staff = h.add_player("StaffMod", "lobby");
    let alice = h.add_player("Alice", "lobby");
    h.permissions.grant_permission(staff, PERM_MUTE);

    // Non-permitted player cannot run /mute.
    assert_eq!(
        h.dispatch(player_sender(alice, "Alice"), "/mute StaffMod 10m"),
        CommandDispatchResult::NoPermission(PERM_MUTE.to_string())
    );

    // Staff mutes Alice for 10m with custom reason.
    assert_eq!(
        h.dispatch(
            player_sender(staff, "StaffMod"),
            "/mute Alice 10m Flooding chat"
        ),
        CommandDispatchResult::Executed
    );

    // ModerationApi reflects active mute and Alice received immediate mute notification.
    let snap = h.api().active_mute(alice).expect("Alice must be muted");
    assert_eq!(snap.reason, "Flooding chat");
    assert_eq!(snap.issued_by, "StaffMod");
    assert_eq!(snap.expires_unix_secs, Some(1_700_000_600));
    assert!(h
        .player_messages_plain(alice)
        .iter()
        .any(|m| m.contains("muted") && m.contains("10m") && m.contains("Flooding chat")));

    // /mutelist includes Alice.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mutelist"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .console_messages_plain()
        .iter()
        .any(|m| m.contains("Alice") && m.contains("Flooding chat")));

    // PlayerChatEvent is cancelled and sends remaining duration & reason.
    h.plugin.runtime().set_clock_for_test(Some(1_700_000_120)); // 8m remaining
    let mut chat = PlayerChatEvent {
        uuid: alice,
        username: "Alice".to_string(),
        message: "hello!".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut chat);
    assert!(chat.cancelled);
    assert!(h
        .player_messages_plain(alice)
        .last()
        .expect("mute chat notice")
        .contains("8m"));

    // Advance clock past expiry -> auto-pruned and chat allowed!
    h.plugin.runtime().set_clock_for_test(Some(1_700_000_601));
    assert!(h.api().active_mute(alice).is_none());
    let mut chat_after = PlayerChatEvent {
        uuid: alice,
        username: "Alice".to_string(),
        message: "I can talk again!".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut chat_after);
    assert!(!chat_after.cancelled);

    // Omitting duration treats 2nd+ args as reason with permanent mute.
    assert_eq!(
        h.dispatch(
            player_sender(staff, "StaffMod"),
            "/mute Alice Abusive language"
        ),
        CommandDispatchResult::Executed
    );
    let perm_snap = h.api().active_mute(alice).expect("perm mute");
    assert_eq!(perm_snap.expires_unix_secs, None);
    assert_eq!(perm_snap.reason, "Abusive language");

    // /unmute removes mute and notifies online player.
    assert_eq!(
        h.dispatch(player_sender(staff, "StaffMod"), "/unmute Alice"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_mute(alice).is_none());
    assert!(h
        .player_messages_plain(alice)
        .last()
        .expect("unmute notice")
        .contains("unmuted"));
}

#[test]
fn mute_offline_username_and_uuid_rebind_on_join() {
    let h = TestHarness::new(ServerLanguage::Zh);

    // Mute never-seen offline username.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mute OfflineSpammer 30m 广告刷屏"),
        CommandDispatchResult::Executed
    );
    // Player later joins with an online-mode UUID distinct from offline_uuid.
    let real_uuid = Uuid::new_v4();
    let mut join = PlayerJoinEvent {
        uuid: real_uuid,
        username: "OfflineSpammer".to_string(),
        join_message: None,
    };
    h.events.fire(&mut join);

    // Mute must now resolve directly under their real UUID!
    let snap = h
        .api()
        .active_mute(real_uuid)
        .expect("inferred mute must rebind on join");
    assert_eq!(snap.reason, "广告刷屏");

    // Also test muting & unmuting directly by UUID string.
    let other_uuid = Uuid::new_v4();
    assert_eq!(
        h.dispatch(
            CommandSender::Console,
            &format!("/mute {other_uuid} 5m UUID mute")
        ),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_mute(other_uuid).is_some());
    assert_eq!(
        h.dispatch(CommandSender::Console, &format!("/unmute {other_uuid}")),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_mute(other_uuid).is_none());
}

#[test]
fn tempban_kick_prelogin_expiry_untempban_and_unban_sync() {
    let h = TestHarness::new(ServerLanguage::En);
    let op_staff = h.add_player("AdminOp", "lobby");
    let regular = h.add_player("RegularUser", "lobby");
    let griefer = h.add_player("Griefer", "bw_arena_1");
    h.permissions.add_op(op_staff);

    // Permanent keyword must be rejected by /tempban.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban Griefer perm Bad"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_tempban(Some(griefer), Some("Griefer")).is_none());

    // Valid compound duration tempban kicks online player immediately with remaining duration & reason.
    assert_eq!(
        h.dispatch(
            player_sender(op_staff, "AdminOp"),
            "/tempban Griefer 2d3h15m Fly hacking"
        ),
        CommandDispatchResult::Executed
    );
    let kicks = h.server.kicks();
    assert_eq!(kicks.len(), 1);
    assert_eq!(kicks[0].0, griefer);
    let kick_text = kicks[0].1.to_plain_text();
    assert!(kick_text.contains("2d 3h 15m"), "kick text: {kick_text}");
    assert!(kick_text.contains("Fly hacking"), "kick text: {kick_text}");

    // /tempbanlist shows Griefer.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempbanlist"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .console_messages_plain()
        .iter()
        .any(|m| m.contains("Griefer") && m.contains("Fly hacking")));

    // PlayerPreLoginEvent disallows reconnect (even with different casing) with remaining time.
    h.plugin
        .runtime()
        .set_clock_for_test(Some(1_700_000_000 + 3_600)); // 1h elapsed -> 2d 2h 15m left
    let mut prelogin = PlayerPreLoginEvent {
        profile: GameProfile::new(griefer, "griefer"),
        remote_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        bungee_forwarded: false,
        kick_reason: None,
        cancelled: false,
    };
    h.events.fire(&mut prelogin);
    assert!(prelogin.cancelled);
    let pre_msg = prelogin
        .kick_reason
        .as_ref()
        .expect("kick_reason")
        .to_plain_text();
    assert!(pre_msg.contains("2d 2h 15m"), "prelogin msg: {pre_msg}");
    assert!(pre_msg.contains("Fly hacking"), "prelogin msg: {pre_msg}");

    // Command preprocess MUST NOT prematurely delete tempbans (core `UnbanCommand::execute`
    // calls `ModerationApi::remove_tempban_by_target` AFTER checking `a05777mc.command.unban`!).
    let mut unpriv_cmd = PlayerCommandPreprocessEvent {
        uuid: regular,
        username: "RegularUser".to_string(),
        command_line: "/unban Griefer".to_string(),
        cancelled: false,
    };
    h.events.fire(&mut unpriv_cmd);
    assert!(h.api().active_tempban(Some(griefer), Some("Griefer")).is_some());

    let mut op_unban_preprocess = PlayerCommandPreprocessEvent {
        uuid: op_staff,
        username: "AdminOp".to_string(),
        command_line: "/unban Griefer".to_string(),
        cancelled: false,
    };
    h.events.fire(&mut op_unban_preprocess);
    assert!(
        h.api().active_tempban(Some(griefer), Some("Griefer")).is_some(),
        "preprocess must not remove tempban before core UnbanCommand executes"
    );

    // Core `UnbanCommand::execute` removes the tempban via `ModerationApi::remove_tempban_by_target`.
    assert!(h.api().remove_tempban_by_target("Griefer"));
    assert!(!h.api().remove_tempban_by_target("Griefer"));
    assert!(h.api().active_tempban(Some(griefer), Some("Griefer")).is_none());

    // Re-tempban for 60s and verify automatic expiry clears pre-login block.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban Griefer 60s Short ban"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_tempban(Some(griefer), Some("Griefer")).is_some());

    h.plugin
        .runtime()
        .set_clock_for_test(Some(1_700_000_000 + 3_600 + 61));
    let mut prelogin_after = PlayerPreLoginEvent {
        profile: GameProfile::new(griefer, "Griefer"),
        remote_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
        bungee_forwarded: false,
        kick_reason: None,
        cancelled: false,
    };
    h.events.fire(&mut prelogin_after);
    assert!(!prelogin_after.cancelled);
    assert!(prelogin_after.kick_reason.is_none());

    // Test `/pardon-temp` alias and `ModerationApi::remove_tempban_by_target`.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban OfflineBad 1d Griefing"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().remove_tempban_by_target("offlinebad"));
    assert!(!h.api().remove_tempban_by_target("offlinebad"));

    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban OfflineBad2 1d Griefing"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.dispatch(CommandSender::Console, "/pardon-temp OfflineBad2"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_tempban(None, Some("OfflineBad2")).is_none());
}

#[test]
fn report_gui_cooldown_staff_alert_replay_autolock_and_reports_workflow() {
    let h = TestHarness::new(ServerLanguage::En);
    let replay = Arc::new(MockReplay::default());
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let reporter = h.add_player("Reporter", "duels_1");
    let suspect = h.add_player("Suspect", "duels_1");
    let staff = h.add_player("ModStaff", "bw_lobby");
    let bystander = h.add_player("Bystander", "bw_lobby");
    h.permissions.grant_permission(staff, PERM_STAFF);

    // Seed an active replay for Suspect.
    replay
        .active
        .lock()
        .insert(suspect, "duels-20270101-001".to_string());

    // Self-report is blocked.
    assert_eq!(
        h.dispatch(player_sender(reporter, "Reporter"), "/report Reporter"),
        CommandDispatchResult::Executed
    );
    assert!(h.server.opened_guis().is_empty());
    assert!(h
        .player_messages_plain(reporter)
        .last()
        .unwrap()
        .contains("cannot report yourself"));

    // Unknown offline player is blocked.
    assert_eq!(
        h.dispatch(player_sender(reporter, "Reporter"), "/report GhostPlayer Hacks"),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 0);

    // `/report Suspect` (reason omitted) opens 27-slot GUI window_id = 80 with 6 categories.
    assert_eq!(
        h.dispatch(player_sender(reporter, "Reporter"), "/report Suspect"),
        CommandDispatchResult::Executed
    );
    let guis = h.server.opened_guis();
    assert_eq!(guis.len(), 1);
    assert_eq!(guis[0].uuid, reporter);
    assert_eq!(guis[0].window_id, REPORT_GUI_WINDOW_ID);
    assert_eq!(guis[0].rows, 3);
    assert_eq!(guis[0].items.len(), 6);
    let slot_item_ids: Vec<(usize, i16)> = guis[0]
        .items
        .iter()
        .map(|(slot, stack)| (*slot, stack.item_id))
        .collect();
    assert_eq!(
        slot_item_ids,
        vec![
            (10, 267),
            (11, 288),
            (12, 339),
            (14, 355),
            (15, 331),
            (16, 340),
        ]
    );

    // Clicking empty slot 0 cancels event without submitting or closing.
    let mut empty_click = InventoryClickEvent {
        uuid: reporter,
        window_id: REPORT_GUI_WINDOW_ID,
        slot: 0,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut empty_click);
    assert!(empty_click.cancelled);
    assert_eq!(h.api().open_reports_count(), 0);

    // Clicking slot 10 (Combat Cheat) cancels event, closes window, submits report #1,
    // auto-locks ReplayApi, and alerts online staff!
    let mut combat_click = InventoryClickEvent {
        uuid: reporter,
        window_id: REPORT_GUI_WINDOW_ID,
        slot: 10,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut combat_click);
    assert!(combat_click.cancelled);
    assert!(h
        .server
        .closed_windows()
        .contains(&(reporter, REPORT_GUI_WINDOW_ID)));
    assert_eq!(h.api().open_reports_count(), 1);

    // Duplicate click on same window does NOT double-submit.
    let mut dup_click = InventoryClickEvent {
        uuid: reporter,
        window_id: REPORT_GUI_WINDOW_ID,
        slot: 10,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut dup_click);
    assert!(dup_click.cancelled);
    assert_eq!(h.api().open_reports_count(), 1);

    // Verify ReplayApi::lock_replay was invoked with exact replay ID & report reason!
    let locks = replay.locked_calls.lock().clone();
    assert_eq!(locks.len(), 1);
    assert_eq!(locks[0].0, "duels-20270101-001");
    assert_eq!(locks[0].1, "report #1: Combat Cheat");

    // Verify staff received real-time alert and bystander did NOT.
    let staff_msgs = h.player_messages_plain(staff);
    assert!(
        staff_msgs.iter().any(|m| m.contains("#1")
            && m.contains("Suspect")
            && m.contains("Reporter")
            && m.contains("Combat Cheat")
            && m.contains("duels_1")
            && m.contains("duels-20270101-001")),
        "staff msgs: {staff_msgs:?}"
    );
    assert!(h.player_messages_plain(bystander).is_empty());

    // Anti-spam cooldown blocks immediate second report.
    assert_eq!(
        h.dispatch(
            player_sender(reporter, "Reporter"),
            "/report Suspect Still cheating"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 1);
    assert!(h
        .player_messages_plain(reporter)
        .last()
        .unwrap()
        .contains("cooldown"));

    // Advance clock past 60s cooldown, clear active replay, set latest replay, and disconnect
    // Suspect to verify BOTH recently-seen target support AND `latest_replay_for_player` fallback!
    h.server.remove_player(suspect);
    let mut quit = PlayerQuitEvent {
        uuid: suspect,
        username: "Suspect".to_string(),
        quit_message: None,
    };
    h.events.fire(&mut quit);
    replay.active.lock().clear();
    replay
        .latest
        .lock()
        .insert(suspect, "bedwars-latest-99".to_string());
    h.plugin.runtime().set_clock_for_test(Some(1_700_000_065));

    assert_eq!(
        h.dispatch(
            player_sender(reporter, "Reporter"),
            "/report Suspect Reach hacks"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 2);
    assert_eq!(replay.locked_calls.lock().len(), 2);
    assert_eq!(replay.locked_calls.lock()[1].0, "bedwars-latest-99");
    assert_eq!(replay.locked_calls.lock()[1].1, "report #2: Reach hacks");

    // `/reports` lists newest first (#2 before #1) with replay badges.
    assert_eq!(
        h.dispatch(player_sender(staff, "ModStaff"), "/reports open"),
        CommandDispatchResult::Executed
    );
    let list_msg = h.player_messages_plain(staff).last().unwrap().clone();
    let idx2 = list_msg.find("#2").expect("must contain #2");
    let idx1 = list_msg.find("#1").expect("must contain #1");
    assert!(idx2 < idx1, "newest report must appear first: {list_msg}");
    assert!(list_msg.contains("bedwars-latest-99"));
    assert!(list_msg.contains("duels-20270101-001"));

    // `/reports claim 1`
    assert_eq!(
        h.dispatch(player_sender(staff, "ModStaff"), "/reports claim 1"),
        CommandDispatchResult::Executed
    );
    let r1 = h.plugin.runtime().storage.get_report(1).unwrap();
    assert_eq!(r1.status, ReportStatus::Claimed);
    assert_eq!(r1.handled_by.as_deref(), Some("ModStaff"));

    // `/reports watch 1` invokes ReplayApi::start_watching_replay!
    assert_eq!(
        h.dispatch(player_sender(staff, "ModStaff"), "/reports watch 1"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        *replay.watch_calls.lock(),
        vec![(staff, "duels-20270101-001".to_string())]
    );

    // `/reports close 1 Confirmed killaura`
    assert_eq!(
        h.dispatch(
            player_sender(staff, "ModStaff"),
            "/reports close 1 Confirmed killaura"
        ),
        CommandDispatchResult::Executed
    );
    let r1_closed = h.plugin.runtime().storage.get_report(1).unwrap();
    assert_eq!(r1_closed.status, ReportStatus::Closed);
    assert_eq!(
        r1_closed.resolution_note.as_deref(),
        Some("Confirmed killaura")
    );
    assert_eq!(h.api().open_reports_count(), 1);

    // Cannot re-claim closed report #1.
    assert_eq!(
        h.dispatch(player_sender(staff, "ModStaff"), "/reports claim 1"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .player_messages_plain(staff)
        .last()
        .unwrap()
        .contains("already closed"));

    // `/reports all` includes closed report #1 with resolution note.
    assert_eq!(
        h.dispatch(player_sender(staff, "ModStaff"), "/reports all"),
        CommandDispatchResult::Executed
    );
    let all_msg = h.player_messages_plain(staff).last().unwrap().clone();
    assert!(all_msg.contains("Confirmed killaura"));
}

#[test]
fn history_command_and_aliases_show_full_punishments_and_reports() {
    let h = TestHarness::new(ServerLanguage::En);
    let staff = h.add_player("Staff", "lobby");
    let _target = h.add_player("Troublemaker", "lobby");
    let reporter = h.add_player("GoodPlayer", "lobby");
    h.permissions.grant_permission(staff, PERM_MUTE);
    h.permissions.grant_permission(staff, PERM_TEMPBAN);
    h.permissions.grant_permission(staff, PERM_HISTORY);
    h.permissions.grant_permission(staff, PERM_STAFF);

    assert_eq!(
        h.dispatch(player_sender(staff, "Staff"), "/mute Troublemaker 1h Caps"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.dispatch(
            player_sender(reporter, "GoodPlayer"),
            "/report Troublemaker Toxicity"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.dispatch(
            player_sender(staff, "Staff"),
            "/tempban Troublemaker 2d Griefing"
        ),
        CommandDispatchResult::Executed
    );

    // Query via `/history`, `/checkpunish`, and `/punishments`.
    for cmd in [
        "/history Troublemaker",
        "/checkpunish Troublemaker",
        "/punishments Troublemaker",
    ] {
        assert_eq!(
            h.dispatch(player_sender(staff, "Staff"), cmd),
            CommandDispatchResult::Executed
        );
        let reply = h.player_messages_plain(staff).last().unwrap().clone();
        assert!(reply.contains("Active Mute"), "reply: {reply}");
        assert!(reply.contains("Active TempBan"), "reply: {reply}");
        assert!(reply.contains("Caps"), "reply: {reply}");
        assert!(reply.contains("Griefing"), "reply: {reply}");
        assert!(reply.contains("Toxicity"), "reply: {reply}");
        assert!(reply.contains("GoodPlayer"), "reply: {reply}");
    }

    // Also verify `/history GoodPlayer` shows Reports Submitted.
    assert_eq!(
        h.dispatch(player_sender(staff, "Staff"), "/history GoodPlayer"),
        CommandDispatchResult::Executed
    );
    let rep_hist = h.player_messages_plain(staff).last().unwrap().clone();
    assert!(rep_hist.contains("Reports Submitted (1)"), "reply: {rep_hist}");
    assert!(rep_hist.contains("Troublemaker"), "reply: {rep_hist}");
}

#[test]
fn auth_lock_guard_blocks_report_command_gui_and_watch() {
    let h = TestHarness::new(ServerLanguage::En);
    let auth = Arc::new(MockAuth::default());
    let replay = Arc::new(MockReplay::default());
    h.services.register(Arc::clone(&auth) as Arc<dyn AuthApi>);
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);

    let locked_player = h.add_player("Unauthed", "lobby");
    let suspect = h.add_player("Suspect", "lobby");
    let authed_reporter = h.add_player("Authed", "lobby");
    h.permissions.grant_permission(locked_player, PERM_STAFF);

    // First submit a real report while authed so report #1 exists with replay.
    replay
        .active
        .lock()
        .insert(suspect, "replay-auth-test".to_string());
    assert_eq!(
        h.dispatch(
            player_sender(authed_reporter, "Authed"),
            "/report Suspect Hacking"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 1);

    // Open GUI while unlocked, then lock player before click -> click must be rejected!
    assert!(h.api().open_report_gui(h.server.as_ref(), locked_player, "Suspect"));
    auth.set_locked(locked_player, true);

    let mut locked_click = InventoryClickEvent {
        uuid: locked_player,
        window_id: REPORT_GUI_WINDOW_ID,
        slot: 10,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut locked_click);
    assert!(locked_click.cancelled);
    assert!(h
        .server
        .closed_windows()
        .contains(&(locked_player, REPORT_GUI_WINDOW_ID)));
    assert_eq!(h.api().open_reports_count(), 1);

    // Locked player cannot invoke `/report`, `ModerationApi::open_report_gui`, or `/reports watch`.
    assert_eq!(
        h.dispatch(
            player_sender(locked_player, "Unauthed"),
            "/report Suspect Spam"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 1);
    assert!(!h
        .api()
        .open_report_gui(h.server.as_ref(), locked_player, "Suspect"));

    assert_eq!(
        h.dispatch(player_sender(locked_player, "Unauthed"), "/reports watch 1"),
        CommandDispatchResult::Executed
    );
    assert!(replay.watch_calls.lock().is_empty());

    // Defense-in-depth: an unauthenticated player MUST also be blocked even if `is_locked` is false.
    struct UnauthedNotLockedAuth;
    impl AuthApi for UnauthedNotLockedAuth {
        fn is_authenticated(&self, _uuid: Uuid) -> bool {
            false
        }
        fn is_locked(&self, _uuid: Uuid) -> bool {
            false
        }
        fn is_registered(&self, _username: &str) -> bool {
            true
        }
    }
    h.services
        .register(Arc::new(UnauthedNotLockedAuth) as Arc<dyn AuthApi>);
    assert!(ModerationRuntime::is_auth_locked(&h.services, locked_player));
    assert_eq!(
        h.dispatch(
            player_sender(locked_player, "Unauthed"),
            "/report Suspect UnauthedOnly"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 1);
    assert!(!h
        .api()
        .open_report_gui(h.server.as_ref(), locked_player, "Suspect"));
    assert_eq!(
        h.dispatch(player_sender(locked_player, "Unauthed"), "/reports watch 1"),
        CommandDispatchResult::Executed
    );
    assert!(replay.watch_calls.lock().is_empty());
}

#[test]
fn atomic_persistence_round_trip_and_retention_caps() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cfg_path = tmp.path().join("moderation.toml");
    let data_path = tmp.path().join("moderation.json");
    std::fs::write(
        &cfg_path,
        r#"
enabled = true
report_cooldown_secs = 0
max_history_entries = 12
max_closed_reports = 10
"#,
    )
    .expect("write cfg");

    let suspect_uuid;
    {
        let h = TestHarness::with_paths(cfg_path.clone(), data_path.clone(), ServerLanguage::Zh);
        let staff = h.add_player("Admin", "lobby");
        let suspect = h.add_player("TargetUser", "duels_1");
        let reporter = h.add_player("Reporter1", "duels_1");
        suspect_uuid = suspect;
        h.permissions.add_op(staff);

        // Apply mute + tempban + multiple history entries to test capping (cap = 12).
        for i in 0..15 {
            assert_eq!(
                h.dispatch(
                    CommandSender::Console,
                    &format!("/mute TargetUser 1h Reason-{i}")
                ),
                CommandDispatchResult::Executed
            );
        }
        assert_eq!(h.plugin.runtime().storage.history_count(), 12);

        assert_eq!(
            h.dispatch(CommandSender::Console, "/tempban TargetUser 2d TempBanReason"),
            CommandDispatchResult::Executed
        );

        // Create 12 reports: close 11 of them, leave 1 open -> closed cap (10) keeps open + 10 closed.
        for i in 1..=12 {
            assert_eq!(
                h.dispatch(
                    player_sender(reporter, "Reporter1"),
                    &format!("/report TargetUser Issue {i}")
                ),
                CommandDispatchResult::Executed
            );
            if i <= 11 {
                assert_eq!(
                    h.dispatch(
                        player_sender(staff, "Admin"),
                        &format!("/reports close {i} Done {i}")
                    ),
                    CommandDispatchResult::Executed
                );
            }
        }
        assert_eq!(h.api().open_reports_count(), 1);
        assert_eq!(h.plugin.runtime().storage.closed_reports_count(), 10);

        h.plugin.on_disable(&h.ctx).expect("on_disable");
    }

    // Ensure no `.tmp.*` artifacts remain in directory.
    let leftover_tmps: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(leftover_tmps.is_empty(), "leftover tmp files: {leftover_tmps:?}");

    // Reload from disk in a brand-new plugin instance and verify complete fidelity.
    let h2 = TestHarness::with_paths(cfg_path, data_path, ServerLanguage::Zh);
    let mute = h2
        .api()
        .active_mute(suspect_uuid)
        .expect("mute must survive restart");
    assert_eq!(mute.reason, "Reason-14");
    let ban = h2
        .api()
        .active_tempban(Some(suspect_uuid), Some("TargetUser"))
        .expect("tempban must survive restart");
    assert_eq!(ban.reason, "TempBanReason");
    assert_eq!(h2.api().open_reports_count(), 1);
    assert_eq!(h2.plugin.runtime().storage.closed_reports_count(), 10);
    assert_eq!(h2.plugin.runtime().storage.history_count(), 12);

    // Next allocated report ID must continue strictly monotonically (13, not 1).
    let open = h2.plugin.runtime().storage.list_reports(true);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id, 12);
    assert_eq!(h2.plugin.runtime().storage.allocate_report_id(), 13);
}

#[test]
fn report_gui_close_event_and_tab_completions() {
    let h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", "lobby");
    let bob = h.add_player("Bob", "lobby");
    let staff = h.add_player("Staff", "lobby");
    h.permissions.add_op(staff);

    // Open GUI and close via InventoryCloseEvent -> pending entry cleaned up.
    assert!(h.api().open_report_gui(h.server.as_ref(), alice, "Bob"));
    assert!(h.plugin.runtime().open_report_guis.read().contains_key(&alice));
    let mut close_ev = InventoryCloseEvent {
        uuid: alice,
        window_id: REPORT_GUI_WINDOW_ID,
    };
    h.events.fire(&mut close_ev);
    assert!(!h.plugin.runtime().open_report_guis.read().contains_key(&alice));

    // `/report ` tab completion excludes self ("Alice") and includes "Bob".
    let report_tabs = h.tab_complete(player_sender(alice, "Alice"), "/report ");
    assert!(report_tabs.contains(&"Bob".to_string()));
    assert!(!report_tabs.contains(&"Alice".to_string()));

    // `/mute Bob ` suggests duration presets.
    let mute_dur_tabs = h.tab_complete(player_sender(staff, "Staff"), "/mute Bob ");
    assert!(mute_dur_tabs.contains(&"1h".to_string()));
    assert!(mute_dur_tabs.contains(&"perm".to_string()));

    // `/reports ` suggests subcommands.
    let reports_tabs = h.tab_complete(player_sender(staff, "Staff"), "/reports ");
    for expected in ["open", "all", "claim", "close", "watch"] {
        assert!(reports_tabs.contains(&expected.to_string()));
    }

    // Mute Bob then verify `/unmute ` suggests Bob.
    assert_eq!(
        h.dispatch(player_sender(staff, "Staff"), "/mute Bob 10m Test"),
        CommandDispatchResult::Executed
    );
    let unmute_tabs = h.tab_complete(player_sender(staff, "Staff"), "/unmute ");
    assert_eq!(unmute_tabs, vec!["Bob".to_string()]);
    assert!(bob != alice);
}

#[test]
fn bilingual_zh_gui_categories_pardon_sync_and_watch_error_paths() {
    let h = TestHarness::new(ServerLanguage::Zh);
    let reporter = h.add_player("玩家甲", "bw_arena_2");
    let suspect = h.add_player("玩家乙", "bw_arena_2");
    let staff = h.add_player("管理员", "bw_lobby");
    h.permissions.grant_permission(staff, PERM_STAFF);
    h.permissions.grant_permission(staff, PERM_SERVER_UNBAN);

    // Verify all 6 category slots & Chinese reasons.
    let expected = [
        (10, 267, "疑似战斗作弊", "Combat Cheat"),
        (11, 288, "疑似移动作弊", "Movement Cheat"),
        (12, 339, "辱骂刷屏", "Chat Abuse"),
        (14, 355, "恶意组队", "Cross-Teaming"),
        (15, 331, "利用漏洞", "Bug Abuse"),
        (16, 340, "其他违规", "Other"),
    ];
    for (slot, item_id, zh_reason, en_reason) in expected {
        let cat = report_category_for_slot(slot).expect("valid category slot");
        assert_eq!(cat.item_id(), item_id);
        assert_eq!(cat.reason(ServerLanguage::Zh), zh_reason);
        assert_eq!(cat.reason(ServerLanguage::En), en_reason);
    }
    assert_eq!(report_category_for_slot(13), None);

    // Open GUI in Chinese and click slot 14 (Cross-Teaming / 恶意组队) without ReplayApi registered.
    assert_eq!(
        h.dispatch(player_sender(reporter, "玩家甲"), "/report 玩家乙"),
        CommandDispatchResult::Executed
    );
    let mut click = InventoryClickEvent {
        uuid: reporter,
        window_id: REPORT_GUI_WINDOW_ID,
        slot: 14,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut click);
    assert!(click.cancelled);
    let rep = h.plugin.runtime().storage.get_report(1).expect("report #1");
    assert_eq!(rep.reason, "恶意组队");
    assert_eq!(rep.replay_id, None);

    // `/reports watch 1` reports no attached replay cleanly.
    assert_eq!(
        h.dispatch(player_sender(staff, "管理员"), "/reports watch 1"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .player_messages_plain(staff)
        .last()
        .unwrap()
        .contains("没有关联的回放录像"));

    // Console cannot run `/reports watch`.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/reports watch 1"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .console_messages_plain()
        .last()
        .unwrap()
        .contains("仅限玩家"));

    // Test `/reports watch` when ReplayApi returns Err.
    let replay = Arc::new(MockReplay::default());
    replay
        .active
        .lock()
        .insert(suspect, "bw-replay-err".to_string());
    *replay.watch_error.lock() = Some("arena busy".to_string());
    h.services
        .register(Arc::clone(&replay) as Arc<dyn ReplayApi>);
    h.plugin.runtime().set_clock_for_test(Some(1_700_000_100));
    assert_eq!(
        h.dispatch(player_sender(reporter, "玩家甲"), "/report 玩家乙 疑似卡bug"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.dispatch(player_sender(staff, "管理员"), "/reports watch 2"),
        CommandDispatchResult::Executed
    );
    assert!(h
        .player_messages_plain(staff)
        .last()
        .unwrap()
        .contains("arena busy"));

    // Verify preprocess `/minecraft:pardon` does NOT prematurely delete tempban, while
    // `ModerationApi::remove_tempban_by_target` (invoked by core `UnbanCommand`) clears it cleanly.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban 玩家乙 1h 恶意破坏"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_tempban(Some(suspect), Some("玩家乙")).is_some());
    let mut pardon_ev = PlayerCommandPreprocessEvent {
        uuid: staff,
        username: "管理员".to_string(),
        command_line: "/minecraft:pardon 玩家乙".to_string(),
        cancelled: false,
    };
    h.events.fire(&mut pardon_ev);
    assert!(h.api().active_tempban(Some(suspect), Some("玩家乙")).is_some());
    assert!(h.api().remove_tempban_by_target("玩家乙"));
    assert!(h.api().active_tempban(Some(suspect), Some("玩家乙")).is_none());
}

#[test]
fn periodic_cleanup_timer_and_recent_player_window_expiry() {
    let h = TestHarness::new(ServerLanguage::En);
    let reporter = h.add_player("Reporter", "lobby");
    let leaving = h.add_player("Leaver", "lobby");

    // Apply short 30s mute & 30s tempban.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mute Leaver 30s Spam"),
        CommandDispatchResult::Executed
    );
    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban Leaver 30s Leave"),
        CommandDispatchResult::Executed
    );
    h.server.remove_player(leaving);
    let mut quit = PlayerQuitEvent {
        uuid: leaving,
        username: "Leaver".to_string(),
        quit_message: None,
    };
    h.events.fire(&mut quit);

    // Advance clock past 600s recent window and 30s punishment duration, then fire tick 1200.
    h.plugin.runtime().set_clock_for_test(Some(1_700_000_700));
    h.scheduler.tick(1200, h.server.as_ref());

    // Expired mute & tempban were pruned by scheduled cleanup task.
    assert!(h.api().active_mute(leaving).is_none());
    assert!(h.api().active_tempban(Some(leaving), Some("Leaver")).is_none());

    // Leaver is now outside `recent_player_window_secs` (600s) and can no longer be reported.
    assert_eq!(
        h.dispatch(
            player_sender(reporter, "Reporter"),
            "/report Leaver Late report"
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(h.api().open_reports_count(), 0);
}

#[test]
fn disabled_config_skips_service_and_command_registration() {
    let mut cfg = ModerationConfig::default_for_language(ServerLanguage::En);
    cfg.enabled = false;
    let h = TestHarness::with_config(cfg, ServerLanguage::En);
    assert!(h.services.get::<Arc<dyn ModerationApi>>().is_none());
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mutelist"),
        CommandDispatchResult::UnknownCommand("mutelist".to_string())
    );
}

#[test]
fn chat_mute_runs_at_low_priority_before_normal_routers_and_after_auth_lowest() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", "bw_arena_1");

    let auth_blocks = Arc::new(AtomicBool::new(false));
    let normal_router_delivered = Arc::new(AtomicUsize::new(0));

    // Simulate AuthPlugin blocking unauthenticated chat at EventPriority::Lowest.
    {
        let auth_blocks = Arc::clone(&auth_blocks);
        h.events
            .register::<PlayerChatEvent, _>("test-auth", EventPriority::Lowest, move |ev| {
                if auth_blocks.load(Ordering::SeqCst) {
                    ev.cancelled = true;
                }
            });
    }

    // Simulate BedWars/Duels/Social chat router at EventPriority::Normal.
    {
        let delivered = Arc::clone(&normal_router_delivered);
        h.events
            .register::<PlayerChatEvent, _>("test-router", EventPriority::Normal, move |ev| {
                if !ev.cancelled {
                    delivered.fetch_add(1, Ordering::SeqCst);
                }
            });
    }

    // Mute Alice.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mute Alice 10m Spam"),
        CommandDispatchResult::Executed
    );
    h.server.clear_recorded();

    // Authenticated muted player's chat MUST be cancelled BEFORE Normal routers run!
    let mut ev = PlayerChatEvent {
        uuid: alice,
        username: "Alice".to_string(),
        message: "bypass attempt".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut ev);
    assert!(ev.cancelled);
    assert_eq!(
        normal_router_delivered.load(Ordering::SeqCst),
        0,
        "Normal chat router must never deliver messages from a muted player"
    );
    assert_eq!(h.player_messages_plain(alice).len(), 1);

    // When Auth cancels at Lowest, Moderation (`Low`) sees `ev.cancelled == true` and does not duplicate notices.
    h.server.clear_recorded();
    auth_blocks.store(true, Ordering::SeqCst);
    let mut auth_ev = PlayerChatEvent {
        uuid: alice,
        username: "Alice".to_string(),
        message: "unauthed".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut auth_ev);
    assert!(auth_ev.cancelled);
    assert_eq!(normal_router_delivered.load(Ordering::SeqCst), 0);
    assert!(h.player_messages_plain(alice).is_empty());
}

#[test]
fn report_reason_and_punishments_strip_legacy_formatting_injection() {
    let h = TestHarness::new(ServerLanguage::En);
    let reporter = h.add_player("Reporter", "duels_1");
    let suspect = h.add_player("Suspect", "duels_1");
    let staff = h.add_player("StaffMod", "lobby");
    h.permissions.grant_permission(staff, PERM_STAFF);

    // Player tries to inject red/bold/obfuscated/hex formatting codes into `/report` reason.
    assert_eq!(
        h.dispatch(
            player_sender(reporter, "Reporter"),
            "/report Suspect §c§l[ADMIN] Fake §kAlert §x§f§f§0§0§0§0Killaura §!"
        ),
        CommandDispatchResult::Executed
    );

    let rec = h.plugin.runtime().storage.get_report(1).expect("report #1");
    assert!(!rec.reason.contains('§'), "stored reason must strip §: {}", rec.reason);
    assert_eq!(rec.reason, "[ADMIN] Fake Alert Killaura !");

    // Staff alert must NOT contain any injected formatting on the reason component.
    let staff_alert = h
        .server
        .sent_messages()
        .into_iter()
        .filter(|(u, _)| *u == staff)
        .map(|(_, c)| c)
        .next_back()
        .expect("staff must receive alert");
    let plain = staff_alert.to_plain_text();
    assert!(plain.contains("[ADMIN] Fake Alert Killaura !"), "plain: {plain}");
    assert!(!plain.contains('§'));

    // Even if a legacy persisted ReportRecord somehow contains `§` codes, `report_staff_alert`
    // strips them and renders the reason via `ChatComponent::text` (white, non-bold, non-obfuscated).
    let mut poisoned = rec.clone();
    poisoned.reason = "§4§l§kINJECTED_FAKE_STAFF".to_string();
    let alert_comp = i18n::report_staff_alert(ServerLanguage::En, &poisoned);
    let reason_child = alert_comp
        .extra
        .iter()
        .find(|c| c.text.as_deref() == Some("INJECTED_FAKE_STAFF"))
        .expect("reason must be rendered as dedicated plain ChatComponent::text child");
    assert_eq!(reason_child.color, Some(ChatColor::White));
    assert_eq!(reason_child.bold, None);
    assert_eq!(reason_child.obfuscated, None);

    // Mute and tempban reasons also strip `§` formatting codes.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mute Suspect 10m §4§lBad §rWords"),
        CommandDispatchResult::Executed
    );
    let mute = h.api().active_mute(suspect).expect("mute");
    assert_eq!(mute.reason, "Bad Words");
    assert!(!mute.reason.contains('§'));

    assert_eq!(
        h.dispatch(CommandSender::Console, "/tempban Suspect 1h §c§nFly§rHack"),
        CommandDispatchResult::Executed
    );
    let ban = h
        .api()
        .active_tempban(Some(suspect), Some("Suspect"))
        .expect("tempban");
    assert_eq!(ban.reason, "FlyHack");
    assert!(!ban.reason.contains('§'));
}

#[test]
fn world_change_clears_open_report_gui_state() {
    let h = TestHarness::new(ServerLanguage::En);
    let alice = h.add_player("Alice", "lobby");
    let _bob = h.add_player("Bob", "lobby");

    assert!(h.api().open_report_gui(h.server.as_ref(), alice, "Bob"));
    assert!(h.plugin.runtime().open_report_guis.read().contains_key(&alice));

    let mut wc = PlayerWorldChangeEvent {
        uuid: alice,
        from_world: "lobby".to_string(),
        to_world: "bw_arena_1".to_string(),
    };
    h.events.fire(&mut wc);

    assert!(
        !h.plugin.runtime().open_report_guis.read().contains_key(&alice),
        "PlayerWorldChangeEvent must clear open_report_guis"
    );

    // Subsequent stale click on window 80 must NOT submit a report.
    let mut stale_click = InventoryClickEvent {
        uuid: alice,
        window_id: REPORT_GUI_WINDOW_ID,
        slot: SLOT_COMBAT_CHEAT as i16,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    h.events.fire(&mut stale_click);
    assert!(stale_click.cancelled);
    assert_eq!(h.api().open_reports_count(), 0);
}

#[test]
fn offline_mode_username_case_variant_cannot_bypass_mute() {
    let h = TestHarness::new(ServerLanguage::En);
    let steve_upper = h.add_player("Steve", "lobby");
    let steve_lower = offline_uuid("steve");
    assert_ne!(
        steve_upper, steve_lower,
        "offline_uuid must differ across case variants"
    );

    // Mute online `Steve` (inferred_uuid == false).
    assert_eq!(
        h.dispatch(CommandSender::Console, "/mute Steve 30m Spamming"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_mute(steve_upper).is_some());

    // `Steve` disconnects; `steve` (lowercase, distinct offline UUID) connects!
    h.server.remove_player(steve_upper);

    // Even BEFORE PlayerJoinEvent fires, `active_mute_for_chat` must block `steve`!
    let now = h.plugin.runtime().now_unix_secs();
    assert!(
        h.plugin
            .runtime()
            .storage
            .active_mute_for_chat(steve_lower, "steve", now)
            .is_some(),
        "active_mute_for_chat must catch offline-mode case variant `steve`"
    );

    // Add `steve` as an online player (before firing join) -> `ModerationApi::active_mute`
    // must look up their live username from `server` and block `/msg`, `/pc`, `/bw shout`, etc.!
    let mut lower_snap = PlayerSnapshot::new(
        EntityId(205),
        steve_lower,
        "steve",
        Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565),
    );
    lower_snap.world = "lobby".to_string();
    h.server.add_player(lower_snap);
    let snap = h
        .api()
        .active_mute(steve_lower)
        .expect("ModerationApi::active_mute must block case-variant `steve`");
    assert_eq!(snap.reason, "Spamming");

    // Fire `PlayerJoinEvent` + `PlayerChatEvent` for `steve` -> chat MUST be cancelled!
    let mut join = PlayerJoinEvent {
        uuid: steve_lower,
        username: "steve".to_string(),
        join_message: None,
    };
    h.events.fire(&mut join);
    let mut chat = PlayerChatEvent {
        uuid: steve_lower,
        username: "steve".to_string(),
        message: "bypass attempt".to_string(),
        formatted: None,
        cancelled: false,
    };
    h.events.fire(&mut chat);
    assert!(chat.cancelled, "chat from `steve` must be cancelled");

    // Even after `steve` disconnects, known-player mapping keeps `active_mute(steve_lower)` true!
    h.server.remove_player(steve_lower);
    assert!(h.api().active_mute(steve_lower).is_some());

    // `/unmute steve` clears the mute cleanly for both case variants.
    assert_eq!(
        h.dispatch(CommandSender::Console, "/unmute steve"),
        CommandDispatchResult::Executed
    );
    assert!(h.api().active_mute(steve_upper).is_none());
    assert!(h.api().active_mute(steve_lower).is_none());
}

#[test]
fn bilingual_command_descriptions_and_localized_unban_audit_note() {
    let expected_cmds = [
        "mute",
        "unmute",
        "mutelist",
        "tempban",
        "untempban",
        "tempbanlist",
        "history",
        "report",
        "reports",
    ];

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let h = TestHarness::new(lang);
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

        // Verify `ModerationApi::remove_tempban_by_target` uses localized `/unban` audit reason.
        assert_eq!(
            h.dispatch(CommandSender::Console, "/tempban TargetUser 1h Hacking"),
            CommandDispatchResult::Executed
        );
        assert!(h.api().remove_tempban_by_target("TargetUser"));
        let hist = h.plugin.runtime().lookup_history(h.server.as_ref(), "TargetUser");
        let untempban_entry = hist
            .punishments
            .iter()
            .find(|e| e.kind == PunishmentKind::UnTempBan)
            .expect("UnTempBan history entry must exist");
        if lang.is_en() {
            assert_eq!(untempban_entry.reason, "Removed via /unban");
        } else {
            assert_eq!(untempban_entry.reason, "通过 /unban 解除");
        }
    }
}
