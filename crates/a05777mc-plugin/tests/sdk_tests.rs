//! Comprehensive unit/integration tests for `a05777mc-plugin`.

use parking_lot::Mutex;
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    parse_bungee_response, read_utf, resolve_dependencies, write_utf, AnticheatPunishEvent,
    AnticheatViolationEvent, BlockBreakEvent, BungeeApi, BungeeResponse, Cancellable,
    CommandContext, CommandDispatchResult, CommandHandler, CommandRegistry, CommandSender,
    CommandSpec, DamageCause, DefaultPermissionManager, EntityDismountEvent, EventBus,
    EventPriority, InventoryClickEvent, PermissionProvider, PlayerDamageEvent,
    PlayerInteractEntityEvent, PlayerSnapshot, Plugin, PluginContext, PluginManager,
    PluginMetadata, ServerHandle, ServiceRegistry, TaskId, TaskScheduler, BUNGEECORD_CHANNEL,
    PLUGIN_API_VERSION,
};
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, EntityId, GameMode, HologramSpec, ItemStack, Location,
    NpcSpec,
};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

fn test_server() -> (Arc<MockServerHandle>, Arc<dyn ServerHandle>) {
    let mock = Arc::new(MockServerHandle::new());
    let dyn_handle: Arc<dyn ServerHandle> = Arc::clone(&mock) as Arc<dyn ServerHandle>;
    (mock, dyn_handle)
}

#[derive(Clone, Debug)]
struct CustomScoreEvent {
    player: String,
    delta: i32,
    cancelled: bool,
}

impl Cancellable for CustomScoreEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

#[test]
fn event_priority_ordering_and_stability() {
    let bus = EventBus::new();
    let trace = Arc::new(Mutex::new(Vec::<&'static str>::new()));

    let register = |prio: EventPriority, tag: &'static str| {
        let trace = Arc::clone(&trace);
        bus.register_local::<CustomScoreEvent, _>("test-plugin", prio, move |_| {
            trace.lock().push(tag);
        });
    };

    register(EventPriority::Monitor, "monitor");
    register(EventPriority::Normal, "normal-1");
    register(EventPriority::High, "high");
    register(EventPriority::Lowest, "lowest");
    register(EventPriority::Normal, "normal-2");
    register(EventPriority::Highest, "highest");
    register(EventPriority::Low, "low");

    let mut ev = CustomScoreEvent {
        player: "Steve".to_string(),
        delta: 10,
        cancelled: false,
    };
    bus.fire_local(&mut ev);

    assert_eq!(
        *trace.lock(),
        vec![
            "lowest",
            "low",
            "normal-1",
            "normal-2",
            "high",
            "highest",
            "monitor",
        ]
    );
}

#[test]
fn event_cancellation_custom_types_and_reentrant_fire() {
    let bus = Arc::new(EventBus::new());
    let observed_in_monitor = Arc::new(AtomicBool::new(false));
    let nested_fired = Arc::new(AtomicBool::new(false));

    bus.register::<BlockBreakEvent, _>("p1", EventPriority::Normal, |ev| {
        if ev.pos.y == 0 {
            ev.set_cancelled(true);
        }
    });

    let obs = Arc::clone(&observed_in_monitor);
    let bus_nested = Arc::clone(&bus);
    bus.register::<BlockBreakEvent, _>("p2", EventPriority::Monitor, move |ev| {
        obs.store(ev.is_cancelled(), Ordering::Relaxed);
        let mut custom = CustomScoreEvent {
            player: "Alex".to_string(),
            delta: 5,
            cancelled: false,
        };
        bus_nested.fire_local(&mut custom);
    });

    let nf = Arc::clone(&nested_fired);
    bus.register_local::<CustomScoreEvent, _>("p2", EventPriority::Normal, move |ev| {
        ev.delta += 3;
        nf.store(true, Ordering::Relaxed);
        assert_eq!(ev.player, "Alex");
    });

    let mut break_ev = BlockBreakEvent {
        uuid: Uuid::new_v4(),
        pos: BlockPos::new(0, 0, 0),
        previous_state: BlockState::new(7, 0),
        cancelled: false,
    };
    bus.fire(&mut break_ev);

    assert!(break_ev.is_cancelled());
    assert!(observed_in_monitor.load(Ordering::Relaxed));
    assert!(nested_fired.load(Ordering::Relaxed));

    // Verify unregister_plugin cleans up only that plugin's listeners
    assert_eq!(bus.total_listeners(), 3);
    assert_eq!(bus.unregister_plugin("p1"), 1);
    assert_eq!(bus.listener_count::<BlockBreakEvent>(), 1);
    assert_eq!(bus.total_listeners(), 2);
}

struct TeleportCommand {
    fail_on_arg: bool,
}

impl CommandHandler for TeleportCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "tp".to_string(),
            aliases: vec!["teleport".to_string()],
            description: "Teleport command".to_string(),
            usage: "/tp <player>".to_string(),
            permission: Some("a05777mc.cmd.tp".to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        if self.fail_on_arg && ctx.args.first().map(String::as_str) == Some("boom") {
            anyhow::bail!("simulated command failure");
        }
        let target = ctx.args.first().map(String::as_str).unwrap_or("spawn");
        ctx.reply(ChatComponent::text(format!("Teleporting to {target}")));
        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        let prefix = ctx.args.first().map(String::as_str).unwrap_or("");
        ["alex", "alice", "bob"]
            .into_iter()
            .filter(|name| name.starts_with(prefix))
            .map(str::to_owned)
            .collect()
    }
}

