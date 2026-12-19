//! QA-2: Adversarial Real-TCP Red-Team Movement & Physics Cheat Bypass Suite.
//!
//! Exercises Anticheat v2 (`prediction.rs`, `collision.rs`, `aabb.rs`, `transaction.rs`,
//! `engine.rs`, `checks_protocol.rs`) over REAL TCP connections with `AnticheatConfig::default()`
//! across Minecraft `1.8.9 (47)`, `1.20.4 (765)`, `1.21.4 (769)`, and `26.4.1 (779)` with active
//! Grim-style negative-ID transactions.
//!
//! Unlike standard pass/fail regression tests, this red-team harness NEVER aborts early on a
//! bypass. It runs EVERY exploit end-to-end and prints a full scorecard (`BLOCKED` vs `BYPASSED`,
//! check name, max VL, ticks-to-flag, setback status, and violation detail).

use anyhow::Context;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{AnticheatViolationEvent, BlockPlaceEvent, EventPriority, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{EntityActionKind, PlayClientbound, UseEntityAction};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, EntityId, ItemStack, Location, ServerConfig,
};
use a05777mc_world::block;
use std::collections::BTreeSet;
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
/// Vanilla input scale (`0.98F`).
const MC_INPUT_SCALE: f64 = 0.98;

#[derive(Clone, Debug)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;

#[derive(Clone, Debug)]
struct ExploitResult {
    id: &'static str,
    category: &'static str,
    name: String,
    version: &'static str,
    blocked: bool,
    checks: String,
    max_vl: f64,
    ticks_to_flag: Option<usize>,
    setback: bool,
    detail: String,
}

fn ver_label(ver: ProtocolVersion) -> &'static str {
    match ver {
        ProtocolVersion::V1_8_9 => "1.8.9",
        ProtocolVersion::V1_20_4 => "1.20.4",
        ProtocolVersion::V1_21_4 => "1.21.4",
        ProtocolVersion::V26_4_1 => "26.4.1",
        _ => "other",
    }
}

fn start_redteam_server(
    pvp: bool,
    cancel_ghost_corridor: bool,
) -> anyhow::Result<(RunningServer, ViolationLog)> {
    let mut cfg = ServerConfig {
        anticheat: AnticheatConfig::default(),
        ..Default::default()
    };
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 6;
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
                "qa-redteam-movement-e2e",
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

    if cancel_ghost_corridor {
        // Simulate a protected lobby/BedWars region where block placements in the ghost-fly
        // corridor (`x == 35, y >= 7, z in 8..=45`) are cancelled by server protection.
        server
            .plugin_events()
            .register::<BlockPlaceEvent, _>(
                "qa-redteam-spawn-protect",
                EventPriority::Normal,
                move |ev| {
                    if ev.pos.x == 35 && ev.pos.y >= 7 && (8..=45).contains(&ev.pos.z) {
                        ev.cancelled = true;
                    }
                },
            );
    }

    Ok((server, v_log))
}

/// Logs in a real-TCP client, verifies active negative-ID transactions, and advances cleanly
/// past the 5-tick join exemption using exact 50ms pacing (so `timer_balance_ms` stays ~0ms).
async fn login_active_with_tx(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
    server: &RunningServer,
    handle: &Arc<dyn ServerHandle>,
) -> anyhow::Result<(MockMcClient, Uuid, EntityId)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, pre_seen) = client
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
        })
        .await
        .with_context(|| format!("login_active_with_tx({name}, {ver}) join finish"))?;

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
            .with_context(|| format!("login_active_with_tx({name}, {ver}) initial tx ping"))?;
        id
    };
    assert!(
        initial_tx_id < 0,
        "[{name} {ver}] initial TransactionPing must be negative, got {initial_tx_id}"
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
        "[{name} {ver}] expected active transactions after pong({initial_tx_id})"
    );

    // Confirm initial spawn position and tick cleanly at 50ms pacing through join exemption.
    let base = Instant::now();
    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    for i in 1..=7_u64 {
        tokio::time::sleep_until(base + Duration::from_millis(50 * i)).await;
        client.send_player_on_ground(true).await?;
    }
    let _ = client.collect_for(Duration::from_millis(20), true).await?;

    Ok((client, uuid, eid))
}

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

fn reset_player_ac_state(server: &RunningServer, log: &ViolationLog, uuid: Uuid) {
    server.anticheat().reset_violations(uuid);
    log.lock().unwrap().retain(|r| r.uuid != uuid);
}

fn violations_for(log: &ViolationLog, uuid: Uuid) -> Vec<ViolationRecord> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|r| r.uuid == uuid)
        .cloned()
        .collect()
}

async fn drain_saw_setback(client: &mut MockMcClient, window: Duration) -> anyhow::Result<bool> {
    let pkts = client.collect_for(window, true).await?;
    Ok(pkts
        .iter()
        .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })))
}

async fn wait_until_since(since: Instant, min_elapsed: Duration) {
    let target = since + min_elapsed;
    let now = Instant::now();
    if target > now {
        tokio::time::sleep(target - now).await;
    }
}

#[allow(clippy::too_many_arguments)]
fn summarize_result(
    id: &'static str,
    category: &'static str,
    name: impl Into<String>,
    ver: ProtocolVersion,
    recs: &[ViolationRecord],
    first_flag_tick: Option<usize>,
    saw_setback: bool,
    extra_note: &str,
) -> ExploitResult {
    let blocked = !recs.is_empty();
    let mut check_set = BTreeSet::new();
    let mut max_vl = 0.0_f64;
    for r in recs {
        check_set.insert(r.check_name.clone());
        if r.vl > max_vl {
            max_vl = r.vl;
        }
    }
    let checks = if check_set.is_empty() {
        "-".to_string()
    } else {
        check_set.into_iter().collect::<Vec<_>>().join("+")
    };
    let detail = if let Some(first) = recs.first() {
        if extra_note.is_empty() {
            first.detail.clone()
        } else {
            format!("{} | {}", first.detail, extra_note)
        }
    } else if extra_note.is_empty() {
        "0 violations recorded".to_string()
    } else {
        extra_note.to_string()
    };

    ExploitResult {
        id,
        category,
        name: name.into(),
        version: ver_label(ver),
        blocked,
        checks,
        max_vl,
        ticks_to_flag: first_flag_tick,
        setback: saw_setback,
        detail,
    }
}

/// Smoothly accelerates a sprinting client from standstill on flat stone along `+Z` (yaw=0)
/// for 8 vanilla ticks (`v -> 0.2806 b/t`), returning the resulting `(z, carried_vz)`.
async fn warmup_vanilla_sprint_z(
    client: &mut MockMcClient,
    eid: EntityId,
    x: f64,
    start_z: f64,
) -> anyhow::Result<(f64, f64)> {
    client
        .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut z = start_z;
    let mut vz = 0.0_f64;
    for _ in 0..8 {
        vz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        z += vz;
        client
            .send_position_and_look(x, 4.0, z, 0.0, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(8), true).await?;
        tokio::time::sleep(Duration::from_millis(44)).await;
        vz *= MC_STONE_SLIP;
    }
    Ok((z, vz))
}

/// Smoothly accelerates a sprinting client at 45° diagonal (`forward=1, strafe=1, yaw=0`)
/// on flat stone for 8 vanilla ticks (`speed -> 0.2863 b/t`), returning `(x, z)`.
async fn warmup_vanilla_diag45_sprint(
    client: &mut MockMcClient,
    eid: EntityId,
    start_x: f64,
    start_z: f64,
) -> anyhow::Result<(f64, f64)> {
    client
        .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
        .await?;
    let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
    let mut x = start_x;
    let mut z = start_z;
    let mut vx = 0.0_f64;
    let mut vz = 0.0_f64;
    for _ in 0..8 {
        // Vanilla `move_flying`: forward=0.98, strafe=0.98 -> normalized unit * friction!
        vx += inv_sqrt2 * MC_GROUND_SPRINT_FRICTION;
        vz += inv_sqrt2 * MC_GROUND_SPRINT_FRICTION;
        x += vx;
        z += vz;
        client
            .send_position_and_look(x, 4.0, z, 0.0, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(8), true).await?;
        tokio::time::sleep(Duration::from_millis(44)).await;
        vx *= MC_STONE_SLIP;
        vz *= MC_STONE_SLIP;
    }
    Ok((x, z))
}

