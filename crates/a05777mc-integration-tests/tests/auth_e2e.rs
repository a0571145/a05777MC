//! Live-TCP End-to-End integration tests for `a05777mc-auth` (AuthMe-style account registration,
//! login lockdown, LobbyPlugin + Anticheat coexistence, same-IP session resumption, `/logout`,
//! `/changepassword`, `/unregister`, restart persistence, brute-force lockout, exact-case
//! anti-spoofing, per-IP account caps, timeout kick, `/auth` admin commands, modern `1.21.4` /
//! `26.4.1` `ChatCommand` handling, online-mode auto-skip, and `.so` dynamic library loading).

use a05777mc_auth::{
    AuthApi, AuthConfig, AuthPlugin, AuthStorageFile, EFFECT_BLINDNESS, PERM_AUTH_ADMIN,
};
use a05777mc_integration_tests::{LoginOutcome, MockMcClient};
use a05777mc_lobby::{
    LobbyConfig, LobbyPlugin, LobbySpawnConfig, ITEM_COMPASS, ITEM_DYE, ITEM_EMERALD,
    ITEM_NETHER_STAR, SLOT_GAME_SELECTOR, SLOT_QUICK_PLAY, SLOT_STATS, SLOT_VISIBILITY,
};
use a05777mc_owner_announcer::OwnerAnnouncerPlugin;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, BungeeApi, CommandDispatchResult, CommandSender,
    EventPriority, PlayerAuthSuccessEvent, PlayerChatEvent, PlayerJoinEvent, PlayerQuitEvent,
    PlayerSnapshot, PluginMetadata, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{ChatPosition, PlayClientbound, TitleAction};
use a05777mc_server::{MojangSessionVerifier, RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, BlockPos, BlockState, ChatComponent, GameMode, ItemStack, Location, ServerConfig,
    ServerLanguage,
};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

fn fast_auth_config() -> AuthConfig {
    AuthConfig {
        pbkdf2_iterations: 10_000,
        auth_timeout_seconds: 60,
        reminder_interval_seconds: 5,
        ..AuthConfig::default()
    }
    .normalized()
}

fn base_offline_server_config() -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.anticheat.enabled = false;
    cfg
}

fn minimal_lobby_config() -> LobbyConfig {
    LobbyConfig {
        world_name: "world".to_string(),
        world_dir: String::new(),
        void_y: -64.0,
        spawn: LobbySpawnConfig {
            x: 0.5,
            y: 4.0,
            z: 0.5,
            yaw: 0.0,
            pitch: 0.0,
        },
        npcs: Vec::new(),
        bedwars_lobby: None,
        duels_lobby: None,
        skywars_lobby: None,
        ..LobbyConfig::default()
    }
}

fn dispatch_console(server: &RunningServer, cmd: &str) -> CommandDispatchResult {
    let handle = server.server_handle();
    let bungee = BungeeApi::new(Arc::clone(&handle));
    server.plugin_commands().dispatch_with_services(
        CommandSender::Console,
        cmd,
        handle,
        server.permissions(),
        bungee,
        server.services(),
    )
}

fn auth_api_from(server: &RunningServer) -> Arc<dyn AuthApi> {
    server
        .services()
        .get::<Arc<dyn AuthApi>>()
        .expect("AuthApi service must be registered")
}

async fn wait_player_online(handle: &Arc<dyn ServerHandle>, uuid: Uuid, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if handle.get_player(uuid).is_some() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    handle.get_player(uuid).is_some()
}

async fn wait_player_offline(handle: &Arc<dyn ServerHandle>, uuid: Uuid, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if handle.get_player(uuid).is_none() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    handle.get_player(uuid).is_none()
}

async fn wait_player_unlocked(api: &Arc<dyn AuthApi>, uuid: Uuid, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    while Instant::now() < deadline {
        if !api.is_locked(uuid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    !api.is_locked(uuid)
}

async fn login_and_collect_join(
    addr: SocketAddr,
    version: ProtocolVersion,
    username: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, version, username).await?;
    let mut all = Vec::new();
    let (_, initial) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    all.extend(initial);
    // Drain packets queued synchronously during `PlayerJoinEvent` (LobbyPlugin + AuthPlugin prompts,
    // inventory clear, blindness, titles, join broadcast).
    let extra = client.collect_for(Duration::from_millis(220), true).await?;
    all.extend(extra);
    Ok((client, all))
}

fn chat_lines(packets: &[PlayClientbound]) -> Vec<String> {
    packets
        .iter()
        .filter_map(|pkt| match pkt {
            PlayClientbound::ChatMessage { message, position }
                if *position != ChatPosition::ActionBar =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .collect()
}

fn title_texts(packets: &[PlayClientbound]) -> Vec<String> {
    packets
        .iter()
        .filter_map(|pkt| match pkt {
            PlayClientbound::Title(TitleAction::SetTitle(c) | TitleAction::SetSubtitle(c)) => {
                Some(c.to_plain_text())
            }
            _ => None,
        })
        .collect()
}

fn has_effect_apply(packets: &[PlayClientbound], effect_id: i8) -> bool {
    packets.iter().any(|pkt| {
        matches!(
            pkt,
            PlayClientbound::EntityEffect { effect_id: id, .. } if *id == effect_id
        )
    })
}

fn has_effect_remove(packets: &[PlayClientbound], effect_id: i8) -> bool {
    packets.iter().any(|pkt| {
        matches!(
            pkt,
            PlayClientbound::RemoveEntityEffect { effect_id: id, .. } if *id == effect_id
        )
    })
}

fn last_position_and_look(packets: &[PlayClientbound]) -> Option<(f64, f64, f64, f32, f32)> {
    packets.iter().rev().find_map(|pkt| match pkt {
        PlayClientbound::PlayerPositionAndLook {
            x,
            y,
            z,
            yaw,
            pitch,
            ..
        } => Some((*x, *y, *z, *yaw, *pitch)),
        _ => None,
    })
}

// ============================================================================
// 1. Offline lockdown, LobbyPlugin + Anticheat coexistence, registration,
//    movement rollback vs look-only rotation, chat/cmd blocking, & persistence
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_offline_lockdown_register_login_and_lobby_coexistence() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("auth.json");

    let mut srv_cfg = base_offline_server_config();
    srv_cfg.anticheat.enabled = true;

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(LobbyPlugin::with_config(minimal_lobby_config())))
        .with_plugin(Box::new(AuthPlugin::with_config(
            fast_auth_config(),
            &data_path,
        )))
        .build()?
        .start()?;
    server
        .world()
        .set_spawn_location(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));

    let addr = server.local_addr();
    let handle = server.server_handle();
    let auth_api = auth_api_from(&server);

    // Track non-cancelled anticheat violations/punishments and non-cancelled chat broadcasts.
    let ac_violations: Arc<Mutex<Vec<(Uuid, String, f64)>>> = Arc::new(Mutex::new(Vec::new()));
    let ac_punishments: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let broadcast_chats: Arc<Mutex<Vec<(Uuid, String)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let vlog = Arc::clone(&ac_violations);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "test-auth-e2e",
                EventPriority::Monitor,
                move |ev| {
                    if !ev.cancelled {
                        vlog.lock()
                            .unwrap()
                            .push((ev.uuid, ev.check_name.clone(), ev.vl));
                    }
                },
            );
    }
    {
        let plog = Arc::clone(&ac_punishments);
        server
            .plugin_events()
            .register::<AnticheatPunishEvent, _>(
                "test-auth-e2e",
                EventPriority::Monitor,
                move |ev| {
                    if !ev.cancelled {
                        plog.lock()
                            .unwrap()
                            .push((ev.uuid, ev.check_name.clone(), ev.action.clone()));
                    }
                },
            );
    }
    {
        let clog = Arc::clone(&broadcast_chats);
        server.plugin_events().register::<PlayerChatEvent, _>(
            "test-auth-e2e",
            EventPriority::Monitor,
            move |ev| {
                if !ev.cancelled {
                    clog.lock().unwrap().push((ev.uuid, ev.message.clone()));
                }
            },
        );
    }

    // Connect 1.8.9 client `Alice`
    let (mut alice, join_pkts) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "Alice").await?;
    let alice_uuid = alice.uuid().expect("Alice uuid");
    assert!(wait_player_online(&handle, alice_uuid, Duration::from_secs(2)).await);

    // Verify AuthApi state while locked
    assert!(auth_api.is_locked(alice_uuid));
    assert!(!auth_api.is_authenticated(alice_uuid));
    assert!(!auth_api.is_registered("Alice"));

    // Verify register prompt chat + title, Blindness (15), and hidden inventory (despite LobbyPlugin!)
    let join_chats = chat_lines(&join_pkts);
    let join_titles = title_texts(&join_pkts);
    assert!(
        join_chats.iter().any(|m| m.contains("/register")),
        "Alice must receive /register chat prompt; got: {join_chats:?}"
    );
    assert!(
        join_titles.iter().any(|t| t.contains("/register") || t.contains("注册") || t.contains("Register")),
        "Alice must receive register Title/Subtitle; got: {join_titles:?}"
    );
    assert!(
        has_effect_apply(&join_pkts, EFFECT_BLINDNESS),
        "Alice must receive Blindness (15) packet while locked"
    );
    assert!(
        handle
            .get_player_potion_effect(alice_uuid, EFFECT_BLINDNESS)
            .is_some(),
        "Blindness (15) must be active on server state while locked"
    );
    assert!(
        handle
            .get_player_inventory(alice_uuid)
            .iter()
            .all(Option::is_none),
        "Alice's lobby hotbar must be hidden (empty inventory) while locked"
    );

    // 1. While locked: chat is cancelled / never broadcast
    alice.send_chat("secret_not_command").await?;
    let chat_blocked_pkts = alice.collect_for(Duration::from_millis(250), true).await?;
    let chat_blocked_lines = chat_lines(&chat_blocked_pkts);
    assert!(
        broadcast_chats.lock().unwrap().is_empty(),
        "locked player chat must be cancelled before broadcast"
    );
    assert!(
        !chat_blocked_lines
            .iter()
            .any(|m| m.contains("secret_not_command")),
        "locked chat must never echo to player: {chat_blocked_lines:?}"
    );
    assert!(
        chat_blocked_lines.iter().any(|m| m.contains("/register")),
        "locked chat must trigger register action-blocked notice: {chat_blocked_lines:?}"
    );

    // 2. While locked: disallowed command `/plugins` is blocked with command-blocked notice
    alice.send_command("plugins").await?;
    let cmd_blocked_pkts = alice.collect_for(Duration::from_millis(250), true).await?;
    let cmd_blocked_lines = chat_lines(&cmd_blocked_pkts);
    assert!(
        cmd_blocked_lines
            .iter()
            .any(|m| m.contains("无法使用此指令") || m.contains("cannot use that command")),
        "disallowed command must emit command-blocked notice: {cmd_blocked_lines:?}"
    );
    assert!(
        !cmd_blocked_lines.iter().any(|m| m.contains("a05777mc-auth")),
        "/plugins output must NOT leak to locked player: {cmd_blocked_lines:?}"
    );

    // 3. Confirm initial 1.8.9 spawn teleport, then test XYZ movement rollback & 0 anticheat violations
    let (sx, sy, sz, syaw, spitch) =
        last_position_and_look(&join_pkts).expect("initial spawn PlayerPositionAndLook");
    alice
        .send_position_and_look(sx, sy, sz, syaw, spitch, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;

    // Attempt horizontal + vertical movement while locked
    alice.send_position(sx + 3.0, sy, sz, true).await?;
    let (rb_pos, _) = alice
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - sx).abs() < 0.25 && (*y - sy).abs() < 0.25 && (*z - sz).abs() < 0.25 =>
            {
                Some((*x, *y, *z))
            }
            _ => None,
        })
        .await?;
    assert!((rb_pos.0 - sx).abs() < 0.25);
    assert!((rb_pos.1 - sy).abs() < 0.25);
    assert!((rb_pos.2 - sz).abs() < 0.25);

    // Confirm rollback teleport, then send an aggressive upward movement to verify 0 AC violations/kicks
    alice
        .send_position_and_look(sx, sy, sz, syaw, spitch, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    alice.send_position(sx, sy + 2.5, sz, false).await?;
    let (_, _) = alice
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (*x - sx).abs() < 0.25 && (*y - sy).abs() < 0.25 && (*z - sz).abs() < 0.25
            )
            .then_some(())
        })
        .await?;

    assert!(
        handle.get_player(alice_uuid).is_some(),
        "Alice must NOT be kicked by anticheat during lockdown setbacks"
    );
    assert!(
        ac_violations.lock().unwrap().is_empty(),
        "locked player must incur 0 non-cancelled anticheat violations: {:?}",
        ac_violations.lock().unwrap()
    );
    assert!(
        ac_punishments.lock().unwrap().is_empty(),
        "locked player must incur 0 anticheat punishments/kicks: {:?}",
        ac_punishments.lock().unwrap()
    );

    // 4. Confirm rollback teleport, then send look-only rotation (`PlayerLook`) -> updates without setback!
    alice
        .send_position_and_look(sx, sy, sz, syaw, spitch, true)
        .await?;
    let _ = alice.collect_for(Duration::from_millis(120), true).await?;

    alice.send_look(135.0, -25.0, true).await?;
    let look_pkts = alice.collect_for(Duration::from_millis(220), true).await?;
    assert!(
        !look_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })),
        "pure PlayerLook rotation while locked must NOT trigger a setback teleport"
    );
    let snap_after_look = handle.get_player(alice_uuid).expect("Alice online");
    assert!(
        (snap_after_look.location.yaw - 135.0).abs() < 1.0
            && (snap_after_look.location.pitch - (-25.0)).abs() < 1.0,
        "look-only yaw/pitch should update smoothly, got: {:?}",
        snap_after_look.location
    );

    // 5. Invalid `/register` attempts keep Alice locked
    alice.send_command("register weak").await?;
    let _ = alice.collect_for(Duration::from_millis(150), true).await?;
    assert!(auth_api.is_locked(alice_uuid));
    assert!(!auth_api.is_authenticated(alice_uuid));

    alice.send_command("register 123 123").await?;
    let _ = alice.collect_for(Duration::from_millis(150), true).await?;
    assert!(auth_api.is_locked(alice_uuid));

    alice.send_command("register GoodPass99 WrongConfirm").await?;
    let mismatch_pkts = alice.collect_for(Duration::from_millis(150), true).await?;
    assert!(
        chat_lines(&mismatch_pkts)
            .iter()
            .any(|m| m.contains("不一致") || m.contains("do not match")),
        "mismatched passwords must notify player"
    );
    assert!(auth_api.is_locked(alice_uuid));

    // 6. Valid `/register GoodPass99 GoodPass99` unlocks, removes Blindness, restores Lobby hotbar!
    alice.send_command("register GoodPass99 GoodPass99").await?;
    let (_, mut reg_pkts) = alice
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    reg_pkts.extend(alice.collect_for(Duration::from_millis(150), true).await?);

    assert!(auth_api.is_authenticated(alice_uuid));
    assert!(!auth_api.is_locked(alice_uuid));
    assert!(auth_api.is_registered("Alice"));
    assert!(
        has_effect_remove(&reg_pkts, EFFECT_BLINDNESS),
        "Blindness removal packet must be sent on unlock"
    );
    assert!(
        handle
            .get_player_potion_effect(alice_uuid, EFFECT_BLINDNESS)
            .is_none(),
        "Blindness must be cleared on server state after unlock"
    );

    // Verify LobbyPlugin's 4 hotbar items were restored intact!
    assert_eq!(
        handle
            .get_player_slot(alice_uuid, SLOT_GAME_SELECTOR)
            .map(|i| i.item_id),
        Some(ITEM_COMPASS),
        "Lobby compass hotbar item must be restored after unlock"
    );
    assert_eq!(
        handle
            .get_player_slot(alice_uuid, SLOT_QUICK_PLAY)
            .map(|i| i.item_id),
        Some(ITEM_NETHER_STAR),
        "Lobby quick-play nether star must be restored after unlock"
    );
    assert_eq!(
        handle
            .get_player_slot(alice_uuid, SLOT_STATS)
            .map(|i| i.item_id),
        Some(ITEM_EMERALD),
        "Lobby stats emerald must be restored after unlock"
    );
    assert_eq!(
        handle
            .get_player_slot(alice_uuid, SLOT_VISIBILITY)
            .map(|i| i.item_id),
        Some(ITEM_DYE),
        "Lobby visibility dye must be restored after unlock"
    );

    // 7. Post-unlock chat succeeds and broadcasts normally
    alice.send_chat("hello lobby").await?;
    let (chat_msg, _) = alice
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("hello lobby") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(chat_msg.contains("Alice"));
    assert!(
        broadcast_chats
            .lock()
            .unwrap()
            .iter()
            .any(|(u, m)| *u == alice_uuid && m == "hello lobby"),
        "post-unlock chat must broadcast without cancellation"
    );

    alice.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;

    // 8. Verify `auth.json` persistence: PBKDF2-SHA256 hash, ZERO plaintext password, Unix 0o600
    assert!(data_path.is_file(), "auth.json must be flushed to disk");
    let raw_json = std::fs::read_to_string(&data_path)?;
    assert!(
        !raw_json.contains("GoodPass99"),
        "auth.json must NEVER store plaintext passwords"
    );
    assert!(
        raw_json.contains("$pbkdf2-sha256$"),
        "auth.json must persist PBKDF2-HMAC-SHA256 password hash"
    );
    let parsed: AuthStorageFile = serde_json::from_str(&raw_json)?;
    let alice_acct = parsed
        .accounts
        .get("alice")
        .expect("alice account in auth.json");
    assert_eq!(alice_acct.username, "Alice");
    assert!(alice_acct.password_hash.starts_with("$pbkdf2-sha256$"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&data_path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "auth.json must have mode 0600, got {mode:o}");
    }

    Ok(())
}