#[test]
fn command_dispatch_aliases_permissions_and_tab_complete() {
    let (mock, server) = test_server();
    let bungee = BungeeApi::new(Arc::clone(&server));
    let perms = Arc::new(DefaultPermissionManager::new());
    let perms_dyn: Arc<dyn PermissionProvider> =
        Arc::clone(&perms) as Arc<dyn PermissionProvider>;
    let registry = CommandRegistry::new();

    registry.register("core", Arc::new(TeleportCommand { fail_on_arg: true }));
    assert_eq!(registry.list_commands().len(), 1);

    let alice_id = Uuid::new_v4();
    let alice = CommandSender::Player {
        uuid: alice_id,
        name: "Alice".to_string(),
    };

    // Without permission
    assert_eq!(
        registry.dispatch(
            alice.clone(),
            "/tp spawn",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        CommandDispatchResult::NoPermission("a05777mc.cmd.tp".to_string())
    );
    assert!(registry
        .tab_complete(
            alice.clone(),
            "/t",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        )
        .is_empty());

    // Grant wildcard prefix permission
    perms.grant_permission(alice_id, "a05777mc.cmd.*");
    assert_eq!(
        registry.tab_complete(
            alice.clone(),
            "/t",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        vec!["teleport".to_string(), "tp".to_string()]
    );
    assert_eq!(
        registry.tab_complete(
            alice.clone(),
            "/tp al",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        vec!["alex".to_string(), "alice".to_string()]
    );
    assert_eq!(
        registry.tab_complete(
            alice.clone(),
            "/tp ",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        vec!["alex".to_string(), "alice".to_string(), "bob".to_string()]
    );

    // Dispatch via alias
    assert_eq!(
        registry.dispatch(
            alice.clone(),
            "/teleport notch",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(mock.sent_messages().len(), 1);
    assert_eq!(
        mock.sent_messages()[0].1.to_plain_text(),
        "Teleporting to notch"
    );

    // Console is always permitted
    assert_eq!(
        registry.dispatch(
            CommandSender::Console,
            "tp hub",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(mock.console_messages().len(), 1);
    assert_eq!(
        mock.console_messages()[0].to_plain_text(),
        "Teleporting to hub"
    );

    // Error & unknown command
    assert_eq!(
        registry.dispatch(
            CommandSender::Console,
            "/tp boom",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        ),
        CommandDispatchResult::Error("simulated command failure".to_string())
    );
    assert_eq!(
        registry.dispatch(
            CommandSender::Console,
            "/doesnotexist",
            Arc::clone(&server),
            Arc::clone(&perms_dyn),
            bungee,
        ),
        CommandDispatchResult::UnknownCommand("doesnotexist".to_string())
    );

    // Unregister plugin removes command and alias
    assert_eq!(registry.unregister_plugin("core"), 1);
    assert!(registry.list_commands().is_empty());
}

#[test]
fn permission_manager_wildcards_and_ops() {
    let perms = DefaultPermissionManager::new();
    let player = Uuid::new_v4();

    assert!(perms.has_permission(&CommandSender::Console, "anything.at.all"));
    assert!(!perms.player_has_permission(player, "a05777mc.admin.kick"));

    perms.grant_permission(player, "a05777mc.admin.*");
    assert!(perms.player_has_permission(player, "a05777mc.admin.kick"));
    assert!(perms.player_has_permission(player, "a05777mc.admin.ban.temp"));
    assert!(!perms.player_has_permission(player, "a05777mc.admin_extra.foo"));
    assert!(!perms.player_has_permission(player, "a05777mc.chat"));

    perms.revoke_permission(player, "a05777mc.admin.*");
    assert!(!perms.player_has_permission(player, "a05777mc.admin.kick"));

    perms.add_op(player);
    assert!(perms.is_op(player));
    assert!(perms.player_has_permission(player, "literally.anything"));
    perms.remove_op(player);
    assert!(!perms.player_has_permission(player, "literally.anything"));

    perms.grant_permission(player, "*");
    assert!(perms.player_has_permission(player, "literally.anything"));
}

#[test]
fn scheduler_delayed_repeating_cancel_and_reentrant_no_deadlock() {
    let (mock, _server) = test_server();
    let scheduler = Arc::new(TaskScheduler::new());

    let oneshot_hits = Arc::new(AtomicUsize::new(0));
    let oh = Arc::clone(&oneshot_hits);
    let sched_clone = Arc::clone(&scheduler);
    let child_hits = Arc::new(AtomicUsize::new(0));
    let ch = Arc::clone(&child_hits);

    // Re-entrant scheduling inside a running task must not deadlock
    scheduler.run_later("p1", 5, move |_| {
        oh.fetch_add(1, Ordering::Relaxed);
        let ch2 = Arc::clone(&ch);
        sched_clone.run_later("p1", 2, move |_| {
            ch2.fetch_add(1, Ordering::Relaxed);
        });
    });

    // Self-cancelling repeating timer
    let timer_hits = Arc::new(AtomicUsize::new(0));
    let th = Arc::clone(&timer_hits);
    let sched_timer = Arc::clone(&scheduler);
    let timer_id_slot: Arc<Mutex<Option<TaskId>>> = Arc::new(Mutex::new(None));
    let slot_clone = Arc::clone(&timer_id_slot);

    let tid = scheduler.run_timer("p1", 3, 4, move |_| {
        let count = th.fetch_add(1, Ordering::Relaxed) + 1;
        if count >= 2 {
            if let Some(id) = *slot_clone.lock() {
                assert!(sched_timer.cancel(id));
            }
        }
    });
    *timer_id_slot.lock() = Some(tid);

    // Cancelled before firing
    let never_hits = Arc::new(AtomicUsize::new(0));
    let nh = Arc::clone(&never_hits);
    let cancelled_id = scheduler.run_later("p2", 1, move |_| {
        nh.fetch_add(1, Ordering::Relaxed);
    });
    assert!(scheduler.cancel(cancelled_id));

    for tick in 0..=15 {
        scheduler.tick(tick, mock.as_ref());
    }

    assert_eq!(oneshot_hits.load(Ordering::Relaxed), 1);
    assert_eq!(child_hits.load(Ordering::Relaxed), 1);
    assert_eq!(timer_hits.load(Ordering::Relaxed), 2);
    assert_eq!(never_hits.load(Ordering::Relaxed), 0);
    assert_eq!(scheduler.pending_count(), 0);
}

#[test]
fn bungee_api_wire_bytes_and_response_parsing() {
    let (mock, server) = test_server();
    let bungee = BungeeApi::new(Arc::clone(&server));
    let player = Uuid::new_v4();

    bungee.connect_player(player, "lobby").unwrap();
    bungee.connect_other(player, "Notch", "survival").unwrap();
    bungee.request_ip(player).unwrap();
    bungee.request_player_count(player, "ALL").unwrap();
    bungee.request_player_list(player, "lobby").unwrap();
    bungee.request_servers(player).unwrap();
    bungee.request_current_server(player).unwrap();
    bungee.send_proxy_message(player, "Notch", "Hello!").unwrap();
    bungee
        .forward(player, "ALL", "CustomSub", &[1, 2, 3, 4])
        .unwrap();
    bungee
        .forward_to_player(player, "Steve", "DirectSub", b"hi")
        .unwrap();
    bungee.request_uuid(player).unwrap();
    bungee.request_uuid_other(player, "Notch").unwrap();
    bungee.request_server_ip(player, "lobby").unwrap();
    bungee.kick_proxy_player(player, "Griefer", "Bye").unwrap();

    let msgs = mock.plugin_messages();
    assert_eq!(msgs.len(), 14);
    assert!(msgs.iter().all(|m| m.channel == BUNGEECORD_CHANNEL));

    // Exact Java DataOutputStream.writeUTF bytes for ("Connect", "lobby")
    assert_eq!(
        msgs[0].data,
        vec![
            0x00, 0x07, b'C', b'o', b'n', b'n', b'e', b'c', b't', 0x00, 0x05, b'l', b'o', b'b',
            b'b', b'y'
        ]
    );

    // Exact Forward payload check: writeUTF("Forward"), writeUTF("ALL"), writeUTF("CustomSub"), short(4), [1,2,3,4]
    let mut forward_cursor = msgs[8].data.as_slice();
    assert_eq!(read_utf(&mut forward_cursor).as_deref(), Some("Forward"));
    assert_eq!(read_utf(&mut forward_cursor).as_deref(), Some("ALL"));
    assert_eq!(read_utf(&mut forward_cursor).as_deref(), Some("CustomSub"));
    assert_eq!(forward_cursor, &[0x00, 0x04, 1, 2, 3, 4]);

    // Response parsing round-trips
    let mut ip_bytes = Vec::new();
    write_utf(&mut ip_bytes, "IP").unwrap();
    write_utf(&mut ip_bytes, "203.0.113.5").unwrap();
    ip_bytes.extend_from_slice(&54321i32.to_be_bytes());
    assert_eq!(
        parse_bungee_response(&ip_bytes),
        Some(BungeeResponse::Ip {
            ip: "203.0.113.5".to_string(),
            port: 54321
        })
    );

    let mut count_bytes = Vec::new();
    write_utf(&mut count_bytes, "PlayerCount").unwrap();
    write_utf(&mut count_bytes, "ALL").unwrap();
    count_bytes.extend_from_slice(&42i32.to_be_bytes());
    assert_eq!(
        parse_bungee_response(&count_bytes),
        Some(BungeeResponse::PlayerCount {
            server: "ALL".to_string(),
            count: 42
        })
    );

    let mut plist_bytes = Vec::new();
    write_utf(&mut plist_bytes, "PlayerList").unwrap();
    write_utf(&mut plist_bytes, "lobby").unwrap();
    write_utf(&mut plist_bytes, "Alice, Bob").unwrap();
    assert_eq!(
        parse_bungee_response(&plist_bytes),
        Some(BungeeResponse::PlayerList {
            server: "lobby".to_string(),
            players: vec!["Alice".to_string(), "Bob".to_string()]
        })
    );

    let mut servers_bytes = Vec::new();
    write_utf(&mut servers_bytes, "GetServers").unwrap();
    write_utf(&mut servers_bytes, "lobby, survival").unwrap();
    assert_eq!(
        parse_bungee_response(&servers_bytes),
        Some(BungeeResponse::GetServers(vec![
            "lobby".to_string(),
            "survival".to_string()
        ]))
    );

    let mut server_bytes = Vec::new();
    write_utf(&mut server_bytes, "GetServer").unwrap();
    write_utf(&mut server_bytes, "survival").unwrap();
    assert_eq!(
        parse_bungee_response(&server_bytes),
        Some(BungeeResponse::GetServer("survival".to_string()))
    );

    let mut uuid_bytes = Vec::new();
    write_utf(&mut uuid_bytes, "UUID").unwrap();
    write_utf(&mut uuid_bytes, "b50ad385829d3141a2167e7d7539ba7f").unwrap();
    assert_eq!(
        parse_bungee_response(&uuid_bytes),
        Some(BungeeResponse::Uuid(
            "b50ad385829d3141a2167e7d7539ba7f".to_string()
        ))
    );

    let mut uuid_other_bytes = Vec::new();
    write_utf(&mut uuid_other_bytes, "UUIDOther").unwrap();
    write_utf(&mut uuid_other_bytes, "Notch").unwrap();
    write_utf(&mut uuid_other_bytes, "069a79f444e94726a5befca90e38aaf5").unwrap();
    assert_eq!(
        parse_bungee_response(&uuid_other_bytes),
        Some(BungeeResponse::UuidOther {
            player: "Notch".to_string(),
            uuid: "069a79f444e94726a5befca90e38aaf5".to_string()
        })
    );

    let mut server_ip_bytes = Vec::new();
    write_utf(&mut server_ip_bytes, "ServerIP").unwrap();
    write_utf(&mut server_ip_bytes, "lobby").unwrap();
    write_utf(&mut server_ip_bytes, "10.0.0.2").unwrap();
    server_ip_bytes.extend_from_slice(&25566u16.to_be_bytes());
    assert_eq!(
        parse_bungee_response(&server_ip_bytes),
        Some(BungeeResponse::ServerIp {
            server: "lobby".to_string(),
            ip: "10.0.0.2".to_string(),
            port: 25566
        })
    );

    let mut fwd_resp = Vec::new();
    write_utf(&mut fwd_resp, "CustomSub").unwrap();
    fwd_resp.extend_from_slice(&3u16.to_be_bytes());
    fwd_resp.extend_from_slice(b"abc");
    assert_eq!(
        parse_bungee_response(&fwd_resp),
        Some(BungeeResponse::Forwarded {
            subchannel: "CustomSub".to_string(),
            data: b"abc".to_vec()
        })
    );
}

struct RecordingPlugin {
    id: &'static str,
    deps: Vec<String>,
    log: Arc<Mutex<Vec<String>>>,
}

impl Plugin for RecordingPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: self.id.to_string(),
            name: self.id.to_string(),
            version: "1.0.0".to_string(),
            authors: vec![],
            description: String::new(),
            dependencies: self.deps.clone(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_load(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        self.log.lock().push(format!("load:{}", self.id));
        Ok(())
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.log.lock().push(format!("enable:{}", self.id));
        ctx.register_local_listener::<CustomScoreEvent, _>(EventPriority::Normal, |_| {});
        ctx.schedule_later(10, |_| {});
        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        self.log.lock().push(format!("disable:{}", self.id));
        Ok(())
    }
}

#[test]
fn dependency_sort_cycle_detection_and_lifecycle_cleanup() {
    let meta = |id: &str, deps: &[&str]| PluginMetadata {
        id: id.to_string(),
        name: id.to_string(),
        version: "1.0.0".to_string(),
        authors: vec![],
        description: String::new(),
        dependencies: deps.iter().map(|s| (*s).to_string()).collect(),
        api_version: PLUGIN_API_VERSION,
    };

    // Valid topological sort: c -> b -> a
    let order = resolve_dependencies(&[meta("c", &["b"]), meta("b", &["a"]), meta("a", &[])]).unwrap();
    assert_eq!(order, vec!["a", "b", "c"]);

    // Missing dependency
    let missing = resolve_dependencies(&[meta("a", &["missing-lib"])]).unwrap_err();
    assert!(missing.to_string().contains("missing dependency"));

    // Cycle detection
    let cyclic = resolve_dependencies(&[meta("a", &["b"]), meta("b", &["a"])]).unwrap_err();
    assert!(cyclic.to_string().contains("cyclic"));

    // Self cycle
    let self_cycle = resolve_dependencies(&[meta("a", &["a"])]).unwrap_err();
    assert!(self_cycle.to_string().contains("cyclic"));

    // Full PluginManager enable -> reverse disable -> auto cleanup
    let (_mock, server) = test_server();
    let dir = tempfile::tempdir().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let mut manager = PluginManager::new();

    manager
        .register_static(Box::new(RecordingPlugin {
            id: "c",
            deps: vec!["b".to_string()],
            log: Arc::clone(&log),
        }))
        .unwrap();
    manager
        .register_static(Box::new(RecordingPlugin {
            id: "b",
            deps: vec!["a".to_string()],
            log: Arc::clone(&log),
        }))
        .unwrap();
    manager
        .register_static(Box::new(RecordingPlugin {
            id: "a",
            deps: vec![],
            log: Arc::clone(&log),
        }))
        .unwrap();

    manager.enable_all(dir.path(), server).unwrap();
    assert_eq!(manager.events().total_listeners(), 3);
    assert_eq!(manager.scheduler().pending_count(), 3);

    manager.disable_all();
    assert_eq!(manager.events().total_listeners(), 0);
    assert_eq!(manager.scheduler().pending_count(), 0);

    assert_eq!(
        *log.lock(),
        vec![
            "load:a",
            "load:b",
            "load:c",
            "enable:a",
            "enable:b",
            "enable:c",
            "disable:c",
            "disable:b",
            "disable:a",
        ]
    );
}

#[test]
fn mock_server_handle_state_and_queries() {
    let (mock, server) = test_server();
    let uuid = Uuid::new_v4();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));

    let mut snap = PlayerSnapshot::new(
        EntityId(7),
        uuid,
        "Notch",
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
        addr,
    );
    snap.ping = 12;
    mock.add_player(snap);

    assert_eq!(server.online_players().len(), 1);
    assert_eq!(server.get_player_by_name("notch").unwrap().uuid, uuid);
    assert_eq!(server.player_protocol_version(uuid), Some(47));
    assert_eq!(server.player_version_name(uuid).as_deref(), Some("1.8.9"));

    let dest = Location::new(100.5, 70.0, -50.25, 90.0, 0.0, false);
    server.teleport_player(uuid, dest).unwrap();
    server.set_gamemode(uuid, GameMode::Creative).unwrap();
    let updated = server.get_player(uuid).unwrap();
    assert_eq!(updated.location, dest);
    assert_eq!(updated.gamemode, GameMode::Creative);

    let pos = BlockPos::new(1, 64, 1);
    assert_eq!(server.get_block(pos).unwrap(), BlockState::AIR);
    server.set_block(pos, BlockState::new(35, 14)).unwrap();
    assert_eq!(server.get_block(pos).unwrap(), BlockState::new(35, 14));

    // Multi-world, inventory, NPC/hologram, scoreboard, anticheat hooks
    server
        .load_world("bw_lobby", std::path::Path::new("maps/bw_lobby"), "flat")
        .unwrap();
    assert!(server.transfer_player_world(uuid, "bw_lobby", dest));
    assert_eq!(server.player_world(uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(
        server.set_blocks_batch(
            "bw_lobby",
            &[
                (BlockPos::new(0, 64, 0), BlockState::new(1, 0)),
                (BlockPos::new(1, 64, 0), BlockState::new(26, 0)),
            ],
        ),
        2
    );
    assert_eq!(
        server.get_block_in("bw_lobby", BlockPos::new(1, 64, 0)),
        BlockState::new(26, 0)
    );

    assert!(server.give_item(uuid, ItemStack::new(265, 12, 0)));
    assert_eq!(server.get_player_slot(uuid, 36).unwrap().count, 12);
    assert!(server.open_chest_gui(
        uuid,
        1,
        ChatComponent::text("Shop"),
        6,
        vec![(0, ItemStack::new(35, 16, 14))],
    ));
    assert_eq!(mock.opened_guis().len(), 1);

    let npc_id = server.spawn_npc(NpcSpec::new("bw_solo", "Solo", "bw_lobby", dest));
    assert!(mock.active_npcs().contains_key(&npc_id));
    server.update_npc_look(npc_id, 45.0, 10.0);
    assert_eq!(mock.active_npcs()[&npc_id].location.yaw, 45.0);

    let holo_ids = server.spawn_hologram(HologramSpec::new(
        "h1",
        "bw_lobby",
        dest,
        vec!["Line 1".into(), "Line 2".into()],
    ));
    assert_eq!(holo_ids.len(), 2);
    server.update_hologram(&holo_ids, &["Updated 1".into(), "Updated 2".into()]);
    assert_eq!(mock.active_holograms()[&holo_ids[0]], "Updated 1");
    server.despawn_hologram(&holo_ids);
    assert!(mock.active_holograms().is_empty());

    server.set_sidebar_scoreboard(uuid, "BED WARS", &["Line A".into()]);
    assert_eq!(
        mock.sidebar_scoreboard(uuid).unwrap().0,
        "BED WARS".to_string()
    );
    server.damage_player(uuid, 4.0, None, DamageCause::Void);
    assert_eq!(server.get_player(uuid).unwrap().health, 16.0);
    server.anticheat_exempt_ticks(uuid, 40);
    server.anticheat_register_knockback(uuid, 0.5, 0.8, -0.3);
    assert_eq!(mock.anticheat_exemptions().len(), 1);
    assert_eq!(mock.anticheat_knockbacks().len(), 1);

    server.set_world_time(6000);
    assert_eq!(server.world_time(), 6000);
    server.save_world().unwrap();
    assert_eq!(mock.save_count(), 1);
    server.request_shutdown();
    assert!(mock.is_shutdown_requested());
}

#[test]
fn service_registry_and_phase2_events() {
    trait GreetingService: Send + Sync {
        fn greet(&self) -> &'static str;
    }

    struct Greeter;
    impl GreetingService for Greeter {
        fn greet(&self) -> &'static str {
            "hello-service"
        }
    }

    let services = ServiceRegistry::new();
    let svc: Arc<dyn GreetingService> = Arc::new(Greeter);
    services.register_local(svc);
    assert!(services.contains_local::<Arc<dyn GreetingService>>());
    assert_eq!(
        services
            .get_local::<Arc<dyn GreetingService>>()
            .unwrap()
            .greet(),
        "hello-service"
    );

    services.register_local_scoped("temp-plugin", 42_u64);
    assert_eq!(services.get_local::<u64>(), Some(42));
    assert_eq!(services.unregister_plugin("temp-plugin"), 1);
    assert_eq!(services.get_local::<u64>(), None);

    let bus = EventBus::new();
    bus.register::<InventoryClickEvent, _>("p", EventPriority::Normal, |ev| {
        if ev.slot == 10 {
            ev.set_cancelled(true);
        }
    });
    bus.register::<PlayerInteractEntityEvent, _>("p", EventPriority::Normal, |ev| {
        if ev.npc_id.as_deref() == Some("bw_solo") {
            ev.set_cancelled(true);
        }
    });
    bus.register::<PlayerDamageEvent, _>("p", EventPriority::Normal, |ev| {
        if ev.cause == DamageCause::Fall {
            ev.set_cancelled(true);
        }
    });
    bus.register::<AnticheatViolationEvent, _>("p", EventPriority::Normal, |ev| {
        if ev.check_name == "Fly" {
            ev.set_cancelled(true);
        }
    });
    bus.register::<AnticheatPunishEvent, _>("p", EventPriority::Normal, |ev| {
        ev.set_cancelled(true);
    });

    let mut click = InventoryClickEvent {
        uuid: Uuid::new_v4(),
        window_id: 1,
        slot: 10,
        button: 0,
        mode: 0,
        clicked_item: None,
        cancelled: false,
    };
    bus.fire(&mut click);
    assert!(click.is_cancelled());

    let mut interact_npc = PlayerInteractEntityEvent {
        uuid: Uuid::new_v4(),
        target_entity_id: EntityId(1000),
        is_attack: false,
        npc_id: Some("bw_solo".to_string()),
        cancelled: false,
    };
    bus.fire(&mut interact_npc);
    assert!(interact_npc.is_cancelled());

    let mut dmg = PlayerDamageEvent {
        uuid: Uuid::new_v4(),
        attacker: None,
        damage: 5.0,
        cause: DamageCause::Fall,
        cancelled: false,
    };
    bus.fire(&mut dmg);
    assert!(dmg.is_cancelled());

    let mut ac_vl = AnticheatViolationEvent {
        uuid: Uuid::new_v4(),
        username: "Steve".to_string(),
        check_name: "Fly".to_string(),
        vl: 3.0,
        max_vl: 10.0,
        detail: "hover".to_string(),
        cancelled: false,
    };
    bus.fire(&mut ac_vl);
    assert!(ac_vl.is_cancelled());

    let mut ac_pun = AnticheatPunishEvent {
        uuid: Uuid::new_v4(),
        username: "Steve".to_string(),
        check_name: "Fly".to_string(),
        vl: 10.0,
        action: "kick".to_string(),
        cancelled: false,
    };
    bus.fire(&mut ac_pun);
    assert!(ac_pun.is_cancelled());

    bus.register::<EntityDismountEvent, _>("p", EventPriority::Normal, |ev| {
        if ev.passenger_uuid == ev.vehicle_uuid {
            ev.set_cancelled(true);
        }
    });
    let mut dismount = EntityDismountEvent {
        passenger_uuid: Uuid::new_v4(),
        vehicle_uuid: Uuid::new_v4(),
        cancelled: false,
    };
    bus.fire(&mut dismount);
    assert!(!dismount.is_cancelled());
}

#[test]
fn passengers_containers_and_tablist_removal_on_mock_server() {
    let (mock, srv) = test_server();
    let carrier = Uuid::new_v4();
    let passenger = Uuid::new_v4();

    // Passenger mount/query/eject
    assert!(!srv.set_passenger(carrier, carrier));
    assert!(srv.set_passenger(carrier, passenger));
    assert_eq!(srv.get_passenger(carrier), Some(passenger));
    assert_eq!(srv.get_vehicle(passenger), Some(carrier));
    assert_eq!(srv.eject_passenger(carrier), Some(passenger));
    assert_eq!(srv.get_passenger(carrier), None);
    assert_eq!(srv.get_vehicle(passenger), None);

    // Persistent 27-slot world chest + full handling
    let pos = BlockPos::new(10, 64, 10);
    assert!(srv
        .deposit_to_chest("arena_a", pos, ItemStack::new(265, 32, 0))
        .is_ok());
    assert!(srv
        .deposit_to_chest("arena_a", pos, ItemStack::new(265, 32, 0))
        .is_ok());
    assert_eq!(mock.world_chest_contents("arena_a", pos)[0].as_ref().unwrap().count, 64);

    // Fill all remaining 26 slots -> next deposit returns Err
    for _ in 0..26 {
        assert!(srv
            .deposit_to_chest("arena_a", pos, ItemStack::new(265, 64, 0))
            .is_ok());
    }
    let err_rem = srv
        .deposit_to_chest("arena_a", pos, ItemStack::new(265, 5, 0))
        .unwrap_err();
    assert_eq!(err_rem.count, 5);

    // Ender chest deposit + open + clear
    assert!(srv
        .deposit_to_ender_chest(carrier, ItemStack::new(264, 8, 0))
        .is_ok());
    assert!(srv.open_ender_chest(carrier));
    assert!(srv.open_world_chest(carrier, "arena_a", pos));
    assert_eq!(mock.opened_guis().len(), 2);

    srv.clear_world_containers("arena_a");
    srv.clear_player_ender_chest(carrier);
    assert!(mock.world_chest_contents("arena_a", pos).iter().all(Option::is_none));
    assert!(mock.ender_chest_contents(carrier).iter().all(Option::is_none));

    // Bulk replace & take persistent world chest contents (e.g. SkyWars refill & chest break)
    let refill_pos = BlockPos::new(12, 66, -4);
    let pearl = ItemStack::new(368, 2, 0);
    let blocks = ItemStack::new(1, 32, 0);
    srv.set_world_chest_contents(
        "arena_a",
        refill_pos,
        vec![None, Some(pearl.clone()), None, Some(blocks.clone())],
    );
    let contents = mock.world_chest_contents("arena_a", refill_pos);
    assert_eq!(contents.len(), 27);
    assert_eq!(contents[1], Some(pearl.clone()));
    assert_eq!(contents[3], Some(blocks.clone()));
    let taken = srv.take_world_chest_contents("arena_a", refill_pos);
    assert_eq!(taken, vec![Some(pearl), Some(blocks)]);
    assert!(mock
        .world_chest_contents("arena_a", refill_pos)
        .iter()
        .all(Option::is_none));
    assert!(srv.take_world_chest_contents("arena_a", refill_pos).is_empty());

    // Tablist removal
    srv.remove_tablist_team_entry(carrier, "kt_04_newbie", "Alice");
    assert_eq!(
        mock.tablist_team_removals(),
        vec![(carrier, "kt_04_newbie".to_string(), "Alice".to_string())]
    );
}

#[test]
fn plugin_manager_cleans_up_failed_on_enable_and_respects_load_order() {
    struct FailingPlugin;
    impl Plugin for FailingPlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "failing".to_string(),
                name: "Failing".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec![],
                api_version: PLUGIN_API_VERSION,
            }
        }

        fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            ctx.register_listener::<a05777mc_plugin::PlayerJoinEvent, _>(EventPriority::Normal, |_| {});
            ctx.services.register_local_scoped(&ctx.plugin_id, 999u64);
            ctx.schedule_later(1, |_| {});
            anyhow::bail!("simulated enable failure");
        }
    }

    let (_, srv) = test_server();
    let mut pm = PluginManager::new();
    pm.register_static(Box::new(FailingPlugin)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert!(pm.enable_all(dir.path(), srv).is_err());

    // Partial registrations from the failed `on_enable` must all be cleaned up!
    assert_eq!(pm.events().total_listeners(), 0);
    assert!(pm.services().is_empty());
    assert_eq!(pm.scheduler().pending_count(), 0);

    // `load_order` tie-breaking when dependencies allow
    let metas = vec![
        PluginMetadata {
            id: "alpha".to_string(),
            name: "alpha".to_string(),
            version: "1".to_string(),
            authors: vec![],
            description: String::new(),
            dependencies: vec![],
            api_version: PLUGIN_API_VERSION,
        },
        PluginMetadata {
            id: "beta".to_string(),
            name: "beta".to_string(),
            version: "1".to_string(),
            authors: vec![],
            description: String::new(),
            dependencies: vec![],
            api_version: PLUGIN_API_VERSION,
        },
    ];
    let ordered = a05777mc_plugin::resolve_dependencies_with_order(
        &metas,
        &["beta".to_string(), "alpha".to_string()],
    )
    .unwrap();
    assert_eq!(ordered, vec!["beta", "alpha"]);
}

#[test]
fn scheduler_same_tick_cancel_and_panic_isolation() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let (_, srv) = test_server();
    let scheduler = Arc::new(TaskScheduler::new());

    // 1. Same-tick cancellation of both OneShot and Timer
    let ran_cancelled_oneshot = Arc::new(AtomicBool::new(false));
    let ran_cancelled_timer = Arc::new(AtomicBool::new(false));
    let id_cell = Arc::new(parking_lot::Mutex::new(None::<TaskId>));
    let timer_id_cell = Arc::new(parking_lot::Mutex::new(None::<TaskId>));

    let sch_c = Arc::clone(&scheduler);
    let id_c = Arc::clone(&id_cell);
    let tid_c = Arc::clone(&timer_id_cell);
    scheduler.run_later("canceller", 1, move |_| {
        let id = id_c.lock().unwrap();
        assert!(sch_c.cancel(id));
        let tid = tid_c.lock().unwrap();
        assert!(sch_c.cancel(tid));
    });

    let flag1 = Arc::clone(&ran_cancelled_oneshot);
    let cancelled_one = scheduler.run_later("victim", 1, move |_| {
        flag1.store(true, Ordering::SeqCst);
    });
    *id_cell.lock() = Some(cancelled_one);

    let flag2 = Arc::clone(&ran_cancelled_timer);
    let cancelled_tm = scheduler.run_timer("victim", 1, 1, move |_| {
        flag2.store(true, Ordering::SeqCst);
    });
    *timer_id_cell.lock() = Some(cancelled_tm);

    scheduler.tick(1, srv.as_ref());
    assert!(!ran_cancelled_oneshot.load(Ordering::SeqCst));
    assert!(!ran_cancelled_timer.load(Ordering::SeqCst));
    assert_eq!(scheduler.pending_count(), 0);

    // 2. Panic isolation: panicking timer must not drop remaining due tasks or leak pending_count
    let survivor_runs = Arc::new(AtomicUsize::new(0));
    scheduler.run_timer("bad", 2, 1, |_| {
        panic!("intentional plugin timer panic");
    });
    let surv = Arc::clone(&survivor_runs);
    scheduler.run_later("good", 2, move |_| {
        surv.fetch_add(1, Ordering::SeqCst);
    });

    scheduler.tick(3, srv.as_ref());
    assert_eq!(survivor_runs.load(Ordering::SeqCst), 1);
    assert_eq!(scheduler.pending_count(), 0);
}

#[test]
fn command_tab_complete_does_not_leak_restricted_primary_via_alias() {
    struct DummyCmd(CommandSpec);
    impl CommandHandler for DummyCmd {
        fn spec(&self) -> CommandSpec {
            self.0.clone()
        }
        fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
            Ok(())
        }
    }

    let (_, srv) = test_server();
    let reg = CommandRegistry::new();
    let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
    let bungee = BungeeApi::new(Arc::clone(&srv));

    reg.register(
        "admin_plugin",
        Arc::new(DummyCmd(CommandSpec {
            name: "secret".to_string(),
            aliases: vec![],
            description: "Admin only".to_string(),
            usage: "/secret".to_string(),
            permission: Some("admin.secret".to_string()),
        })),
    );
    reg.register(
        "public_plugin",
        Arc::new(DummyCmd(CommandSpec {
            name: "public".to_string(),
            aliases: vec!["secret".to_string()],
            description: "Public".to_string(),
            usage: "/public".to_string(),
            permission: None,
        })),
    );

    let sender = CommandSender::Player {
        uuid: Uuid::new_v4(),
        name: "Guest".to_string(),
    };
    let completions = reg.tab_complete(sender, "/sec", srv, perms, bungee);
    assert!(completions.is_empty());
}

#[test]
fn bungee_write_read_utf_modified_utf8_round_trip() {
    let sample = "hi\0world 🎉";
    let mut buf = Vec::new();
    write_utf(&mut buf, sample).unwrap();
    // NUL encoded as 0xC0 0x80 (not raw 0x00)
    assert!(!buf[2..].contains(&0x00));
    let mut cursor = buf.as_slice();
    assert_eq!(read_utf(&mut cursor).as_deref(), Some(sample));
    assert!(cursor.is_empty());
}

#[test]
fn plugin_manager_release_disabled_instances_preserves_metadata_and_breaks_cycles() {
    struct LeakyPlugin {
        held: Mutex<Option<Arc<dyn ServerHandle>>>,
    }
    impl Plugin for LeakyPlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "leaky".to_string(),
                name: "Leaky".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec![],
                api_version: PLUGIN_API_VERSION,
            }
        }
        fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            *self.held.lock() = Some(Arc::clone(&ctx.server));
            Ok(())
        }
    }

    let srv = Arc::new(MockServerHandle::new());
    let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&srv) as Arc<dyn ServerHandle>;
    let mut pm = PluginManager::new();
    pm.register_static(Box::new(LeakyPlugin {
        held: Mutex::new(None),
    }))
    .unwrap();
    let tmp = std::env::temp_dir().join(format!("a05777mc_pm_retire_{}", Uuid::new_v4()));
    pm.enable_all(&tmp, Arc::clone(&srv_dyn)).unwrap();
    assert!(Arc::strong_count(&srv) >= 3);
    pm.disable_all();
    // LeakyPlugin forgot to clear `held` in on_disable
    assert_eq!(Arc::strong_count(&srv), 3);
    pm.release_disabled_instances();
    assert_eq!(Arc::strong_count(&srv), 2); // LeakyPlugin instance dropped, only srv + srv_dyn remain
    assert_eq!(pm.loaded_metadata().len(), 1);
    assert_eq!(pm.loaded_metadata()[0].id, "leaky");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn reexported_gameplay_events_and_mock_object_apis() {
    use a05777mc_plugin::{PlayerDropItemEvent, PlayerItemConsumeEvent, PlayerShootBowEvent};

    let bus = EventBus::new();
    let uid = Uuid::new_v4();

    bus.register::<PlayerDropItemEvent, _>("bw", EventPriority::Normal, |e| {
        e.set_cancelled(true);
    });
    bus.register::<PlayerItemConsumeEvent, _>("bw", EventPriority::Normal, |e| {
        e.set_cancelled(true);
    });
    bus.register::<PlayerShootBowEvent, _>("bw", EventPriority::Normal, |e| {
        e.set_cancelled(true);
    });

    let mut drop_ev = PlayerDropItemEvent {
        uuid: uid,
        slot: 36,
        item: ItemStack::new(268, 1, 0),
        cancelled: false,
    };
    bus.fire(&mut drop_ev);
    assert!(drop_ev.is_cancelled());

    let mut consume_ev = PlayerItemConsumeEvent {
        uuid: uid,
        slot: 37,
        item: ItemStack::new(373, 1, 8206),
        cancelled: false,
    };
    bus.fire(&mut consume_ev);
    assert!(consume_ev.is_cancelled());

    let mut bow_ev = PlayerShootBowEvent {
        uuid: uid,
        bow: ItemStack::new(261, 1, 0),
        force: 0.9,
        cancelled: false,
    };
    bus.fire(&mut bow_ev);
    assert!(bow_ev.is_cancelled());

    let (mock, srv) = test_server();
    let loc = Location::new(0.5, 65.0, 0.5, 0.0, 0.0, false);
    let tnt_id = srv.spawn_object("world", 50, loc, (0.0, 0.2, 0.0), 0);
    assert_eq!(srv.get_entity_location("world", tnt_id), Some(loc));
    assert_eq!(mock.spawned_objects().len(), 1);
    srv.despawn_entity("world", tnt_id);
    assert!(mock.active_objects().is_empty());
}