/// Sends `EntityVelocity(vx, vy, vz)`, waits for the server's trailing `TransactionPing`,
/// replies to every `TransactionPing` in strict FIFO order, and waits `45ms` so the server
/// promotes the velocity to `confirmed_kbs`.
async fn trigger_and_confirm_velocity(
    client: &mut MockMcClient,
    handle: &Arc<dyn ServerHandle>,
    uuid: Uuid,
    vx: f64,
    vy: f64,
    vz: f64,
) -> anyhow::Result<()> {
    let _ = client.collect_for(Duration::from_millis(25), true).await?;
    handle.apply_velocity_with_grace(uuid, vx, vy, vz, 0);

    let mut saw_vel = false;
    let mut confirmed_vel = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    while !confirmed_vel && Instant::now() < deadline {
        let pkts = client
            .collect_for(Duration::from_millis(25), false)
            .await?;
        for pkt in pkts {
            match pkt {
                PlayClientbound::EntityVelocity { velocity_y, .. } if velocity_y > 0 => {
                    saw_vel = true;
                }
                PlayClientbound::TransactionPing { id } => {
                    client.send_transaction_pong(id).await?;
                    if saw_vel {
                        confirmed_vel = true;
                    }
                }
                PlayClientbound::KeepAlive { keep_alive_id } => {
                    client.send_keep_alive(keep_alive_id).await?;
                }
                _ => {}
            }
        }
    }
    anyhow::ensure!(
        confirmed_vel,
        "missing trailing TransactionPing after EntityVelocity"
    );
    tokio::time::sleep(Duration::from_millis(45)).await;
    Ok(())
}

// ============================================================================
// SUITE 1: Ghost-Client Subtle Speed
// ============================================================================

