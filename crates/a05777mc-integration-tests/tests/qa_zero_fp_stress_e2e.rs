//! QA-1 Real-Player BedWars & Vanilla Edge-Case False-Positive Hunter E2E Suite.
//!
//! Runs 100% legitimate vanilla Minecraft client physics & packet flows against a live-TCP
//! `a05777MC` server using `AnticheatConfig::default()` (ZERO loosened thresholds, ZERO bypass
//! permissions) across protocols `1.8.9 (47)`, `1.12.2 (340)`, `1.20.4 (765)`, `1.21.4 (769)`,
//! and `26.4.1 (779)` with active Grim-style `TransactionPing`/`TransactionPong` sync.
//!
//! Covers 5 high-risk BedWars & vanilla gameplay domains:
//! 1. Latency jitter & JVM GC pause bursts (`350ms` stutter + 7 queued ticks at `5ms` spacing)
//! 2. Real BedWars combat & knockback chaos (Knockback Stick II + sprint, double TNT/Fireball
//!    jumps with Speed II + Jump Boost V, mid-air/mid-sprint potion expiry, 1.8.9 sword block,
//!    1.20.4+ shield block, full Golden Apple consume + `EntityStatus(9)`, hotbar slot cancel
//!    mid-eat, and right-clicking non-consumables while sprinting)
//! 3. Fast Ninja/Eagle speed-bridging (1.8.9 + 26.4.1 incl. 1.17+ duplicate right-click PosRot),
//!    fast 6-block pillar towering, Water-bucket MLG from `y=20.0` into water at `y=4.0`, and
//!    Ender Pearl wall clutch + immediate block placement
//! 4. Tricky 3D partial blocks & version-specific collisions (closed bottom/top trapdoors, open
//!    trapdoor, open door, open fence gate, single & double chest, bed 1.8.9 no-bounce vs 1.12+
//!    `0.66x` bounce, 1..7 snow layers, carpet, lily pad `1.8.9` 0.015625 vs `1.9+` 0.09375,
//!    soul sand, packed ice + 2-block ceiling headhitter, cobweb walk + clean exit, 1.14+
//!    trapdoor/1-block crawl `0.6` height, 1.8.9 vs 1.12.2 vs 1.14+ sneaking under ~1.65 ceiling)
//! 5. Rapid shop NPC GUI clicks, server-forced `HeldItemChange(0)` respawn/kit reset + switch
//!    back to slot 3, Endstone with Haste II + Efficiency III Diamond Pickaxe, Wool with Shears,
//!    airborne-start -> grounded-finish mining, and `CancelledDigging` immediate target switch.

use anyhow::{bail, Context};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatViolationEvent, EventPriority, PlayerInteractEntityEvent, PlayerInteractEvent,
    ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{
    ClientStatusAction, EntityActionKind, PlayClientbound, UseEntityAction,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, ChatComponent, EntityId, ItemStack, Location, NpcSpec,
    ServerConfig,
};
use a05777mc_world::block;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Exact Vanilla Minecraft Physics Constants
// ---------------------------------------------------------------------------

const MC_GRAVITY: f64 = 0.08;
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
const MC_AIR_SLIP: f64 = 0.91;
const MC_STONE_SLIP: f64 = 0.6 * MC_AIR_SLIP;
const MC_PACKED_ICE_SLIP: f64 = 0.98 * MC_AIR_SLIP;
const MC_GROUND_FRICTION_NUM: f64 = 0.162_771_36;
const MC_BASE_MOVE_SPEED: f64 = 0.10;
const MC_SPRINT_MULT: f64 = 1.3;
const MC_AIR_FRICTION: f64 = 0.02;
const MC_AIR_SPRINT_FRICTION: f64 = 0.026;
const MC_INPUT_SCALE: f64 = 0.98;
const MC_SNEAK_SCALE: f64 = 0.3;
const MC_USE_ITEM_SCALE: f64 = 0.2;
const MC_JUMP_VY: f64 = 0.42;
const MC_SPRINT_JUMP_BOOST: f64 = 0.20;
const MC_LIQUID_SWIM_UP: f64 = 0.039_999_999_105_930_33;
const MC_WEB_HORIZ_MULT: f64 = 0.25;

const DIG_START: u8 = 0;
const DIG_CANCEL: u8 = 1;
const DIG_FINISH: u8 = 2;
const DIG_RELEASE_USE_ITEM: u8 = 5;

const ALL_VERSIONS: [ProtocolVersion; 5] = [
    ProtocolVersion::V1_8_9,
    ProtocolVersion::V1_12_2,
    ProtocolVersion::V1_20_4,
    ProtocolVersion::V1_21_4,
    ProtocolVersion::V26_4_1,
];

#[inline]
fn vanilla_zero_clamp(v: f64, ver: ProtocolVersion) -> f64 {
    let eps = if ver.protocol < 107 { 0.005 } else { 0.003 };
    if v.abs() < eps { 0.0 } else { v }
}

#[inline]
fn vanilla_ground_friction(slip: f64, speed_amp: u8, sprinting: bool) -> f64 {
    let move_speed = MC_BASE_MOVE_SPEED
        * (1.0 + 0.2 * f64::from(speed_amp))
        * if sprinting { MC_SPRINT_MULT } else { 1.0 };
    move_speed * (MC_GROUND_FRICTION_NUM / (slip * slip * slip))
}

#[inline]
fn vanilla_move_flying(
    vx: f64,
    vz: f64,
    mut strafe: f64,
    mut forward: f64,
    friction: f64,
    yaw_deg: f32,
) -> (f64, f64) {
    let dist_sq = strafe * strafe + forward * forward;
    if dist_sq < 1.0e-4 {
        return (vx, vz);
    }
    let dist = dist_sq.sqrt().max(1.0);
    let scale = friction / dist;
    strafe *= scale;
    forward *= scale;
    let yaw_rad = f64::from(yaw_deg).to_radians();
    let sin = yaw_rad.sin();
    let cos = yaw_rad.cos();
    (
        vx + strafe * cos - forward * sin,
        vz + forward * cos + strafe * sin,
    )
}

// ---------------------------------------------------------------------------
// Violation & Report Harness
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;

#[derive(Clone, Debug)]
struct ScenarioReport {
    scenario: String,
    version: String,
    violations: Vec<ViolationRecord>,
    unexpected_setbacks: usize,
    notes: String,
}

impl ScenarioReport {
    fn is_clean(&self) -> bool {
        self.violations.is_empty() && self.unexpected_setbacks == 0
    }
}

struct SuiteAuditor {
    suite_name: &'static str,
    reports: Vec<ScenarioReport>,
}

impl SuiteAuditor {
    fn new(suite_name: &'static str) -> Self {
        Self {
            suite_name,
            reports: Vec::new(),
        }
    }

    fn record(
        &mut self,
        scenario: impl Into<String>,
        ver: ProtocolVersion,
        v_log: &ViolationLog,
        uuids: &[Uuid],
        unexpected_setbacks: usize,
        notes: impl Into<String>,
    ) {
        let scenario = scenario.into();
        let notes = notes.into();
        let violations: Vec<ViolationRecord> = v_log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| uuids.contains(&r.uuid))
            .cloned()
            .collect();
        let ver_str = format!("{ver}");
        let report = ScenarioReport {
            scenario: scenario.clone(),
            version: ver_str.clone(),
            violations: violations.clone(),
            unexpected_setbacks,
            notes: notes.clone(),
        };
        if report.is_clean() {
            println!("[QA-1 {}] PASS (0 FP) | {scenario} [{ver_str}] {notes}", self.suite_name);
        } else {
            println!(
                "[QA-1 {}] FAIL (REAL FP FOUND) | {scenario} [{ver_str}] setbacks={unexpected_setbacks} {notes}",
                self.suite_name
            );
            for v in &violations {
                println!(
                    "    -> VIOLATION: check={} vl={:.2} uuid={} detail={}",
                    v.check_name, v.vl, v.uuid, v.detail
                );
            }
        }
        self.reports.push(report);
    }

    fn finalize_and_assert(&self) -> anyhow::Result<()> {
        let total = self.reports.len();
        let failed: Vec<&ScenarioReport> = self.reports.iter().filter(|r| !r.is_clean()).collect();
        println!(
            "\n=== [QA-1 {}] SUMMARY: {}/{} PASS (0 FP), {} REAL FP(s) ===",
            self.suite_name,
            total - failed.len(),
            total,
            failed.len()
        );
        if !failed.is_empty() {
            let mut summary = String::new();
            for r in &failed {
                summary.push_str(&format!(
                    "\n  - {} [{}] setbacks={} notes={} violations={:?}",
                    r.scenario, r.version, r.unexpected_setbacks, r.notes, r.violations
                ));
            }
            bail!(
                "[QA-1 {}] detected {} legitimate false-positive scenario(s):{summary}",
                self.suite_name,
                failed.len()
            );
        }
        Ok(())
    }
}

fn start_default_ac_server(pvp: bool) -> anyhow::Result<(RunningServer, ViolationLog)> {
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
                "qa-zero-fp-stress-e2e",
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

fn reset_player_ac_state(server: &RunningServer, log: &ViolationLog, uuid: Uuid) {
    server.anticheat().reset_violations(uuid);
    log.lock().unwrap().retain(|r| r.uuid != uuid);
}

async fn wait_until_since(since: Instant, min_elapsed: Duration) {
    let target = since + min_elapsed;
    let now = Instant::now();
    if target > now {
        tokio::time::sleep(target - now).await;
    }
}

/// Sleeps for `dur` while actively reading inbound server packets and replying in strict FIFO
/// order to `KeepAlive` and `TransactionPing` (just like a real Minecraft Netty client thread).
/// Returns `(received_packets, unexpected_setback_count)`.
async fn tick_wait_and_drain(
    client: &mut MockMcClient,
    dur: Duration,
) -> anyhow::Result<(Vec<PlayClientbound>, usize)> {
    let pkts = client.collect_for(dur, true).await?;
    let setbacks = pkts
        .iter()
        .filter(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. }))
        .count();
    Ok((pkts, setbacks))
}

/// Logs in a real-TCP client, confirms negative `TransactionPing` / `TransactionPong` activation,
/// and settles through the 5-tick join exemption cleanly at 52ms spacing.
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
        "[{name} {ver}] initial TransactionPing ID must be negative, got {initial_tx_id}"
    );

    let uuid = client.uuid().expect("logged-in player UUID");
    let mut eid = None;
    for _ in 0..60 {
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
        "[{name} {ver}] expected anticheat transactions to activate after TransactionPong({initial_tx_id})"
    );

    // Confirm spawn position and tick cleanly out of the 5-tick join exemption.
    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    for _ in 0..7 {
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        client.send_player_on_ground(true).await?;
    }
    let _ = client.collect_for(Duration::from_millis(52), true).await?;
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
    let _ = client.collect_for(Duration::from_millis(120), true).await?;
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    let _ = client.collect_for(Duration::from_millis(52), true).await?;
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
    let _ = client.collect_for(Duration::from_millis(120), true).await?;
    Ok(())
}

/// Sends a vanilla `PlayerBlockPlacement` with exact full-cube face-plane cursor bytes (`0..=16`).
async fn place_block_vanilla(
    client: &mut MockMcClient,
    ref_pos: BlockPos,
    face: i8,
    held_item: Option<ItemStack>,
) -> anyhow::Result<()> {
    let (cx, cy, cz) = match face {
        0 => (8, 0, 8),  // -Y Bottom
        1 => (8, 16, 8), // +Y Top
        2 => (8, 8, 0),  // -Z North
        3 => (8, 8, 16), // +Z South
        4 => (0, 8, 8),  // -X West
        5 => (16, 8, 8), // +X East
        _ => (0, 0, 0),
    };
    client
        .send_block_placement(ref_pos, face, held_item, cx, cy, cz)
        .await
}

/// Applies a potion effect via `ServerHandle` and drains until the client receives its
/// `EntityEffect` and auto-replies to the trailing `TransactionPing`.
async fn apply_potion_and_sync(
    client: &mut MockMcClient,
    handle: &Arc<dyn ServerHandle>,
    uuid: Uuid,
    effect_id: i8,
    amplifier: i8,
    duration_ticks: i32,
) -> anyhow::Result<()> {
    handle.add_potion_effect(uuid, effect_id, amplifier, duration_ticks);
    let _ = client
        .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
            PlayClientbound::EntityEffect {
                effect_id: eid, ..
            } if *eid == effect_id => Some(()),
            _ => None,
        })
        .await?;
    let _ = client.collect_for(Duration::from_millis(45), true).await?;
    Ok(())
}

