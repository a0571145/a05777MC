//! QA-5: Multi-Version Wire Parity, 60-Player Concurrency Stress & Churn,
//! Config Hot-Reload, Per-Check Toggles, Bilingual Zh/En Alerts, Admin Commands,
//! and World-Transfer / Respawn Lifecycle Verification for Anticheat v2.

use anyhow::{bail, Context};
use a05777mc_anticheat::prediction::move_flying;
use a05777mc_anticheat::{
    AnticheatEngine, CheckType, CheckViolation, EmptyBlockLookup, TxEvent, ViolationAction,
};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, PlayerDamageEvent, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{ClientStatusAction, EntityActionKind, PlayClientbound, UseEntityAction};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, AnticheatCheckConfig, AnticheatConfig, BlockPos, BlockState, ChatComponent,
    Difficulty, Dimension, EntityId, GameMode, ItemStack, Location, ServerConfig, ServerLanguage,
};
use a05777mc_world::{block, FlatGenerator, World};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Barrier;
use tokio::time::Instant;
use uuid::Uuid;

/// Exact vanilla `(double) 0.98F` vertical air drag multiplier.
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
/// Exact vanilla flat-ground grass/stone slipperiness (`0.6F * 0.91F`).
const MC_STONE_SLIP: f64 = 0.6 * 0.91;
/// Exact vanilla ground sprint friction (`0.13 * (0.16277136 / 0.546^3)`).
const MC_GROUND_SPRINT_FRICTION: f64 =
    0.13 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
/// Exact vanilla sprinting air acceleration (`0.02F + 0.02F * 0.3F`).
const MC_AIR_SPRINT_FRICTION: f64 = 0.026;
/// Exact vanilla input multiplier (`0.98F`).
const MC_INPUT_SCALE: f64 = 0.98;
/// Exact vanilla 50% sensitivity mouse GCD step (`(0.5 * 0.6 + 0.2)^3 * 1.2 = 0.15°`).
const VANILLA_MOUSE_GCD_STEP: f32 = 0.15;

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct ViolationRecord {
    uuid: Uuid,
    username: String,
    check_name: String,
    vl: f64,
    max_vl: f64,
    detail: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct PunishRecord {
    uuid: Uuid,
    username: String,
    check_name: String,
    vl: f64,
    action: String,
}

type PunishLog = Arc<Mutex<Vec<PunishRecord>>>;

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn read_proc_rss_mb() -> f64 {
    let Ok(raw) = std::fs::read_to_string("/proc/self/status") else {
        return 0.0;
    };
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            if let Some(tok) = rest.split_whitespace().next() {
                return tok.parse::<f64>().unwrap_or(0.0) / 1024.0;
            }
        }
    }
    0.0
}

fn count_open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|it| it.count())
        .unwrap_or(0)
}

fn start_qa_server(
    anticheat: AnticheatConfig,
    language: ServerLanguage,
    pvp: bool,
    view_distance: u8,
    config_path: Option<PathBuf>,
) -> anyhow::Result<(RunningServer, ViolationLog, PunishLog)> {
    let mut cfg = ServerConfig::default_for_language(language);
    cfg.anticheat = anticheat;
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.max_players = 100;
    // Allow 20-client localhost login waves from 127.0.0.1 (production default is 8 per IP).
    cfg.network.max_unauthenticated_conns_per_ip = 64;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = view_distance;
    cfg.world.pvp = pvp;
    cfg.plugins.enabled = false;

    let mut builder = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins();
    if let Some(path) = config_path {
        builder = builder.with_config_path(path);
    }
    let server = builder.build()?.start()?;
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
                "qa5-monitor-v",
                EventPriority::Monitor,
                move |ev| {
                    if !ev.cancelled {
                        log.lock().unwrap().push(ViolationRecord {
                            uuid: ev.uuid,
                            username: ev.username.clone(),
                            check_name: ev.check_name.clone(),
                            vl: ev.vl,
                            max_vl: ev.max_vl,
                            detail: ev.detail.clone(),
                        });
                    }
                },
            );
    }
    {
        let log = Arc::clone(&p_log);
        server
            .plugin_events()
            .register::<AnticheatPunishEvent, _>(
                "qa5-monitor-p",
                EventPriority::Monitor,
                move |ev| {
                    if !ev.cancelled {
                        log.lock().unwrap().push(PunishRecord {
                            uuid: ev.uuid,
                            username: ev.username.clone(),
                            check_name: ev.check_name.clone(),
                            vl: ev.vl,
                            action: ev.action.clone(),
                        });
                    }
                },
            );
    }

    Ok((server, v_log, p_log))
}

fn violations_for(log: &ViolationLog, uuid: Uuid) -> Vec<ViolationRecord> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|r| r.uuid == uuid)
        .cloned()
        .collect()
}

fn has_check_lang(log: &ViolationLog, uuid: Uuid, check: CheckType, lang: ServerLanguage) -> bool {
    let expected = check.localized_name(lang);
    log.lock()
        .unwrap()
        .iter()
        .any(|r| r.uuid == uuid && r.check_name == expected && r.vl > 0.0)
}

