//! Comprehensive live-TCP End-to-End anti-cheat strictness & zero false-positive verification.
//!
//! All tests run against a REAL live-TCP `a05777MC` server with `AnticheatConfig::default()`
//! (ZERO loosened thresholds, ZERO bypass permissions on test players) across Minecraft
//! `1.8.9`, `1.12.2`, `1.16.5` (proto 754), `1.20.4`, `1.21.4`, `1.21.5`, `1.21.11`, `26.3`, `26.4`.

use anyhow::Context;
use a05777mc_anticheat::CheckType;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, BlockPlaceEvent, DamageCause, EventPriority,
    PlayerDamageEvent, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{EntityActionKind, PlayClientbound, UseEntityAction};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, EntityId, ItemStack, Location, PlayerAbilities,
    ServerConfig,
};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Clone, Debug)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

#[derive(Clone, Debug)]
struct PunishRecord {
    uuid: Uuid,
    check_name: String,
    action: String,
    vl: f64,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;
type PunishLog = Arc<Mutex<Vec<PunishRecord>>>;

fn start_default_ac_server(pvp: bool) -> anyhow::Result<(RunningServer, ViolationLog, PunishLog)> {
    let mut cfg = ServerConfig {
        anticheat: AnticheatConfig::default(),
        ..Default::default()
    };
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 4;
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
    let p_log: PunishLog = Arc::new(Mutex::new(Vec::new()));

    {
        let log = Arc::clone(&v_log);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "ac-comprehensive-test",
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
    {
        let log = Arc::clone(&p_log);
        server
            .plugin_events()
            .register::<AnticheatPunishEvent, _>(
                "ac-comprehensive-test",
                EventPriority::Monitor,
                move |ev| {
                    log.lock().unwrap().push(PunishRecord {
                        uuid: ev.uuid,
                        check_name: ev.check_name.clone(),
                        action: ev.action.clone(),
                        vl: ev.vl,
                    });
                },
            );
    }

    Ok((server, v_log, p_log))
}

async fn login_active(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
    handle: &Arc<dyn ServerHandle>,
) -> anyhow::Result<(MockMcClient, Uuid, EntityId)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, _) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await
        .with_context(|| format!("login_active({name}, {ver}) waiting for join finish"))?;

    let uuid = client.uuid().expect("logged-in player UUID");
    let mut eid = None;
    for _ in 0..30 {
        if let Some(snap) = handle.get_player(uuid) {
            eid = Some(snap.entity_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let eid = eid.with_context(|| format!("player snapshot missing for {name}"))?;

    // Confirm initial spawn position and wait for 5-tick join exemption to expire completely
    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    let _ = client.collect_for(Duration::from_millis(370), true).await?;
    Ok((client, uuid, eid))
}

/// Teleports a player to a ground location, confirms the teleport, waits out the post-confirm
/// 1-tick grace, and sends one clean stationary tick so anticheat is 100% active (zero grace).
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

    // Confirm teleport coordinates (clears pending_teleport, shrinks movement_exempt_ticks to <= 1)
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    let _ = client.collect_for(Duration::from_millis(120), true).await?;
    // Establish a clean, active non-exempt baseline tick ~55ms before test traffic starts
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    let _ = client.collect_for(Duration::from_millis(55), true).await?;
    Ok(())
}

/// Teleports a player to a mid-air location, confirms the teleport, and waits out grace
/// without sending an illegal zero-dy mid-air packet.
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
    let _ = client.collect_for(Duration::from_millis(120), true).await?;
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

fn assert_zero_violations(log: &ViolationLog, uuid: Uuid, label: &str) {
    let recs = violations_for(log, uuid);
    assert!(
        recs.is_empty(),
        "[{label}] legitimate player triggered false-positive anticheat violation(s): {recs:#?}"
    );
}

fn assert_all_zero_violations(log: &ViolationLog, label: &str) {
    let recs = log.lock().unwrap().clone();
    assert!(
        recs.is_empty(),
        "[{label}] unexpected false-positive anticheat violation(s): {recs:#?}"
    );
}

#[allow(clippy::too_many_arguments)]
fn fill_blocks(
    world: &Arc<a05777mc_world::World>,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    z0: i32,
    z1: i32,
    state: BlockState,
) {
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                world.set_block(BlockPos::new(x, y, z), state);
            }
        }
    }
}