// ============================================================================
// TEST 1: Latency Jitter & Realistic JVM GC Network Bursts
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa1_latency_jitter_and_gc_bursts_zero_fp() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let mut auditor = SuiteAuditor::new("TEST1-JITTER-GC");

    // Realistic jitter intervals averaging ~50.5ms.
    let jitter_ms: [u64; 12] = [35, 68, 42, 59, 48, 55, 39, 61, 44, 56, 47, 53];

    for (idx, ver) in ALL_VERSIONS.into_iter().enumerate() {
        let name = format!("QaJit{idx}");
        let (mut client, uuid, eid) =
            login_active_with_tx(addr, ver, &name, &server, &handle).await?;
        let lane_x = (idx as f64) * 6.0 + 0.5;

        // --- 1A: Realistic jittered walking + chained sprint-jumping (48 ticks) ---
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            &mut client,
            &handle,
            uuid,
            Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;

        let mut setbacks = 0usize;
        let mut z = 2.5_f64;
        let mut y = 4.0_f64;
        let mut vz = 0.0_f64;
        let mut on_ground = true;
        let mut tick_idx = 0usize;

        // 12 ticks normal walking with jitter
        for _ in 0..12 {
            vz = vanilla_zero_clamp(vz, ver);
            let fric = vanilla_ground_friction(MC_STONE_SLIP, 0, false);
            vz += MC_INPUT_SCALE * fric;
            z += vz;
            client
                .send_position_and_look(lane_x, y, z, 0.0, 0.0, true)
                .await?;
            let (_, sb) =
                tick_wait_and_drain(&mut client, Duration::from_millis(jitter_ms[tick_idx % jitter_ms.len()]))
                    .await?;
            setbacks += sb;
            vz *= MC_STONE_SLIP;
            tick_idx += 1;
        }

        // 3 chained sprint-jumps (~36 ticks) with jitter
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        for _ in 0..3 {
            debug_assert!(on_ground);
            vz = vanilla_zero_clamp(vz, ver);
            let mut vy = MC_JUMP_VY;
            let fric = vanilla_ground_friction(MC_STONE_SLIP, 0, true);
            vz += MC_SPRINT_JUMP_BOOST + MC_INPUT_SCALE * fric;
            y += vy;
            z += vz;
            on_ground = false;
            client
                .send_position_and_look(lane_x, y, z, 0.0, 0.0, false)
                .await?;
            let (_, sb) =
                tick_wait_and_drain(&mut client, Duration::from_millis(jitter_ms[tick_idx % jitter_ms.len()]))
                    .await?;
            setbacks += sb;
            vz *= MC_STONE_SLIP;
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            tick_idx += 1;

            for _ in 0..16 {
                vz = vanilla_zero_clamp(vz, ver);
                vy = vanilla_zero_clamp(vy, ver);
                vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                z += vz;
                let next_y = y + vy;
                if next_y <= 4.0 && vy < 0.0 {
                    y = 4.0;
                    on_ground = true;
                    client
                        .send_position_and_look(lane_x, y, z, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) = tick_wait_and_drain(
                        &mut client,
                        Duration::from_millis(jitter_ms[tick_idx % jitter_ms.len()]),
                    )
                    .await?;
                    setbacks += sb;
                    vz *= MC_AIR_SLIP;
                    tick_idx += 1;
                    break;
                }
                y = next_y;
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(
                    &mut client,
                    Duration::from_millis(jitter_ms[tick_idx % jitter_ms.len()]),
                )
                .await?;
                setbacks += sb;
                vz *= MC_AIR_SLIP;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                tick_idx += 1;
            }
        }
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(80)).await?;
        setbacks += sb;
        auditor.record(
            "1A: Jittered walk + 3x sprint-jump (35..68ms)",
            ver,
            &v_log,
            &[uuid],
            setbacks,
            format!("ticks={tick_idx} final_z={z:.2}"),
        );

        // --- 1B: 350ms JVM GC pause followed by 7 queued ticks at 5ms spacing ---
        reset_player_ac_state(&server, &v_log, uuid);
        teleport_ground_active(
            &mut client,
            &handle,
            uuid,
            Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
        )
        .await?;
        // Establish steady 50ms baseline (6 ticks) so timer balance is near normal (not teleport-banked).
        let mut z = 2.5_f64;
        let mut vz = 0.0_f64;
        let mut setbacks = 0usize;
        for _ in 0..6 {
            vz = vanilla_zero_clamp(vz, ver);
            vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
            z += vz;
            client
                .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                .await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(50)).await?;
            setbacks += sb;
            vz *= MC_STONE_SLIP;
        }

        // Simulate 350ms JVM GC freeze silence!
        let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(350)).await?;
        setbacks += sb;

        // 7 queued ticks arrive at 5ms spacing (sprint-jumping out of the GC pause!)
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        let mut y = 4.0_f64;
        let mut vy = 0.0_f64;
        let mut on_ground = true;
        for burst_i in 0..7 {
            vz = vanilla_zero_clamp(vz, ver);
            if on_ground {
                vy = MC_JUMP_VY;
                vz += MC_SPRINT_JUMP_BOOST + MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                y += vy;
                z += vz;
                on_ground = false;
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, false)
                    .await?;
                vz *= MC_STONE_SLIP;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            } else {
                vy = vanilla_zero_clamp(vy, ver);
                vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                z += vz;
                let next_y = y + vy;
                if next_y <= 4.0 && vy < 0.0 {
                    y = 4.0;
                    on_ground = true;
                    vy = 0.0;
                } else {
                    y = next_y;
                }
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, on_ground)
                    .await?;
                vz *= MC_AIR_SLIP;
                if !on_ground {
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                }
            }
            if burst_i < 6 {
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(5)).await?;
                setbacks += sb;
            }
        }
        // Finish the jump arc at normal 50ms spacing
        for _ in 0..12 {
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(50)).await?;
            setbacks += sb;
            vz = vanilla_zero_clamp(vz, ver);
            if on_ground {
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                vz *= MC_STONE_SLIP;
            } else {
                vy = vanilla_zero_clamp(vy, ver);
                vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                z += vz;
                let next_y = y + vy;
                if next_y <= 4.0 && vy < 0.0 {
                    y = 4.0;
                    on_ground = true;
                    vy = 0.0;
                } else {
                    y = next_y;
                }
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, on_ground)
                    .await?;
                vz *= MC_AIR_SLIP;
                if !on_ground {
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                }
            }
        }
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(80)).await?;
        setbacks += sb;
        auditor.record(
            "1B: 350ms JVM GC stutter + 7 queued ticks @5ms",
            ver,
            &v_log,
            &[uuid],
            setbacks,
            format!("final_z={z:.2}"),
        );

        // --- 1C: Back-to-back double 350ms GC stutters within 1.5s ---
        reset_player_ac_state(&server, &v_log, uuid);
        let mut setbacks = 0usize;
        for gc_round in 0..2 {
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(350)).await?;
            setbacks += sb;
            for q in 0..7 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                vz *= MC_STONE_SLIP;
                let wait = if q < 6 { 5 } else { 50 };
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(wait)).await?;
                setbacks += sb;
            }
            if gc_round == 0 {
                for _ in 0..8 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    z += vz;
                    client
                        .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                        .await?;
                    vz *= MC_STONE_SLIP;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(50)).await?;
                    setbacks += sb;
                }
            }
        }
        auditor.record(
            "1C: Double 350ms GC stutter + 2x7 queued ticks @5ms",
            ver,
            &v_log,
            &[uuid],
            setbacks,
            format!("final_z={z:.2}"),
        );

        client.disconnect().await?;
    }

    server.shutdown();
    auditor.finalize_and_assert()
}

// ============================================================================
// TEST 2: Real BedWars Combat, Knockback Chaos, Potions & Item Use
// ============================================================================