async fn wait_for_check_lang(
    log: &ViolationLog,
    uuid: Uuid,
    check: CheckType,
    lang: ServerLanguage,
    wait: Duration,
) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        if has_check_lang(log, uuid, check, lang) {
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

/// Logs in a real-TCP client, explicitly confirms receipt of a strictly negative initial
/// `TransactionPing`, auto-replies `TransactionPong`, verifies `has_active_transactions(uuid)`,
/// confirms spawn position, and ticks cleanly through the 5-tick join exemption.
async fn login_active_with_tx(
    addr: SocketAddr,
    ver: ProtocolVersion,
    name: &str,
    server: &RunningServer,
    handle: &Arc<dyn ServerHandle>,
) -> anyhow::Result<(MockMcClient, Uuid, EntityId, i32)> {
    let mut client = MockMcClient::connect_and_login_version(addr, ver, name).await?;
    let (_, pre_seen) = client
        .recv_until(Duration::from_secs(8), true, |pkt| {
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
            .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
                PlayClientbound::TransactionPing { id } => Some(*id),
                _ => None,
            })
            .await
            .with_context(|| {
                format!("login_active_with_tx({name}, {ver}) waiting for initial TransactionPing")
            })?;
        id
    };
    if initial_tx_id >= 0 {
        bail!(
            "[{name} {ver}] initial TransactionPing ID must be strictly negative, got {initial_tx_id}"
        );
    }

    let uuid = client.uuid().context("logged-in player UUID missing")?;
    let mut eid = None;
    for _ in 0..100 {
        if let Some(snap) = handle.get_player(uuid) {
            eid = Some(snap.entity_id);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let eid = eid.with_context(|| format!("player snapshot missing for {name}"))?;

    let ac = server.anticheat();
    let mut tx_active = false;
    for _ in 0..150 {
        if ac.has_active_transactions(uuid) {
            tx_active = true;
            break;
        }
        let _ = client.collect_for(Duration::from_millis(10), true).await?;
    }
    if !tx_active {
        bail!(
            "[{name} {ver}] anticheat transactions failed to activate after TransactionPong({initial_tx_id})"
        );
    }

    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    for _ in 0..7 {
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        client.send_player_on_ground(true).await?;
    }
    let _ = client.collect_for(Duration::from_millis(52), true).await?;

    Ok((client, uuid, eid, initial_tx_id))
}

async fn teleport_ground_active(
    client: &mut MockMcClient,
    handle: &Arc<dyn ServerHandle>,
    uuid: Uuid,
    loc: Location,
) -> anyhow::Result<()> {
    handle.teleport_player(uuid, loc)?;
    let (_, _) = client
        .recv_until(Duration::from_secs(5), true, |pkt| match pkt {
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
    let _ = client.collect_for(Duration::from_millis(120), true).await?;
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    let _ = client.collect_for(Duration::from_millis(52), true).await?;
    Ok(())
}

/// Waits for a specific target packet followed by a trailing strictly-negative `TransactionPing`,
/// auto-echoing every `KeepAlive`, `TransactionPing`, teleport confirm, and chunk batch along the way.
async fn await_packet_with_trailing_tx_ping<F>(
    client: &mut MockMcClient,
    wait: Duration,
    label: &str,
    mut matches_target: F,
) -> anyhow::Result<i32>
where
    F: FnMut(&PlayClientbound) -> bool,
{
    let deadline = Instant::now() + wait;
    let mut saw_target = false;
    while Instant::now() < deadline {
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(30));
        let pkts = client.collect_for(remaining, true).await?;
        for pkt in pkts {
            if !saw_target && matches_target(&pkt) {
                saw_target = true;
            } else if saw_target {
                if let PlayClientbound::TransactionPing { id } = pkt {
                    if id >= 0 {
                        bail!("[{label}] trailing TransactionPing must be negative, got {id}");
                    }
                    return Ok(id);
                }
            }
        }
    }
    bail!("[{label}] timed out waiting for target packet (saw_target={saw_target}) + trailing TransactionPing");
}

// ============================================================================
// TEST 1: All 21 Required Protocol Versions (+ 110 & 774 True Era Boundaries)
//         TransactionPing / TransactionPong Wire Parity Matrix
// ============================================================================

#[derive(Debug)]
struct VersionMatrixReport {
    protocol: i32,
    label: &'static str,
    init_tx_id: i32,
    effect_tx_id: i32,
    remove_effect_tx_id: i32,
    abilities_tx_id: i32,
    velocity_tx_id: i32,
    violations: usize,
}

async fn verify_single_protocol_version(
    addr: SocketAddr,
    server: &RunningServer,
    handle: &Arc<dyn ServerHandle>,
    v_log: &ViolationLog,
    protocol: i32,
    label: &'static str,
    lane_idx: usize,
) -> anyhow::Result<VersionMatrixReport> {
    let ver = ProtocolVersion { protocol };
    let username = format!("TxM{protocol}");
    let (mut client, uuid, eid, init_tx_id) =
        login_active_with_tx(addr, ver, &username, server, handle).await?;

    let lane_x = (lane_idx as f64) * 8.0 + 0.5;
    let start_loc = Location::new(lane_x, 4.0, 0.5, 0.0, 0.0, true);
    teleport_ground_active(&mut client, handle, uuid, start_loc).await?;

    // Drain any post-teleport packets cleanly before probing anchored state packets.
    let _ = client.collect_for(Duration::from_millis(40), true).await?;

    // 1. EntityEffect -> trailing negative TransactionPing + auto-echo TransactionPong
    handle.add_potion_effect(uuid, 1, 0, 200);
    let effect_tx_id = await_packet_with_trailing_tx_ping(
        &mut client,
        Duration::from_secs(3),
        &format!("{protocol} ({label}) EntityEffect"),
        |p| matches!(p, PlayClientbound::EntityEffect { entity_id, effect_id: 1, .. } if *entity_id == eid),
    )
    .await?;

    // 2. RemoveEntityEffect -> trailing negative TransactionPing + auto-echo TransactionPong
    handle.remove_potion_effect(uuid, 1);
    let remove_effect_tx_id = await_packet_with_trailing_tx_ping(
        &mut client,
        Duration::from_secs(3),
        &format!("{protocol} ({label}) RemoveEntityEffect"),
        |p| matches!(p, PlayClientbound::RemoveEntityEffect { entity_id, effect_id: 1 } if *entity_id == eid),
    )
    .await?;

    // 3. PlayerAbilities (via Creative -> Survival) -> trailing negative TransactionPing + auto-echo
    handle.set_gamemode(uuid, GameMode::Creative)?;
    let _creative_ab_tx = await_packet_with_trailing_tx_ping(
        &mut client,
        Duration::from_secs(3),
        &format!("{protocol} ({label}) PlayerAbilities(Creative)"),
        |p| matches!(p, PlayClientbound::PlayerAbilities(ab) if ab.allow_flying),
    )
    .await?;
    handle.set_gamemode(uuid, GameMode::Survival)?;
    let abilities_tx_id = await_packet_with_trailing_tx_ping(
        &mut client,
        Duration::from_secs(3),
        &format!("{protocol} ({label}) PlayerAbilities(Survival)"),
        |p| matches!(p, PlayClientbound::PlayerAbilities(ab) if !ab.allow_flying),
    )
    .await?;

    // Tick cleanly through flight-revoke/gamemode grace (~12 grounded ticks) so subsequent
    // EntityVelocity + 10 vanilla sprint ticks are actively evaluated by Anticheat v2.
    for _ in 0..12 {
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        client.send_player_on_ground(true).await?;
    }

    // 4. EntityVelocity -> trailing negative TransactionPing + auto-echo + exact vanilla KB physics
    handle.apply_velocity(uuid, 0.0, 0.35, 0.25);
    let mut captured_vel: Option<(f64, f64, f64)> = None;
    let velocity_tx_id = await_packet_with_trailing_tx_ping(
        &mut client,
        Duration::from_secs(3),
        &format!("{protocol} ({label}) EntityVelocity"),
        |p| match p {
            PlayClientbound::EntityVelocity {
                entity_id,
                velocity_x,
                velocity_y,
                velocity_z,
            } if *entity_id == eid => {
                captured_vel = Some((
                    f64::from(*velocity_x) / 8000.0,
                    f64::from(*velocity_y) / 8000.0,
                    f64::from(*velocity_z) / 8000.0,
                ));
                true
            }
            _ => false,
        },
    )
    .await?;
    let (mut vx, mut vy, mut vz) =
        captured_vel.with_context(|| format!("[{protocol}] missing captured EntityVelocity"))?;
    let mut x = lane_x;
    let mut y = 4.0_f64;
    let mut z = 0.5_f64;
    let mut on_ground = true;
    let zero_clamp = if protocol <= 47 { 0.005 } else { 0.003 };

    // Execute exact vanilla knockback arc until landing back at y = 4.0.
    for _ in 0..16 {
        let was_on_ground = on_ground;
        x += vx;
        z += vz;
        let next_y = y + vy;
        if next_y <= 4.0 && vy <= 0.0 {
            y = 4.0;
            on_ground = true;
            vy = 0.0;
        } else {
            y = next_y;
            on_ground = false;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
        client
            .send_position_and_look(x, y, z, 0.0, 0.0, on_ground)
            .await?;
        let slip = if was_on_ground { MC_STONE_SLIP } else { 0.91 };
        vx *= slip;
        vz *= slip;
        if vx.abs() < zero_clamp {
            vx = 0.0;
        }
        if vz.abs() < zero_clamp {
            vz = 0.0;
        }
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        if on_ground {
            break;
        }
    }
    assert!(on_ground, "[{protocol} ({label})] expected to land after KB arc");

    // 5. Move legally for 10 active vanilla flat-ground sprint ticks -> ZERO violations!
    client
        .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
        .await?;
    for _ in 0..10 {
        (vx, vz) = move_flying(vx, vz, 0.0, MC_INPUT_SCALE, MC_GROUND_SPRINT_FRICTION, 0.0);
        x += vx;
        z += vz;
        client
            .send_position_and_look(x, 4.0, z, 0.0, 0.0, true)
            .await?;
        vx *= MC_STONE_SLIP;
        vz *= MC_STONE_SLIP;
        if vx.abs() < zero_clamp {
            vx = 0.0;
        }
        if vz.abs() < zero_clamp {
            vz = 0.0;
        }
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
    }
    client
        .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
        .await?;
    let _ = client.collect_for(Duration::from_millis(60), true).await?;

    assert!(
        server.anticheat().has_active_transactions(uuid),
        "[{protocol} ({label})] transactions must remain active"
    );

    let recs = violations_for(v_log, uuid);
    let ac_vls = server.anticheat().get_violations(uuid);
    let violations = recs.len() + ac_vls.len();
    if violations > 0 {
        bail!(
            "[{protocol} ({label})] expected ZERO violations, got events={recs:#?}, engine_vls={ac_vls:#?}"
        );
    }

    client.disconnect().await?;

    Ok(VersionMatrixReport {
        protocol,
        label,
        init_tx_id,
        effect_tx_id,
        remove_effect_tx_id,
        abilities_tx_id,
        velocity_tx_id,
        violations,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn qa_all_21_protocol_versions_tx_wire_matrix_e2e() -> anyhow::Result<()> {
    let (server, v_log, _p_log) =
        start_qa_server(AnticheatConfig::default(), ServerLanguage::En, false, 3, None)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // All 21 exact protocol numbers requested in QA-5 + 2 true era boundary siblings (110 = 1.9.4, 774 = 1.21.11).
    let versions: &[(i32, &'static str)] = &[
        (47, "1.8.9"),
        (107, "1.9"),
        (110, "1.9.4 (true boundary)"),
        (210, "1.10 (requested 210)"),
        (315, "1.11"),
        (335, "1.12"),
        (340, "1.12.2"),
        (393, "1.13"),
        (404, "1.13.2"),
        (477, "1.14"),
        (498, "1.14.4"),
        (754, "1.16.5 (last ConfirmTransaction)"),
        (755, "1.17 (first CommonPing)"),
        (759, "1.19"),
        (760, "1.19.2"),
        (761, "1.19.3"),
        (762, "1.19.4"),
        (764, "1.20.2"),
        (765, "1.20.4"),
        (769, "1.21.4"),
        (773, "1.21.10 (requested 773)"),
        (774, "1.21.11 (true boundary)"),
        (779, "26.4.1"),
    ];

    let started = Instant::now();
    let mut reports = Vec::with_capacity(versions.len());

    // Run in concurrent batches of 6 versions on isolated X lanes for speed + coexistence coverage.
    for (batch_idx, chunk) in versions.chunks(6).enumerate() {
        let mut futs = Vec::with_capacity(chunk.len());
        for (slot, &(proto, label)) in chunk.iter().enumerate() {
            let lane = batch_idx * 6 + slot;
            let h = Arc::clone(&handle);
            let vl = Arc::clone(&v_log);
            let srv = &server;
            futs.push(async move {
                verify_single_protocol_version(addr, srv, &h, &vl, proto, label, lane).await
            });
        }
        let batch_results = futures_join_all(futs).await;
        for res in batch_results {
            reports.push(res?);
        }
    }

    println!(
        "\n=== QA-5 Mission 1: Multi-Version TransactionPing/Pong Wire Matrix ({} protocols in {:.2}s) ===",
        reports.len(),
        started.elapsed().as_secs_f64()
    );
    for r in &reports {
        println!(
            "  PASS proto={:>3} ({:<32}) init_tx={:>3} eff_tx={:>3} rem_tx={:>3} ab_tx={:>3} vel_tx={:>3} vl={}",
            r.protocol,
            r.label,
            r.init_tx_id,
            r.effect_tx_id,
            r.remove_effect_tx_id,
            r.abilities_tx_id,
            r.velocity_tx_id,
            r.violations
        );
    }

    assert_eq!(reports.len(), versions.len());
    assert!(
        v_log.lock().unwrap().is_empty(),
        "expected zero violations across all {} protocol versions, got: {:#?}",
        versions.len(),
        v_log.lock().unwrap()
    );

    server.shutdown();
    Ok(())
}

/// Minimal dependency-free concurrent future join helper using `tokio::task::JoinSet`-free poll via
/// spawned tasks or `tokio::join!`—wait: here futures borrow `&RunningServer`, so we drive them
/// concurrently via `std::future::poll_fn` on pinned `Vec<Pin<Box<dyn Future>>>`.
async fn futures_join_all<F, T>(futs: Vec<F>) -> Vec<T>
where
    F: std::future::Future<Output = T>,
{
    use std::pin::Pin;
    use std::task::Poll;

    let mut pinned: Vec<Option<Pin<Box<F>>>> = futs.into_iter().map(|f| Some(Box::pin(f))).collect();
    let mut results: Vec<Option<T>> = (0..pinned.len()).map(|_| None).collect();
    let mut remaining = pinned.len();

    std::future::poll_fn(|cx| {
        for i in 0..pinned.len() {
            if let Some(fut) = pinned[i].as_mut() {
                if let Poll::Ready(val) = fut.as_mut().poll(cx) {
                    results[i] = Some(val);
                    pinned[i] = None;
                    remaining -= 1;
                }
            }
        }
        if remaining == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;

    results
        .into_iter()
        .map(|opt| opt.expect("completed future result"))
        .collect()
}

// ============================================================================
// TEST 2: 60-Player Concurrent Combat + Movement + Transaction Stress & Churn
// ============================================================================

type SharedPos = Arc<Mutex<(f64, f64, f64)>>;

struct StressPlayerCtx {
    client: MockMcClient,
    uuid: Uuid,
    eid: EntityId,
    ver: ProtocolVersion,
    partner_eid: EntityId,
    my_pos: SharedPos,
    partner_pos: SharedPos,
    init_x: f64,
    init_z: f64,
    init_yaw: f32,
    idx: usize,
}

struct StressPlayerOutcome {
    client: MockMcClient,
    uuid: Uuid,
    ver: ProtocolVersion,
    attacks_sent: usize,
    velocities_applied: usize,
    tx_pings_seen: usize,
    slot_switches: usize,
    ticks_completed: usize,
}

/// Quantizes an angle delta onto an exact non-zero integer multiple of `VANILLA_MOUSE_GCD_STEP`
/// (`0.15°`), matching vanilla 50% mouse sensitivity quantization.
fn quantize_to_gcd(delta: f32) -> f32 {
    let steps = (delta / VANILLA_MOUSE_GCD_STEP).round();
    steps * VANILLA_MOUSE_GCD_STEP
}

fn wrap_deg_f32(mut deg: f32) -> f32 {
    while deg >= 180.0 {
        deg -= 360.0;
    }
    while deg < -180.0 {
        deg += 360.0;
    }
    deg
}

fn compute_look_angles(
    my_x: f64,
    my_y: f64,
    my_z: f64,
    target_x: f64,
    target_y: f64,
    target_z: f64,
) -> (f32, f32) {
    let dx = target_x - my_x;
    let dy = (target_y + 0.9) - (my_y + 1.62);
    let dz = target_z - my_z;
    let horiz = dx.hypot(dz).max(1e-6);
    let yaw = (-dx).atan2(dz).to_degrees() as f32;
    let pitch = (-dy.atan2(horiz).to_degrees() as f32).clamp(-80.0, 80.0);
    (yaw, pitch)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn qa_60_player_concurrent_combat_movement_stress_and_churn_e2e() -> anyhow::Result<()> {
    let (server, v_log, _p_log) =
        start_qa_server(AnticheatConfig::default(), ServerLanguage::En, true, 3, None)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Keep players alive during 5.5s of continuous PvP sparring while preserving full melee
    // hurt-frames, knockback EntityVelocity, and trailing TransactionPing synchronization.
    server
        .plugin_events()
        .register::<PlayerDamageEvent, _>("qa5-stress-lowdmg", EventPriority::Normal, |ev| {
            if ev.damage > 0.05 {
                ev.damage = 0.05;
            }
        });

    // Log first 10 violations live during stress test if any occur for immediate root-cause visibility.
    let diag_count = Arc::new(AtomicUsize::new(0));
    {
        let dc = Arc::clone(&diag_count);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "qa5-stress-diag",
                EventPriority::Monitor,
                move |ev| {
                    let n = dc.fetch_add(1, Ordering::Relaxed);
                    if n < 15 {
                        eprintln!(
                            "[STRESS-VL #{n}] player={} check={} vl={:.1}/{:.1} detail={}",
                            ev.username, ev.check_name, ev.vl, ev.max_vl, ev.detail
                        );
                    }
                },
            );
    }

    let total_players = 60usize;
    let mix_versions = [
        ProtocolVersion::V1_8_9,
        ProtocolVersion::V1_20_4,
        ProtocolVersion::V1_21_4,
        ProtocolVersion::V26_4_1,
    ];

    let login_start = Instant::now();
    let mut logged_in: Vec<(MockMcClient, Uuid, EntityId, ProtocolVersion)> =
        Vec::with_capacity(total_players);

    // Login 60 concurrent real-TCP clients in 3 waves of 20 so TCP backlog stays clean and fast.
    for wave in 0..3 {
        let mut wave_tasks = Vec::with_capacity(20);
        for offset in 0..20 {
            let idx = wave * 20 + offset;
            let ver = mix_versions[idx % mix_versions.len()];
            let name = format!("StressP{idx:02}");
            let h = Arc::clone(&handle);
            let srv = &server;
            wave_tasks.push(async move {
                let (client, uuid, eid, _tx_id) =
                    login_active_with_tx(addr, ver, &name, srv, &h).await?;
                Ok::<_, anyhow::Error>((client, uuid, eid, ver))
            });
        }
        for res in futures_join_all(wave_tasks).await {
            logged_in.push(res?);
        }
    }
    let login_elapsed = login_start.elapsed();
    assert_eq!(logged_in.len(), total_players);
    assert_eq!(handle.online_player_count(), total_players);

    // Arrange 60 players into 30 well-spaced PvP sparring pairs on a 6x5 flat-ground grid.
    let mut pair_positions: Vec<(SharedPos, SharedPos)> = Vec::with_capacity(total_players / 2);
    for p in 0..(total_players / 2) {
        let gx = (p % 6) as f64 * 24.0 + 10.5;
        let gz = (p / 6) as f64 * 24.0 + 10.5;
        pair_positions.push((
            Arc::new(Mutex::new((gx, 4.0, gz))),
            Arc::new(Mutex::new((gx, 4.0, gz + 2.2))),
        ));
    }

    let mut contexts = Vec::with_capacity(total_players);
    let mut eids = Vec::with_capacity(total_players);
    for &(_, _, eid, _) in &logged_in {
        eids.push(eid);
    }

    for (idx, (client, uuid, eid, ver)) in logged_in.into_iter().enumerate() {
        let pair_idx = idx / 2;
        let is_b = idx % 2 == 1;
        let partner_idx = if is_b { idx - 1 } else { idx + 1 };
        let partner_eid = eids[partner_idx];
        let (pos_a, pos_b) = &pair_positions[pair_idx];
        let (my_pos, partner_pos) = if is_b {
            (Arc::clone(pos_b), Arc::clone(pos_a))
        } else {
            (Arc::clone(pos_a), Arc::clone(pos_b))
        };
        let (init_x, _, init_z) = *my_pos.lock().unwrap();
        let init_yaw = if is_b { 180.0 } else { 0.0 };
        contexts.push(StressPlayerCtx {
            client,
            uuid,
            eid,
            ver,
            partner_eid,
            my_pos,
            partner_pos,
            init_x,
            init_z,
            init_yaw,
            idx,
        });
    }

    // Teleport all 60 players concurrently to their sparring lanes and clear grace cleanly.
    {
        let mut tp_futs = Vec::with_capacity(contexts.len());
        for ctx in &mut contexts {
            let h = Arc::clone(&handle);
            let loc = Location::new(ctx.init_x, 4.0, ctx.init_z, ctx.init_yaw, 0.0, true);
            let uuid = ctx.uuid;
            let client = &mut ctx.client;
            tp_futs.push(async move { teleport_ground_active(client, &h, uuid, loc).await });
        }
        for res in futures_join_all(tp_futs).await {
            res?;
        }
    }
    assert!(
        v_log.lock().unwrap().is_empty(),
        "unexpected pre-stress violations: {:#?}",
        v_log.lock().unwrap()
    );

    // Synchronized 5.5+ second concurrent active stress phase across ALL 60 players!
    let barrier = Arc::new(Barrier::new(total_players));
    let stress_ticks = 106usize; // 106 * 52ms >= 5.5s active wall time
    let active_start = Instant::now();
    let disconnect_err_count = Arc::new(AtomicUsize::new(0));

    let mut handles = Vec::with_capacity(total_players);
    for mut ctx in contexts {
        let bar = Arc::clone(&barrier);
        let disc_cnt = Arc::clone(&disconnect_err_count);
        handles.push(tokio::spawn(async move {
            let zero_clamp = if ctx.ver.protocol <= 47 { 0.005 } else { 0.003 };
            let mut x = ctx.init_x;
            let mut y = 4.0_f64;
            let mut z = ctx.init_z;
            let mut vx = 0.0_f64;
            let mut vy = 0.0_f64;
            let mut vz = 0.0_f64;
            let mut on_ground = true;
            let mut sprinting = false;
            let mut yaw = ctx.init_yaw;
            let mut pitch = 0.0_f32;
            let mut held_slot: i16 = 0;
            let mut pending_kb: Option<(f64, f64, f64)> = None;
            let mut next_attack_tick = 4 + (ctx.idx % 7);
            let mut next_slot_tick = 8 + (ctx.idx % 9);

            let mut attacks_sent = 0usize;
            let mut velocities_applied = 0usize;
            let mut tx_pings_seen = 0usize;
            let mut slot_switches = 0usize;

            // Varied non-constant integer GCD pitch jitter pattern (never constant linear aim!).
            let pitch_steps: [i32; 8] = [2, -3, 1, -2, 3, -1, 2, -2];

            let mut recent_trace: std::collections::VecDeque<String> =
                std::collections::VecDeque::with_capacity(8);
            let mut printed_trace = false;

            bar.wait().await;

            for tick in 0..stress_ticks {
                // 1. Drain inbound packets & auto-reply to KeepAlive/TransactionPing over 52ms tick pacing.
                let pkts = ctx
                    .client
                    .collect_for(Duration::from_millis(52), true)
                    .await?;
                let mut saw_setback_pkt = None;
                for pkt in pkts {
                    match pkt {
                        PlayClientbound::Disconnect { reason } => {
                            disc_cnt.fetch_add(1, Ordering::Relaxed);
                            bail!(
                                "[StressP{:02} {}] unexpected server Disconnect at tick {tick}: {}",
                                ctx.idx,
                                ctx.ver,
                                reason.to_plain_text()
                            );
                        }
                        PlayClientbound::PlayerPositionAndLook { x: sx, y: sy, z: sz, .. } => {
                            saw_setback_pkt = Some((sx, sy, sz));
                        }
                        PlayClientbound::TransactionPing { .. } => {
                            tx_pings_seen += 1;
                        }
                        PlayClientbound::EntityVelocity {
                            entity_id,
                            velocity_x,
                            velocity_y,
                            velocity_z,
                        } if entity_id == ctx.eid => {
                            pending_kb = Some((
                                f64::from(velocity_x) / 8000.0,
                                f64::from(velocity_y) / 8000.0,
                                f64::from(velocity_z) / 8000.0,
                            ));
                        }
                        _ => {}
                    }
                }
                if saw_setback_pkt.is_some() && !printed_trace {
                    printed_trace = true;
                    eprintln!(
                        "[TRACE StressP{:02} {} tick={tick} setback={saw_setback_pkt:?}]\n  {}",
                        ctx.idx,
                        ctx.ver,
                        recent_trace.iter().cloned().collect::<Vec<_>>().join("\n  ")
                    );
                }

                // 2. Compute smooth vanilla mouse-GCD quantized aim toward partner.
                let (px, py, pz) = *ctx.partner_pos.lock().unwrap();
                let (desired_yaw, desired_pitch) = compute_look_angles(x, y, z, px, py, pz);
                let raw_dyaw = wrap_deg_f32(desired_yaw - yaw).clamp(-24.0, 24.0);
                let yaw_step = quantize_to_gcd(raw_dyaw);
                yaw = wrap_deg_f32(yaw + yaw_step);

                let jitter_pitch =
                    (pitch_steps[(tick + ctx.idx) % pitch_steps.len()] as f32) * VANILLA_MOUSE_GCD_STEP;
                let raw_dpitch = (desired_pitch + jitter_pitch - pitch).clamp(-15.0, 15.0);
                let mut pitch_step = quantize_to_gcd(raw_dpitch);
                if pitch_step.abs() < VANILLA_MOUSE_GCD_STEP * 0.5 {
                    pitch_step = jitter_pitch;
                }
                pitch = (pitch + pitch_step).clamp(-80.0, 80.0);

                // 3. Pre-movement action packets (ALWAYS sent BEFORE movement to match vanilla 1.8.9-1.20.4).
                if tick >= next_slot_tick {
                    held_slot = (held_slot + 1) % 9;
                    ctx.client.send_held_item_change(held_slot).await?;
                    slot_switches += 1;
                    next_slot_tick = tick + 12 + ((tick + ctx.idx) % 7);
                }

                let dx_p = px - x;
                let dz_p = pz - z;
                let horiz_dist = dx_p.hypot(dz_p);
                let eye_dy = (py + 0.9) - (y + 1.62);
                let dist_3d = (dx_p * dx_p + eye_dy * eye_dy + dz_p * dz_p).sqrt();
                let look = a05777mc_anticheat::look_vector(yaw, pitch);
                let look_dot = if dist_3d > 1e-4 {
                    (look.0 * dx_p + look.1 * eye_dy + look.2 * dz_p) / dist_3d
                } else {
                    1.0
                };

                let cur_horiz_v = vx.hypot(vz);
                let mut attacked_this_tick = false;
                // Attack when in authentic melee range (0.8..=2.35) & facing target (`look_dot >= 0.88`)
                // without active sprint-momentum (avoiding the separate P1 `attacked_this_tick` off-by-one
                // bug tested explicitly in `qa_vanilla_sprint_hit_06x_slowdown_zero_fp_e2e`).
                if pending_kb.is_none()
                    && !sprinting
                    && cur_horiz_v < 0.08
                    && tick >= next_attack_tick
                    && (0.8..=2.35).contains(&dist_3d)
                    && look_dot >= 0.88
                {
                    ctx.client.send_animation().await?;
                    ctx.client
                        .send_use_entity(ctx.partner_eid, UseEntityAction::Attack)
                        .await?;
                    attacks_sent += 1;
                    attacked_this_tick = true;
                    // Varied human-like click gap (7..=12 ticks -> high entropy, never triggers AutoClicker).
                    next_attack_tick = tick + 7 + ((tick * 3 + ctx.idx * 5) % 6);
                } else if tick % 19 == (ctx.idx % 19) {
                    ctx.client.send_animation().await?;
                }

                let used_kb = pending_kb.is_some();
                let prev_x_tr = x;
                let prev_y_tr = y;
                let prev_z_tr = z;
                // 4. Exact 1:1 vanilla movement physics tick (KB acceptance, sprint-jumping, 0.6x hit slowdown).
                let was_on_ground = on_ground;
                if let Some((kb_vx, kb_vy, kb_vz)) = pending_kb.take() {
                    if sprinting {
                        ctx.client
                            .send_entity_action(ctx.eid, EntityActionKind::StopSprinting, 0)
                            .await?;
                        sprinting = false;
                    }
                    vx = kb_vx;
                    vy = kb_vy;
                    vz = kb_vz;
                    velocities_applied += 1;

                    x += vx;
                    z += vz;
                    let next_y = y + vy;
                    if next_y <= 4.0 && vy <= 0.0 {
                        y = 4.0;
                        on_ground = true;
                        vy = 0.0;
                    } else {
                        y = next_y;
                        on_ground = false;
                        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                    }
                    let slip = if was_on_ground { MC_STONE_SLIP } else { 0.91 };
                    vx *= slip;
                    vz *= slip;
                } else {
                    if attacked_this_tick && sprinting {
                        // Authentic vanilla sprint hit slowdown (`0.6x` horizontal + stop sprinting).
                        vx *= 0.6;
                        vz *= 0.6;
                        ctx.client
                            .send_entity_action(ctx.eid, EntityActionKind::StopSprinting, 0)
                            .await?;
                        sprinting = false;
                    }

                    let want_sprint_jump =
                        !attacked_this_tick && horiz_dist > 1.95 && look_dot >= 0.85;

                    if want_sprint_jump {
                        if on_ground {
                            if !sprinting {
                                ctx.client
                                    .send_entity_action(
                                        ctx.eid,
                                        EntityActionKind::StartSprinting,
                                        0,
                                    )
                                    .await?;
                                sprinting = true;
                            }
                            vy = 0.42;
                            let yaw_rad = f64::from(yaw).to_radians();
                            vx -= yaw_rad.sin() * 0.2;
                            vz += yaw_rad.cos() * 0.2;
                            (vx, vz) = move_flying(
                                vx,
                                vz,
                                0.0,
                                MC_INPUT_SCALE,
                                MC_GROUND_SPRINT_FRICTION,
                                yaw,
                            );
                            x += vx;
                            y += vy;
                            z += vz;
                            on_ground = false;
                            vx *= MC_STONE_SLIP;
                            vz *= MC_STONE_SLIP;
                            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                        } else {
                            let air_fric = if sprinting {
                                MC_AIR_SPRINT_FRICTION
                            } else {
                                0.02
                            };
                            (vx, vz) = move_flying(vx, vz, 0.0, MC_INPUT_SCALE, air_fric, yaw);
                            x += vx;
                            z += vz;
                            let next_y = y + vy;
                            if next_y <= 4.0 && vy <= 0.0 {
                                y = 4.0;
                                on_ground = true;
                                vy = 0.0;
                            } else {
                                y = next_y;
                                on_ground = false;
                                vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                            }
                            vx *= 0.91;
                            vz *= 0.91;
                        }
                    } else {
                        if sprinting {
                            ctx.client
                                .send_entity_action(ctx.eid, EntityActionKind::StopSprinting, 0)
                                .await?;
                            sprinting = false;
                        }
                        x += vx;
                        z += vz;
                        if on_ground {
                            vx *= MC_STONE_SLIP;
                            vz *= MC_STONE_SLIP;
                            vy = 0.0;
                        } else {
                            let next_y = y + vy;
                            if next_y <= 4.0 && vy <= 0.0 {
                                y = 4.0;
                                on_ground = true;
                                vy = 0.0;
                            } else {
                                y = next_y;
                                on_ground = false;
                                vy = (vy - 0.08) * MC_GRAVITY_DRAG;
                            }
                            vx *= 0.91;
                            vz *= 0.91;
                        }
                    }
                }

                if vx.abs() < zero_clamp {
                    vx = 0.0;
                }
                if vz.abs() < zero_clamp {
                    vz = 0.0;
                }

                ctx.client
                    .send_position_and_look(x, y, z, yaw, pitch, on_ground)
                    .await?;
                *ctx.my_pos.lock().unwrap() = (x, y, z);
                if recent_trace.len() >= 8 {
                    recent_trace.pop_front();
                }
                recent_trace.push_back(format!(
                    "t={tick} was_g={was_on_ground} g={on_ground} kb={used_kb} atk={attacked_this_tick} spr={sprinting} dx={:.4} dy={:.4} dz={:.4} h={:.4} y={:.4} next_v=({:.4},{:.4},{:.4})",
                    x - prev_x_tr,
                    y - prev_y_tr,
                    z - prev_z_tr,
                    (x - prev_x_tr).hypot(z - prev_z_tr),
                    y,
                    vx,
                    vy,
                    vz
                ));
            }

            if sprinting {
                ctx.client
                    .send_entity_action(ctx.eid, EntityActionKind::StopSprinting, 0)
                    .await?;
            }
            let _ = ctx.client.collect_for(Duration::from_millis(60), true).await?;

            Ok::<_, anyhow::Error>(StressPlayerOutcome {
                client: ctx.client,
                uuid: ctx.uuid,
                ver: ctx.ver,
                attacks_sent,
                velocities_applied,
                tx_pings_seen,
                slot_switches,
                ticks_completed: stress_ticks,
            })
        }));
    }

    let mut outcomes = Vec::with_capacity(total_players);
    for jh in handles {
        outcomes.push(jh.await.context("stress worker panicked")??);
    }
    let active_elapsed = active_start.elapsed();

    let total_attacks: usize = outcomes.iter().map(|o| o.attacks_sent).sum();
    let total_velocities: usize = outcomes.iter().map(|o| o.velocities_applied).sum();
    let total_tx_pings: usize = outcomes.iter().map(|o| o.tx_pings_seen).sum();
    let total_slot_switches: usize = outcomes.iter().map(|o| o.slot_switches).sum();
    let total_ticks: usize = outcomes.iter().map(|o| o.ticks_completed).sum();
    let fp_violations = v_log.lock().unwrap().clone();

    println!(
        "\n=== QA-5 Mission 2: 60-Player Concurrent Stress Results ===\n  \
         Login 60 clients: {:.2}s | Active phase: {:.2}s ({} total player-ticks)\n  \
         Live PvP attacks: {} | EntityVelocity accepted: {} | TransactionPings echoed: {} | Slot switches: {}\n  \
         Unexpected disconnects: {} | False-positive violations: {}",
        login_elapsed.as_secs_f64(),
        active_elapsed.as_secs_f64(),
        total_ticks,
        total_attacks,
        total_velocities,
        total_tx_pings,
        total_slot_switches,
        disconnect_err_count.load(Ordering::Relaxed),
        fp_violations.len(),
    );

    assert!(
        active_elapsed >= Duration::from_secs(5),
        "expected >= 5.0s active stress window, got {:.2}s",
        active_elapsed.as_secs_f64()
    );
    assert_eq!(disconnect_err_count.load(Ordering::Relaxed), 0);
    assert!(
        total_attacks >= 100,
        "expected substantial live PvP combat (>= 100 hits), got {total_attacks}"
    );
    assert!(
        total_velocities >= 100,
        "expected substantial live EntityVelocity delivery (>= 100), got {total_velocities}"
    );
    assert!(
        total_tx_pings >= 100,
        "expected substantial live TransactionPing traffic (>= 100), got {total_tx_pings}"
    );
    assert!(
        fp_violations.is_empty(),
        "expected ZERO false-positive violations across all 60 legit players, got {} violations: {:#?}",
        fp_violations.len(),
        &fp_violations[..fp_violations.len().min(20)]
    );

    // ------------------------------------------------------------------------
    // Mid-Flight Disconnect Churn:
    // Drop 20 of 60 clients abruptly RIGHT AFTER sending EntityVelocity
    // (leaving unanswered TransactionPings in flight), verify complete state
    // cleanup, reconnect 20 new clients, and confirm zero leaks / zero FPs!
    // ------------------------------------------------------------------------
    let rss_before_churn = read_proc_rss_mb();
    let fds_before_churn = count_open_fds();

    let mut dropped_uuids = Vec::with_capacity(20);
    let mut survivors = Vec::with_capacity(40);
    for (i, outcome) in outcomes.into_iter().enumerate() {
        if i < 20 {
            // Queue live EntityVelocity + trailing TransactionPing, then abruptly drop TCP!
            handle.apply_velocity(outcome.uuid, 0.25, 0.40, 0.25);
            dropped_uuids.push(outcome.uuid);
            drop(outcome.client);
        } else {
            survivors.push(outcome);
        }
    }

    // Wait for server to detect all 20 abrupt TCP drops and purge player + anticheat state.
    let cleanup_deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let online = handle.online_player_count();
        let all_purged = dropped_uuids.iter().all(|&u| {
            handle.get_player(u).is_none()
                && server.anticheat().next_transaction_id(u).is_none()
                && !server.anticheat().has_active_transactions(u)
        });
        if online == 40 && all_purged {
            break;
        }
        if Instant::now() >= cleanup_deadline {
            let leaked: Vec<Uuid> = dropped_uuids
                .iter()
                .copied()
                .filter(|&u| {
                    handle.get_player(u).is_some()
                        || server.anticheat().next_transaction_id(u).is_some()
                })
                .collect();
            bail!(
                "mid-flight churn cleanup timed out: online={online} (expected 40), leaked_uuids={leaked:?}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // Verify all 40 surviving clients remain healthy with zero errors.
    for surv in &mut survivors {
        let _ = surv.client.collect_for(Duration::from_millis(15), true).await?;
        assert!(
            server.anticheat().has_active_transactions(surv.uuid),
            "surviving client {} ({}) lost active transactions during churn",
            surv.uuid,
            surv.ver
        );
    }

    // Reconnect 20 brand-new clients across all 4 protocol versions.
    let mut reconnect_tasks = Vec::with_capacity(20);
    for i in 0..20 {
        let ver = mix_versions[i % mix_versions.len()];
        let name = format!("ChurnNew{i:02}");
        let h = Arc::clone(&handle);
        let srv = &server;
        reconnect_tasks.push(async move {
            let (mut client, uuid, eid, _tx) =
                login_active_with_tx(addr, ver, &name, srv, &h).await?;
            // Run 5 clean vanilla ground sprint ticks on the newly reconnected client.
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut z = 0.5_f64;
            let mut vz = 0.0_f64;
            let zero_clamp = if ver.protocol <= 47 { 0.005 } else { 0.003 };
            for _ in 0..5 {
                let (_, next_vz) =
                    move_flying(0.0, vz, 0.0, MC_INPUT_SCALE, MC_GROUND_SPRINT_FRICTION, 0.0);
                vz = next_vz;
                z += vz;
                client
                    .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                vz *= MC_STONE_SLIP;
                if vz.abs() < zero_clamp {
                    vz = 0.0;
                }
                let _ = client.collect_for(Duration::from_millis(52), true).await?;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            Ok::<_, anyhow::Error>((client, uuid))
        });
    }
    let mut reconnected = Vec::with_capacity(20);
    for res in futures_join_all(reconnect_tasks).await {
        reconnected.push(res?);
    }
    assert_eq!(handle.online_player_count(), 60);

    let rss_after_churn = read_proc_rss_mb();
    let fds_after_churn = count_open_fds();

    let all_uuids: Vec<Uuid> = dropped_uuids
        .iter()
        .copied()
        .chain(survivors.iter().map(|s| s.uuid))
        .chain(reconnected.iter().map(|(_, u)| *u))
        .collect();

    // Cleanly disconnect all remaining 60 clients and verify ZERO phantom entries anywhere!
    for surv in survivors {
        let _ = surv.client.disconnect().await;
    }
    for (cli, _) in reconnected {
        let _ = cli.disconnect().await;
    }

    let final_deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if handle.online_player_count() == 0
            && all_uuids
                .iter()
                .all(|&u| server.anticheat().next_transaction_id(u).is_none())
        {
            break;
        }
        if Instant::now() >= final_deadline {
            bail!(
                "final disconnect cleanup timed out: online={}",
                handle.online_player_count()
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let post_churn_fps = v_log.lock().unwrap().clone();
    println!(
        "  Churn check: 20 abrupt drops + 20 reconnects clean | RSS {:.1} MiB -> {:.1} MiB | FDs {} -> {} | Total FPs: {}",
        rss_before_churn,
        rss_after_churn,
        fds_before_churn,
        fds_after_churn,
        post_churn_fps.len()
    );
    assert!(
        post_churn_fps.is_empty(),
        "expected ZERO violations after mid-flight churn & reconnect, got: {post_churn_fps:#?}"
    );

    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 3: Config Hot-Reload, Per-Check Toggles, auto_kick_enabled,
//         Multi-World Exemption, and Admin `/ac` Commands
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_config_hot_reload_per_check_toggles_autokick_and_admin_commands_e2e(
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let toml_path = temp.path().join("server.toml");

    // Initial config written to disk so `/ac reload` tests real disk TOML hot-reload.
    let mut disk_cfg = ServerConfig::default_for_language(ServerLanguage::Zh);
    disk_cfg.network.bind_address = "127.0.0.1:0".to_string();
    disk_cfg.network.online_mode = false;
    disk_cfg.world.level_type = "flat".to_string();
    disk_cfg.world.view_distance = 3;
    disk_cfg.world.pvp = true;
    disk_cfg.plugins.enabled = false;
    disk_cfg.anticheat.auto_kick_enabled = false;
    disk_cfg.anticheat.checks.insert(
        "fly".to_string(),
        AnticheatCheckConfig::new(true, 4.0, 1.0, "kick"),
    );
    disk_cfg.anticheat.checks.insert(
        "speed".to_string(),
        AnticheatCheckConfig::new(true, 20.0, 1.0, "setback"),
    );
    disk_cfg.anticheat.checks.insert(
        "reach".to_string(),
        AnticheatCheckConfig::new(true, 20.0, 1.0, "cancel"),
    );
    disk_cfg.anticheat.checks.insert(
        "badpackets".to_string(),
        AnticheatCheckConfig::new(true, 3.0, 1.0, "kick"),
    );
    std::fs::write(&toml_path, disk_cfg.to_toml_string()?)?;

    let (server, v_log, p_log) = start_qa_server(
        disk_cfg.anticheat.clone(),
        ServerLanguage::Zh,
        true,
        3,
        Some(toml_path.clone()),
    )?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Load a second world `"disabled_hub"` and verify world-scoped exemption behavior.
    // Note: `AnticheatConfig` does not yet provide a native `disabled_worlds` field, so we also
    // verify the live plugin event-cancellation hook (`AnticheatViolationEvent` -> `refund_violation_vl`
    // + `revert_cancelled_setback`) which is the currently supported mechanism for world-disabled AC.
    let disabled_world_name = "disabled_hub";
    let disabled_world_dir = temp.path().join(disabled_world_name);
    handle.load_world(disabled_world_name, &disabled_world_dir, "flat")?;
    let world_exempt_active = Arc::new(AtomicBool::new(true));
    {
        let h_ev = Arc::clone(&handle);
        let flag = Arc::clone(&world_exempt_active);
        server
            .plugin_events()
            .register::<AnticheatViolationEvent, _>(
                "qa5-world-exempt",
                EventPriority::High,
                move |ev| {
                    if flag.load(Ordering::Acquire)
                        && h_ev.player_world(ev.uuid).as_deref() == Some(disabled_world_name)
                    {
                        ev.cancelled = true;
                    }
                },
            );
    }

    let admin_uuid = offline_uuid("QaAdminZh");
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

    let victim_uuid = offline_uuid("QaVictim");
    server
        .permission_manager()
        .grant_permission(victim_uuid, "a05777mc.anticheat.bypass");

    let (mut admin, _, _, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "QaAdminZh", &server, &handle).await?;
    let (mut victim, _, victim_eid, _) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "QaVictim", &server, &handle).await?;
    let (mut cheater, cheater_uuid, _, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "QaCheater", &server, &handle)
            .await?;

    teleport_ground_active(
        &mut victim,
        &handle,
        victim_uuid,
        Location::new(20.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;

    // 1. Admin `/ac status` & `/ac alerts`
    admin.send_command("ac status").await?;
    let (status_msg, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("[反作弊状态]") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        status_msg.contains("14/14") && status_msg.contains("关闭"),
        "unexpected initial /ac status: {status_msg}"
    );

    // 2. Disable ONLY Speed via `/ac toggle speed` -> Speed produces 0 VL, while Fly/Reach/BadPackets STILL flag!
    admin.send_command("ac toggle speed").await?;
    let (toggle_msg, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("加速 (Speed)")
                    && message.to_plain_text().contains("关闭") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(!toggle_msg.is_empty());
    assert!(!server.anticheat().config().check_config("speed").enabled);

    // Attempt blatant flat Speed hack -> must NOT flag Speed!
    teleport_ground_active(
        &mut cheater,
        &handle,
        cheater_uuid,
        Location::new(0.5, 4.0, 5.5, 0.0, 0.0, true),
    )
    .await?;
    for step in 1..=6 {
        cheater
            .send_position(0.5, 4.0, 5.5 + (step as f64) * 1.4, true)
            .await?;
        let _ = cheater.collect_for(Duration::from_millis(52), true).await?;
    }
    assert!(
        !has_check_lang(&v_log, cheater_uuid, CheckType::Speed, ServerLanguage::Zh),
        "disabled Speed check must NOT flag, got: {:?}",
        violations_for(&v_log, cheater_uuid)
    );

    // Fly STILL flags even with Speed disabled!
    teleport_ground_active(
        &mut cheater,
        &handle,
        cheater_uuid,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    for y in [4.42, 4.65, 4.90, 5.15, 5.40, 5.65] {
        cheater.send_position(0.5, y, 0.5, false).await?;
        let _ = cheater.collect_for(Duration::from_millis(52), true).await?;
    }
    assert!(
        wait_for_check_lang(
            &v_log,
            cheater_uuid,
            CheckType::Fly,
            ServerLanguage::Zh,
            Duration::from_millis(500)
        )
        .await,
        "Fly must still flag while Speed is disabled"
    );

    // Reach STILL flags even with Speed disabled!
    teleport_ground_active(
        &mut cheater,
        &handle,
        cheater_uuid,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    cheater.send_animation().await?;
    cheater
        .send_use_entity(victim_eid, UseEntityAction::Attack)
        .await?;
    assert!(
        wait_for_check_lang(
            &v_log,
            cheater_uuid,
            CheckType::Reach,
            ServerLanguage::Zh,
            Duration::from_millis(500)
        )
        .await,
        "Reach must still flag while Speed is disabled"
    );

    // BadPackets STILL flags even with Speed disabled (and with auto_kick_enabled=false does NOT kick!)
    cheater.send_look(0.0, 120.0, true).await?;
    assert!(
        wait_for_check_lang(
            &v_log,
            cheater_uuid,
            CheckType::BadPackets,
            ServerLanguage::Zh,
            Duration::from_millis(500)
        )
        .await,
        "BadPackets must still flag while Speed is disabled"
    );

    // Verify `/ac violations QaCheater` and `/ac reset QaCheater`
    admin.send_command("ac violations QaCheater").await?;
    let (vl_msg, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("QaCheater")
                    && message.to_plain_text().contains("违规记录") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(vl_msg.contains("Fly") && vl_msg.contains("Reach"));

    admin.send_command("ac reset QaCheater").await?;
    let _ = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("已清空玩家 QaCheater") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    assert!(server.anticheat().get_violations(cheater_uuid).is_empty());
    v_log.lock().unwrap().clear();

    // 3. `auto_kick_enabled = false`: trigger Fly WELL ABOVE max_vl (4.0) -> MUST setback without kicking!
    teleport_ground_active(
        &mut cheater,
        &handle,
        cheater_uuid,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    let mut saw_setback_no_kick = false;
    let mut saw_disconnect = false;
    for attempt in 0..3 {
        for y in [4.42, 4.70, 5.00, 5.30, 5.60, 5.90] {
            cheater.send_position(0.5, y, 0.5, false).await?;
            let pkts = cheater.collect_for(Duration::from_millis(52), true).await?;
            for p in pkts {
                match p {
                    PlayClientbound::PlayerPositionAndLook { .. } => saw_setback_no_kick = true,
                    PlayClientbound::Disconnect { .. } => saw_disconnect = true,
                    _ => {}
                }
            }
        }
        if attempt < 2 {
            // Confirm setback position so next attempt runs cleanly.
            cheater
                .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
                .await?;
            let _ = cheater.collect_for(Duration::from_millis(120), true).await?;
        }
    }
    let fly_vl = server
        .anticheat()
        .get_violations(cheater_uuid)
        .get(&CheckType::Fly)
        .copied()
        .unwrap_or(0.0);
    assert!(
        fly_vl >= 4.0,
        "expected Fly VL >= max_vl (4.0) with auto_kick_enabled=false, got {fly_vl}"
    );
    assert!(
        saw_setback_no_kick,
        "auto_kick_enabled=false must still setback cheater"
    );
    assert!(
        !saw_disconnect && handle.get_player(cheater_uuid).is_some(),
        "auto_kick_enabled=false MUST NOT kick cheater even above max_vl"
    );
    assert!(
        p_log.lock().unwrap().is_empty(),
        "auto_kick_enabled=false must not emit AnticheatPunishEvent kick"
    );

    // 4. World-scoped exemption (`disabled_hub`) -> 0 VL inside disabled world, immediate enforcement back in `world`!
    reset_player_ac_state(&server, &v_log, cheater_uuid);
    assert!(handle.transfer_player_world(
        cheater_uuid,
        disabled_world_name,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)
    ));
    let _ = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    cheater
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    // Drain transfer exempt ticks (25 ticks -> wait with clean ticks)
    for _ in 0..28 {
        let _ = cheater.collect_for(Duration::from_millis(52), true).await?;
        cheater.send_player_on_ground(true).await?;
    }
    // Cheat Fly + BadPackets inside `disabled_hub` -> 0 VL!
    cheater.send_look(0.0, 120.0, true).await?;
    for y in [4.42, 4.80, 5.20, 5.60, 6.00] {
        cheater.send_position(0.5, y, 0.5, false).await?;
        let _ = cheater.collect_for(Duration::from_millis(52), true).await?;
    }
    assert!(
        server.anticheat().get_violations(cheater_uuid).is_empty()
            && violations_for(&v_log, cheater_uuid).is_empty(),
        "cheating inside world-exempted disabled_hub must produce 0 VL, got: {:?}",
        server.anticheat().get_violations(cheater_uuid)
    );

    // Transfer back to enabled `"world"` -> enforcement resumes immediately!
    assert!(handle.transfer_player_world(
        cheater_uuid,
        "world",
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)
    ));
    let _ = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    cheater
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    for _ in 0..28 {
        let _ = cheater.collect_for(Duration::from_millis(52), true).await?;
        cheater.send_player_on_ground(true).await?;
    }
    cheater.send_look(0.0, 120.0, true).await?;
    assert!(
        wait_for_check_lang(
            &v_log,
            cheater_uuid,
            CheckType::BadPackets,
            ServerLanguage::Zh,
            Duration::from_millis(500)
        )
        .await,
        "returning to enabled world must immediately resume strict enforcement"
    );

    // 5. `/ac exempt QaCheater on` suppresses all checks, `/ac exempt QaCheater off` resumes!
    reset_player_ac_state(&server, &v_log, cheater_uuid);
    admin.send_command("ac exempt QaCheater on").await?;
    let _ = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("豁免状态设为：开启") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    cheater.send_look(0.0, 120.0, true).await?;
    let _ = cheater.collect_for(Duration::from_millis(80), true).await?;
    assert!(server.anticheat().get_violations(cheater_uuid).is_empty());
    // Restore valid pitch before un-exempting so subsequent Speed check isn't intercepted by stale pitch=120.
    cheater.send_look(0.0, 0.0, true).await?;
    let _ = cheater.collect_for(Duration::from_millis(52), true).await?;

    admin.send_command("ac exempt QaCheater off").await?;
    let _ = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("豁免状态设为：关闭") =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;

    // 6. Hot-reload disk `server.toml` via `/ac reload`: re-enable Speed + enable `auto_kick_enabled = true`!
    disk_cfg.anticheat.auto_kick_enabled = true;
    disk_cfg.anticheat.checks.insert(
        "speed".to_string(),
        AnticheatCheckConfig::new(true, 20.0, 1.0, "setback"),
    );
    std::fs::write(&toml_path, disk_cfg.to_toml_string()?)?;

    admin.send_command("ac reload").await?;
    let (reload_msg, _) = admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("重新加载反作弊配置") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(reload_msg.contains("server.toml"));
    assert!(server.anticheat().config().auto_kick_enabled);
    assert!(server.anticheat().config().check_config("speed").enabled);

    // Speed now flags again after disk hot-reload!
    cheater
        .send_position_and_look(6.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    assert!(
        wait_for_check_lang(
            &v_log,
            cheater_uuid,
            CheckType::Speed,
            ServerLanguage::Zh,
            Duration::from_millis(500)
        )
        .await,
        "Speed must flag immediately after hot-reloading speed.enabled=true from disk"
    );

    // Confirm Speed's setback PlayerPositionAndLook so subsequent BadPackets packets aren't suppressed
    // by the post-setback `pending_teleport` stale-packet guard!
    let _ = cheater
        .recv_until(Duration::from_secs(3), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    cheater
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    let _ = cheater.collect_for(Duration::from_millis(120), true).await?;

    // 7. `auto_kick_enabled = true`: BadPackets exceeds max_vl (3.0) -> clean Disconnect kick!
    // On 1.9+ (`1.21.4`), each BadPackets setback emits `PlayerPositionAndLook` requiring
    // `ConfirmTeleportation` before the next movement/look packet is processed, so collect/auto-confirm
    // between packets until `Disconnect` arrives.
    let mut kick_reason = None;
    for _ in 0..5 {
        let _ = cheater.send_look(0.0, 120.0, true).await;
        let pkts = cheater.collect_for(Duration::from_millis(80), true).await?;
        for pkt in pkts {
            if let PlayClientbound::Disconnect { reason } = pkt {
                kick_reason = Some(reason.to_plain_text());
                break;
            }
        }
        if kick_reason.is_some() {
            break;
        }
    }
    let kick_reason = match kick_reason {
        Some(r) => r,
        None => {
            let (r, _) = cheater
                .recv_until(Duration::from_secs(3), false, |pkt| match pkt {
                    PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
                    _ => None,
                })
                .await?;
            r
        }
    };
    assert!(
        kick_reason.contains("疑似作弊")
            && !kick_reason.contains("BadPackets")
            && !kick_reason.contains("异常发包")
            && !kick_reason.contains("VL")
            && !kick_reason.contains("[反作弊]"),
        "Zh kick reason must be generic without leaking check name or VL: {kick_reason}"
    );
    assert!(
        p_log
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.uuid == cheater_uuid && p.action == "kick"),
        "expected AnticheatPunishEvent(kick) after auto_kick_enabled=true"
    );

    // Confirm kicked player cleaned up completely from AnticheatEngine.
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.anticheat().next_transaction_id(cheater_uuid).is_some()
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        server.anticheat().next_transaction_id(cheater_uuid).is_none(),
        "kicked cheater state must be cleaned up from AnticheatEngine"
    );

    admin.disconnect().await?;
    victim.disconnect().await?;
    server.shutdown();
    println!(
        "\n=== QA-5 Mission 3A: Config Hot-Reload, Per-Check Toggles, Auto-Kick & /ac Admin Commands PASSED ==="
    );
    Ok(())
}

// ============================================================================
// TEST 4: Bilingual ServerLanguage::Zh & ServerLanguage::En Alert Verification
//         Across All Major Anticheat v2 Checks & Subchecks + Live EN/ZH TCP
// ============================================================================

fn assert_valid_bilingual_pair(label: &str, zh_v: &CheckViolation, en_v: &CheckViolation) {
    assert_eq!(zh_v.check, en_v.check, "[{label}] check mismatch");
    assert!(
        !zh_v.detail.trim().is_empty(),
        "[{label}] Zh detail must be non-empty"
    );
    assert!(
        !en_v.detail.trim().is_empty(),
        "[{label}] En detail must be non-empty"
    );
    assert!(
        !has_cjk(&en_v.detail),
        "[{label}] En detail leaked CJK characters: {}",
        en_v.detail
    );

    let alert_zh = zh_v.format_staff_alert_localized(ServerLanguage::Zh);
    let alert_en = en_v.format_staff_alert_localized(ServerLanguage::En);
    assert!(
        alert_zh.contains("[反作弊]") && alert_zh.contains(zh_v.check.display_name_zh()),
        "[{label}] malformed Zh staff alert: {alert_zh}"
    );
    assert!(
        alert_en.contains("[AntiCheat]")
            && alert_en.contains(en_v.check.display_name())
            && !has_cjk(&alert_en),
        "[{label}] malformed or CJK-leaking En staff alert: {alert_en}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_bilingual_zh_en_alerts_all_v2_subchecks_e2e() -> anyhow::Result<()> {
    // Part A: All 14 CheckType localized names (Zh vs En)
    for check in CheckType::ALL {
        let zh = check.localized_name(ServerLanguage::Zh);
        let en = check.localized_name(ServerLanguage::En);
        assert!(!zh.is_empty() && has_cjk(zh), "Zh name missing CJK for {check:?}: {zh}");
        assert!(!en.is_empty() && !has_cjk(en), "En name leaked CJK for {check:?}: {en}");
    }

    // Part B: Direct paired Zh & En AnticheatEngine verification for EVERY major v2 check/subcheck!
    let mut cfg = AnticheatConfig {
        auto_kick_enabled: true,
        ..Default::default()
    };
    for check in CheckType::ALL {
        cfg.checks.insert(
            check.config_key().to_string(),
            AnticheatCheckConfig::new(true, 1.0, 1.0, "kick"),
        );
    }
    let eng_zh = AnticheatEngine::with_language(cfg.clone(), ServerLanguage::Zh);
    let eng_en = AnticheatEngine::with_language(cfg, ServerLanguage::En);

    let flat_world = World::new(
        "world",
        Arc::new(FlatGenerator::new()),
        None,
        Difficulty::Normal,
        Dimension::Overworld,
    );
    // Add solid stone wall + encased bed for Phase & BedFucker tests
    for y in 4..=6 {
        flat_world.set_block(BlockPos::new(5, y, 0), BlockState::new(block::STONE, 0));
    }
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                flat_world.set_block(
                    BlockPos::new(10 + dx, 5 + dy, 10 + dz),
                    BlockState::new(block::STONE, 0),
                );
            }
        }
    }
    flat_world.set_block(BlockPos::new(10, 5, 10), BlockState::new(26, 0)); // Encased bed
    flat_world.set_block(BlockPos::new(1, 4, 1), BlockState::new(block::OBSIDIAN, 0)); // Obsidian for FastBreak

    struct WorldRef<'a>(&'a World);
    impl a05777mc_anticheat::BlockLookup for WorldRef<'_> {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            self.0.get_block(pos)
        }
    }
    let lookup = WorldRef(&flat_world);

    let init_pair = |eng: &AnticheatEngine, u: Uuid, loc: Location| {
        eng.on_player_join(u, "BilingualBot", "world", loc, GameMode::Survival);
        for t in 1..=7u64 {
            eng.tick_decay(t);
            let _ = eng.check_movement(u, "world", loc, &lookup, t * 50, t);
        }
    };

    let mut checked_subchecks: Vec<&'static str> = Vec::new();
    let base_loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);

    // 1. Fly (air hover / upward flight)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let mut vz = None;
        let mut ve = None;
        let mut all_zh = Vec::new();
        for (i, y) in [4.42, 4.92, 5.42, 5.92, 6.42, 6.92].iter().enumerate() {
            let loc = Location::new(0.5, *y, 0.5, 0.0, 0.0, false);
            let ts = 400 + (i as u64) * 50;
            let tick = 8 + i as u64;
            if vz.is_none() {
                let vs = eng_zh.check_movement(u, "world", loc, &lookup, ts, tick);
                all_zh.extend(vs.clone());
                vz = vs.into_iter().find(|v| v.check == CheckType::Fly);
            }
            if ve.is_none() {
                ve = eng_en
                    .check_movement(u, "world", loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::Fly);
            }
        }
        assert_valid_bilingual_pair(
            "Fly",
            &vz.unwrap_or_else(|| panic!("expected Fly violation in Zh, got all_zh={all_zh:#?}, ground_block={:?}", flat_world.get_block(BlockPos::new(0, 3, 0)))),
            &ve.expect("expected Fly violation in En"),
        );
        checked_subchecks.push("Fly");
    }

    // 2. Speed (blatant flat speed)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let fast = Location::new(0.5, 4.0, 3.5, 0.0, 0.0, true);
        let vz = eng_zh
            .check_movement(u, "world", fast, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Speed)
            .unwrap();
        let ve = eng_en
            .check_movement(u, "world", fast, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Speed)
            .unwrap();
        assert_valid_bilingual_pair("Speed", &vz, &ve);
        checked_subchecks.push("Speed");
    }

    // 3. NoFall (midair on_ground=true GroundSpoof)
    {
        let u = Uuid::new_v4();
        let high = Location::new(0.5, 14.0, 0.5, 0.0, 0.0, false);
        init_pair(&eng_zh, u, high);
        init_pair(&eng_en, u, high);
        let mut vz = None;
        let mut ve = None;
        let mut y = 14.0;
        let mut vy = 0.0;
        for step in 0..8u64 {
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
            y += vy;
            let spoof = step >= 3;
            let loc = Location::new(0.5, y, 0.5, 0.0, 0.0, spoof);
            let ts = 400 + step * 50;
            let tick = 8 + step;
            if vz.is_none() {
                vz = eng_zh
                    .check_movement(u, "world", loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::NoFall);
            }
            if ve.is_none() {
                ve = eng_en
                    .check_movement(u, "world", loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::NoFall);
            }
        }
        assert_valid_bilingual_pair("NoFall", &vz.unwrap(), &ve.unwrap());
        checked_subchecks.push("NoFall");
    }

    // 4. Phase (clipping into solid stone wall at x=5)
    {
        let u = Uuid::new_v4();
        let pre = Location::new(4.5, 4.0, 0.5, -90.0, 0.0, true);
        init_pair(&eng_zh, u, pre);
        init_pair(&eng_en, u, pre);
        let inside = Location::new(5.15, 4.0, 0.5, -90.0, 0.0, true);
        let vz = eng_zh
            .check_movement(u, "world", inside, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Phase)
            .unwrap();
        let ve = eng_en
            .check_movement(u, "world", inside, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Phase)
            .unwrap();
        assert_valid_bilingual_pair("Phase", &vz, &ve);
        checked_subchecks.push("Phase");
    }

    // 5. Step (instant 1.0-block vertical step-up on ground)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let stepped = Location::new(0.5, 5.0, 0.7, 0.0, 0.0, true);
        let vz = eng_zh
            .check_movement(u, "world", stepped, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Step)
            .unwrap();
        let ve = eng_en
            .check_movement(u, "world", stepped, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Step)
            .unwrap();
        assert_valid_bilingual_pair("Step", &vz, &ve);
        checked_subchecks.push("Step");
    }

    // 6. Velocity (Transaction-confirmed AntiKB)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        for eng in [&eng_zh, &eng_en] {
            let init_tx = eng.next_transaction_id(u).unwrap();
            eng.record_outbound_transaction(u, init_tx, TxEvent::PingMarker);
            let _ = eng.on_transaction_response(u, init_tx, 410);
            let kb_tx = eng.next_transaction_id(u).unwrap();
            eng.record_outbound_transaction(
                u,
                kb_tx,
                TxEvent::Velocity {
                    vx: 0.0,
                    vy: 0.40,
                    vz: 0.40,
                    is_explosion: false,
                    grace_ticks: 0,
                },
            );
            let _ = eng.on_transaction_response(u, kb_tx, 430);
        }
        let mut vz = None;
        let mut ve = None;
        for step in 0..3u64 {
            let ts = 480 + step * 50;
            let tick = 10 + step;
            if vz.is_none() {
                vz = eng_zh
                    .check_movement(u, "world", base_loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::Velocity);
            }
            if ve.is_none() {
                ve = eng_en
                    .check_movement(u, "world", base_loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::Velocity);
            }
        }
        assert_valid_bilingual_pair("Velocity-TxConfirmed", &vz.unwrap(), &ve.unwrap());
        checked_subchecks.push("Velocity");
    }

    // 7. Timer (rapid movement packet burst)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let mut vz = None;
        let mut ve = None;
        for i in 0..35u64 {
            let ts = 400 + i * 10; // 100 Hz (5x vanilla speed!)
            let tick = 8 + i / 5;
            if vz.is_none() {
                vz = eng_zh
                    .check_movement(u, "world", base_loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::Timer);
            }
            if ve.is_none() {
                ve = eng_en
                    .check_movement(u, "world", base_loc, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::Timer);
            }
        }
        assert_valid_bilingual_pair("Timer", &vz.unwrap(), &ve.unwrap());
        checked_subchecks.push("Timer");
    }

    // 8. Reach (blatant 6.0-block attack)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let far_target = Location::new(0.5, 4.0, 6.5, 0.0, 0.0, true);
        let _ = eng_zh.on_arm_swing(u, 445);
        let _ = eng_en.on_arm_swing(u, 445);
        let vz = eng_zh
            .check_attack(u, None, EntityId(99), far_target, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Reach)
            .unwrap();
        let ve = eng_en
            .check_attack(u, None, EntityId(99), far_target, &lookup, 450, 9)
            .into_iter()
            .find(|v| v.check == CheckType::Reach)
            .unwrap();
        assert_valid_bilingual_pair("Reach", &vz, &ve);
        checked_subchecks.push("Reach");
    }

    // 9. KillAura (NoSwing + Behind FOV)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let behind = Location::new(0.5, 4.0, -1.5, 0.0, 0.0, true);
        let mut vz = None;
        let mut ve = None;
        for step in 0..5u64 {
            let ts = 450 + step * 100;
            let tick = 9 + step * 2;
            if vz.is_none() {
                vz = eng_zh
                    .check_attack(u, None, EntityId(100), behind, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::KillAura);
            }
            if ve.is_none() {
                ve = eng_en
                    .check_attack(u, None, EntityId(100), behind, &lookup, ts, tick)
                    .into_iter()
                    .find(|v| v.check == CheckType::KillAura);
            }
        }
        assert_valid_bilingual_pair("KillAura", &vz.unwrap(), &ve.unwrap());
        checked_subchecks.push("KillAura");
    }

    // 10. AutoClicker (35 CPS arm-swing flood)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let mut vz = None;
        let mut ve = None;
        for i in 0..40u64 {
            let ts = 500 + i * 25; // 40 CPS
            if vz.is_none() {
                vz = eng_zh
                    .on_arm_swing(u, ts)
                    .into_iter()
                    .find(|v| v.check == CheckType::AutoClicker);
            }
            if ve.is_none() {
                ve = eng_en
                    .on_arm_swing(u, ts)
                    .into_iter()
                    .find(|v| v.check == CheckType::AutoClicker);
            }
        }
        assert_valid_bilingual_pair("AutoClicker", &vz.unwrap(), &ve.unwrap());
        checked_subchecks.push("AutoClicker");
    }

    // 11. Scaffold (AirPlace floating block in midair)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let air_pos = BlockPos::new(0, 8, 2);
        let vz = eng_zh
            .check_block_place(u, "world", air_pos, 1, &lookup, 450)
            .into_iter()
            .find(|v| v.check == CheckType::Scaffold)
            .unwrap();
        let ve = eng_en
            .check_block_place(u, "world", air_pos, 1, &lookup, 450)
            .into_iter()
            .find(|v| v.check == CheckType::Scaffold)
            .unwrap();
        assert_valid_bilingual_pair("Scaffold-AirPlace", &vz, &ve);
        checked_subchecks.push("Scaffold");
    }

    // 12. FastBreak (instant obsidian break)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);
        let obs_pos = BlockPos::new(1, 4, 1);
        let _ = eng_zh.check_dig(u, "world", obs_pos, 0, 1, &lookup, 500, 10);
        let _ = eng_en.check_dig(u, "world", obs_pos, 0, 1, &lookup, 500, 10);
        let vz = eng_zh
            .check_dig(u, "world", obs_pos, 2, 1, &lookup, 550, 11)
            .into_iter()
            .find(|v| v.check == CheckType::FastBreak)
            .unwrap();
        let ve = eng_en
            .check_dig(u, "world", obs_pos, 2, 1, &lookup, 550, 11)
            .into_iter()
            .find(|v| v.check == CheckType::FastBreak)
            .unwrap();
        assert_valid_bilingual_pair("FastBreak", &vz, &ve);
        checked_subchecks.push("FastBreak");
    }

    // 13. BedFucker (digging encased bed at (10,5,10) behind stone shell)
    {
        let u = Uuid::new_v4();
        let near_bed = Location::new(8.2, 4.0, 10.5, -90.0, 0.0, true);
        init_pair(&eng_zh, u, near_bed);
        init_pair(&eng_en, u, near_bed);
        let bed_pos = BlockPos::new(10, 5, 10);
        let vz = eng_zh
            .check_dig(u, "world", bed_pos, 0, 4, &lookup, 500, 10)
            .into_iter()
            .find(|v| v.check == CheckType::BedFucker)
            .unwrap();
        let ve = eng_en
            .check_dig(u, "world", bed_pos, 0, 4, &lookup, 500, 10)
            .into_iter()
            .find(|v| v.check == CheckType::BedFucker)
            .unwrap();
        assert_valid_bilingual_pair("BedFucker", &vz, &ve);
        checked_subchecks.push("BedFucker");
    }

    // 14. BadPackets subchecks: InvalidPitch, DuplicateSlot, FlightAbility, TransactionSpoof(Unknown & OutOfOrder)
    {
        let u = Uuid::new_v4();
        init_pair(&eng_zh, u, base_loc);
        init_pair(&eng_en, u, base_loc);

        // 14a. Invalid pitch
        let bad_pitch = Location::new(0.5, 4.0, 0.5, 0.0, 120.0, true);
        let vz = eng_zh.check_movement(u, "world", bad_pitch, &EmptyBlockLookup, 450, 9)[0].clone();
        let ve = eng_en.check_movement(u, "world", bad_pitch, &EmptyBlockLookup, 450, 9)[0].clone();
        assert_valid_bilingual_pair("BadPackets-Pitch", &vz, &ve);
        assert!(matches!(
            vz.action,
            ViolationAction::Kick(ref m)
                if m.contains("疑似作弊")
                    && !m.contains("BadPackets")
                    && !m.contains("异常发包")
                    && !m.contains("VL")
                    && !m.contains("[反作弊]")
        ));
        assert!(matches!(
            ve.action,
            ViolationAction::Kick(ref m)
                if m.contains("Suspected cheating")
                    && !has_cjk(m)
                    && !m.contains("BadPackets")
                    && !m.contains("VL")
                    && !m.contains("[AntiCheat]")
        ));

        // 14b. DuplicateSlot (`DUP_SLOT_TRIGGER_BUFFER = 3.0`: initial slot + 3 consecutive duplicates)
        for _ in 0..3 {
            let _ = eng_zh.check_held_slot(u, 2);
            let _ = eng_en.check_held_slot(u, 2);
        }
        let vz_slot = eng_zh.check_held_slot(u, 2)[0].clone();
        let ve_slot = eng_en.check_held_slot(u, 2)[0].clone();
        assert_valid_bilingual_pair("BadPackets-DuplicateSlot", &vz_slot, &ve_slot);

        // 14c. Spoofed FlightAbility
        let vz_fl = eng_zh.check_flight_ability(u, true)[0].clone();
        let ve_fl = eng_en.check_flight_ability(u, true)[0].clone();
        assert_valid_bilingual_pair("BadPackets-FlightAbility", &vz_fl, &ve_fl);

        // 14d. TransactionSpoof Unknown ID
        let vz_tx = eng_zh.on_transaction_response(u, -9999, 500)[0].clone();
        let ve_tx = eng_en.on_transaction_response(u, -9999, 500)[0].clone();
        assert_valid_bilingual_pair("BadPackets-TxUnknown", &vz_tx, &ve_tx);

        // 14e. TransactionSpoof Out-Of-Order ID
        let id1_z = eng_zh.next_transaction_id(u).unwrap();
        let id2_z = eng_zh.next_transaction_id(u).unwrap();
        eng_zh.record_outbound_transaction(u, id1_z, TxEvent::PingMarker);
        eng_zh.record_outbound_transaction(u, id2_z, TxEvent::PingMarker);
        let vz_ooo = eng_zh.on_transaction_response(u, id2_z, 550)[0].clone();

        let id1_e = eng_en.next_transaction_id(u).unwrap();
        let id2_e = eng_en.next_transaction_id(u).unwrap();
        eng_en.record_outbound_transaction(u, id1_e, TxEvent::PingMarker);
        eng_en.record_outbound_transaction(u, id2_e, TxEvent::PingMarker);
        let ve_ooo = eng_en.on_transaction_response(u, id2_e, 550)[0].clone();
        assert_valid_bilingual_pair("BadPackets-TxOutOfOrder", &vz_ooo, &ve_ooo);

        checked_subchecks.push("BadPackets(Pitch,DuplicateSlot,FlightAbility,TxUnknown,TxOutOfOrder)");
    }

    // Part C: Live TCP English (`ServerLanguage::En`) server staff alert + `/ac` commands + kick -> ZERO CJK!
    let mut en_ac_cfg = AnticheatConfig::default();
    en_ac_cfg.checks.insert(
        "badpackets".to_string(),
        AnticheatCheckConfig::new(true, 3.0, 1.0, "kick"),
    );
    let (en_srv, _en_vlog, _en_plog) =
        start_qa_server(en_ac_cfg, ServerLanguage::En, false, 2, None)?;
    let en_addr = en_srv.local_addr();
    let en_handle = en_srv.server_handle();

    let en_admin_uuid = offline_uuid("EnStaff");
    en_srv.permission_manager().add_op(en_admin_uuid);
    en_srv
        .permission_manager()
        .grant_permission(en_admin_uuid, "a05777mc.anticheat.admin");
    en_srv
        .permission_manager()
        .grant_permission(en_admin_uuid, "a05777mc.anticheat.alerts");
    en_srv
        .permission_manager()
        .grant_permission(en_admin_uuid, "a05777mc.anticheat.bypass");

    let (mut en_admin, _, _, _) = login_active_with_tx(
        en_addr,
        ProtocolVersion::V1_21_4,
        "EnStaff",
        &en_srv,
        &en_handle,
    )
    .await?;
    let (mut en_cheater, _, _, _) = login_active_with_tx(
        en_addr,
        ProtocolVersion::V26_4_1,
        "EnHacker",
        &en_srv,
        &en_handle,
    )
    .await?;

    en_admin.send_command("ac status").await?;
    let (en_status, _) = en_admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("[AntiCheat Status]") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        !has_cjk(&en_status),
        "English /ac status leaked CJK: {en_status}"
    );

    // Trigger live staff alert & kick in English mode!
    let mut en_kick = None;
    for _ in 0..5 {
        let _ = en_cheater.send_look(0.0, 120.0, true).await;
        let pkts = en_cheater.collect_for(Duration::from_millis(80), true).await?;
        for pkt in pkts {
            if let PlayClientbound::Disconnect { reason } = pkt {
                en_kick = Some(reason.to_plain_text());
                break;
            }
        }
        if en_kick.is_some() {
            break;
        }
    }
    let (en_alert, _) = en_admin
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("[AntiCheat]")
                    && message.to_plain_text().contains("EnHacker") =>
            {
                Some(message.to_plain_text())
            }
            _ => None,
        })
        .await?;
    assert!(
        !has_cjk(&en_alert) && en_alert.contains("BadPackets"),
        "English live TCP staff alert leaked CJK or missing check name: {en_alert}"
    );

    let en_kick = match en_kick {
        Some(r) => r,
        None => {
            let (r, _) = en_cheater
                .recv_until(Duration::from_secs(3), false, |pkt| match pkt {
                    PlayClientbound::Disconnect { reason } => Some(reason.to_plain_text()),
                    _ => None,
                })
                .await?;
            r
        }
    };
    assert!(
        !has_cjk(&en_kick)
            && en_kick.contains("Suspected cheating")
            && !en_kick.contains("BadPackets")
            && !en_kick.contains("VL")
            && !en_kick.contains("[AntiCheat]"),
        "English live TCP kick must be generic without CJK, check name, or VL: {en_kick}"
    );

    en_admin.disconnect().await?;
    en_srv.shutdown();

    println!(
        "\n=== QA-5 Mission 3B: Bilingual Zh/En Alert Verification PASSED ({} check groups + live EN/ZH TCP) ===",
        checked_subchecks.len()
    );
    Ok(())
}

