//! Adversarial real-TCP End-to-End integration test suite for Anticheat v2
//! (1:1 3D movement prediction engine, Grim-style negative-ID transaction sync,
//! 3D multi-box collision/occlusion, aim/entropy combat analysis, exact vanilla
//! FastBreak/BedFucker, and exact 50ms Timer/protocol enforcement).
//!
//! All tests run against a REAL live-TCP `a05777MC` server with
//! `AnticheatConfig::default()` (ZERO loosened thresholds, ZERO bypass permissions)
//! across Minecraft `1.8.9 (47)`, `1.20.4 (765)`, `1.21.4 (769)`, and `26.4.1 (779)`.

use anyhow::{bail, Context};
use a05777mc_anticheat::CheckType;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{AnticheatViolationEvent, EventPriority, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{EntityActionKind, PlayClientbound, UseEntityAction};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, EntityId, ItemStack, Location, ServerConfig,
};
use a05777mc_world::block;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// Exact vanilla `(double) 0.98F` vertical air drag multiplier.
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
/// Exact vanilla flat-ground stone slipperiness (`0.6F * 0.91F`).
const MC_STONE_SLIP: f64 = 0.6 * 0.91;
/// Exact vanilla ground sprint friction (`0.13 * (0.16277136 / 0.546^3)`).
const MC_GROUND_SPRINT_FRICTION: f64 =
    0.13 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
/// Exact vanilla ground walk friction (`0.10 * (0.16277136 / 0.546^3)`).
const MC_GROUND_WALK_FRICTION: f64 =
    0.10 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
/// Exact vanilla sprinting air acceleration (`0.02F + 0.02F * 0.3F`).
const MC_AIR_SPRINT_FRICTION: f64 = 0.026;
/// Vanilla input multiplier (`0.98F`).
const MC_INPUT_SCALE: f64 = 0.98;
/// Vanilla `PlayerDigging` statuses.
const DIG_START: u8 = 0;
const DIG_FINISH: u8 = 2;

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;

fn start_default_ac_server(pvp: bool) -> anyhow::Result<(RunningServer, ViolationLog)> {
    let mut cfg = ServerConfig {
        anticheat: AnticheatConfig::default(),
        ..Default::default()
    };
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 5;
    cfg.world.pvp = pvp;
    cfg.plugins.enabled = false;

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()?
        .start()?;
    server
        .world()
        .set_spawn_location(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));

    let v_log: ViolationLog = Arc::new(Mutex::new(Vec::new()));
    {
        let log = Arc::clone(&v_log);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "ac-v2-prediction-e2e",
                EventPriority::Monitor,
                move |ev| {
                    log.lock().unwrap().push(ViolationRecord {
                        uuid: ev.uuid,
                        check_name: ev.check_name.clone(),
                        vl: ev.vl,
                        detail: ev.detail.clone(),
                    });
                },
            );
    }

    Ok((server, v_log))
}

/// Logs in a real-TCP client, explicitly confirms receipt of the initial negative
/// `TransactionPing` (`ConfirmTransaction` on `1.8.9`, `CommonPing` on `1.17+`), verifies
/// `has_active_transactions(uuid)`, confirms spawn coordinates, and waits out the 5-tick
/// join exemption via clean 52ms ticks (avoiding any `>= 150ms` Timer pause-credit gap).
async fn login_active_with_tx(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
    server: &RunningServer,
    handle: &Arc<dyn ServerHandle>,
) -> anyhow::Result<(MockMcClient, Uuid, EntityId, i32)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, pre_seen) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await
        .with_context(|| format!("login_active_with_tx({name}, {ver}) waiting for join finish"))?;

    let pre_tx_id = pre_seen.iter().find_map(|pkt| match pkt {
        PlayClientbound::TransactionPing { id } => Some(*id),
        _ => None,
    });
    let initial_tx_id = if let Some(id) = pre_tx_id {
        id
    } else {
        let (id, _) = client
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::TransactionPing { id } => Some(*id),
                _ => None,
            })
            .await
            .with_context(|| {
                format!("login_active_with_tx({name}, {ver}) waiting for initial TransactionPing")
            })?;
        id
    };
    assert!(
        initial_tx_id < 0,
        "[{name} {ver}] initial TransactionPing ID must be strictly negative, got {initial_tx_id}"
    );

    let uuid = client.uuid().expect("logged-in player UUID");
    let mut eid = None;
    for _ in 0..50 {
        if let Some(snap) = handle.get_player(uuid) {
            eid = Some(snap.entity_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let eid = eid.with_context(|| format!("player snapshot missing for {name}"))?;

    // Wait for server to process our auto-replied TransactionPong and mark transactions active.
    let ac = server.anticheat();
    let mut tx_active = false;
    for _ in 0..100 {
        if ac.has_active_transactions(uuid) {
            tx_active = true;
            break;
        }
        let _ = client.collect_for(Duration::from_millis(10), true).await?;
    }
    assert!(
        tx_active,
        "[{name} {ver}] expected anticheat transactions to activate after TransactionPong({initial_tx_id})"
    );

    // Confirm initial spawn position and tick cleanly through the 5-tick join exemption (7 * 52ms = 364ms).
    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    for _ in 0..7 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        client.send_player_on_ground(true).await?;
    }
    tokio::time::sleep(Duration::from_millis(52)).await;
    let _ = client.collect_for(Duration::from_millis(20), true).await?;

    Ok((client, uuid, eid, initial_tx_id))
}

/// Teleports a player to a ground location, confirms the teleport, waits out post-confirm
/// grace, drains any pending packets, and establishes one active non-exempt baseline tick.
async fn teleport_ground_active(
    client: &mut MockMcClient,
    handle: &Arc<dyn ServerHandle>,
    uuid: Uuid,
    loc: Location,
) -> anyhow::Result<()> {
    handle.teleport_player(uuid, loc)?;
    let (_, _) = client
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - loc.x).abs() < 0.25
                    && (*y - loc.y).abs() < 0.25
                    && (*z - loc.z).abs() < 0.25 =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .with_context(|| format!("teleport_ground_active({uuid}) to {loc:?}"))?;

    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let _ = client.collect_for(Duration::from_millis(15), true).await?;
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    Ok(())
}

/// Teleports a player to a mid-air / medium location, confirms the teleport, and waits out
/// post-confirm grace without sending an illegal zero-dy hover packet.
async fn teleport_air_active(
    client: &mut MockMcClient,
    handle: &Arc<dyn ServerHandle>,
    uuid: Uuid,
    loc: Location,
) -> anyhow::Result<()> {
    handle.teleport_player(uuid, loc)?;
    let (_, _) = client
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - loc.x).abs() < 0.25
                    && (*y - loc.y).abs() < 0.25
                    && (*z - loc.z).abs() < 0.25 =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .with_context(|| format!("teleport_air_active({uuid}) to {loc:?}"))?;

    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let _ = client.collect_for(Duration::from_millis(15), true).await?;
    Ok(())
}

fn violations_for(log: &ViolationLog, uuid: Uuid) -> Vec<ViolationRecord> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|r| r.uuid == uuid)
        .cloned()
        .collect()
}

fn has_check(log: &ViolationLog, uuid: Uuid, check: CheckType) -> bool {
    let zh = check.display_name_zh();
    log.lock()
        .unwrap()
        .iter()
        .any(|r| r.uuid == uuid && r.check_name == zh && r.vl > 0.0)
}

async fn wait_for_any_check(
    log: &ViolationLog,
    uuid: Uuid,
    checks: &[CheckType],
    wait: Duration,
) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if checks.iter().any(|&c| has_check(log, uuid, c)) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn reset_player_ac_state(server: &RunningServer, log: &ViolationLog, uuid: Uuid) {
    server.anticheat().reset_violations(uuid);
    log.lock().unwrap().retain(|r| r.uuid != uuid);
}