// ============================================================================
// 2. Same-IP session resume, `/logout`, restart persistence, `/changepassword`,
//    and `/unregister`
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_same_ip_session_resume_logout_and_restart_persistence() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("auth.json");

    let mut auth_cfg = fast_auth_config();
    auth_cfg.session_enabled = true;
    auth_cfg.session_timeout_seconds = 600;

    // --- Server instance #1 ---
    let server1 = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(
            auth_cfg.clone(),
            &data_path,
        )))
        .build()?
        .start()?;
    let addr1 = server1.local_addr();
    let handle1 = server1.server_handle();
    let api1 = auth_api_from(&server1);

    // Bob registers
    let (mut bob, _) = login_and_collect_join(addr1, ProtocolVersion::V1_8_9, "Bob").await?;
    let bob_uuid = bob.uuid().expect("Bob uuid");
    assert!(api1.is_locked(bob_uuid));

    bob.send_command("register MyPass1234 MyPass1234").await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api1.is_authenticated(bob_uuid));

    // Bob disconnects and reconnects from same IP (127.0.0.1) -> auto-authenticated!
    bob.disconnect().await?;
    assert!(wait_player_offline(&handle1, bob_uuid, Duration::from_secs(3)).await);

    let (mut bob, resume_pkts) =
        login_and_collect_join(addr1, ProtocolVersion::V1_8_9, "Bob").await?;
    let resume_chats = chat_lines(&resume_pkts);
    assert!(
        resume_chats
            .iter()
            .any(|m| m.contains("恢复登录会话") || m.contains("Session restored")),
        "same-IP reconnect must notify session resume; got: {resume_chats:?}"
    );
    assert!(api1.is_authenticated(bob_uuid));
    assert!(!api1.is_locked(bob_uuid));
    assert!(
        !has_effect_apply(&resume_pkts, EFFECT_BLINDNESS),
        "session-resumed player must not receive Blindness"
    );
    assert!(handle1
        .get_player_potion_effect(bob_uuid, EFFECT_BLINDNESS)
        .is_none());

    // Bob runs `/logout` -> re-locked (Blindness applied, chat blocked, persisted session cleared)
    bob.send_command("logout").await?;
    let (_, mut logout_pkts) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("退出登录")
                    || message.to_plain_text().contains("logged out") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    logout_pkts.extend(bob.collect_for(Duration::from_millis(120), true).await?);
    assert!(api1.is_locked(bob_uuid));
    assert!(!api1.is_authenticated(bob_uuid));
    assert!(has_effect_apply(&logout_pkts, EFFECT_BLINDNESS));
    assert!(handle1
        .get_player_potion_effect(bob_uuid, EFFECT_BLINDNESS)
        .is_some());

    bob.send_chat("blocked_after_logout").await?;
    let after_logout_pkts = bob.collect_for(Duration::from_millis(200), true).await?;
    assert!(
        !chat_lines(&after_logout_pkts)
            .iter()
            .any(|m| m.contains("blocked_after_logout")),
        "chat must be blocked after /logout"
    );

    bob.disconnect().await?;
    assert!(wait_player_offline(&handle1, bob_uuid, Duration::from_secs(3)).await);

    // Restart server pointing at the SAME `auth.json`
    server1.shutdown();
    server1.wait_stopped().await;

    // --- Server instance #2 ---
    let server2 = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg, &data_path)))
        .build()?
        .start()?;
    let addr2 = server2.local_addr();
    let handle2 = server2.server_handle();
    let api2 = auth_api_from(&server2);

    assert!(
        api2.is_registered("Bob"),
        "Bob's account must reload from auth.json after server restart"
    );

    // Bob reconnects -> must be locked (session cleared by /logout before restart)
    let (mut bob, rejoin_pkts) =
        login_and_collect_join(addr2, ProtocolVersion::V1_8_9, "Bob").await?;
    assert!(api2.is_locked(bob_uuid));
    assert!(!api2.is_authenticated(bob_uuid));
    assert!(
        chat_lines(&rejoin_pkts)
            .iter()
            .any(|m| m.contains("/login")),
        "restarted Bob after /logout must receive /login prompt"
    );

    // Login with persisted password `/login MyPass1234` -> unlocked!
    bob.send_command("login MyPass1234").await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api2.is_authenticated(bob_uuid));
    assert!(!api2.is_locked(bob_uuid));

    // Bob runs `/changepassword MyPass1234 NewPass5678`
    bob.send_command("changepassword MyPass1234 NewPass5678")
        .await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("密码修改成功")
                    || message.to_plain_text().contains("password has been updated") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    // Disconnect & reconnect -> session cleared by password change (locked!)
    bob.disconnect().await?;
    assert!(wait_player_offline(&handle2, bob_uuid, Duration::from_secs(3)).await);

    let (mut bob, _) = login_and_collect_join(addr2, ProtocolVersion::V1_8_9, "Bob").await?;
    assert!(
        api2.is_locked(bob_uuid),
        "password change must clear saved same-IP session"
    );

    // Old password fails
    bob.send_command("login MyPass1234").await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("密码错误")
                    || message.to_plain_text().contains("Incorrect password") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api2.is_locked(bob_uuid));

    // New password succeeds
    bob.send_command("login NewPass5678").await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api2.is_authenticated(bob_uuid));

    // Bob runs `/unregister NewPass5678` -> removed from storage & re-locked as unregistered
    bob.send_command("unregister NewPass5678").await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("账号已注销")
                    || message.to_plain_text().contains("unregistered") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(!api2.is_registered("Bob"));
    assert!(api2.is_locked(bob_uuid));
    assert!(!api2.is_authenticated(bob_uuid));

    // Attempting `/login` after `/unregister` confirms unregistered state
    bob.send_command("login NewPass5678").await?;
    let (_, _) = bob
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("尚未注册")
                    || message.to_plain_text().contains("not registered") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    bob.disconnect().await?;
    server2.shutdown();
    server2.wait_stopped().await;

    let saved: AuthStorageFile = serde_json::from_str(&std::fs::read_to_string(&data_path)?)?;
    assert!(
        !saved.accounts.contains_key("bob"),
        "unregistered account must be deleted from persisted auth.json"
    );
    Ok(())
}