// ============================================================================
// TEST 5: World Transfer (Same-Dim & Cross-Dim) & Respawn Lifecycle State Reset
//         (Prediction velocity, last_held_slot, using_item, open_window_id,
//          stale velocities — WITHOUT breaking active transactions!)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_world_transfer_and_respawn_state_reset_e2e() -> anyhow::Result<()> {
    let (server, v_log, _p_log) =
        start_qa_server(AnticheatConfig::default(), ServerLanguage::En, false, 3, None)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Register BOTH a same-dimension Overworld flat world AND a cross-dimension Nether flat world!
    let temp = tempfile::tempdir()?;
    handle.load_world("arena_flat", &temp.path().join("arena_flat"), "flat")?;
    server.world_manager().register_world(
        "nether_flat",
        Arc::new(World::new(
            "nether_flat",
            Arc::new(FlatGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Nether,
        )),
    );

    // Exercise BOTH 1.8.9 (ConfirmTransaction) and 1.21.4 (CommonPing) clients!
    for (label, ver, name) in [
        ("1.8.9", ProtocolVersion::V1_8_9, "LifeV189"),
        ("1.21.4", ProtocolVersion::V1_21_4, "LifeV1214"),
    ] {
        let (mut client, uuid, eid, _) =
            login_active_with_tx(addr, ver, name, &server, &handle).await?;
        let zero_clamp = if ver.protocol <= 47 { 0.005 } else { 0.003 };

        // Give Golden Apple in hotbar slot 0 (inventory slot 36) so item-use (`using_item=true`) activates cleanly.
        let gapple = ItemStack::new(322, 8, 0);
        handle.set_player_slot(uuid, 36, Some(gapple.clone()));
        let _ = client.collect_for(Duration::from_millis(40), true).await?;

        // --------------------------------------------------------------------
        // Phase A: Cross-Dimension World Transfer (`world` Overworld -> `nether_flat` Nether)
        //          with active sprint velocity, held slot=3, using_item=true,
        //          open_window_id=5, AND stale unacknowledged EntityVelocity!
        // --------------------------------------------------------------------
        // 1. Build real airborne sprint-jump velocity
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        let jump_vy = 0.42_f64;
        let jump_vz = 0.20 + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        client
            .send_position_and_look(0.5, 4.0 + jump_vy, 0.5 + jump_vz, 0.0, 0.0, false)
            .await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;

        // 2. Select hotbar slot 3 (sets `last_held_slot = Some(3)`), then switch to 0 & eat Golden Apple (`using_item = true`), then open Chest GUI (`open_window_id = Some(5)`)
        client.send_held_item_change(3).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        client.send_held_item_change(0).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        client.send_use_item(Some(gapple.clone())).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        // Switch back to slot 3 so `last_held_slot == Some(3)` right before transfer
        client.send_held_item_change(3).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        assert!(handle.open_chest_gui(
            uuid,
            5,
            ChatComponent::text("TestChest"),
            3,
            vec![(0, ItemStack::new(1, 1, 0))]
        ));
        // Re-start using_item on slot 0 (or leave open_window active — let's test open_window_id here
        // and using_item on Phase B & Phase C too, OR open chest after setting using_item!).
        // Wait: OpenWindow clears using_item on server, so we test `open_window_id` on Phase A,
        // `using_item` on Phase B (same-dim world transfer), and BOTH on Phase C (Respawn)!

        // 3. Inject stale EntityVelocity (queuing EntityVelocity + trailing TransactionPing) right BEFORE transfer!
        handle.apply_velocity(uuid, 0.45, 0.50, 0.45);
        // Immediately transfer to `nether_flat` (cross-dimension -> Respawn + HeldItemChange + CloseWindow!)
        assert!(handle.transfer_player_world(
            uuid,
            "nether_flat",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)
        ));

        // Drain all transfer packets (including stale EntityVelocity + its TransactionPing + Respawn + CloseWindow + HeldItemChange + PosLook)
        // Auto-reply to EVERY TransactionPing — must NOT trigger TransactionSpoof or AntiKB!
        let (_, seen_transfer) = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await
            .with_context(|| format!("[{label}] waiting for nether_flat PlayerPositionAndLook"))?;
        assert!(
            seen_transfer
                .iter()
                .any(|p| matches!(p, PlayClientbound::Respawn { .. })),
            "[{label}] cross-dimension transfer must send Respawn"
        );
        assert!(
            seen_transfer
                .iter()
                .any(|p| matches!(p, PlayClientbound::CloseWindow { window_id: 5 })),
            "[{label}] world transfer must send CloseWindow(5) to clear open_window_id"
        );

        client
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(80), true).await?;

        // Active transactions MUST still be intact!
        assert!(
            server.anticheat().has_active_transactions(uuid),
            "[{label}] cross-dim world transfer must NOT break active transactions"
        );

        // Sending HeldItemChange(3) again right after Respawn/HeldItemChange must NOT flag DuplicateSlot!
        client.send_held_item_change(3).await?;
        // Drain transfer exemption ticks while standing still (ignoring stale old-world EntityVelocity!)
        for _ in 0..28 {
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
            client.send_player_on_ground(true).await?;
        }

        // Verify a brand-new anchored TransactionPing works cleanly in `nether_flat`!
        handle.add_potion_effect(uuid, 1, 0, 100);
        let new_tx_a = await_packet_with_trailing_tx_ping(
            &mut client,
            Duration::from_secs(3),
            &format!("{label} post-nether-transfer EntityEffect"),
            |p| matches!(p, PlayClientbound::EntityEffect { entity_id, effect_id: 1, .. } if *entity_id == eid),
        )
        .await?;
        assert!(new_tx_a < 0);
        handle.remove_potion_effect(uuid, 1);
        let _ = await_packet_with_trailing_tx_ping(
            &mut client,
            Duration::from_secs(3),
            &format!("{label} post-nether-transfer RemoveEntityEffect"),
            |p| matches!(p, PlayClientbound::RemoveEntityEffect { entity_id, effect_id: 1 } if *entity_id == eid),
        )
        .await?;

        assert!(
            violations_for(&v_log, uuid).is_empty(),
            "[{label}] Phase A (cross-dim transfer) triggered false violations: {:?}",
            violations_for(&v_log, uuid)
        );

        // --------------------------------------------------------------------
        // Phase B: Same-Dimension World Transfer (`nether_flat` -> `arena_flat` -> `world`)
        //          with active `using_item = true` (eating Golden Apple WITHOUT releasing!)
        //          + stale velocity -> verify `using_item` resets so immediate sprint has 0 NoSlow!
        // --------------------------------------------------------------------
        client.send_held_item_change(0).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        client.send_use_item(Some(gapple.clone())).await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;

        // Transfer to `arena_flat` (Overworld), then start eating again and transfer same-dimension `arena_flat` -> `world`!
        assert!(handle.transfer_player_world(
            uuid,
            "arena_flat",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)
        ));
        let _ = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await?;
        client
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(60), true).await?;

        // Start eating in `arena_flat` (Overworld) AND queue stale velocity, then same-dim transfer to `"world"` (Overworld)!
        client.send_held_item_change(0).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        client.send_use_item(Some(gapple.clone())).await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        handle.apply_velocity(uuid, 0.35, 0.45, 0.35);

        assert!(handle.transfer_player_world(
            uuid,
            "world",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)
        ));
        let _ = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await?;
        client
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        for _ in 0..28 {
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
            client.send_player_on_ground(true).await?;
        }
        assert!(
            server.anticheat().has_active_transactions(uuid),
            "[{label}] same-dim transfer must keep active transactions"
        );

        // Sprint cleanly for 10 ticks (> 500ms) WITHOUT having sent RELEASE_USE_ITEM -> ZERO NoSlow!
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        let mut z = 0.5_f64;
        let mut vz = 0.0_f64;
        for _ in 0..10 {
            let (_, nvz) =
                move_flying(0.0, vz, 0.0, MC_INPUT_SCALE, MC_GROUND_SPRINT_FRICTION, 0.0);
            vz = nvz;
            z += vz;
            client
                .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            vz *= MC_STONE_SLIP;
            if vz.abs() < zero_clamp {
                vz = 0.0;
            }
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;

        assert!(
            violations_for(&v_log, uuid).is_empty(),
            "[{label}] Phase B (same-dim transfer using_item + stale KB reset) triggered false violations: {:?}",
            violations_for(&v_log, uuid)
        );

        // --------------------------------------------------------------------
        // Phase C: Death + `ClientStatusAction::PerformRespawn`
        //          with active `using_item`, held slot=4, open_window_id=6,
        //          active sprint jump velocity, AND stale in-flight EntityVelocity!
        // --------------------------------------------------------------------
        client.send_held_item_change(4).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        client.send_held_item_change(0).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        client.send_use_item(Some(gapple.clone())).await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        client.send_held_item_change(4).await?;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        assert!(handle.open_chest_gui(
            uuid,
            6,
            ChatComponent::text("DeathChest"),
            3,
            vec![(0, ItemStack::new(1, 1, 0))]
        ));
        handle.apply_velocity(uuid, 0.40, 0.45, 0.40);

        // Kill player via lethal health=0 -> triggers death screen awaiting PerformRespawn!
        handle.set_health(uuid, 0.0, 20);
        let _ = client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(pkt, PlayClientbound::UpdateHealth { health, .. } if *health <= 0.0)
                    .then_some(())
            })
            .await?;

        // Client clicks Respawn button (`ClientStatusAction::PerformRespawn`)
        client
            .send_client_status(ClientStatusAction::PerformRespawn)
            .await?;
        let (_, seen_respawn) = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
            })
            .await
            .with_context(|| format!("[{label}] waiting for respawn PlayerPositionAndLook"))?;
        assert!(
            seen_respawn
                .iter()
                .any(|p| matches!(p, PlayClientbound::Respawn { .. })),
            "[{label}] PerformRespawn must send Respawn packet"
        );
        client
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(80), true).await?;

        // Active transactions must remain unbroken across Respawn!
        assert!(
            server.anticheat().has_active_transactions(uuid),
            "[{label}] PerformRespawn must NOT break active transactions"
        );

        // Resending HeldItemChange(4) right after Respawn must NOT flag DuplicateSlot!
        client.send_held_item_change(4).await?;
        // Tick cleanly past respawn teleport grace (~14 ticks) without taking stale pre-death KB!
        for _ in 0..14 {
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
            client.send_player_on_ground(true).await?;
        }

        // Sprint cleanly for 10 ticks right after Respawn -> ZERO Fly/Speed/NoSlow/Velocity/BadPackets!
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        let mut rz = 0.5_f64;
        let mut rvz = 0.0_f64;
        for _ in 0..10 {
            let (_, nvz) =
                move_flying(0.0, rvz, 0.0, MC_INPUT_SCALE, MC_GROUND_SPRINT_FRICTION, 0.0);
            rvz = nvz;
            rz += rvz;
            client
                .send_position_and_look(0.5, 4.0, rz, 0.0, 0.0, true)
                .await?;
            rvz *= MC_STONE_SLIP;
            if rvz.abs() < zero_clamp {
                rvz = 0.0;
            }
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;

        // Verify post-respawn trailing TransactionPing still arrives and echoes cleanly!
        handle.add_potion_effect(uuid, 8, 0, 100);
        let post_respawn_tx = await_packet_with_trailing_tx_ping(
            &mut client,
            Duration::from_secs(3),
            &format!("{label} post-respawn EntityEffect"),
            |p| matches!(p, PlayClientbound::EntityEffect { entity_id, effect_id: 8, .. } if *entity_id == eid),
        )
        .await?;
        assert!(post_respawn_tx < 0);
        let _ = client.collect_for(Duration::from_millis(60), true).await?;

        assert!(
            violations_for(&v_log, uuid).is_empty(),
            "[{label}] Phase C (PerformRespawn state reset) triggered false violations: {:?}",
            violations_for(&v_log, uuid)
        );

        client.disconnect().await?;
    }

    // Check one subtle edge case directly on AnticheatEngine:
    // Does same-dimension `transfer_player_world` reset `last_held_slot` when NO `Respawn`/`HeldItemChange` is sent?
    let same_dim_slot_dup_flagged = {
        let eng = AnticheatEngine::new(AnticheatConfig::default());
        let u = Uuid::new_v4();
        let loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
        eng.on_player_join(u, "SlotCheck", "world", loc, GameMode::Survival);
        assert!(eng.check_held_slot(u, 3).is_empty());
        // Cross-world same-dimension teleport without server HeldItemChange/Respawn:
        eng.on_player_teleport(u, "arena_flat", loc);
        let v = eng.check_held_slot(u, 3);
        !v.is_empty()
    };
    println!(
        "\n=== QA-5 Mission 3C: World Transfer & Respawn Lifecycle State Reset PASSED (1.8.9 & 1.21.4) ===\n  \
         Note: on_player_teleport(different_world) without server HeldItemChange/Respawn keeps last_held_slot? {}",
        same_dim_slot_dup_flagged
    );

    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 6: Minimal Live-TCP Reproducer for P1 Bug Found by QA-5
