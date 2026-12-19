//! Live-TCP End-to-End integration tests for the core `a05777mc-anticheat` engine
//! embedded in `a05777mc-server` (Fly, Speed, NoFall, Reach, BadPackets, BedFucker,
//! legit zero false positives, setbacks, max_vl kicks, and `/ac` admin commands).

use a05777mc_anticheat::CheckType;
use a05777mc_integration_tests::{LoginOutcome, MockMcClient};
use a05777mc_plugin::{AnticheatPunishEvent, AnticheatViolationEvent, EventPriority};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{PlayClientbound, UseEntityAction};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, AnticheatCheckConfig, AnticheatConfig, BlockPos, BlockState, Location,
    ServerConfig, ServerLanguage,
};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

fn start_anticheat_server(anticheat: AnticheatConfig) -> anyhow::Result<RunningServer> {
    let mut cfg = ServerConfig {
        anticheat,
        ..Default::default()
    };
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 2;
    cfg.plugins.enabled = false;

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    server
        .world()
        .set_spawn_location(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));
    Ok(server)
}

async fn login_ready(
    addr: std::net::SocketAddr,
    ver: ProtocolVersion,
    name: &str,
) -> anyhow::Result<(MockMcClient, Vec<PlayClientbound>)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, initial) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await?;
    Ok((client, initial))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_fly_speed_nofall_reach_badpackets_and_kick_e2e() -> anyhow::Result<()> {
    let mut ac_cfg = AnticheatConfig::default();
    ac_cfg.checks.insert(
        "fly".to_string(),
        AnticheatCheckConfig::new(true, 40.0, 2.0, "setback"),
    );
    ac_cfg.checks.insert(
        "speed".to_string(),
        AnticheatCheckConfig::new(true, 40.0, 1.0, "setback"),
    );
    ac_cfg.checks.insert(
        "nofall".to_string(),
        AnticheatCheckConfig::new(true, 40.0, 1.0, "setback"),
    );
    ac_cfg.checks.insert(
        "reach".to_string(),
        AnticheatCheckConfig::new(true, 40.0, 1.0, "cancel"),
    );
    ac_cfg.checks.insert(
        "badpackets".to_string(),
        AnticheatCheckConfig::new(true, 3.0, 1.0, "kick"),
    );

    let server = start_anticheat_server(ac_cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let violations_log: Arc<Mutex<Vec<(Uuid, String, f64)>>> = Arc::new(Mutex::new(Vec::new()));
    let punish_log: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let vlog = Arc::clone(&violations_log);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "test-ac",
                EventPriority::Monitor,
                move |ev| {
                    vlog.lock()
                        .unwrap()
                        .push((ev.uuid, ev.check_name.clone(), ev.vl));
                },
            );
    }
    {
        let plog = Arc::clone(&punish_log);
        server
            .plugin_events()
            .register::<AnticheatPunishEvent, _>(
                "test-ac",
                EventPriority::Monitor,
                move |ev| {
                    plog.lock()
                        .unwrap()
                        .push((ev.uuid, ev.check_name.clone(), ev.action.clone()));
                },
            );
    }

    // Grant staff alerts + bypass BEFORE StaffMod joins so sync_player_anticheat_perms enables alerts
    let staff_uuid = offline_uuid("StaffMod");
    server
        .permission_manager()
        .grant_permission(staff_uuid, "a05777mc.anticheat.alerts");
    server
        .permission_manager()
        .grant_permission(staff_uuid, "a05777mc.anticheat.bypass");

    let victim_uuid = offline_uuid("VictimPlayer");
    server
        .permission_manager()
        .grant_permission(victim_uuid, "a05777mc.anticheat.bypass");

    let (mut staff, _) = login_ready(addr, ProtocolVersion::V1_8_9, "StaffMod").await?;
    let (mut legit, _) = login_ready(addr, ProtocolVersion::V1_8_9, "LegitWalker").await?;
    let (mut victim, _) = login_ready(addr, ProtocolVersion::V1_21_4, "VictimPlayer").await?;
    let (mut cheater, _) = login_ready(addr, ProtocolVersion::V1_8_9, "Cheater").await?;

    let legit_uuid = legit.uuid().expect("legit uuid");
    let cheater_uuid = cheater.uuid().expect("cheater uuid");
    for _ in 0..25 {
        if handle.get_player(cheater_uuid).is_some() && handle.get_player(victim_uuid).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Wait for initial 5-tick join exemption window (250ms) to expire
    tokio::time::sleep(Duration::from_millis(350)).await;

    let victim_entity_id = handle
        .get_player(victim_uuid)
        .expect("victim snapshot")
        .entity_id;

    // 1. Legit player walks normally -> zero false positives
    for step in 1..=8 {
        legit
            .send_position(0.5 + (step as f64) * 0.21, 4.0, 0.5, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    let _ = legit.collect_for(Duration::from_millis(100), true).await?;
    assert!(
        !violations_log
            .lock()
            .unwrap()
            .iter()
            .any(|(u, _, _)| *u == legit_uuid),
        "legit player triggered false-positive anticheat violation: {:?}",
        violations_log.lock().unwrap()
    );

    // 2. Speed check + setback + staff alert
    cheater.send_position(6.5, 4.0, 0.5, true).await?;
    let (setback_pos, _) = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, y, .. } if *x < 2.0 => Some((*x, *y)),
            _ => None,
        })
        .await?;
    assert!(setback_pos.0 < 2.0);
    assert!(violations_log
        .lock()
        .unwrap()
        .iter()
        .any(|(u, c, _)| *u == cheater_uuid && c == CheckType::Speed.display_name_zh()));

    // Verify StaffMod received `[反作弊]` Speed alert over live TCP
    let (alert_text, _) = staff
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("[反作弊]")
                    && message.to_plain_text().contains(CheckType::Speed.display_name_zh()) =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(alert_text.contains("Cheater"));

    // 3. Fly check + setback (wait out 10-tick post-setback teleport grace first,
    // then perform a valid 0.42 jump followed by upward air hover without tripping Step > 0.625)
    let _ = cheater.collect_for(Duration::from_millis(600), true).await?;
    for y in [4.42, 4.52, 4.62, 4.72, 4.82, 4.92] {
        cheater.send_position(0.5, y, 0.5, false).await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    let (_, _) = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if *y < 6.5 => Some(()),
            _ => None,
        })
        .await?;
    assert!(
        violations_log
            .lock()
            .unwrap()
            .iter()
            .any(|(u, c, _)| *u == cheater_uuid && c == CheckType::Fly.display_name_zh()),
        "Fly violation did not trigger: {:?}",
        violations_log.lock().unwrap()
    );

    // 4. NoFall check (teleport high, confirm teleport like a real 1.8.9 client, follow gravity, spoof on_ground=true midair)
    handle.teleport_player(cheater_uuid, Location::new(0.5, 14.0, 0.5, 0.0, 0.0, false))?;
    let (_, _) = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 14.0).abs() < 0.2 => Some(()),
            _ => None,
        })
        .await?;
    cheater
        .send_position_and_look(0.5, 14.0, 0.5, 0.0, 0.0, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let mut cy = 14.0;
    for dy in [-0.08, -0.15, -0.23, -0.30] {
        cy += dy;
        cheater.send_position(0.5, cy, 0.5, false).await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    for dy in [-0.35, -0.40] {
        cy += dy;
        cheater.send_position(0.5, cy, 0.5, true).await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
    }
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        violations_log
            .lock()
            .unwrap()
            .iter()
            .any(|(u, c, _)| *u == cheater_uuid && c == CheckType::NoFall.display_name_zh()),
        "NoFall violation did not trigger: {:?}",
        violations_log.lock().unwrap()
    );

    // 5. Reach check + damage cancellation
    handle.teleport_player(cheater_uuid, Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true))?;
    let (_, _) = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 4.0).abs() < 0.5 => Some(()),
            _ => None,
        })
        .await?;
    cheater
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    handle.teleport_player(victim_uuid, Location::new(10.5, 4.0, 0.5, 0.0, 0.0, true))?;
    let (_, _) = victim
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, .. } if (*x - 10.5).abs() < 0.5 => {
                Some(())
            }
            _ => None,
        })
        .await?;
    victim
        .send_position_and_look(10.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let _ = victim.collect_for(Duration::from_millis(80), true).await?;
    cheater
        .send_use_entity(victim_entity_id, UseEntityAction::Attack)
        .await?;
    let victim_pkts = victim.collect_for(Duration::from_millis(150), true).await?;
    assert!(
        !victim_pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)),
        "Reach attack was NOT cancelled on Victim!"
    );
    assert!(
        violations_log
            .lock()
            .unwrap()
            .iter()
            .any(|(u, c, _)| *u == cheater_uuid && c == CheckType::Reach.display_name_zh()),
        "Reach violation did not trigger: {:?}",
        violations_log.lock().unwrap()
    );

    // 6. BadPackets (impossible pitch = 120.0) -> max_vl = 3.0 kick escalation
    for _ in 0..4 {
        let _ = cheater.send_look(0.0, 120.0, true).await;
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let (kick_reason, _) = cheater
        .recv_until(Duration::from_secs(3), false, |pkt| match pkt {
            PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
            _ => None,
        })
        .await?;
    assert!(
        kick_reason.contains("疑似作弊")
            && !kick_reason.contains("BadPackets")
            && !kick_reason.contains("异常发包")
            && !kick_reason.contains("VL")
            && !kick_reason.contains("[反作弊]"),
        "kick reason must be generic without leaking check name or VL: {kick_reason}"
    );
    assert!(
        punish_log
            .lock()
            .unwrap()
            .iter()
            .any(|(u, c, act)| *u == cheater_uuid
                && c == CheckType::BadPackets.display_name_zh()
                && act == "kick"),
        "missing AnticheatPunishEvent: {:?}",
        punish_log.lock().unwrap()
    );

    staff.disconnect().await?;
    legit.disconnect().await?;
    victim.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_bedfucker_encased_bed_and_admin_commands_e2e() -> anyhow::Result<()> {
    let mut ac_cfg = AnticheatConfig::default();
    ac_cfg.checks.insert(
        "bedfucker".to_string(),
        AnticheatCheckConfig::new(true, 10.0, 1.0, "cancel"),
    );
    let server = start_anticheat_server(ac_cfg)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    // Encase a Bed (ID 26) completely inside a 3x3x3 Stone (ID 1) shell at (8, 5, 8)
    let bed_pos = BlockPos::new(8, 5, 8);
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                world.set_block(
                    BlockPos::new(8 + dx, 5 + dy, 8 + dz),
                    BlockState::new(1, 0),
                );
            }
        }
    }
    world.set_block(bed_pos, BlockState::new(26, 0));

    let violations_log: Arc<Mutex<Vec<(Uuid, String)>>> = Arc::new(Mutex::new(Vec::new()));
    {
        let vlog = Arc::clone(&violations_log);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "test-ac-bed",
                EventPriority::Monitor,
                move |ev| {
                    vlog.lock().unwrap().push((ev.uuid, ev.check_name.clone()));
                },
            );
    }

    let admin_uuid = offline_uuid("StaffAdmin");
    server.permission_manager().add_op(admin_uuid);
    server
        .permission_manager()
        .grant_permission(admin_uuid, "a05777mc.anticheat.admin");
    server
        .permission_manager()
        .grant_permission(admin_uuid, "a05777mc.anticheat.alerts");
    server
        .permission_manager()
        .grant_permission(admin_uuid, "a05777mc.anticheat.bypass");

    let (mut admin, _) = login_ready(addr, ProtocolVersion::V1_8_9, "StaffAdmin").await?;
    let (mut hacker, _) = login_ready(addr, ProtocolVersion::V1_21_4, "BedHacker").await?;
    let hacker_uuid = hacker.uuid().expect("hacker uuid");

    for _ in 0..25 {
        if handle.get_player(hacker_uuid).is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Wait for initial 5-tick join exemption window (250ms) to expire
    tokio::time::sleep(Duration::from_millis(350)).await;

    // 1. `/ac status` admin command (Chinese)
    admin.send_command("ac status").await?;
    let (status_msg, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("反作弊状态")
                    && message.to_plain_text().contains("14/14") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(status_msg.contains("反作弊状态"));

    // 2. BedHacker outside encasement sends PlayerDigging on encased bed -> BedFucker flags & cancels!
    hacker.send_digging(0, bed_pos, 1).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    hacker.send_digging(2, bed_pos, 1).await?;

    // Hacker receives revert BlockChange keeping Bed intact
    let (reverted_state, _) = hacker
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == bed_pos => Some(*block_state),
            _ => None,
        })
        .await?;
    assert_eq!(reverted_state.block_id(), 26);
    assert_eq!(world.get_block(bed_pos).block_id(), 26);
    assert!(violations_log
        .lock()
        .unwrap()
        .iter()
        .any(|(u, c)| *u == hacker_uuid && c == CheckType::BedFucker.display_name_zh()));
    assert!(
        server
            .anticheat()
            .get_violations(hacker_uuid)
            .get(&CheckType::BedFucker)
            .copied()
            .unwrap_or(0.0)
            > 0.0
    );

    // 3. `/ac violations BedHacker`
    admin.send_command("ac violations BedHacker").await?;
    let (v_msg, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("BedFucker")
                    || message.to_plain_text().contains("BedHacker") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(v_msg.contains("BedFucker") || v_msg.contains("BedHacker"));

    // 4. `/ac exempt` strict flag validation (AC-20): invalid `'200'` rejected; `'on'` exempts physics/dig checks
    admin.send_command("ac exempt BedHacker 200").await?;
    let (_, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("无效的豁免状态") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    admin.send_command("ac exempt BedHacker on").await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let count_before = violations_log.lock().unwrap().len();
    hacker.send_position(12.5, 4.0, 0.5, true).await?;
    hacker.send_digging(0, bed_pos, 1).await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        violations_log.lock().unwrap().len(),
        count_before,
        "exempted player should not trigger physics/dig violations"
    );

    // 5. `/ac reset BedHacker` -> clears violations
    admin.send_command("ac reset BedHacker").await?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(server.anticheat().get_violations(hacker_uuid).is_empty());

    // 6. `/ac alerts` toggle (Chinese)
    admin.send_command("ac alerts").await?;
    let (_, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("反作弊实时告警") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    admin.disconnect().await?;
    hacker.disconnect().await?;
    server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_auto_ban_reason_is_generic_zh_and_en_e2e() -> anyhow::Result<()> {
    let has_cjk = |s: &str| s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));

    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        let mut ac_cfg = AnticheatConfig::default();
        ac_cfg.checks.insert(
            "badpackets".to_string(),
            AnticheatCheckConfig::new(true, 3.0, 1.0, "ban"),
        );

        let mut cfg = ServerConfig::default_for_language(lang);
        cfg.anticheat = ac_cfg;
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.world.level_type = "flat".to_string();
        cfg.world.view_distance = 2;
        cfg.plugins.enabled = false;

        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()?
            .start()?;
        server
            .world()
            .set_spawn_location(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));

        let addr = server.local_addr();
        let punish_log: Arc<Mutex<Vec<(Uuid, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        {
            let pl = Arc::clone(&punish_log);
            server
                .plugin_events()
                .register::<AnticheatPunishEvent, _>("ac_ban_test", EventPriority::Monitor, move |ev| {
                    pl.lock()
                        .unwrap()
                        .push((ev.uuid, ev.check_name.clone(), ev.action.clone()));
                });
        }

        let player_name = if lang.is_en() { "EnBannedBot" } else { "ZhBannedBot" };
        let (mut cheater, _) = login_ready(addr, ProtocolVersion::V1_8_9, player_name).await?;
        let cheater_uuid = cheater.uuid().expect("cheater uuid");
        tokio::time::sleep(Duration::from_millis(350)).await;

        for _ in 0..4 {
            let _ = cheater.send_look(0.0, 120.0, true).await;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        let (ban_disconnect, _) = cheater
            .recv_until(Duration::from_secs(3), false, |pkt| match pkt {
                PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
                _ => None,
            })
            .await?;

        let expected_reason = if lang.is_en() {
            "Suspected cheating"
        } else {
            "疑似作弊"
        };
        assert!(
            ban_disconnect.contains(expected_reason)
                && !ban_disconnect.contains("BadPackets")
                && !ban_disconnect.contains("异常发包")
                && !ban_disconnect.contains("VL")
                && (!lang.is_en() || !has_cjk(&ban_disconnect)),
            "online ban disconnect leaked specific check/VL ({lang:?}): {ban_disconnect}"
        );

        // Persisted ban record must store strictly generic reason while internal event stays detailed.
        let bans = server.list_bans();
        let entry = bans
            .iter()
            .find(|b| b.uuid == Some(cheater_uuid))
            .expect("auto-banned cheater must exist in server.list_bans()");
        assert_eq!(entry.reason, expected_reason);
        assert_eq!(entry.source, "AntiCheat");
        assert!(
            punish_log.lock().unwrap().iter().any(|(u, c, act)| {
                *u == cheater_uuid
                    && c == CheckType::BadPackets.localized_name(lang)
                    && act == "ban"
            }),
            "AnticheatPunishEvent must still carry detailed check name for staff/audit"
        );

        // Reconnecting while banned must also receive strictly generic ban reason.
        match MockMcClient::login_direct(addr, player_name, "127.0.0.1", addr.port()).await? {
            LoginOutcome::Disconnected(reason) => {
                let text = reason.to_plain_text();
                assert!(
                    text.contains(expected_reason)
                        && !text.contains("BadPackets")
                        && !text.contains("异常发包")
                        && !text.contains("VL")
                        && (!lang.is_en() || !has_cjk(&text)),
                    "reconnect ban screen leaked specific check/VL ({lang:?}): {text}"
                );
            }
            LoginOutcome::Success { .. } => {
                anyhow::bail!("auto-banned player {player_name} must not be allowed to reconnect");
            }
        }

        server.shutdown();
    }

    Ok(())
}