// ============================================================================
// 3. Brute-force lockout, exact-case anti-spoofing, and per-IP account cap
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_bruteforce_lockout_exact_case_and_ip_cap() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("auth.json");

    let auth_cfg = AuthConfig {
        pbkdf2_iterations: 10_000,
        max_failed_attempts: 3,
        lockout_seconds: 120,
        max_accounts_per_ip: 2,
        enforce_exact_username_case: true,
        ..AuthConfig::default()
    }
    .normalized();

    let server = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg, &data_path)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let api = auth_api_from(&server);

    // Account #1 on 127.0.0.1
    let (mut p1, _) = login_and_collect_join(addr, ProtocolVersion::V1_8_9, "PlayerOne").await?;
    let p1_uuid = p1.uuid().expect("PlayerOne uuid");
    p1.send_command("register ValidPass11 ValidPass11").await?;
    let (_, _) = p1
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(p1_uuid));

    // Account #2 on 127.0.0.1
    let (mut p2, _) = login_and_collect_join(addr, ProtocolVersion::V1_8_9, "PlayerTwo").await?;
    let p2_uuid = p2.uuid().expect("PlayerTwo uuid");
    p2.send_command("register ValidPass22 ValidPass22").await?;
    let (_, _) = p2
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(p2_uuid));

    // Account #3 on 127.0.0.1 -> rejected by per-IP cap (2)!
    let (mut p3, _) = login_and_collect_join(addr, ProtocolVersion::V1_8_9, "PlayerThree").await?;
    let p3_uuid = p3.uuid().expect("PlayerThree uuid");
    p3.send_command("register ValidPass99 ValidPass99").await?;
    let (cap_msg, _) = p3
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('2')
                    && (message.to_plain_text().contains("IP")
                        || message.to_plain_text().contains("限制")) =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(cap_msg.contains('2'));
    assert!(api.is_locked(p3_uuid));
    assert!(!api.is_registered("PlayerThree"));

    // Log out and disconnect `PlayerOne` so we can test PreLogin exact-case & brute-force login
    p1.send_command("logout").await?;
    let (_, _) = p1
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("退出登录")
                    || message.to_plain_text().contains("logged out") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    p1.disconnect().await?;
    assert!(wait_player_offline(&handle, p1_uuid, Duration::from_secs(3)).await);

    // Exact-case anti-spoofing: connecting as `playerone` (wrong case) rejected in Login phase!
    match MockMcClient::login_direct(addr, "playerone", "127.0.0.1", addr.port()).await? {
        LoginOutcome::Disconnected(reason) => {
            let text = reason.to_plain_text();
            assert!(
                text.contains("PlayerOne"),
                "exact-case LoginDisconnect must name registered capitalization 'PlayerOne'; got: {text}"
            );
        }
        LoginOutcome::Success { .. } => {
            anyhow::bail!("wrong-case username 'playerone' must be rejected during Login phase");
        }
    }

    // Brute-force lockout: `PlayerOne` reconnects (locked) and submits 3 wrong passwords
    let (mut p1, _) = login_and_collect_join(addr, ProtocolVersion::V1_8_9, "PlayerOne").await?;
    assert!(api.is_locked(p1_uuid));

    // Attempt 1 -> 2 remaining
    p1.send_command("login WrongAttempt1").await?;
    let (msg1, _) = p1
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('2')
                    && (message.to_plain_text().contains("密码错误")
                        || message.to_plain_text().contains("Incorrect password")) =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(msg1.contains('2'));

    // Attempt 2 -> 1 remaining
    p1.send_command("login WrongAttempt2").await?;
    let (msg2, _) = p1
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('1')
                    && (message.to_plain_text().contains("密码错误")
                        || message.to_plain_text().contains("Incorrect password")) =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(msg2.contains('1'));

    // Attempt 3 -> kicked with lockout message!
    p1.send_command("login WrongAttempt3").await?;
    let (kick_reason, _) = p1
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        kick_reason.contains("锁定")
            || kick_reason.contains("Too many failed")
            || kick_reason.contains("错误次数过多"),
        "3rd failure must kick with lockout reason; got: {kick_reason}"
    );
    assert!(wait_player_offline(&handle, p1_uuid, Duration::from_secs(3)).await);

    // Immediate TCP reconnect as `PlayerOne` rejected during Login phase by `PlayerPreLoginEvent`!
    match MockMcClient::login_direct(addr, "PlayerOne", "127.0.0.1", addr.port()).await? {
        LoginOutcome::Disconnected(reason) => {
            let text = reason.to_plain_text();
            assert!(
                text.contains("锁定")
                    || text.contains("Too many failed")
                    || text.contains("错误次数过多"),
                "locked-out reconnect must be rejected during Login phase; got: {text}"
            );
        }
        LoginOutcome::Success { .. } => {
            anyhow::bail!("locked-out PlayerOne must be rejected during Login phase");
        }
    }

    p2.disconnect().await?;
    p3.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 4. Timeout kick (`auth_timeout_seconds = 10`) & `/auth` admin commands
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_timeout_kick_and_admin_commands() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config_path = dir.path().join("auth.toml");
    let data_path = dir.path().join("auth.json");

    std::fs::write(
        &config_path,
        concat!(
            "enabled = true\n",
            "pbkdf2_iterations = 10000\n",
            "auth_timeout_seconds = 10\n",
            "reminder_interval_seconds = 3\n",
            "min_password_length = 6\n",
            "max_accounts_per_ip = 5\n",
            "session_enabled = false\n",
        ),
    )?;

    let server = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_paths(&config_path, &data_path)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let api = auth_api_from(&server);

    // Connect `TimeoutGuest` immediately so the 10s auth timeout ticks concurrently while we run
    // all admin command checks below (~1s).
    let (mut timeout_guest, _) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "TimeoutGuest").await?;
    let timeout_uuid = timeout_guest.uuid().expect("TimeoutGuest uuid");
    assert!(api.is_locked(timeout_uuid));

    // 1. Console `auth register Charlie TempPass99`
    assert_eq!(
        dispatch_console(&server, "auth register Charlie TempPass99"),
        CommandDispatchResult::Executed
    );
    assert!(api.is_registered("Charlie"));

    // Charlie joins locked as registered, logs in with TempPass99
    let (mut charlie, charlie_join) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "Charlie").await?;
    let charlie_uuid = charlie.uuid().expect("Charlie uuid");
    assert!(api.is_locked(charlie_uuid));
    assert!(
        chat_lines(&charlie_join)
            .iter()
            .any(|m| m.contains("/login")),
        "admin-registered Charlie must be prompted to /login"
    );

    charlie.send_command("login TempPass99").await?;
    let (_, _) = charlie
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(charlie_uuid));

    // 2. Non-OP player `Charlie` running `/auth info Charlie` is denied (`NoPermission`)
    let non_op_res = server.plugin_commands().dispatch_with_services(
        CommandSender::Player {
            uuid: charlie_uuid,
            name: "Charlie".to_string(),
        },
        "/auth info Charlie",
        Arc::clone(&handle),
        server.permissions(),
        BungeeApi::new(Arc::clone(&handle)),
        server.services(),
    );
    assert_eq!(
        non_op_res,
        CommandDispatchResult::NoPermission(PERM_AUTH_ADMIN.to_string())
    );

    charlie.send_command("auth info Charlie").await?;
    let (denied_msg, _) = charlie
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains(PERM_AUTH_ADMIN)
                    || message.to_plain_text().contains("没有权限")
                    || message.to_plain_text().contains("permission") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(denied_msg.contains(PERM_AUTH_ADMIN));

    // 3. Console `auth changepassword Charlie AdminNew99` -> immediately re-locks online Charlie
    assert_eq!(
        dispatch_console(&server, "auth changepassword Charlie AdminNew99"),
        CommandDispatchResult::Executed
    );
    assert!(
        api.is_locked(charlie_uuid),
        "admin changepassword must immediately re-lock online target"
    );
    assert!(!api.is_authenticated(charlie_uuid));
    assert!(
        handle
            .get_player_potion_effect(charlie_uuid, EFFECT_BLINDNESS)
            .is_some(),
        "re-locked target must receive Blindness"
    );
    let (_, cp_pkts) = charlie
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("重置你的账号密码")
                    || message.to_plain_text().contains("reset your password") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(
        has_effect_apply(&cp_pkts, EFFECT_BLINDNESS),
        "re-locked target must receive Blindness packet over TCP"
    );
    // Old password rejected, admin-set new password accepted
    charlie.send_command("login TempPass99").await?;
    let (_, _) = charlie
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("密码错误")
                    || message.to_plain_text().contains("Incorrect password") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_locked(charlie_uuid));
    charlie.send_command("login AdminNew99").await?;
    let (_, _) = charlie
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(charlie_uuid));
    assert!(!api.is_locked(charlie_uuid));

    // 4. Console `auth info Charlie` + OP player `/auth info Charlie` over TCP (never leaks password/hash!)
    assert_eq!(
        dispatch_console(&server, "auth info Charlie"),
        CommandDispatchResult::Executed
    );

    let (mut admin_op, _) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "AdminOp").await?;
    let admin_uuid = admin_op.uuid().expect("AdminOp uuid");
    server.add_op_and_persist(admin_uuid, Some("AdminOp".to_string()));
    assert_eq!(
        dispatch_console(&server, "auth forcelogin AdminOp"),
        CommandDispatchResult::Executed
    );
    let _ = admin_op.collect_for(Duration::from_millis(150), true).await?;

    admin_op.send_command("auth info Charlie").await?;
    let (first_info_pkt, mut info_pkts) = admin_op
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Charlie") =>
            {
                Some(pkt.clone())
            }
            _ => None,
        })
        .await?;
    info_pkts.push(first_info_pkt);
    info_pkts.extend(admin_op.collect_for(Duration::from_millis(150), true).await?);
    let info_lines = chat_lines(&info_pkts);
    let joined_info = info_lines.join("\n");
    assert!(
        info_lines.len() >= 5,
        "auth info should emit all 5 account detail lines; got {}: {joined_info}",
        info_lines.len()
    );
    assert!(
        joined_info.contains("Charlie"),
        "auth info output must contain Charlie; got: {joined_info}"
    );
    assert!(
        !joined_info.contains("TempPass99")
            && !joined_info.contains("AdminNew99")
            && !joined_info.contains("$pbkdf2-sha256$"),
        "auth info must NEVER reveal plaintext passwords or PBKDF2 hashes: {joined_info}"
    );

    // 5. Console `auth forcelogin Dave` on locked `Dave`
    let (mut dave, _) = login_and_collect_join(addr, ProtocolVersion::V1_8_9, "Dave").await?;
    let dave_uuid = dave.uuid().expect("Dave uuid");
    assert!(api.is_locked(dave_uuid));

    assert_eq!(
        dispatch_console(&server, "auth forcelogin Dave"),
        CommandDispatchResult::Executed
    );
    let (_, mut fl_pkts) = dave
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("跳过登录验证")
                    || message.to_plain_text().contains("logged you in") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    fl_pkts.extend(dave.collect_for(Duration::from_millis(120), true).await?);
    assert!(api.is_authenticated(dave_uuid));
    assert!(!api.is_locked(dave_uuid));
    assert!(has_effect_remove(&fl_pkts, EFFECT_BLINDNESS));

    // 6. Console `auth unregister Charlie` -> deletes account & immediately re-locks online Charlie
    assert_eq!(
        dispatch_console(&server, "auth unregister Charlie"),
        CommandDispatchResult::Executed
    );
    assert!(!api.is_registered("Charlie"));
    assert!(api.is_locked(charlie_uuid));
    assert!(!api.is_authenticated(charlie_uuid));

    // 7. Console `auth reload` -> update `min_password_length = 8` on disk and verify live effect
    std::fs::write(
        &config_path,
        concat!(
            "enabled = true\n",
            "pbkdf2_iterations = 10000\n",
            "auth_timeout_seconds = 10\n",
            "reminder_interval_seconds = 3\n",
            "min_password_length = 8\n",
            "max_accounts_per_ip = 5\n",
            "session_enabled = false\n",
        ),
    )?;
    assert_eq!(
        dispatch_console(&server, "auth reload"),
        CommandDispatchResult::Executed
    );

    // 7-char password rejected after reload raised min_password_length to 8
    let _ = charlie.collect_for(Duration::from_millis(120), true).await?;
    charlie.send_command("register Seven77 Seven77").await?;
    let (too_short_msg, _) = charlie
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('8')
                    && (message.to_plain_text().contains("不能少于")
                        || message.to_plain_text().contains("at least")) =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(too_short_msg.contains('8'));
    assert!(api.is_locked(charlie_uuid));

    // 8-char password succeeds
    charlie.send_command("register Eight888 Eight888").await?;
    let (_, _) = charlie
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(charlie_uuid));

    // 8. Await `TimeoutGuest` 10-second authentication timeout kick
    let (timeout_reason, _) = timeout_guest
        .recv_until(Duration::from_secs(14), true, |pkt| match pkt {
            PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        timeout_reason.contains("超时") || timeout_reason.contains("timed out"),
        "unauthenticated timeout must kick with timeout reason; got: {timeout_reason}"
    );
    assert!(wait_player_offline(&handle, timeout_uuid, Duration::from_secs(3)).await);
    assert!(
        wait_player_unlocked(&api, timeout_uuid, Duration::from_secs(3)).await,
        "timeout-kicked player's lockdown state must be cleared once PlayerQuitEvent completes"
    );

    charlie.disconnect().await?;
    admin_op.disconnect().await?;
    dave.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 5. Modern clients (`1.21.4` & `26.4.1`) `ChatCommand` without leading `'/'`
//    AND `online_mode = true` auto-skip when `require_in_online_mode = false`
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_modern_client_chat_command_and_online_mode_skip() -> anyhow::Result<()> {
    // --- Part A: Modern protocol clients sending `ChatCommand` without leading `'/'` ---
    let dir_a = tempfile::tempdir()?;
    let data_path_a = dir_a.path().join("auth.json");
    let mut cfg_a = fast_auth_config();
    cfg_a.session_enabled = false;

    let server_a = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(cfg_a, &data_path_a)))
        .build()?
        .start()?;
    let addr_a = server_a.local_addr();
    let handle_a = server_a.server_handle();
    let api_a = auth_api_from(&server_a);

    for (ver, username, login_cmd) in [
        (ProtocolVersion::V1_21_4, "Modern1214", "login ModPass99"),
        (ProtocolVersion::V26_4_1, "Modern2641", "l ModPass99"),
    ] {
        let (mut cli, _) = login_and_collect_join(addr_a, ver, username).await?;
        let uuid = cli.uuid().expect("modern client uuid");
        assert!(api_a.is_locked(uuid), "{username} ({ver:?}) must join locked");
        assert!(handle_a
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_some());

        // Disallowed command sent as modern `ChatCommand` (no leading '/') is intercepted
        cli.send_command("plugins").await?;
        let blocked = cli.collect_for(Duration::from_millis(200), true).await?;
        assert!(
            chat_lines(&blocked)
                .iter()
                .any(|m| m.contains("无法使用此指令") || m.contains("cannot use that command")),
            "{username} ({ver:?}) disallowed ChatCommand must be blocked"
        );

        // Register via modern `ChatCommand` (`register ModPass99 ModPass99`, no leading '/')
        cli.send_command("register ModPass99 ModPass99").await?;
        let (_, _) = cli
            .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("注册成功")
                        || message.to_plain_text().contains("Registration complete") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;
        assert!(api_a.is_authenticated(uuid));
        assert!(!api_a.is_locked(uuid));
        assert!(handle_a
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_none());

        // Reconnect and verify `/login` via modern `ChatCommand`
        cli.disconnect().await?;
        assert!(wait_player_offline(&handle_a, uuid, Duration::from_secs(3)).await);

        let (mut cli, _) = login_and_collect_join(addr_a, ver, username).await?;
        assert!(api_a.is_locked(uuid));
        cli.send_command(login_cmd).await?;
        let (_, _) = cli
            .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("登录成功")
                        || message.to_plain_text().contains("Logged in successfully") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;
        assert!(api_a.is_authenticated(uuid));
        assert!(!api_a.is_locked(uuid));

        cli.disconnect().await?;
        assert!(wait_player_offline(&handle_a, uuid, Duration::from_secs(3)).await);
    }

    server_a.shutdown();
    server_a.wait_stopped().await;

    // --- Part B: `online_mode = true` with mock `MojangSessionVerifier` auto-skips lockdown ---
    let dir_b = tempfile::tempdir()?;
    let data_path_b = dir_b.path().join("auth.json");

    let mock_http = TcpListener::bind("127.0.0.1:0")?;
    let mock_addr = mock_http.local_addr()?;
    let expected_auth: Arc<Mutex<Option<(String, String, String)>>> = Arc::new(Mutex::new(None));
    let expected_auth_bg = Arc::clone(&expected_auth);

    let http_thread = std::thread::spawn(move || {
        if let Ok((mut s, _)) = mock_http.accept() {
            let mut reader = BufReader::new(s.try_clone().unwrap());
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            loop {
                let mut h = String::new();
                if reader.read_line(&mut h).unwrap_or(0) <= 2 {
                    break;
                }
            }
            let path = req_line.split_whitespace().nth(1).unwrap_or("/");
            let expected = expected_auth_bg.lock().unwrap().clone();
            let (status, body) = match expected {
                Some((uname, uuid_nodash, digest))
                    if !digest.is_empty()
                        && path.contains(&format!("username={uname}"))
                        && path.contains(&format!("serverId={digest}")) =>
                {
                    (
                        "200 OK",
                        format!(r#"{{"id":"{uuid_nodash}","name":"{uname}","properties":[]}}"#),
                    )
                }
                _ => ("204 No Content", String::new()),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(resp.as_bytes());
            let _ = s.flush();
        }
    });

    let mut online_srv_cfg = base_offline_server_config();
    online_srv_cfg.network.online_mode = true;
    let verifier = MojangSessionVerifier::with_endpoint(
        format!("http://{mock_addr}/session/minecraft/hasJoined"),
        true,
    );
    let mut online_auth_cfg = fast_auth_config();
    online_auth_cfg.require_in_online_mode = false;

    let server_b = ServerBuilder::new(online_srv_cfg)
        .with_auth_provider(Arc::new(verifier))
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(
            online_auth_cfg,
            &data_path_b,
        )))
        .build()?
        .start()?;
    let addr_b = server_b.local_addr();
    let handle_b = server_b.server_handle();
    let api_b = auth_api_from(&server_b);

    let official_uuid_nodash = "11223344556677889900aabbccddeeff";
    let official_uuid = Uuid::parse_str("11223344-5566-7788-9900-aabbccddeeff")?;
    let expected_for_client = Arc::clone(&expected_auth);
    let mut online_cli = MockMcClient::connect_and_login_v26_4_online(
        addr_b,
        ProtocolVersion::V26_4_1,
        "OfficialUser",
        [0x55u8; 32],
        move |digest| {
            *expected_for_client.lock().unwrap() = Some((
                "OfficialUser".to_string(),
                official_uuid_nodash.to_string(),
                digest.to_string(),
            ));
        },
    )
    .await?;
    assert_eq!(online_cli.uuid(), Some(official_uuid));

    let (_, mut init_pkts) = online_cli
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    init_pkts.extend(
        online_cli
            .collect_for(Duration::from_millis(200), true)
            .await?,
    );

    // Must be completely unrestricted in online_mode=true when require_in_online_mode=false
    assert!(!api_b.is_locked(official_uuid));
    assert!(api_b.is_authenticated(official_uuid));
    assert!(handle_b
        .get_player_potion_effect(official_uuid, EFFECT_BLINDNESS)
        .is_none());
    assert!(!has_effect_apply(&init_pkts, EFFECT_BLINDNESS));
    assert!(
        !chat_lines(&init_pkts)
            .iter()
            .any(|m| m.contains("/register") || m.contains("/login")),
        "online-mode player must not be prompted to register/login"
    );

    // Chat immediately succeeds without registration
    online_cli.send_chat("official online chat").await?;
    let (echoed, _) = online_cli
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("official online chat") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(echoed.contains("OfficialUser"));

    online_cli.disconnect().await?;
    server_b.shutdown();
    server_b.wait_stopped().await;
    let _ = http_thread.join();
    Ok(())
}