fn assert_zero_violations(log: &ViolationLog, uuid: Uuid, label: &str) {
    let recs = violations_for(log, uuid);
    assert!(
        recs.is_empty(),
        "[{label}] expected ZERO violations, got: {recs:#?}"
    );
}

fn assert_all_zero_violations(log: &ViolationLog, label: &str) {
    let recs = log.lock().unwrap().clone();
    assert!(
        recs.is_empty(),
        "[{label}] expected ZERO violations across all players, got: {recs:#?}"
    );
}

async fn drain_saw_setback(client: &mut MockMcClient, window: Duration) -> anyhow::Result<bool> {
    let pkts = client.collect_for(window, true).await?;
    Ok(pkts
        .iter()
        .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })))
}

/// Ensures at least `min_elapsed` has elapsed since `since` so server `recent_world_places`
/// 1-RTT placement grace has cleanly expired before Phase/NoFall/Wall/BedFucker assertions.
async fn wait_until_since(since: Instant, min_elapsed: Duration) {
    let target = since + min_elapsed;
    let now = Instant::now();
    if target > now {
        tokio::time::sleep(target - now).await;
    }
}

/// Executes `jumps` consecutive 1:1 vanilla flat-stone chained sprint-jumps in `+Z`
/// starting from `(start_x, 4.0, start_z, yaw=0.0, on_ground=true)`.
async fn run_vanilla_sprint_jump_chain(
    client: &mut MockMcClient,
    eid: EntityId,
    start_x: f64,
    start_z: f64,
    jumps: usize,
) -> anyhow::Result<()> {
    client
        .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
        .await?;

    let mut y = 4.0_f64;
    let mut z = start_z;
    let mut vz = 0.0_f64;
    let mut on_ground = true;

    for _ in 0..jumps {
        // Jump takeoff tick (`was_on_ground == true`)
        debug_assert!(on_ground);
        let mut vy = 0.42_f64;
        vz += 0.20 + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        y += vy;
        z += vz;
        on_ground = false;
        client
            .send_position_and_look(start_x, y, z, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        // Post-tick carry uses pre-move slip (`0.546` because takeoff started grounded).
        vz *= MC_STONE_SLIP;
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;

        // Airborne arc ticks until landing at `y = 4.0`
        for _ in 0..16 {
            vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
            z += vz;
            let next_y = y + vy;
            if next_y <= 4.0 && vy < 0.0 {
                y = 4.0;
                on_ground = true;
                client
                    .send_position_and_look(start_x, y, z, 0.0, 0.0, true)
                    .await?;
                tokio::time::sleep(Duration::from_millis(52)).await;
                vz *= 0.91;
                break;
            }
            y = next_y;
            client
                .send_position_and_look(start_x, y, z, 0.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= 0.91;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
    }

    client
        .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
        .await?;
    Ok(())
}

// ============================================================================
// TEST 1: Multi-Version Transaction Ping/Pong, Spoof Detection & Tx-Confirmed AntiKB
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_v2_transaction_ping_pong_and_spoof_multiversion_e2e() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // 1. Activate Grim-style transactions across 4 protocol versions with ZERO violations.
    let (mut c18, u18, _e18, tx18) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "TxV189", &server, &handle).await?;
    let (mut c120, u120, _e120, tx120) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "TxV1204", &server, &handle).await?;
    let (mut c121, u121, _e121, tx121) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "TxV1214", &server, &handle).await?;
    let (mut c264, u264, _e264, tx264) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "TxV2641", &server, &handle).await?;

    for (label, uuid, tx_id) in [
        ("1.8.9", u18, tx18),
        ("1.20.4", u120, tx120),
        ("1.21.4", u121, tx121),
        ("26.4.1", u264, tx264),
    ] {
        assert!(tx_id < 0, "[{label}] expected negative tx_id, got {tx_id}");
        assert!(
            server.anticheat().has_active_transactions(uuid),
            "[{label}] transactions must be active after TransactionPong"
        );
        assert_zero_violations(&v_log, uuid, &format!("initial tx sync {label}"));
    }

    // 2. TransactionSpoof (Unknown / Duplicate ID) on 1.8.9 and 26.4.1 -> BadPackets!
    for (label, client, uuid) in [
        ("1.8.9 unknown tx pong", &mut c18, u18),
        ("26.4.1 unknown tx pong", &mut c264, u264),
    ] {
        client.send_transaction_pong(-9999).await?;
        let flagged =
            wait_for_any_check(&v_log, uuid, &[CheckType::BadPackets], Duration::from_millis(600))
                .await;
        assert!(
            flagged,
            "[{label}] forged TransactionPong(-9999) must flag BadPackets; got: {:?}",
            violations_for(&v_log, uuid)
        );
        reset_player_ac_state(&server, &v_log, uuid);
    }

    // 3. TransactionSpoof (Out-of-Order ID) on 1.21.4 and 1.20.4 -> BadPackets!
    for (label, client, uuid) in [
        ("1.21.4 out-of-order tx pong", &mut c121, u121),
        ("1.20.4 out-of-order tx pong", &mut c120, u120),
    ] {
        // Drain any in-flight packets first so our pending queue starts clean.
        let _ = client.collect_for(Duration::from_millis(50), true).await?;

        // Emit 2 distinct state packets, each anchored by a trailing TransactionPing.
        handle.add_potion_effect(uuid, 1, 0, 200);
        handle.add_potion_effect(uuid, 8, 0, 200);

        let mut tx_ids = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(3);
        while tx_ids.len() < 2 && Instant::now() < deadline {
            let pkts = client
                .collect_for(Duration::from_millis(40), false)
                .await?;
            for pkt in pkts {
                if let PlayClientbound::TransactionPing { id } = pkt {
                    tx_ids.push(id);
                }
            }
        }
        assert!(
            tx_ids.len() >= 2 && tx_ids[0] != tx_ids[1],
            "[{label}] expected >= 2 distinct outbound TransactionPings, got {tx_ids:?}"
        );

        // Reply to SECOND ID BEFORE FIRST ID -> impossible on unmodified ordered TCP clients!
        client.send_transaction_pong(tx_ids[1]).await?;
        let flagged =
            wait_for_any_check(&v_log, uuid, &[CheckType::BadPackets], Duration::from_millis(600))
                .await;
        assert!(
            flagged,
            "[{label}] out-of-order TransactionPong({} before {}) must flag BadPackets; got: {:?}",
            tx_ids[1],
            tx_ids[0],
            violations_for(&v_log, uuid)
        );
        reset_player_ac_state(&server, &v_log, uuid);
    }

    // 4. Transaction-Confirmed 30% Horizontal AntiKB on BOTH 1.8.9 and 26.4.1!
    for (label, client, uuid, x_off) in [
        ("1.8.9 tx-confirmed 30% horiz AntiKB", &mut c18, u18, 10.5),
        ("26.4.1 tx-confirmed 30% horiz AntiKB", &mut c264, u264, 20.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        assert!(server.anticheat().has_active_transactions(uuid));

        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(x_off, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        let _ = client.collect_for(Duration::from_millis(30), true).await?;

        // Send exact EntityVelocity (0.0, 0.40, 0.40) -> server brackets with trailing TransactionPing.
        handle.apply_velocity_with_grace(uuid, 0.0, 0.40, 0.40, 0);

        // Wait for EntityVelocity AND its trailing TransactionPing, then confirm with TransactionPong!
        let mut saw_vel = false;
        let mut vel_tx_id = None;
        let deadline = Instant::now() + Duration::from_secs(3);
        while vel_tx_id.is_none() && Instant::now() < deadline {
            let pkts = client
                .collect_for(Duration::from_millis(30), false)
                .await?;
            for pkt in pkts {
                match pkt {
                    PlayClientbound::EntityVelocity { velocity_y, .. } if velocity_y > 0 => {
                        saw_vel = true;
                    }
                    PlayClientbound::TransactionPing { id } => {
                        if saw_vel {
                            vel_tx_id = Some(id);
                        } else {
                            // Answer any earlier unrelated marker ping in order.
                            client.send_transaction_pong(id).await?;
                        }
                    }
                    PlayClientbound::KeepAlive { keep_alive_id } => {
                        client.send_keep_alive(keep_alive_id).await?;
                    }
                    _ => {}
                }
            }
        }
        let vel_tx_id = vel_tx_id
            .with_context(|| format!("[{label}] missing trailing TransactionPing after EntityVelocity"))?;
        client.send_transaction_pong(vel_tx_id).await?;
        // Allow server to ingest TransactionPong and promote KB into `confirmed_kbs`.
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Subtle 30% Horizontal AntiKB: take full vertical `dy = 0.40`, but only 70% horizontal `dz = 0.28`
        // (facing yaw=0.0/+Z so legal counter-input cannot drop dz below 0.30!).
        client
            .send_position_and_look(x_off, 4.40, 10.5 + 0.28, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        // Follow-up vanilla gravity tick so any 2-tick confirmed window also closes cleanly.
        let vy2 = (0.40 - 0.08) * MC_GRAVITY_DRAG;
        client
            .send_position_and_look(x_off, 4.40 + vy2, 10.5 + 0.28 + 0.28 * 0.91, 0.0, 0.0, false)
            .await?;

        let flagged =
            wait_for_any_check(&v_log, uuid, &[CheckType::Velocity], Duration::from_millis(600))
                .await;
        assert!(
            flagged,
            "[{label}] transaction-confirmed 30% horizontal AntiKB (dy=0.40, dz=0.28 vs 0.40) must flag Velocity; got: {:?}",
            violations_for(&v_log, uuid)
        );
    }

    c18.disconnect().await?;
    c120.disconnect().await?;
    c121.disconnect().await?;
    c264.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 2: Movement Prediction Bypasses (Speed, OmniSprint, NoSlow, AirStrafe,
//         WaterFly, LadderFastClimb, WebFly, 3D Partial-Block Phase, Slab NoFall)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_v2_prediction_movement_bypasses_e2e() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // --- Prepare arena geometry BEFORE logins so `recent_world_places` 1-RTT grace expires ---
    // 1. Water column (3x5x3, open sides -> no shoreline boost) at (20, 4..=8, 20)
    for x in 19..=21 {
        for y in 4..=8 {
            for z in 19..=21 {
                handle.set_block(BlockPos::new(x, y, z), BlockState::new(block::WATER, 0))?;
            }
        }
    }
    // 2. Ladder column at (30, 4..=10, 20) mounted against stone wall at (30, 4..=10, 21)
    for y in 4..=10 {
        handle.set_block(BlockPos::new(30, y, 21), BlockState::new(block::STONE, 0))?;
        handle.set_block(BlockPos::new(30, y, 20), BlockState::new(block::LADDER, 2))?;
    }
    // 3. Cobweb box at (39..=41, 4..=7, 19..=24)
    for x in 39..=41 {
        for y in 4..=7 {
            for z in 19..=24 {
                handle.set_block(BlockPos::new(x, y, z), BlockState::new(block::WEB, 0))?;
            }
        }
    }
    // 4. Closed Oak Door (block 64, lower meta 0 -> West edge x=[50.0, 50.1875], upper meta 8)
    handle.set_block(
        BlockPos::new(50, 4, 20),
        BlockState::new(block::WOODEN_DOOR, 0),
    )?;
    handle.set_block(
        BlockPos::new(50, 5, 20),
        BlockState::new(block::WOODEN_DOOR, 8),
    )?;
    // 5. Cobblestone Wall (block 139, meta 0) line at x=55, z=19..=21
    for z in 19..=21 {
        handle.set_block(
            BlockPos::new(55, 4, z),
            BlockState::new(block::COBBLESTONE_WALL, 0),
        )?;
    }
    // 6. Bottom Stone Slab platform (block 44, meta 0 -> top y=4.5) at x=59..=61, z=19..=21
    for x in 59..=61 {
        for z in 19..=21 {
            handle.set_block(
                BlockPos::new(x, 4, z),
                BlockState::new(block::STONE_SLAB, 0),
            )?;
        }
    }
    let blocks_placed_at = Instant::now();

    // Login mixed-protocol cheater clients: 1.8.9, 1.20.4, 1.21.4, 26.4.1
    let (mut c18, u18, e18, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "MvCheat189", &server, &handle)
            .await?;
    let (mut c120, u120, e120, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "MvCheat120", &server, &handle)
            .await?;
    let (mut c121, u121, e121, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "MvCheat121", &server, &handle)
            .await?;
    let (mut c264, u264, e264, _) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "MvCheat264", &server, &handle)
            .await?;

    // Guarantee `recent_world_places` (> 500ms) has fully expired before movement checks.
    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    // --- 2.1 Subtle +12% Flat Speed (0.32 b/t continuous flat ground sprint) on 26.4.1 ---
    // Verify BOTH Speed flags AND server sends a setback (PlayerPositionAndLook)!
    {
        teleport_ground_active(
            &mut c264,
            &handle,
            u264,
            Location::new(0.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        let _ = c264.collect_for(Duration::from_millis(20), true).await?;
        c264.send_entity_action(e264, EntityActionKind::StartSprinting, 0)
            .await?;

        let mut z = 10.5_f64;
        let mut saw_setback = false;
        for _ in 0..22 {
            z += 0.32;
            c264.send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            if drain_saw_setback(&mut c264, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if saw_setback && has_check(&v_log, u264, CheckType::Speed) {
                break;
            }
        }
        if !saw_setback {
            saw_setback = drain_saw_setback(&mut c264, Duration::from_millis(150)).await?;
        }
        assert!(
            wait_for_any_check(&v_log, u264, &[CheckType::Speed], Duration::from_millis(300)).await,
            "[Subtle +12% Speed 26.4.1] expected Speed flag; got: {:?}",
            violations_for(&v_log, u264)
        );
        assert!(
            saw_setback,
            "[Subtle +12% Speed 26.4.1] expected server PlayerPositionAndLook setback"
        );
        c264.send_entity_action(e264, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, u264);
    }

    // --- 2.2 OmniSprint (sprinting backwards at 0.28 b/t facing 180° away from motion) on 1.20.4 ---
    {
        teleport_ground_active(
            &mut c120,
            &handle,
            u120,
            Location::new(4.5, 4.0, 10.5, 180.0, 0.0, true),
        )
        .await?;
        c120.send_entity_action(e120, EntityActionKind::StartSprinting, 0)
            .await?;
        let mut z = 10.5_f64;
        for _ in 0..10 {
            z += 0.28; // Moving +Z while yaw = 180.0 faces -Z!
            c120.send_position_and_look(4.5, 4.0, z, 180.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(&v_log, u120, &[CheckType::Speed], Duration::from_millis(400)).await,
            "[OmniSprint 1.20.4] backwards sprint at 0.28 b/t must flag Speed; got: {:?}",
            violations_for(&v_log, u120)
        );
        c120.send_entity_action(e120, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, u120);
    }

    // --- 2.3 NoSlow (continuous item use via PlayerBlockPlacement face=-1 holding Golden Apple ---
    //         while sprinting at 0.28 b/t for > 4 ticks) on 1.8.9
    {
        teleport_ground_active(
            &mut c18,
            &handle,
            u18,
            Location::new(8.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        let gapple = ItemStack::new(322, 4, 0); // Golden Apple (always consumable even at full food)
        handle.set_player_slot(u18, 36, Some(gapple.clone()));
        let _ = c18.collect_for(Duration::from_millis(30), true).await?;

        c18.send_entity_action(e18, EntityActionKind::StartSprinting, 0)
            .await?;
        c18.send_block_placement(BlockPos::new(-1, -1, -1), -1, Some(gapple), 0, 0, 0)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        let mut z = 10.5_f64;
        for _ in 0..10 {
            z += 0.28;
            c18.send_position_and_look(8.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(
                &v_log,
                u18,
                &[CheckType::Speed, CheckType::BadPackets],
                Duration::from_millis(400),
            )
            .await,
            "[NoSlow 1.8.9] sprinting at 0.28 b/t while eating Golden Apple must flag Speed/BadPackets; got: {:?}",
            violations_for(&v_log, u18)
        );
        // Stop item use cleanly (`RELEASE_USE_ITEM` = status 5) & stop sprinting.
        c18.send_digging(5, BlockPos::new(0, 0, 0), 0).await?;
        c18.send_entity_action(e18, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, u18);
    }

    // --- 2.4 180° Mid-Air AirStrafe (jump +Z then instantly reverse to -Z at 0.28 b/t) on 1.21.4 ---
    {
        teleport_ground_active(
            &mut c121,
            &handle,
            u121,
            Location::new(12.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        c121.send_entity_action(e121, EntityActionKind::StartSprinting, 0)
            .await?;

        // Vanilla sprint-jump forward (+Z)
        let mut y = 4.0_f64;
        let mut z = 10.5_f64;
        let mut vy = 0.42_f64;
        let mut vz = 0.20 + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        y += vy;
        z += vz;
        c121.send_position_and_look(12.5, y, z, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        vz = vz * MC_STONE_SLIP + MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        y += vy;
        z += vz;
        c121.send_position_and_look(12.5, y, z, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        // Instant 180° mid-air reversal to -Z at 0.28 b/t (physically impossible with 0.026 air accel!)
        for _ in 0..3 {
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            y += vy;
            z -= 0.28;
            c121.send_position_and_look(12.5, y, z, 180.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(&v_log, u121, &[CheckType::Speed], Duration::from_millis(400)).await,
            "[180° Mid-Air AirStrafe 1.21.4] instant mid-air reversal must flag Speed; got: {:?}",
            violations_for(&v_log, u121)
        );
        c121.send_entity_action(e121, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, u121);
    }

    // --- 2.5 WaterFly (ascending at +0.25 b/t inside water) on 1.20.4 ---
    {
        teleport_air_active(
            &mut c120,
            &handle,
            u120,
            Location::new(20.5, 4.5, 20.5, 0.0, 0.0, false),
        )
        .await?;
        let mut y = 4.5_f64;
        for _ in 0..6 {
            y += 0.25;
            c120.send_position_and_look(20.5, y, 20.5, 0.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(&v_log, u120, &[CheckType::Fly], Duration::from_millis(400)).await,
            "[WaterFly 1.20.4] ascending +0.25 b/t in water must flag Fly; got: {:?}",
            violations_for(&v_log, u120)
        );
        reset_player_ac_state(&server, &v_log, u120);
    }

    // --- 2.6 LadderFastClimb (climbing ladder at +0.30 b/t) on 1.8.9 ---
    {
        teleport_air_active(
            &mut c18,
            &handle,
            u18,
            Location::new(30.5, 4.2, 20.5, 0.0, 0.0, false),
        )
        .await?;
        let mut y = 4.2_f64;
        for _ in 0..6 {
            y += 0.30;
            c18.send_position_and_look(30.5, y, 20.5, 0.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(&v_log, u18, &[CheckType::Fly], Duration::from_millis(400)).await,
            "[LadderFastClimb 1.8.9] climbing ladder at +0.30 b/t must flag Fly; got: {:?}",
            violations_for(&v_log, u18)
        );
        reset_player_ac_state(&server, &v_log, u18);
    }

    // --- 2.7 WebFly (ascending & moving fast inside cobweb) on 26.4.1 ---
    {
        teleport_air_active(
            &mut c264,
            &handle,
            u264,
            Location::new(40.5, 4.2, 20.5, 0.0, 0.0, false),
        )
        .await?;
        let mut y = 4.2_f64;
        let mut z = 20.5_f64;
        for _ in 0..6 {
            y += 0.22;
            z += 0.20;
            c264.send_position_and_look(40.5, y, z, 0.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(
                &v_log,
                u264,
                &[CheckType::Fly, CheckType::Speed],
                Duration::from_millis(400),
            )
            .await,
            "[WebFly 26.4.1] fast ascent/motion inside cobweb must flag Fly or Speed; got: {:?}",
            violations_for(&v_log, u264)
        );
        reset_player_ac_state(&server, &v_log, u264);
    }

    // --- 2.8a 3D Partial-Block Phase: Closed Oak Door (block 64, meta 0) on 1.8.9 ---
    // Verify Phase flags AND sets back!
    {
        teleport_ground_active(
            &mut c18,
            &handle,
            u18,
            Location::new(49.5, 4.0, 20.5, -90.0, 0.0, true),
        )
        .await?;
        let _ = c18.collect_for(Duration::from_millis(20), true).await?;

        let mut saw_setback = false;
        for x in [49.75_f64, 50.05, 50.35, 50.65] {
            c18.send_position_and_look(x, 4.0, 20.5, -90.0, 0.0, true)
                .await?;
            if drain_saw_setback(&mut c18, Duration::from_millis(15)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if saw_setback && has_check(&v_log, u18, CheckType::Phase) {
                break;
            }
        }
        if !saw_setback {
            saw_setback = drain_saw_setback(&mut c18, Duration::from_millis(150)).await?;
        }
        assert!(
            wait_for_any_check(&v_log, u18, &[CheckType::Phase], Duration::from_millis(300)).await,
            "[Closed Oak Door Phase 1.8.9] walking through closed door must flag Phase; got: {:?}",
            violations_for(&v_log, u18)
        );
        assert!(
            saw_setback,
            "[Closed Oak Door Phase 1.8.9] expected server PlayerPositionAndLook setback"
        );
        reset_player_ac_state(&server, &v_log, u18);
    }

    // --- 2.8b 3D Partial-Block Phase: Cobblestone Wall (block 139, meta 0) on 1.21.4 ---
    // Verify Phase flags AND sets back!
    {
        teleport_ground_active(
            &mut c121,
            &handle,
            u121,
            Location::new(54.5, 4.0, 20.5, -90.0, 0.0, true),
        )
        .await?;
        let _ = c121.collect_for(Duration::from_millis(20), true).await?;

        let mut saw_setback = false;
        for x in [54.78_f64, 55.10, 55.40, 55.70] {
            c121.send_position_and_look(x, 4.0, 20.5, -90.0, 0.0, true)
                .await?;
            if drain_saw_setback(&mut c121, Duration::from_millis(15)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if saw_setback && has_check(&v_log, u121, CheckType::Phase) {
                break;
            }
        }
        if !saw_setback {
            saw_setback = drain_saw_setback(&mut c121, Duration::from_millis(150)).await?;
        }
        assert!(
            wait_for_any_check(&v_log, u121, &[CheckType::Phase], Duration::from_millis(300))
                .await,
            "[Cobblestone Wall Phase 1.21.4] walking through wall must flag Phase; got: {:?}",
            violations_for(&v_log, u121)
        );
        assert!(
            saw_setback,
            "[Cobblestone Wall Phase 1.21.4] expected server PlayerPositionAndLook setback"
        );
        reset_player_ac_state(&server, &v_log, u121);
    }

    // --- 2.9 Hard-Landing NoGround on a bottom Stone Slab (y = 4.5) on 26.4.1 ---
    {
        teleport_air_active(
            &mut c264,
            &handle,
            u264,
            Location::new(60.5, 16.0, 20.5, 0.0, 0.0, false),
        )
        .await?;

        let mut y = 16.0_f64;
        let mut vy = (0.0 - 0.08) * MC_GRAVITY_DRAG;
        let mut landed = false;
        for _ in 0..24 {
            let next_y = y + vy;
            if next_y <= 4.5 {
                // Impact bottom Stone Slab top (y = 4.5) while spoofing `on_ground = false`!
                c264.send_position_and_look(60.5, 4.5, 20.5, 0.0, 0.0, false)
                    .await?;
                tokio::time::sleep(Duration::from_millis(52)).await;
                landed = true;
                break;
            }
            y = next_y;
            c264.send_position_and_look(60.5, y, 20.5, 0.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
        assert!(landed, "free-fall simulation must reach slab surface y=4.5");
        assert!(
            wait_for_any_check(&v_log, u264, &[CheckType::NoFall], Duration::from_millis(400))
                .await,
            "[Hard-Landing NoGround Slab 26.4.1] landing on y=4.5 slab with on_ground=false must flag NoFall; got: {:?}",
            violations_for(&v_log, u264)
        );
    }

    c18.disconnect().await?;
    c120.disconnect().await?;
    c121.disconnect().await?;
    c264.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 3: Combat, World & Protocol Bypasses (Tight Reach, Hitbox, Bad-GCD Aim,
//         Closed-Door Wall Attack, Constant-Tick AutoClicker, Airborne 0.2x
//         FastBreak, 3D-Occlusion & Backwards BedFucker, DuplicateSlot,
//         InventoryMove, 1.08x Exact Timer)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_v2_combat_world_protocol_bypasses_e2e() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // --- Prepare arena blocks BEFORE logins so `recent_world_places` grace expires ---
    // 1. Closed Oak Door wall-attack partition at (10, 4..=5, 20) with flanking stone walls & lintel
    handle.set_block(
        BlockPos::new(10, 4, 20),
        BlockState::new(block::WOODEN_DOOR, 0),
    )?;
    handle.set_block(
        BlockPos::new(10, 5, 20),
        BlockState::new(block::WOODEN_DOOR, 8),
    )?;
    for y in 4..=6 {
        handle.set_block(BlockPos::new(10, y, 19), BlockState::new(block::STONE, 0))?;
        handle.set_block(BlockPos::new(10, y, 21), BlockState::new(block::STONE, 0))?;
    }
    handle.set_block(BlockPos::new(10, 6, 20), BlockState::new(block::STONE, 0))?;

    // 2. Airborne 0.2x FastBreak target Stone at (30, 5, 20)
    handle.set_block(BlockPos::new(30, 5, 20), BlockState::new(block::STONE, 0))?;

    // 3a. Bed at (40, 4, 20) fully enclosed on all exposed faces by Oak Stairs & bottom Stone Slabs
    handle.set_block(BlockPos::new(40, 4, 20), BlockState::new(block::BED, 0))?;
    // Front (-Z): Oak Stairs facing +Z (meta 2) -> full step seals z=19.5..20.0 from y=4.0..5.0
    handle.set_block(
        BlockPos::new(40, 4, 19),
        BlockState::new(block::OAK_STAIRS, 2),
    )?;
    // Back (+Z): Oak Stairs facing -Z (meta 3)
    handle.set_block(
        BlockPos::new(40, 4, 21),
        BlockState::new(block::OAK_STAIRS, 3),
    )?;
    // Left (-X): Oak Stairs facing +X (meta 0)
    handle.set_block(
        BlockPos::new(39, 4, 20),
        BlockState::new(block::OAK_STAIRS, 0),
    )?;
    // Right (+X): Oak Stairs facing -X (meta 1)
    handle.set_block(
        BlockPos::new(41, 4, 20),
        BlockState::new(block::OAK_STAIRS, 1),
    )?;
    // Top (+Y): bottom Stone Slab at (40, 5, 20) + front lip slab at (40, 5, 19)
    handle.set_block(
        BlockPos::new(40, 5, 20),
        BlockState::new(block::STONE_SLAB, 0),
    )?;
    handle.set_block(
        BlockPos::new(40, 5, 19),
        BlockState::new(block::STONE_SLAB, 0),
    )?;

    // 3b. Exposed Bed at (45, 4, 20) for 180°-backwards facing BedFucker check
    handle.set_block(BlockPos::new(45, 4, 20), BlockState::new(block::BED, 0))?;
    handle.set_block(BlockPos::new(45, 4, 21), BlockState::new(block::BED, 8))?;

    let blocks_placed_at = Instant::now();

    // Login attacker (1.8.9), victim (1.21.4), world/protocol cheater (26.4.1), and timer cheater (1.8.9)
    let (mut c_atk, u_atk, _e_atk, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "CmbCheat", &server, &handle).await?;
    let (mut c_vic, u_vic, e_vic, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "CmbVictim", &server, &handle).await?;
    let (mut c_world, u_world, e_world, _) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "WldCheat", &server, &handle).await?;

    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    // --- 3.1 Tight Raycast Reach (3.35 blocks with active transactions) ---
    {
        assert!(server.anticheat().has_active_transactions(u_atk));
        teleport_ground_active(
            &mut c_atk,
            &handle,
            u_atk,
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
        )
        .await?;
        // Victim center at z=4.25 -> AABB z=[3.95, 4.55] -> +0.10 expanded z_min=3.85 -> dist = 3.35 blocks!
        teleport_ground_active(
            &mut c_vic,
            &handle,
            u_vic,
            Location::new(0.5, 4.0, 4.25, 180.0, 0.0, true),
        )
        .await?;

        for _ in 0..3 {
            c_atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            c_atk.send_animation().await?;
            c_atk.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(&v_log, u_atk, &[CheckType::Reach], Duration::from_millis(400))
                .await,
            "[Tight Raycast Reach 3.35] active-tx reach 3.35 > 3.05 must flag Reach; got: {:?}",
            violations_for(&v_log, u_atk)
        );
        reset_player_ac_state(&server, &v_log, u_atk);
        reset_player_ac_state(&server, &v_log, u_vic);
    }

    // --- 3.2 Hitbox Expansion (2.4 blocks distance while aiming 35° off victim AABB) ---
    {
        teleport_ground_active(
            &mut c_atk,
            &handle,
            u_atk,
            Location::new(0.5, 4.0, 10.5, 35.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut c_vic,
            &handle,
            u_vic,
            Location::new(0.5, 4.0, 12.9, 180.0, 0.0, true),
        )
        .await?;

        for _ in 0..3 {
            c_atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            c_atk.send_animation().await?;
            c_atk
                .send_position_and_look(0.5, 4.0, 10.5, 35.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(
                &v_log,
                u_atk,
                &[CheckType::Reach, CheckType::KillAura],
                Duration::from_millis(400),
            )
            .await,
            "[Hitbox Expansion 35° off-ray] must flag Reach or KillAura; got: {:?}",
            violations_for(&v_log, u_atk)
        );
        reset_player_ac_state(&server, &v_log, u_atk);
        reset_player_ac_state(&server, &v_log, u_vic);
    }

    // --- 3.3 Bad-GCD Float Aimbot (25+ ticks of non-quantized irrational float pitch/yaw deltas) ---
    {
        teleport_ground_active(
            &mut c_atk,
            &handle,
            u_atk,
            Location::new(0.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut c_vic,
            &handle,
            u_vic,
            Location::new(0.5, 4.0, 12.9, 180.0, 0.0, true),
        )
        .await?;

        // Establish active combat window (`in_combat = true`).
        c_atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
        c_atk.send_animation().await?;

        let mut yaw = 0.0_f32;
        let mut pitch = 0.0_f32;
        // Golden-ratio irrational pitch pair (`a = pi/10`, `b = a * phi`) yields Euclidean GCD ~0.0004 << 0.005!
        let dp_a = 0.314_159_27_f32;
        let dp_b = 0.508_320_4_f32;
        for i in 0..26 {
            let sign = if (i / 4) % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
            let dp = if i % 2 == 0 { dp_a } else { dp_b };
            let dy = if i % 2 == 0 { 0.271_828_18_f32 } else { 0.439_822_97_f32 };
            yaw = (yaw + sign * dy).clamp(-3.0, 3.0);
            pitch = (pitch + sign * dp).clamp(-6.0, 8.0);
            if i == 12 {
                // Keep `in_combat` window (< 2000ms) alive with a clean aimed hit.
                c_atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
                c_atk.send_animation().await?;
            }
            c_atk.send_look(yaw, pitch, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            if has_check(&v_log, u_atk, CheckType::KillAura) {
                break;
            }
        }
        assert!(
            wait_for_any_check(&v_log, u_atk, &[CheckType::KillAura], Duration::from_millis(400))
                .await,
            "[Bad-GCD Float Aimbot] irrational non-quantized float rotations must flag KillAura; got: {:?}",
            violations_for(&v_log, u_atk)
        );
        reset_player_ac_state(&server, &v_log, u_atk);
        reset_player_ac_state(&server, &v_log, u_vic);
    }

    // --- 3.4 Wall Attack through Closed Wooden Door ---
    {
        teleport_ground_active(
            &mut c_atk,
            &handle,
            u_atk,
            Location::new(9.3, 4.0, 20.5, -90.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut c_vic,
            &handle,
            u_vic,
            Location::new(10.7, 4.0, 20.5, 90.0, 0.0, true),
        )
        .await?;

        for _ in 0..3 {
            c_atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            c_atk.send_animation().await?;
            c_atk.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(&v_log, u_atk, &[CheckType::KillAura], Duration::from_millis(400))
                .await,
            "[Wall Attack through Closed Door] must flag KillAura; got: {:?}",
            violations_for(&v_log, u_atk)
        );
        reset_player_ac_state(&server, &v_log, u_atk);
        reset_player_ac_state(&server, &v_log, u_vic);
    }

    // --- 3.5 Constant-Tick 100ms Robotic AutoClicker (zero entropy across 30+ clicks) ---
    {
        teleport_ground_active(
            &mut c_atk,
            &handle,
            u_atk,
            Location::new(20.5, 4.0, 20.5, 0.0, 0.0, true),
        )
        .await?;

        // 34 clicks spaced by EXACTLY 2 client ticks (100ms = constant tick-gap 2 -> H = 0.000 bits!)
        for _ in 0..34 {
            c_atk.send_animation().await?;
            c_atk.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            c_atk.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            if has_check(&v_log, u_atk, CheckType::AutoClicker) {
                break;
            }
        }
        assert!(
            wait_for_any_check(
                &v_log,
                u_atk,
                &[CheckType::AutoClicker],
                Duration::from_millis(400),
            )
            .await,
            "[Constant-Tick 100ms Robotic AutoClicker] zero-entropy 2-tick swings must flag AutoClicker; got: {:?}",
            violations_for(&v_log, u_atk)
        );
        reset_player_ac_state(&server, &v_log, u_atk);
    }

    // --- 3.6 Airborne 0.2x FastBreak (breaking Stone mid-air at grounded speed — 5x too fast!) ---
    {
        teleport_ground_active(
            &mut c_world,
            &handle,
            u_world,
            Location::new(30.5, 4.0, 18.5, 0.0, 0.0, true),
        )
        .await?;
        // Equip Iron Pickaxe (item 257): Stone grounded = 8 ticks (350ms), airborne 0.2x = 38 ticks (1850ms)!
        handle.set_player_slot(u_world, 36, Some(ItemStack::new(257, 1, 0)));
        let _ = c_world.collect_for(Duration::from_millis(30), true).await?;

        // Jump cleanly mid-air (`on_ground = false`) and finish digging Stone in grounded break time (7 ticks)!
        let mut y = 4.0_f64;
        let mut vy = 0.42_f64;
        y += vy;
        c_world
            .send_position_and_look(30.5, y, 18.5, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        // Start digging while airborne!
        c_world
            .send_digging(DIG_START, BlockPos::new(30, 5, 20), 2)
            .await?;

        for _ in 0..7 {
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            y += vy;
            c_world
                .send_position_and_look(30.5, y, 18.5, 0.0, 0.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        // Still airborne at y > 5.0: send FINISH at grounded speed (7/37 = 0.19 < 0.45 blatant!)
        c_world
            .send_digging(DIG_FINISH, BlockPos::new(30, 5, 20), 2)
            .await?;

        assert!(
            wait_for_any_check(&v_log, u_world, &[CheckType::FastBreak], Duration::from_millis(400))
                .await,
            "[Airborne 0.2x FastBreak 26.4.1] breaking Stone mid-air at grounded speed must flag FastBreak; got: {:?}",
            violations_for(&v_log, u_world)
        );
        reset_player_ac_state(&server, &v_log, u_world);
    }

    // --- 3.7a 3D-Occlusion BedFucker: Bed fully enclosed by Oak Stairs & bottom Stone Slabs ---
    {
        teleport_ground_active(
            &mut c_world,
            &handle,
            u_world,
            Location::new(40.5, 4.0, 18.0, 0.0, 15.0, true),
        )
        .await?;
        c_world
            .send_digging(DIG_START, BlockPos::new(40, 4, 20), 2)
            .await?;
        assert!(
            wait_for_any_check(&v_log, u_world, &[CheckType::BedFucker], Duration::from_millis(400))
                .await,
            "[3D-Occlusion BedFucker (Stairs/Slabs)] must flag BedFucker; got: {:?}",
            violations_for(&v_log, u_world)
        );
        reset_player_ac_state(&server, &v_log, u_world);
    }

    // --- 3.7b Backwards-Facing BedFucker: Exposed Bed dug while facing 180° away ---
    {
        teleport_ground_active(
            &mut c_world,
            &handle,
            u_world,
            Location::new(45.5, 4.0, 18.5, 180.0, 0.0, true),
        )
        .await?;
        c_world
            .send_digging(DIG_START, BlockPos::new(45, 4, 20), 2)
            .await?;
        // Send the tick's follow-up Look packet (still facing 180° away) to confirm
        // `PendingBedBreak` post-look validation (vanilla flick-digs turn onto bed here).
        c_world.send_look(180.0, 0.0, true).await?;
        assert!(
            wait_for_any_check(&v_log, u_world, &[CheckType::BedFucker], Duration::from_millis(400))
                .await,
            "[Backwards-Facing BedFucker] digging exposed bed while facing 180° away must flag BedFucker; got: {:?}",
            violations_for(&v_log, u_world)
        );
        reset_player_ac_state(&server, &v_log, u_world);
    }

    // --- 3.8a Protocol BadPackets: DuplicateSlot ---
    {
        // Initial select + 4 consecutive duplicate packets (`DUP_SLOT_TRIGGER_BUFFER = 3.0`,
        // absorbing server tick_decay `-0.02/tick`).
        for _ in 0..5 {
            c_world.send_held_item_change(3).await?;
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            wait_for_any_check(
                &v_log,
                u_world,
                &[CheckType::BadPackets],
                Duration::from_millis(400),
            )
            .await,
            "[DuplicateSlot] repeated HeldItemChange(3) must flag BadPackets; got: {:?}",
            violations_for(&v_log, u_world)
        );
        reset_player_ac_state(&server, &v_log, u_world);
    }

    // --- 3.8b Protocol BadPackets: InventoryMove (clicking slots while sprinting) ---
    {
        teleport_ground_active(
            &mut c_world,
            &handle,
            u_world,
            Location::new(50.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        c_world
            .send_entity_action(e_world, EntityActionKind::StartSprinting, 0)
            .await?;
        // 2 clean sprint ticks to establish active sprint motion
        let mut z = 10.62_f64;
        c_world
            .send_position_and_look(50.5, 4.0, z, 0.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        z += 0.20;
        c_world
            .send_position_and_look(50.5, 4.0, z, 0.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        // 4 inventory clicks across 4 distinct sprinting movement ticks (`inv_move_buffer`
        // deduplicates per client tick and triggers at >= 3.0)
        for i in 0..4_i16 {
            c_world
                .send_click_window(0, 9 + i, 0, i + 1, 0, None)
                .await?;
            z += 0.20;
            c_world
                .send_position_and_look(50.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        assert!(
            wait_for_any_check(
                &v_log,
                u_world,
                &[CheckType::BadPackets],
                Duration::from_millis(400),
            )
            .await,
            "[InventoryMove] ClickWindow while actively sprinting must flag BadPackets; got: {:?}",
            violations_for(&v_log, u_world)
        );
        c_world
            .send_entity_action(e_world, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, u_world);
    }

    // --- 3.8c Exact 50ms Timer: Subtle 1.08x-1.11x Timer (45ms packet intervals drain balance) ---
    {
        // Dedicated fresh player (never teleported -> `timer_balance_ms ≈ 0.0`, `pause_credit = 0.0`)
        let (mut c_timer, u_timer, _e_timer, _) =
            login_active_with_tx(addr, ProtocolVersion::V1_8_9, "TimerCheat", &server, &handle)
                .await?;
        assert_zero_violations(&v_log, u_timer, "TimerCheat baseline before 1.08x speed-up");

        // Send movement ticks on a drift-free 44ms schedule (~1.13x / +6ms balance per packet;
        // climbs from initial post-teleport balance `-150ms` past `TIMER_TRIGGER_BALANCE_MS=220ms`
        // in ~65-90 packets, breaking immediately upon detection).
        let start = Instant::now();
        for i in 1..=130_u32 {
            tokio::time::sleep_until(start + Duration::from_millis(44 * u64::from(i))).await;
            c_timer.send_player_on_ground(true).await?;
            if has_check(&v_log, u_timer, CheckType::Timer) {
                break;
            }
        }
        assert!(
            wait_for_any_check(&v_log, u_timer, &[CheckType::Timer], Duration::from_millis(400))
                .await,
            "[Subtle 1.08x+ Timer] sustained 44ms packet pacing must flag Timer; got: {:?}",
            violations_for(&v_log, u_timer)
        );
        c_timer.disconnect().await?;
    }

    c_atk.disconnect().await?;
    c_vic.disconnect().await?;
    c_world.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 4: Zero False-Positive Legitimate Multi-Version Gameplay (1.8.9, 1.21.4, 26.4.1)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_v2_zero_fp_multiversion_gameplay_e2e() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // --- Prepare legitimate gameplay course geometry ---
    // 1. Open Oak Door at (10, 4..=5, 20): lower meta 4 (facing=0, OPEN=1 -> swings to North z=[20.0..20.1875])
    handle.set_block(
        BlockPos::new(10, 4, 20),
        BlockState::new(block::WOODEN_DOOR, 4),
    )?;
    handle.set_block(
        BlockPos::new(10, 5, 20),
        BlockState::new(block::WOODEN_DOOR, 8),
    )?;

    // 2. Bottom Stone Slab + Oak Stairs (+Z) + Stone ledge at x=15, z=20..=22
    handle.set_block(
        BlockPos::new(15, 4, 20),
        BlockState::new(block::STONE_SLAB, 0),
    )?;
    handle.set_block(
        BlockPos::new(15, 4, 21),
        BlockState::new(block::OAK_STAIRS, 2),
    )?;
    handle.set_block(BlockPos::new(15, 4, 22), BlockState::new(block::STONE, 0))?;

    // 3. Hopper (154) at (20, 4, 20) + adjacent bottom Stone Slab at (20, 5, 21) (bowl 4.6875 -> rim 5.0 -> slab 5.5)
    handle.set_block(BlockPos::new(20, 4, 20), BlockState::new(block::HOPPER, 0))?;
    handle.set_block(
        BlockPos::new(20, 5, 21),
        BlockState::new(block::STONE_SLAB, 0),
    )?;

    // 4. Three Stone blocks for legitimate Iron Pickaxe mining across 1.8.9, 1.21.4, and 26.4.1
    let stone_positions = [
        BlockPos::new(40, 4, 20),
        BlockPos::new(42, 4, 20),
        BlockPos::new(44, 4, 20),
    ];
    for pos in stone_positions {
        handle.set_block(pos, BlockState::new(block::STONE, 0))?;
    }

    // 5. Three exposed Beds for legitimate facing bed breaks across 1.8.9, 1.21.4, and 26.4.1
    let bed_positions = [
        BlockPos::new(48, 4, 20),
        BlockPos::new(52, 4, 20),
        BlockPos::new(56, 4, 20),
    ];
    for pos in bed_positions {
        handle.set_block(pos, BlockState::new(block::BED, 0))?;
        handle.set_block(
            BlockPos::new(pos.x, pos.y, pos.z + 1),
            BlockState::new(block::BED, 8),
        )?;
    }

    let blocks_placed_at = Instant::now();

    // Login 1.8.9, 1.21.4, 26.4.1 legitimate players + dedicated stationary combat target
    let (mut c18, u18, e18, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Legit189", &server, &handle).await?;
    let (mut c121, u121, _e121, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Legit1214", &server, &handle)
            .await?;
    let (mut c264, u264, e264, _) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Legit2641", &server, &handle)
            .await?;
    let (mut c_vic, u_vic, e_vic, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "LegitDummy", &server, &handle)
            .await?;

    for (label, uuid) in [("1.8.9", u18), ("1.21.4", u121), ("26.4.1", u264)] {
        assert!(
            server.anticheat().has_active_transactions(uuid),
            "[{label}] active transactions required for zero-FP audit"
        );
    }
    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    // --- 4.1 Pure 1:1 vanilla flat-stone chained sprint-jumping (1.8.9 & 26.4.1) ---
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(0.5, 4.0, 2.5, 0.0, 0.0, true),
    )
    .await?;
    run_vanilla_sprint_jump_chain(&mut c18, e18, 0.5, 2.5, 3).await?;
    assert_zero_violations(&v_log, u18, "1.8.9 chained flat-stone sprint-jump");

    teleport_ground_active(
        &mut c264,
        &handle,
        u264,
        Location::new(4.5, 4.0, 2.5, 0.0, 0.0, true),
    )
    .await?;
    run_vanilla_sprint_jump_chain(&mut c264, e264, 4.5, 2.5, 3).await?;
    assert_zero_violations(&v_log, u264, "26.4.1 chained flat-stone sprint-jump");

    // --- 4.2 Walking cleanly through an OPEN Oak Door (1.8.9 & 26.4.1) ---
    // Open panel occupies z=[20.0..20.1875]; walking along z=20.60 clears panel cleanly!
    for (label, client, uuid) in [
        ("1.8.9 open Oak Door walk", &mut c18, u18),
        ("26.4.1 open Oak Door walk", &mut c264, u264),
    ] {
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(9.35, 4.0, 20.60, -90.0, 0.0, true),
        )
        .await?;
        let mut x = 9.35_f64;
        let mut vx = 0.0_f64;
        for _ in 0..10 {
            vx += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            x += vx;
            client
                .send_position_and_look(x, 4.0, 20.60, -90.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vx *= MC_STONE_SLIP;
        }
        assert_zero_violations(&v_log, uuid, label);
    }

    // --- 4.3 Stepping cleanly up bottom Stone Slab -> Oak Stairs -> Stone ledge (1.8.9 & 1.21.4) ---
    for (label, client, uuid) in [
        ("1.8.9 slab+stairs step-up", &mut c18, u18),
        ("1.21.4 slab+stairs step-up", &mut c121, u121),
    ] {
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(15.5, 4.0, 19.35, 0.0, 0.0, true),
        )
        .await?;
        let mut z = 19.35_f64;
        let mut vz = 0.0_f64;
        for _ in 0..15 {
            vz += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            z += vz;
            // Player footprint `z + 0.3` crosses bottom slab at z=20.0 (y=4.5) and stair upper step at z=21.5 (y=5.0)
            let y = if z + 0.3 > 21.5 {
                5.0
            } else if z + 0.3 > 20.0 {
                4.5
            } else {
                4.0
            };
            client
                .send_position_and_look(15.5, y, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= MC_STONE_SLIP;
        }
        assert_zero_violations(&v_log, uuid, label);
    }

    // --- 4.4 Hopper bowl (4.6875) -> rim (5.0) -> adjacent bottom slab (5.5) on 1.21.4 & 26.4.1 ---
    for (label, client, uuid) in [
        ("1.21.4 hopper bowl->rim->slab", &mut c121, u121),
        ("26.4.1 hopper bowl->rim->slab", &mut c264, u264),
    ] {
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(20.5, 4.6875, 20.5, 0.0, 0.0, true),
        )
        .await?;
        let mut z = 20.5_f64;
        let mut vz = 0.0_f64;
        for _ in 0..5 {
            vz += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            z += vz;
            // Vanilla 3D collision step-ups: South hopper rim starts at z=20.875 (y=5.0),
            // adjacent bottom Stone Slab starts at z=21.0 (y=5.5).
            let y = if z + 0.3 > 21.0 {
                5.5
            } else if z + 0.3 > 20.875 {
                5.0
            } else {
                4.6875
            };
            client
                .send_position_and_look(20.5, y, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= MC_STONE_SLIP;
        }
        assert_zero_violations(&v_log, uuid, label);
    }

    // --- 4.5 Legitimate quantized mouse rotations (sens=0.5 -> gcd=0.15°) + ~14 CPS butterfly PvP ---
    // Victim at 2.5 blocks distance; human-like variable tick gaps & millisecond jitter -> ZERO FP!
    teleport_ground_active(
        &mut c_vic,
        &handle,
        u_vic,
        Location::new(30.5, 4.0, 23.0, 180.0, 0.0, true),
    )
    .await?;

    // Vanilla sensitivity 0.5: f = 0.5*0.6 + 0.2 = 0.5 -> f^3 * 1.2 = 0.15° per mouse pixel.
    const VANILLA_GCD_DEG: f32 = 0.5 * 0.5 * 0.5 * 1.2; // 0.15°
    // Irregular human-like mouse pixel steps keeping yaw in [-3°, +3°] and pitch in [-1.5°, +6.5°]
    // so every ray cleanly intersects the victim's AABB at 2.5 blocks!
    let mouse_steps: [(i32, i32); 12] = [
        (4, 5),
        (-6, 3),
        (7, -4),
        (-3, 6),
        (5, -7),
        (-8, 4),
        (6, -2),
        (-4, 5),
        (3, -6),
        (-5, 3),
        (7, -4),
        (-6, 2),
    ];
    // Variable butterfly click schedule (~14 CPS across 30 ticks = 21 clicks, irregular gaps 1/2/3 ticks
    // with varied intra-tick sub-jitter -> high Shannon entropy > 1.0 bit, std_dev >> 1.5ms!).
    let click_ticks: [usize; 21] = [
        0, 1, 3, 4, 5, 7, 9, 10, 11, 13, 14, 16, 17, 19, 20, 22, 24, 25, 26, 28, 29,
    ];
    let sleep_pattern_ms: [u64; 6] = [51, 56, 52, 59, 53, 55];

    for (label, client, uuid) in [
        ("1.8.9 quantized aim + butterfly PvP", &mut c18, u18),
        ("26.4.1 quantized aim + butterfly PvP", &mut c264, u264),
    ] {
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(30.5, 4.0, 20.5, 0.0, 2.1, true),
        )
        .await?;

        let mut yaw_px: i32 = 0;
        let mut pitch_px: i32 = 14; // 14 * 0.15 = 2.10°
        for tick in 0..30_usize {
            let (dx_px, dy_px) = mouse_steps[tick % mouse_steps.len()];
            yaw_px = (yaw_px + dx_px).clamp(-18, 18); // ±2.7°
            pitch_px = (pitch_px + dy_px).clamp(-8, 40); // [-1.2°, +6.0°]
            let yaw = (yaw_px as f32) * VANILLA_GCD_DEG;
            let pitch = (pitch_px as f32) * VANILLA_GCD_DEG;

            // Vanilla action-before-movement ordering (`UseEntity` + paired `Animation`, then `Look`)
            if click_ticks.contains(&tick) {
                client
                    .send_use_entity(e_vic, UseEntityAction::Attack)
                    .await?;
                client.send_animation().await?;
            }
            client.send_look(yaw, pitch, true).await?;
            tokio::time::sleep(Duration::from_millis(
                sleep_pattern_ms[tick % sleep_pattern_ms.len()],
            ))
            .await;
        }
        assert_zero_violations(&v_log, uuid, label);
    }

    // --- 4.6 Legitimate grounded Stone mining with Iron Pickaxe (1.8.9, 1.21.4, 26.4.1) ---
    // Stone (hardness 1.5) + Iron Pickaxe (257, speed 6.0): exact vanilla = 8 ticks (350ms elapsed).
    let mut mining_clients = [
        ("1.8.9", &mut c18, u18, stone_positions[0], bed_positions[0]),
        ("1.21.4", &mut c121, u121, stone_positions[1], bed_positions[1]),
        ("26.4.1", &mut c264, u264, stone_positions[2], bed_positions[2]),
    ];
    for (ver_label, client, uuid, stone_pos, bed_pos) in &mut mining_clients {
        let sx = f64::from(stone_pos.x) + 0.5;
        let sz = f64::from(stone_pos.z) - 1.5;
        teleport_ground_active(
            client,
            &handle,
            *uuid,
            Location::new(sx, 4.0, sz, 0.0, 25.0, true),
        )
        .await?;
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(257, 1, 0)));
        let _ = client.collect_for(Duration::from_millis(30), true).await?;

        client.send_digging(DIG_START, *stone_pos, 2).await?;
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            client.send_player_on_ground(true).await?;
        }
        client.send_digging(DIG_FINISH, *stone_pos, 2).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;

        let after_stone = server.world().get_block(*stone_pos);
        if after_stone != BlockState::AIR {
            bail!(
                "[{ver_label} legit stone mining] expected Stone at {stone_pos:?} to break to AIR, got {after_stone:?}"
            );
        }
        assert_zero_violations(&v_log, *uuid, &format!("{ver_label} legit Iron Pickaxe Stone mining"));

        // --- 4.7 Legitimate exposed Bed break while facing the bed directly ---
        let bx = f64::from(bed_pos.x) + 0.5;
        let bz = f64::from(bed_pos.z) - 1.5;
        teleport_ground_active(
            client,
            &handle,
            *uuid,
            Location::new(bx, 4.0, bz, 0.0, 35.0, true),
        )
        .await?;

        // Bed (hardness 0.2) exact vanilla = 6 ticks (250ms elapsed).
        client.send_digging(DIG_START, *bed_pos, 2).await?;
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            client.send_player_on_ground(true).await?;
        }
        client.send_digging(DIG_FINISH, *bed_pos, 2).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;

        let after_bed = server.world().get_block(*bed_pos);
        if after_bed != BlockState::AIR {
            bail!(
                "[{ver_label} legit exposed Bed break] expected Bed at {bed_pos:?} to break to AIR, got {after_bed:?}"
            );
        }
        assert_zero_violations(&v_log, *uuid, &format!("{ver_label} legit exposed Bed break"));
    }

    assert_all_zero_violations(&v_log, "anticheat_v2_zero_fp_multiversion_gameplay_e2e");

    c18.disconnect().await?;
    c121.disconnect().await?;
    c264.disconnect().await?;
    c_vic.disconnect().await?;
    server.shutdown();
    Ok(())
}