/// Simulates exact vanilla MCP chained sprint-jumping (straight or 45° strafe) on a flat floor.
/// Includes exact `0.42` takeoff, `0.20` sprint-jump impulse, `0.13` ground sprint accel,
/// `0.026` air sprint accel, `0.546` ground drag, `0.91` air drag, landing-tick `0.91` carryover
/// (`0.66+` b/t on chained jump), and `(vy - 0.08) * 0.98` gravity with protocol-accurate zero clamp.
#[allow(clippy::too_many_arguments)]
async fn run_chained_sprint_jumps(
    client: &mut MockMcClient,
    start_x: f64,
    floor_y: f64,
    start_z: f64,
    yaw_deg: f32,
    strafe_45: bool,
    jumps: usize,
    zero_clamp: f64,
) -> anyhow::Result<(f64, f64)> {
    let yaw_rad = (yaw_deg as f64).to_radians();
    let look_x = -yaw_rad.sin();
    let look_z = yaw_rad.cos();
    let dir_rad = ((yaw_deg as f64) + if strafe_45 { 45.0 } else { 0.0 }).to_radians();
    let dir_x = -dir_rad.sin();
    let dir_z = dir_rad.cos();

    let mut x = start_x;
    let mut y = floor_y;
    let mut z = start_z;
    let mut vx = 0.0_f64;
    let mut vz = 0.0_f64;

    // 3 ground sprint build-up ticks
    for _ in 0..3 {
        let accel = if strafe_45 { 0.13 } else { 0.13 * 0.98 };
        vx += dir_x * accel;
        vz += dir_z * accel;
        x += vx;
        z += vz;
        vx *= 0.546;
        vz *= 0.546;
        client
            .send_position_and_look(x, y, z, yaw_deg, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
    }

    for _ in 0..jumps {
        // Takeoff tick (on_ground was true before moveEntity -> `0.20` sprint-jump boost along
        // `yaw_deg` + `moveFlying` ground accel along `yaw + 45°` when 45° strafing).
        let accel = if strafe_45 { 0.13 } else { 0.13 * 0.98 };
        vx += look_x * 0.20 + dir_x * accel;
        vz += look_z * 0.20 + dir_z * accel;
        let mut vy = 0.42_f64;

        x += vx;
        y += vy;
        z += vz;
        let mut on_ground = false;

        // End of takeoff tick: ground drag 0.546 (MCP uses pre-moveEntity onGround) & gravity
        vx *= 0.546;
        vz *= 0.546;
        vy = (vy - 0.08) * 0.98;

        client
            .send_position_and_look(x, y, z, yaw_deg, 0.0, false)
            .await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;

        // Air ticks until landing back on floor_y
        while !on_ground {
            if vx.abs() < zero_clamp {
                vx = 0.0;
            }
            if vy.abs() < zero_clamp {
                vy = 0.0;
            }
            if vz.abs() < zero_clamp {
                vz = 0.0;
            }

            let air_accel = if strafe_45 { 0.026 } else { 0.026 * 0.98 };
            vx += dir_x * air_accel;
            vz += dir_z * air_accel;

            x += vx;
            z += vz;
            if y + vy <= floor_y {
                y = floor_y;
                vy = 0.0;
                on_ground = true;
            } else {
                y += vy;
                vy = (vy - 0.08) * 0.98;
            }

            // MCP landing tick still applies 0.91 air friction (pre-moveEntity onGround was false!)
            vx *= 0.91;
            vz *= 0.91;

            client
                .send_position_and_look(x, y, z, yaw_deg, 0.0, on_ground)
                .await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
    }

    // Decelerate cleanly on ground to rest so back-to-back calls start from `v == 0`.
    for _ in 0..6 {
        if vx.abs() < zero_clamp {
            vx = 0.0;
        }
        if vz.abs() < zero_clamp {
            vz = 0.0;
        }
        x += vx;
        z += vz;
        vx *= 0.546;
        vz *= 0.546;
        client
            .send_position_and_look(x, y, z, yaw_deg, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
    }

    Ok((x, z))
}

// ============================================================================
// TEST 1: Legitimate Movement Physics — Zero False Positives (Multi-Version)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_legit_movement_physics_zero_fp_multiversion_e2e() -> anyhow::Result<()> {
    let (server, v_log, _p_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    // Cancel block placement at (30, 3, 0) for Scenario 12 (ghost-block rollback test)
    let cancelled_place_pos = BlockPos::new(30, 3, 0);
    server
        .plugin_events()
        .register::<BlockPlaceEvent, _>("ghost-cancel", EventPriority::Normal, move |ev| {
            if ev.pos == cancelled_place_pos {
                ev.cancelled = true;
            }
        });

    let (mut p_189, u_189, eid_189) =
        login_active(addr, ProtocolVersion::V1_8_9, "Legit189", &handle).await?;
    let (mut p_112, u_112, _eid_112) =
        login_active(addr, ProtocolVersion::V1_12_2, "Legit112", &handle).await?;
    let (mut p_116, u_116, eid_116) =
        login_active(addr, ProtocolVersion::V1_16_4, "Legit1165", &handle).await?;
    let (mut p_120, u_120, eid_120) =
        login_active(addr, ProtocolVersion::V1_20_4, "Legit1204", &handle).await?;
    let (mut p_121, u_121, eid_121) =
        login_active(addr, ProtocolVersion::V1_21_4, "Legit1214", &handle).await?;
    let (mut p_1215, u_1215, eid_1215) =
        login_active(addr, ProtocolVersion::V1_21_5, "Legit1215", &handle).await?;

    // ------------------------------------------------------------------------
    // 1. Flat chained sprint-jump & 45° strafe sprint-jump on 1.8.9 and 1.21.4
    // ------------------------------------------------------------------------
    for (client, uuid, eid, zero_clamp, z_lane, label) in [
        (&mut p_189, u_189, eid_189, 0.005, -20.5, "1.8.9"),
        (&mut p_121, u_121, eid_121, 0.003, -24.5, "1.21.4"),
    ] {
        let start = Location::new(0.5, 4.0, z_lane, -90.0, 0.0, true);
        teleport_ground_active(client, &handle, uuid, start).await?;
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;

        // Straight chained sprint-jump (3 jumps, including 0.66+ landing carryover)
        let (x_after, z_after) =
            run_chained_sprint_jumps(client, 0.5, 4.0, z_lane, -90.0, false, 3, zero_clamp)
                .await?;

        // 45° strafe chained sprint-jump (2 jumps)
        let _ = run_chained_sprint_jumps(
            client, x_after, 4.0, z_after, -90.0, true, 2, zero_clamp,
        )
        .await?;

        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        assert_zero_violations(&v_log, uuid, &format!("Scenario 1 sprint-jump ({label})"));
    }

    // ------------------------------------------------------------------------
    // 2. Sprint-jumping flush beside a vertical stone wall (X1 side-wall fix)
    //    AND over carpets (171), bottom slabs (44:0), beds (26:0), stairs (53:0)
    // ------------------------------------------------------------------------
    // Build a 4-block high solid stone wall at z = -10, x = -2..=25
    fill_blocks(&world, -2, 25, 4, 7, -10, -10, BlockState::new(1, 0));
    // Flush beside the wall: player half-width is 0.30, so z = -10.300 touches z = -10!
    teleport_ground_active(
        &mut p_189,
        &handle,
        u_189,
        Location::new(0.5, 4.0, -10.30, -90.0, 0.0, true),
    )
    .await?;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    let _ = run_chained_sprint_jumps(&mut p_189, 0.5, 4.0, -10.30, -90.0, false, 2, 0.005).await?;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StopSprinting, 0)
        .await?;
    assert_zero_violations(&v_log, u_189, "Scenario 2a flush side-wall sprint-jump");

    // Partial-block runway along x = 0..=12 at z = -14
    world.set_block(BlockPos::new(1, 4, -14), BlockState::new(171, 0)); // Carpet (top 4.0625)
    world.set_block(BlockPos::new(2, 4, -14), BlockState::new(171, 0));
    world.set_block(BlockPos::new(3, 4, -14), BlockState::new(44, 0)); // Bottom Stone Slab (top 4.5)
    world.set_block(BlockPos::new(4, 4, -14), BlockState::new(44, 0));
    world.set_block(BlockPos::new(5, 4, -14), BlockState::new(26, 0)); // Bed (top 4.5625)
    world.set_block(BlockPos::new(6, 4, -14), BlockState::new(26, 8));
    world.set_block(BlockPos::new(7, 4, -14), BlockState::new(53, 0)); // Oak Stairs (0.5 / 1.0)
    world.set_block(BlockPos::new(8, 4, -14), BlockState::new(1, 0)); // Stone landing at y=5.0

    teleport_ground_active(
        &mut p_121,
        &handle,
        u_121,
        Location::new(0.5, 4.0, -13.5, -90.0, 0.0, true),
    )
    .await?;
    // Genuine vanilla walking physics (`accel = 0.098`, `drag = 0.546`) stepping seamlessly
    // across carpet (4.0625) -> bottom slab (4.5) -> bed (4.5625) -> stairs (4.5/5.0) -> stone (5.0).
    let runway_surface_y = |px: f64| -> f64 {
        let xmin = px - 0.3;
        let xmax = px + 0.3;
        let mut h = 4.0_f64;
        if xmax > 1.0 && xmin < 3.0 {
            h = h.max(4.0625);
        }
        if xmax > 3.0 && xmin < 5.0 {
            h = h.max(4.5);
        }
        if xmax > 5.0 && xmin < 7.0 {
            h = h.max(4.5625);
        }
        if xmax > 7.0 && xmin < 8.0 {
            h = h.max(4.5);
        }
        if xmax > 7.5 && xmin < 9.0 {
            h = h.max(5.0);
        }
        h
    };
    let mut rx = 0.5_f64;
    let mut rvx = 0.0_f64;
    while rx < 8.3 {
        rvx += 0.098;
        rx += rvx;
        rvx *= 0.546;
        let py = runway_surface_y(rx);
        p_121.send_position(rx, py, -13.5, true).await?;
        let _ = p_121.collect_for(Duration::from_millis(52), true).await?;
    }
    assert_zero_violations(&v_log, u_121, "Scenario 2b partial-block runway");

    // ------------------------------------------------------------------------
    // 3. Walking/sprinting up a stone/oak staircase with 35–42ms TCP jitter
    // ------------------------------------------------------------------------
    // Build a 6-block rising staircase along x = 1..=6 at z = -6 (y = 4..=9)
    for i in 0..6 {
        let bx = 1 + i;
        let by = 4 + i;
        for fill_y in 4..by {
            world.set_block(BlockPos::new(bx, fill_y, -6), BlockState::new(1, 0));
        }
        let stair_id = if i % 2 == 0 { 53 } else { 67 }; // oak stairs / stone stairs
        world.set_block(BlockPos::new(bx, by, -6), BlockState::new(stair_id, 0));
    }
    teleport_ground_active(
        &mut p_120,
        &handle,
        u_120,
        Location::new(0.5, 4.0, -5.5, -90.0, 0.0, true),
    )
    .await?;
    // Exact vanilla sprint (`accel = 0.13 * 0.98`, ground drag `0.546`) up stairs with 36-41ms TCP
    // jitter between consecutive +0.5 step-ups (paired with 58-61ms compensating intervals so
    // average rate stays ~49ms while back-to-back step-ups arrive <45ms apart).
    p_120
        .send_entity_action(eid_120, EntityActionKind::StartSprinting, 0)
        .await?;
    let stair_sleeps = [
        60u64, 60, 38, 38, 60, 60, 39, 60, 58, 37, 38, 61, 59, 40, 60, 36, 60, 41, 60, 58, 52, 52,
        52, 52,
    ];
    let mut sx = 0.5_f64;
    let mut svx = 0.0_f64;
    for &sleep_ms in &stair_sleeps {
        svx += 0.13 * 0.98;
        sx += svx;
        svx *= 0.546;
        let mut sy = 4.0_f64;
        for i in 0..6 {
            let bx = (1 + i) as f64;
            let by = (4 + i) as f64;
            if sx + 0.3 > bx && sx - 0.3 < bx + 1.0 {
                sy = sy.max(by + 0.5);
            }
            if sx + 0.3 > bx + 0.5 && sx - 0.3 < bx + 1.0 {
                sy = sy.max(by + 1.0);
            }
        }
        p_120.send_position(sx, sy, -5.5, true).await?;
        let _ = p_120.collect_for(Duration::from_millis(sleep_ms), true).await?;
        if sx >= 6.2 {
            break;
        }
    }
    p_120
        .send_entity_action(eid_120, EntityActionKind::StopSprinting, 0)
        .await?;
    assert_zero_violations(&v_log, u_120, "Scenario 3 staircase with 35-42ms TCP jitter");

    // ------------------------------------------------------------------------
    // 4. Mid-air Shift edge-catch landing (6+ air ticks sneaking before landing)
    // ------------------------------------------------------------------------
    // Two bridge islands at y = 12 (floor at y = 11), gap x = 1..2
    fill_blocks(&world, -1, 0, 11, 11, 20, 20, BlockState::new(35, 0));
    fill_blocks(&world, 3, 6, 11, 11, 20, 20, BlockState::new(35, 0));
    teleport_ground_active(
        &mut p_1215,
        &handle,
        u_1215,
        Location::new(-0.5, 12.0, 20.5, -90.0, 0.0, true),
    )
    .await?;
    // Build genuine vanilla sprint momentum on island x=-1..=0, jump at x≈0.58, then hold Shift mid-air
    p_1215
        .send_entity_action(eid_1215, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut mx = -0.5_f64;
    let mut my = 12.0_f64;
    let mut m_vx = 0.0_f64;
    for _ in 0..5 {
        m_vx += 0.13 * 0.98;
        mx += m_vx;
        m_vx *= 0.546;
        p_1215.send_position(mx, my, 20.5, true).await?;
        let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;
    }
    // Sprint-jump takeoff tick
    let mut mvy = 0.42_f64;
    m_vx += 0.20 + 0.13 * 0.98;
    mx += m_vx;
    my += mvy;
    m_vx *= 0.546;
    mvy = (mvy - 0.08) * 0.98;
    p_1215.send_position(mx, my, 20.5, false).await?;
    let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;

    // Immediately press Shift (stop sprinting + start sneaking) mid-air for 10+ air ticks until landing
    p_1215
        .send_entity_action(eid_1215, EntityActionKind::StopSprinting, 0)
        .await?;
    p_1215
        .send_entity_action(eid_1215, EntityActionKind::StartSneaking, 0)
        .await?;
    loop {
        if mvy.abs() < 0.003 {
            mvy = 0.0;
        }
        m_vx += 0.02 * 0.98 * 0.3;
        mx += m_vx;
        if my + mvy <= 12.0 {
            my = 12.0;
            m_vx *= 0.91;
            p_1215.send_position(mx, my, 20.5, true).await?;
            let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;
            break;
        } else {
            my += mvy;
            m_vx *= 0.91;
            mvy = (mvy - 0.08) * 0.98;
            p_1215.send_position(mx, my, 20.5, false).await?;
            let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;
        }
    }
    assert!(
        (3.0..=6.5).contains(&mx),
        "mid-air shift edge-catch should land on island x=3..=6, got mx={mx:.3}"
    );
    // Landing carryover tick + 4 normal vanilla sneak walk ticks (accel=0.0294, drag=0.546)
    for _ in 0..5 {
        m_vx += 0.1 * 0.98 * 0.3;
        mx += m_vx;
        m_vx *= 0.546;
        p_1215.send_position(mx, 12.0, 20.5, true).await?;
        let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;
    }
    p_1215
        .send_entity_action(eid_1215, EntityActionKind::StopSneaking, 0)
        .await?;
    assert_zero_violations(&v_log, u_1215, "Scenario 4 mid-air Shift edge-catch");

    // ------------------------------------------------------------------------
    // 5. Cobweb entry + Water splash + Packed Ice 11-air-tick jump + 2-block head-hitter
    // ------------------------------------------------------------------------
    // 5a: Sprinting into Cobweb (30) at (2, 4, 24)
    world.set_block(BlockPos::new(2, 4, 24), BlockState::new(30, 0));
    world.set_block(BlockPos::new(3, 4, 24), BlockState::new(30, 0));
    teleport_ground_active(
        &mut p_189,
        &handle,
        u_189,
        Location::new(0.5, 4.0, 24.5, -90.0, 0.0, true),
    )
    .await?;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut cx = 0.5_f64;
    let mut cvx = 0.0_f64;
    // Exact vanilla sprint approach + entry tick into cobweb (`doBlockCollisions` runs post-move)
    while cx + 0.299 < 2.0 {
        cvx += 0.13 * 0.98;
        cx += cvx;
        cvx *= 0.546;
        p_189.send_position(cx, 4.0, 24.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    // 4 ticks inside cobweb (`* 0.25` horizontal displacement, `vx` reset to 0 after each cobweb tick)
    for _ in 0..4 {
        cvx += 0.13 * 0.98;
        cx += cvx * 0.25;
        cvx = 0.0;
        p_189.send_position(cx, 4.0, 24.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    p_189
        .send_entity_action(eid_189, EntityActionKind::StopSprinting, 0)
        .await?;
    assert_zero_violations(&v_log, u_189, "Scenario 5a sprinting into Cobweb");

    // 5b: Sprint-jumping into Water (9) pool at x = 3..=7, y = 3..=4, z = 28
    fill_blocks(&world, 3, 7, 3, 4, 28, 28, BlockState::new(9, 0));
    teleport_ground_active(
        &mut p_189,
        &handle,
        u_189,
        Location::new(0.5, 4.0, 28.5, -90.0, 0.0, true),
    )
    .await?;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut wx = 0.5_f64;
    let mut wy = 4.0_f64;
    let mut wvx = 0.0_f64;
    for _ in 0..4 {
        wvx += 0.13 * 0.98;
        wx += wvx;
        wvx *= 0.546;
        p_189.send_position(wx, wy, 28.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    // Sprint-jump takeoff toward water pool at x = 3..=7
    let mut wvy = 0.42_f64;
    wvx += 0.20 + 0.13 * 0.98;
    wx += wvx;
    wy += wvy;
    wvx *= 0.546;
    wvy = (wvy - 0.08) * 0.98;
    p_189.send_position(wx, wy, 28.5, false).await?;
    let _ = p_189.collect_for(Duration::from_millis(52), true).await?;

    let mut splashed_in_water = false;
    for _ in 0..12 {
        // Match vanilla `World::handleMaterialAcceleration` (`0.4000000059604645` vertical AABB
        // contraction against water block top `4.888` at y=4) so water drag starts when truly submerged.
        let in_water = wx + 0.299 >= 3.0 && wx - 0.299 < 8.0 && wy + 0.401 < 4.888;
        if in_water {
            splashed_in_water = true;
            wvx += 0.02 * 0.98;
            wx += wvx;
            let next_wy = wy + wvy;
            let on_floor = next_wy <= 3.0;
            if on_floor {
                wy = 3.0;
                wvy = -0.02;
            } else {
                wy = next_wy;
                wvy = wvy * 0.80 - 0.02;
            }
            wvx *= 0.80;
            p_189.send_position(wx, wy, 28.5, on_floor).await?;
        } else {
            if wvy.abs() < 0.005 {
                wvy = 0.0;
            }
            wvx += 0.026 * 0.98;
            wx += wvx;
            wy += wvy;
            wvx *= 0.91;
            wvy = (wvy - 0.08) * 0.98;
            p_189.send_position(wx, wy, 28.5, false).await?;
        }
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    assert!(splashed_in_water, "expected sprint-jump to splash into water pool");
    p_189
        .send_entity_action(eid_189, EntityActionKind::StopSprinting, 0)
        .await?;
    assert_zero_violations(&v_log, u_189, "Scenario 5b sprint-jump into Water");

    // 5c: Jumping off Packed Ice (174) across 11 air ticks
    fill_blocks(&world, 0, 8, 3, 3, 32, 32, BlockState::new(174, 0));
    fill_blocks(&world, 9, 20, 3, 3, 32, 32, BlockState::new(1, 0)); // regular stone after ice edge
    teleport_ground_active(
        &mut p_189,
        &handle,
        u_189,
        Location::new(0.5, 4.0, 32.5, -90.0, 0.0, true),
    )
    .await?;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    // Accelerate legitimately on packed ice (slip=0.98 -> pre_slip=0.8918) with a buildup sprint-jump
    // on ice, then chain a second sprint-jump right off the packed ice edge across 11 full air ticks!
    let ice_slip = 0.98_f64 * 0.91;
    let ice_sprint_accel = 0.13 * (0.16277136 / (ice_slip * ice_slip * ice_slip)) * 0.98;
    let mut ix = 0.5_f64;
    let mut ivx = 0.0_f64;
    for _ in 0..4 {
        ivx += ice_sprint_accel;
        ix += ivx;
        ivx *= ice_slip;
        p_189.send_position(ix, 4.0, 32.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    // Two chained sprint-jumps on packed ice (2nd jump launches off ice with ~0.52 takeoff, 11 air ticks)
    let mut air_ticks_flown = 0;
    for jump_idx in 0..2 {
        let mut iy = 4.0_f64;
        let mut ivy = 0.42_f64;
        ivx += 0.20 + ice_sprint_accel;
        ix += ivx;
        iy += ivy;
        ivx *= ice_slip;
        ivy = (ivy - 0.08) * 0.98;
        p_189.send_position(ix, iy, 32.5, false).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
        if jump_idx == 1 {
            air_ticks_flown = 1;
        }
        loop {
            if ivy.abs() < 0.005 {
                ivy = 0.0;
            }
            ivx += 0.026 * 0.98;
            ix += ivx;
            ivx *= 0.91;
            if iy + ivy <= 4.0 {
                iy = 4.0;
                p_189.send_position(ix, iy, 32.5, true).await?;
                let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
                break;
            } else {
                iy += ivy;
                ivy = (ivy - 0.08) * 0.98;
                if jump_idx == 1 {
                    air_ticks_flown += 1;
                }
                p_189.send_position(ix, iy, 32.5, false).await?;
                let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
            }
        }
    }
    p_189
        .send_entity_action(eid_189, EntityActionKind::StopSprinting, 0)
        .await?;
    assert!(
        air_ticks_flown >= 11,
        "expected >= 11 air ticks off packed ice, got {air_ticks_flown}"
    );
    assert_zero_violations(&v_log, u_189, "Scenario 5c Packed Ice 11-air-tick jump");

    // 5d: 2-block ceiling head-hitter (floor y = 3, solid stone ceiling at y = 6)
    fill_blocks(&world, 0, 20, 6, 6, 36, 36, BlockState::new(1, 0));
    teleport_ground_active(
        &mut p_189,
        &handle,
        u_189,
        Location::new(0.5, 4.0, 36.5, -90.0, 0.0, true),
    )
    .await?;
    p_189
        .send_entity_action(eid_189, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut hx = 0.5_f64;
    let mut hvx = 0.0_f64;
    for _ in 0..3 {
        hvx += 0.13 * 0.98;
        hx += hvx;
        hvx *= 0.546;
        p_189.send_position(hx, 4.0, 36.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    for _ in 0..4 {
        // Jump hits ceiling at y = 4.20 (6.0 - 1.8), naturally chaining up to ~0.65 b/t!
        hvx += 0.20 + 0.13 * 0.98;
        hx += hvx;
        hvx *= 0.546;
        p_189.send_position(hx, 4.20, 36.5, false).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
        // Post-ceiling fall: motionY clamped to 0 -> -0.0784
        hvx += 0.026 * 0.98;
        hx += hvx;
        hvx *= 0.91;
        p_189.send_position(hx, 4.1216, 36.5, false).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
        // Land back on y = 4.0 (pre-move was_on_ground=false -> 0.91 air friction!)
        hvx += 0.026 * 0.98;
        hx += hvx;
        hvx *= 0.91;
        p_189.send_position(hx, 4.0, 36.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
    }
    p_189
        .send_entity_action(eid_189, EntityActionKind::StopSprinting, 0)
        .await?;
    assert_zero_violations(&v_log, u_189, "Scenario 5d 2-block ceiling head-hitter");

    // ------------------------------------------------------------------------
    // 6. 1.12.2 & 1.21.4 Bed Bounce (fall 5 blocks onto Bed -> 0.66x bounce -> gravity)
    // ------------------------------------------------------------------------
    world.set_block(BlockPos::new(10, 4, 40), BlockState::new(26, 0));
    world.set_block(BlockPos::new(11, 4, 40), BlockState::new(26, 8));
    let bed_top = 4.5625;

    for (client, uuid, zero_clamp, label) in [
        (&mut p_112, u_112, 0.003, "1.12.2"),
        (&mut p_121, u_121, 0.003, "1.21.4"),
    ] {
        teleport_air_active(
            client,
            &handle,
            uuid,
            Location::new(10.5, bed_top + 5.0, 40.5, 0.0, 0.0, false),
        )
        .await?;

        // Fall 5 blocks with vanilla gravity onto bed top (4.5625)
        let mut by = bed_top + 5.0;
        let mut bvy = 0.0_f64;
        let impact_vy;
        loop {
            bvy = (bvy - 0.08) * 0.9800000190734863;
            if by + bvy <= bed_top {
                impact_vy = bvy;
                by = bed_top;
                client.send_position(10.5, by, 40.5, true).await?;
                let _ = client.collect_for(Duration::from_millis(52), true).await?;
                break;
            }
            by += bvy;
            client.send_position(10.5, by, 40.5, false).await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }

        // Exact vanilla 1.12+ Bed bounce: `vy = -impact_vy * 0.66`, then end-of-tick gravity
        bvy = (-impact_vy * 0.66 - 0.08) * 0.9800000190734863;
        loop {
            if bvy.abs() < zero_clamp {
                bvy = 0.0;
            }
            if by + bvy <= bed_top && bvy < 0.0 {
                by = bed_top;
                client.send_position(10.5, by, 40.5, true).await?;
                let _ = client.collect_for(Duration::from_millis(52), true).await?;
                break;
            }
            by += bvy;
            bvy = (bvy - 0.08) * 0.9800000190734863;
            client.send_position(10.5, by, 40.5, false).await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        assert_zero_violations(&v_log, uuid, &format!("Scenario 6 Bed Bounce ({label})"));
    }

    // ------------------------------------------------------------------------
    // 7. 1.21.4 (>= 755) Duplicate PosRot while jumping/falling (fireball right-click mid-air)
    // ------------------------------------------------------------------------
    teleport_ground_active(
        &mut p_121,
        &handle,
        u_121,
        Location::new(-20.5, 4.0, 40.5, 0.0, 0.0, true),
    )
    .await?;
    let mut jy = 4.0_f64;
    let mut jvy = 0.42_f64;
    let mut jtick = 0;
    loop {
        if jvy.abs() < 0.003 {
            jvy = 0.0;
        }
        let landed = jy + jvy <= 4.0 && jtick > 0;
        if landed {
            jy = 4.0;
        } else {
            jy += jvy;
            jvy = (jvy - 0.08) * 0.98;
        }
        p_121
            .send_position_and_look(-20.5, jy, 40.5, 10.0, 25.0, landed)
            .await?;

        // Emit vanilla 1.17+ duplicate PosRot + UseItem mid-air on both ascending (tick 2) & falling (tick 8)
        if jtick == 2 || jtick == 8 {
            tokio::time::sleep(Duration::from_millis(8)).await;
            p_121
                .send_position_and_look(-20.5, jy, 40.5, 12.5, 28.0, false)
                .await?;
            p_121.send_use_item(None).await?;
            let _ = p_121.collect_for(Duration::from_millis(44), true).await?;
        } else {
            let _ = p_121.collect_for(Duration::from_millis(52), true).await?;
        }
        jtick += 1;
        if landed {
            break;
        }
    }
    assert_zero_violations(&v_log, u_121, "Scenario 7 1.21.4 mid-air duplicate PosRot");

    // ------------------------------------------------------------------------
    // 8. 1.16.5 & 1.21.4 Auto-crouch (1.5-block tunnel) & Swimming/Crawling (1.0-block tunnels)
    // ------------------------------------------------------------------------
    // 8a: 1.5-block tunnel (bottom slabs at y=4 -> feet at 4.5, solid stone ceiling at y=6 -> 1.5 clearance)
    fill_blocks(&world, 1, 5, 4, 4, 44, 44, BlockState::new(44, 0));
    fill_blocks(&world, 1, 5, 6, 6, 44, 44, BlockState::new(1, 0));
    for (client, uuid, label) in [(&mut p_116, u_116, "1.16.5"), (&mut p_121, u_121, "1.21.4")] {
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(0.5, 4.0, 44.5, -90.0, 0.0, true),
        )
        .await?;
        // Step onto slab at 4.5 and walk through 1.5-block tunnel WITHOUT holding Shift
        // (1.14+ auto-crouch pose activates `0.3x` `isMovingSlowly` once under the ceiling).
        let mut tx = 0.5_f64;
        let mut tvx = 0.0_f64;
        for _ in 0..24 {
            let under_ceiling = tx + 0.26 > 1.0 && tx - 0.26 < 6.0;
            tvx += if under_ceiling { 0.1 * 0.98 * 0.3 } else { 0.1 * 0.98 };
            tx += tvx;
            tvx *= 0.546;
            let ty = if tx + 0.3 > 1.0 && tx - 0.3 < 6.0 {
                4.5
            } else {
                4.0
            };
            client.send_position(tx, ty, 44.5, true).await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        assert_zero_violations(&v_log, uuid, &format!("Scenario 8a 1.5-block auto-crouch ({label})"));
    }

    // 8b: 1.0-block water swimming tunnel (water at y=4, solid stone ceiling at y=5)
    fill_blocks(&world, 0, 6, 4, 4, 48, 48, BlockState::new(9, 0));
    fill_blocks(&world, 1, 5, 5, 5, 48, 48, BlockState::new(1, 0));
    for (client, uuid, eid, label) in [
        (&mut p_116, u_116, eid_116, "1.16.5"),
        (&mut p_121, u_121, eid_121, "1.21.4"),
    ] {
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(0.5, 4.0, 48.5, -90.0, 0.0, false),
        )
        .await?;
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        let mut tx = 0.5_f64;
        let mut tvx = 0.0_f64;
        for _ in 0..24 {
            tvx += 0.02 * 0.98;
            tx += tvx;
            tvx *= 0.9;
            client.send_position(tx, 4.0, 48.5, false).await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        assert_zero_violations(
            &v_log,
            uuid,
            &format!("Scenario 8b 1.0-block water swimming tunnel ({label})"),
        );
    }

    // 8c: 1.0-block trapdoor crawling tunnel (top-half trapdoor at x=0,y=4 -> solid stone ceiling y=5 for x=1..=5)
    let mut deferred_fp_failures: Vec<String> = Vec::new();
    world.set_block(BlockPos::new(0, 4, 52), BlockState::new(96, 0x08)); // closed top-half trapdoor forcing crawl pose
    fill_blocks(&world, 1, 5, 5, 5, 52, 52, BlockState::new(1, 0));
    for (client, uuid, label) in [(&mut p_116, u_116, "1.16.5"), (&mut p_121, u_121, "1.21.4")] {
        let start_len = v_log.lock().unwrap().len();
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(0.5, 4.0, 52.5, -90.0, 0.0, true),
        )
        .await?;
        let mut tx = 0.5_f64;
        let mut tvx = 0.0_f64;
        for _ in 0..24 {
            // Vanilla 1.14+ trapdoor crawl uses `0.3x` `isMovingSlowly` scaling (`accel = 0.0294`)
            tvx += 0.1 * 0.98 * 0.3;
            tx += tvx;
            tvx *= 0.546;
            client.send_position(tx, 4.0, 52.5, true).await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        let new_recs: Vec<ViolationRecord> = v_log.lock().unwrap()[start_len..]
            .iter()
            .filter(|r| r.uuid == uuid)
            .cloned()
            .collect();
        if !new_recs.is_empty() {
            deferred_fp_failures.push(format!(
                "[Scenario 8c 1.0-block trapdoor crawling tunnel ({label})] {new_recs:#?}"
            ));
        }
        // Drain any setback teleport so client remains clean for subsequent scenarios
        let _ = client.collect_for(Duration::from_millis(80), true).await?;
    }

    // ------------------------------------------------------------------------
    // 9. Holding Space under a tight 1.8125-block ceiling (jump bonks ceiling at 4.20 -> lands 4.1875)
    // ------------------------------------------------------------------------
    // Closed bottom trapdoors (top 4.1875) + solid stone ceiling at y = 6 -> 1.8125-block gap
    fill_blocks(&world, 0, 8, 4, 4, 56, 56, BlockState::new(96, 0));
    fill_blocks(&world, 0, 8, 6, 6, 56, 56, BlockState::new(1, 0));
    let s9_start = v_log.lock().unwrap().len();
    teleport_ground_active(
        &mut p_189,
        &handle,
        u_189,
        Location::new(0.5, 4.1875, 56.5, -90.0, 0.0, true),
    )
    .await?;
    let mut s9_x = 0.5_f64;
    let mut s9_vx = 0.0_f64;
    for cycle in 0..5 {
        // Odd tick: jump from 4.1875 -> bonks stone ceiling at 6.0 - 1.8 = 4.20 (`on_ground = false`)
        s9_vx += 0.1 * 0.98;
        s9_x += s9_vx;
        s9_vx *= 0.546;
        p_189.send_position(s9_x, 4.20, 56.5, false).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
        // Even tick: post-ceiling `-0.0784` falls right back onto trapdoor `4.1875` (`on_ground = true`)
        s9_vx += 0.02 * 0.98;
        s9_x += s9_vx;
        s9_vx *= 0.91;
        p_189.send_position(s9_x, 4.1875, 56.5, true).await?;
        let _ = p_189.collect_for(Duration::from_millis(52), true).await?;
        let _ = cycle;
    }
    let s9_recs: Vec<ViolationRecord> = v_log.lock().unwrap()[s9_start..]
        .iter()
        .filter(|r| r.uuid == u_189)
        .cloned()
        .collect();
    if !s9_recs.is_empty() {
        deferred_fp_failures.push(format!(
            "[Scenario 9 Space under tight 1.8-block ceiling] {s9_recs:#?}"
        ));
    }

    // ------------------------------------------------------------------------
    // 10. 700ms Client GC Freeze Burst split across 2 server ticks -> 0 Timer FPs
    // ------------------------------------------------------------------------
    let s10_start = v_log.lock().unwrap().len();
    teleport_ground_active(
        &mut p_120,
        &handle,
        u_120,
        Location::new(-10.5, 4.0, 56.5, -90.0, 0.0, true),
    )
    .await?;
    let mut gcx = -10.5_f64;
    let mut gcvx = 0.0_f64;
    for _ in 0..4 {
        gcvx += 0.1 * 0.98;
        gcx += gcvx;
        gcvx *= 0.546;
        p_120.send_position(gcx, 4.0, 56.5, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    // 700ms client GC freeze silence
    tokio::time::sleep(Duration::from_millis(700)).await;
    // Burst 1: 6 packets back-to-back
    for _ in 0..6 {
        gcvx += 0.1 * 0.98;
        gcx += gcvx;
        gcvx *= 0.546;
        p_120.send_position(gcx, 4.0, 56.5, true).await?;
    }
    // Split across 2 server ticks (55ms)
    tokio::time::sleep(Duration::from_millis(55)).await;
    // Burst 2: 6 packets back-to-back
    for _ in 0..6 {
        gcvx += 0.1 * 0.98;
        gcx += gcvx;
        gcvx *= 0.546;
        p_120.send_position(gcx, 4.0, 56.5, true).await?;
    }
    // Resume steady 52ms packets
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        gcvx += 0.1 * 0.98;
        gcx += gcvx;
        gcvx *= 0.546;
        p_120.send_position(gcx, 4.0, 56.5, true).await?;
    }
    let s10_recs: Vec<ViolationRecord> = v_log.lock().unwrap()[s10_start..]
        .iter()
        .filter(|r| r.uuid == u_120)
        .cloned()
        .collect();
    if !s10_recs.is_empty() {
        deferred_fp_failures.push(format!(
            "[Scenario 10 700ms GC freeze burst across 2 ticks] {s10_recs:#?}"
        ));
    }

    // ------------------------------------------------------------------------
    // 11. Fake death respawn while having Speed II + Jump Boost V + Haste II
    // ------------------------------------------------------------------------
    let s11_start = v_log.lock().unwrap().len();
    handle.add_potion_effect(u_1215, 1, 1, 600); // Speed II
    handle.add_potion_effect(u_1215, 8, 4, 600); // Jump Boost V
    handle.add_potion_effect(u_1215, 3, 1, 600); // Haste II
    let _ = p_1215.collect_for(Duration::from_millis(100), true).await?;

    // Kill player via server damage -> fake death respawn clears all 3 effects + teleports to spawn
    handle.damage_player(u_1215, 25.0, None, DamageCause::Void);

    let mut removed_effects: HashSet<i8> = HashSet::new();
    let mut respawn_tp = false;
    p_1215
        .recv_until(Duration::from_secs(3), true, |pkt| {
            match pkt {
                PlayClientbound::RemoveEntityEffect {
                    entity_id,
                    effect_id,
                } if *entity_id == eid_1215 => {
                    removed_effects.insert(*effect_id);
                }
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (*x - 0.5).abs() < 0.25
                        && (*y - 4.0).abs() < 0.25
                        && (*z - 0.5).abs() < 0.25 =>
                {
                    respawn_tp = true;
                }
                _ => {}
            }
            (removed_effects.contains(&1)
                && removed_effects.contains(&8)
                && removed_effects.contains(&3)
                && respawn_tp)
                .then_some(())
        })
        .await
        .with_context(|| {
            format!("Scenario 11 missing RemoveEntityEffect or respawn TP; removed={removed_effects:?}")
        })?;

    // Confirm respawn teleport, settle, then walk & jump normally with exact vanilla physics
    p_1215
        .send_position_and_look(0.5, 4.0, 0.5, -90.0, 0.0, true)
        .await?;
    let _ = p_1215.collect_for(Duration::from_millis(120), true).await?;
    p_1215
        .send_position_and_look(0.5, 4.0, 0.5, -90.0, 0.0, true)
        .await?;
    let _ = p_1215.collect_for(Duration::from_millis(55), true).await?;

    let mut r_x = 0.5_f64;
    let mut r_vx = 0.0_f64;
    for _ in 0..6 {
        r_vx += 0.1 * 0.98;
        r_x += r_vx;
        r_vx *= 0.546;
        p_1215.send_position(r_x, 4.0, 0.5, true).await?;
        let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;
    }
    for _ in 0..6 {
        if r_vx.abs() < 0.003 {
            r_vx = 0.0;
        }
        r_x += r_vx;
        r_vx *= 0.546;
        p_1215.send_position(r_x, 4.0, 0.5, true).await?;
        let _ = p_1215.collect_for(Duration::from_millis(52), true).await?;
    }
    p_1215
        .send_entity_action(eid_1215, EntityActionKind::StartSprinting, 0)
        .await?;
    let _ = run_chained_sprint_jumps(&mut p_1215, r_x, 4.0, 0.5, -90.0, false, 1, 0.003).await?;
    p_1215
        .send_entity_action(eid_1215, EntityActionKind::StopSprinting, 0)
        .await?;
    let s11_recs: Vec<ViolationRecord> = v_log.lock().unwrap()[s11_start..]
        .iter()
        .filter(|r| r.uuid == u_1215)
        .cloned()
        .collect();
    if !s11_recs.is_empty() {
        deferred_fp_failures.push(format!(
            "[Scenario 11 post-fake-death normal walk & jump] {s11_recs:#?}"
        ));
    }

    // ------------------------------------------------------------------------
    // 12. Cancelled placement ghost-block rollback & 1.18+ out-of-range Y (256 / -1) rollback
    // ------------------------------------------------------------------------
    let s12_start = v_log.lock().unwrap().len();
    assert!(handle.set_player_slot(u_121, 36, Some(ItemStack::new(35, 64, 0))));
    p_121.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;

    // 12a: Out-of-range Y = 256 rollback on 1.21.4
    world.set_block(BlockPos::new(32, 255, 0), BlockState::new(1, 0));
    teleport_ground_active(
        &mut p_121,
        &handle,
        u_121,
        Location::new(32.5, 256.0, 0.5, 0.0, 80.0, true),
    )
    .await?;
    let _ = p_121.collect_for(Duration::from_millis(30), true).await?;
    p_121
        .place_block_at(BlockPos::new(32, 255, 0), 1, 35, 0)
        .await?;
    let (state_256, _) = p_121
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(32, 256, 0) => Some(*block_state),
            _ => None,
        })
        .await
        .context("Scenario 12a expected BlockChange(AIR) at y=256")?;
    assert!(state_256.is_air(), "expected AIR rollback at y=256, got {state_256:?}");

    // 12b: Out-of-range Y = -1 rollback on 1.21.4 (clicking bottom of bedrock at y=0)
    teleport_ground_active(
        &mut p_121,
        &handle,
        u_121,
        Location::new(32.5, 4.0, 0.5, 0.0, 80.0, true),
    )
    .await?;
    let _ = p_121.collect_for(Duration::from_millis(30), true).await?;
    p_121
        .place_block_at(BlockPos::new(32, 0, 0), 0, 35, 0)
        .await?;
    let (state_neg1, _) = p_121
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(32, -1, 0) => Some(*block_state),
            _ => None,
        })
        .await
        .context("Scenario 12b expected BlockChange(AIR) at y=-1")?;
    assert!(state_neg1.is_air(), "expected AIR rollback at y=-1, got {state_neg1:?}");

    // 12c: Cancelled placement at (30, 3, 0) -> stepping onto 1-tick ghost block causes 0 Fly/NoFall FPs
    world.set_block(BlockPos::new(29, 3, 0), BlockState::new(1, 0));
    world.set_block(BlockPos::new(30, 3, 0), BlockState::AIR);
    world.set_block(BlockPos::new(30, 2, 0), BlockState::AIR);
    world.set_block(BlockPos::new(30, 1, 0), BlockState::new(1, 0));
    // Stand on the East edge of (29, 3, 0) looking West/down at its visible East face (face=5, face_side=+0.15)
    teleport_ground_active(
        &mut p_121,
        &handle,
        u_121,
        Location::new(30.15, 4.0, 0.5, 90.0, 80.0, true),
    )
    .await?;
    let _ = p_121.collect_for(Duration::from_millis(30), true).await?;
    // Click visible East face (5) of (29, 3, 0) -> target (30, 3, 0) cancelled by BlockPlaceEvent listener
    p_121
        .place_block_at(BlockPos::new(29, 3, 0), 5, 35, 0)
        .await?;
    let (ghost_rollback, _) = p_121
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(30, 3, 0) => Some(*block_state),
            _ => None,
        })
        .await
        .context("Scenario 12c expected BlockChange(AIR) for cancelled placement")?;
    assert!(ghost_rollback.is_air());

    // Walk onto the 1-tick cancelled ghost block with exact vanilla walk acceleration (`0.098`,
    // drag `0.546`), then fall with vanilla gravity + air coast onto y=2.0
    let mut gx = 30.15_f64;
    let mut gvx = 0.0_f64;
    for _ in 0..2 {
        gvx += 0.1 * 0.98;
        gx += gvx;
        gvx *= 0.546;
        p_121.send_position(gx, 4.0, 0.5, true).await?;
        let _ = p_121.collect_for(Duration::from_millis(52), true).await?;
    }
    let mut gy = 4.0_f64;
    let mut gvy = 0.0_f64;
    loop {
        gvy = (gvy - 0.08) * 0.9800000190734863;
        if gvx.abs() < 0.003 {
            gvx = 0.0;
        }
        gx += gvx;
        // Vanilla horizontal collision against the solid flat-world stone wall at (31, 3, 0)
        if gy + gvy < 4.0 && gx + 0.3 > 31.0 {
            gx = 30.7;
            gvx = 0.0;
        } else {
            gvx *= 0.91;
        }
        if gy + gvy <= 2.0 {
            gy = 2.0;
            p_121.send_position(gx, gy, 0.5, true).await?;
            let _ = p_121.collect_for(Duration::from_millis(52), true).await?;
            break;
        }
        gy += gvy;
        p_121.send_position(gx, gy, 0.5, false).await?;
        let _ = p_121.collect_for(Duration::from_millis(52), true).await?;
    }
    let s12_recs: Vec<ViolationRecord> = v_log.lock().unwrap()[s12_start..]
        .iter()
        .filter(|r| r.uuid == u_121)
        .cloned()
        .collect();
    if !s12_recs.is_empty() {
        deferred_fp_failures.push(format!(
            "[Scenario 12c cancelled ghost-block step & fall] {s12_recs:#?}"
        ));
    }

    assert!(
        deferred_fp_failures.is_empty(),
        "Test 1 false-positive movement violations detected:\n{}",
        deferred_fp_failures.join("\n")
    );
    assert_all_zero_violations(&v_log, "Test 1 overall zero-FP movement");

    p_189.disconnect().await?;
    p_112.disconnect().await?;
    p_116.disconnect().await?;
    p_120.disconnect().await?;
    p_121.disconnect().await?;
    p_1215.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 2: Legitimate Combat, Bridging, Mining, Peephole Bed & STAB — Zero FPs
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_legit_combat_bridging_mining_bed_zero_fp_multiversion_e2e() -> anyhow::Result<()>
{
    let (server, v_log, _p_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    let (mut p_atk, u_atk, eid_atk) =
        login_active(addr, ProtocolVersion::V1_8_9, "LegitAtk", &handle).await?;
    let (mut p_vic1, u_vic1, eid_vic1) =
        login_active(addr, ProtocolVersion::V1_8_9, "LegitVic1", &handle).await?;
    let (mut p_vic2, u_vic2, eid_vic2) =
        login_active(addr, ProtocolVersion::V1_21_4, "LegitVic2", &handle).await?;
    let (mut p_miner, u_miner, _eid_miner) =
        login_active(addr, ProtocolVersion::V1_20_4, "LegitMiner", &handle).await?;

    // Keep PvP test victims alive at 20 HP while still allowing full knockback & combat checks
    let heal_handle = Arc::clone(&handle);
    let protected_victims = [u_atk, u_vic1, u_vic2];
    server
        .plugin_events()
        .register::<PlayerDamageEvent, _>("keep-alive-pvp", EventPriority::Normal, move |ev| {
            if protected_victims.contains(&ev.uuid) {
                ev.damage = 0.01;
                heal_handle.set_health(ev.uuid, 20.0, 20);
            }
        });

    // ------------------------------------------------------------------------
    // 1. PvP Hit-Trading with W-tap / Sprint-Jump Forward / 1.8.9 Hit-Reduce
    // ------------------------------------------------------------------------
    // Attacker at (0.5, 4.0, 0.5) facing South (yaw=0.0); Victim1 at (0.5, 4.0, 2.5) facing North (yaw=180.0)
    teleport_ground_active(
        &mut p_atk,
        &handle,
        u_atk,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut p_vic1,
        &handle,
        u_vic1,
        Location::new(0.5, 4.0, 2.5, 180.0, 0.0, true),
    )
    .await?;

    // Attack -> Victim1 receives EntityVelocity (+Z=0.4, +Y=0.36)
    p_atk
        .send_use_entity(eid_vic1, UseEntityAction::Attack)
        .await?;
    let (kb_vel, _) = p_vic1
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_y,
                velocity_z,
            } if *entity_id == eid_vic1 && *velocity_y > 0 => {
                Some((*velocity_x, *velocity_y, *velocity_z))
            }
            _ => None,
        })
        .await
        .context("Scenario 1 expected EntityVelocity on Victim1")?;
    assert!(kb_vel.1 > 0 && kb_vel.2 > 0, "expected +Y/+Z KB, got {kb_vel:?}");

    // 1.8.9 Hit-Reduce + Counter-Sprint/Jump Forward: Victim1 sprints before counter-attacking
    // (vanilla MCP & v0.0.76 anti-bypass rules require sprinting on attack for 0.6x hit-reduce)
    // and then stops sprinting on hit while applying W-tap forward input (0.098).
    p_vic1
        .send_entity_action(eid_vic1, EntityActionKind::StartSprinting, 0)
        .await?;
    p_vic1
        .send_use_entity(eid_atk, UseEntityAction::Attack)
        .await?;
    p_vic1
        .send_entity_action(eid_vic1, EntityActionKind::StopSprinting, 0)
        .await?;
    let mut vz_pos = 2.5_f64;
    let mut vy_pos = 4.0_f64;
    let mut v_vy = f64::from(kb_vel.1) / 8000.0;
    let mut v_vz = (f64::from(kb_vel.2) / 8000.0) * 0.6 - 0.098; // 0.6x hit-reduce + W-tap forward input (0.142)
    let mut v_first_tick = true;
    loop {
        if v_vy.abs() < 0.005 {
            v_vy = 0.0;
        }
        vz_pos += v_vz;
        v_vz *= if v_first_tick { 0.546 } else { 0.91 };
        v_first_tick = false;
        if vy_pos + v_vy <= 4.0 && v_vy < 0.0 {
            vy_pos = 4.0;
            p_vic1
                .send_position_and_look(0.5, vy_pos, vz_pos, 180.0, 0.0, true)
                .await?;
            let _ = p_vic1.collect_for(Duration::from_millis(52), true).await?;
            break;
        }
        vy_pos += v_vy;
        v_vy = (v_vy - 0.08) * 0.98;
        p_vic1
            .send_position_and_look(0.5, vy_pos, vz_pos, 180.0, 0.0, false)
            .await?;
        let _ = p_vic1.collect_for(Duration::from_millis(52), true).await?;
    }
    // Also respond to Victim1's sprinting counter-KB on Attacker (read actual EntityVelocity
    // including the +0.50 sprint-KB impulse, then sprint-jump forward W-tap without hit-reduce!).
    let (atk_kb, _) = p_atk
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_y,
                velocity_z,
            } if *entity_id == eid_atk && *velocity_y > 0 => {
                Some((*velocity_x, *velocity_y, *velocity_z))
            }
            _ => None,
        })
        .await
        .context("Scenario 1 expected counter EntityVelocity on Attacker")?;
    p_atk
        .send_entity_action(eid_atk, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut az_pos = 0.5_f64;
    let mut ay_pos = 4.0_f64;
    let mut a_vy = 0.42_f64; // jump-resetting KB
    let mut a_vz: f64 = f64::from(atk_kb.2) / 8000.0 + 0.20 + 0.13 * 0.98; // exact vanilla sprint-jump forward vs actual counter-KB
    let mut a_first_tick = true;
    loop {
        if a_vy.abs() < 0.005 {
            a_vy = 0.0;
        }
        if a_vz.abs() < 0.005 {
            a_vz = 0.0;
        }
        az_pos += a_vz;
        a_vz *= if a_first_tick { 0.546 } else { 0.91 };
        a_first_tick = false;
        if ay_pos + a_vy <= 4.0 && a_vy < 0.0 {
            ay_pos = 4.0;
            p_atk
                .send_position_and_look(0.5, ay_pos, az_pos, 0.0, 0.0, true)
                .await?;
            let _ = p_atk.collect_for(Duration::from_millis(52), true).await?;
            break;
        }
        ay_pos += a_vy;
        a_vy = (a_vy - 0.08) * 0.98;
        p_atk
            .send_position_and_look(0.5, ay_pos, az_pos, 0.0, 0.0, false)
            .await?;
        let _ = p_atk.collect_for(Duration::from_millis(52), true).await?;
    }
    p_atk
        .send_entity_action(eid_atk, EntityActionKind::StopSprinting, 0)
        .await?;
    // Wait out any remaining KB verification ticks cleanly on ground
    for _ in 0..4 {
        p_vic1.send_player_on_ground(true).await?;
        p_atk.send_player_on_ground(true).await?;
        let _ = tokio::try_join!(
            p_vic1.collect_for(Duration::from_millis(52), true),
            p_atk.collect_for(Duration::from_millis(52), true),
        )?;
    }
    assert_zero_violations(&v_log, u_vic1, "Scenario 1 PvP hit-reduce victim");
    assert_zero_violations(&v_log, u_atk, "Scenario 1 PvP sprint-jump W-tap");

    // ------------------------------------------------------------------------
    // 2. Stationary-then-moved Victim + Close overlapping AABB + 90° turn 3 clicks + 2v1 switching
    // ------------------------------------------------------------------------
    // 2a: Stationary-then-moved Victim (Reach pre-window history)
    teleport_ground_active(
        &mut p_atk,
        &handle,
        u_atk,
        Location::new(0.5, 4.0, 0.5, -90.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut p_vic2,
        &handle,
        u_vic2,
        Location::new(2.5, 4.0, 0.5, 90.0, 0.0, true),
    )
    .await?;
    // Victim2 stands completely still for 700ms (> 500ms lag-comp window -> prev_before sample needed!)
    tokio::time::sleep(Duration::from_millis(700)).await;
    // Victim2 turns around (+X, yaw=-90) and sprints away legitimately to x ≈ 4.35
    // (now > 3.15 reach from attacker, but within lag-comp interpolation!)
    p_vic2
        .send_entity_action(eid_vic2, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut v2x = 2.5_f64;
    let mut v2vx = 0.0_f64;
    for _ in 0..8 {
        v2vx += 0.13 * 0.98;
        v2x += v2vx;
        v2vx *= 0.546;
        p_vic2
            .send_position_and_look(v2x, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    p_vic2
        .send_entity_action(eid_vic2, EntityActionKind::StopSprinting, 0)
        .await?;
    p_atk.send_animation().await?;
    p_atk
        .send_use_entity(eid_vic2, UseEntityAction::Attack)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_zero_violations(&v_log, u_atk, "Scenario 2a stationary-then-moved victim Reach");

    // 2b: Close-range overlapping AABB attack (eye inside expanded victim AABB)
    teleport_ground_active(
        &mut p_atk,
        &handle,
        u_atk,
        Location::new(0.5, 4.0, 0.5, 180.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut p_vic1,
        &handle,
        u_vic1,
        Location::new(0.5, 4.0, 0.65, 0.0, 0.0, true),
    )
    .await?;
    p_atk.send_animation().await?;
    p_atk
        .send_use_entity(eid_vic1, UseEntityAction::Attack)
        .await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_zero_violations(&v_log, u_atk, "Scenario 2b close overlapping AABB attack");

    // 2c: Turning 90° onto target center and clicking 3 times smoothly -> 0 KillAura Snap FPs
    teleport_ground_active(
        &mut p_atk,
        &handle,
        u_atk,
        Location::new(0.5, 4.0, 0.5, -90.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut p_vic1,
        &handle,
        u_vic1,
        Location::new(0.5, 4.0, 2.5, 180.0, 0.0, true),
    )
    .await?;
    // Snap turn 90° directly to face Victim1 center (yaw = 0.0, pitch = ~20.0) and click 3 times
    p_atk.send_look(0.0, 20.0, true).await?;
    for _ in 0..3 {
        p_atk.send_animation().await?;
        p_atk
            .send_use_entity(eid_vic1, UseEntityAction::Attack)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;
        p_atk.send_look(0.0, 20.0, true).await?;
    }
    assert_zero_violations(&v_log, u_atk, "Scenario 2c 90° turn + 3 steady clicks");

    // 2d: Realistic 2v1 target switching (smooth 3-tick mouse turn ~260ms between separated targets;
    //     instant 1-tick 90° alternating snaps every 60ms are true SwitchAura/SilentSnapBack cheats!)
    teleport_ground_active(
        &mut p_atk,
        &handle,
        u_atk,
        Location::new(0.5, 4.0, 0.5, -90.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut p_vic1,
        &handle,
        u_vic1,
        Location::new(2.5, 4.0, 0.5, 90.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut p_vic2,
        &handle,
        u_vic2,
        Location::new(0.5, 4.0, 2.5, 180.0, 0.0, true),
    )
    .await?;
    for round in 0..3usize {
        // Hit Victim1 at -90°, then smoothly pan mouse across 4 ticks (~220ms) to Victim2 at 0°
        p_atk.send_animation().await?;
        p_atk
            .send_use_entity(eid_vic1, UseEntityAction::Attack)
            .await?;
        p_atk.send_look(-90.0, 10.5, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        for (y_step, p_step) in [(-72.0_f32, 11.4_f32), (-48.0, 10.2), (-21.0, 9.6), (0.0, 10.8)] {
            p_atk.send_look(y_step, p_step, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }

        // Hit Victim2 at 0°, then smoothly pan back to Victim1 for the next exchange
        p_atk.send_animation().await?;
        p_atk
            .send_use_entity(eid_vic2, UseEntityAction::Attack)
            .await?;
        p_atk.send_look(0.0, 10.8, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        if round < 2 {
            for (y_step, p_step) in [(-18.0_f32, 9.9_f32), (-42.0, 11.1), (-69.0, 10.2), (-90.0, 10.5)] {
                p_atk.send_look(y_step, p_step, true).await?;
                tokio::time::sleep(Duration::from_millis(52)).await;
            }
        }
    }
    assert_zero_violations(&v_log, u_atk, "Scenario 2d 2v1 target switching");

    // ------------------------------------------------------------------------
    // 3. 16 CPS Butterfly Clicking quantized to 50ms client ticks (32 clicks) -> 0 AutoClicker FPs
    // ------------------------------------------------------------------------
    // Pattern [2, 0, 1, 0, 1] per 5 ticks (250ms) = 4 clicks / 250ms = 16 CPS!
    // Use a fresh client so previous clicks don't overlap the 1s window.
    let (mut p_bfly, u_bfly, _eid_bfly) =
        login_active(addr, ProtocolVersion::V1_8_9, "LegitButterfly", &handle).await?;
    teleport_ground_active(
        &mut p_bfly,
        &handle,
        u_bfly,
        Location::new(0.5, 4.0, 0.5, -90.0, 0.0, true),
    )
    .await?;
    let pattern = [2usize, 0, 1, 0, 1];
    let mut total_clicks = 0;
    for cycle in 0..8 {
        for &clicks_in_tick in &pattern {
            // Exact vanilla 1.8.9 `runTick` ordering: attack actions are sent BEFORE the
            // tick's `C03PacketPlayer` movement packet (never PostPacket after movement).
            for c in 0..clicks_in_tick {
                if c > 0 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                p_bfly.send_animation().await?;
                p_bfly
                    .send_use_entity(eid_vic1, UseEntityAction::Attack)
                    .await?;
                total_clicks += 1;
            }
            p_bfly.send_player_on_ground(true).await?;
            let sleep_ms = if cycle % 2 == 0 { 50 } else { 52 };
            tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
        }
    }
    assert!(total_clicks >= 30);
    assert_zero_violations(&v_log, u_bfly, "Scenario 3 16 CPS butterfly clicking");
    p_bfly.disconnect().await?;

    // ------------------------------------------------------------------------
    // 4. Legitimate Bridging & Placement (ninja-bridge, against Cobweb, replacing Tall Grass)
    // ------------------------------------------------------------------------
    let (mut p_bridge, u_bridge, eid_bridge) =
        login_active(addr, ProtocolVersion::V1_8_9, "LegitBridger", &handle).await?;
    assert!(handle.set_player_slot(u_bridge, 36, Some(ItemStack::new(35, 64, 0))));
    p_bridge.send_held_item_change(0).await?;

    // Build floating void-edge bridge start at (50, 12, 0) with air below/ahead
    fill_blocks(&world, 49, 58, 10, 15, -1, 3, BlockState::AIR);
    world.set_block(BlockPos::new(50, 12, 0), BlockState::new(1, 0));
    teleport_ground_active(
        &mut p_bridge,
        &handle,
        u_bridge,
        Location::new(50.5, 13.0, 0.5, 90.0, 80.0, true),
    )
    .await?;

    // Ninja-bridge 4 blocks along +X (walking backwards smoothly facing -X yaw=90, looking down
    // pitch=80) with exact vanilla walk (`0.098`) and sneak (`0.0294`) acceleration + `0.546` drag.
    let mut bx = 50.5_f64;
    let mut bvx = 0.0_f64;
    for step in 0..4 {
        let support_x = 50 + step;
        // Walk backwards unsneaked toward block edge
        while bx < (support_x as f64) + 0.90 {
            bvx += 0.1 * 0.98;
            bx += bvx;
            bvx *= 0.546;
            p_bridge
                .send_position_and_look(bx, 13.0, 0.5, 90.0, 80.0, true)
                .await?;
            let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
        }
        p_bridge
            .send_entity_action(eid_bridge, EntityActionKind::StartSneaking, 0)
            .await?;
        // Sneak onto the block edge while remaining supported on `support_x` (`bx < support_x + 1.29`)
        while bx < (support_x as f64) + 1.12 {
            bvx += 0.1 * 0.98 * 0.3;
            bx += bvx;
            bvx *= 0.546;
            p_bridge
                .send_position_and_look(bx, 13.0, 0.5, 90.0, 80.0, true)
                .await?;
            let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
        }
        // Place wool against East face (5) of (support_x, 12, 0) BEFORE the tick's movement packet
        p_bridge
            .place_block_at(BlockPos::new(support_x, 12, 0), 5, 35, 0)
            .await?;
        if bvx.abs() < 0.005 {
            bvx = 0.0;
        }
        bx += bvx;
        bvx *= 0.546;
        p_bridge
            .send_position_and_look(bx, 13.0, 0.5, 90.0, 80.0, true)
            .await?;
        let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
        assert_eq!(
            world.get_block(BlockPos::new(support_x + 1, 12, 0)).block_id(),
            35,
            "ninja-bridge wool should be placed at ({}, 12, 0)",
            support_x + 1
        );
        p_bridge
            .send_entity_action(eid_bridge, EntityActionKind::StopSneaking, 0)
            .await?;
        let next_center = (support_x as f64) + if step == 3 { 1.25 } else { 1.5 };
        while bx < next_center {
            bvx += 0.1 * 0.98;
            bx += bvx;
            bvx *= 0.546;
            p_bridge
                .send_position_and_look(bx, 13.0, 0.5, 90.0, 80.0, true)
                .await?;
            let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
        }
    }
    // Coast smoothly to a stop before turning around to place against Cobweb
    for _ in 0..6 {
        if bvx.abs() < 0.005 {
            bvx = 0.0;
        }
        bx += bvx;
        bvx *= 0.546;
        p_bridge
            .send_position_and_look(bx, 13.0, 0.5, 90.0, 80.0, true)
            .await?;
        let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
    }

    // Place wool against a Cobweb (30) at (56, 13, 0)
    world.set_block(BlockPos::new(56, 13, 0), BlockState::new(30, 0));
    p_bridge
        .send_position_and_look(bx, 13.0, 0.5, -90.0, 20.0, true)
        .await?;
    let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
    p_bridge
        .place_block_at(BlockPos::new(56, 13, 0), 4, 35, 0)
        .await?;
    let _ = p_bridge.collect_for(Duration::from_millis(52), true).await?;
    assert_eq!(
        world.get_block(BlockPos::new(55, 13, 0)).block_id(),
        35,
        "wool placed against Cobweb should succeed"
    );

    // Replace Tall Grass (31:1) from the side at (55, 13, 2)
    world.set_block(BlockPos::new(53, 12, 2), BlockState::new(1, 0));
    world.set_block(BlockPos::new(54, 12, 2), BlockState::new(1, 0));
    world.set_block(BlockPos::new(55, 12, 2), BlockState::new(1, 0));
    world.set_block(BlockPos::new(55, 13, 2), BlockState::new(31, 1));
    teleport_ground_active(
        &mut p_bridge,
        &handle,
        u_bridge,
        Location::new(53.5, 13.0, 2.5, -90.0, 25.0, true),
    )
    .await?;
    p_bridge
        .place_block_at(BlockPos::new(55, 13, 2), 4, 35, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    assert_eq!(
        world.get_block(BlockPos::new(55, 13, 2)).block_id(),
        35,
        "replacing Tall Grass with wool from side should succeed"
    );
    assert_zero_violations(&v_log, u_bridge, "Scenario 4 legit bridging & placement");
    p_bridge.disconnect().await?;

    // ------------------------------------------------------------------------
    // 5. FastBreak with Real BedWars Tools & Traps -> 0 FastBreak FPs
    // ------------------------------------------------------------------------
    teleport_ground_active(
        &mut p_miner,
        &handle,
        u_miner,
        Location::new(-30.5, 4.0, 0.5, -90.0, 20.0, true),
    )
    .await?;

    // 5a: Mining End Stone (121) with Gold Pickaxe (285) + Efficiency III + Haste II, AND Diamond Pickaxe (278) + Eff III + Haste II
    handle.add_potion_effect(u_miner, 3, 1, 600); // Haste II (amp=1)
    let _ = p_miner.collect_for(Duration::from_millis(60), true).await?;

    let end_gold_pos = BlockPos::new(-29, 4, 0);
    world.set_block(end_gold_pos, BlockState::new(121, 0));
    assert!(handle.set_player_slot(
        u_miner,
        36,
        Some(ItemStack::new(285, 1, 0).with_enchants(&[(32, 3)]))
    ));
    p_miner.send_held_item_change(0).await?;
    p_miner.send_digging(0, end_gold_pos, 4).await?;
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        p_miner.send_player_on_ground(true).await?;
    }
    p_miner.send_digging(2, end_gold_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        world.get_block(end_gold_pos).is_air(),
        "End Stone should break with Gold Pickaxe + Eff III + Haste II"
    );

    let end_dia_pos = BlockPos::new(-29, 4, 1);
    world.set_block(end_dia_pos, BlockState::new(121, 0));
    assert!(handle.set_player_slot(
        u_miner,
        36,
        Some(ItemStack::new(278, 1, 0).with_enchants(&[(32, 3)]))
    ));
    p_miner.send_digging(0, end_dia_pos, 4).await?;
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        p_miner.send_player_on_ground(true).await?;
    }
    p_miner.send_digging(2, end_dia_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        world.get_block(end_dia_pos).is_air(),
        "End Stone should break with Diamond Pickaxe + Eff III + Haste II"
    );
    handle.remove_potion_effect(u_miner, 3);
    tokio::time::sleep(Duration::from_millis(60)).await;

    // 5b: Mining Wool (35) with Shears (359) + Efficiency I and Shears + Efficiency V (instant)
    let wool_eff1_pos = BlockPos::new(-29, 4, 2);
    world.set_block(wool_eff1_pos, BlockState::new(35, 0));
    assert!(handle.set_player_slot(
        u_miner,
        36,
        Some(ItemStack::new(359, 1, 0).with_enchants(&[(32, 1)]))
    ));
    p_miner.send_digging(0, wool_eff1_pos, 4).await?;
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        p_miner.send_player_on_ground(true).await?;
    }
    p_miner.send_digging(2, wool_eff1_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.get_block(wool_eff1_pos).is_air());

    let wool_eff5_pos = BlockPos::new(-29, 4, -1);
    world.set_block(wool_eff5_pos, BlockState::new(35, 0));
    assert!(handle.set_player_slot(
        u_miner,
        36,
        Some(ItemStack::new(359, 1, 0).with_enchants(&[(32, 5)]))
    ));
    p_miner.send_digging(0, wool_eff5_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        world.get_block(wool_eff5_pos).is_air(),
        "Wool should instant-break on START with Shears + Eff V"
    );

    // 5c: Mining a Bed (26) while Miner Fatigue (4) trap activates mid-dig
    assert!(handle.set_player_slot(u_miner, 36, None));
    let bed_trap_pos = BlockPos::new(-29, 4, 0);
    world.set_block(bed_trap_pos, BlockState::new(26, 0));
    p_miner.send_digging(0, bed_trap_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    p_miner.send_player_on_ground(true).await?;
    // Miner Fatigue I trap activates mid-dig!
    handle.add_potion_effect(u_miner, 4, 0, 200);
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        p_miner.send_player_on_ground(true).await?;
    }
    p_miner.send_digging(2, bed_trap_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        world.get_block(bed_trap_pos).is_air(),
        "Bed started before Miner Fatigue trap should break cleanly"
    );
    handle.remove_potion_effect(u_miner, 4);
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 5d: Mining a Bed (26) with TCP jitter: START + 6 client movement ticks + FINISH arrive close in wall-clock
    let bed_jitter_pos = BlockPos::new(-29, 4, 1);
    world.set_block(bed_jitter_pos, BlockState::new(26, 0));
    // Precede with realistic 360ms TCP stall pause credit so Timer stays clean while START..FINISH wall-clock is ~10ms
    tokio::time::sleep(Duration::from_millis(360)).await;
    p_miner.send_digging(0, bed_jitter_pos, 4).await?;
    for _ in 0..6 {
        p_miner.send_player_on_ground(true).await?;
    }
    p_miner.send_digging(2, bed_jitter_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        world.get_block(bed_jitter_pos).is_air(),
        "Bed with 6 client ticks in TCP jitter burst should break cleanly"
    );

    // 5e: Instant-breaking TNT (46) in Survival on status == 0
    let tnt_pos = BlockPos::new(-29, 4, 2);
    world.set_block(tnt_pos, BlockState::new(46, 0));
    p_miner.send_digging(0, tnt_pos, 4).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        world.get_block(tnt_pos).is_air(),
        "TNT should instant-break in Survival on status=0"
    );
    assert_zero_violations(&v_log, u_miner, "Scenario 5 FastBreak BedWars tools & traps");

    // ------------------------------------------------------------------------
    // 6. Legitimate 1-Block Defense Peephole Bed Break (BedFucker) — 1.8.9 & 1.21.4 sneaking
    //    including defender placing wool over the peephole 100ms after START, before FINISH!
    // ------------------------------------------------------------------------
    // Build a 2-layer bed defense on a stone platform at y = 63, Bed at (0, 64, 0)
    fill_blocks(&world, -4, 4, 63, 63, -4, 6, BlockState::new(1, 0));
    fill_blocks(&world, -4, 4, 64, 68, -4, 6, BlockState::AIR);
    // 2-layer solid stone defense around (0, 64, 0)
    fill_blocks(&world, -2, 2, 64, 66, -2, 1, BlockState::new(1, 0));
    let bed_pos = BlockPos::new(0, 64, 0);
    let peephole_pos = BlockPos::new(0, 64, 1);

    // 6a: 1.8.9 player peeks through 1-block tunnel (0, 64, 1) with (0, 65, 0) and (0, 65, 1) solid stone
    world.set_block(bed_pos, BlockState::new(26, 0));
    world.set_block(peephole_pos, BlockState::AIR);
    assert_eq!(world.get_block(BlockPos::new(0, 65, 0)).block_id(), 1);
    assert_eq!(world.get_block(BlockPos::new(0, 65, 1)).block_id(), 1);

    teleport_ground_active(
        &mut p_atk,
        &handle,
        u_atk,
        Location::new(0.5, 64.0, 3.5, 180.0, 28.0, true),
    )
    .await?;
    p_atk.send_digging(0, bed_pos, 3).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    p_atk.send_player_on_ground(true).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    p_atk.send_player_on_ground(true).await?;
    // Defender places wool over the peephole 100ms after START, before FINISH!
    world.set_block(peephole_pos, BlockState::new(35, 0));
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        p_atk.send_player_on_ground(true).await?;
    }
    p_atk.send_digging(2, bed_pos, 3).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        world.get_block(bed_pos).is_air(),
        "1.8.9 legitimate peephole bed break (wool placed mid-break) should succeed"
    );
    assert_zero_violations(&v_log, u_atk, "Scenario 6a 1.8.9 peephole bed break");

    // 6b: 1.21.4 player sneaking (1.27 eye height!) right outside the 1-block tunnel at z = 2.5
    world.set_block(bed_pos, BlockState::new(26, 0));
    world.set_block(peephole_pos, BlockState::AIR);
    teleport_ground_active(
        &mut p_vic2,
        &handle,
        u_vic2,
        Location::new(0.5, 64.0, 2.5, 180.0, 35.0, true),
    )
    .await?;
    p_vic2
        .send_entity_action(eid_vic2, EntityActionKind::StartSneaking, 0)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    p_vic2.send_player_on_ground(true).await?;
    p_vic2.send_digging(0, bed_pos, 3).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    p_vic2.send_player_on_ground(true).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    p_vic2.send_player_on_ground(true).await?;
    // Defender covers peephole with wool 100ms after START
    world.set_block(peephole_pos, BlockState::new(35, 0));
    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        p_vic2.send_player_on_ground(true).await?;
    }
    p_vic2.send_digging(2, bed_pos, 3).await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        world.get_block(bed_pos).is_air(),
        "1.21.4 sneaking 1.27-eye peephole bed break should succeed"
    );
    p_vic2
        .send_entity_action(eid_vic2, EntityActionKind::StopSneaking, 0)
        .await?;
    assert_zero_violations(&v_log, u_vic2, "Scenario 6b 1.21.4 sneaking peephole bed break");

    // ------------------------------------------------------------------------
    // 7. 1.21.11, 26.3 & 26.4 PlayerDigging STAB (status=7) -> 0 BadPackets FPs
    // ------------------------------------------------------------------------
    for (ver, name) in [
        (ProtocolVersion::V1_21_11, "Stab12111"),
        (ProtocolVersion::V26_3, "Stab263"),
        (ProtocolVersion::V26_4, "Stab264"),
    ] {
        let (mut cli, uid, _) = login_active(addr, ver, name, &handle).await?;
        for _ in 0..3 {
            cli.send_digging(7, BlockPos::new(0, 0, 0), 0).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let _ = cli.collect_for(Duration::from_millis(60), true).await?;
        assert_zero_violations(&v_log, uid, &format!("Scenario 7 STAB ({ver})"));
        cli.disconnect().await?;
    }

    assert_all_zero_violations(&v_log, "Test 2 overall zero-FP combat/bridging/mining/bed/stab");

    p_atk.disconnect().await?;
    p_vic1.disconnect().await?;
    p_vic2.disconnect().await?;
    p_miner.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 3: All 14 Checks Strict True Positives (Default AnticheatConfig, Live TCP)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn anticheat_all_14_checks_strict_true_positives_e2e() -> anyhow::Result<()> {
    let (server, v_log, p_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world = server.world();

    // Shared punching-bag victims for combat checks (healed only for AutoClicker spam)
    let (mut victim_a, u_vic_a, eid_vic_a) =
        login_active(addr, ProtocolVersion::V1_21_4, "TpVictimA", &handle).await?;
    let (mut victim_b, u_vic_b, eid_vic_b) =
        login_active(addr, ProtocolVersion::V1_8_9, "TpVictimB", &handle).await?;

    // ------------------------------------------------------------------------
    // 1. Fly: (a) mid-air hover + upward glide -> FLAGGED & set back
    //         (b) 4x FastFall -> FLAGGED & set back
    // ------------------------------------------------------------------------
    {
        let (mut c, u, _) = login_active(addr, ProtocolVersion::V1_8_9, "CheatFlyA", &handle).await?;
        teleport_ground_active(&mut c, &handle, u, Location::new(0.5, 4.0, -30.5, 0.0, 0.0, true))
            .await?;
        // Valid 0.42 jump then sustained mid-air hover & upward glide
        for y in [4.42, 4.42, 4.52, 4.62, 4.72, 4.82, 4.92, 5.02, 5.12] {
            c.send_position(0.5, y, -30.5, false).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        let (sb_y, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::PlayerPositionAndLook { y, .. } if *y < 4.5 => Some(*y),
                _ => None,
            })
            .await
            .context("Check 1a Fly hover/glide setback")?;
        assert!(sb_y < 4.5);
        assert!(
            has_check(&v_log, u, CheckType::Fly),
            "Fly (hover/glide) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }
    {
        let (mut c, u, _) = login_active(addr, ProtocolVersion::V26_4, "CheatFlyFF", &handle).await?;
        teleport_air_active(&mut c, &handle, u, Location::new(5.5, 34.0, -30.5, 0.0, 0.0, false))
            .await?;
        // 4.4x FastFall (step_dy -= 0.35 per tick)
        let mut fy = 34.0_f64;
        let mut step_dy = -0.5_f64;
        for _ in 0..10 {
            fy = (fy + step_dy).max(4.0);
            step_dy = (step_dy - 0.35).max(-3.0);
            c.send_position(5.5, fy, -30.5, (fy - 4.0).abs() < 1e-6)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        let (_, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await
            .context("Check 1b Fly 4x FastFall setback")?;
        assert!(
            has_check(&v_log, u, CheckType::Fly),
            "Fly (4x FastFall) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 2. Speed: (a) 1.25x sustained flat-ground speed (0.39 b/t) -> FLAGGED & set back
    //           (b) Cobweb speed -> FLAGGED & set back
    // ------------------------------------------------------------------------
    {
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatSpdFlat", &handle).await?;
        teleport_ground_active(&mut c, &handle, u, Location::new(0.5, 4.0, -35.5, -90.0, 0.0, true))
            .await?;
        let mut sx = 0.5;
        for _ in 0..22 {
            sx += 0.39;
            c.send_position(sx, 4.0, -35.5, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        let (_, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await
            .context("Check 2a Speed 1.25x flat-ground setback")?;
        assert!(
            has_check(&v_log, u, CheckType::Speed),
            "Speed (1.25x flat ground) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }
    {
        fill_blocks(&world, 0, 10, 4, 4, -40, -40, BlockState::new(30, 0)); // Cobweb lane
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatSpdWeb", &handle).await?;
        teleport_ground_active(&mut c, &handle, u, Location::new(0.5, 4.0, -39.5, -90.0, 0.0, true))
            .await?;
        let mut sx = 0.5;
        for _ in 0..18 {
            sx += 0.28; // full sprint speed inside cobweb!
            c.send_position(sx, 4.0, -39.5, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        let (_, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await
            .context("Check 2b Speed inside cobweb setback")?;
        assert!(
            has_check(&v_log, u, CheckType::Speed),
            "Speed (cobweb) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 3. Step: (a) single-tick 0.9 step -> FLAGGED & set back
    //          (b) 2-packet split-step (+0.54, +0.46 onto 1-block wall) -> FLAGGED & set back
    // ------------------------------------------------------------------------
    {
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatStep1", &handle).await?;
        teleport_ground_active(&mut c, &handle, u, Location::new(0.5, 4.0, -44.5, 0.0, 0.0, true))
            .await?;
        c.send_position(0.5, 4.9, -44.5, true).await?;
        let (sb_y, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 4.0).abs() < 0.25 => {
                    Some(*y)
                }
                _ => None,
            })
            .await
            .context("Check 3a Step 0.9 single-tick setback")?;
        assert!((sb_y - 4.0).abs() < 0.25);
        assert!(has_check(&v_log, u, CheckType::Step));
        c.disconnect().await?;
    }
    {
        world.set_block(BlockPos::new(2, 4, -48), BlockState::new(1, 0));
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatStep2", &handle).await?;
        teleport_ground_active(&mut c, &handle, u, Location::new(1.5, 4.0, -47.5, -90.0, 0.0, true))
            .await?;
        c.send_position(1.65, 4.54, -47.5, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        c.send_position(2.15, 5.00, -47.5, true).await?;
        let (sb_y, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::PlayerPositionAndLook { y, .. } if *y < 4.5 => Some(*y),
                _ => None,
            })
            .await
            .context("Check 3b Step 2-packet split-step setback")?;
        assert!(sb_y < 4.5);
        assert!(has_check(&v_log, u, CheckType::Step));
        c.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 4. NoFall: (a) 2-tick mid-air spoofed on_ground=true -> FLAGGED
    //            (b) moving ground NoGround (on_ground=false on flat ground) -> FLAGGED
    // ------------------------------------------------------------------------
    {
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatNoFallA", &handle).await?;
        teleport_air_active(&mut c, &handle, u, Location::new(10.5, 16.0, -44.5, 0.0, 0.0, false))
            .await?;
        let mut cy = 16.0;
        let mut cvy = 0.0;
        for tick in 0..7 {
            cvy = (cvy - 0.08) * 0.98;
            cy += cvy;
            // First 4 ticks legit air (air_ticks >= 3), then spoof on_ground=true mid-air!
            let spoof = tick >= 4;
            c.send_position(10.5, cy, -44.5, spoof).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            has_check(&v_log, u, CheckType::NoFall),
            "NoFall (mid-air spoofed on_ground=true) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }
    {
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatNoFallB", &handle).await?;
        teleport_ground_active(
            &mut c,
            &handle,
            u,
            Location::new(10.5, 4.0, -48.5, -90.0, 0.0, true),
        )
        .await?;
        let mut nx = 10.5;
        // 5 ground ticks + 6 NoGround ticks running on flat open stone
        for tick in 0..14 {
            nx += 0.22;
            let og = tick < 4;
            c.send_position(nx, 4.0, -48.5, og).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            has_check(&v_log, u, CheckType::NoFall),
            "NoFall (moving ground NoGround) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 5. Phase: (a) walking directly into solid stone wall -> FLAGGED & set back
    //           (b) fast 1-block wall tunnel -> FLAGGED & set back
    // ------------------------------------------------------------------------
    fill_blocks(&world, 22, 22, 4, 7, -52, -44, BlockState::new(1, 0));
    {
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatPhaseA", &handle).await?;
        teleport_ground_active(
            &mut c,
            &handle,
            u,
            Location::new(21.5, 4.0, -48.5, -90.0, 0.0, true),
        )
        .await?;
        c.send_position(22.15, 4.0, -48.5, true).await?;
        let (sb_x, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::PlayerPositionAndLook { x, .. } if *x < 22.0 => Some(*x),
                _ => None,
            })
            .await
            .context("Check 5a Phase wall walk setback")?;
        assert!(sb_x < 22.0);
        assert!(has_check(&v_log, u, CheckType::Phase));
        c.disconnect().await?;
    }
    {
        let (mut c, u, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatPhaseB", &handle).await?;
        teleport_ground_active(
            &mut c,
            &handle,
            u,
            Location::new(21.5, 4.0, -46.5, -90.0, 0.0, true),
        )
        .await?;
        // Single-packet tunnel straight through the 1-block stone wall at x=22
        c.send_position(23.5, 4.0, -46.5, true).await?;
        let (sb_x, _) = c
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::PlayerPositionAndLook { x, .. } if *x < 22.0 => Some(*x),
                _ => None,
            })
            .await
            .context("Check 5b Phase 1-block tunnel setback")?;
        assert!(sb_x < 22.0);
        assert!(has_check(&v_log, u, CheckType::Phase));
        c.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 6. Timer: sustained 1.35x packet rate on BOTH 1.8.9 AND 1.21.4 (even stationary!)
    // ------------------------------------------------------------------------
    for (ver, name, x_off) in [
        (ProtocolVersion::V1_8_9, "CheatTimer189", -30.5),
        (ProtocolVersion::V1_21_4, "CheatTimer121", -34.5),
    ] {
        let (mut c, u, _) = login_active(addr, ver, name, &handle).await?;
        teleport_ground_active(
            &mut c,
            &handle,
            u,
            Location::new(x_off, 4.0, -30.5, 0.0, 0.0, true),
        )
        .await?;
        // 1.35x packet rate = ~37ms/pkt; send up to 85 stationary PosRot packets at 35ms interval
        // so 1.35x Timer drains post-teleport pause credit and reliably flags `CheckType::Timer`.
        for _ in 0..85 {
            if has_check(&v_log, u, CheckType::Timer) {
                break;
            }
            if c.send_position_and_look(x_off, 4.0, -30.5, 0.0, 0.0, true)
                .await
                .is_err()
            {
                break;
            }
            let _ = c.collect_for(Duration::from_millis(35), true).await;
        }
        let _ = c.collect_for(Duration::from_millis(80), true).await;
        assert!(
            has_check(&v_log, u, CheckType::Timer),
            "Timer (1.35x stationary on {ver}) did not flag: {:?}",
            violations_for(&v_log, u)
        );
        c.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 7. Velocity: taking PvP KB and responding with dy=0.0, dx=0.0 -> FLAGGED
    // ------------------------------------------------------------------------
    {
        let (mut c_vel, u_vel, eid_vel) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatAntiKB", &handle).await?;
        teleport_ground_active(
            &mut victim_b,
            &handle,
            u_vic_b,
            Location::new(-10.5, 4.0, -20.5, 0.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut c_vel,
            &handle,
            u_vel,
            Location::new(-10.5, 4.0, -18.5, 180.0, 0.0, true),
        )
        .await?;
        victim_b
            .send_use_entity(eid_vel, UseEntityAction::Attack)
            .await?;
        let (_, _) = c_vel
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(pkt, PlayClientbound::EntityVelocity { entity_id, velocity_y, .. } if *entity_id == eid_vel && *velocity_y > 0)
                    .then_some(())
            })
            .await
            .context("Check 7 expected EntityVelocity on AntiKB cheater")?;
        // Ignore knockback completely while echoing TransactionPings like a real client (0% AntiKB)
        for _ in 0..18 {
            c_vel.send_position(-10.5, 4.0, -18.5, true).await?;
            let _ = c_vel.collect_for(Duration::from_millis(55), true).await?;
            if has_check(&v_log, u_vel, CheckType::Velocity) {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            has_check(&v_log, u_vel, CheckType::Velocity),
            "Velocity (0% AntiKB) did not flag: {:?}",
            violations_for(&v_log, u_vel)
        );
        c_vel.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 8. Reach: attacking player from 3.85 blocks away in Survival -> FLAGGED & damage cancelled
    // ------------------------------------------------------------------------
    {
        let (mut c_reach, u_reach, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatReach", &handle).await?;
        teleport_ground_active(
            &mut c_reach,
            &handle,
            u_reach,
            Location::new(0.5, 4.0, 10.5, -90.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut victim_a,
            &handle,
            u_vic_a,
            Location::new(4.35, 4.0, 10.5, 90.0, 0.0, true), // 3.85 blocks away!
        )
        .await?;
        // Wait > 600ms so VictimA's AABB history only contains (4.35, 4.0, 10.5)
        tokio::time::sleep(Duration::from_millis(650)).await;
        victim_a.send_player_on_ground(true).await?;
        tokio::time::sleep(Duration::from_millis(55)).await;

        // Under default config (setback_vl=3.0, added_vl=2.0), 1st hit flags VL=2.0, 2nd hit VL=4.0 cancels damage!
        c_reach
            .send_use_entity(eid_vic_a, UseEntityAction::Attack)
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        handle.set_health(u_vic_a, 20.0, 20);
        let _ = victim_a.collect_for(Duration::from_millis(60), true).await?;

        c_reach
            .send_use_entity(eid_vic_a, UseEntityAction::Attack)
            .await?;
        let vic_pkts = victim_a.collect_for(Duration::from_millis(150), true).await?;
        assert!(
            !vic_pkts
                .iter()
                .any(|p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)),
            "Reach attack (VL>=setback_vl) was NOT cancelled on victim!"
        );
        assert!(
            has_check(&v_log, u_reach, CheckType::Reach),
            "Reach (3.85 blocks) did not flag: {:?}",
            violations_for(&v_log, u_reach)
        );
        c_reach.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 9. KillAura: (a) backwards 160° FOV, (b) MultiAura 0 move pkts, (c) through 2-block wall
    // ------------------------------------------------------------------------
    // 9a: Backwards 160° FOV
    {
        let (mut c_ka, u_ka, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatKaFov", &handle).await?;
        teleport_ground_active(
            &mut c_ka,
            &handle,
            u_ka,
            Location::new(0.5, 4.0, 16.5, 160.0, 0.0, true), // facing North-ish (160° away from South victim)
        )
        .await?;
        teleport_ground_active(
            &mut victim_a,
            &handle,
            u_vic_a,
            Location::new(0.5, 4.0, 18.5, 180.0, 0.0, true),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(650)).await;

        c_ka.send_use_entity(eid_vic_a, UseEntityAction::Attack)
            .await?;
        // Send next tick's PosLook still facing 160° away (resolves 1.8.9 pre-move flick-hit deferral).
        c_ka.send_position_and_look(0.5, 4.0, 16.5, 160.0, 0.0, true)
            .await?;
        let _ = c_ka.collect_for(Duration::from_millis(80), true).await?;
        handle.set_health(u_vic_a, 20.0, 20);
        let _ = victim_a.collect_for(Duration::from_millis(60), true).await?;

        c_ka.send_use_entity(eid_vic_a, UseEntityAction::Attack)
            .await?;
        c_ka.send_position_and_look(0.5, 4.0, 16.5, 160.0, 0.0, true)
            .await?;
        let _ = c_ka.collect_for(Duration::from_millis(60), true).await?;
        let vic_pkts = victim_a.collect_for(Duration::from_millis(150), true).await?;
        assert!(
            !vic_pkts
                .iter()
                .any(|p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)),
            "KillAura FOV attack was NOT cancelled!"
        );
        assert!(has_check(&v_log, u_ka, CheckType::KillAura));
        c_ka.disconnect().await?;
    }

    // 9b: True MultiAura (2 distant victims with 0 movement packets between hits)
    {
        let (mut c_ka, u_ka, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatKaMulti", &handle).await?;
        teleport_ground_active(
            &mut c_ka,
            &handle,
            u_ka,
            Location::new(0.5, 4.0, 22.5, 0.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut victim_a,
            &handle,
            u_vic_a,
            Location::new(-1.0, 4.0, 24.3, 180.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut victim_b,
            &handle,
            u_vic_b,
            Location::new(2.0, 4.0, 24.3, 180.0, 0.0, true),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(650)).await;

        // Warm-up rounds (4 rounds) to fill the 2-hit MultiAura buffer and cross setback_vl = 3.0
        for _ in 0..4 {
            c_ka.send_player_on_ground(true).await?;
            c_ka.send_animation().await?;
            c_ka.send_use_entity(eid_vic_a, UseEntityAction::Attack)
                .await?;
            c_ka.send_animation().await?;
            c_ka.send_use_entity(eid_vic_b, UseEntityAction::Attack)
                .await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            handle.set_health(u_vic_b, 20.0, 20);
            let _ = victim_b.collect_for(Duration::from_millis(60), true).await?;
        }

        // Round 5: VL >= 3.0 -> 2nd hit cancelled!
        c_ka.send_player_on_ground(true).await?;
        c_ka.send_animation().await?;
        c_ka.send_use_entity(eid_vic_a, UseEntityAction::Attack)
            .await?;
        c_ka.send_animation().await?;
        c_ka.send_use_entity(eid_vic_b, UseEntityAction::Attack)
            .await?;
        let vic_b_pkts = victim_b.collect_for(Duration::from_millis(150), true).await?;
        assert!(
            !vic_b_pkts
                .iter()
                .any(|p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)),
            "KillAura MultiAura 2nd hit was NOT cancelled!"
        );
        assert!(
            violations_for(&v_log, u_ka)
                .iter()
                .any(|r| r.check_name == CheckType::KillAura.display_name_zh()
                    && r.detail.contains("多个目标")),
            "KillAura MultiAura did not flag: {:?}",
            violations_for(&v_log, u_ka)
        );
        c_ka.disconnect().await?;
    }

    // 9c: Attacking through a solid 2-block-thick stone wall
    {
        fill_blocks(&world, -3, 4, 4, 7, 29, 30, BlockState::new(1, 0));
        let (mut c_ka, u_ka, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatKaWall", &handle).await?;
        teleport_ground_active(
            &mut c_ka,
            &handle,
            u_ka,
            Location::new(0.5, 4.0, 28.4, 0.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            &mut victim_a,
            &handle,
            u_vic_a,
            Location::new(0.5, 4.0, 31.3, 180.0, 0.0, true), // 2.9 blocks center-to-center, 2-block wall between
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(650)).await;

        for _ in 0..2 {
            c_ka.send_use_entity(eid_vic_a, UseEntityAction::Attack)
                .await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
            handle.set_health(u_vic_a, 20.0, 20);
            let _ = victim_a.collect_for(Duration::from_millis(60), true).await?;
        }

        // 3rd hit crosses 2-hit wall buffer + setback_vl = 3.0 -> cancelled!
        c_ka.send_use_entity(eid_vic_a, UseEntityAction::Attack)
            .await?;
        let vic_pkts = victim_a.collect_for(Duration::from_millis(150), true).await?;
        assert!(
            !vic_pkts
                .iter()
                .any(|p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0)),
            "KillAura wall-occlusion attack was NOT cancelled!"
        );
        assert!(
            violations_for(&v_log, u_ka)
                .iter()
                .any(|r| r.check_name == CheckType::KillAura.display_name_zh()
                    && r.detail.contains("墙体")),
            "KillAura wall occlusion did not flag: {:?}",
            violations_for(&v_log, u_ka)
        );
        c_ka.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 10. AutoClicker: (a) 26 CPS click flood, (b) 60ms zero-variance non-50ms bot (22+ clicks)
    // ------------------------------------------------------------------------
    // Keep VictimB alive during AutoClicker flood
    let ac_heal_handle = Arc::clone(&handle);
    server
        .plugin_events()
        .register::<PlayerDamageEvent, _>("keep-alive-ac", EventPriority::Normal, move |ev| {
            if ev.uuid == u_vic_b {
                ev.damage = 0.01;
                ac_heal_handle.set_health(u_vic_b, 20.0, 20);
            }
        });
    teleport_ground_active(
        &mut victim_b,
        &handle,
        u_vic_b,
        Location::new(-20.5, 4.0, 12.5, 180.0, 0.0, true),
    )
    .await?;
    {
        let (mut c_ac, u_ac, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatAcCps", &handle).await?;
        teleport_ground_active(
            &mut c_ac,
            &handle,
            u_ac,
            Location::new(-20.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        // 26 CPS click flood over ~800ms
        for i in 0..28 {
            if i % 2 == 0 {
                c_ac.send_player_on_ground(true).await?;
            }
            c_ac.send_animation().await?;
            c_ac.send_use_entity(eid_vic_b, UseEntityAction::Attack)
                .await?;
            tokio::time::sleep(Duration::from_millis(32)).await;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            has_check(&v_log, u_ac, CheckType::AutoClicker),
            "AutoClicker (26 CPS flood) did not flag: {:?}",
            violations_for(&v_log, u_ac)
        );
        c_ac.disconnect().await?;
    }
    {
        let (mut c_bot, u_bot, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatAcBot", &handle).await?;
        teleport_ground_active(
            &mut c_bot,
            &handle,
            u_bot,
            Location::new(-20.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        // 60ms zero-variance non-50ms bot over 24 clicks
        let start = Instant::now();
        for i in 0..24u64 {
            let target = start + Duration::from_millis(i * 60);
            let now = Instant::now();
            if target > now {
                let rem = target - now;
                if rem > Duration::from_millis(2) {
                    tokio::time::sleep(rem - Duration::from_millis(2)).await;
                }
                while Instant::now() < target {
                    std::hint::spin_loop();
                }
            }
            c_bot.send_animation().await?;
            c_bot
                .send_use_entity(eid_vic_b, UseEntityAction::Attack)
                .await?;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            has_check(&v_log, u_bot, CheckType::AutoClicker),
            "AutoClicker (60ms zero-variance bot) did not flag: {:?}",
            violations_for(&v_log, u_bot)
        );
        c_bot.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 11. Scaffold: (a) AirPlace, (b) 7.5-block reach place, (c) backwards-facing placement
    // ------------------------------------------------------------------------
    {
        let (mut c_sc, u_sc, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatScaf", &handle).await?;
        assert!(handle.set_player_slot(u_sc, 36, Some(ItemStack::new(35, 64, 0))));
        c_sc.send_held_item_change(0).await?;
        teleport_ground_active(
            &mut c_sc,
            &handle,
            u_sc,
            Location::new(-40.5, 4.0, 0.5, -90.0, 0.0, true),
        )
        .await?;

        // 11a: AirPlace in empty air at (-40, 8, 0) (2 attempts -> VL=5.0 >= setback_vl=3.0 -> cancelled!)
        fill_blocks(&world, -42, -38, 6, 10, -2, 2, BlockState::AIR);
        c_sc.place_block_at(BlockPos::new(-40, 7, 0), 1, 35, 0)
            .await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let air_pos = BlockPos::new(-40, 8, 0);
        world.set_block(air_pos, BlockState::AIR);
        c_sc.place_block_at(BlockPos::new(-40, 7, 0), 1, 35, 0)
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(world.get_block(air_pos).is_air(), "Scaffold AirPlace was NOT cancelled!");
        assert!(
            violations_for(&v_log, u_sc)
                .iter()
                .any(|r| r.check_name == CheckType::Scaffold.display_name_zh()
                    && r.detail.contains("凌空")),
            "Scaffold AirPlace did not flag: {:?}",
            violations_for(&v_log, u_sc)
        );

        // 11b: 7.5-block reach place against stone at (-32, 4, 0) -> target (-33, 4, 0)
        world.set_block(BlockPos::new(-32, 4, 0), BlockState::new(1, 0));
        let reach_target = BlockPos::new(-33, 4, 0);
        world.set_block(reach_target, BlockState::AIR);
        c_sc.place_block_at(BlockPos::new(-32, 4, 0), 4, 35, 0)
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            world.get_block(reach_target).is_air(),
            "Scaffold 7.5-block reach place was NOT cancelled!"
        );
        assert!(
            violations_for(&v_log, u_sc)
                .iter()
                .any(|r| r.check_name == CheckType::Scaffold.display_name_zh()
                    && r.detail.contains("距离")),
            "Scaffold reach did not flag: {:?}",
            violations_for(&v_log, u_sc)
        );

        // 11c: Backwards-facing placement (facing West yaw=90, placing to the East at (-38, 4, 0))
        // Turn West and wait past the 150ms `prev_tick_angles` grace, then send 3 unconfirmed
        // backwards placements (~135ms apart, accounting for -0.05/tick buffer decay) so
        // `scaffold_angle_buffer` crosses 2.0 and flags & cancels the 3rd placement.
        c_sc.send_look(90.0, 0.0, true).await?;
        tokio::time::sleep(Duration::from_millis(180)).await;
        let back_target = BlockPos::new(-38, 4, 0);
        for _ in 0..3 {
            c_sc.send_look(90.0, 0.0, true).await?;
            tokio::time::sleep(Duration::from_millis(55)).await;
            world.set_block(back_target, BlockState::AIR);
            c_sc.place_block_at(BlockPos::new(-38, 3, 0), 1, 35, 0)
                .await?;
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
        assert!(
            world.get_block(back_target).is_air(),
            "Scaffold backwards placement was NOT cancelled!"
        );
        assert!(
            violations_for(&v_log, u_sc)
                .iter()
                .any(|r| r.check_name == CheckType::Scaffold.display_name_zh()
                    && r.detail.contains("视角")),
            "Scaffold backwards look did not flag: {:?}",
            violations_for(&v_log, u_sc)
        );
        c_sc.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 12. FastBreak: (a) Obsidian/End Stone in 1 tick bare hand, (b) Nuker 3 stone in 1 client tick
    // ------------------------------------------------------------------------
    {
        let (mut c_fb, u_fb, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatFastBrk", &handle).await?;
        teleport_ground_active(
            &mut c_fb,
            &handle,
            u_fb,
            Location::new(-50.5, 4.0, 0.5, -90.0, 0.0, true),
        )
        .await?;

        // 12a: Obsidian (49) & End Stone (121) broken in 1 client tick with bare hand -> FLAGGED & reverted
        let obs_pos = BlockPos::new(-49, 4, 0);
        let end_pos = BlockPos::new(-49, 4, 1);
        world.set_block(obs_pos, BlockState::new(49, 0));
        world.set_block(end_pos, BlockState::new(121, 0));

        c_fb.send_digging(0, obs_pos, 4).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        c_fb.send_digging(2, obs_pos, 4).await?;
        let (obs_rev, _) = c_fb
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == obs_pos => Some(*block_state),
                _ => None,
            })
            .await
            .context("Check 12a FastBreak Obsidian revert")?;
        assert_eq!(obs_rev.block_id(), 49);
        assert_eq!(world.get_block(obs_pos).block_id(), 49);

        c_fb.send_digging(0, end_pos, 4).await?;
        tokio::time::sleep(Duration::from_millis(50)).await;
        c_fb.send_digging(2, end_pos, 4).await?;
        let (end_rev, _) = c_fb
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == end_pos => Some(*block_state),
                _ => None,
            })
            .await
            .context("Check 12a FastBreak End Stone revert")?;
        assert_eq!(end_rev.block_id(), 121);
        assert_eq!(world.get_block(end_pos).block_id(), 121);
        assert!(has_check(&v_log, u_fb, CheckType::FastBreak));
        c_fb.disconnect().await?;
    }
    {
        // 12b: Nuker breaking 3 stone blocks in 1 client tick -> FLAGGED & reverted
        let (mut c_nk, u_nk, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatNuker", &handle).await?;
        teleport_ground_active(
            &mut c_nk,
            &handle,
            u_nk,
            Location::new(-50.5, 4.0, 5.5, -90.0, 0.0, true),
        )
        .await?;
        let stones = [
            BlockPos::new(-49, 4, 4),
            BlockPos::new(-49, 4, 5),
            BlockPos::new(-49, 4, 6),
        ];
        for &p in &stones {
            world.set_block(p, BlockState::new(1, 0));
        }
        c_nk.send_player_on_ground(true).await?;
        // Send FINISH on 3 stone blocks inside the exact same client tick (0 movement packets between)
        for &p in &stones {
            c_nk.send_digging(2, p, 4).await?;
        }
        let (rev_st, _) = c_nk
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == stones[2] => Some(*block_state),
                _ => None,
            })
            .await
            .context("Check 12b FastBreak Nuker revert")?;
        assert_eq!(rev_st.block_id(), 1);
        assert_eq!(world.get_block(stones[2]).block_id(), 1);
        assert!(
            violations_for(&v_log, u_nk)
                .iter()
                .any(|r| r.check_name == CheckType::FastBreak.display_name_zh()
                    && r.detail.contains("范围秒挖")),
            "FastBreak Nuker did not flag: {:?}",
            violations_for(&v_log, u_nk)
        );
        c_nk.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 13. BedFucker: breaking completely encased bed inside 3x3x3 stone shell -> FLAGGED & reverted
    // ------------------------------------------------------------------------
    {
        let bed_pos = BlockPos::new(-60, 5, 0);
        fill_blocks(&world, -61, -59, 4, 6, -1, 1, BlockState::new(1, 0));
        world.set_block(bed_pos, BlockState::new(26, 0));

        let (mut c_bf, u_bf, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatBedFkr", &handle).await?;
        teleport_ground_active(
            &mut c_bf,
            &handle,
            u_bf,
            Location::new(-63.5, 4.0, 0.5, -90.0, 0.0, true),
        )
        .await?;
        c_bf.send_digging(0, bed_pos, 4).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        c_bf.send_digging(2, bed_pos, 4).await?;
        let (bed_rev, _) = c_bf
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } if *location == bed_pos => Some(*block_state),
                _ => None,
            })
            .await
            .context("Check 13 BedFucker revert")?;
        assert_eq!(bed_rev.block_id(), 26);
        assert_eq!(world.get_block(bed_pos).block_id(), 26);
        assert!(has_check(&v_log, u_bf, CheckType::BedFucker));
        c_bf.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 14. BadPackets: (a) pitch=120, (b) self-attack in non-PvP world,
    //                 (c) invalid held slot 99, (d) spoofed PlayerAbilities{flying:true} in Survival
    // ------------------------------------------------------------------------
    // 14a + 14c + 14d (and verify default max_vl=5.0 kick escalation emits AnticheatPunishEvent!)
    {
        let (mut c_bp1, u_bp1, _) =
            login_active(addr, ProtocolVersion::V1_8_9, "CheatBadPkt1", &handle).await?;
        // (a) pitch = 120.0
        c_bp1.send_look(0.0, 120.0, true).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            violations_for(&v_log, u_bp1)
                .iter()
                .any(|r| r.check_name == CheckType::BadPackets.display_name_zh()
                    && r.detail.contains("俯仰角")),
            "BadPackets pitch=120 did not flag: {:?}",
            violations_for(&v_log, u_bp1)
        );
        // (c) invalid held slot 99
        c_bp1.send_held_item_change(99).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            violations_for(&v_log, u_bp1)
                .iter()
                .any(|r| r.check_name == CheckType::BadPackets.display_name_zh()
                    && r.detail.contains("slot=99")),
            "BadPackets slot=99 did not flag: {:?}",
            violations_for(&v_log, u_bp1)
        );
        // (d) spoofed PlayerAbilities { flying: true } in Survival (hits VL=6.0 >= default max_vl=5.0 -> kick!)
        c_bp1
            .send_player_abilities(PlayerAbilities {
                invulnerable: false,
                flying: true,
                allow_flying: false,
                creative_mode: false,
                flying_speed: 0.05,
                walking_speed: 0.1,
            })
            .await?;
        let (kick_txt, _) = c_bp1
            .recv_until(Duration::from_secs(3), false, |pkt| match pkt {
                PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
                _ => None,
            })
            .await
            .context("Check 14d BadPackets default max_vl kick")?;
        assert!(
            kick_txt.contains("疑似作弊")
                && !kick_txt.contains("BadPackets")
                && !kick_txt.contains("异常发包")
                && !kick_txt.contains("VL")
                && !kick_txt.contains("[反作弊]"),
            "kick text must be generic without leaking check name or VL: {kick_txt}"
        );
        assert!(
            violations_for(&v_log, u_bp1)
                .iter()
                .any(|r| r.check_name == CheckType::BadPackets.display_name_zh()
                    && r.detail.contains("飞行")),
            "BadPackets spoofed flying did not flag: {:?}",
            violations_for(&v_log, u_bp1)
        );
        assert!(
            p_log.lock().unwrap().iter().any(|p| p.uuid == u_bp1
                && p.check_name == CheckType::BadPackets.display_name_zh()
                && p.action == "kick"
                && p.vl >= 5.0),
            "missing AnticheatPunishEvent on BadPackets kick: {:?}",
            p_log.lock().unwrap()
        );
    }

    // 14d standalone on 1.21.4 (verify non-kick resync of PlayerAbilities { flying: false } too)
    {
        let (mut c_ab, u_ab, _) =
            login_active(addr, ProtocolVersion::V1_21_4, "CheatFlyAbil", &handle).await?;
        c_ab.send_player_abilities(PlayerAbilities {
            invulnerable: false,
            flying: true,
            allow_flying: false,
            creative_mode: false,
            flying_speed: 0.05,
            walking_speed: 0.1,
        })
        .await?;
        let (resynced, _) = c_ab
            .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                PlayClientbound::PlayerAbilities(ab) if !ab.flying && !ab.allow_flying => Some(*ab),
                _ => None,
            })
            .await
            .context("Check 14d expected resynced PlayerAbilities(flying=false)")?;
        assert!(!resynced.flying && !resynced.allow_flying);
        assert!(has_check(&v_log, u_ab, CheckType::BadPackets));
        c_ab.disconnect().await?;
    }

    // 14b: Self-attack in a non-PvP world (world.pvp == false) -> STILL flags BadPackets!
    {
        let (non_pvp_srv, np_vlog, _) = start_default_ac_server(false)?;
        let np_addr = non_pvp_srv.local_addr();
        let np_handle = non_pvp_srv.server_handle();
        let (mut c_self, u_self, eid_self) =
            login_active(np_addr, ProtocolVersion::V1_21_5, "CheatSelfAtk", &np_handle).await?;
        c_self
            .send_use_entity(eid_self, UseEntityAction::Attack)
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            violations_for(&np_vlog, u_self)
                .iter()
                .any(|r| r.check_name == CheckType::BadPackets.display_name_zh()
                    && r.detail.contains("自己")),
            "BadPackets self-attack in non-PvP world did not flag: {:?}",
            violations_for(&np_vlog, u_self)
        );
        c_self.disconnect().await?;
        non_pvp_srv.shutdown();
    }

    // Verify ALL 14 checks fired at least once across Test 3!
    let triggered_checks: HashSet<String> = v_log
        .lock()
        .unwrap()
        .iter()
        .map(|r| r.check_name.clone())
        .collect();
    for check in CheckType::ALL {
        assert!(
            triggered_checks.contains(check.display_name_zh()),
            "check {:?} ({}) was NOT triggered in Test 3! triggered={triggered_checks:?}",
            check,
            check.display_name_zh()
        );
    }

    victim_a.disconnect().await?;
    victim_b.disconnect().await?;
    server.shutdown();
    Ok(())
}