#[test]
fn event_bus_prevents_same_dso_local_struct_type_confusion() {
    let bus = EventBus::new();
    let s1_hits = Arc::new(AtomicUsize::new(0));
    let s2_hits = Arc::new(AtomicUsize::new(0));
    let name1: &'static str;
    let size1: usize;
    let align1: usize;

    {
        struct S(u64);
        name1 = std::any::type_name::<S>();
        size1 = std::mem::size_of::<S>();
        align1 = std::mem::align_of::<S>();

        let hits = Arc::clone(&s1_hits);
        bus.register_local::<S, _>("p1", EventPriority::Normal, move |ev| {
            ev.0 = 0xDEAD_BEEF_CAFE_BABE;
            hits.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(bus.listener_count_local::<S>(), 1);
    }

    {
        struct S(&'static u64);
        // Verify this genuinely collides on `(type_name, size, align)` within the same DSO.
        assert_eq!(std::any::type_name::<S>(), name1);
        assert_eq!(std::mem::size_of::<S>(), size1);
        assert_eq!(std::mem::align_of::<S>(), align1);

        // Must NOT match the first `S(u64)` listener!
        assert_eq!(bus.listener_count_local::<S>(), 0);

        static SENTINEL: u64 = 12345;
        let mut ev = S(&SENTINEL);
        bus.fire_local(&mut ev);
        assert_eq!(*ev.0, 12345);
        assert_eq!(s1_hits.load(Ordering::SeqCst), 0);

        // Registering a listener for the second `S(&'static u64)` must coexist cleanly.
        let hits = Arc::clone(&s2_hits);
        bus.register_local::<S, _>("p2", EventPriority::Normal, move |ev| {
            assert_eq!(*ev.0, 12345);
            hits.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(bus.listener_count_local::<S>(), 1);
        assert_eq!(bus.total_listeners(), 2);

        bus.fire_local(&mut ev);
        assert_eq!(s1_hits.load(Ordering::SeqCst), 0);
        assert_eq!(s2_hits.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn service_registry_prevents_same_dso_local_struct_type_confusion() {
    let services = ServiceRegistry::new();
    let name1: &'static str;
    let size1: usize;
    let align1: usize;

    {
        #[derive(Clone)]
        struct S(u64);
        name1 = std::any::type_name::<S>();
        size1 = std::mem::size_of::<S>();
        align1 = std::mem::align_of::<S>();

        services.register_local(S(0xDEAD_BEEF_CAFE_BABE));
        assert!(services.contains_local::<S>());
        assert_eq!(
            services.get_local::<S>().map(|v| v.0),
            Some(0xDEAD_BEEF_CAFE_BABE)
        );
    }

    {
        #[derive(Clone)]
        struct S(&'static u64);
        // Confirm exact `(type_name, size, align)` collision in the same DSO.
        assert_eq!(std::any::type_name::<S>(), name1);
        assert_eq!(std::mem::size_of::<S>(), size1);
        assert_eq!(std::mem::align_of::<S>(), align1);

        // Must NOT confuse with the earlier `S(u64)`!
        assert!(!services.contains_local::<S>());
        assert!(services.get_local::<S>().is_none());
        assert!(!services.remove_local::<S>());

        // Both distinct same-named types must coexist without overwriting each other.
        static VAL: u64 = 777;
        services.register_local(S(&VAL));
        assert_eq!(services.len(), 2);
        assert!(services.contains_local::<S>());
        assert_eq!(*services.get_local::<S>().unwrap().0, 777);
        assert!(services.remove_local::<S>());
        assert_eq!(services.len(), 1);
    }
}

#[test]
fn command_registry_catches_panics_normalizes_names_restores_aliases_and_avoids_lock_in_perms() {
    struct PanicCmd;
    impl CommandHandler for PanicCmd {
        fn spec(&self) -> CommandSpec {
            CommandSpec {
                name: "  BoomCmd  ".to_string(),
                aliases: vec!["  BM  ".to_string(), "boomcmd".to_string(), "bm".to_string(), "".to_string()],
                description: "Panics on execute and tab_complete".to_string(),
                usage: "/boomcmd".to_string(),
                permission: None,
            }
        }
        fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
            panic!("boom execute panic");
        }
        fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
            panic!("boom tab_complete panic");
        }
    }

    struct PanicSpecCmd;
    impl CommandHandler for PanicSpecCmd {
        fn spec(&self) -> CommandSpec {
            panic!("boom spec panic");
        }
        fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
            Ok(())
        }
    }

    struct TagCmd {
        name: &'static str,
        aliases: Vec<&'static str>,
        hits: Arc<Mutex<Vec<&'static str>>>,
    }
    impl CommandHandler for TagCmd {
        fn spec(&self) -> CommandSpec {
            CommandSpec {
                name: self.name.to_string(),
                aliases: self.aliases.iter().map(|s| (*s).to_string()).collect(),
                description: String::new(),
                usage: String::new(),
                permission: Some("test.use".to_string()),
            }
        }
        fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
            self.hits.lock().push(self.name);
            Ok(())
        }
    }

    // PermissionProvider that takes a WRITE lock on CommandRegistry inside `has_permission`
    // to prove `tab_complete_with_services` dropped `state.read()` before calling `permissions`.
    struct ReentrantPermProvider {
        registry: Arc<CommandRegistry>,
        called: AtomicBool,
    }
    impl PermissionProvider for ReentrantPermProvider {
        fn has_permission(&self, _sender: &CommandSender, _permission: &str) -> bool {
            self.called.store(true, Ordering::SeqCst);
            // Taking a write lock here would deadlock if `CommandRegistry` held `state.read()`.
            let _ = self.registry.unregister_plugin("nonexistent-probe");
            true
        }
        fn player_has_permission(&self, _uuid: Uuid, _permission: &str) -> bool {
            true
        }
        fn is_op(&self, _uuid: Uuid) -> bool {
            false
        }
    }

    let (_, srv) = test_server();
    let bungee = BungeeApi::new(Arc::clone(&srv));
    let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
    let reg = Arc::new(CommandRegistry::new());

    // Panicking spec() must not unwind or register anything.
    reg.register("bad-spec", Arc::new(PanicSpecCmd));
    assert!(reg.list_commands().is_empty());

    // Normalized spec.name and deduplicated aliases.
    reg.register("panic-plugin", Arc::new(PanicCmd));
    let specs = reg.list_commands();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, "boomcmd");
    assert_eq!(specs[0].aliases, vec!["bm".to_string()]);

    // Panicking execute() returns CommandDispatchResult::Error without unwinding.
    let res = reg.dispatch(
        CommandSender::Console,
        "/bm",
        Arc::clone(&srv),
        Arc::clone(&perms),
        bungee.clone(),
    );
    match res {
        CommandDispatchResult::Error(msg) => assert!(msg.contains("boom execute panic")),
        other => panic!("expected Error from panicking command, got {other:?}"),
    }

    // Panicking tab_complete() returns empty Vec without unwinding.
    let completions = reg.tab_complete(
        CommandSender::Console,
        "/boomcmd arg",
        Arc::clone(&srv),
        Arc::clone(&perms),
        bungee.clone(),
    );
    assert!(completions.is_empty());

    // Alias restoration across three plugins stealing the same alias "p".
    let hits = Arc::new(Mutex::new(Vec::new()));
    reg.register(
        "a05777mc",
        Arc::new(TagCmd {
            name: "play",
            aliases: vec!["p"],
            hits: Arc::clone(&hits),
        }),
    );
    reg.register(
        "plugin-b",
        Arc::new(TagCmd {
            name: "party",
            aliases: vec!["p"],
            hits: Arc::clone(&hits),
        }),
    );
    reg.register(
        "plugin-c",
        Arc::new(TagCmd {
            name: "ping",
            aliases: vec!["p"],
            hits: Arc::clone(&hits),
        }),
    );

    assert_eq!(
        reg.dispatch(
            CommandSender::Console,
            "/p",
            Arc::clone(&srv),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(reg.unregister_plugin("plugin-c"), 1);
    assert_eq!(
        reg.dispatch(
            CommandSender::Console,
            "/p",
            Arc::clone(&srv),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(reg.unregister_plugin("plugin-b"), 1);
    assert_eq!(
        reg.dispatch(
            CommandSender::Console,
            "/p",
            Arc::clone(&srv),
            Arc::clone(&perms),
            bungee.clone(),
        ),
        CommandDispatchResult::Executed
    );
    assert_eq!(*hits.lock(), vec!["ping", "party", "play"]);

    // Verify `tab_complete` does NOT hold `state.read()` while calling `permissions.has_permission`.
    let reentrant_perms = Arc::new(ReentrantPermProvider {
        registry: Arc::clone(&reg),
        called: AtomicBool::new(false),
    });
    let found = reg.tab_complete(
        CommandSender::Player {
            uuid: Uuid::new_v4(),
            name: "Probe".to_string(),
        },
        "/p",
        Arc::clone(&srv),
        Arc::clone(&reentrant_perms) as Arc<dyn PermissionProvider>,
        bungee,
    );
    assert!(reentrant_perms.called.load(Ordering::SeqCst));
    assert!(found.contains(&"play".to_string()));
    assert!(found.contains(&"p".to_string()));
}

#[test]
fn reentrant_drop_guards_do_not_deadlock_in_scheduler_events_and_commands() {
    // 1. TaskScheduler::cancel and cancel_plugin dropping a closure whose Drop touches scheduler
    {
        struct SchedulerDropGuard {
            scheduler: Arc<TaskScheduler>,
            dropped: Arc<AtomicUsize>,
        }
        impl Drop for SchedulerDropGuard {
            fn drop(&mut self) {
                self.dropped.fetch_add(1, Ordering::SeqCst);
                let _ = self.scheduler.pending_count();
                let _ = self.scheduler.cancel(TaskId(999_999));
                let _ = self.scheduler.run_later("reentrant-child", 10, |_| {});
            }
        }

        let scheduler = Arc::new(TaskScheduler::new());
        let dropped = Arc::new(AtomicUsize::new(0));

        let g1 = SchedulerDropGuard {
            scheduler: Arc::clone(&scheduler),
            dropped: Arc::clone(&dropped),
        };
        let id1 = scheduler.run_later("p1", 5, move |_| {
            let _keep = &g1;
        });
        assert!(scheduler.cancel(id1));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);

        let g2 = SchedulerDropGuard {
            scheduler: Arc::clone(&scheduler),
            dropped: Arc::clone(&dropped),
        };
        scheduler.run_timer("p2", 5, 5, move |_| {
            let _keep = &g2;
        });
        assert_eq!(scheduler.cancel_plugin("p2"), 1);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
    }

    // 2. EventBus::unregister, unregister_plugin, and self-unregister inside fire()
    {
        struct EventDropGuard {
            bus: Arc<EventBus>,
            dropped: Arc<AtomicUsize>,
        }
        impl Drop for EventDropGuard {
            fn drop(&mut self) {
                self.dropped.fetch_add(1, Ordering::SeqCst);
                let _ = self.bus.total_listeners();
                let _ = self.bus.unregister_plugin("nonexistent");
            }
        }

        let bus = Arc::new(EventBus::new());
        let dropped = Arc::new(AtomicUsize::new(0));

        let g1 = EventDropGuard {
            bus: Arc::clone(&bus),
            dropped: Arc::clone(&dropped),
        };
        let lid = bus.register_local::<CustomScoreEvent, _>("p1", EventPriority::Normal, move |_| {
            let _keep = &g1;
        });
        assert!(bus.unregister(lid));
        assert_eq!(dropped.load(Ordering::SeqCst), 1);

        // Self-unregister from inside callback must not deadlock on in-flight drain.
        let bus_self = Arc::clone(&bus);
        let id_holder: Arc<Mutex<Option<a05777mc_plugin::ListenerId>>> = Arc::new(Mutex::new(None));
        let id_holder_c = Arc::clone(&id_holder);
        let g2 = EventDropGuard {
            bus: Arc::clone(&bus),
            dropped: Arc::clone(&dropped),
        };
        let self_lid = bus.register_local::<CustomScoreEvent, _>("p-self", EventPriority::Normal, move |_| {
            let _keep = &g2;
            if let Some(id) = *id_holder_c.lock() {
                assert!(bus_self.unregister(id));
            }
            assert_eq!(bus_self.unregister_plugin("p-self"), 0);
        });
        *id_holder.lock() = Some(self_lid);

        let mut ev = CustomScoreEvent {
            player: "Steve".to_string(),
            delta: 1,
            cancelled: false,
        };
        bus.fire_local(&mut ev);
        assert_eq!(bus.total_listeners(), 0);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
    }

    // 3. CommandRegistry::register replacement, unregister_plugin, and self-unregister in execute()
    {
        struct CmdDropGuard {
            reg: Arc<CommandRegistry>,
            dropped: Arc<AtomicUsize>,
        }
        impl Drop for CmdDropGuard {
            fn drop(&mut self) {
                self.dropped.fetch_add(1, Ordering::SeqCst);
                let _ = self.reg.list_commands();
                let _ = self.reg.unregister_plugin("nonexistent");
            }
        }

        struct GuardedCmd {
            reg: Arc<CommandRegistry>,
            self_unregister: bool,
            _guard: CmdDropGuard,
        }
        impl CommandHandler for GuardedCmd {
            fn spec(&self) -> CommandSpec {
                CommandSpec {
                    name: "guarded".to_string(),
                    aliases: vec![],
                    description: String::new(),
                    usage: String::new(),
                    permission: None,
                }
            }
            fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
                if self.self_unregister {
                    assert_eq!(self.reg.unregister_plugin("p-cmd"), 1);
                }
                Ok(())
            }
        }

        let (_, srv) = test_server();
        let bungee = BungeeApi::new(Arc::clone(&srv));
        let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
        let reg = Arc::new(CommandRegistry::new());
        let dropped = Arc::new(AtomicUsize::new(0));

        reg.register(
            "p-cmd",
            Arc::new(GuardedCmd {
                reg: Arc::clone(&reg),
                self_unregister: false,
                _guard: CmdDropGuard {
                    reg: Arc::clone(&reg),
                    dropped: Arc::clone(&dropped),
                },
            }),
        );
        // Overwriting command drops old handler outside write lock.
        reg.register(
            "p-cmd",
            Arc::new(GuardedCmd {
                reg: Arc::clone(&reg),
                self_unregister: true,
                _guard: CmdDropGuard {
                    reg: Arc::clone(&reg),
                    dropped: Arc::clone(&dropped),
                },
            }),
        );
        assert_eq!(dropped.load(Ordering::SeqCst), 1);

        // Self-unregister inside execute() must not deadlock on in-flight drain or drop.
        assert_eq!(
            reg.dispatch(CommandSender::Console, "/guarded", srv, perms, bungee),
            CommandDispatchResult::Executed
        );
        assert!(reg.list_commands().is_empty());
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
    }
}

#[test]
fn scheduler_panicking_task_drop_does_not_leak_in_flight_or_skip_subsequent_tasks() {
    struct PanicOnDrop;
    impl Drop for PanicOnDrop {
        fn drop(&mut self) {
            panic!("intentional destructor panic");
        }
    }

    let (_, srv) = test_server();
    let scheduler = TaskScheduler::new();
    let survivor_runs = Arc::new(AtomicUsize::new(0));

    // Timer that panics in execution AND panics in Drop when dropped.
    let drop_bomb = PanicOnDrop;
    scheduler.run_timer("bad-drop", 1, 1, move |_| {
        let _keep = &drop_bomb;
        panic!("timer body panic");
    });

    // Subsequent task due on the same tick MUST still execute cleanly.
    let surv = Arc::clone(&survivor_runs);
    scheduler.run_later("good", 1, move |_| {
        surv.fetch_add(1, Ordering::SeqCst);
    });

    scheduler.tick(1, srv.as_ref());
    assert_eq!(survivor_runs.load(Ordering::SeqCst), 1);
    assert_eq!(scheduler.pending_count(), 0);
}

#[test]
fn in_flight_callback_drain_waits_for_other_thread_in_events_commands_and_scheduler() {
    use std::sync::Barrier;
    use std::time::Duration;

    // 1. EventBus cross-thread drain
    {
        let bus = Arc::new(EventBus::new());
        let entered = Arc::new(Barrier::new(2));
        let finished = Arc::new(AtomicBool::new(false));

        let ent = Arc::clone(&entered);
        let fin = Arc::clone(&finished);
        bus.register_local::<CustomScoreEvent, _>("slow-ev", EventPriority::Normal, move |_| {
            ent.wait();
            std::thread::sleep(Duration::from_millis(35));
            fin.store(true, Ordering::SeqCst);
        });

        let bus_t = Arc::clone(&bus);
        let handle = std::thread::spawn(move || {
            let mut ev = CustomScoreEvent {
                player: "A".to_string(),
                delta: 1,
                cancelled: false,
            };
            bus_t.fire_local(&mut ev);
        });

        entered.wait();
        assert_eq!(bus.unregister_plugin("slow-ev"), 1);
        assert!(
            finished.load(Ordering::SeqCst),
            "unregister_plugin must wait until in-flight event listener on other thread finishes"
        );
        handle.join().unwrap();
    }

    // 2. CommandRegistry cross-thread drain
    {
        struct SlowCmd {
            entered: Arc<Barrier>,
            finished: Arc<AtomicBool>,
        }
        impl CommandHandler for SlowCmd {
            fn spec(&self) -> CommandSpec {
                CommandSpec {
                    name: "slowcmd".to_string(),
                    aliases: vec![],
                    description: String::new(),
                    usage: String::new(),
                    permission: None,
                }
            }
            fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
                self.entered.wait();
                std::thread::sleep(Duration::from_millis(35));
                self.finished.store(true, Ordering::SeqCst);
                Ok(())
            }
        }

        let (_, srv) = test_server();
        let bungee = BungeeApi::new(Arc::clone(&srv));
        let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
        let reg = Arc::new(CommandRegistry::new());
        let entered = Arc::new(Barrier::new(2));
        let finished = Arc::new(AtomicBool::new(false));

        reg.register(
            "slow-cmd",
            Arc::new(SlowCmd {
                entered: Arc::clone(&entered),
                finished: Arc::clone(&finished),
            }),
        );

        let reg_t = Arc::clone(&reg);
        let handle = std::thread::spawn(move || {
            assert_eq!(
                reg_t.dispatch(CommandSender::Console, "/slowcmd", srv, perms, bungee),
                CommandDispatchResult::Executed
            );
        });

        entered.wait();
        assert_eq!(reg.unregister_plugin("slow-cmd"), 1);
        assert!(
            finished.load(Ordering::SeqCst),
            "unregister_plugin must wait until in-flight command execution on other thread finishes"
        );
        handle.join().unwrap();
    }

    // 3. TaskScheduler cross-thread drain
    {
        let (_, srv) = test_server();
        let scheduler = Arc::new(TaskScheduler::new());
        let entered = Arc::new(Barrier::new(2));
        let finished = Arc::new(AtomicBool::new(false));

        let ent = Arc::clone(&entered);
        let fin = Arc::clone(&finished);
        scheduler.run_later("slow-task", 1, move |_| {
            ent.wait();
            std::thread::sleep(Duration::from_millis(35));
            fin.store(true, Ordering::SeqCst);
        });

        let sched_t = Arc::clone(&scheduler);
        let handle = std::thread::spawn(move || {
            sched_t.tick(1, srv.as_ref());
        });

        entered.wait();
        assert_eq!(scheduler.cancel_plugin("slow-task"), 1);
        assert!(
            finished.load(Ordering::SeqCst),
            "cancel_plugin must wait until in-flight scheduled task on other thread finishes"
        );
        handle.join().unwrap();
    }
}

#[test]
fn plugin_manager_catches_panics_cleans_unscoped_services_and_drops_in_reverse_order() {
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct HostService(u32);
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct PluginUnscopedService(u32);
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct BgThreadUnscopedService(u32);

    struct PanicMetaPlugin;
    impl Plugin for PanicMetaPlugin {
        fn metadata(&self) -> PluginMetadata {
            panic!("metadata panic");
        }
        fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
            Ok(())
        }
    }

    struct PanicEnablePlugin;
    impl Plugin for PanicEnablePlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "panic-enable".to_string(),
                name: "PanicEnable".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec![],
                api_version: PLUGIN_API_VERSION,
            }
        }
        fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            ctx.register_local_listener::<CustomScoreEvent, _>(EventPriority::Normal, |_| {});
            // Register an unscoped service on the current thread AND from a spawned thread.
            ctx.services.register_local(PluginUnscopedService(111));
            let services_bg = Arc::clone(&ctx.services);
            std::thread::spawn(move || {
                services_bg.register_local(BgThreadUnscopedService(222));
            })
            .join()
            .unwrap();
            panic!("simulated on_enable panic");
        }
    }

    // 1. Panic in metadata() and panic in on_enable() with unscoped services cleanup
    {
        let (_, srv) = test_server();
        let dir = tempfile::tempdir().unwrap();
        let mut pm = PluginManager::new();
        pm.services().register_local(HostService(7));

        assert!(pm.register_static(Box::new(PanicMetaPlugin)).is_err());
        pm.register_static(Box::new(PanicEnablePlugin)).unwrap();

        let err = pm.enable_all(dir.path(), srv).unwrap_err();
        assert!(err.to_string().contains("panic-enable"));
        assert_eq!(pm.events().total_listeners(), 0);
        // Unscoped services created during failed on_enable (same thread & bg thread) are removed,
        // while the pre-existing HostService remains untouched.
        assert!(!pm.services().contains_local::<PluginUnscopedService>());
        assert!(!pm.services().contains_local::<BgThreadUnscopedService>());
        assert_eq!(
            pm.services().get_local::<HostService>(),
            Some(HostService(7))
        );
    }

    // 2. Reverse destruction order on PluginManager drop + panic-safe on_disable
    {
        struct DropOrderPlugin {
            id: &'static str,
            panic_disable: bool,
            drop_log: Arc<Mutex<Vec<&'static str>>>,
            services: Arc<ServiceRegistry>,
            saw_services_alive_on_drop: Arc<AtomicBool>,
        }
        impl Plugin for DropOrderPlugin {
            fn metadata(&self) -> PluginMetadata {
                PluginMetadata {
                    id: self.id.to_string(),
                    name: self.id.to_string(),
                    version: "1.0.0".to_string(),
                    authors: vec![],
                    description: String::new(),
                    dependencies: vec![],
                    api_version: PLUGIN_API_VERSION,
                }
            }
            fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                Ok(())
            }
            fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                if self.panic_disable {
                    panic!("on_disable panic");
                }
                Ok(())
            }
        }
        impl Drop for DropOrderPlugin {
            fn drop(&mut self) {
                if self.services.contains_local::<HostService>() {
                    self.saw_services_alive_on_drop.store(true, Ordering::SeqCst);
                }
                self.drop_log.lock().push(self.id);
            }
        }

        let (_, srv) = test_server();
        let dir = tempfile::tempdir().unwrap();
        let drop_log = Arc::new(Mutex::new(Vec::new()));
        let saw_alive = Arc::new(AtomicBool::new(false));
        let events_ref;
        let services_ref;
        {
            let mut pm = PluginManager::new();
            pm.services().register_local(HostService(99));
            events_ref = Arc::clone(pm.events());
            services_ref = Arc::clone(pm.services());

            for (id, panic_disable) in [("first", false), ("second", true), ("third", false)] {
                pm.register_static(Box::new(DropOrderPlugin {
                    id,
                    panic_disable,
                    drop_log: Arc::clone(&drop_log),
                    services: Arc::clone(&services_ref),
                    saw_services_alive_on_drop: Arc::clone(&saw_alive),
                }))
                .unwrap();
            }
            pm.enable_all(dir.path(), srv).unwrap();
            // Register an extra host-level listener to verify full teardown clears all registries.
            pm.events()
                .register_local::<CustomScoreEvent, _>("host", EventPriority::Normal, |_| {});
            assert_eq!(pm.events().total_listeners(), 1);
        }

        // Instances must have been destroyed in reverse registration order BEFORE registries cleared.
        assert_eq!(*drop_log.lock(), vec!["third", "second", "first"]);
        assert!(saw_alive.load(Ordering::SeqCst));
        assert_eq!(events_ref.total_listeners(), 0);
        assert!(services_ref.is_empty());
    }

    // 3. Compile-time ABI fingerprint & hash sanity check
    assert!(!a05777mc_plugin::PLUGIN_ABI_FINGERPRINT.is_empty());
    assert!(a05777mc_plugin::PLUGIN_ABI_FINGERPRINT.split('|').count() >= 4);
    assert_ne!(a05777mc_plugin::PLUGIN_ABI_FINGERPRINT_HASH, 0);
}