/// Helper: simulates a victim flying through air after receiving velocity `(vx, vy, vz)` while
/// optionally counter-strafing (`yaw = 180°`, pressing W + A/D).
#[allow(clippy::too_many_arguments)]
async fn simulate_kb_flight_and_land(
    client: &mut MockMcClient,
    ver: ProtocolVersion,
    start_x: f64,
    start_y: f64,
    start_z: f64,
    yaw: f32,
    mut vx: f64,
    mut vy: f64,
    mut vz: f64,
    mut was_on_ground: bool,
    speed_amp: u8,
    counter_strafe: bool,
) -> anyhow::Result<(f64, f64, f64, usize)> {
    let mut x = start_x;
    let mut y = start_y;
    let mut z = start_z;
    let mut setbacks = 0usize;

    for tick in 0..45 {
        vx = vanilla_zero_clamp(vx, ver);
        vy = vanilla_zero_clamp(vy, ver);
        vz = vanilla_zero_clamp(vz, ver);

        let pre_slip = if was_on_ground {
            MC_STONE_SLIP
        } else {
            MC_AIR_SLIP
        };
        let friction = if was_on_ground {
            vanilla_ground_friction(MC_STONE_SLIP, speed_amp, false)
        } else {
            MC_AIR_FRICTION
        };
        if counter_strafe {
            let strafe = if tick % 4 < 2 { 1.0 } else { -1.0 };
            (vx, vz) = vanilla_move_flying(
                vx,
                vz,
                strafe * MC_INPUT_SCALE,
                1.0 * MC_INPUT_SCALE,
                friction,
                yaw,
            );
        }

        x += vx;
        z += vz;
        let next_y = y + vy;
        let landed = next_y <= 4.0 && vy < 0.0;
        let on_ground = if landed {
            y = 4.0;
            true
        } else {
            y = next_y;
            false
        };

        client
            .send_position_and_look(x, y, z, yaw, 0.0, on_ground)
            .await?;
        let (pkts, sb) = tick_wait_and_drain(client, Duration::from_millis(52)).await?;
        setbacks += sb;
        if sb > 0 {
            // Obey server setback just like a real vanilla client (resets pos & velocity to 0)
            // so a real FP setback does not cascade into an auto-kick before remaining tests run.
            if let Some((sx, sy, sz)) = pkts.iter().rev().find_map(|p| match p {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. } => Some((*x, *y, *z)),
                _ => None,
            }) {
                x = sx;
                y = sy;
                z = sz;
                client
                    .send_position_and_look(x, y, z, yaw, 0.0, (y - 4.0).abs() < 0.05)
                    .await?;
                let _ = client.collect_for(Duration::from_millis(80), true).await?;
            }
            break;
        }

        vx *= pre_slip;
        vz *= pre_slip;
        if landed {
            // Send 3 clean grounded settle ticks after landing.
            for _ in 0..3 {
                vx = vanilla_zero_clamp(vx, ver);
                vz = vanilla_zero_clamp(vz, ver);
                x += vx;
                z += vz;
                client
                    .send_position_and_look(x, 4.0, z, yaw, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vx *= MC_STONE_SLIP;
                vz *= MC_STONE_SLIP;
            }
            break;
        } else {
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            was_on_ground = false;
        }
    }

    Ok((x, y, z, setbacks))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa2_bedwars_combat_kb_potions_and_item_use_zero_fp() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let mut auditor = SuiteAuditor::new("TEST2-COMBAT-KB-ITEMS");

    // Dedicated attacker for Knockback Stick II tests (fresh per victim version so it never hits KeepAlive timeout).
    let kb_stick = ItemStack::new(280, 1, 0).with_enchants(&[(19, 2)]);

    for (idx, ver) in ALL_VERSIONS.into_iter().enumerate() {
        let atk_name = format!("KbAtk{idx}");
        let (mut c_atk, u_atk, e_atk) =
            login_active_with_tx(addr, ProtocolVersion::V1_8_9, &atk_name, &server, &handle)
                .await?;
        handle.set_player_slot(u_atk, 36, Some(kb_stick.clone()));
        let _ = c_atk.collect_for(Duration::from_millis(40), true).await?;

        let name = format!("QaCmb{idx}");
        let (mut client, uuid, eid) =
            login_active_with_tx(addr, ver, &name, &server, &handle).await?;
        let lane_x = (idx as f64) * 10.0 + 0.5;

        // --- 2A: Knockback Stick II + Attacker Sprinting (> 1.5 b/t) + Counter-Strafe ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            reset_player_ac_state(&server, &v_log, u_atk);
            handle.set_health(uuid, 20.0, 20);
            teleport_ground_active(
                &mut c_atk,
                &handle,
                u_atk,
                Location::new(lane_x, 4.0, 10.5, 0.0, 0.0, true),
            )
            .await?;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 12.6, 180.0, 0.0, true),
            )
            .await?;

            // Attacker sprints and hits victim with Knockback II Stick!
            c_atk
                .send_entity_action(e_atk, EntityActionKind::StartSprinting, 0)
                .await?;
            c_atk.send_use_entity(eid, UseEntityAction::Attack).await?;
            c_atk.send_animation().await?;
            c_atk.send_player_on_ground(true).await?;

            // Victim waits for EntityVelocity + auto-replies to trailing TransactionPing.
            let ((kvx, kvy, kvz), _) = client
                .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                    PlayClientbound::EntityVelocity {
                        entity_id,
                        velocity_x,
                        velocity_y,
                        velocity_z,
                    } if *entity_id == eid => Some((
                        f64::from(*velocity_x) / 8000.0,
                        f64::from(*velocity_y) / 8000.0,
                        f64::from(*velocity_z) / 8000.0,
                    )),
                    _ => None,
                })
                .await
                .with_context(|| format!("[{ver}] waiting for Knockback Stick II EntityVelocity"))?;
            // Drain trailing TransactionPing so server confirms KB in `confirmed_kbs`!
            let _ = client.collect_for(Duration::from_millis(45), true).await?;
            assert!(
                kvx.hypot(kvz) > 1.5,
                "[{ver}] expected KB Stick II + sprint horizontal KB > 1.5 b/t, got ({kvx:.3}, {kvy:.3}, {kvz:.3})"
            );

            // Victim takes exact vanilla EntityVelocity and counter-strafes mid-air!
            let (_, _, final_z, setbacks) = simulate_kb_flight_and_land(
                &mut client,
                ver,
                lane_x,
                4.0,
                12.6,
                180.0,
                kvx,
                kvy,
                kvz,
                true,
                0,
                true,
            )
            .await?;
            c_atk
                .send_entity_action(e_atk, EntityActionKind::StopSprinting, 0)
                .await?;
            let _ = c_atk.collect_for(Duration::from_millis(30), true).await?;
            auditor.record(
                "2A: KB Stick II + sprint (>1.5 b/t) + counter-strafe",
                ver,
                &v_log,
                &[uuid, u_atk],
                setbacks,
                format!("kb=({kvx:.2},{kvy:.2},{kvz:.2}) final_z={final_z:.2}"),
            );
            c_atk.disconnect().await?;
        }

        // --- 2B-i: Same-Tick Double TNT / Fireball Jump with Speed II + Jump Boost V ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            handle.clear_potion_effects(uuid);
            let _ = client.collect_for(Duration::from_millis(60), true).await?;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;

            // Apply Speed II (id=1, amp=1) + Jump Boost V (id=8, amp=4) and confirm via tx.
            apply_potion_and_sync(&mut client, &handle, uuid, 1, 1, 200).await?;
            apply_potion_and_sync(&mut client, &handle, uuid, 8, 4, 200).await?;

            // Build sprint momentum for 3 ticks before Double TNT detonates.
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..3 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 2, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }

            // Fire TWO additive TNT / Fireball explosions on the SAME tick!
            let boom_loc = Location::new(lane_x, 4.0, z - 1.2, 0.0, 0.0, true);
            handle.spawn_explosion_detailed(
                "world",
                boom_loc,
                3.0,
                &[],
                &[(uuid, 0.0, 0.70, 0.85, 15)],
            );
            handle.spawn_explosion_detailed(
                "world",
                boom_loc,
                3.0,
                &[],
                &[(uuid, 0.0, 0.70, 0.85, 15)],
            );

            // Receive BOTH Explosion knockbacks + reply to BOTH trailing TransactionPings!
            // Note: on 26.4+ (`protocol >= 778`), vanilla moved Explosion playerKnockback out of
            // `ClientboundExplodePacket` into a trailing `ClientboundAddEntityMotionPacket` (decoded
            // by `multiversion_codec` as `PlayClientbound::EntityVelocity` for `eid`).
            let mut booms: Vec<(f64, f64, f64)> = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(3);
            while booms.len() < 2 && Instant::now() < deadline {
                let pkts = client.collect_for(Duration::from_millis(25), true).await?;
                for p in pkts {
                    if ver.protocol >= 778 {
                        if let PlayClientbound::EntityVelocity {
                            entity_id,
                            velocity_x,
                            velocity_y,
                            velocity_z,
                        } = p
                        {
                            if entity_id == eid {
                                booms.push((
                                    f64::from(velocity_x) / 8000.0,
                                    f64::from(velocity_y) / 8000.0,
                                    f64::from(velocity_z) / 8000.0,
                                ));
                            }
                        }
                    } else if let PlayClientbound::Explosion {
                        player_vx,
                        player_vy,
                        player_vz,
                        ..
                    } = p
                    {
                        booms.push((f64::from(player_vx), f64::from(player_vy), f64::from(player_vz)));
                    }
                }
            }
            let _ = client.collect_for(Duration::from_millis(45), true).await?;
            assert_eq!(booms.len(), 2, "[{ver}] expected 2 Explosion knockback payloads");

            // Vanilla client: adds BOTH additive explosion velocities to carried velocity, plus
            // jumps with Jump Boost V (`vy = 0.42 + 0.1 * 5 = 0.92`) + sprint-jump boost!
            // Note: in vanilla MC, Explosion adds directly to `motionX/Y/Z` on packet receipt BEFORE
            // the client tick runs `jump()` (or if jump already fired, adds on top of jump `vy`).
            // Specifically: if client receives both Explosions while grounded and jumps on that tick:
            //   - Option 1 (no jump): `vx = 0, vy = -0.0784 + 0.70 + 0.70, vz = carried_vz + 0.85 + 0.85`
            //   - Option 2 (jump + explosions): `vy = 0.92 + 0.70 + 0.70` (jump set vy=0.92, explosions added)
            // Let's execute the exact vanilla "received both explosions while grounded, then ticked
            // WITHOUT overwriting vy via jump" (pure double TNT launch) FIRST, then staggered jump!
            let carried_vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
            let launch_vx = booms[0].0 + booms[1].0;
            let launch_vy = carried_vy + booms[0].1 + booms[1].1;
            let launch_vz = vanilla_zero_clamp(vz, ver) + booms[0].2 + booms[1].2;

            let (_, _, final_z, sb2) = simulate_kb_flight_and_land(
                &mut client,
                ver,
                lane_x,
                4.0,
                z,
                0.0,
                launch_vx,
                launch_vy,
                launch_vz,
                true,
                2,
                false,
            )
            .await?;
            setbacks += sb2;
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            handle.clear_potion_effects(uuid);
            let _ = client.collect_for(Duration::from_millis(50), true).await?;
            auditor.record(
                "2B-i: Same-tick Double TNT/Fireball + Speed II + Jump V (tx-active)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("launch=({launch_vx:.2},{launch_vy:.2},{launch_vz:.2}) final_z={final_z:.2}"),
            );
        }

        // --- 2B-ii: Jump Boost V Takeoff + Staggered Double Fireball Jump (2 ticks apart) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            apply_potion_and_sync(&mut client, &handle, uuid, 1, 1, 200).await?;
            apply_potion_and_sync(&mut client, &handle, uuid, 8, 4, 200).await?;

            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut y = 4.0_f64;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;

            // Tick 0: Jump Boost V sprint-jump takeoff (`vy = 0.42 + 0.50 = 0.92`)
            let mut vy = MC_JUMP_VY + 0.1 * 5.0;
            vz += MC_SPRINT_JUMP_BOOST + MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 2, true);
            y += vy;
            z += vz;
            client
                .send_position_and_look(lane_x, y, z, 0.0, 0.0, false)
                .await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            vz *= MC_STONE_SLIP;
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;

            // Fireball #1 while airborne
            handle.spawn_explosion_detailed(
                "world",
                Location::new(lane_x, y - 1.0, z - 1.0, 0.0, 0.0, false),
                2.5,
                &[],
                &[(uuid, 0.0, 0.65, 0.95, 15)],
            );
            let ((b1x, b1y, b1z), _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| {
                    if ver.protocol >= 778 {
                        match pkt {
                            PlayClientbound::EntityVelocity {
                                entity_id,
                                velocity_x,
                                velocity_y,
                                velocity_z,
                            } if *entity_id == eid => Some((
                                f64::from(*velocity_x) / 8000.0,
                                f64::from(*velocity_y) / 8000.0,
                                f64::from(*velocity_z) / 8000.0,
                            )),
                            _ => None,
                        }
                    } else {
                        match pkt {
                            PlayClientbound::Explosion {
                                player_vx,
                                player_vy,
                                player_vz,
                                ..
                            } => Some((
                                f64::from(*player_vx),
                                f64::from(*player_vy),
                                f64::from(*player_vz),
                            )),
                            _ => None,
                        }
                    }
                })
                .await?;
            let _ = client.collect_for(Duration::from_millis(35), true).await?;

            let mut vx = b1x;
            vy += b1y;
            vz += b1z;
            // 2 ticks in air with fireball #1 velocity
            for _ in 0..2 {
                vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                y += vy;
                z += vz;
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vx *= MC_AIR_SLIP;
                vz *= MC_AIR_SLIP;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }

            // Fireball #2 while still soaring!
            handle.spawn_explosion_detailed(
                "world",
                Location::new(lane_x, y - 1.0, z - 1.0, 0.0, 0.0, false),
                2.5,
                &[],
                &[(uuid, 0.0, 0.60, 0.85, 15)],
            );
            let ((b2x, b2y, b2z), _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| {
                    if ver.protocol >= 778 {
                        match pkt {
                            PlayClientbound::EntityVelocity {
                                entity_id,
                                velocity_x,
                                velocity_y,
                                velocity_z,
                            } if *entity_id == eid => Some((
                                f64::from(*velocity_x) / 8000.0,
                                f64::from(*velocity_y) / 8000.0,
                                f64::from(*velocity_z) / 8000.0,
                            )),
                            _ => None,
                        }
                    } else {
                        match pkt {
                            PlayClientbound::Explosion {
                                player_vx,
                                player_vy,
                                player_vz,
                                ..
                            } => Some((
                                f64::from(*player_vx),
                                f64::from(*player_vy),
                                f64::from(*player_vz),
                            )),
                            _ => None,
                        }
                    }
                })
                .await?;
            let _ = client.collect_for(Duration::from_millis(35), true).await?;
            vx += b2x;
            vy += b2y;
            vz += b2z;

            let (_, _, final_z, sb2) = simulate_kb_flight_and_land(
                &mut client,
                ver,
                lane_x,
                y,
                z,
                0.0,
                vx,
                vy,
                vz,
                false,
                2,
                false,
            )
            .await?;
            setbacks += sb2;
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            handle.clear_potion_effects(uuid);
            let _ = client.collect_for(Duration::from_millis(50), true).await?;
            auditor.record(
                "2B-ii: Jump Boost V + Staggered Double Fireball Jump",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={final_z:.2}"),
            );
        }

        // --- 2C-i: Speed II Expiring Mid-Sprint-Jump ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            // Give Speed II for 14 ticks (~700ms) so it expires right in the middle of chained sprint-jumping!
            apply_potion_and_sync(&mut client, &handle, uuid, 1, 1, 14).await?;

            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut y = 4.0_f64;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut client_speed_amp: u8 = 2;
            let mut setbacks = 0usize;

            for jump_n in 0..3 {
                // Takeoff tick
                vz = vanilla_zero_clamp(vz, ver);
                let mut vy = MC_JUMP_VY;
                vz += MC_SPRINT_JUMP_BOOST
                    + MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, client_speed_amp, true);
                y += vy;
                z += vz;
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, false)
                    .await?;
                let (pkts, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if pkts
                    .iter()
                    .any(|p| matches!(p, PlayClientbound::RemoveEntityEffect { effect_id: 1, .. }))
                {
                    client_speed_amp = 0;
                }
                vz *= MC_STONE_SLIP;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;

                // Explicitly remove Speed II mid-air during jump 0 if not expired yet
                if jump_n == 0 {
                    handle.remove_potion_effect(uuid, 1);
                }

                for _ in 0..16 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vy = vanilla_zero_clamp(vy, ver);
                    vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                    z += vz;
                    let next_y = y + vy;
                    let on_ground = if next_y <= 4.0 && vy < 0.0 {
                        y = 4.0;
                        true
                    } else {
                        y = next_y;
                        false
                    };
                    client
                        .send_position_and_look(lane_x, y, z, 0.0, 0.0, on_ground)
                        .await?;
                    let (pkts, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    if pkts.iter().any(|p| {
                        matches!(p, PlayClientbound::RemoveEntityEffect { effect_id: 1, .. })
                    }) {
                        client_speed_amp = 0;
                    }
                    vz *= MC_AIR_SLIP;
                    if on_ground {
                        break;
                    }
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                }
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "2C-i: Speed II expiring mid-sprint-jump",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_speed_amp={client_speed_amp} final_z={z:.2}"),
            );
        }

        // --- 2C-ii: Jump Boost V Expiring Mid-Air ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            apply_potion_and_sync(&mut client, &handle, uuid, 8, 4, 8).await?;

            let mut y = 4.0_f64;
            let mut vy = MC_JUMP_VY + 0.1 * 5.0; // Jump Boost V = 0.92
            let mut setbacks = 0usize;
            y += vy;
            client
                .send_position_and_look(lane_x, y, 2.5, 0.0, 0.0, false)
                .await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;

            // Remove Jump Boost V while player is STILL ascending mid-air!
            handle.remove_potion_effect(uuid, 8);
            for _ in 0..32 {
                vy = vanilla_zero_clamp(vy, ver);
                let next_y = y + vy;
                let landed = next_y <= 4.0 && vy < 0.0;
                y = if landed { 4.0 } else { next_y };
                client
                    .send_position_and_look(lane_x, y, 2.5, 0.0, 0.0, landed)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if landed {
                    break;
                }
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }
            auditor.record(
                "2C-ii: Jump Boost V expiring mid-air",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                "landed cleanly after 0.92 takeoff",
            );
        }

        // --- 2D-i / 2D-ii: Sword Blocking (1.8.9) / Shield Blocking (1.20.4+) -> Release -> Immediate Sprint ---
        if ver == ProtocolVersion::V1_8_9 || ver.protocol >= 765 {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            let block_item = if ver == ProtocolVersion::V1_8_9 {
                ItemStack::new(276, 1, 0) // Diamond Sword (1.8.9 block)
            } else {
                ItemStack::new(442, 1, 0) // Shield (1.9+ block)
            };
            let label = if ver == ProtocolVersion::V1_8_9 {
                "2D-i: 1.8.9 Sword block -> release -> immediate sprint"
            } else {
                "2D-ii: 1.20.4+ Shield block -> release -> immediate sprint"
            };
            handle.set_player_slot(uuid, 36, Some(block_item.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            // Start blocking and walk at exact vanilla 0.2x slow speed for 8 ticks.
            client.send_use_item(Some(block_item)).await?;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..8 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * MC_USE_ITEM_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            // Release block (`RELEASE_USE_ITEM` status=5) and IMMEDIATELY sprint for 10 ticks!
            client
                .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
                .await?;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for _ in 0..10 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(label, ver, &v_log, &[uuid], setbacks, format!("final_z={z:.2}"));
        }

        // --- 2D-iii: Golden Apple Full Consumption -> EntityStatus(9) -> Immediate Sprint ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            let gapple = ItemStack::new(322, 4, 0);
            handle.set_player_slot(uuid, 36, Some(gapple.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            client.send_use_item(Some(gapple)).await?;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            let mut saw_status_9 = false;
            // Eat while walking slowly (`0.2x`) until server sends `EntityStatus(9)` (~32 ticks).
            for _ in 0..45 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * MC_USE_ITEM_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (pkts, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
                if pkts
                    .iter()
                    .any(|p| matches!(p, PlayClientbound::EntityStatus { status: 9, .. }))
                {
                    saw_status_9 = true;
                    break;
                }
            }
            assert!(
                saw_status_9,
                "[{ver}] Golden Apple consumption never received EntityStatus(9)"
            );

            // IMMEDIATELY start sprinting after EntityStatus(9) — tests whether `using_item` gets stuck!
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for _ in 0..14 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "2D-iii: GApple full eat -> EntityStatus(9) -> immediate sprint",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("saw_status_9={saw_status_9} final_z={z:.2}"),
            );
        }

        // --- 2D-iv: Golden Apple Mid-Eat Hotbar Slot Cancel -> Immediate Sprint ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            let gapple = ItemStack::new(322, 4, 0);
            handle.set_player_slot(uuid, 36, Some(gapple.clone()));
            handle.set_player_slot(uuid, 37, Some(ItemStack::new(276, 1, 0)));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            client.send_use_item(Some(gapple)).await?;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..10 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * MC_USE_ITEM_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            // Cancel eating purely by switching hotbar slot 0 -> 1 (NO ReleaseUseItem packet!).
            client.send_held_item_change(1).await?;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for _ in 0..12 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            client.send_held_item_change(0).await?;
            let _ = client.collect_for(Duration::from_millis(40), true).await?;
            auditor.record(
                "2D-iv: GApple mid-eat hotbar slot cancel -> immediate sprint",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 2D-v: 1.20.4+ Shield Block -> Hotbar Slot Cancel -> Immediate Sprint ---
        if ver.protocol >= 765 {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            let shield = ItemStack::new(442, 1, 0);
            handle.set_player_slot(uuid, 36, Some(shield.clone()));
            handle.set_player_slot(uuid, 37, Some(ItemStack::new(276, 1, 0)));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            client.send_use_item(Some(shield)).await?;
            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..8 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE
                    * MC_USE_ITEM_SCALE
                    * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            // Cancel shield block by switching hotbar slot 0 -> 1 and IMMEDIATELY sprinting!
            client.send_held_item_change(1).await?;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for _ in 0..10 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            client.send_held_item_change(0).await?;
            let _ = client.collect_for(Duration::from_millis(40), true).await?;
            auditor.record(
                "2D-v: 1.20.4+ Shield block -> hotbar slot cancel -> immediate sprint",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 2D-vi: Knockback / Fireball Hit WHILE Eating Golden Apple -> Land -> Finish Eat -> Sprint ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            let gapple = ItemStack::new(322, 4, 0);
            handle.set_player_slot(uuid, 36, Some(gapple.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            // Start eating Golden Apple and walk slowly for 6 ticks (`using_item_active == true`).
            client.send_use_item(Some(gapple)).await?;
            let mut z = 2.5_f64;
            let mut y = 4.0_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..6 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE
                    * MC_USE_ITEM_SCALE
                    * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }

            // Enemy hits eating player with a fireball explosion while player keeps eating!
            handle.spawn_explosion_detailed(
                "world",
                Location::new(lane_x, 4.0, z - 1.0, 0.0, 0.0, true),
                2.5,
                &[],
                &[(uuid, 0.0, 0.55, 0.85, 15)],
            );
            let ((bvx, bvy, bvz), _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| {
                    if ver.protocol >= 778 {
                        match pkt {
                            PlayClientbound::EntityVelocity {
                                entity_id,
                                velocity_x,
                                velocity_y,
                                velocity_z,
                            } if *entity_id == eid => Some((
                                f64::from(*velocity_x) / 8000.0,
                                f64::from(*velocity_y) / 8000.0,
                                f64::from(*velocity_z) / 8000.0,
                            )),
                            _ => None,
                        }
                    } else {
                        match pkt {
                            PlayClientbound::Explosion {
                                player_vx,
                                player_vy,
                                player_vz,
                                ..
                            } => Some((
                                f64::from(*player_vx),
                                f64::from(*player_vy),
                                f64::from(*player_vz),
                            )),
                            _ => None,
                        }
                    }
                })
                .await?;
            let _ = client.collect_for(Duration::from_millis(35), true).await?;

            // Fly through the air while STILL holding right-click on the Golden Apple (0.2x air input)!
            let mut vx = bvx;
            let mut vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG + bvy;
            vz = vanilla_zero_clamp(vz, ver) + bvz;
            let mut was_on_ground = true;
            let mut saw_status_9 = false;
            for _ in 0..42 {
                vx = vanilla_zero_clamp(vx, ver);
                vy = vanilla_zero_clamp(vy, ver);
                vz = vanilla_zero_clamp(vz, ver);
                let pre_slip = if was_on_ground { MC_STONE_SLIP } else { MC_AIR_SLIP };
                let fric = if was_on_ground {
                    vanilla_ground_friction(MC_STONE_SLIP, 0, false)
                } else {
                    MC_AIR_FRICTION
                };
                if !saw_status_9 {
                    vz += MC_INPUT_SCALE * MC_USE_ITEM_SCALE * fric;
                }
                let next_y = if was_on_ground && vy <= 0.0 {
                    4.0
                } else {
                    y + vy
                };
                let landed = next_y <= 4.0 && vy <= 0.0;
                y = if landed { 4.0 } else { next_y };
                z += vz;
                client
                    .send_position_and_look(lane_x, y, z, 0.0, 0.0, landed)
                    .await?;
                let (pkts, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if pkts
                    .iter()
                    .any(|p| matches!(p, PlayClientbound::EntityStatus { status: 9, .. }))
                {
                    saw_status_9 = true;
                }
                vx *= pre_slip;
                vz *= pre_slip;
                if landed {
                    vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
                    was_on_ground = true;
                    if saw_status_9 {
                        break;
                    }
                } else {
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                    was_on_ground = false;
                }
            }
            assert!(
                saw_status_9,
                "[{ver}] 2D-vi expected EntityStatus(9) after eating GApple through fireball KB"
            );
            // Immediately sprint after finishing GApple!
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for _ in 0..10 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "2D-vi: Fireball KB WHILE eating GApple -> land -> EntityStatus(9) -> immediate sprint",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("saw_status_9={saw_status_9} final_z={z:.2}"),
            );
        }

        // --- 2E: Right-clicking non-consumables (Wool, Pickaxe, Full-Hunger Steak, Empty Bow, Splash Potion, 1.9+ Sword) while sprinting ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            handle.set_health(uuid, 20.0, 20);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            // Clear hotbar & main inventory slots 37..44 so player truly has 0 arrows for Empty Bow.
            for slot_idx in 37..45 {
                handle.set_player_slot(uuid, slot_idx, None);
            }
            let mut items: Vec<(&str, ItemStack)> = vec![
                ("Wool", ItemStack::new(35, 64, 0)),
                ("DiamondPickaxe", ItemStack::new(278, 1, 0)),
                ("Steak(food=20)", ItemStack::new(364, 16, 0)),
                ("Bow(0-arrows)", ItemStack::new(261, 1, 0)),
                ("SplashPotion", ItemStack::new(373, 1, 16385)),
            ];
            if ver.protocol >= 107 {
                // 1.9+ (1.12.2, 1.20.4, 1.21.4, 26.4.1): Sword has NO blocking!
                items.push(("Sword(1.9+no-block)", ItemStack::new(276, 1, 0)));
            }

            let mut z = 2.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for (_item_label, item) in items {
                handle.set_player_slot(uuid, 36, Some(item.clone()));
                let _ = client.collect_for(Duration::from_millis(30), true).await?;
                // Right-click air while sprinting, then sprint 10 ticks continuously!
                client.send_use_item(Some(item)).await?;
                for _ in 0..10 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                    z += vz;
                    client
                        .send_position_and_look(lane_x, 4.0, z, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_STONE_SLIP;
                }
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "2E: Right-click non-consumables (Wool/Pick/Steak@20/EmptyBow/Splash/1.9+Sword) while sprinting",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        client.disconnect().await?;
    }

    server.shutdown();
    auditor.finalize_and_assert()
}

// ============================================================================
// TEST 3: Real BedWars Bridging, Towering, Water MLG & Ender Pearl Clutches
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa3_bedwars_bridging_towering_water_mlg_enderpearl_zero_fp() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let mut auditor = SuiteAuditor::new("TEST3-BRIDGE-TOWER-MLG-PEARL");

    // Register a BedWars-style Water Bucket (item 326) listener so Water MLG places real water!
    {
        let h_water = Arc::clone(&handle);
        server
            .plugin_events()
            .register::<PlayerInteractEvent, _>(
                "qa-water-mlg",
                EventPriority::Normal,
                move |ev| {
                    if !ev.is_right_click {
                        return;
                    }
                    if let (Some(item), Some(clicked), Some(face)) =
                        (ev.item.as_ref(), ev.clicked_block, ev.face)
                    {
                        if item.item_id == 326 {
                            let target = clicked.offset(face);
                            let _ = h_water.set_block(target, BlockState::new(block::WATER, 0));
                            ev.cancelled = true;
                        }
                    }
                },
            );
    }

    // Exact vanilla `Entity::moveEntity` / `Entity::maybeBackOffFromEdge` sneak edge-clamp along `+Z`
    // against a 1-block bridge whose south edge is `block_max_z` (leaves `motionZ` un-zeroed, 1:1 vanilla).
    let vanilla_sneak_clamp_pos_z = |z: f64, mut dz: f64, block_max_z: f64| -> f64 {
        const STEP: f64 = 0.05;
        while dz != 0.0 && (z - 0.3 + dz) >= block_max_z {
            if (-STEP..STEP).contains(&dz) {
                dz = 0.0;
            } else if dz > 0.0 {
                dz -= STEP;
            } else {
                dz += STEP;
            }
        }
        dz
    };

    // Build elevated void-like bridge platforms (y = 11, standing y = 12.0), towering bases,
    // MLG landing zones, and Ender Pearl clutch walls BEFORE logins so recent_world_places expires.
    for (idx, _ver) in ALL_VERSIONS.iter().enumerate() {
        let bx = (idx as i32) * 12;
        // 3A: Ninja bridge start platform at (bx, 11, 10)
        handle.set_block(BlockPos::new(bx, 11, 10), BlockState::new(block::WOOL, 0))?;
        // 3A-fwd-ledge: Forward sneak-edge peek & bridge start platform at (bx + 8, 11, 10)
        handle.set_block(BlockPos::new(bx + 8, 11, 10), BlockState::new(block::WOOL, 0))?;
        // 3D: Ender Pearl clutch wall at x = bx + 6, y = 4..=12, z = 40..=44
        for y in 4..=12 {
            for z in 40..=44 {
                handle.set_block(BlockPos::new(bx + 6, y, z), BlockState::new(block::STONE, 0))?;
            }
        }
        // 3C: MLG shoreline stone block next to landing water at (bx + 4, 4, 31)
        handle.set_block(BlockPos::new(bx + 4, 4, 31), BlockState::new(block::STONE, 0))?;
    }
    let blocks_placed_at = Instant::now();
    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    for (idx_usize, ver) in ALL_VERSIONS.into_iter().enumerate() {
        let idx = idx_usize as i32;
        let name = format!("QaBrg{idx}");
        let (mut client, uuid, eid) =
            login_active_with_tx(addr, ver, &name, &server, &handle).await?;
        let bx = idx * 12;

        // --- 3A: Fast Ninja / Eagle Speed-Bridging (alternating sneak/unsneak, pitch=78°, wool, ALL 5 protocols) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let wool = ItemStack::new(35, 64, 14);
            handle.set_player_slot(uuid, 36, Some(wool.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            // Start on (bx, 11, 10) top y=12.0 facing yaw=135°, pitch=78° (classic diagonal Ninja bridge)
            let start_x = f64::from(bx) + 0.50;
            let start_z = 10.65_f64;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(start_x, 12.0, start_z, 135.0, 78.0, true),
            )
            .await?;

            let mut x = start_x;
            let mut z = start_z;
            let mut vx = 0.0_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            let mut placed_count = 0usize;

            // Bridge 6 blocks along +Z: (bx, 11, 11..=16)
            for step in 0..6_i32 {
                let cur_block_z = 10 + step;
                let block_max_z = f64::from(cur_block_z + 1);

                // Unsneaked fast walk toward +Z edge (yaw=135°, pressing S (-1) + A (+1) moves purely +Z)
                while z < block_max_z + 0.08 {
                    vx = vanilla_zero_clamp(vx, ver);
                    vz = vanilla_zero_clamp(vz, ver);
                    let fric = vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    (vx, vz) = vanilla_move_flying(
                        vx,
                        vz,
                        MC_INPUT_SCALE,
                        -MC_INPUT_SCALE,
                        fric,
                        135.0,
                    );
                    x += vx;
                    z += vz;
                    client
                        .send_position_and_look(x, 12.0, z, 135.0, 78.0, true)
                        .await?;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vx *= MC_STONE_SLIP;
                    vz *= MC_STONE_SLIP;
                }

                // Sneak right onto the real vanilla ledge with exact 0.05 back-off!
                client
                    .send_entity_action(eid, EntityActionKind::StartSneaking, 0)
                    .await?;
                for sneak_i in 0..3 {
                    vx = vanilla_zero_clamp(vx, ver);
                    vz = vanilla_zero_clamp(vz, ver);
                    let fric = vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    (vx, vz) = vanilla_move_flying(
                        vx,
                        vz,
                        MC_INPUT_SCALE * MC_SNEAK_SCALE,
                        -MC_INPUT_SCALE * MC_SNEAK_SCALE,
                        fric,
                        135.0,
                    );
                    let clamped_dz = vanilla_sneak_clamp_pos_z(z, vz, block_max_z);
                    x += vx;
                    z += clamped_dz;
                    client
                        .send_position_and_look(x, 12.0, z, 135.0, 78.0, true)
                        .await?;
                    vx *= MC_STONE_SLIP;
                    vz *= MC_STONE_SLIP;
                    if sneak_i < 2 {
                        let (_, sb) =
                            tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                        setbacks += sb;
                    }
                }

                // Same tick right-click place against South (+Z, face=3) face of (bx, 11, cur_block_z)!
                place_block_vanilla(
                    &mut client,
                    BlockPos::new(bx, 11, cur_block_z),
                    3,
                    Some(wool.clone()),
                )
                .await?;
                client.send_animation().await?;

                // On 1.17+ (1.20.4, 1.21.4, 26.4.1), emit real same-tick 1.17+ duplicate PosRot (~3ms after tick)!
                if ver.protocol >= 755 {
                    tokio::time::sleep(Duration::from_millis(3)).await;
                    client
                        .send_position_and_look(x, 12.0, z, 135.0, 78.0, true)
                        .await?;
                }

                // Wait remainder of tick, then unsneak (Eagle/Ninja bridge rhythm!)
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(49)).await?;
                setbacks += sb;
                client
                    .send_entity_action(eid, EntityActionKind::StopSneaking, 0)
                    .await?;

                if server
                    .world()
                    .get_block(BlockPos::new(bx, 11, cur_block_z + 1))
                    .block_id()
                    == block::WOOL
                {
                    placed_count += 1;
                }
            }

            auditor.record(
                "3A: Fast Ninja/Eagle speed-bridging (pitch=78° + 1.17+ dup PosRot)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("placed={placed_count}/6 final_z={z:.2}"),
            );
        }

        // --- 3A-fwd-ledge: Forward sneak-edge peek & bridge holding W (yaw=0°, forward=+1) ---
        // Probes vanilla sneak edge-clamp momentum retention (`Entity::move` preserves `motionZ`
        // while clamping displacement to `0.0`) when holding forward `W` (`forward_raw = +1.0`).
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let wool = ItemStack::new(35, 64, 11);
            handle.set_player_slot(uuid, 36, Some(wool.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            let fx = bx + 8;
            let start_x = f64::from(fx) + 0.50;
            let start_z = 10.65_f64;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(start_x, 12.0, start_z, 0.0, 78.0, true),
            )
            .await?;

            let mut z = start_z;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            let mut placed_count = 0usize;

            for step in 0..6_i32 {
                let cur_block_z = 10 + step;
                let block_max_z = f64::from(cur_block_z + 1);

                // Walk forward holding W (`forward = +1.0, yaw = 0°`) toward edge
                while z < block_max_z + 0.08 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    z += vz;
                    client
                        .send_position_and_look(start_x, 12.0, z, 0.0, 78.0, true)
                        .await?;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_STONE_SLIP;
                }

                // Hold Shift + W at the true vanilla block edge for 4 ticks (last 2+ ticks clamp dz=0.0
                // while real vanilla `motionZ` stays ~0.064 -> carried 0.035!)
                client
                    .send_entity_action(eid, EntityActionKind::StartSneaking, 0)
                    .await?;
                for sneak_i in 0..4 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE
                        * MC_SNEAK_SCALE
                        * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    let clamped_dz = vanilla_sneak_clamp_pos_z(z, vz, block_max_z);
                    z += clamped_dz;
                    client
                        .send_position_and_look(start_x, 12.0, z, 0.0, 78.0, true)
                        .await?;
                    vz *= MC_STONE_SLIP;
                    if sneak_i < 3 {
                        let (_, sb) =
                            tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                        setbacks += sb;
                    }
                }

                // Place wool at (fx, 11, cur_block_z + 1)
                place_block_vanilla(
                    &mut client,
                    BlockPos::new(fx, 11, cur_block_z),
                    3,
                    Some(wool.clone()),
                )
                .await?;
                client.send_animation().await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                client
                    .send_entity_action(eid, EntityActionKind::StopSneaking, 0)
                    .await?;

                if server
                    .world()
                    .get_block(BlockPos::new(fx, 11, cur_block_z + 1))
                    .block_id()
                    == block::WOOL
                {
                    placed_count += 1;
                }
            }

            auditor.record(
                "3A-fwd-ledge: Forward sneak-edge peek & bridge holding W (yaw=0°, true vanilla clamp)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("placed={placed_count}/6 final_z={z:.2}"),
            );
        }

        // --- 3A-extra: 1.20.4 Grounded PosRot-BEFORE-UseItem (real vanilla 1.17-1.20.6 packet order!) ---
        if ver == ProtocolVersion::V1_20_4 {
            reset_player_ac_state(&server, &v_log, uuid);
            handle.set_player_slot(uuid, 36, Some(ItemStack::new(35, 64, 0)));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(f64::from(bx) + 0.5, 4.0, 2.5, 0.0, 0.0, true),
            )
            .await?;
            // 1.17-1.20.6 vanilla `MultiPlayerGameMode::useItem` sends a stationary duplicate `PosRot`
            // IMMEDIATELY BEFORE `ServerboundUseItemPacket` while grounded! Use an exact 50.0ms
            // vanilla client tick clock (`tokio::time::interval`) and right-click at 5 CPS
            // (every 200ms = 4 ticks) for 64 ticks (3.2s = 16 grounded right-clicks, e.g. throwing
            // snowballs/eggs/fireballs or right-clicking items while grounded on 1.20.4).
            let mut setbacks = 0usize;
            let mut tick_clock = tokio::time::interval(Duration::from_millis(50));
            tick_clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick_clock.tick().await; // consume immediate t=0 tick
            for tick in 0..64 {
                client
                    .send_position_and_look(f64::from(bx) + 0.5, 4.0, 2.5, 0.0, 0.0, true)
                    .await?;
                if tick % 4 == 0 {
                    // Same-tick grounded PosRot immediately BEFORE UseItem!
                    tokio::time::sleep(Duration::from_millis(3)).await;
                    client
                        .send_position_and_look(f64::from(bx) + 0.5, 4.0, 2.5, 0.0, 0.0, true)
                        .await?;
                    client.send_use_item(Some(ItemStack::new(35, 64, 0))).await?;
                }
                let (_, sb) =
                    tick_wait_and_drain(&mut client, Duration::from_millis(10)).await?;
                setbacks += sb;
                tick_clock.tick().await;
            }
            auditor.record(
                "3A-extra: 1.20.4 Grounded dup PosRot BEFORE UseItem @5 CPS (16 clicks, exact 50ms clock)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                "64 exact 50ms ticks with 16 grounded PosRot+UseItem pairs (5 CPS)",
            );
        }

        // --- 3B: Fast 6-Block Pillar Towering (jump + place wool directly underneath) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let wool = ItemStack::new(35, 64, 4);
            handle.set_player_slot(uuid, 36, Some(wool.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            let tx = bx + 2;
            let tz = 20;
            let px = f64::from(tx) + 0.5;
            let pz = f64::from(tz) + 0.5;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(px, 4.0, pz, 0.0, 88.0, true),
            )
            .await?;

            let mut base_y = 4.0_f64;
            let mut setbacks = 0usize;
            let mut placed_tower = 0usize;

            for level in 0..6_i32 {
                let mut y = base_y;
                let mut vy = MC_JUMP_VY;
                let mut placed_this_jump = false;
                let target_top = base_y + 1.0;

                for _ in 0..16 {
                    let next_y = y + vy;
                    if placed_this_jump && next_y <= target_top && vy < 0.0 {
                        y = target_top;
                        client
                            .send_position_and_look(px, y, pz, 0.0, 88.0, true)
                            .await?;
                        let (_, sb) =
                            tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                        setbacks += sb;
                        base_y = target_top;
                        break;
                    }
                    y = next_y;
                    client
                        .send_position_and_look(px, y, pz, 0.0, 88.0, false)
                        .await?;

                    // Once feet rise clear above target_top (`y >= base_y + 1.0`), place wool underneath!
                    if !placed_this_jump && y >= target_top {
                        let ref_pos = BlockPos::new(tx, 3 + level, tz);
                        place_block_vanilla(&mut client, ref_pos, 1, Some(wool.clone())).await?;
                        client.send_animation().await?;
                        placed_this_jump = true;
                    }
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                }
                if server
                    .world()
                    .get_block(BlockPos::new(tx, 4 + level, tz))
                    .block_id()
                    == block::WOOL
                {
                    placed_tower += 1;
                }
            }
            auditor.record(
                "3B: Fast 6-block pillar towering (jump + place wool under feet)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("placed={placed_tower}/6 top_y={base_y:.1}"),
            );
        }

        // --- 3C: Water-Bucket MLG from y = 20.0 into water at y = 4.0 + swim up ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let bucket = ItemStack::new(326, 1, 0); // Water Bucket
            handle.set_player_slot(uuid, 36, Some(bucket.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            let mx = bx + 4;
            let mz = 30;
            let px = f64::from(mx) + 0.5;
            let pz = f64::from(mz) + 0.5;
            teleport_air_active(
                &mut client,
                &handle,
                uuid,
                Location::new(px, 20.0, pz, 0.0, 88.0, false),
            )
            .await?;

            let mut y = 20.0_f64;
            let mut vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
            let mut water_placed = false;
            let mut setbacks = 0usize;

            // Fall from y=20.0, place water bucket on (mx, 3, mz) face=1 when within 4 blocks of floor!
            for _ in 0..30 {
                if !water_placed && y <= 8.0 {
                    place_block_vanilla(
                        &mut client,
                        BlockPos::new(mx, 3, mz),
                        1,
                        Some(bucket.clone()),
                    )
                    .await?;
                    water_placed = true;
                }
                let next_y = y + vy;
                if next_y < 5.0 && next_y > 4.0 {
                    // Enter water voxel [4.0, 5.0) on this air tick!
                    y = next_y;
                    client
                        .send_position_and_look(px, y, pz, 0.0, 88.0, false)
                        .await?;
                    let (_, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                    break;
                } else if next_y <= 4.0 {
                    // Fast fall landed directly onto floor inside water
                    y = 4.0;
                    client
                        .send_position_and_look(px, y, pz, 0.0, 88.0, true)
                        .await?;
                    let (_, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
                    break;
                }
                y = next_y;
                client
                    .send_position_and_look(px, y, pz, 0.0, 88.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }

            // Inside water: absorb fall impact onto y=4.0, then swim UP holding Space for 12 ticks!
            for _ in 0..12 {
                vy = vanilla_zero_clamp(vy, ver);
                vy += MC_LIQUID_SWIM_UP;
                let next_y = y + vy;
                let hit_floor = next_y <= 4.0 && vy < 0.0;
                if hit_floor {
                    y = 4.0;
                    vy = 0.0;
                } else {
                    y = next_y;
                }
                client
                    .send_position_and_look(px, y, pz, 0.0, 0.0, hit_floor)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vy = vy * 0.8 - 0.02;
                if y >= 5.0 {
                    break;
                }
            }

            auditor.record(
                "3C: Water-bucket MLG (y=20 -> y=4 water -> swim up)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!(
                    "water_placed={water_placed} world_water={} final_y={y:.2}",
                    server.world().get_block(BlockPos::new(mx, 4, mz)).block_id() == block::WATER
                ),
            );
        }

        // --- 3D: Ender Pearl Wall Clutch + Immediate Block Place + Walk ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let wool = ItemStack::new(35, 64, 5);
            handle.set_player_slot(uuid, 36, Some(ItemStack::new(368, 4, 0))); // Ender Pearl
            handle.set_player_slot(uuid, 37, Some(wool.clone()));
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            // Player is falling near wall x = bx + 6; throws pearl, pearl impacts wall!
            let wall_x = bx + 6;
            let clutch_x = f64::from(wall_x) - 0.35; // right beside the West face of wall_x!
            let clutch_z = 41.5_f64;
            client.send_use_item(Some(ItemStack::new(368, 4, 0))).await?;
            // Switch to wool hotbar slot 1 mid-air while pearl flies.
            client.send_held_item_change(1).await?;

            // Pearl hits wall -> server teleports player beside wall mid-air!
            let pearl_loc = Location::new(clutch_x, 8.2, clutch_z, -90.0, 68.0, false);
            handle.teleport_player(uuid, pearl_loc)?;
            let _ = client
                .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
                    PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                        if (*x - pearl_loc.x).abs() < 0.25
                            && (*y - pearl_loc.y).abs() < 0.25
                            && (*z - pearl_loc.z).abs() < 0.25 =>
                    {
                        Some(())
                    }
                    _ => None,
                })
                .await?;
            // Confirm teleport immediately (realistic fast pearl clutch — NO 120ms artificial sleep!)
            client
                .send_position_and_look(clutch_x, 8.2, clutch_z, -90.0, 68.0, false)
                .await?;
            let (_, mut setbacks) =
                tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;

            // Place wool clutch block at (wall_x - 1, 7, 41) against West face (face=4) of (wall_x, 7, 41)!
            place_block_vanilla(
                &mut client,
                BlockPos::new(wall_x, 7, 41),
                4,
                Some(wool.clone()),
            )
            .await?;
            client.send_animation().await?;

            // Fall 2 ticks onto the newly placed clutch block top (y = 8.0) and land!
            let mut y = 8.2_f64;
            let mut vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
            for _ in 0..4 {
                let next_y = y + vy;
                let landed = next_y <= 8.0;
                y = if landed { 8.0 } else { next_y };
                client
                    .send_position_and_look(clutch_x, y, clutch_z, -90.0, 68.0, landed)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if landed {
                    break;
                }
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }

            // Place next wool at (wall_x - 1, 7, 42) against (wall_x, 7, 42) and walk onto it!
            place_block_vanilla(
                &mut client,
                BlockPos::new(wall_x, 7, 42),
                4,
                Some(wool.clone()),
            )
            .await?;
            client.send_animation().await?;
            let mut z = clutch_z;
            let mut vz = 0.0_f64;
            for _ in 0..6 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(clutch_x, 8.0, z, 0.0, 20.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client.send_held_item_change(0).await?;
            auditor.record(
                "3D: Ender Pearl wall clutch + immediate block place + walk",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!(
                    "clutch_placed={} final_z={z:.2}",
                    server
                        .world()
                        .get_block(BlockPos::new(wall_x - 1, 7, 41))
                        .block_id()
                        == block::WOOL
                ),
            );
        }

        client.disconnect().await?;
    }

    server.shutdown();
    auditor.finalize_and_assert()
}