// ============================================================================
// 6. Dynamic `cdylib` (`.so`/`.dylib`/`.dll`) plugin loading over live TCP
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_e2e_dynamic_cdylib_plugin_load() -> anyhow::Result<()> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir.parent().unwrap().parent().unwrap();
    let lib_name = format!(
        "{}a05777mc_auth.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );
    let cdylib_src = ["debug", "release"]
        .into_iter()
        .map(|p| workspace_root.join("target").join(p).join(&lib_name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| {
            panic!("missing {lib_name}; build via `cargo build --lib -p a05777mc-auth` first")
        });

    let dir = tempfile::tempdir()?;
    let plugins_dir = dir.path().join("plugins");
    let plugin_data = plugins_dir.join("a05777mc-auth");
    std::fs::create_dir_all(&plugin_data)?;
    std::fs::copy(&cdylib_src, plugins_dir.join(&lib_name))?;
    std::fs::write(
        plugin_data.join("auth.toml"),
        "enabled = true\npbkdf2_iterations = 10000\n",
    )?;

    let mut cfg = base_offline_server_config();
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    assert!(
        handle
            .loaded_plugins()
            .iter()
            .any(|p| p.id == "a05777mc-auth"),
        "a05777mc-auth cdylib must be loaded dynamically"
    );

    let registered_cmds: Vec<String> = server
        .plugin_commands()
        .list_commands()
        .into_iter()
        .map(|c| c.name)
        .collect();
    for expected in [
        "register",
        "login",
        "changepassword",
        "logout",
        "unregister",
        "auth",
    ] {
        assert!(
            registered_cmds.iter().any(|c| c == expected),
            "dynamic cdylib must register /{expected}; got: {registered_cmds:?}"
        );
    }

    // Verify cross-DSO `AuthApi` service resolution across the `.so` boundary
    let api = auth_api_from(&server);

    // Connect offline 1.8.9 client -> locked by dynamically loaded `a05777mc-auth`
    let (mut client, join_pkts) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "DynPlayer").await?;
    let uuid = client.uuid().expect("DynPlayer uuid");
    assert!(api.is_locked(uuid));
    assert!(!api.is_authenticated(uuid));
    assert!(
        chat_lines(&join_pkts)
            .iter()
            .any(|m| m.contains("/register")),
        "dynamically loaded auth plugin must prompt /register"
    );
    assert!(handle
        .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
        .is_some());

    // Register via live TCP -> unlocks cleanly
    client.send_command("register DynPass99 DynPass99").await?;
    let (_, _) = client
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(uuid));
    assert!(!api.is_locked(uuid));
    assert!(handle
        .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
        .is_none());

    client.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;

    // Verify isolated `auth.json` inside temp plugin data_dir (zero workspace pollution)
    let dyn_data = plugin_data.join("auth.json");
    assert!(dyn_data.is_file(), "dynamic plugin must persist auth.json inside its data_dir");
    let raw = std::fs::read_to_string(&dyn_data)?;
    assert!(raw.contains("DynPlayer"));
    assert!(raw.contains("$pbkdf2-sha256$"));
    assert!(!raw.contains("DynPass99"));
    Ok(())
}

// ============================================================================
// Wave R1/R2 E2E Regression Helpers
// ============================================================================

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn assert_packets_no_cjk(label: &str, packets: &[PlayClientbound]) {
    for pkt in packets {
        match pkt {
            PlayClientbound::ChatMessage { message, .. } => {
                let text = message.to_plain_text();
                assert!(!has_cjk(&text), "{label}: ChatMessage contained CJK: {text}");
            }
            PlayClientbound::Title(TitleAction::SetTitle(c) | TitleAction::SetSubtitle(c)) => {
                let text = c.to_plain_text();
                assert!(!has_cjk(&text), "{label}: Title contained CJK: {text}");
            }
            PlayClientbound::PlayerListHeaderAndFooter { header, footer } => {
                let h = header.to_plain_text();
                let f = footer.to_plain_text();
                assert!(!has_cjk(&h), "{label}: TabList header contained CJK: {h}");
                assert!(!has_cjk(&f), "{label}: TabList footer contained CJK: {f}");
            }
            PlayClientbound::Disconnect { reason } => {
                let text = reason.to_plain_text();
                assert!(!has_cjk(&text), "{label}: Disconnect contained CJK: {text}");
            }
            _ => {}
        }
    }
}