#[test]
fn permission_manager_normalization_negation_and_invalid_patterns() {
    use a05777mc_plugin::permission::matches_permission;

    // Invalid empty and bare wildcard patterns are rejected everywhere.
    assert!(!matches_permission("", ""));
    assert!(!matches_permission("*", ""));
    assert!(!matches_permission("", "a05777mc.chat"));
    assert!(!matches_permission(".*", "a05777mc.chat"));
    assert!(!matches_permission(".*", ""));
    assert!(!matches_permission("  .*  ", "anything"));
    assert!(!matches_permission("-a05777mc.chat", "a05777mc.chat"));
    assert!(matches_permission("  a05777MC.Admin.* ", "A05777MC.ADMIN.KICK"));

    let perms = DefaultPermissionManager::new();
    let alice = Uuid::new_v4();
    let bob = Uuid::new_v4();

    // Invalid grants are ignored.
    perms.grant_permission(alice, "");
    perms.grant_permission(alice, ".*");
    perms.grant_permission(alice, "   ");
    assert!(!perms.player_has_permission(alice, "a05777mc.chat"));

    // Case-insensitive grant + exact negation overriding prefix wildcard and global wildcard.
    perms.grant_permission(alice, "  a05777MC.Command.*  ");
    perms.grant_permission(alice, " -A05777MC.COMMAND.STOP ");
    assert!(perms.player_has_permission(alice, "a05777mc.command.help"));
    assert!(perms.player_has_permission(alice, "A05777MC.COMMAND.HELP"));
    assert!(!perms.player_has_permission(alice, "a05777mc.command.stop"));
    assert!(!perms.player_has_permission(alice, "a05777MC.Command.Stop"));

    // Global "*" is still overridden by exact negation "-a05777mc.command.stop".
    perms.grant_permission(alice, "*");
    assert!(perms.player_has_permission(alice, "anything.else"));
    assert!(!perms.player_has_permission(alice, "a05777mc.command.stop"));
    assert!(!perms.player_has_permission(alice, ""));
    assert!(!perms.player_has_permission(alice, ".*"));

    // Case-insensitive revoke removes the normalized entry.
    assert!(perms.revoke_permission(alice, "-a05777mc.command.stop"));
    assert!(perms.player_has_permission(alice, "a05777mc.command.stop"));

    // Negated prefix wildcard vs exact positive override, and equal-specificity tie -> deny.
    perms.clear_player(alice);
    perms.grant_permission(alice, "*");
    perms.grant_permission(alice, "-a05777mc.admin.*");
    perms.grant_permission(alice, "a05777mc.admin.view");
    assert!(!perms.player_has_permission(alice, "a05777mc.admin.ban"));
    assert!(perms.player_has_permission(alice, "a05777mc.admin.view"));
    perms.grant_permission(alice, "-a05777mc.admin.view");
    assert!(!perms.player_has_permission(alice, "a05777mc.admin.view"));

    // Per-player grants and negations override default grants and negations.
    perms.grant_default("a05777mc.command.*");
    perms.grant_default("-a05777mc.command.stop");
    assert!(perms.player_has_permission(bob, "a05777mc.command.help"));
    assert!(!perms.player_has_permission(bob, "a05777mc.command.stop"));

    // Per-player grant overrides default negation.
    perms.grant_permission(bob, "a05777mc.command.stop");
    assert!(perms.player_has_permission(bob, "a05777mc.command.stop"));

    // Per-player negation overrides default grant.
    perms.grant_permission(bob, "-a05777mc.command.help");
    assert!(!perms.player_has_permission(bob, "a05777mc.command.help"));
}