// ============================================================================
// TEST 4: Tricky 3D Partial Blocks & Version-Specific Collisions
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa4_tricky_3d_partial_blocks_and_version_collisions_zero_fp() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let mut auditor = SuiteAuditor::new("TEST4-3D-PARTIAL-BLOCKS");

    // --- Build complete 3D obstacle course BEFORE logins so recent_world_places grace expires ---

    // 4A: Closed bottom trapdoor (meta=0, top=4.1875) at (0, 4, 10..=11)
    //     flat stone gap at z=12..=13, and Closed top trapdoor (meta=8, [4.8125..5.0]) at (0, 4, 14..=15)
    for z in 10..=11 {
        handle.set_block(BlockPos::new(0, 4, z), BlockState::new(block::TRAPDOOR, 0))?;
    }
    for z in 14..=15 {
        handle.set_block(BlockPos::new(0, 4, z), BlockState::new(block::TRAPDOOR, 8))?;
    }

    // 4B: Open trapdoor (meta=4 -> panel on z=[0.8125..1.0], open space z=[0.0..0.8125]) at (4, 4, 10)
    handle.set_block(BlockPos::new(4, 4, 10), BlockState::new(block::TRAPDOOR, 4))?;

    // 4C: Open oak door (lower meta=4 -> panel on North z=[0..0.1875], upper meta=8) at (8, 4..=5, 10)
    handle.set_block(BlockPos::new(8, 4, 10), BlockState::new(block::WOODEN_DOOR, 4))?;
    handle.set_block(BlockPos::new(8, 5, 10), BlockState::new(block::WOODEN_DOOR, 8))?;

    // 4D: Open oak fence gate (meta=4 -> 0 collision boxes) at (12, 4, 10)
    handle.set_block(BlockPos::new(12, 4, 10), BlockState::new(block::FENCE_GATE, 4))?;

    // 4E: Single Chest at (16, 4, 10) and Double Chest at (16, 4, 12..=13) (top=4.875)
    handle.set_block(BlockPos::new(16, 4, 10), BlockState::new(block::CHEST, 2))?;
    handle.set_block(BlockPos::new(16, 4, 12), BlockState::new(block::CHEST, 4))?;
    handle.set_block(BlockPos::new(16, 4, 13), BlockState::new(block::CHEST, 4))?;

    // 4F: Bed at (20, 4, 10..=11) (top=4.5625; 1.8.9 no bounce, 1.12+ 0.66x bounce)
    handle.set_block(BlockPos::new(20, 4, 10), BlockState::new(block::BED, 0))?;
    handle.set_block(BlockPos::new(20, 4, 11), BlockState::new(block::BED, 8))?;

    // 4G: 1..7 Snow layers ramp at (24, 4, 10..=16) (meta 0..=6 -> heights 0.0, 0.125..0.75)
    for layer_meta in 0..=6_u8 {
        handle.set_block(
            BlockPos::new(24, 4, 10 + i32::from(layer_meta)),
            BlockState::new(block::SNOW_LAYER, layer_meta),
        )?;
    }

    // 4H: Carpet on Stone at (28, 4, 10..=11) and Carpet on Packed Ice at (28, 3, 12..=14) + (28, 4, 12..=14)
    for z in 10..=11 {
        handle.set_block(BlockPos::new(28, 4, z), BlockState::new(block::CARPET, 0))?;
    }
    for z in 12..=14 {
        handle.set_block(BlockPos::new(28, 3, z), BlockState::new(block::PACKED_ICE, 0))?;
        handle.set_block(BlockPos::new(28, 4, z), BlockState::new(block::CARPET, 14))?;
    }

    // 4I: Water pond at (32, 3, 10..=13) with Lily Pads at (32, 4, 10..=13)
    for z in 10..=13 {
        handle.set_block(BlockPos::new(32, 3, z), BlockState::new(block::WATER, 0))?;
        handle.set_block(BlockPos::new(32, 4, z), BlockState::new(block::WATERLILY, 0))?;
    }

    // 4J: Soul Sand path at (36, 3, 10..=13) (top=3.875) flanked by flat stone (top=4.0)
    for z in 10..=13 {
        handle.set_block(BlockPos::new(36, 3, z), BlockState::new(block::SOUL_SAND, 0))?;
    }

    // 4K: Packed Ice + 2-block ceiling headhitter tunnel at x=40, z=10..=32 (ice at y=3, stone ceiling at y=6)
    for z in 10..=32 {
        handle.set_block(BlockPos::new(40, 3, z), BlockState::new(block::PACKED_ICE, 0))?;
        handle.set_block(BlockPos::new(40, 6, z), BlockState::new(block::STONE, 0))?;
    }

    // 4L: Cobweb at (44, 4, 10..=11) with open stone floor before & after
    handle.set_block(BlockPos::new(44, 4, 10), BlockState::new(block::WEB, 0))?;
    handle.set_block(BlockPos::new(44, 4, 11), BlockState::new(block::WEB, 0))?;

    // 4M: 1.14+ Trapdoor crawl (0.6 height) — closed top-half trapdoor at (48, 4, 11) + 1-block stone ceiling (48, 5, 12..=14)
    handle.set_block(BlockPos::new(48, 4, 11), BlockState::new(block::TRAPDOOR, 8))?;
    for z in 12..=14 {
        handle.set_block(BlockPos::new(48, 5, z), BlockState::new(block::STONE, 0))?;
    }

    // 4N-a: ~1.6875-block ceiling (2-layer snow 4.125 at y=4 + top trapdoor 5.8125 at y=5) at x=52, z=10..=13
    //       1.12.2 sneak (1.65) and 1.14+ sneak/auto-crouch (1.5) both fit cleanly!
    for z in 10..=13 {
        handle.set_block(BlockPos::new(52, 4, z), BlockState::new(block::SNOW_LAYER, 1))?;
        handle.set_block(BlockPos::new(52, 5, z), BlockState::new(block::TRAPDOOR, 8))?;
    }
    // 4N-b: 1.50-block ceiling (top stone slab [5.5..6.0] at y=5) at x=56, z=10..=13 for 1.14+ sneak
    for z in 10..=13 {
        handle.set_block(BlockPos::new(56, 5, z), BlockState::new(block::STONE_SLAB, 8))?;
    }
    // 4N-c: 1.8125-block ceiling (top trapdoor [5.8125..6.0] at y=5) at x=60, z=10..=13 for 1.8.9 sneak (1.80)
    for z in 10..=13 {
        handle.set_block(BlockPos::new(60, 5, z), BlockState::new(block::TRAPDOOR, 8))?;
    }

    let blocks_placed_at = Instant::now();
    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    for (idx, ver) in ALL_VERSIONS.into_iter().enumerate() {
        let name = format!("QaBlk{idx}");
        let (mut client, uuid, eid) =
            login_active_with_tx(addr, ver, &name, &server, &handle).await?;

        // --- 4A: Closed Trapdoor (bottom 4.1875 & top 5.0) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(0.5, 4.0, 9.35, 0.0, 0.0, true),
            )
            .await?;
            let mut y = 4.0_f64;
            let mut z = 9.35_f64;
            let mut vz = 0.0_f64;
            let mut vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
            let mut on_ground = true;
            let mut setbacks = 0usize;
            // Walk onto & across bottom trapdoor (y=4.1875), step off with exact vanilla gravity onto y=4.0!
            for _ in 0..24 {
                vz = vanilla_zero_clamp(vz, ver);
                let pre_slip = if on_ground { MC_STONE_SLIP } else { MC_AIR_SLIP };
                let fric = if on_ground {
                    vanilla_ground_friction(MC_STONE_SLIP, 0, false)
                } else {
                    MC_AIR_FRICTION
                };
                vz += MC_INPUT_SCALE * fric;
                z += vz;
                let over_bottom_trap = z + 0.3 > 10.0 && z - 0.3 < 12.0;
                let floor_y = if over_bottom_trap { 4.1875 } else { 4.0 };
                if on_ground && floor_y >= y - 1e-6 {
                    // Step up onto bottom trapdoor (+0.1875) or stay flat
                    y = floor_y;
                    vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
                    on_ground = true;
                } else {
                    // Stepped off bottom trapdoor ledge: exact vanilla downward gravity!
                    let next_y = y + vy;
                    if next_y <= floor_y {
                        y = floor_y;
                        vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
                        on_ground = true;
                    } else {
                        y = next_y;
                        vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                        on_ground = false;
                    }
                }
                client
                    .send_position_and_look(0.5, y, z, 0.0, 0.0, on_ground)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= pre_slip;
                if on_ground && y == 4.0 && z >= 12.90 {
                    break;
                }
            }
            // Jump from flat stone (y=4.0, z≈13.05) cleanly OVER [4.8125..5.0] side onto top-half trapdoor at z=14..=15 (y=5.0)
            let mut vy = MC_JUMP_VY;
            vz = vanilla_zero_clamp(vz, ver);
            vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
            y += vy;
            z += vz;
            client
                .send_position_and_look(0.5, y, z, 0.0, 0.0, false)
                .await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            vz *= MC_STONE_SLIP;
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            for _ in 0..12 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * MC_AIR_FRICTION;
                z += vz;
                let next_y = y + vy;
                let on_top_trap = z + 0.3 > 14.0 && z - 0.3 < 16.0;
                if on_top_trap && next_y <= 5.0 && vy < 0.0 {
                    y = 5.0;
                    client
                        .send_position_and_look(0.5, y, z, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_AIR_SLIP;
                    break;
                }
                y = next_y;
                client
                    .send_position_and_look(0.5, y, z, 0.0, 0.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_AIR_SLIP;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }
            // Walk across top-half trapdoor
            for _ in 0..4 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(0.5, 5.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            auditor.record(
                "4A: Closed Trapdoors (bottom 4.1875 & top 5.0)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_y={y:.2} final_z={z:.2}"),
            );
        }

        // --- 4B: Open Trapdoor (walk cleanly through open 0.8125 side along X) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            // Open trapdoor panel at (4, 4, 10) occupies z=[10.8125..11.0]; walk along z=10.35!
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(3.35, 4.0, 10.35, -90.0, 0.0, true),
            )
            .await?;
            let mut x = 3.35_f64;
            let mut vx = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..10 {
                vx = vanilla_zero_clamp(vx, ver);
                vx += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                x += vx;
                client
                    .send_position_and_look(x, 4.0, 10.35, -90.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vx *= MC_STONE_SLIP;
            }
            auditor.record(
                "4B: Open Trapdoor walk-through",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_x={x:.2}"),
            );
        }

        // --- 4C: Open Oak Door walk-through ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            // Open door panel at (8, 4..5, 10) occupies z=[10.0..10.1875]; walk along z=10.60!
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(7.35, 4.0, 10.60, -90.0, 0.0, true),
            )
            .await?;
            let mut x = 7.35_f64;
            let mut vx = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..10 {
                vx = vanilla_zero_clamp(vx, ver);
                vx += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                x += vx;
                client
                    .send_position_and_look(x, 4.0, 10.60, -90.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vx *= MC_STONE_SLIP;
            }
            auditor.record(
                "4C: Open Oak Door walk-through",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_x={x:.2}"),
            );
        }

        // --- 4D: Open Fence Gate walk-through ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(12.5, 4.0, 9.35, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 9.35_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..10 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(12.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            auditor.record(
                "4D: Open Fence Gate walk-through",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 4E: Single Chest & Double Chest (y=4.875) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            // Jump onto single chest (16, 4, 10), then jump onto & walk across double chest (16, 4, 12..=13)
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(16.5, 4.875, 10.5, 0.0, 0.0, true),
            )
            .await?;
            // Jump from single chest (z=10.5) across 1-block gap onto double chest (z=12..=13, y=4.875)
            let mut y = 4.875_f64;
            let mut z = 10.5_f64;
            let mut vy = MC_JUMP_VY;
            let mut vz = MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
            let mut setbacks = 0usize;
            y += vy;
            z += vz;
            client
                .send_position_and_look(16.5, y, z, 0.0, 0.0, false)
                .await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            vz *= MC_STONE_SLIP;
            vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;

            for _ in 0..14 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * MC_AIR_FRICTION;
                z += vz;
                let next_y = y + vy;
                let over_dchest = z + 0.3 > 12.0625 && z - 0.3 < 13.9375;
                if over_dchest && next_y <= 4.875 && vy < 0.0 {
                    y = 4.875;
                    client
                        .send_position_and_look(16.5, y, z, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_AIR_SLIP;
                    break;
                }
                y = next_y;
                client
                    .send_position_and_look(16.5, y, z, 0.0, 0.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_AIR_SLIP;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }
            // Walk across the merged double chest seam at z = 13.0!
            for _ in 0..6 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                if z > 13.7 {
                    break;
                }
                client
                    .send_position_and_look(16.5, 4.875, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            auditor.record(
                "4E: Single Chest -> Double Chest jump & seam walk",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_y={y:.3} final_z={z:.2}"),
            );
        }

        // --- 4F: Bed (1.8.9 no bounce vs 1.12.2+ 0.66x bounce) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_air_active(
                &mut client,
                &handle,
                uuid,
                Location::new(20.5, 8.0, 10.5, 0.0, 0.0, false),
            )
            .await?;

            let mut y = 8.0_f64;
            let mut vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG;
            let mut setbacks = 0usize;
            let mut bounced = false;
            let bed_top = 4.5625_f64;

            for _ in 0..32 {
                vy = vanilla_zero_clamp(vy, ver);
                let next_y = y + vy;
                if next_y <= bed_top && vy < 0.0 {
                    let impact_vy = vy;
                    y = bed_top;
                    client
                        .send_position_and_look(20.5, y, 10.5, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    if ver.protocol >= 335 && !bounced && impact_vy < -0.15 {
                        // 1.12+ vanilla bed bounce: `vy = -impact_vy * 0.66`, then end-of-tick gravity!
                        vy = (-impact_vy * 0.66 - MC_GRAVITY) * MC_GRAVITY_DRAG;
                        bounced = true;
                        continue;
                    }
                    // Settled on bed; send 2 clean grounded ticks.
                    for _ in 0..2 {
                        client
                            .send_position_and_look(20.5, bed_top, 10.5, 0.0, 0.0, true)
                            .await?;
                        let (_, sb) =
                            tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                        setbacks += sb;
                    }
                    break;
                }
                y = next_y;
                client
                    .send_position_and_look(20.5, y, 10.5, 0.0, 0.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }
            auditor.record(
                "4F: Bed fall landing (1.8.9 no-bounce vs 1.12+ 0.66x bounce)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("bounced={bounced}"),
            );
        }

        // --- 4G: 1..7 Snow Layers Ramp (heights 0.0, 0.125, 0.25, 0.375, 0.5, 0.625, 0.75) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(24.5, 4.0, 9.5, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 9.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..38 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                if z > 16.65 {
                    break;
                }
                // Player AABB `[z - 0.3, z + 0.3]` rests on the highest snow layer overlapped!
                let mut max_snow_y = 4.0_f64;
                for layer_meta in 0..=6_i32 {
                    let bz = f64::from(10 + layer_meta);
                    if z + 0.3 > bz && z - 0.3 < bz + 1.0 {
                        let h = f64::from(layer_meta) * 0.125;
                        max_snow_y = max_snow_y.max(4.0 + h);
                    }
                }
                client
                    .send_position_and_look(24.5, max_snow_y, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            auditor.record(
                "4G: 1..7 Snow Layers ramp walk-up",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 4H: Carpet (on Stone & on Packed Ice) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(28.5, 4.0, 9.5, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 9.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..22 {
                let over_ice_carpet = (12.0..15.0).contains(&z);
                let slip = if over_ice_carpet {
                    MC_PACKED_ICE_SLIP
                } else {
                    MC_STONE_SLIP
                };
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(slip, 0, false);
                z += vz;
                let y = if z + 0.3 > 10.0 && z - 0.3 < 15.0 {
                    4.0625
                } else {
                    4.0
                };
                client
                    .send_position_and_look(28.5, y, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= slip;
                if z > 14.5 {
                    break;
                }
            }
            auditor.record(
                "4H: Carpet over Stone + Carpet over Packed Ice",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 4I: Lily Pad (1.8.9 0.015625 vs 1.9+ 0.09375) over Water ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let lily_y = if ver.protocol < 107 {
                4.015_625
            } else {
                4.093_75
            };
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(32.5, lily_y, 10.5, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 10.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..12 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                if z > 13.5 {
                    break;
                }
                client
                    .send_position_and_look(32.5, lily_y, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            auditor.record(
                "4I: Lily Pad walk over water (1.8.9 0.015625 vs 1.9+ 0.09375)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("lily_y={lily_y:.6} final_z={z:.2}"),
            );
        }

        // --- 4J: Soul Sand (top=3.875, 0.4x drag) step-down -> walk -> step-up ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(36.5, 3.875, 10.5, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 10.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..24 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                let on_stone_exit = z + 0.3 > 14.0;
                let y = if on_stone_exit { 4.0 } else { 3.875 };
                client
                    .send_position_and_look(36.5, y, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if !on_stone_exit {
                    vz *= 0.4;
                }
                vz *= MC_STONE_SLIP;
                if z > 14.4 {
                    break;
                }
            }
            auditor.record(
                "4J: Soul Sand walk (0.4x drag) + step-up onto Stone",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 4K: Packed Ice + 2-Block Ceiling Headhitter Sprint-Jumping ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(40.5, 4.0, 10.5, 0.0, 0.0, true),
            )
            .await?;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut z = 10.5_f64;
            let mut vz = 0.0_f64;
            let mut max_speed = 0.0_f64;
            let mut setbacks = 0usize;

            // 6 consecutive Packed Ice headhitter jumps under ceiling y=6.0 (headroom = 0.20!)
            for _ in 0..6 {
                // Takeoff tick: jump hits ceiling y=6.0 -> clamped to y=4.20, vy becomes 0 -> -0.0784!
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_SPRINT_JUMP_BOOST
                    + MC_INPUT_SCALE * vanilla_ground_friction(MC_PACKED_ICE_SLIP, 0, true);
                max_speed = max_speed.max(vz);
                let mut y = 4.20_f64;
                z += vz;
                client
                    .send_position_and_look(40.5, y, z, 0.0, 0.0, false)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_PACKED_ICE_SLIP;
                let mut vy = (0.0 - MC_GRAVITY) * MC_GRAVITY_DRAG; // -0.0784

                // Airborne fall ticks back to y=4.0 (2 ticks: 4.1216 -> 4.0)
                for _ in 0..5 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE * MC_AIR_SPRINT_FRICTION;
                    max_speed = max_speed.max(vz);
                    z += vz;
                    let next_y = y + vy;
                    let landed = next_y <= 4.0;
                    y = if landed { 4.0 } else { next_y };
                    client
                        .send_position_and_look(40.5, y, z, 0.0, 0.0, landed)
                        .await?;
                    let (_, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_AIR_SLIP;
                    if landed {
                        break;
                    }
                    vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                }
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "4K: Packed Ice + 2-block ceiling headhitter sprint-jumping",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("peak_speed={max_speed:.3} b/t final_z={z:.2}"),
            );
        }

        // --- 4L: Cobweb Walk + Clean Exit to Full Sprint ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            // Start inside second cobweb block (44, 4, 11) so ~30 ticks cleanly exits z=12.30!
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(44.5, 4.0, 11.65, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 11.65_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;

            // Walk through cobweb at z=10..=11 (exact vanilla: dx/dz *= 0.25, vel reset to 0 each tick)
            for _ in 0..45 {
                let in_web = z - 0.299 < 12.0 && z + 0.299 > 10.0;
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                if in_web {
                    z += vz * MC_WEB_HORIZ_MULT;
                    vz = 0.0;
                } else {
                    z += vz;
                    vz *= MC_STONE_SLIP;
                }
                client
                    .send_position_and_look(44.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if z > 12.6 {
                    break;
                }
            }
            assert!(
                z >= 12.35,
                "[{ver}] cobweb walk must cleanly exit z=12.0 before sprinting, stuck at z={z:.3}"
            );
            // Immediately sprint cleanly after exiting cobweb!
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            for _ in 0..8 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(44.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "4L: Cobweb walk + clean exit into sprint",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );
        }

        // --- 4M: 1.14+ Trapdoor & 1-Block Tunnel Crawl (0.6 height, sneaking=false) ---
        if ver.protocol >= 477 {
            reset_player_ac_state(&server, &v_log, uuid);
            // Start under the closed top-half trapdoor (48, 4, 11) and crawl through the 1-block
            // stone tunnel (48, 5, 12..=14) and cleanly out the exit edge (including the 0.26..0.30 boundary!).
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(48.5, 4.0, 11.5, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 11.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..70 {
                let under_low_ceiling = z + 0.30 > 11.0 && z - 0.30 < 15.0;
                let scale = if under_low_ceiling {
                    MC_INPUT_SCALE * MC_SNEAK_SCALE
                } else {
                    MC_INPUT_SCALE
                };
                vz = vanilla_zero_clamp(vz, ver);
                vz += scale * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(48.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
                if z > 15.8 {
                    break;
                }
            }
            auditor.record(
                "4M: 1.14+ Trapdoor -> 1-block tunnel crawl (0.6 height) + exit edge",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.2}"),
            );

            // 4M-extra: Pause right on the exact crawl-exit boundary `z = 15.27` where player
            // AABB `z - 0.30 = 14.97 < 15.0` is STILL under the 1-block tunnel ceiling in vanilla
            // (so vanilla stays in 0.6 crawl pose!), while `z - 0.26 = 15.01 > 15.0`!
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(48.5, 4.0, 14.95, 0.0, 0.0, true),
            )
            .await?;
            let mut z = 14.95_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            // Crawl slowly across 14.95 -> 15.27 -> 15.32 so we explicitly land inside [15.26..15.29]!
            for _ in 0..8 {
                let under_low_ceiling = z - 0.30 < 15.0;
                let scale = if under_low_ceiling {
                    MC_INPUT_SCALE * MC_SNEAK_SCALE
                } else {
                    MC_INPUT_SCALE
                };
                vz = vanilla_zero_clamp(vz, ver);
                vz += scale * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(48.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            auditor.record(
                "4M-extra: 1.14+ Crawl boundary z=15.26..15.29 (vanilla 0.30 vs 0.26/0.28 probe)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("final_z={z:.3}"),
            );
        }

        // --- 4N: 1.8.9 vs 1.12.2 vs 1.14+ Sneaking under Low Ceilings ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let (lane_x, floor_y, label) = if ver.protocol >= 477 {
                // 1.14+: sneak under 1.50-block top-slab ceiling AND 1.6875-block ceiling
                (52.5_f64, 4.125_f64, "4N: 1.14+ sneaking under 1.6875-block ceiling")
            } else if ver.protocol >= 107 {
                // 1.12.2: sneak height 1.65 under 1.6875-block ceiling
                (52.5_f64, 4.125_f64, "4N: 1.12.2 sneaking (1.65) under 1.6875-block ceiling")
            } else {
                // 1.8.9: sneak hitbox height is still 1.80 -> sneaks under 1.8125-block ceiling
                (60.5_f64, 4.0_f64, "4N: 1.8.9 sneaking (1.80) under 1.8125-block ceiling")
            };
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(lane_x, floor_y, 10.5, 0.0, 0.0, true),
            )
            .await?;
            client
                .send_entity_action(eid, EntityActionKind::StartSneaking, 0)
                .await?;
            let mut z = 10.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..16 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * MC_SNEAK_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                z += vz;
                client
                    .send_position_and_look(lane_x, floor_y, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
                if z > 13.5 {
                    break;
                }
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSneaking, 0)
                .await?;
            auditor.record(label, ver, &v_log, &[uuid], setbacks, format!("final_z={z:.2}"));

            // Extra 1.14+ 1.50-block top-slab ceiling sneak test!
            if ver.protocol >= 477 {
                reset_player_ac_state(&server, &v_log, uuid);
                teleport_ground_active(
                    &mut client,
                    &handle,
                    uuid,
                    Location::new(56.5, 4.0, 10.5, 0.0, 0.0, true),
                )
                .await?;
                client
                    .send_entity_action(eid, EntityActionKind::StartSneaking, 0)
                    .await?;
                let mut z = 10.5_f64;
                let mut vz = 0.0_f64;
                let mut setbacks = 0usize;
                for _ in 0..16 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE
                        * MC_SNEAK_SCALE
                        * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    z += vz;
                    client
                        .send_position_and_look(56.5, 4.0, z, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_STONE_SLIP;
                    if z > 13.5 {
                        break;
                    }
                }
                client
                    .send_entity_action(eid, EntityActionKind::StopSneaking, 0)
                    .await?;
                auditor.record(
                    "4N-extra: 1.14+ sneaking (1.50) under 1.50-block top-slab ceiling",
                    ver,
                    &v_log,
                    &[uuid],
                    setbacks,
                    format!("final_z={z:.2}"),
                );

                // Extra 1.14+ forced auto-crouch (NO Shift pressed!) under 1.50-block top-slab ceiling!
                reset_player_ac_state(&server, &v_log, uuid);
                teleport_ground_active(
                    &mut client,
                    &handle,
                    uuid,
                    Location::new(56.5, 4.0, 10.5, 0.0, 0.0, true),
                )
                .await?;
                let mut z = 10.5_f64;
                let mut vz = 0.0_f64;
                let mut setbacks = 0usize;
                for _ in 0..16 {
                    vz = vanilla_zero_clamp(vz, ver);
                    vz += MC_INPUT_SCALE
                        * MC_SNEAK_SCALE
                        * vanilla_ground_friction(MC_STONE_SLIP, 0, false);
                    z += vz;
                    client
                        .send_position_and_look(56.5, 4.0, z, 0.0, 0.0, true)
                        .await?;
                    let (_, sb) =
                        tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    vz *= MC_STONE_SLIP;
                    if z > 13.5 {
                        break;
                    }
                }
                auditor.record(
                    "4N-autocrouch: 1.14+ forced auto-crouch (no Shift) under 1.50-block ceiling",
                    ver,
                    &v_log,
                    &[uuid],
                    setbacks,
                    format!("final_z={z:.2}"),
                );
            }
        }

        client.disconnect().await?;
    }

    server.shutdown();
    auditor.finalize_and_assert()
}

// ============================================================================
// TEST 5: Rapid Shop GUI, Server-Forced HeldItemChange(0), & Mining Edge Cases
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn qa5_shop_gui_hotbar_and_mining_edge_cases_zero_fp() -> anyhow::Result<()> {
    let (server, v_log) = start_default_ac_server(false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let mut auditor = SuiteAuditor::new("TEST5-SHOP-HOTBAR-MINING");

    // Spawn BedWars Item Shop NPC at (0.5, 4.0, 14.5) and open a 3-row chest GUI on right-click.
    let shop_npc_eid = handle.spawn_npc(NpcSpec::new(
        "qa_bw_shop",
        "§e§lITEM SHOP",
        "world",
        Location::new(0.5, 4.0, 14.5, 180.0, 0.0, true),
    ));
    {
        let h_shop = Arc::clone(&handle);
        let next_wid = Arc::new(std::sync::atomic::AtomicU8::new(10));
        server
            .plugin_events()
            .register::<PlayerInteractEntityEvent, _>(
                "qa-shop-npc",
                EventPriority::Normal,
                move |ev| {
                    if !ev.is_attack && ev.target_entity_id == shop_npc_eid {
                        let wid = next_wid.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let items: Vec<(usize, ItemStack)> = (0..6)
                            .map(|slot| (slot, ItemStack::new(35, 16, slot as i16)))
                            .collect();
                        let _ = h_shop.open_chest_gui(
                            ev.uuid,
                            wid,
                            ChatComponent::text("Item Shop"),
                            3,
                            items,
                        );
                    }
                },
            );
    }

    // Prepare mining rows per protocol version BEFORE logins.
    for (idx, _ver) in ALL_VERSIONS.iter().enumerate() {
        let bx = 20 + (idx as i32) * 10;
        // 5C: 3 Endstone blocks at (bx, 4, 20..=22)
        for z in 20..=22 {
            handle.set_block(BlockPos::new(bx, 4, z), BlockState::new(block::END_STONE, 0))?;
        }
        // 5D: 3 Wool blocks (plain shears) + 3 Wool blocks (shears+Haste II) + 4 Wool blocks (shears+Eff V)
        for z in 24..=33 {
            handle.set_block(BlockPos::new(bx + 2, 4, z), BlockState::new(block::WOOL, 0))?;
        }
        // 5E: Stone block for airborne-start -> grounded-finish at (bx + 4, 4, 20)
        handle.set_block(BlockPos::new(bx + 4, 4, 20), BlockState::new(block::STONE, 0))?;
        // 5F: Cancel-then-immediately-dig Stone A, B, C at (bx + 6, 4, 20..=22)
        for z in 20..=22 {
            handle.set_block(BlockPos::new(bx + 6, 4, z), BlockState::new(block::STONE, 0))?;
        }
    }
    let blocks_placed_at = Instant::now();
    wait_until_since(blocks_placed_at, Duration::from_millis(650)).await;

    for (idx_usize, ver) in ALL_VERSIONS.into_iter().enumerate() {
        let idx = idx_usize as i32;
        let name = format!("QaShp{idx}");
        let (mut client, uuid, eid) =
            login_active_with_tx(addr, ver, &name, &server, &handle).await?;
        let bx = 20 + idx * 10;

        // --- 5A-i: Run up to Shop NPC -> Stop -> Open Shop -> 6 Rapid Clicks -> Close -> Sprint Away ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(0.5, 4.0, 10.5, 0.0, 0.0, true),
            )
            .await?;

            // Sprint up to shop NPC
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut z = 10.5_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..8 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }

            // Stop sprinting and coast to halt cleanly before opening shop
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            for _ in 0..3 {
                vz = vanilla_zero_clamp(vz, ver);
                z += vz;
                client
                    .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }

            // Right-click Shop NPC -> receive OpenWindow
            client
                .send_use_entity(shop_npc_eid, UseEntityAction::Interact)
                .await?;
            let (wid, _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                    PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
                    _ => None,
                })
                .await
                .with_context(|| format!("[{ver}] waiting for Shop NPC OpenWindow"))?;

            // 6 rapid shop clicks (~25ms apart, interspersed with stationary Player ticks!)
            for click_i in 0..6_i16 {
                client
                    .send_click_window(wid, click_i, 0, click_i + 1, 0, None)
                    .await?;
                if click_i % 2 == 1 {
                    client.send_player_on_ground(true).await?;
                }
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(26)).await?;
                setbacks += sb;
            }

            // Close shop window and immediately sprint away!
            client.send_close_window(wid).await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            vz = 0.0;
            for _ in 0..8 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z -= vz; // Sprint away toward -Z facing yaw=180°
                client
                    .send_position_and_look(0.5, 4.0, z, 180.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            auditor.record(
                "5A-i: Run to Shop NPC -> stop -> 6 rapid clicks -> close -> sprint away",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("wid={wid}"),
            );
        }

        // --- 5A-ii: Rapid 10 Shop Clicks with Realistic Mouse-Event Timing (5ms after movement tick!) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(0.5, 4.0, 12.8, 0.0, 0.0, true),
            )
            .await?;
            client
                .send_use_entity(shop_npc_eid, UseEntityAction::Interact)
                .await?;
            let (wid, _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                    PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
                    _ => None,
                })
                .await?;

            // Real Minecraft sends ClickWindow from LWJGL mouse events, so rapid shop buying CAN
            // arrive 4ms after a stationary tick packet (`Player { on_ground: true }`).
            let mut setbacks = 0usize;
            for click_i in 0..10_i16 {
                client.send_player_on_ground(true).await?;
                tokio::time::sleep(Duration::from_millis(4)).await;
                client
                    .send_click_window(wid, click_i % 6, 0, click_i + 1, 0, None)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(48)).await?;
                setbacks += sb;
            }
            client.send_close_window(wid).await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            auditor.record(
                "5A-ii: Shop GUI 10 clicks arriving 4ms after movement tick (PostPacket probe)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("wid={wid}"),
            );
        }

        // --- 5A-iii: Realistic BedWars sprint-into-shop NPC (click NPC while sprinting -> GUI unpresses keys) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(0.5, 4.0, 11.2, 0.0, 0.0, true),
            )
            .await?;
            client
                .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
                .await?;
            let mut z = 11.2_f64;
            let mut vz = 0.0_f64;
            let mut setbacks = 0usize;
            for _ in 0..5 {
                vz = vanilla_zero_clamp(vz, ver);
                vz += MC_INPUT_SCALE * vanilla_ground_friction(MC_STONE_SLIP, 0, true);
                z += vz;
                client
                    .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                vz *= MC_STONE_SLIP;
            }
            // Right-click Shop NPC while STILL sprinting (before releasing W)!
            client
                .send_use_entity(shop_npc_eid, UseEntityAction::Interact)
                .await?;
            let (wid, _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                    PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
                    _ => None,
                })
                .await?;
            // Vanilla client opens GUI -> KeyBinding.unPressAllKeys() -> sends StopSprinting and coasts
            // for 1-2 ticks while player immediately starts clicking shop slots!
            client
                .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
                .await?;
            for click_i in 0..6_i16 {
                vz = vanilla_zero_clamp(vz, ver);
                z += vz;
                client
                    .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
                    .await?;
                vz *= MC_STONE_SLIP;
                client
                    .send_click_window(wid, click_i, 0, click_i + 1, 0, None)
                    .await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
            }
            client.send_close_window(wid).await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            auditor.record(
                "5A-iii: Sprint into Shop NPC -> GUI opens -> coast-decel + 6 clicks",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("wid={wid}"),
            );
        }

        // --- 5A-iv: Fast BedWars Shop Quick-Buy Burst (9 rapid clicks across 3 ticks while stationary) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            // Player is ALREADY standing right next to Shop NPC from 5A-iii — NO artificial teleport pause!
            for _ in 0..2 {
                client.send_player_on_ground(true).await?;
                let _ = tick_wait_and_drain(&mut client, Duration::from_millis(50)).await?;
            }
            client
                .send_use_entity(shop_npc_eid, UseEntityAction::Interact)
                .await?;
            let (wid, _) = client
                .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                    PlayClientbound::OpenWindow { window_id, .. } => Some(*window_id),
                    _ => None,
                })
                .await?;
            // Real BedWars player jitter/shift-clicking Quick Buy (3 clicks/tick = 15 CPS for 3 ticks = 9 clicks).
            // In vanilla MC, GUI mouse clicks arrive on render frames asynchronously to the 50ms tick loop,
            // so multiple ClickWindow packets legitimately arrive right after a stationary Player tick!
            let mut setbacks = 0usize;
            let mut action_num = 1_i16;
            for _tick_i in 0..3 {
                client.send_player_on_ground(true).await?;
                for sub_i in 0..3_i16 {
                    client
                        .send_click_window(wid, sub_i, 0, action_num, 0, None)
                        .await?;
                    action_num += 1;
                }
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
            }
            client.send_close_window(wid).await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;
            auditor.record(
                "5A-iv: Fast BedWars Shop Quick-Buy burst (9 clicks / 3 ticks while stationary)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("wid={wid} clicks=9"),
            );
        }

        // --- 5B-scroll: Fast Mouse-Wheel Hotbar Scroll (0 -> 1..8 -> 0 across 2 ticks) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            // Send 2 steady ticks so no pause credit is active, then scroll mouse wheel across hotbar!
            for _ in 0..2 {
                client.send_player_on_ground(true).await?;
                let _ = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            }
            let mut setbacks = 0usize;
            client.send_player_on_ground(true).await?;
            for s in 1..=5_i16 {
                client.send_held_item_change(s).await?;
            }
            let (_, sb1) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb1;
            client.send_player_on_ground(true).await?;
            for s in [6_i16, 7, 8, 0] {
                client.send_held_item_change(s).await?;
            }
            let (_, sb2) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb2;
            auditor.record(
                "5B-scroll: Fast mouse-wheel hotbar scroll (0->1..8->0 over 2 ticks)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                "9 HeldItemChange scroll steps",
            );
        }

        // --- 5B: Server forces HeldItemChange(0) (respawn / kit reset) after slot 3 -> switch back to slot 3 ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            client.send_held_item_change(3).await?;
            let _ = client.collect_for(Duration::from_millis(40), true).await?;

            // Trigger vanilla death screen via set_health(0.0) -> PerformRespawn sends Respawn + HeldItemChange!
            handle.set_health(uuid, 0.0, 20);
            let _ = client
                .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                    PlayClientbound::UpdateHealth { health, .. } if *health <= 0.0 => Some(()),
                    _ => None,
                })
                .await
                .with_context(|| format!("[{ver}] waiting for death UpdateHealth<=0"))?;

            client
                .send_client_status(ClientStatusAction::PerformRespawn)
                .await?;
            // Wait for server-forced HeldItemChange + Respawn PlayerPositionAndLook
            let mut saw_server_slot = false;
            let mut saw_respawn_tp = false;
            let deadline = Instant::now() + Duration::from_secs(3);
            while (!saw_server_slot || !saw_respawn_tp) && Instant::now() < deadline {
                let pkts = client.collect_for(Duration::from_millis(30), true).await?;
                for p in pkts {
                    match p {
                        PlayClientbound::HeldItemChange { .. } => saw_server_slot = true,
                        PlayClientbound::PlayerPositionAndLook { .. } => saw_respawn_tp = true,
                        _ => {}
                    }
                }
            }
            assert!(saw_server_slot, "[{ver}] expected server HeldItemChange on respawn");
            // Confirm respawn spawn point and let 5-tick grace settle
            client
                .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
                .await?;
            for _ in 0..7 {
                let _ = client.collect_for(Duration::from_millis(52), true).await?;
                client.send_player_on_ground(true).await?;
            }

            // Player switches back to slot 3 -> must NOT false-flag DuplicateSlot!
            client.send_held_item_change(3).await?;
            let (_, setbacks) = tick_wait_and_drain(&mut client, Duration::from_millis(120)).await?;
            client.send_held_item_change(0).await?;
            let _ = client.collect_for(Duration::from_millis(40), true).await?;
            auditor.record(
                "5B: Server-forced HeldItemChange(0) on respawn -> switch back to slot 3",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                "DuplicateSlot check after respawn",
            );
        }

        // --- 5C: Mining Endstone with Haste II + Efficiency III Diamond Pickaxe ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            let eff3_dpick = ItemStack::new(278, 1, 0).with_enchants(&[(32, 3)]);
            handle.set_player_slot(uuid, 36, Some(eff3_dpick));
            apply_potion_and_sync(&mut client, &handle, uuid, 3, 1, 400).await?; // Haste II (amp=1)

            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(f64::from(bx) + 0.5, 4.0, 18.5, 0.0, 25.0, true),
            )
            .await?;

            // Exact vanilla Endstone(3.0) + Diamond Pickaxe(8.0) + Eff III(+10) * Haste II(1.4) = 25.2
            // -> 25.2 / 90.0 = 0.28/tick -> ceil(1/0.28) = 4 ticks -> 3 elapsed ticks (150ms)!
            let mut setbacks = 0usize;
            let mut broken = 0usize;
            for z in 20..=22 {
                let pos = BlockPos::new(bx, 4, z);
                client.send_digging(DIG_START, pos, 2).await?;
                for _ in 0..3 {
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    client.send_player_on_ground(true).await?;
                }
                client.send_digging(DIG_FINISH, pos, 2).await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if server.world().get_block(pos) == BlockState::AIR {
                    broken += 1;
                }
            }
            handle.remove_potion_effect(uuid, 3);
            let _ = client.collect_for(Duration::from_millis(50), true).await?;
            auditor.record(
                "5C: Mining Endstone w/ Haste II + Eff III Diamond Pickaxe (3 elapsed ticks)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("broken={broken}/3"),
            );
        }

        // --- 5D: Mining Wool with Shears (plain 4t, Haste II 3t, Eff V instant-break) ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(f64::from(bx + 2) + 0.5, 4.0, 22.8, 0.0, 20.0, true),
            )
            .await?;
            let mut setbacks = 0usize;
            let mut broken = 0usize;

            // 1. Plain Shears (359): Wool(0.8) / 5.0 -> 5 ticks -> 4 elapsed ticks (200ms)
            handle.set_player_slot(uuid, 36, Some(ItemStack::new(359, 1, 0)));
            let _ = client.collect_for(Duration::from_millis(35), true).await?;
            for z in 24..=25 {
                let pos = BlockPos::new(bx + 2, 4, z);
                client.send_digging(DIG_START, pos, 2).await?;
                for _ in 0..4 {
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    client.send_player_on_ground(true).await?;
                }
                client.send_digging(DIG_FINISH, pos, 2).await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if server.world().get_block(pos) == BlockState::AIR {
                    broken += 1;
                }
            }

            // 2. Shears + Haste II: 7.0 / 24.0 = 0.2917 -> 4 ticks -> 3 elapsed ticks (150ms)
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(f64::from(bx + 2) + 0.5, 4.0, 25.5, 0.0, 20.0, true),
            )
            .await?;
            apply_potion_and_sync(&mut client, &handle, uuid, 3, 1, 200).await?;
            for z in 26..=27 {
                let pos = BlockPos::new(bx + 2, 4, z);
                client.send_digging(DIG_START, pos, 2).await?;
                for _ in 0..3 {
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    client.send_player_on_ground(true).await?;
                }
                client.send_digging(DIG_FINISH, pos, 2).await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if server.world().get_block(pos) == BlockState::AIR {
                    broken += 1;
                }
            }
            handle.remove_potion_effect(uuid, 3);

            // 3. Shears + Efficiency V: instant-break 4 consecutive Wool blocks on DIG_START!
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(f64::from(bx + 2) + 0.5, 4.0, 28.5, 0.0, 15.0, true),
            )
            .await?;
            handle.set_player_slot(
                uuid,
                36,
                Some(ItemStack::new(359, 1, 0).with_enchants(&[(32, 5)])),
            );
            let _ = client.collect_for(Duration::from_millis(35), true).await?;
            for z in 30..=33 {
                let pos = BlockPos::new(bx + 2, 4, z);
                client.send_digging(DIG_START, pos, 2).await?;
                client.send_player_on_ground(true).await?;
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                if server.world().get_block(pos) == BlockState::AIR {
                    broken += 1;
                }
            }
            auditor.record(
                "5D: Mining Wool w/ Shears (plain 4t, Haste II 3t, Eff V instant)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("broken={broken}/8"),
            );
        }

        // --- 5E: Starting dig while airborne, then landing and finishing dig ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            handle.set_player_slot(uuid, 36, Some(ItemStack::new(257, 1, 0))); // Iron Pickaxe
            let _ = client.collect_for(Duration::from_millis(35), true).await?;

            let sx = f64::from(bx + 4) + 0.5;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(sx, 4.0, 18.5, 0.0, 25.0, true),
            )
            .await?;

            let pos = BlockPos::new(bx + 4, 4, 20);
            let mut y = 4.0_f64;
            let mut vy = MC_JUMP_VY;
            let mut setbacks = 0usize;

            // Jump into air, start digging Stone on tick 2 airborne, land at tick ~12, finish grounded!
            // Vanilla Iron Pickaxe on Stone = 8 grounded ticks (7 elapsed ticks).
            // During airborne ticks progress accrues at 0.2x/tick; once landed at tick 11 (~2.0 grounded
            // ticks of progress already done), 6 more grounded ticks completes the break cleanly!
            let mut started = false;
            let mut grounded_dig_ticks = 0u32;
            for tick in 0..22 {
                if y > 4.0 || tick == 0 {
                    let next_y = y + vy;
                    let landed = tick > 0 && next_y <= 4.0 && vy < 0.0;
                    y = if landed { 4.0 } else { next_y };
                    client
                        .send_position_and_look(sx, y, 18.5, 0.0, 25.0, landed)
                        .await?;
                    if tick == 1 && !started {
                        client.send_digging(DIG_START, pos, 2).await?;
                        started = true;
                    }
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    if landed {
                        vy = 0.0;
                        grounded_dig_ticks = 1;
                    } else {
                        vy = (vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                    }
                } else {
                    client.send_player_on_ground(true).await?;
                    let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                    setbacks += sb;
                    grounded_dig_ticks += 1;
                    if grounded_dig_ticks >= 6 {
                        client.send_digging(DIG_FINISH, pos, 2).await?;
                        let (_, sb) =
                            tick_wait_and_drain(&mut client, Duration::from_millis(60)).await?;
                        setbacks += sb;
                        break;
                    }
                }
            }
            auditor.record(
                "5E: Airborne DIG_START -> land -> grounded DIG_FINISH (Stone + Iron Pick)",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!("broken={}", server.world().get_block(pos) == BlockState::AIR),
            );
        }

        // --- 5F: CancelledDigging (status=1) and immediately digging next block ---
        {
            reset_player_ac_state(&server, &v_log, uuid);
            handle.set_player_slot(uuid, 36, Some(ItemStack::new(257, 1, 0))); // Iron Pickaxe
            let _ = client.collect_for(Duration::from_millis(35), true).await?;

            let sx = f64::from(bx + 6) + 0.5;
            teleport_ground_active(
                &mut client,
                &handle,
                uuid,
                Location::new(sx, 4.0, 18.5, 0.0, 25.0, true),
            )
            .await?;

            let pos_a = BlockPos::new(bx + 6, 4, 20);
            let pos_b = BlockPos::new(bx + 6, 4, 21);
            let mut setbacks = 0usize;

            // Start digging A for 3 ticks, CANCEL A, IMMEDIATELY START B, mine 8 ticks, FINISH B!
            client.send_digging(DIG_START, pos_a, 2).await?;
            for _ in 0..3 {
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                client.send_player_on_ground(true).await?;
            }
            client.send_digging(DIG_CANCEL, pos_a, 2).await?;
            client.send_digging(DIG_START, pos_b, 2).await?;
            for _ in 0..8 {
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                client.send_player_on_ground(true).await?;
            }
            client.send_digging(DIG_FINISH, pos_b, 2).await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
            setbacks += sb;

            // Now cancel A again after 2 ticks and immediately re-start A and finish A!
            client.send_digging(DIG_START, pos_a, 2).await?;
            for _ in 0..2 {
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                client.send_player_on_ground(true).await?;
            }
            client.send_digging(DIG_CANCEL, pos_a, 2).await?;
            client.send_digging(DIG_START, pos_a, 2).await?;
            for _ in 0..8 {
                let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(52)).await?;
                setbacks += sb;
                client.send_player_on_ground(true).await?;
            }
            client.send_digging(DIG_FINISH, pos_a, 2).await?;
            let (_, sb) = tick_wait_and_drain(&mut client, Duration::from_millis(60)).await?;
            setbacks += sb;

            auditor.record(
                "5F: CancelledDigging -> immediate next block dig & re-dig",
                ver,
                &v_log,
                &[uuid],
                setbacks,
                format!(
                    "a_broken={} b_broken={}",
                    server.world().get_block(pos_a) == BlockState::AIR,
                    server.world().get_block(pos_b) == BlockState::AIR
                ),
            );
        }

        client.disconnect().await?;
    }

    server.shutdown();
    auditor.finalize_and_assert()
}