fn action_bar_lines(packets: &[PlayClientbound]) -> Vec<String> {
    packets
        .iter()
        .filter_map(|pkt| match pkt {
            PlayClientbound::ChatMessage {
                message,
                position: ChatPosition::ActionBar,
            } => Some(message.to_plain_text()),
            _ => None,
        })
        .collect()
}

fn assert_lobby_hotbar_present(handle: &Arc<dyn ServerHandle>, uuid: Uuid, ctx: &str) {
    assert_eq!(
        handle
            .get_player_slot(uuid, SLOT_GAME_SELECTOR)
            .map(|i| i.item_id),
        Some(ITEM_COMPASS),
        "{ctx}: Lobby compass hotbar item must be present"
    );
    assert_eq!(
        handle
            .get_player_slot(uuid, SLOT_QUICK_PLAY)
            .map(|i| i.item_id),
        Some(ITEM_NETHER_STAR),
        "{ctx}: Lobby quick-play nether star must be present"
    );
    assert_eq!(
        handle
            .get_player_slot(uuid, SLOT_STATS)
            .map(|i| i.item_id),
        Some(ITEM_EMERALD),
        "{ctx}: Lobby stats emerald must be present"
    );
    assert_eq!(
        handle
            .get_player_slot(uuid, SLOT_VISIBILITY)
            .map(|i| i.item_id),
        Some(ITEM_DYE),
        "{ctx}: Lobby visibility dye must be present"
    );
}

async fn login_bungeecord_and_collect_join(
    addr: SocketAddr,
    username: &str,
    forwarded_ip: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let outcome = MockMcClient::login_bungeecord_fields(
        addr,
        username,
        "play.example.com",
        forwarded_ip,
        offline_uuid(username),
        Vec::new(),
        false,
    )
    .await?;
    let mut client = match outcome {
        LoginOutcome::Success { client, .. } => *client,
        LoginOutcome::Disconnected(reason) => {
            anyhow::bail!(
                "BungeeCord login rejected for '{username}' ({forwarded_ip}): {}",
                reason.to_plain_text()
            );
        }
    };
    let mut all = Vec::new();
    let (_, initial) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    all.extend(initial);
    let extra = client.collect_for(Duration::from_millis(220), true).await?;
    all.extend(extra);
    Ok((client, all))
}

/// Thin delegating [`ServerHandle`] wrapper capturing `send_console_message` replies for
/// console-command output assertions.
struct ConsoleCaptureHandle {
    inner: Arc<dyn ServerHandle>,
    lines: Arc<Mutex<Vec<String>>>,
}

impl ConsoleCaptureHandle {
    fn wrap(inner: Arc<dyn ServerHandle>) -> (Arc<dyn ServerHandle>, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let wrapped = Arc::new(Self {
            inner,
            lines: Arc::clone(&lines),
        });
        (wrapped, lines)
    }
}

impl ServerHandle for ConsoleCaptureHandle {
    fn server_version(&self) -> &str {
        self.inner.server_version()
    }
    fn config(&self) -> ServerConfig {
        self.inner.config()
    }
    fn language(&self) -> ServerLanguage {
        self.inner.language()
    }
    fn online_players(&self) -> Vec<PlayerSnapshot> {
        self.inner.online_players()
    }
    fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
        self.inner.get_player(uuid)
    }
    fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
        self.inner.get_player_by_name(name)
    }
    fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
        self.inner.send_message(uuid, message)
    }
    fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
        self.inner.send_action_bar(uuid, message)
    }
    fn send_title(
        &self,
        uuid: Uuid,
        title: Option<ChatComponent>,
        subtitle: Option<ChatComponent>,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> anyhow::Result<()> {
        self.inner
            .send_title(uuid, title, subtitle, fade_in, stay, fade_out)
    }
    fn broadcast(&self, message: ChatComponent) {
        self.inner.broadcast(message);
    }
    fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
        self.inner.kick_player(uuid, reason)
    }
    fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
        self.inner.teleport_player(uuid, location)
    }
    fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
        self.inner.set_gamemode(uuid, gamemode)
    }
    fn send_plugin_message(&self, uuid: Uuid, channel: &str, data: &[u8]) -> anyhow::Result<()> {
        self.inner.send_plugin_message(uuid, channel, data)
    }
    fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
        self.inner.get_block(pos)
    }
    fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
        self.inner.set_block(pos, state)
    }
    fn world_time(&self) -> i64 {
        self.inner.world_time()
    }
    fn set_world_time(&self, time: i64) {
        self.inner.set_world_time(time);
    }
    fn tps(&self) -> f64 {
        self.inner.tps()
    }
    fn save_world(&self) -> anyhow::Result<()> {
        self.inner.save_world()
    }
    fn request_shutdown(&self) {
        self.inner.request_shutdown();
    }
    fn loaded_plugins(&self) -> Vec<PluginMetadata> {
        self.inner.loaded_plugins()
    }
    fn send_console_message(&self, message: ChatComponent) {
        self.lines.lock().unwrap().push(message.to_plain_text());
        self.inner.send_console_message(message);
    }
}

// ============================================================================
// 7. Cross-world Lobby join (`world` -> `bw_lobby`), Session Resume hotbar
//    preservation, Title Reset / ActionBar clear, zero spurious CloseWindow(0),
//    and `/l` vs `/lobby` & `/hub` non-collision
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_lobby_cross_world_join_session_resume_and_l_alias() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("auth.json");
    let bw_lobby_dir = dir.path().join("bw_lobby");
    std::fs::create_dir_all(&bw_lobby_dir)?;

    let mut auth_cfg = fast_auth_config();
    auth_cfg.session_enabled = true;
    auth_cfg.session_timeout_seconds = 600;

    let mut lobby_cfg = minimal_lobby_config();
    lobby_cfg.world_name = "bw_lobby".to_string();
    lobby_cfg.world_dir = String::new();

    let server = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(LobbyPlugin::with_config(lobby_cfg)))
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg, &data_path)))
        .build()?
        .start()?;

    let addr = server.local_addr();
    let handle = server.server_handle();
    let api = auth_api_from(&server);

    // Load a real second world `"bw_lobby"` so joining players spawn in `"world"` and undergo a
    // real `LobbyPlugin::PlayerJoinEvent` `transfer_player_world("world" -> "bw_lobby")` BEFORE
    // `AuthPlugin::PlayerJoinEvent(Highest)`.
    handle.load_world("bw_lobby", &bw_lobby_dir, "flat")?;
    handle.set_world_spawn_location("bw_lobby", Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));
    assert!(
        handle.world_names().iter().any(|w| w == "bw_lobby"),
        "bw_lobby world must be loaded alongside default world"
    );

    // 1. Connect 1.8.9 `HubHero` -> transferred `world -> bw_lobby`, locked with Blindness,
    //    hidden inventory, and ZERO spurious CloseWindow(0) packets.
    let (mut hero, join_pkts) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "HubHero").await?;
    let hero_uuid = hero.uuid().expect("HubHero uuid");
    assert!(wait_player_online(&handle, hero_uuid, Duration::from_secs(2)).await);
    assert_eq!(
        handle.player_world(hero_uuid).as_deref(),
        Some("bw_lobby"),
        "HubHero must be transferred from 'world' to 'bw_lobby' on join"
    );
    assert!(api.is_locked(hero_uuid));
    assert!(!api.is_authenticated(hero_uuid));
    assert!(has_effect_apply(&join_pkts, EFFECT_BLINDNESS));
    assert!(handle
        .get_player_potion_effect(hero_uuid, EFFECT_BLINDNESS)
        .is_some());
    assert!(
        handle
            .get_player_inventory(hero_uuid)
            .iter()
            .all(Option::is_none),
        "HubHero inventory must be hidden while locked"
    );
    assert!(
        !join_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::CloseWindow { window_id: 0 })),
        "locking a player with no open container must emit 0 spurious CloseWindow(0) packets"
    );

    // Verify locked unregistered player typing `/l wrongpass` hits LoginCommand (NOT LobbyCommand!)
    hero.send_command("l wrongpass").await?;
    let l_unreg_pkts = hero.collect_for(Duration::from_millis(250), true).await?;
    let l_unreg_lines = chat_lines(&l_unreg_pkts);
    assert!(
        l_unreg_lines
            .iter()
            .any(|m| m.contains("尚未注册") || m.contains("not registered")),
        "locked `/l wrongpass` must route to LoginCommand; got: {l_unreg_lines:?}"
    );
    assert!(
        !l_unreg_lines
            .iter()
            .any(|m| m.contains("主大厅") || m.contains("BedWars Lobby")),
        "`/l` must NEVER route to LobbyCommand; got: {l_unreg_lines:?}"
    );

    // 2. Register `/register HubPass99 HubPass99` -> unlocked, TitleAction::Reset received,
    //    ActionBar cleared, Blindness removed, and all 4 Lobby hotbar items restored!
    hero.send_command("register HubPass99 HubPass99").await?;
    let (_, mut reg_pkts) = hero
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    reg_pkts.extend(hero.collect_for(Duration::from_millis(200), true).await?);

    assert!(api.is_authenticated(hero_uuid));
    assert!(!api.is_locked(hero_uuid));
    assert!(
        reg_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::Title(TitleAction::Reset))),
        "unlock must emit TitleAction::Reset to clear the pre-auth title immediately"
    );
    assert!(
        action_bar_lines(&reg_pkts).iter().any(|s| s.is_empty()),
        "unlock must send an empty ActionBar packet to clear the countdown bar"
    );
    assert!(
        has_effect_remove(&reg_pkts, EFFECT_BLINDNESS),
        "unlock must send RemoveEntityEffect(Blindness)"
    );
    assert!(handle
        .get_player_potion_effect(hero_uuid, EFFECT_BLINDNESS)
        .is_none());
    assert_lobby_hotbar_present(&handle, hero_uuid, "after initial /register");

    // 3. Disconnect & reconnect from same IP -> Session Resume across real `world -> bw_lobby`!
    hero.disconnect().await?;
    assert!(wait_player_offline(&handle, hero_uuid, Duration::from_secs(3)).await);

    let (mut hero, resume_pkts) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "HubHero").await?;
    assert!(wait_player_online(&handle, hero_uuid, Duration::from_secs(2)).await);
    assert_eq!(
        handle.player_world(hero_uuid).as_deref(),
        Some("bw_lobby"),
        "session-resumed HubHero must still be transferred to 'bw_lobby'"
    );
    assert!(
        api.is_authenticated(hero_uuid) && !api.is_locked(hero_uuid),
        "HubHero must auto-resume session across world -> bw_lobby join transfer"
    );
    assert!(
        !has_effect_apply(&resume_pkts, EFFECT_BLINDNESS),
        "session-resumed HubHero must not receive Blindness packet"
    );
    assert!(
        handle
            .get_player_potion_effect(hero_uuid, EFFECT_BLINDNESS)
            .is_none(),
        "session-resumed HubHero must have NO Blindness effect on server state"
    );
    assert!(
        !resume_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::CloseWindow { window_id: 0 })),
        "session resume must emit 0 spurious CloseWindow(0) packets"
    );
    assert_lobby_hotbar_present(
        &handle,
        hero_uuid,
        "after same-IP session resume across world -> bw_lobby",
    );

    // 4. Verify unlocked `/lobby` and `/hub` still work while `/l` routes strictly to LoginCommand
    for cmd in ["lobby", "hub"] {
        hero.send_command(cmd).await?;
        let (_, _) = hero
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("主大厅")
                        || message.to_plain_text().contains("BedWars Lobby") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;
    }

    // Log out once so `HubHero` is locked & registered, then verify `/l wrongpass` hits LoginCommand
    hero.send_command("logout").await?;
    let (_, _) = hero
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("退出登录")
                    || message.to_plain_text().contains("logged out") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_locked(hero_uuid));

    hero.send_command("l wrongpass").await?;
    let (wrong_reply, extra_l) = hero
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("密码错误")
                    || message.to_plain_text().contains("Incorrect password") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(wrong_reply.contains("密码错误") || wrong_reply.contains("Incorrect password"));
    assert!(
        !chat_lines(&extra_l)
            .iter()
            .any(|m| m.contains("主大厅") || m.contains("BedWars Lobby")),
        "locked `/l wrongpass` must not invoke LobbyCommand"
    );

    // And `/l HubPass99` unlocks cleanly!
    hero.send_command("l HubPass99").await?;
    let (_, _) = hero
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(hero_uuid));
    assert_lobby_hotbar_present(&handle, hero_uuid, "after /l relogin");

    hero.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 8. OwnerAnnouncerPlugin anti-spoof deferral until PlayerAuthSuccessEvent
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_owner_announcer_anti_spoof_and_auth_success() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("auth.json");
    let announcer_toml = dir.path().join("owner_announcer.toml");
    std::fs::write(
        &announcer_toml,
        concat!(
            "allow_offline_username_match = false\n",
            "\n",
            "[announcements]\n",
            "BossOwner = [\"§6[OWNER] BossOwner arrived!\"]\n",
        ),
    )?;

    let server = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(OwnerAnnouncerPlugin::with_config_path(
            &announcer_toml,
        )))
        .with_plugin(Box::new(AuthPlugin::with_config(
            fast_auth_config(),
            &data_path,
        )))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let api = auth_api_from(&server);

    // Track `PlayerAuthSuccessEvent` firings
    let auth_success_events: Arc<Mutex<Vec<(Uuid, String, bool)>>> =
        Arc::new(Mutex::new(Vec::new()));
    {
        let log = Arc::clone(&auth_success_events);
        server
            .plugin_events()
            .register::<PlayerAuthSuccessEvent, _>(
                "test-owner-announcer-e2e",
                EventPriority::Monitor,
                move |ev| {
                    log.lock()
                        .unwrap()
                        .push((ev.uuid, ev.username.clone(), ev.resumed_session));
                },
            );
    }

    // 1. Connect bystander `Observer` and authenticate them so they receive normal server broadcasts
    let (mut observer, _) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "Observer").await?;
    let observer_uuid = observer.uuid().expect("Observer uuid");
    observer
        .send_command("register ObsPass99 ObsPass99")
        .await?;
    let (_, _) = observer
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(observer_uuid));
    let _ = observer
        .collect_for(Duration::from_millis(120), true)
        .await?;

    // 2. Unauthenticated spoofer joins as `BossOwner` (locked) -> Observer sees 0 owner broadcasts!
    let (spoofer, _) = login_and_collect_join(addr, ProtocolVersion::V1_8_9, "BossOwner").await?;
    let boss_uuid = spoofer.uuid().expect("BossOwner uuid");
    assert!(api.is_locked(boss_uuid));

    let obs_during_spoof = observer
        .collect_for(Duration::from_millis(220), true)
        .await?;
    let spoof_broadcasts: Vec<String> = chat_lines(&obs_during_spoof)
        .into_iter()
        .filter(|m| m.contains("BossOwner arrived!"))
        .collect();
    assert!(
        spoof_broadcasts.is_empty(),
        "unauthenticated spoofer 'BossOwner' must trigger 0 owner broadcasts; got: {spoof_broadcasts:?}"
    );

    // Spoofer disconnects without authenticating -> still 0 broadcasts!
    spoofer.disconnect().await?;
    assert!(wait_player_offline(&handle, boss_uuid, Duration::from_secs(3)).await);
    let obs_after_spoof_quit = observer
        .collect_for(Duration::from_millis(200), true)
        .await?;
    let quit_broadcasts: Vec<String> = chat_lines(&obs_after_spoof_quit)
        .into_iter()
        .filter(|m| m.contains("BossOwner arrived!"))
        .collect();
    assert!(
        quit_broadcasts.is_empty(),
        "disconnecting unauthenticated 'BossOwner' must still trigger 0 owner broadcasts; got: {quit_broadcasts:?}"
    );

    // 3. Real `BossOwner` reconnects, registers -> `PlayerAuthSuccessEvent` fires -> Observer receives broadcast!
    let (mut real_owner, _) =
        login_and_collect_join(addr, ProtocolVersion::V1_8_9, "BossOwner").await?;
    assert!(api.is_locked(boss_uuid));
    let obs_pre_reg = observer
        .collect_for(Duration::from_millis(180), true)
        .await?;
    assert!(
        !chat_lines(&obs_pre_reg)
            .iter()
            .any(|m| m.contains("BossOwner arrived!")),
        "owner broadcast must remain deferred prior to /register"
    );

    real_owner
        .send_command("register BossPass99 BossPass99")
        .await?;
    let (_, _) = real_owner
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(boss_uuid));

    let (owner_banner, _) = observer
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("BossOwner arrived!") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        owner_banner.contains("[OWNER] BossOwner arrived!"),
        "Observer must receive owner banner after authentication; got: {owner_banner}"
    );
    assert!(
        auth_success_events
            .lock()
            .unwrap()
            .iter()
            .any(|(u, name, resumed)| *u == boss_uuid && name == "BossOwner" && !resumed),
        "PlayerAuthSuccessEvent must fire for BossOwner on registration"
    );

    real_owner.disconnect().await?;
    observer.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 9. BungeeCord auto-disable (default), explicit AuthLobby forwarded IP