#[test]
fn mock_server_handle_new_atomic_inventory_absorption_cursor_arrows_and_potion_apis() {
    let (mock, srv) = test_server();
    let alice = Uuid::new_v4();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    mock.add_player(PlayerSnapshot::new(
        EntityId(1),
        alice,
        "Alice",
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
        addr,
    ));

    // 1. Absorption
    assert_eq!(srv.get_player_absorption(alice), 0.0);
    mock.set_player_absorption(alice, 4.0);
    assert_eq!(srv.get_player_absorption(alice), 4.0);
    mock.set_player_absorption(alice, -5.0);
    assert_eq!(srv.get_player_absorption(alice), 0.0);

    // 2. Cursor item + clear_inventory clears cursor item too
    assert_eq!(srv.get_player_cursor_item(alice), None);
    mock.set_player_cursor_item(alice, Some(ItemStack::new(264, 3, 0)));
    assert_eq!(
        srv.get_player_cursor_item(alice),
        Some(ItemStack::new(264, 3, 0))
    );
    srv.clear_inventory(alice);
    assert_eq!(srv.get_player_cursor_item(alice), None);

    // 3. take_matching_slot
    assert!(srv.set_player_slot(alice, 36, Some(ItemStack::new(35, 10, 14))));
    assert_eq!(srv.take_matching_slot(alice, 36, 35, 14, 0), None);
    assert_eq!(srv.take_matching_slot(alice, 36, 35, 11, 4), None); // wrong damage
    assert_eq!(srv.take_matching_slot(alice, 36, 265, 14, 4), None); // wrong item_id
    let taken = srv.take_matching_slot(alice, 36, 35, 14, 4).unwrap();
    assert_eq!(taken, ItemStack::new(35, 4, 14));
    assert_eq!(srv.get_player_slot(alice, 36).unwrap().count, 6);
    let taken_all = srv.take_matching_slot(alice, 36, 35, 14, 10).unwrap();
    assert_eq!(taken_all, ItemStack::new(35, 6, 14));
    assert_eq!(srv.get_player_slot(alice, 36), None);

    // 4. consume_one_from_slot_if
    assert!(srv.set_player_slot(alice, 37, Some(ItemStack::new(373, 2, 8206))));
    assert_eq!(srv.consume_one_from_slot_if(alice, 37, 373, Some(8201)), None);
    let one = srv.consume_one_from_slot_if(alice, 37, 373, Some(8206)).unwrap();
    assert_eq!(one, ItemStack::new(373, 1, 8206));
    assert_eq!(srv.get_player_slot(alice, 37).unwrap().count, 1);
    let last = srv.consume_one_from_slot_if(alice, 37, 373, None).unwrap();
    assert_eq!(last, ItemStack::new(373, 1, 8206));
    assert_eq!(srv.get_player_slot(alice, 37), None);

    // 5. convert_one_item_in_slot
    // Fill every slot 9..45 with stone (1), then put a stack of 2 milk buckets (335) in slot 36.
    for slot in 9..45 {
        assert!(srv.set_player_slot(alice, slot, Some(ItemStack::new(1, 64, 0))));
    }
    assert!(srv.set_player_slot(alice, 36, Some(ItemStack::new(335, 2, 0))));
    // Full inventory cannot accommodate empty bucket (325) while slot 36 still has 1 milk left.
    assert!(!srv.convert_one_item_in_slot(alice, 36, 335, ItemStack::new(325, 1, 0)));
    assert_eq!(srv.get_player_slot(alice, 36), Some(ItemStack::new(335, 2, 0)));

    // With 1 milk bucket in slot 36 (full inventory), decrementing vacates slot 36 so bucket fits!
    assert!(srv.set_player_slot(alice, 36, Some(ItemStack::new(335, 1, 0))));
    assert!(srv.convert_one_item_in_slot(alice, 36, 335, ItemStack::new(325, 1, 0)));
    assert_eq!(srv.get_player_slot(alice, 36), Some(ItemStack::new(325, 1, 0)));

    // Stacking onto an existing matching stack in full inventory works even when count > 1.
    assert!(srv.set_player_slot(alice, 36, Some(ItemStack::new(335, 2, 0))));
    assert!(srv.set_player_slot(alice, 9, Some(ItemStack::new(325, 1, 0))));
    assert!(srv.convert_one_item_in_slot(alice, 36, 335, ItemStack::new(325, 1, 0)));
    assert_eq!(srv.get_player_slot(alice, 36), Some(ItemStack::new(335, 1, 0)));
    assert_eq!(srv.get_player_slot(alice, 9), Some(ItemStack::new(325, 2, 0)));

    // 6. despawn_world_arrows
    let loc = Location::new(1.0, 65.0, 1.0, 0.0, 0.0, false);
    let arrow_a = srv.spawn_object("arena_a", 60, loc, (0.0, 0.0, 0.0), 0);
    let fireball_a = srv.spawn_object("arena_a", 63, loc, (0.0, 0.0, 0.0), 0);
    let arrow_b = srv.spawn_object("arena_b", 60, loc, (0.0, 0.0, 0.0), 0);
    srv.despawn_world_arrows("arena_a");
    assert_eq!(srv.get_entity_location("arena_a", arrow_a), None);
    assert_eq!(srv.get_entity_location("arena_a", fireball_a), Some(loc));
    assert_eq!(srv.get_entity_location("arena_b", arrow_b), Some(loc));
    assert_eq!(mock.despawned_arrow_worlds(), vec!["arena_a".to_string()]);

    // 7. get_player_potion_effect & add_potion_effect_if_stronger & clear_potion_effects
    assert_eq!(srv.get_player_potion_effect(alice, 1), None);
    assert!(!srv.add_potion_effect_if_stronger(alice, 1, 0, 0));
    assert!(srv.add_potion_effect_if_stronger(alice, 1, 1, 200));
    assert_eq!(srv.get_player_potion_effect(alice, 1), Some((1, 200)));

    // Lower amplifier refused even with longer duration.
    assert!(!srv.add_potion_effect_if_stronger(alice, 1, 0, 600));
    assert_eq!(srv.get_player_potion_effect(alice, 1), Some((1, 200)));

    // Same amplifier with shorter duration refused.
    assert!(!srv.add_potion_effect_if_stronger(alice, 1, 1, 100));
    assert_eq!(srv.get_player_potion_effect(alice, 1), Some((1, 200)));

    // Same amplifier with longer duration accepted.
    assert!(srv.add_potion_effect_if_stronger(alice, 1, 1, 300));
    assert_eq!(srv.get_player_potion_effect(alice, 1), Some((1, 300)));

    // Higher amplifier accepted even with shorter duration.
    assert!(srv.add_potion_effect_if_stronger(alice, 1, 2, 120));
    assert_eq!(srv.get_player_potion_effect(alice, 1), Some((2, 120)));

    srv.clear_potion_effects(alice);
    assert_eq!(srv.get_player_potion_effect(alice, 1), None);
}