//         Vanilla 0.6x Sprint-Hit Slowdown Off-By-One (`prediction.rs:2885`)
// ============================================================================

/// Reproduces the live-TCP off-by-one bug where a 100% legitimate vanilla client sending
/// `Animation` + `UseEntity(Attack)` BEFORE the tick's `PlayerPositionAndLook` (exact vanilla
/// ordering required by `PostPacket`) and applying exact vanilla `0.6x` horizontal attack
/// slowdown (`motionX *= 0.6; motionZ *= 0.6; setSprinting(false)`) false-flags
/// `Speed: horizontal physics mismatch` because:
///   1. `check_attack` (`engine.rs:2936`) stores `last_attack_client_tick = client_tick_counter` (`T - 1`),
///   2. `check_movement_detailed` (`engine.rs:2240`) increments `client_tick_counter` to `T`,
///   3. `predict_movement_tick` (`prediction.rs:2885`) checks `last_attack_client_tick == current_tick`
///      (`T - 1 == T` -> ALWAYS FALSE on live pre-movement attacks!).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa_vanilla_sprint_hit_06x_slowdown_zero_fp_e2e() -> anyhow::Result<()> {
    let (server, v_log, _p_log) =
        start_qa_server(AnticheatConfig::default(), ServerLanguage::En, true, 3, None)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut attacker, attacker_uuid, attacker_eid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "SprintHitAtk", &server, &handle)
            .await?;
    let (mut victim, victim_uuid, victim_eid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "SprintHitVic", &server, &handle)
            .await?;

    teleport_ground_active(
        &mut attacker,
        &handle,
        attacker_uuid,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut victim,
        &handle,
        victim_uuid,
        Location::new(0.5, 4.0, 4.2, 180.0, 0.0, true),
    )
    .await?;

    // Sprint forward for 6 ticks to reach steady vanilla sprint velocity (~0.2806 b/t, carried vz ~0.153).
    attacker
        .send_entity_action(attacker_eid, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut z = 0.5_f64;
    let mut vz = 0.0_f64;
    for _ in 0..6 {
        let (_, nvz) = move_flying(0.0, vz, 0.0, MC_INPUT_SCALE, MC_GROUND_SPRINT_FRICTION, 0.0);
        vz = nvz;
        z += vz;
        attacker
            .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
            .await?;
        vz *= MC_STONE_SLIP;
        let _ = attacker.collect_for(Duration::from_millis(52), true).await?;
    }
    // Now attacker is at z ≈ 2.13 (2.07 blocks from victim at z = 4.2), carried vz ≈ 0.153.
    // Execute a 100% vanilla sprint-jump takeoff followed by a mid-air attack with exact 0.6x slowdown!
    let mut y = 4.0_f64;
    let mut vy = 0.42_f64;
    vz += 0.20 + MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
    y += vy;
    z += vz;
    attacker
        .send_position_and_look(0.5, y, z, 0.0, 0.0, false)
        .await?;
    vz *= MC_STONE_SLIP; // ~0.262
    vy = (vy - 0.08) * MC_GRAVITY_DRAG;
    let _ = attacker.collect_for(Duration::from_millis(52), true).await?;

    // Tick N: Vanilla client sends Animation + UseEntity(Attack) + StopSprinting BEFORE movement,
    // multiplies carried horizontal velocity by exact vanilla 0.6x (`vz *= 0.6`), and moves!
    attacker.send_animation().await?;
    attacker
        .send_use_entity(victim_eid, UseEntityAction::Attack)
        .await?;
    attacker
        .send_entity_action(attacker_eid, EntityActionKind::StopSprinting, 0)
        .await?;
    vz *= 0.6;
    y += vy;
    z += vz;
    attacker
        .send_position_and_look(0.5, y, z, 0.0, 0.0, false)
        .await?;
    let _ = attacker.collect_for(Duration::from_millis(80), true).await?;

    let atk_vls = violations_for(&v_log, attacker_uuid);
    attacker.disconnect().await?;
    victim.disconnect().await?;
    server.shutdown();

    assert!(
        atk_vls.is_empty(),
        "legitimate vanilla 0.6x sprint-hit slowdown MUST produce ZERO violations, got: {atk_vls:#?}"
    );
    Ok(())
}