//    (per-IP cap + IPv4-mapped IPv6 session resume), AND English locale
//    (`--lang en`, zero CJK characters)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_bungeecord_forwarded_ip_and_english_locale() -> anyhow::Result<()> {
    // --- Part A0: Auto-Disable in BungeeCord Mode (default `require_in_bungeecord_mode = false`) ---
    let dir_a0 = tempfile::tempdir()?;
    let data_path_a0 = dir_a0.path().join("auth.json");

    let mut srv_cfg_a0 = base_offline_server_config();
    srv_cfg_a0.bungeecord.enabled = true;
    srv_cfg_a0.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];

    let auth_cfg_a0 = AuthConfig::default();
    assert!(auth_cfg_a0.enabled);
    assert!(!auth_cfg_a0.require_in_bungeecord_mode);

    let server_a0 = ServerBuilder::new(srv_cfg_a0)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg_a0, &data_path_a0)))
        .build()?
        .start()?;
    let addr_a0 = server_a0.local_addr();
    let handle_a0 = server_a0.server_handle();
    let api_a0 = auth_api_from(&server_a0);

    let (mut auto_cli, auto_join_pkts) =
        login_bungeecord_and_collect_join(addr_a0, "BungeeAutoSkip", "10.0.0.99").await?;
    let auto_uuid = auto_cli.uuid().expect("BungeeAutoSkip uuid");
    assert_eq!(
        handle_a0
            .get_player(auto_uuid)
            .expect("BungeeAutoSkip online")
            .remote_addr
            .ip()
            .to_string(),
        "10.0.0.99"
    );
    assert!(!api_a0.is_locked(auto_uuid));
    assert!(api_a0.is_authenticated(auto_uuid));
    assert!(handle_a0
        .get_player_potion_effect(auto_uuid, EFFECT_BLINDNESS)
        .is_none());
    assert!(!has_effect_apply(&auto_join_pkts, EFFECT_BLINDNESS));
    assert!(
        !chat_lines(&auto_join_pkts)
            .iter()
            .any(|m| m.contains("/register") || m.contains("/login")),
        "BungeeCord auto-disabled player must not receive register/login prompts; got: {:?}",
        chat_lines(&auto_join_pkts)
    );

    auto_cli.send_chat("bungee auto-skip chat").await?;
    let (echoed, _) = auto_cli
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("bungee auto-skip chat") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(echoed.contains("BungeeAutoSkip"));

    auto_cli.disconnect().await?;
    server_a0.shutdown();
    server_a0.wait_stopped().await;

    // --- Part A1: Explicit AuthLobby (`require_in_bungeecord_mode = true`) forwarded IP & IPv4-mapped IPv6 canonicalization ---
    let dir_a = tempfile::tempdir()?;
    let data_path_a = dir_a.path().join("auth.json");

    let mut srv_cfg_a = base_offline_server_config();
    srv_cfg_a.bungeecord.enabled = true;
    srv_cfg_a.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];

    let auth_cfg_a = AuthConfig {
        require_in_bungeecord_mode: true,
        pbkdf2_iterations: 10_000,
        max_accounts_per_ip: 1,
        session_enabled: true,
        session_timeout_seconds: 600,
        ..AuthConfig::default()
    }
    .normalized();

    let server_a = ServerBuilder::new(srv_cfg_a)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg_a, &data_path_a)))
        .build()?
        .start()?;
    let addr_a = server_a.local_addr();
    let handle_a = server_a.server_handle();
    let api_a = auth_api_from(&server_a);

    // ProxyUser1 on forwarded IP 10.0.0.1 -> locked on join, then registers (1/1 on 10.0.0.1)
    let (mut pu1, _) = login_bungeecord_and_collect_join(addr_a, "ProxyUser1", "10.0.0.1").await?;
    let pu1_uuid = pu1.uuid().expect("ProxyUser1 uuid");
    assert!(api_a.is_locked(pu1_uuid));
    assert_eq!(
        handle_a
            .get_player(pu1_uuid)
            .expect("ProxyUser1 online")
            .remote_addr
            .ip()
            .to_string(),
        "10.0.0.1"
    );
    pu1.send_command("register ProxyPass11 ProxyPass11").await?;
    let (_, _) = pu1
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api_a.is_authenticated(pu1_uuid));
    assert!(api_a.is_registered("ProxyUser1"));

    // ProxyUser2 on SAME forwarded IP 10.0.0.1 -> rejected by IP cap (1)!
    let (mut pu2, _) = login_bungeecord_and_collect_join(addr_a, "ProxyUser2", "10.0.0.1").await?;
    let pu2_uuid = pu2.uuid().expect("ProxyUser2 uuid");
    pu2.send_command("register ProxyPass22 ProxyPass22").await?;
    let (cap_msg, _) = pu2
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('1')
                    && (message.to_plain_text().contains("IP")
                        || message.to_plain_text().contains("限制")) =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(cap_msg.contains('1'));
    assert!(api_a.is_locked(pu2_uuid));
    assert!(!api_a.is_registered("ProxyUser2"));

    // ProxyUser3 on DISTINCT forwarded IP 10.0.0.2 over the same 127.0.0.1 proxy -> succeeds!
    let (mut pu3, _) = login_bungeecord_and_collect_join(addr_a, "ProxyUser3", "10.0.0.2").await?;
    let pu3_uuid = pu3.uuid().expect("ProxyUser3 uuid");
    pu3.send_command("register ProxyPass33 ProxyPass33").await?;
    let (_, _) = pu3
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api_a.is_authenticated(pu3_uuid));
    assert!(api_a.is_registered("ProxyUser3"));

    // Disconnect ProxyUser1 and reconnect via IPv4-mapped IPv6 `::ffff:10.0.0.1` -> auto-resumes!
    pu1.disconnect().await?;
    assert!(wait_player_offline(&handle_a, pu1_uuid, Duration::from_secs(3)).await);

    let (pu1_re, resume_pkts) =
        login_bungeecord_and_collect_join(addr_a, "ProxyUser1", "::ffff:10.0.0.1").await?;
    assert!(
        api_a.is_authenticated(pu1_uuid) && !api_a.is_locked(pu1_uuid),
        "IPv4-mapped IPv6 ::ffff:10.0.0.1 must canonicalize to 10.0.0.1 and auto-resume session"
    );
    assert!(
        chat_lines(&resume_pkts)
            .iter()
            .any(|m| m.contains("恢复登录会话") || m.contains("Session restored")),
        "ProxyUser1 must receive session-restored notice; got: {:?}",
        chat_lines(&resume_pkts)
    );
    assert!(handle_a
        .get_player_potion_effect(pu1_uuid, EFFECT_BLINDNESS)
        .is_none());

    pu1_re.disconnect().await?;
    pu2.disconnect().await?;
    pu3.disconnect().await?;
    server_a.shutdown();
    server_a.wait_stopped().await;

    // --- Part B: English mode (`--lang en` / `ServerLanguage::En`, zero CJK characters) ---
    let dir_b = tempfile::tempdir()?;
    let data_path_b = dir_b.path().join("auth.json");

    let mut srv_cfg_b = ServerConfig::default_for_language(ServerLanguage::En);
    srv_cfg_b.network.bind_address = "127.0.0.1:0".to_string();
    srv_cfg_b.network.online_mode = false;
    srv_cfg_b.network.compression_threshold = 256;
    srv_cfg_b.world.level_type = "flat".to_string();
    srv_cfg_b.world.view_distance = 2;
    srv_cfg_b.world.lobby_world = None;
    srv_cfg_b.plugins.enabled = true;
    srv_cfg_b.anticheat.enabled = false;

    let auth_cfg_b = AuthConfig {
        pbkdf2_iterations: 10_000,
        auth_timeout_seconds: 10,
        reminder_interval_seconds: 3,
        session_enabled: false,
        ..AuthConfig::default()
    }
    .normalized();

    let server_b = ServerBuilder::new(srv_cfg_b)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg_b, &data_path_b)))
        .build()?
        .start()?;
    let addr_b = server_b.local_addr();
    let handle_b = server_b.server_handle();
    let api_b = auth_api_from(&server_b);
    assert_eq!(handle_b.language(), ServerLanguage::En);

    // Connect `EngTimeout` right away so its 10s auth timeout runs concurrently with `EngPlayer` checks
    let (mut eng_timeout, timeout_join) =
        login_and_collect_join(addr_b, ProtocolVersion::V1_8_9, "EngTimeout").await?;
    assert_packets_no_cjk("en-timeout-join", &timeout_join);

    // Connect `EngPlayer` -> verify join prompt, title, subtitle, actionbar are English with 0 CJK
    let (mut eng, eng_join) =
        login_and_collect_join(addr_b, ProtocolVersion::V1_8_9, "EngPlayer").await?;
    let eng_uuid = eng.uuid().expect("EngPlayer uuid");
    assert_packets_no_cjk("en-join", &eng_join);
    assert!(
        chat_lines(&eng_join)
            .iter()
            .any(|m| m.contains("Please register first") && m.contains("/register")),
        "English join prompt expected; got: {:?}",
        chat_lines(&eng_join)
    );
    assert!(
        title_texts(&eng_join)
            .iter()
            .any(|t| t.contains("Please Register")),
        "English register title expected; got: {:?}",
        title_texts(&eng_join)
    );
    assert!(
        action_bar_lines(&eng_join)
            .iter()
            .any(|a| a.contains("/register") && a.contains("left")),
        "English register actionbar expected; got: {:?}",
        action_bar_lines(&eng_join)
    );

    // Register `EngPlayer`
    eng.send_command("register EngPass99 EngPass99").await?;
    let (_, mut reg_en_pkts) = eng
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    reg_en_pkts.extend(eng.collect_for(Duration::from_millis(120), true).await?);
    assert_packets_no_cjk("en-register", &reg_en_pkts);
    assert!(api_b.is_authenticated(eng_uuid));

    // Verify `/plugins` output in English mode contains `Auth v` and 0 CJK
    eng.send_command("plugins").await?;
    let (plugins_reply, plugins_pkts) = eng
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Loaded plugins") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        plugins_reply.contains("Auth v"),
        "English /plugins must show canonical 'Auth v...'; got: {plugins_reply}"
    );
    assert!(!has_cjk(&plugins_reply), "/plugins contained CJK: {plugins_reply}");
    assert_packets_no_cjk("en-plugins", &plugins_pkts);

    // Verify console `auth info EngPlayer` emits English lines with 0 CJK
    let (capture_handle, captured_lines) = ConsoleCaptureHandle::wrap(Arc::clone(&handle_b));
    let bungee_en = BungeeApi::new(Arc::clone(&capture_handle));
    assert_eq!(
        server_b.plugin_commands().dispatch_with_services(
            CommandSender::Console,
            "auth info EngPlayer",
            capture_handle,
            server_b.permissions(),
            bungee_en,
            server_b.services(),
        ),
        CommandDispatchResult::Executed
    );
    let console_info = captured_lines.lock().unwrap().clone();
    assert!(
        console_info.len() >= 5,
        "console `auth info EngPlayer` must emit at least 5 lines; got: {console_info:?}"
    );
    assert!(
        console_info.iter().any(|l| l.contains("EngPlayer")),
        "console `auth info` must mention EngPlayer; got: {console_info:?}"
    );
    for line in &console_info {
        assert!(!has_cjk(line), "console `auth info` contained CJK: {line}");
    }

    // Reconnect `EngPlayer` -> verify English login prompt/title/actionbar and wrong-password reply
    eng.disconnect().await?;
    assert!(wait_player_offline(&handle_b, eng_uuid, Duration::from_secs(3)).await);

    let (mut eng, eng_rejoin) =
        login_and_collect_join(addr_b, ProtocolVersion::V1_8_9, "EngPlayer").await?;
    assert_packets_no_cjk("en-rejoin-login", &eng_rejoin);
    assert!(title_texts(&eng_rejoin)
        .iter()
        .any(|t| t.contains("Please Log In")));
    assert!(action_bar_lines(&eng_rejoin)
        .iter()
        .any(|a| a.contains("/login") && a.contains("left")));

    eng.send_command("login WrongEngPass").await?;
    let (wrong_en, wrong_pkts) = eng
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("Incorrect password") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(!has_cjk(&wrong_en), "English wrong-password reply contained CJK: {wrong_en}");
    assert_packets_no_cjk("en-wrong-password", &wrong_pkts);

    // Await `EngTimeout` 10-second timeout kick -> English reason with 0 CJK
    let (timeout_kick_en, timeout_pkts) = eng_timeout
        .recv_until(Duration::from_secs(14), true, |pkt| match pkt {
            PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        timeout_kick_en.contains("timed out"),
        "English timeout kick must mention 'timed out'; got: {timeout_kick_en}"
    );
    assert!(
        !has_cjk(&timeout_kick_en),
        "English timeout kick contained CJK: {timeout_kick_en}"
    );
    assert_packets_no_cjk("en-timeout-kick", &timeout_pkts);

    eng.disconnect().await?;
    server_b.shutdown();
    server_b.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 10. Multi-version matrix (1.12.2 / 1.16.5 / 1.19.4 / 1.20.4 / 1.21.4 / 26.4.1),
//     rapid disconnect/reconnect race (`QuittingGuard`), and non-blocking
//     `CryptoWorkerPool` verification
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_multiversion_matrix_rapid_reconnect_and_nonblocking_crypto() -> anyhow::Result<()>
{
    // --- Part A & Part B: Multi-version matrix + 8x rapid disconnect/reconnect race ---
    let dir_ab = tempfile::tempdir()?;
    let data_path_ab = dir_ab.path().join("auth.json");

    let mut auth_cfg_ab = fast_auth_config();
    auth_cfg_ab.max_accounts_per_ip = 20;
    auth_cfg_ab.session_enabled = false;

    let server_ab = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(
            auth_cfg_ab,
            &data_path_ab,
        )))
        .build()?
        .start()?;
    let addr_ab = server_ab.local_addr();
    let handle_ab = server_ab.server_handle();
    let api_ab = auth_api_from(&server_ab);

    // Part A: Real TCP clients across 1.12.2, 1.16.5 (protocol 754), 1.19.4, 1.20.4, 1.21.4, 26.4.1
    const MATRIX: &[(ProtocolVersion, &str)] = &[
        (ProtocolVersion::V1_12_2, "Mv1122"),
        (ProtocolVersion::V1_16_4, "Mv1165"),
        (ProtocolVersion::V1_19_4, "Mv1194"),
        (ProtocolVersion::V1_20_4, "Mv1204"),
        (ProtocolVersion::V1_21_4, "Mv1214"),
        (ProtocolVersion::V26_4_1, "Mv2641"),
    ];
    for &(ver, username) in MATRIX {
        let (mut cli, _) = login_and_collect_join(addr_ab, ver, username).await?;
        let uuid = cli.uuid().expect("matrix client uuid");
        assert!(
            wait_player_online(&handle_ab, uuid, Duration::from_secs(2)).await,
            "{username} ({ver:?}) did not come online"
        );
        assert!(
            api_ab.is_locked(uuid) && !api_ab.is_authenticated(uuid),
            "{username} ({ver:?}) must join locked"
        );
        assert!(
            handle_ab
                .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
                .is_some(),
            "{username} ({ver:?}) must have Blindness while locked"
        );

        cli.send_command("register MatrixPass99 MatrixPass99")
            .await?;
        let (_, _) = cli
            .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("注册成功")
                        || message.to_plain_text().contains("Registration complete") =>
                {
                    Some(())
                }
                _ => None,
            })
            .await?;
        assert!(
            api_ab.is_authenticated(uuid) && !api_ab.is_locked(uuid),
            "{username} ({ver:?}) must unlock cleanly after /register"
        );
        assert!(
            handle_ab
                .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
                .is_none(),
            "{username} ({ver:?}) must clear Blindness on unlock"
        );

        cli.disconnect().await?;
        assert!(wait_player_offline(&handle_ab, uuid, Duration::from_secs(3)).await);
    }

    // Part B: 8 rapid disconnect/reconnect cycles of registered `FlashUser` exercising `QuittingGuard`
    // Pre-register `FlashUser` via console so every cycle tests locked registered join + inventory/Creative protection.
    assert_eq!(
        dispatch_console(&server_ab, "auth register FlashUser FlashPass99"),
        CommandDispatchResult::Executed
    );
    assert!(api_ab.is_registered("FlashUser"));

    const FLASH_SWORD_SLOT: usize = 36;
    const ITEM_DIAMOND_SWORD: i16 = 276;

    // Install a Normal-priority PlayerJoinEvent hook giving `FlashUser` a Diamond Sword + Creative
    // mode BEFORE `AuthPlugin::PlayerJoinEvent(Highest)`, plus a Monitor-priority PlayerQuitEvent
    // hook introducing a brief 10ms quit cleanup window so every rapid reconnect genuinely hits
    // `QuittingGuard` and tests happens-before serialization (`Quit(N) < Join(N+1)`).
    let quit_in_progress = Arc::new(AtomicBool::new(false));
    let join_overlapped_quit = Arc::new(AtomicUsize::new(0));
    {
        let h = Arc::clone(&handle_ab);
        let q_flag = Arc::clone(&quit_in_progress);
        let overlap = Arc::clone(&join_overlapped_quit);
        server_ab.plugin_events().register::<PlayerJoinEvent, _>(
            "test-flash-join",
            EventPriority::Normal,
            move |ev| {
                if ev.username == "FlashUser" {
                    if q_flag.load(Ordering::Acquire) {
                        overlap.fetch_add(1, Ordering::AcqRel);
                    }
                    let _ = h.set_player_slot(
                        ev.uuid,
                        FLASH_SWORD_SLOT,
                        Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)),
                    );
                    let _ = h.set_gamemode(ev.uuid, GameMode::Creative);
                }
            },
        );
    }
    {
        let q_flag = Arc::clone(&quit_in_progress);
        server_ab.plugin_events().register::<PlayerQuitEvent, _>(
            "test-flash-quit",
            EventPriority::Monitor,
            move |ev| {
                if ev.username == "FlashUser" {
                    q_flag.store(true, Ordering::Release);
                    std::thread::sleep(Duration::from_millis(10));
                    q_flag.store(false, Ordering::Release);
                }
            },
        );
    }

    let flash_uuid = offline_uuid("FlashUser");
    let mut current_flash: Option<MockMcClient> = None;

    for cycle in 0..8usize {
        if let Some(prev) = current_flash.take() {
            prev.disconnect().await?;
            // Wait ONLY until `server.players` unregisters the disconnecting session (the exact
            // moment `QuittingGuard` becomes active while `PlayerQuitEvent` is STILL running its
            // 10ms cleanup), then IMMEDIATELY reconnect!
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && handle_ab.get_player(flash_uuid).is_some() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        let outcome =
            MockMcClient::login_direct(addr_ab, "FlashUser", "127.0.0.1", addr_ab.port()).await?;
        let mut cli = match outcome {
            LoginOutcome::Success { client, .. } => *client,
            LoginOutcome::Disconnected(reason) => {
                anyhow::bail!(
                    "rapid reconnect cycle {cycle} disconnected unexpectedly: {}",
                    reason.to_plain_text()
                );
            }
        };
        let (_, _) = cli
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;
        let _ = cli.collect_for(Duration::from_millis(60), true).await?;

        // Assert locked (0 unlocked spoofers), 0 leaked inventory, and Creative downgraded to Adventure
        assert!(
            api_ab.is_locked(flash_uuid) && !api_ab.is_authenticated(flash_uuid),
            "cycle {cycle}: FlashUser must be locked on reconnect (0 unlocked spoofers)"
        );
        assert!(
            handle_ab
                .get_player_inventory(flash_uuid)
                .iter()
                .all(Option::is_none),
            "cycle {cycle}: FlashUser inventory must be completely hidden while locked (0 leaked inventory)"
        );
        assert_eq!(
            handle_ab
                .get_player(flash_uuid)
                .expect("FlashUser online")
                .gamemode,
            GameMode::Adventure,
            "cycle {cycle}: FlashUser Creative mode must be downgraded to Adventure while locked"
        );
        current_flash = Some(cli);
    }

    assert_eq!(
        join_overlapped_quit.load(Ordering::Acquire),
        0,
        "QuittingGuard must serialize every PlayerQuitEvent strictly before the next PlayerJoinEvent"
    );

    // Final clean `/login FlashPass99` unlocks and restores both Diamond Sword & Creative mode!
    let mut final_flash = current_flash.take().expect("final FlashUser client");
    final_flash.send_command("login FlashPass99").await?;
    let (_, _) = final_flash
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api_ab.is_authenticated(flash_uuid) && !api_ab.is_locked(flash_uuid));
    assert_eq!(
        handle_ab
            .get_player_slot(flash_uuid, FLASH_SWORD_SLOT)
            .map(|i| i.item_id),
        Some(ITEM_DIAMOND_SWORD),
        "final /login must restore FlashUser's Diamond Sword intact"
    );
    assert_eq!(
        handle_ab
            .get_player(flash_uuid)
            .expect("FlashUser online")
            .gamemode,
        GameMode::Creative,
        "final /login must restore FlashUser's Creative gamemode intact"
    );

    final_flash.disconnect().await?;
    server_ab.shutdown();
    server_ab.wait_stopped().await;

    // --- Part C: Non-blocking `CryptoWorkerPool` under 60,000-iteration PBKDF2 load ---
    let dir_c = tempfile::tempdir()?;
    let data_path_c = dir_c.path().join("auth.json");

    let auth_cfg_c = AuthConfig {
        pbkdf2_iterations: 60_000,
        max_accounts_per_ip: 10,
        session_enabled: false,
        ..AuthConfig::default()
    }
    .normalized();

    let server_c = ServerBuilder::new(base_offline_server_config())
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg_c, &data_path_c)))
        .build()?
        .start()?;
    let addr_c = server_c.local_addr();
    let api_c = auth_api_from(&server_c);

    // Connect 3rd player `ChatHero` and force-login so they are already authenticated
    let (mut chat_hero, _) =
        login_and_collect_join(addr_c, ProtocolVersion::V1_8_9, "ChatHero").await?;
    let chat_hero_uuid = chat_hero.uuid().expect("ChatHero uuid");
    assert_eq!(
        dispatch_console(&server_c, "auth forcelogin ChatHero"),
        CommandDispatchResult::Executed
    );
    let _ = chat_hero
        .collect_for(Duration::from_millis(120), true)
        .await?;
    assert!(api_c.is_authenticated(chat_hero_uuid));

    // Connect 2 locked clients that will trigger concurrent 60,000-iteration PBKDF2 `/register` jobs
    let (mut worker_a, _) =
        login_and_collect_join(addr_c, ProtocolVersion::V1_8_9, "WorkerA").await?;
    let (mut worker_b, _) =
        login_and_collect_join(addr_c, ProtocolVersion::V1_8_9, "WorkerB").await?;
    let wa_uuid = worker_a.uuid().expect("WorkerA uuid");
    let wb_uuid = worker_b.uuid().expect("WorkerB uuid");

    let reg_started = Instant::now();
    worker_a
        .send_command("register HeavyPass11 HeavyPass11")
        .await?;
    worker_b
        .send_command("register HeavyPass22 HeavyPass22")
        .await?;

    // Brief yield so both PBKDF2 jobs are actively executing on the OS crypto worker pool
    tokio::time::sleep(Duration::from_millis(30)).await;

    // While PBKDF2 hashes are in flight, `ChatHero` chats and must receive the broadcast in < 200ms!
    let chat_started = Instant::now();
    chat_hero.send_chat("nonblocking_crypto_ping").await?;
    let (chat_echo, _) = chat_hero
        .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("nonblocking_crypto_ping") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    let chat_latency = chat_started.elapsed();
    assert!(chat_echo.contains("ChatHero"));
    assert!(
        chat_latency < Duration::from_millis(200),
        "chat broadcast during concurrent 60,000-iter PBKDF2 must stay < 200ms; got {chat_latency:?}"
    );

    // Wait for both concurrent registrations to complete cleanly
    let (res_a, res_b) = tokio::join!(
        worker_a.recv_until(Duration::from_secs(15), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        }),
        worker_b.recv_until(Duration::from_secs(15), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
    );
    res_a?;
    res_b?;
    let total_reg_elapsed = reg_started.elapsed();
    eprintln!(
        "[auth_e2e nonblocking_crypto] chat_latency={chat_latency:?}, concurrent_60k_pbkdf2_elapsed={total_reg_elapsed:?}"
    );

    assert!(api_c.is_authenticated(wa_uuid) && !api_c.is_locked(wa_uuid));
    assert!(api_c.is_authenticated(wb_uuid) && !api_c.is_locked(wb_uuid));
    assert!(api_c.is_registered("WorkerA") && api_c.is_registered("WorkerB"));

    worker_a.disconnect().await?;
    worker_b.disconnect().await?;
    chat_hero.disconnect().await?;
    server_c.shutdown();
    server_c.wait_stopped().await;
    Ok(())
}