#[test]
fn plugin_manager_rollback_disables_active_plugins_before_stripping_services() {
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct HostKeepService(u32);
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct BaseScopedService(u32);
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct BaseUnscopedService(u32);
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FailedPartialScoped(u32);
    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FailedPartialUnscoped(u32);

    struct BasePlugin {
        log: Arc<Mutex<Vec<&'static str>>>,
    }
    impl Plugin for BasePlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "base".to_string(),
                name: "Base".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec![],
                api_version: PLUGIN_API_VERSION,
            }
        }
        fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            ctx.services
                .register_local_scoped(&ctx.plugin_id, BaseScopedService(1));
            let services_bg = Arc::clone(&ctx.services);
            std::thread::spawn(move || {
                services_bg.register_local(BaseUnscopedService(2));
            })
            .join()
            .unwrap();
            Ok(())
        }
        fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            if ctx.services.get_local::<BaseScopedService>() == Some(BaseScopedService(1))
                && ctx.services.get_local::<BaseUnscopedService>() == Some(BaseUnscopedService(2))
            {
                self.log.lock().push("base_disable_saw_services");
            }
            self.log.lock().push("base_disabled");
            Ok(())
        }
    }

    struct DepPlugin {
        log: Arc<Mutex<Vec<&'static str>>>,
    }
    impl Plugin for DepPlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "dep".to_string(),
                name: "Dep".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec!["base".to_string()],
                api_version: PLUGIN_API_VERSION,
            }
        }
        fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
            Ok(())
        }
        fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            if ctx.services.get_local::<BaseScopedService>() == Some(BaseScopedService(1))
                && ctx.services.get_local::<BaseUnscopedService>() == Some(BaseUnscopedService(2))
            {
                self.log.lock().push("dep_disable_saw_base_services");
            }
            self.log.lock().push("dep_disabled");
            Ok(())
        }
    }

    struct FailingEnablePlugin;
    impl Plugin for FailingEnablePlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "fail-enable".to_string(),
                name: "FailEnable".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec!["dep".to_string()],
                api_version: PLUGIN_API_VERSION,
            }
        }
        fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
            ctx.register_local_listener::<CustomScoreEvent, _>(EventPriority::Normal, |_| {});
            ctx.schedule_later(10, |_| {});
            ctx.services
                .register_local_scoped(&ctx.plugin_id, FailedPartialScoped(3));
            let services_bg = Arc::clone(&ctx.services);
            std::thread::spawn(move || {
                services_bg.register_local(FailedPartialUnscoped(4));
            })
            .join()
            .unwrap();
            anyhow::bail!("simulated fail-enable error");
        }
    }

    // 1. on_enable failure: disable_all() runs BEFORE stripping unscoped services / registrations
    {
        let (_, srv) = test_server();
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut pm = PluginManager::new();
        pm.services().register_local(HostKeepService(42));
        pm.register_static(Box::new(BasePlugin { log: Arc::clone(&log) })).unwrap();
        pm.register_static(Box::new(DepPlugin { log: Arc::clone(&log) })).unwrap();
        pm.register_static(Box::new(FailingEnablePlugin)).unwrap();

        let err = pm.enable_all(dir.path(), srv).unwrap_err();
        assert!(err.to_string().contains("fail-enable"));

        assert_eq!(
            *log.lock(),
            vec![
                "dep_disable_saw_base_services",
                "dep_disabled",
                "base_disable_saw_services",
                "base_disabled",
            ],
            "on_disable must see active plugins' scoped & unscoped services BEFORE rollback strips them"
        );
        // After rollback finishes, ALL partial & rolled-back registrations must be cleaned up!
        assert_eq!(pm.events().total_listeners(), 0);
        assert_eq!(pm.scheduler().pending_count(), 0);
        assert!(!pm.services().contains_local::<BaseScopedService>());
        assert!(!pm.services().contains_local::<BaseUnscopedService>());
        assert!(!pm.services().contains_local::<FailedPartialScoped>());
        assert!(!pm.services().contains_local::<FailedPartialUnscoped>());
        assert_eq!(
            pm.services().get_local::<HostKeepService>(),
            Some(HostKeepService(42))
        );
    }

    // 2. on_load failure in a subsequent wave while `base` is already enabled:
    //    `base::on_disable` must run BEFORE `base`'s services are cleaned up!
    {
        struct FailingLoadPlugin;
        impl Plugin for FailingLoadPlugin {
            fn metadata(&self) -> PluginMetadata {
                PluginMetadata {
                    id: "fail-load".to_string(),
                    name: "FailLoad".to_string(),
                    version: "1.0.0".to_string(),
                    authors: vec![],
                    description: String::new(),
                    dependencies: vec!["base".to_string()],
                    api_version: PLUGIN_API_VERSION,
                }
            }
            fn on_load(&self, ctx: &PluginContext) -> anyhow::Result<()> {
                ctx.register_local_listener::<CustomScoreEvent, _>(EventPriority::Normal, |_| {});
                ctx.services
                    .register_local_scoped(&ctx.plugin_id, FailedPartialScoped(9));
                let services_bg = Arc::clone(&ctx.services);
                std::thread::spawn(move || {
                    services_bg.register_local(FailedPartialUnscoped(10));
                })
                .join()
                .unwrap();
                anyhow::bail!("simulated fail-load error");
            }
            fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let (_, srv) = test_server();
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut pm = PluginManager::new();
        pm.services().register_local(HostKeepService(77));
        pm.register_static(Box::new(BasePlugin { log: Arc::clone(&log) })).unwrap();
        pm.enable_all(dir.path(), Arc::clone(&srv)).unwrap();

        pm.register_static(Box::new(FailingLoadPlugin)).unwrap();
        let err = pm.enable_all(dir.path(), srv).unwrap_err();
        assert!(err.to_string().contains("fail-load"));

        assert_eq!(
            *log.lock(),
            vec!["base_disable_saw_services", "base_disabled"],
            "on_load failure rollback must disable already-active plugins before stripping registrations"
        );
        assert_eq!(pm.events().total_listeners(), 0);
        assert!(!pm.services().contains_local::<BaseScopedService>());
        assert!(!pm.services().contains_local::<FailedPartialScoped>());
        assert!(!pm.services().contains_local::<FailedPartialUnscoped>());
        assert_eq!(
            pm.services().get_local::<HostKeepService>(),
            Some(HostKeepService(77))
        );
    }
}