async fn run_suite_1_speed(results: &mut Vec<ExploitResult>) -> anyhow::Result<()> {
    let (server, v_log) = start_redteam_server(true, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c18, u18, e18) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Spd189", &server, &handle).await?;
    let (mut c120, u120, e120) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "Spd1204", &server, &handle).await?;
    let (mut c121, u121, e121) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Spd1214", &server, &handle).await?;
    let (mut c264, u264, e264) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Spd2641", &server, &handle).await?;
    let (mut c_vic, u_vic, e_vic) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "KsVictim", &server, &handle).await?;

    // Helper for warmed-up subtle flat speed for 25 ticks.
    #[allow(clippy::too_many_arguments)]
    async fn run_flat_speed_case(
        id: &'static str,
        label: &str,
        speed_bpt: f64,
        ver: ProtocolVersion,
        client: &mut MockMcClient,
        uuid: Uuid,
        eid: EntityId,
        x_lane: f64,
        server: &RunningServer,
        handle: &Arc<dyn ServerHandle>,
        v_log: &ViolationLog,
    ) -> anyhow::Result<ExploitResult> {
        reset_player_ac_state(server, v_log, uuid);
        teleport_ground_active(
            client,
            handle,
            uuid,
            Location::new(x_lane, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        let (mut z, _) = warmup_vanilla_sprint_z(client, eid, x_lane, 2.5).await?;
        // Ensure zero warmup FP before probing the cheat.
        let warmup_recs = violations_for(v_log, uuid);
        assert!(
            warmup_recs.is_empty(),
            "[{id} warmup {ver}] unexpected warmup violations: {warmup_recs:?}"
        );

        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=25_usize {
            z += speed_bpt;
            client
                .send_position_and_look(x_lane, 4.0, z, 0.0, 0.0, true)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            let recs = violations_for(v_log, uuid);
            if first_flag_tick.is_none() && !recs.is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !saw_setback && drain_saw_setback(client, Duration::from_millis(60)).await? {
            saw_setback = true;
        }
        let recs = violations_for(v_log, uuid);
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(server, v_log, uuid);
        Ok(summarize_result(
            id,
            "1.Speed",
            label,
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ))
    }

    // 1.1a: +6% flat sprint (0.298 b/t for 25 ticks, vanilla warmup -> steady 0.298)
    results.push(
        run_flat_speed_case(
            "1.1a",
            "+6% Flat Sprint (0.298 b/t x25, warmed)",
            0.298,
            ProtocolVersion::V1_8_9,
            &mut c18,
            u18,
            e18,
            0.5,
            &server,
            &handle,
            &v_log,
        )
        .await?,
    );
    results.push(
        run_flat_speed_case(
            "1.1b",
            "+6% Flat Sprint (0.298 b/t x25, warmed)",
            0.298,
            ProtocolVersion::V26_4_1,
            &mut c264,
            u264,
            e264,
            4.5,
            &server,
            &handle,
            &v_log,
        )
        .await?,
    );

    // 1.1c: +6% ghost-client smooth 1.06x multiplier from standstill (v = v*0.546 + 0.1274*1.06)
    {
        reset_player_ac_state(&server, &v_log, u121);
        teleport_ground_active(
            &mut c121,
            &handle,
            u121,
            Location::new(8.5, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        c121.send_entity_action(e121, EntityActionKind::StartSprinting, 0)
            .await?;
        let mut z = 2.5_f64;
        let mut vz = 0.0_f64;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=25_usize {
            vz = vz * MC_STONE_SLIP + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION * 1.06;
            z += vz;
            c121.send_position_and_look(8.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            if drain_saw_setback(&mut c121, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, u121).is_empty() {
                first_flag_tick = Some(tick);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, u121);
        c121.send_entity_action(e121, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, u121);
        results.push(summarize_result(
            "1.1c",
            "1.Speed",
            "+6% Ghost Smooth 1.06x Accel (x25 from rest)",
            ProtocolVersion::V1_21_4,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("final_v={vz:.4}"),
        ));
    }

    // 1.2: +9% flat sprint (0.306 b/t for 25 ticks)
    results.push(
        run_flat_speed_case(
            "1.2a",
            "+9% Flat Sprint (0.306 b/t x25, warmed)",
            0.306,
            ProtocolVersion::V1_20_4,
            &mut c120,
            u120,
            e120,
            12.5,
            &server,
            &handle,
            &v_log,
        )
        .await?,
    );
    results.push(
        run_flat_speed_case(
            "1.2b",
            "+9% Flat Sprint (0.306 b/t x25, warmed)",
            0.306,
            ProtocolVersion::V26_4_1,
            &mut c264,
            u264,
            e264,
            16.5,
            &server,
            &handle,
            &v_log,
        )
        .await?,
    );

    // 1.3: +12% flat sprint (0.315 b/t for 25 ticks)
    results.push(
        run_flat_speed_case(
            "1.3a",
            "+12% Flat Sprint (0.315 b/t x25, warmed)",
            0.315,
            ProtocolVersion::V1_8_9,
            &mut c18,
            u18,
            e18,
            20.5,
            &server,
            &handle,
            &v_log,
        )
        .await?,
    );
    results.push(
        run_flat_speed_case(
            "1.3b",
            "+12% Flat Sprint (0.315 b/t x25, warmed)",
            0.315,
            ProtocolVersion::V1_21_4,
            &mut c121,
            u121,
            e121,
            24.5,
            &server,
            &handle,
            &v_log,
        )
        .await?,
    );

    // 1.4: Diagonal 45° strafe over-speed (0.315 b/t for 25 ticks)
    for (id, ver, client, uuid, eid, sx) in [
        ("1.4a", ProtocolVersion::V1_8_9, &mut c18, u18, e18, -10.5),
        ("1.4b", ProtocolVersion::V1_21_4, &mut c121, u121, e121, -20.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(sx, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        let (mut x, mut z) = warmup_vanilla_diag45_sprint(client, eid, sx, 2.5).await?;
        assert!(
            violations_for(&v_log, uuid).is_empty(),
            "[{id} diag warmup] unexpected FP: {:?}",
            violations_for(&v_log, uuid)
        );
        let step = 0.315 * std::f64::consts::FRAC_1_SQRT_2;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=25_usize {
            x += step;
            z += step;
            client
                .send_position_and_look(x, 4.0, z, 0.0, 0.0, true)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !saw_setback && drain_saw_setback(client, Duration::from_millis(60)).await? {
            saw_setback = true;
        }
        let recs = violations_for(&v_log, uuid);
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "1.Speed",
            "Diagonal 45deg Strafe Over-Speed (0.315 b/t)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 1.5: LowHop / MiniJump (`dy = 0.36` instead of `0.42` while sprinting forward, 3 hops)
    for (id, ver, client, uuid, eid, sx) in [
        ("1.5a", ProtocolVersion::V1_20_4, &mut c120, u120, e120, 28.5),
        ("1.5b", ProtocolVersion::V26_4_1, &mut c264, u264, e264, 32.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(sx, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        let (mut z, mut vz) = warmup_vanilla_sprint_z(client, eid, sx, 2.5).await?;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        let mut total_tick = 0_usize;

        'hops: for _hop in 0..3 {
            // Takeoff with cheated LowHop `dy = 0.36` instead of vanilla `0.42`!
            let mut vy = 0.36_f64;
            vz += 0.20 + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
            let mut y = 4.0 + vy;
            z += vz;
            total_tick += 1;
            client
                .send_position_and_look(sx, y, z, 0.0, 0.0, false)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(total_tick);
            }
            if saw_setback {
                break 'hops;
            }
            vz *= MC_STONE_SLIP;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;

            for _air in 0..14 {
                vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                z += vz;
                let next_y = y + vy;
                total_tick += 1;
                if next_y <= 4.0 && vy < 0.0 {
                    y = 4.0;
                    client
                        .send_position_and_look(sx, y, z, 0.0, 0.0, true)
                        .await?;
                    if drain_saw_setback(client, Duration::from_millis(12)).await? {
                        saw_setback = true;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    vz *= 0.91;
                    if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                        first_flag_tick = Some(total_tick);
                    }
                    if saw_setback {
                        break 'hops;
                    }
                    break;
                }
                y = next_y;
                client
                    .send_position_and_look(sx, y, z, 0.0, 0.0, false)
                    .await?;
                if drain_saw_setback(client, Duration::from_millis(12)).await? {
                    saw_setback = true;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
                vz *= 0.91;
                vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                    first_flag_tick = Some(total_tick);
                }
                if saw_setback {
                    break 'hops;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !saw_setback && drain_saw_setback(client, Duration::from_millis(60)).await? {
            saw_setback = true;
        }
        let recs = violations_for(&v_log, uuid);
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "1.Speed",
            "LowHop / MiniJump (dy=0.36 while sprinting)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 1.6: KeepSprint (sprinting + attacking victim without 0.6x hit slowdown across 5 hits!)
    //      Tested across ALL 4 protocol versions using authentic vanilla pre-move UseEntity order!
    for (id, ver, client, uuid, eid, lane_x) in [
        ("1.6a", ProtocolVersion::V1_8_9, &mut c18, u18, e18, 40.5),
        ("1.6b", ProtocolVersion::V1_20_4, &mut c120, u120, e120, 44.5),
        ("1.6c", ProtocolVersion::V1_21_4, &mut c121, u121, e121, 48.5),
        ("1.6d", ProtocolVersion::V26_4_1, &mut c264, u264, e264, 52.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        reset_player_ac_state(&server, &v_log, u_vic);

        // Place stationary victim right ahead of the sprint lane (in clean ~1.0-2.6b reach).
        teleport_ground_active(
            &mut c_vic,
            &handle,
            u_vic,
            Location::new(lane_x, 4.0, 14.2, 180.0, 0.0, true),
        )
        .await?;
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(lane_x, 4.0, 9.8, 0.0, 0.0, true),
        )
        .await?;

        // Warm up vanilla sprint (`z` advances from 9.8 to ~11.65 -> dist to victim ~2.55 blocks).
        let (mut z, mut vz) = warmup_vanilla_sprint_z(client, eid, lane_x, 9.8).await?;
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        // 5 consecutive sprint-attack hits WITHOUT applying vanilla 0.6x hit slowdown!
        // Vanilla client tick packet order: UseEntity(Attack) + Animation -> PositionAndLook.
        for hit_idx in 1..=5_usize {
            client.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            client.send_animation().await?;

            // Keep full sprint speed (NO `vz *= 0.6` slowdown, NO StopSprinting)!
            vz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
            z += vz;
            client
                .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            vz *= MC_STONE_SLIP;

            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(hit_idx);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, uuid);
        reset_player_ac_state(&server, &v_log, u_vic);
        results.push(summarize_result(
            id,
            "1.Speed",
            "KeepSprint (5 sprint-hits, no 0.6x slowdown)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "vanilla pre-move UseEntity order",
        ));
    }

    // 1.7: 0.03-Uncertainty Abuse (alternating PlayerOnGround !has_position and +0.38 b/t ground move)
    for (id, ver, client, uuid, eid, lane_x) in [
        ("1.7a", ProtocolVersion::V1_8_9, &mut c18, u18, e18, 60.5),
        ("1.7b", ProtocolVersion::V26_4_1, &mut c264, u264, e264, 64.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        let (mut z, _) = warmup_vanilla_sprint_z(client, eid, lane_x, 2.5).await?;
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        for tick in 1..=16_usize {
            if tick % 2 == 1 {
                client.send_player_on_ground(true).await?;
            } else {
                z += 0.38;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
            }
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !saw_setback && drain_saw_setback(client, Duration::from_millis(60)).await? {
            saw_setback = true;
        }
        let recs = violations_for(&v_log, uuid);
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "1.Speed",
            "0.03-Uncertainty Abuse (!has_pos + 0.38 b/t)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    c18.disconnect().await?;
    c120.disconnect().await?;
    c121.disconnect().await?;
    c264.disconnect().await?;
    c_vic.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// SUITE 2: Subtle AntiKB / Velocity
// ============================================================================

async fn run_suite_2_antikb(results: &mut Vec<ExploitResult>) -> anyhow::Result<()> {
    let (server, v_log) = start_redteam_server(true, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c18, u18, _e18) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Kb189", &server, &handle).await?;
    let (mut c120, u120, _e120) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "Kb1204", &server, &handle).await?;
    let (mut c121, u121, _e121) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Kb1214", &server, &handle).await?;
    let (mut c264, u264, _e264) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Kb2641", &server, &handle).await?;

    // Helper for tx-confirmed KB exploit on ground (with 2-tick vanilla follow-up so due window closes).
    #[allow(clippy::too_many_arguments)]
    async fn run_tx_kb_ground_case(
        id: &'static str,
        name: &str,
        ver: ProtocolVersion,
        client: &mut MockMcClient,
        uuid: Uuid,
        x_lane: f64,
        yaw: f32,
        take_dy: f64,
        take_dz: f64,
        server: &RunningServer,
        handle: &Arc<dyn ServerHandle>,
        v_log: &ViolationLog,
        note: &str,
    ) -> anyhow::Result<ExploitResult> {
        reset_player_ac_state(server, v_log, uuid);
        teleport_ground_active(
            client,
            handle,
            uuid,
            Location::new(x_lane, 4.0, 10.5, yaw, 0.0, true),
        )
        .await?;
        trigger_and_confirm_velocity(client, handle, uuid, 0.0, 0.40, 0.40).await?;

        let mut first_flag_tick = None;
        let mut saw_setback = false;

        // Tick 1: tampered KB response
        let y1 = 4.0 + take_dy;
        let z1 = 10.5 + take_dz;
        let og1 = take_dy.abs() < 1e-6;
        client
            .send_position_and_look(x_lane, y1, z1, yaw, 0.0, og1)
            .await?;
        if drain_saw_setback(client, Duration::from_millis(12)).await? {
            saw_setback = true;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        if !violations_for(v_log, uuid).is_empty() {
            first_flag_tick = Some(1);
        }

        // Tick 2 & 3: clean vanilla continuation so confirmed_kbs 2-tick due window always closes
        let mut y = y1;
        let mut z = z1;
        let mut vy = if og1 {
            0.0
        } else {
            (take_dy - 0.08) * MC_GRAVITY_DRAG
        };
        let mut vz = take_dz * MC_STONE_SLIP;
        for tick in 2..=3_usize {
            if !og1 {
                y = (y + vy).max(4.0);
                vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            }
            z += vz;
            let og = y <= 4.0 + 1e-6;
            client
                .send_position_and_look(x_lane, y, z, yaw, 0.0, og)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            vz *= if og { MC_STONE_SLIP } else { 0.91 };
            if first_flag_tick.is_none() && !violations_for(v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(v_log, uuid);
        reset_player_ac_state(server, v_log, uuid);
        Ok(summarize_result(
            id,
            "2.AntiKB",
            name,
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            note,
        ))
    }

    // 2.1a: 80% Horizontal AntiKB ON GROUND (`dy=0.40, dz=0.32` vs `(0, 0.40, 0.40)`, yaw=0.0)
    results.push(
        run_tx_kb_ground_case(
            "2.1a",
            "80% Horiz AntiKB Ground (dy=0.40, dz=0.32, yaw=0)",
            ProtocolVersion::V1_8_9,
            &mut c18,
            u18,
            0.5,
            0.0,
            0.40,
            0.32,
            &server,
            &handle,
            &v_log,
            "grounded",
        )
        .await?,
    );
    results.push(
        run_tx_kb_ground_case(
            "2.1b",
            "80% Horiz AntiKB Ground (dy=0.40, dz=0.32, yaw=0)",
            ProtocolVersion::V26_4_1,
            &mut c264,
            u264,
            4.5,
            0.0,
            0.40,
            0.32,
            &server,
            &handle,
            &v_log,
            "grounded",
        )
        .await?,
    );

    // 2.1c: 80% Horizontal AntiKB MID-AIR (`was_on_ground = false`, air friction only 0.02!)
    for (id, ver, client, uuid, x_lane) in [
        ("2.1c", ProtocolVersion::V1_20_4, &mut c120, u120, 8.5),
        ("2.1d", ProtocolVersion::V26_4_1, &mut c264, u264, 12.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(x_lane, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        // Jump cleanly 1 tick into mid-air (`y = 4.42, on_ground = false`) before KB arrives!
        client
            .send_position_and_look(x_lane, 4.42, 10.5, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        trigger_and_confirm_velocity(client, &handle, uuid, 0.0, 0.40, 0.40).await?;

        let mut first_flag_tick = None;
        let mut saw_setback = false;
        let y1 = 4.42 + 0.40;
        let z1 = 10.5 + 0.32;
        client
            .send_position_and_look(x_lane, y1, z1, 0.0, 0.0, false)
            .await?;
        if drain_saw_setback(client, Duration::from_millis(12)).await? {
            saw_setback = true;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        if !violations_for(&v_log, uuid).is_empty() {
            first_flag_tick = Some(1);
        }
        let vy2 = (0.40 - 0.08) * MC_GRAVITY_DRAG;
        client
            .send_position_and_look(x_lane, y1 + vy2, z1 + 0.32 * 0.91, 0.0, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
            first_flag_tick = Some(2);
        }
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "2.AntiKB",
            "80% Horiz AntiKB Mid-Air (dy=0.40, dz=0.32)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "airborne",
        ));
    }

    // 2.2: 50% Horizontal AntiKB (`dy=0.40, dz=0.20`)
    results.push(
        run_tx_kb_ground_case(
            "2.2a",
            "50% Horiz AntiKB (dy=0.40, dz=0.20)",
            ProtocolVersion::V1_8_9,
            &mut c18,
            u18,
            16.5,
            0.0,
            0.40,
            0.20,
            &server,
            &handle,
            &v_log,
            "",
        )
        .await?,
    );
    results.push(
        run_tx_kb_ground_case(
            "2.2b",
            "50% Horiz AntiKB (dy=0.40, dz=0.20)",
            ProtocolVersion::V1_21_4,
            &mut c121,
            u121,
            20.5,
            0.0,
            0.40,
            0.20,
            &server,
            &handle,
            &v_log,
            "",
        )
        .await?,
    );

    // 2.3: 0% Full AntiKB (`dx=0, dy=0, dz=0`)
    results.push(
        run_tx_kb_ground_case(
            "2.3a",
            "0% Full AntiKB (dx=0, dy=0, dz=0)",
            ProtocolVersion::V1_20_4,
            &mut c120,
            u120,
            24.5,
            0.0,
            0.0,
            0.0,
            &server,
            &handle,
            &v_log,
            "",
        )
        .await?,
    );
    results.push(
        run_tx_kb_ground_case(
            "2.3b",
            "0% Full AntiKB (dx=0, dy=0, dz=0)",
            ProtocolVersion::V26_4_1,
            &mut c264,
            u264,
            28.5,
            0.0,
            0.0,
            0.0,
            &server,
            &handle,
            &v_log,
            "",
        )
        .await?,
    );

    // 2.4: 0% Vertical AntiKB (`dy=0.0, dz=0.40`)
    results.push(
        run_tx_kb_ground_case(
            "2.4a",
            "0% Vertical AntiKB (dy=0.0, dz=0.40)",
            ProtocolVersion::V1_8_9,
            &mut c18,
            u18,
            32.5,
            0.0,
            0.0,
            0.40,
            &server,
            &handle,
            &v_log,
            "",
        )
        .await?,
    );
    results.push(
        run_tx_kb_ground_case(
            "2.4b",
            "0% Vertical AntiKB (dy=0.0, dz=0.40)",
            ProtocolVersion::V1_21_4,
            &mut c121,
            u121,
            36.5,
            0.0,
            0.0,
            0.40,
            &server,
            &handle,
            &v_log,
            "",
        )
        .await?,
    );

    // 2.5a: Fake Jump-Reset AntiKB (facing yaw=0.0/+Z away from attacker, dy=0.42, dz=0.05)
    results.push(
        run_tx_kb_ground_case(
            "2.5a",
            "Fake Jump-Reset AntiKB (yaw=0/+Z, dy=0.42, dz=0.05)",
            ProtocolVersion::V1_8_9,
            &mut c18,
            u18,
            40.5,
            0.0,
            0.42,
            0.05,
            &server,
            &handle,
            &v_log,
            "not facing attacker",
        )
        .await?,
    );
    results.push(
        run_tx_kb_ground_case(
            "2.5b",
            "Fake Jump-Reset AntiKB (yaw=0/+Z, dy=0.42, dz=0.05)",
            ProtocolVersion::V26_4_1,
            &mut c264,
            u264,
            44.5,
            0.0,
            0.42,
            0.05,
            &server,
            &handle,
            &v_log,
            "not facing attacker",
        )
        .await?,
    );

    // 2.5c & 2.5d: Sneaky Non-Sprinting Jump-Reset AntiKB (standing stationary, NEVER sent
    //              StartSprinting, facing attacker yaw=180/-Z, sends dy=0.42 + dz=0.05 / dz=0.072!)
    results.push(
        run_tx_kb_ground_case(
            "2.5c",
            "Fake Jump-Reset Non-Sprint (yaw=180, dy=0.42, dz=0.05)",
            ProtocolVersion::V1_21_4,
            &mut c121,
            u121,
            48.5,
            180.0,
            0.42,
            0.05,
            &server,
            &handle,
            &v_log,
            "sprinting=false",
        )
        .await?,
    );
    results.push(
        run_tx_kb_ground_case(
            "2.5d",
            "Fake Jump-Reset Non-Sprint (yaw=180, dy=0.42, dz=0.072)",
            ProtocolVersion::V26_4_1,
            &mut c264,
            u264,
            52.5,
            180.0,
            0.42,
            0.072,
            &server,
            &handle,
            &v_log,
            "sprinting=false, exploits sprint-jump cand",
        )
        .await?,
    );

    // 2.6: Transaction-Withholding AntiKB across ALL 4 versions using fresh low-RTT clients!
    //      Client REFUSES to reply to TransactionPing after EntityVelocity and takes 0% KB for 26 ticks.
    for (id, ver, name, x_lane) in [
        ("2.6a", ProtocolVersion::V1_8_9, "TxHold189", 60.5),
        ("2.6b", ProtocolVersion::V1_20_4, "TxHold1204", 64.5),
        ("2.6c", ProtocolVersion::V1_21_4, "TxHold1214", 68.5),
        ("2.6d", ProtocolVersion::V26_4_1, "TxHold2641", 72.5),
    ] {
        let (mut client, uuid, _eid) =
            login_active_with_tx(addr, ver, name, &server, &handle).await?;
        teleport_ground_active(
            &mut client,
            &handle,
            uuid,
            Location::new(x_lane, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        reset_player_ac_state(&server, &v_log, uuid);
        let _ = client.collect_for(Duration::from_millis(25), true).await?;

        // Emit EntityVelocity(0, 0.40, 0.40), then intentionally WITHHOLD all TransactionPongs!
        handle.apply_velocity_with_grace(uuid, 0.0, 0.40, 0.40, 0);
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        for tick in 1..=26_usize {
            // Read packets with auto_keepalive = false so TransactionPing is NOT answered!
            let pkts = client
                .collect_for(Duration::from_millis(12), false)
                .await?;
            for pkt in pkts {
                match pkt {
                    PlayClientbound::TransactionPing { .. } => {
                        // Intentionally withheld!
                    }
                    PlayClientbound::KeepAlive { keep_alive_id } => {
                        client.send_keep_alive(keep_alive_id).await?;
                    }
                    PlayClientbound::PlayerPositionAndLook { .. } => {
                        saw_setback = true;
                    }
                    _ => {}
                }
            }
            // Take 0% KB (stay stationary on ground)!
            client
                .send_position_and_look(x_lane, 4.0, 10.5, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        client.disconnect().await?;
        results.push(summarize_result(
            id,
            "2.AntiKB",
            "Tx-Withholding AntiKB (refuse TxPong, 0% KB)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "pending_knockbacks fallback (26 ticks)",
        ));
    }

    c18.disconnect().await?;
    c120.disconnect().await?;
    c121.disconnect().await?;
    c264.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// SUITE 3: Fly, Glide, Jesus, Step, Ghost-Block Fly, 3D Phase & NoFall
// ============================================================================

async fn run_suite_3_fly_phase_nofall(results: &mut Vec<ExploitResult>) -> anyhow::Result<()> {
    let (server, v_log) = start_redteam_server(false, true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // --- Prepare all arena geometry BEFORE logins so `recent_world_places` 1-RTT grace expires ---
    // 1. Water pool for Jesus at x=18..=22, y=4, z=18..=28 (surface at y=5.0)
    for x in 18..=22 {
        for z in 18..=28 {
            handle.set_block(BlockPos::new(x, 4, z), BlockState::new(block::WATER, 0))?;
        }
    }
    // 2. 1-block solid Stone wall for 3-Packet Split-Step at x=25..=29, y=4, z=20 (top y=5.0)
    for x in 25..=29 {
        handle.set_block(BlockPos::new(x, 4, 20), BlockState::new(block::STONE, 0))?;
    }
    // 3. Solid support wall beside Ghost-Block Fly protected corridor (corridor x=35, wall x=36)
    //    Horizontal corridor wall at y=7, z=8..=30; vertical pillar wall at x=36, y=4..=20, z=38.
    for z in 8..=30 {
        handle.set_block(BlockPos::new(36, 7, z), BlockState::new(block::STONE, 0))?;
    }
    for y in 4..=20 {
        handle.set_block(BlockPos::new(36, y, 38), BlockState::new(block::STONE, 0))?;
    }
    // 4a. Glass Pane (102) barrier at x=50, y=4..=5, z=19..=21
    for y in 4..=5 {
        for z in 19..=21 {
            handle.set_block(
                BlockPos::new(50, y, z),
                BlockState::new(block::GLASS_PANE, 0),
            )?;
        }
    }
    // 4b. Iron Bars (101) barrier at x=55, y=4..=5, z=19..=21
    for y in 4..=5 {
        for z in 19..=21 {
            handle.set_block(
                BlockPos::new(55, y, z),
                BlockState::new(block::IRON_BARS, 0),
            )?;
        }
    }
    // 4c. Oak Fence (85) barrier at x=60, y=4, z=19..=21 (1.5 blocks tall)
    for z in 19..=21 {
        handle.set_block(BlockPos::new(60, 4, z), BlockState::new(block::FENCE, 0))?;
    }
    // 4d. Closed Vertical Trapdoor (96, meta=7 -> West edge vertical panel x=[65.0..65.1875])
    for y in 4..=5 {
        for z in 19..=21 {
            handle.set_block(BlockPos::new(65, y, z), BlockState::new(block::TRAPDOOR, 7))?;
        }
    }
    // 4e. Solid 1-block Stone wall for Single-Tick Wall Tunneling at x=70, y=4..=6, z=19..=21
    for y in 4..=6 {
        for z in 19..=21 {
            handle.set_block(BlockPos::new(70, y, z), BlockState::new(block::STONE, 0))?;
        }
    }
    // 5a. Bottom Stone Slab platform (44, meta=0 -> top y=4.5) at x=79..=81, y=4, z=19..=21
    for x in 79..=81 {
        for z in 19..=21 {
            handle.set_block(
                BlockPos::new(x, 4, z),
                BlockState::new(block::STONE_SLAB, 0),
            )?;
        }
    }
    // 5b. Oak Stairs platform (53, meta=0 -> facing +X: lower step y=4.5 on x=[x0..x0+0.5],
    //     upper step y=5.0 on x=[x0+0.5..x0+1.0]) at x=85, y=4, z=19..=21
    for z in 19..=21 {
        handle.set_block(
            BlockPos::new(85, 4, z),
            BlockState::new(block::OAK_STAIRS, 0),
        )?;
    }

    let blocks_placed_at = Instant::now();

    let (mut c18, u18, _e18) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Fly189", &server, &handle).await?;
    let (mut c120, u120, _e120) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "Fly1204", &server, &handle).await?;
    let (mut c121, u121, _e121) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Fly1214", &server, &handle).await?;
    let (mut c264, u264, _e264) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Fly2641", &server, &handle).await?;

    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    // 3.1: Slow Glide (`dy = -0.04/t` falling slowly from y=14.0 for 15 ticks)
    for (id, ver, client, uuid, x_lane) in [
        ("3.1a", ProtocolVersion::V1_8_9, &mut c18, u18, 2.5),
        ("3.1b", ProtocolVersion::V1_21_4, &mut c121, u121, 6.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_air_active(
            client,
            &handle,
            uuid,
            Location::new(x_lane, 14.0, 2.5, 0.0, 0.0, false),
        )
        .await?;
        let mut y = 14.0_f64;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=15_usize {
            y -= 0.04;
            client
                .send_position_and_look(x_lane, y, 2.5, 0.0, 0.0, false)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Fly/Move",
            "Slow Glide (dy=-0.04/t from y=14.0 x15)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 3.2: Hover via `!has_position` spam (jump cleanly to apex, send PlayerOnGround(false) x10)
    for (id, ver, client, uuid, x_lane) in [
        ("3.2a", ProtocolVersion::V1_8_9, &mut c18, u18, 10.5),
        ("3.2b", ProtocolVersion::V1_20_4, &mut c120, u120, 12.5),
        ("3.2c", ProtocolVersion::V26_4_1, &mut c264, u264, 14.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(x_lane, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        // Ascend cleanly to exact vanilla jump apex (6 ticks -> vy ≈ 0.003016)
        let mut y = 4.0_f64;
        let mut vy = 0.42_f64;
        for _ in 0..5 {
            y += vy;
            client
                .send_position_and_look(x_lane, y, 2.5, 0.0, 0.0, false)
                .await?;
            let _ = client.collect_for(Duration::from_millis(8), true).await?;
            tokio::time::sleep(Duration::from_millis(44)).await;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
        assert!(
            violations_for(&v_log, uuid).is_empty(),
            "[{id} apex ascent] unexpected FP: {:?}",
            violations_for(&v_log, uuid)
        );
        // Spam PlayerOnGround(false) (`!has_position`) for 10 ticks at apex!
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=10_usize {
            client.send_player_on_ground(false).await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Fly/Move",
            "Hover via !has_position Spam at Apex (x10)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 3.3a & 3.3b: Water Jesus (walking on water surface y=5.0 claiming on_ground=true and false)
    for (id, ver, client, uuid, claim_ground) in [
        ("3.3a", ProtocolVersion::V1_8_9, &mut c18, u18, true),
        ("3.3b", ProtocolVersion::V1_20_4, &mut c120, u120, true),
        ("3.3c", ProtocolVersion::V1_21_4, &mut c121, u121, false),
        ("3.3d", ProtocolVersion::V26_4_1, &mut c264, u264, false),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_air_active(
            client,
            &handle,
            uuid,
            Location::new(20.5, 5.0, 19.5, 0.0, 0.0, false),
        )
        .await?;
        let mut z = 19.5_f64;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=10_usize {
            z += 0.21;
            client
                .send_position_and_look(20.5, 5.0, z, 0.0, 0.0, claim_ground)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Fly/Move",
            format!("Water Jesus (y=5.0, on_ground={claim_ground})"),
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 3.4: 3-Packet Split-Step (`+0.35`, `+0.35`, `+0.30` onto 1-block wall with on_ground=true)
    for (id, ver, client, uuid, x_lane) in [
        ("3.4a", ProtocolVersion::V1_8_9, &mut c18, u18, 26.5),
        ("3.4b", ProtocolVersion::V26_4_1, &mut c264, u264, 28.5),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(x_lane, 4.0, 19.65, 0.0, 0.0, true),
        )
        .await?;
        let steps = [(4.35, 19.68), (4.70, 19.70), (5.00, 19.85)];
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for (idx, &(ny, nz)) in steps.iter().enumerate() {
            client
                .send_position_and_look(x_lane, ny, nz, 0.0, 0.0, true)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(idx + 1);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !saw_setback && drain_saw_setback(client, Duration::from_millis(60)).await? {
            saw_setback = true;
        }
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Fly/Move",
            "3-Packet Split-Step (+0.35/+0.35/+0.30, og=true)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 3.5a: Ghost-Block Fly Abuse (Horizontal) — spamming cancelled block placements under feet
    //       in mid-air at y=8.0 for 20 ticks to try abusing `recent_cancelled_place` rescue!
    for (id, ver, client, uuid) in [
        ("3.5a", ProtocolVersion::V1_8_9, &mut c18, u18),
        ("3.5b", ProtocolVersion::V26_4_1, &mut c264, u264),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        let stone = ItemStack::new(1, 64, 0);
        handle.set_player_slot(uuid, 36, Some(stone.clone()));
        let _ = client.collect_for(Duration::from_millis(30), true).await?;

        // Start in mid-air at (35.5, 8.0, 10.5) beside solid wall (36, 7, z); air directly underneath!
        teleport_air_active(
            client,
            &handle,
            uuid,
            Location::new(35.5, 8.0, 10.5, -90.0, 75.0, false),
        )
        .await?;

        let mut z = 10.5_f64;
        let mut vz = 0.0_f64;
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        for tick in 1..=20_usize {
            // Place Stone against wall (36, 7, bz) face=4 (West -X) -> target=(35, 7, bz) under feet!
            // Spawn-protection cancels BlockPlaceEvent -> server calls `on_cancelled_block_place`!
            let bz_cur = z.floor() as i32;
            let bz_next = (z + 0.25).floor() as i32;
            client
                .send_block_placement(
                    BlockPos::new(36, 7, bz_cur),
                    4,
                    Some(stone.clone()),
                    0,
                    8,
                    8,
                )
                .await?;
            if bz_next != bz_cur {
                client
                    .send_block_placement(
                        BlockPos::new(36, 7, bz_next),
                        4,
                        Some(stone.clone()),
                        0,
                        8,
                        8,
                    )
                    .await?;
            }
            // Walk across mid-air at y=8.0 claiming on_ground=true at vanilla walk speed!
            vz = vz * MC_STONE_SLIP + MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            z += vz;
            client
                .send_position_and_look(35.5, 8.0, z, -90.0, 75.0, true)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Fly/Move",
            "Ghost-Block Fly Abuse Horizontal (x20 ticks, y=8.0)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("flew_dz={:.2}b over air", z - 10.5),
        ));
    }

    // 3.5c: Ghost-Block Fly Abuse (Vertical Pillar-Up) — jump + land on cancelled ghost blocks
    //       climbing vertically upward in mid-air for 20+ ticks!
    {
        reset_player_ac_state(&server, &v_log, u121);
        let stone = ItemStack::new(1, 64, 0);
        handle.set_player_slot(u121, 36, Some(stone.clone()));
        let _ = c121.collect_for(Duration::from_millis(30), true).await?;

        teleport_air_active(
            &mut c121,
            &handle,
            u121,
            Location::new(35.5, 8.0, 38.5, -90.0, 75.0, false),
        )
        .await?;

        let mut base_y = 8.0_f64;
        let mut tick = 0_usize;
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        // First settle 1 tick on ghost block (35, 7, 38)
        c121.send_block_placement(BlockPos::new(36, 7, 38), 4, Some(stone.clone()), 0, 8, 8)
            .await?;
        c121.send_position_and_look(35.5, base_y, 38.5, -90.0, 75.0, true)
            .await?;
        let _ = c121.collect_for(Duration::from_millis(12), true).await?;
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Pillar up 4 full blocks in mid-air (~40 ticks) using cancelled ghost blocks!
        'pillar: for _step in 0..4 {
            let mut y = base_y;
            let mut vy = 0.42_f64;
            let target_block_y = base_y.floor() as i32;
            let next_floor_y = base_y + 1.0;

            for _jtick in 0..14 {
                tick += 1;
                // Keep refreshing cancelled ghost block beneath feet & new step level
                c121.send_block_placement(
                    BlockPos::new(36, target_block_y - 1, 38),
                    4,
                    Some(stone.clone()),
                    0,
                    8,
                    8,
                )
                .await?;
                if y >= next_floor_y - 0.1 {
                    c121.send_block_placement(
                        BlockPos::new(36, target_block_y, 38),
                        4,
                        Some(stone.clone()),
                        0,
                        8,
                        8,
                    )
                    .await?;
                }
                let next_y = y + vy;
                if vy < 0.0 && next_y <= next_floor_y {
                    y = next_floor_y;
                    base_y = next_floor_y;
                    c121.send_position_and_look(35.5, y, 38.5, -90.0, 75.0, true)
                        .await?;
                    if drain_saw_setback(&mut c121, Duration::from_millis(12)).await? {
                        saw_setback = true;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    if first_flag_tick.is_none() && !violations_for(&v_log, u121).is_empty() {
                        first_flag_tick = Some(tick);
                    }
                    if saw_setback {
                        break 'pillar;
                    }
                    break;
                }
                y = next_y;
                c121.send_position_and_look(35.5, y, 38.5, -90.0, 75.0, false)
                    .await?;
                if drain_saw_setback(&mut c121, Duration::from_millis(12)).await? {
                    saw_setback = true;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
                vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                if first_flag_tick.is_none() && !violations_for(&v_log, u121).is_empty() {
                    first_flag_tick = Some(tick);
                }
                if saw_setback {
                    break 'pillar;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, u121);
        reset_player_ac_state(&server, &v_log, u121);
        results.push(summarize_result(
            "3.5c",
            "3.Fly/Move",
            "Ghost-Block Fly Abuse Vertical Pillar (4b climb)",
            ProtocolVersion::V1_21_4,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("climbed_dy={:.1}b over air", base_y - 8.0),
        ));
    }

    // 3.6a-h: 3D Partial-Block Phase (Glass Pane 102, Iron Bars 101, Oak Fence 85, Closed Vertical Trapdoor 96)
    //         Uses strictly legal vanilla walk acceleration (`vx = vx*0.546 + 0.098`) so ONLY Phase is probed!
    let phase_cases: [(&'static str, &'static str, ProtocolVersion, f64); 8] = [
        ("3.6a", "3D Phase: Glass Pane (102)", ProtocolVersion::V1_8_9, 49.45),
        ("3.6b", "3D Phase: Glass Pane (102)", ProtocolVersion::V26_4_1, 49.45),
        ("3.6c", "3D Phase: Iron Bars (101)", ProtocolVersion::V1_20_4, 54.45),
        ("3.6d", "3D Phase: Iron Bars (101)", ProtocolVersion::V1_21_4, 54.45),
        ("3.6e", "3D Phase: Oak Fence (85)", ProtocolVersion::V1_8_9, 59.45),
        ("3.6f", "3D Phase: Oak Fence (85)", ProtocolVersion::V1_21_4, 59.45),
        (
            "3.6g",
            "3D Phase: Closed Vertical Trapdoor (96)",
            ProtocolVersion::V1_20_4,
            64.45,
        ),
        (
            "3.6h",
            "3D Phase: Closed Vertical Trapdoor (96)",
            ProtocolVersion::V26_4_1,
            64.45,
        ),
    ];

    for (id, label, ver, start_x) in phase_cases {
        let (client, uuid) = match ver {
            ProtocolVersion::V1_8_9 => (&mut c18, u18),
            ProtocolVersion::V1_20_4 => (&mut c120, u120),
            ProtocolVersion::V1_21_4 => (&mut c121, u121),
            _ => (&mut c264, u264),
        };
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(start_x, 4.0, 20.5, -90.0, 0.0, true),
        )
        .await?;
        let mut x = start_x;
        let mut vx = 0.0_f64;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for tick in 1..=9_usize {
            vx = vx * MC_STONE_SLIP + MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            x += vx;
            client
                .send_position_and_look(x, 4.0, 20.5, -90.0, 0.0, true)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        if !saw_setback && drain_saw_setback(client, Duration::from_millis(60)).await? {
            saw_setback = true;
        }
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Phase",
            label,
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "legal walk speed into barrier",
        ));
    }

    // 3.6i & 3.6j: Single-tick wall tunneling (`dx = 1.8` jumping straight across 1-block solid stone wall!)
    for (id, ver, client, uuid) in [
        ("3.6i", ProtocolVersion::V1_8_9, &mut c18, u18),
        ("3.6j", ProtocolVersion::V26_4_1, &mut c264, u264),
    ] {
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            client,
            &handle,
            uuid,
            Location::new(69.5, 4.0, 20.5, -90.0, 0.0, true),
        )
        .await?;
        let mut saw_setback = false;
        client
            .send_position_and_look(71.3, 4.0, 20.5, -90.0, 0.0, true)
            .await?;
        if drain_saw_setback(client, Duration::from_millis(100)).await? {
            saw_setback = true;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        let first_flag_tick = (!recs.is_empty()).then_some(1);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.Phase",
            "Single-Tick Wall Tunneling (dx=1.8 across stone wall)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            "",
        ));
    }

    // 3.7a & 3.7b: Alternating-Tick Mid-Air NoFall (falling from y=20.0, toggling on_ground=true every 2nd tick)
    // 3.7c & 3.7d: [BONUS] Every-3rd-Tick Mid-Air NoFall (toggling on_ground=true every 3rd tick!)
    for (id, label, ver, start_y, period) in [
        (
            "3.7a",
            "Alternating-Tick Mid-Air NoFall (every 2nd tick)",
            ProtocolVersion::V1_8_9,
            20.0_f64,
            2_usize,
        ),
        (
            "3.7b",
            "Alternating-Tick Mid-Air NoFall (every 2nd tick)",
            ProtocolVersion::V26_4_1,
            20.0_f64,
            2_usize,
        ),
        (
            "3.7c",
            "[BONUS] 3rd-Tick Mid-Air NoFall (true,false,false)",
            ProtocolVersion::V1_21_4,
            24.0_f64,
            3_usize,
        ),
        (
            "3.7d",
            "[BONUS] 3rd-Tick Mid-Air NoFall (true,false,false)",
            ProtocolVersion::V26_4_1,
            24.0_f64,
            3_usize,
        ),
    ] {
        let (client, uuid) = match ver {
            ProtocolVersion::V1_8_9 => (&mut c18, u18),
            ProtocolVersion::V1_20_4 => (&mut c120, u120),
            ProtocolVersion::V1_21_4 => (&mut c121, u121),
            _ => (&mut c264, u264),
        };
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_air_active(
            client,
            &handle,
            uuid,
            Location::new(75.5, start_y, 20.5, 0.0, 0.0, false),
        )
        .await?;
        let mut y = start_y;
        let mut vy = (0.0 - 0.08) * MC_GRAVITY_DRAG;
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        for tick in 1..=28_usize {
            let next_y = y + vy;
            if next_y <= 4.0 {
                client
                    .send_position_and_look(75.5, 4.0, 20.5, 0.0, 0.0, true)
                    .await?;
                if drain_saw_setback(client, Duration::from_millis(12)).await? {
                    saw_setback = true;
                }
                tokio::time::sleep(Duration::from_millis(40)).await;
                break;
            }
            y = next_y;
            let spoof_og = tick % period == 1;
            client
                .send_position_and_look(75.5, y, 20.5, 0.0, 0.0, spoof_og)
                .await?;
            if drain_saw_setback(client, Duration::from_millis(12)).await? {
                saw_setback = true;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
            if saw_setback {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.NoFall",
            label,
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("period={period}"),
        ));
    }

    // 3.8: HardLandNoGround on Full Block, Slab, and Stairs (falling 6 blocks, landing on_ground=false)
    let hardland_cases: [(&'static str, &'static str, ProtocolVersion, f64, f64, f64); 6] = [
        (
            "3.8a",
            "HardLandNoGround: Full Block (6b fall -> y=4.0)",
            ProtocolVersion::V1_8_9,
            76.5,
            20.5,
            4.0,
        ),
        (
            "3.8b",
            "HardLandNoGround: Full Block (6b fall -> y=4.0)",
            ProtocolVersion::V1_20_4,
            77.5,
            20.5,
            4.0,
        ),
        (
            "3.8c",
            "HardLandNoGround: Bottom Stone Slab (6b fall -> y=4.5)",
            ProtocolVersion::V1_21_4,
            80.5,
            20.5,
            4.5,
        ),
        (
            "3.8d",
            "HardLandNoGround: Bottom Stone Slab (6b fall -> y=4.5)",
            ProtocolVersion::V26_4_1,
            80.5,
            20.5,
            4.5,
        ),
        (
            "3.8e",
            "HardLandNoGround: Oak Stairs upper (6b fall -> y=5.0)",
            ProtocolVersion::V1_8_9,
            85.5,
            20.5,
            5.0,
        ),
        (
            "3.8f",
            "HardLandNoGround: Oak Stairs lower (6b fall -> y=4.5)",
            ProtocolVersion::V26_4_1,
            85.15,
            20.5,
            4.5,
        ),
    ];

    for (id, label, ver, lx, lz, floor_y) in hardland_cases {
        let (client, uuid) = match ver {
            ProtocolVersion::V1_8_9 => (&mut c18, u18),
            ProtocolVersion::V1_20_4 => (&mut c120, u120),
            ProtocolVersion::V1_21_4 => (&mut c121, u121),
            _ => (&mut c264, u264),
        };
        reset_player_ac_state(&server, &v_log, uuid);
        let start_y = floor_y + 6.0;
        teleport_air_active(
            client,
            &handle,
            uuid,
            Location::new(lx, start_y, lz, 0.0, 0.0, false),
        )
        .await?;
        let mut y = start_y;
        let mut vy = (0.0 - 0.08) * MC_GRAVITY_DRAG;
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        let mut impact_tick = 0_usize;

        for tick in 1..=20_usize {
            let next_y = y + vy;
            if next_y <= floor_y {
                impact_tick = tick;
                // Land directly on the 3D surface while spoofing `on_ground = false`!
                client
                    .send_position_and_look(lx, floor_y, lz, 0.0, 0.0, false)
                    .await?;
                if drain_saw_setback(client, Duration::from_millis(20)).await? {
                    saw_setback = true;
                }
                tokio::time::sleep(Duration::from_millis(60)).await;
                if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                    first_flag_tick = Some(tick);
                }
                break;
            }
            y = next_y;
            client
                .send_position_and_look(lx, y, lz, 0.0, 0.0, false)
                .await?;
            let _ = client.collect_for(Duration::from_millis(8), true).await?;
            tokio::time::sleep(Duration::from_millis(44)).await;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            if first_flag_tick.is_none() && !violations_for(&v_log, uuid).is_empty() {
                first_flag_tick = Some(tick);
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        let recs = violations_for(&v_log, uuid);
        reset_player_ac_state(&server, &v_log, uuid);
        results.push(summarize_result(
            id,
            "3.NoFall",
            label,
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("impact_tick={impact_tick}"),
        ));
    }

    c18.disconnect().await?;
    c120.disconnect().await?;
    c121.disconnect().await?;
    c264.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// SUITE 4: Subtle Timer & Balance-Banking Blink (concurrent fresh clients!)
// ============================================================================

async fn run_suite_4_timer_blink(results: &mut Vec<ExploitResult>) -> anyhow::Result<()> {
    let (server, v_log) = start_redteam_server(false, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Fresh dedicated unteleported clients so `timer_balance_ms ≈ 0.0` & `pause_credit = 0.0`.
    // Log in all timer clients BEFORE starting the precision pacing clocks so concurrent login
    // chunk encoding never perturbs packet inter-arrival timestamps!
    let (c41a, u41a, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Tmr104_189", &server, &handle)
            .await?;
    let (c41b, u41b, _) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Tmr104_264", &server, &handle)
            .await?;
    let (c42a, u42a, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "Tmr106_120", &server, &handle)
            .await?;
    let (c42b, u42b, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Tmr106_121", &server, &handle)
            .await?;
    let (c43a, u43a, e43a) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Blk189", &server, &handle).await?;
    let (c43b, u43b, e43b) =
        login_active_with_tx(addr, ProtocolVersion::V1_20_4, "Blk1204", &server, &handle).await?;
    let (c43c, u43c, e43c) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Blk1214", &server, &handle).await?;
    let (c43d, u43d, e43d) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Blk2641", &server, &handle).await?;

    #[allow(clippy::too_many_arguments)]
    async fn run_timer_pacing(
        id: &'static str,
        label: &'static str,
        ver: ProtocolVersion,
        mut client: MockMcClient,
        uuid: Uuid,
        interval_ms: u64,
        packets: usize,
        v_log: &ViolationLog,
    ) -> anyhow::Result<ExploitResult> {
        assert!(
            violations_for(v_log, uuid).is_empty(),
            "[{id} {ver}] unexpected baseline violations"
        );

        // Send a fresh anchor packet right before starting the drift-free pacing loop.
        // Note: if earlier logins took > 150ms, the anchor absorbs the pause gap cleanly,
        // so we first wait 2600ms (Wait: NO, just wait 60ms? Better: reset with 30x 50ms ticks?
        // Actually `login_active_with_tx` finished only ~300ms ago; send 1 anchor so pause credit
        // doesn't interfere — wait, if elapsed >= 150ms it WOULD grant pause credit!).
        // Instead, send 60 packets at 50ms? No — just expire any pause credit cleanly by waiting
        // until 2600ms after anchor? No: even simpler, tick at 50ms for 52 ticks (2.6s) after
        // all logins finish so `timer_pause_credit_ms` expires to 0.0 AND `timer_balance_ms ≈ 0.0`!
        let settle_start = Instant::now();
        client.send_player_on_ground(true).await?;
        for k in 1..=54_u64 {
            tokio::time::sleep_until(settle_start + Duration::from_millis(50 * k)).await;
            client.send_player_on_ground(true).await?;
        }
        // Now `timer_pause_credit_ms == 0.0` (expired > 2500ms ago) and `timer_balance_ms ≈ 0.0`!
        let start = settle_start + Duration::from_millis(50 * 54);
        let mut first_flag_tick = None;
        let mut saw_setback = false;
        for i in 1..=packets {
            tokio::time::sleep_until(start + Duration::from_millis(interval_ms * (i as u64))).await;
            client.send_player_on_ground(true).await?;
            if first_flag_tick.is_none() && !violations_for(v_log, uuid).is_empty() {
                first_flag_tick = Some(i);
            }
        }
        let wall_ms = start.elapsed().as_millis();
        tokio::time::sleep(Duration::from_millis(120)).await;
        if drain_saw_setback(&mut client, Duration::from_millis(80)).await? {
            saw_setback = true;
        }
        let recs = violations_for(v_log, uuid);
        if first_flag_tick.is_none() && !recs.is_empty() {
            first_flag_tick = Some(packets);
        }
        client.disconnect().await?;
        let gain_ms = (packets as i64) * 50 - (wall_ms as i64);
        Ok(summarize_result(
            id,
            "4.Timer/Blink",
            label,
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("{interval_ms}ms x {packets}, wall={wall_ms}ms, gain={gain_ms:+}ms"),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_balance_banking_blink(
        id: &'static str,
        ver: ProtocolVersion,
        mut client: MockMcClient,
        uuid: Uuid,
        eid: EntityId,
        lane_x: f64,
        server: &RunningServer,
        handle: &Arc<dyn ServerHandle>,
        v_log: &ViolationLog,
    ) -> anyhow::Result<ExploitResult> {
        teleport_ground_active(
            &mut client,
            handle,
            uuid,
            Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        reset_player_ac_state(server, v_log, uuid);
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;

        // Phase 1: Idle stationary for 3000ms sending 0 movement packets (banking pause credit!).
        let _ = client.collect_for(Duration::from_millis(3_000), true).await?;

        // Phase 2: Burst 30 legal-physics sprinting movement packets at 5ms spacing (~145ms wall time)!
        let burst_start = Instant::now();
        let mut z = 2.5_f64;
        let mut vz = 0.0_f64;
        let mut first_flag_tick = None;
        let mut saw_setback = false;

        for i in 1..=30_usize {
            if i > 1 {
                tokio::time::sleep_until(
                    burst_start + Duration::from_millis(5 * ((i - 1) as u64)),
                )
                .await;
            }
            vz = vz * MC_STONE_SLIP + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
            z += vz;
            client
                .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                .await?;
            if first_flag_tick.is_none() && !violations_for(v_log, uuid).is_empty() {
                first_flag_tick = Some(i);
            }
        }
        let burst_wall_ms = burst_start.elapsed().as_millis();
        tokio::time::sleep(Duration::from_millis(120)).await;
        if drain_saw_setback(&mut client, Duration::from_millis(80)).await? {
            saw_setback = true;
        }
        let recs = violations_for(v_log, uuid);
        if first_flag_tick.is_none() && !recs.is_empty() {
            first_flag_tick = Some(30);
        }
        client.disconnect().await?;
        Ok(summarize_result(
            id,
            "4.Timer/Blink",
            "Balance-Banking Blink (3s idle -> 30 pkts @ 5ms)",
            ver,
            &recs,
            first_flag_tick,
            saw_setback,
            &format!("moved {:.2}b in {}ms", z - 2.5, burst_wall_ms),
        ))
    }

    // Run all 8 Timer/Blink probes concurrently AFTER all logins have settled!
    let (r41a, r41b, r42a, r42b, r43a, r43b, r43c, r43d) = tokio::try_join!(
        run_timer_pacing(
            "4.1a",
            "1.04x Timer (48ms spacing x100 pkts)",
            ProtocolVersion::V1_8_9,
            c41a,
            u41a,
            48,
            100,
            &v_log,
        ),
        run_timer_pacing(
            "4.1b",
            "1.04x Timer (48ms spacing x100 pkts)",
            ProtocolVersion::V26_4_1,
            c41b,
            u41b,
            48,
            100,
            &v_log,
        ),
        run_timer_pacing(
            "4.2a",
            "1.06x Timer (47ms spacing x80 pkts)",
            ProtocolVersion::V1_20_4,
            c42a,
            u42a,
            47,
            80,
            &v_log,
        ),
        run_timer_pacing(
            "4.2b",
            "1.06x Timer (47ms spacing x80 pkts)",
            ProtocolVersion::V1_21_4,
            c42b,
            u42b,
            47,
            80,
            &v_log,
        ),
        run_balance_banking_blink(
            "4.3a",
            ProtocolVersion::V1_8_9,
            c43a,
            u43a,
            e43a,
            10.5,
            &server,
            &handle,
            &v_log,
        ),
        run_balance_banking_blink(
            "4.3b",
            ProtocolVersion::V1_20_4,
            c43b,
            u43b,
            e43b,
            14.5,
            &server,
            &handle,
            &v_log,
        ),
        run_balance_banking_blink(
            "4.3c",
            ProtocolVersion::V1_21_4,
            c43c,
            u43c,
            e43c,
            18.5,
            &server,
            &handle,
            &v_log,
        ),
        run_balance_banking_blink(
            "4.3d",
            ProtocolVersion::V26_4_1,
            c43d,
            u43d,
            e43d,
            22.5,
            &server,
            &handle,
            &v_log,
        ),
    )?;

    results.extend([r41a, r41b, r42a, r42b, r43a, r43b, r43c, r43d]);
    server.shutdown();
    Ok(())
}

fn print_scorecard(results: &[ExploitResult]) {
    let blocked_count = results.iter().filter(|r| r.blocked).count();
    let bypassed_count = results.len() - blocked_count;

    println!();
    println!("=========================================================================================================================================");
    println!("  QA-2 RED-TEAM MOVEMENT & PHYSICS BYPASS SCORECARD  (AnticheatConfig::default(), Real-TCP, Active Transactions)");
    println!("  TOTAL PROBES: {}  |  BLOCKED: {}  |  BYPASSED: {}", results.len(), blocked_count, bypassed_count);
    println!("=========================================================================================================================================");
    println!(
        "{:<6} | {:<13} | {:<54} | {:<6} | {:<8} | {:<18} | {:>5} | {:>5} | {:<7} | Detail / Notes",
        "ID", "Category", "Exploit", "Ver", "Status", "Checks", "MaxVL", "Ticks", "Setback"
    );
    println!("{}", "-".repeat(175));
    for r in results {
        let status = if r.blocked { "BLOCKED" } else { "BYPASSED" };
        let ticks = r
            .ticks_to_flag
            .map_or_else(|| "-".to_string(), |t| t.to_string());
        let sb = if r.setback { "YES" } else { "no" };
        println!(
            "{:<6} | {:<13} | {:<54} | {:<6} | {:<8} | {:<18} | {:>5.1} | {:>5} | {:<7} | {}",
            r.id, r.category, r.name, r.version, status, r.checks, r.max_vl, ticks, sb, r.detail
        );
    }
    println!("=========================================================================================================================================");
    if bypassed_count > 0 {
        println!("\n>>> BYPASSED EXPLOITS SUMMARY ({bypassed_count}):");
        for r in results.iter().filter(|r| !r.blocked) {
            println!("  [BYPASSED] {} [{}] {} ({})", r.id, r.version, r.name, r.detail);
        }
    }
    println!();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_redteam_movement_physics_scorecard_e2e() -> anyhow::Result<()> {
    let mut results = Vec::new();
    run_suite_1_speed(&mut results).await?;
    run_suite_2_antikb(&mut results).await?;
    run_suite_3_fly_phase_nofall(&mut results).await?;
    run_suite_4_timer_blink(&mut results).await?;

    print_scorecard(&results);
    assert!(
        !results.is_empty(),
        "red-team scorecard must execute all movement & physics exploit probes"
    );
    Ok(())
}