// ============================================================================
// 11. IP-scoped `(IP + account)` brute-force lockout over BungeeCord forwarded
//     IPs: attacker on 10.0.0.10 / ::ffff:10.0.0.10 cannot lock out owner on
//     10.0.0.20, and owner login does not clear attacker's lockout
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auth_e2e_ip_scoped_lockout_isolates_attacker_from_owner() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let data_path = dir.path().join("auth.json");

    let mut srv_cfg = base_offline_server_config();
    srv_cfg.bungeecord.enabled = true;
    srv_cfg.bungeecord.trusted_proxies = vec!["127.0.0.1/32".to_string()];

    let auth_cfg = AuthConfig {
        require_in_bungeecord_mode: true,
        pbkdf2_iterations: 10_000,
        max_failed_attempts: 3,
        lockout_seconds: 120,
        session_enabled: false,
        ..AuthConfig::default()
    }
    .normalized();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(AuthPlugin::with_config(auth_cfg, &data_path)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let api = auth_api_from(&server);

    // 1. Register `TargetUser` from legitimate owner IP `10.0.0.20`, then disconnect (`session_enabled = false`).
    let (mut owner_reg, _) =
        login_bungeecord_and_collect_join(addr, "TargetUser", "10.0.0.20").await?;
    let target_uuid = owner_reg.uuid().expect("TargetUser uuid");
    assert!(api.is_locked(target_uuid));
    owner_reg
        .send_command("register OwnerPass99 OwnerPass99")
        .await?;
    let (_, _) = owner_reg
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("注册成功")
                    || message.to_plain_text().contains("Registration complete") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(target_uuid));

    owner_reg.disconnect().await?;
    assert!(wait_player_offline(&handle, target_uuid, Duration::from_secs(3)).await);

    // 2. Attacker on `10.0.0.10` joins as `TargetUser` and submits 3 wrong passwords -> kicked on 3rd failure!
    let (mut attacker, _) =
        login_bungeecord_and_collect_join(addr, "TargetUser", "10.0.0.10").await?;
    assert!(api.is_locked(target_uuid));

    attacker.send_command("login WrongAttacker1").await?;
    let (_, _) = attacker
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('2')
                    && (message.to_plain_text().contains("密码错误")
                        || message.to_plain_text().contains("Incorrect password")) =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    attacker.send_command("login WrongAttacker2").await?;
    let (_, _) = attacker
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains('1')
                    && (message.to_plain_text().contains("密码错误")
                        || message.to_plain_text().contains("Incorrect password")) =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    attacker.send_command("login WrongAttacker3").await?;
    let (kick_reason, _) = attacker
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        kick_reason.contains("锁定")
            || kick_reason.contains("Too many failed")
            || kick_reason.contains("错误次数过多"),
        "attacker 3rd failure must kick with lockout reason; got: {kick_reason}"
    );
    assert!(wait_player_offline(&handle, target_uuid, Duration::from_secs(3)).await);

    // 3. Immediate reconnect from `10.0.0.10` AND canonical `::ffff:10.0.0.10` rejected in Login phase!
    for attacker_ip in ["10.0.0.10", "::ffff:10.0.0.10"] {
        match MockMcClient::login_bungeecord_fields(
            addr,
            "TargetUser",
            "play.example.com",
            attacker_ip,
            offline_uuid("TargetUser"),
            Vec::new(),
            false,
        )
        .await?
        {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("锁定")
                        || text.contains("Too many failed")
                        || text.contains("错误次数过多"),
                    "attacker reconnect from {attacker_ip} must be rejected with lockout reason; got: {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                anyhow::bail!(
                    "locked-out attacker from {attacker_ip} must be rejected during Login phase"
                );
            }
        }
    }

    // 4. Legitimate owner on `10.0.0.20` connects as `TargetUser` -> NOT rejected, logs in cleanly!
    let (mut owner, _) =
        login_bungeecord_and_collect_join(addr, "TargetUser", "10.0.0.20").await?;
    assert!(api.is_locked(target_uuid));
    owner.send_command("login OwnerPass99").await?;
    let (_, _) = owner
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("登录成功")
                    || message.to_plain_text().contains("Logged in successfully") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(api.is_authenticated(target_uuid));
    assert!(!api.is_locked(target_uuid));

    // 5. Immediately after owner's login (both while online and after owner disconnects),
    //    attacker on `10.0.0.10` / `::ffff:10.0.0.10` is STILL rejected with the lockout reason!
    for attacker_ip in ["10.0.0.10", "::ffff:10.0.0.10"] {
        match MockMcClient::login_bungeecord_fields(
            addr,
            "TargetUser",
            "play.example.com",
            attacker_ip,
            offline_uuid("TargetUser"),
            Vec::new(),
            false,
        )
        .await?
        {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains("锁定")
                        || text.contains("Too many failed")
                        || text.contains("错误次数过多"),
                    "attacker from {attacker_ip} must remain locked out after owner login; got: {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                anyhow::bail!(
                    "attacker from {attacker_ip} must remain rejected in Login phase after owner login"
                );
            }
        }
    }

    owner.disconnect().await?;
    assert!(wait_player_offline(&handle, target_uuid, Duration::from_secs(3)).await);

    // Even once TargetUser is offline again, attacker IP `10.0.0.10` is STILL locked out!
    match MockMcClient::login_bungeecord_fields(
        addr,
        "TargetUser",
        "play.example.com",
        "10.0.0.10",
        offline_uuid("TargetUser"),
        Vec::new(),
        false,
    )
    .await?
    {
        LoginOutcome::Disconnected(reason) => {
            let text = reason.to_plain_text();
            assert!(
                text.contains("锁定")
                    || text.contains("Too many failed")
                    || text.contains("错误次数过多"),
                "attacker from 10.0.0.10 must remain locked out even after owner disconnects; got: {text}"
            );
        }
        LoginOutcome::Success { .. } => {
            anyhow::bail!("attacker from 10.0.0.10 must remain rejected after owner disconnects");
        }
    }

    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