#[test]
fn server_handle_lightweight_queries_and_scheduler_heap_compaction() {
    let (mock, srv) = test_server();
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
    let p1 = Uuid::new_v4();
    let p2 = Uuid::new_v4();
    let p3 = Uuid::new_v4();

    let mut s1 = PlayerSnapshot::new(
        EntityId(1),
        p1,
        "Alice",
        Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
        addr,
    );
    s1.world = "lobby".to_string();
    let mut s2 = PlayerSnapshot::new(
        EntityId(2),
        p2,
        "Bob",
        Location::new(10.0, 64.0, 10.0, 0.0, 0.0, true),
        addr,
    );
    s2.world = "arena_1".to_string();
    let mut s3 = PlayerSnapshot::new(
        EntityId(3),
        p3,
        "Carol",
        Location::new(20.0, 64.0, 20.0, 0.0, 0.0, true),
        addr,
    );
    s3.world = "arena_1".to_string();

    mock.add_player(s1);
    mock.add_player(s2);
    mock.add_player(s3);

    assert_eq!(srv.online_player_count(), 3);
    let arena_players = srv.online_players_in_world("arena_1");
    assert_eq!(arena_players.len(), 2);
    assert!(arena_players.iter().all(|p| p.world == "arena_1"));
    assert!(srv.online_players_in_world("nonexistent").is_empty());

    // Batch visibility toggle.
    srv.set_players_hidden_batch(p1, &[p2, p3], true).unwrap();
    assert!(mock.is_player_hidden(p1, p2));
    assert!(mock.is_player_hidden(p1, p3));
    srv.set_players_hidden_batch(p1, &[p2], false).unwrap();
    assert!(!mock.is_player_hidden(p1, p2));
    assert!(mock.is_player_hidden(p1, p3));

    // World unloading on MockServerHandle.
    assert!(srv.set_block_in("arena_1", BlockPos::new(0, 64, 0), BlockState::new(1, 0)));
    assert!(srv.unload_world("arena_1"));
    assert!(!srv.unload_world("arena_1"));
    assert_eq!(srv.get_block_in("arena_1", BlockPos::new(0, 64, 0)), BlockState::AIR);

    // Scheduler heap compaction after cancelling many far-future tasks + exact ordering.
    let scheduler = TaskScheduler::new();
    let order = Arc::new(Mutex::new(Vec::<u64>::new()));

    // Schedule and cancel 150 far-future tasks to trigger heap compaction.
    let mut cancelled_ids = Vec::new();
    for i in 0..150u64 {
        let id = scheduler.run_later("churn", 1000 + i, |_| {
            panic!("cancelled task must never run");
        });
        cancelled_ids.push(id);
    }
    for id in cancelled_ids {
        assert!(scheduler.cancel(id));
    }
    assert_eq!(scheduler.pending_count(), 0);

    // Schedule tasks with distinct ticks and tied ticks.
    let o = Arc::clone(&order);
    scheduler.run_later("order", 5, move |_| o.lock().push(50));
    let o = Arc::clone(&order);
    scheduler.run_later("order", 3, move |_| o.lock().push(30));
    let o = Arc::clone(&order);
    scheduler.run_later("order", 3, move |_| o.lock().push(31));
    let o = Arc::clone(&order);
    let timer_id = scheduler.run_timer("order", 2, 2, move |_| o.lock().push(20));

    // Quiet ticks before tick 2 do nothing.
    scheduler.tick(0, srv.as_ref());
    scheduler.tick(1, srv.as_ref());
    assert!(order.lock().is_empty());

    // Tick 2 -> timer fires (20).
    scheduler.tick(2, srv.as_ref());
    // Tick 3 -> tied one-shots fire in TaskId order (30, 31).
    scheduler.tick(3, srv.as_ref());
    // Tick 4 -> timer fires again (20).
    scheduler.tick(4, srv.as_ref());
    // Tick 5 -> one-shot fires (50).
    scheduler.tick(5, srv.as_ref());
    assert!(scheduler.cancel(timer_id));
    assert_eq!(scheduler.pending_count(), 0);
    assert_eq!(*order.lock(), vec![20, 30, 31, 20, 50]);
}
