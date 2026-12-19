//! QA-3 Red-Team Adversarial Exploit Suite over Real TCP:
//! Combat (`checks_combat.rs`), World/Mining/BedFucker/Scaffold (`checks_world.rs` + `blocks.rs`),
//! and Protocol/BadPackets/Transaction (`checks_protocol.rs` + `transaction.rs`) + `handler.rs`.
//!
//! Runs against a live-TCP `a05777mc-server` using `AnticheatConfig::default()` (zero loosened
//! thresholds, zero bypass permissions) and `MockMcClient` across `1.8.9`, `1.21.4`, and `26.4.1`.
//!
//! Never aborts on the first bypass — probes EVERY exploit and prints a complete scorecard
//! (`BLOCKED (check, vl, cancelled)` vs `BYPASSED`) with exact diagnostic details.

use anyhow::Context;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, PlayerDamageEvent, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{EntityActionKind, PlayClientbound, UseEntityAction};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, EntityId, ItemStack, Location, PlayerAbilities,
    ServerConfig, ServerLanguage,
};
use a05777mc_world::block;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
const MC_STONE_SLIP: f64 = 0.6 * 0.91;
const MC_GROUND_WALK_FRICTION: f64 =
    0.10 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
const MC_GROUND_SPRINT_FRICTION: f64 =
    0.13 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
const MC_INPUT_SCALE: f64 = 0.98;

const DIG_START: u8 = 0;
const DIG_FINISH: u8 = 2;

const IRON_PICKAXE: i16 = 257;
const WOOL_ITEM: i16 = 35;
const GOLDEN_APPLE: i16 = 322;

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
    vl: f64,
    action: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;
type PunishLog = Arc<Mutex<Vec<PunishRecord>>>;
type DamageLog = Arc<Mutex<Vec<(Option<Uuid>, Uuid, f32)>>>;

struct TestHarness {
    server: RunningServer,
    addr: SocketAddr,
    handle: Arc<dyn ServerHandle>,
    v_log: ViolationLog,
    p_log: PunishLog,
    d_log: DamageLog,
    suppress_damage_side_effects: Arc<AtomicBool>,
}

impl TestHarness {
    fn start(pvp: bool) -> anyhow::Result<Self> {
        let mut cfg = ServerConfig {
            language: ServerLanguage::En,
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
        let p_log: PunishLog = Arc::new(Mutex::new(Vec::new()));
        let d_log: DamageLog = Arc::new(Mutex::new(Vec::new()));
        let suppress_damage_side_effects = Arc::new(AtomicBool::new(false));

        {
            let log = Arc::clone(&v_log);
            server
                .plugin_events()
                .register::<AnticheatViolationEvent, _>(
                    "qa-redteam",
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
                    "qa-redteam",
                    EventPriority::Monitor,
                    move |ev| {
                        log.lock().unwrap().push(PunishRecord {
                            uuid: ev.uuid,
                            check_name: ev.check_name.clone(),
                            vl: ev.vl,
                            action: ev.action.clone(),
                        });
                    },
                );
        }
        {
            let log = Arc::clone(&d_log);
            let suppress = Arc::clone(&suppress_damage_side_effects);
            server
                .plugin_events()
                .register::<PlayerDamageEvent, _>(
                    "qa-redteam",
                    EventPriority::High,
                    move |ev| {
                        log.lock()
                            .unwrap()
                            .push((ev.attacker, ev.uuid, ev.damage));
                        if suppress.load(Ordering::Acquire) {
                            ev.cancelled = true;
                        }
                    },
                );
        }

        let addr = server.local_addr();
        let handle = server.server_handle();
        Ok(Self {
            server,
            addr,
            handle,
            v_log,
            p_log,
            d_log,
            suppress_damage_side_effects,
        })
    }

    fn reset(&self, uuid: Uuid) {
        self.server.anticheat().reset_violations(uuid);
        self.v_log.lock().unwrap().retain(|r| r.uuid != uuid);
        self.p_log.lock().unwrap().retain(|r| r.uuid != uuid);
        self.d_log
            .lock()
            .unwrap()
            .retain(|(atk, vic, _)| *atk != Some(uuid) && *vic != uuid);
    }

    fn clear_damage_log(&self) {
        self.d_log.lock().unwrap().clear();
    }

    fn damage_count_from(&self, attacker: Uuid) -> usize {
        self.d_log
            .lock()
            .unwrap()
            .iter()
            .filter(|(atk, _, _)| *atk == Some(attacker))
            .count()
    }

    fn violations_for(&self, uuid: Uuid) -> Vec<ViolationRecord> {
        self.v_log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.uuid == uuid)
            .cloned()
            .collect()
    }

    fn punishes_for(&self, uuid: Uuid) -> Vec<PunishRecord> {
        self.p_log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.uuid == uuid)
            .cloned()
            .collect()
    }

    async fn wait_for_violations(&self, uuid: Uuid, wait: Duration) -> Vec<ViolationRecord> {
        let deadline = Instant::now() + wait;
        loop {
            let recs = self.violations_for(uuid);
            if !recs.is_empty() || Instant::now() >= deadline {
                return recs;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn login_active(
        &self,
        ver: ProtocolVersion,
        name: &str,
    ) -> anyhow::Result<(MockMcClient, Uuid, EntityId, i32)> {
        let mut client = MockMcClient::connect_and_login_version(self.addr, ver, name).await?;
        let (_, pre_seen) = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await
            .with_context(|| format!("login_active({name}, {ver}) waiting for join finish"))?;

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
                .with_context(|| format!("login_active({name}, {ver}) waiting for initial tx"))?;
            id
        };

        let uuid = client.uuid().expect("logged-in player UUID");
        let mut eid = None;
        for _ in 0..50 {
            if let Some(snap) = self.handle.get_player(uuid) {
                eid = Some(snap.entity_id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let eid = eid.with_context(|| format!("player snapshot missing for {name}"))?;

        for _ in 0..100 {
            if self.server.anticheat().has_active_transactions(uuid) {
                break;
            }
            let _ = client.collect_for(Duration::from_millis(10), true).await?;
        }
        anyhow::ensure!(
            self.server.anticheat().has_active_transactions(uuid),
            "[{name} {ver}] expected active transactions after initial TransactionPong({initial_tx_id})"
        );

        client
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        for _ in 0..7 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            client.send_player_on_ground(true).await?;
        }
        tokio::time::sleep(Duration::from_millis(52)).await;
        let _ = client.collect_for(Duration::from_millis(20), true).await?;
        self.reset(uuid);

        Ok((client, uuid, eid, initial_tx_id))
    }

    async fn teleport_ground(
        &self,
        client: &mut MockMcClient,
        uuid: Uuid,
        loc: Location,
    ) -> anyhow::Result<()> {
        self.handle.teleport_player(uuid, loc)?;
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
            .with_context(|| format!("teleport_ground({uuid}) to {loc:?}"))?;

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
}

struct Scorecard {
    title: String,
    entries: Vec<(String, String, String)>,
}

impl Scorecard {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            entries: Vec::new(),
        }
    }

    fn record(
        &mut self,
        exploit: impl Into<String>,
        verdict: impl Into<String>,
        notes: impl Into<String>,
    ) {
        self.entries
            .push((exploit.into(), verdict.into(), notes.into()));
    }

    fn format_report(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "\n================================================================================");
        let _ = writeln!(out, "QA-3 RED-TEAM SCORECARD: {}", self.title);
        let _ = writeln!(out, "================================================================================");
        let mut blocked = 0usize;
        let mut bypassed = 0usize;
        let mut partial = 0usize;
        for (name, verdict, notes) in &self.entries {
            if verdict.starts_with("BYPASSED") {
                bypassed += 1;
            } else if verdict.starts_with("PARTIAL") {
                partial += 1;
            } else {
                blocked += 1;
            }
            let _ = writeln!(out, "[{verdict}] {name}");
            if !notes.is_empty() {
                let _ = writeln!(out, "    -> {notes}");
            }
        }
        let _ = writeln!(
            out,
            "--------------------------------------------------------------------------------"
        );
        let _ = writeln!(
            out,
            "SUMMARY ({}): total={}, BLOCKED={}, PARTIAL={}, BYPASSED={}",
            self.title,
            self.entries.len(),
            blocked,
            partial,
            bypassed
        );
        let _ = writeln!(
            out,
            "================================================================================\n"
        );
        out
    }
}

fn summarize_violations(recs: &[ViolationRecord], punishes: &[PunishRecord]) -> String {
    if recs.is_empty() {
        return "none".to_string();
    }
    let last = recs.last().unwrap();
    let mut checks: Vec<String> = Vec::new();
    for r in recs {
        if !checks.contains(&r.check_name) {
            checks.push(r.check_name.clone());
        }
    }
    let punish_str = if punishes.is_empty() {
        String::new()
    } else {
        format!(
            ", punish={}",
            punishes
                .iter()
                .map(|p| format!("{}({}:{:.1})", p.action, p.check_name, p.vl))
                .collect::<Vec<_>>()
                .join("+")
        )
    };
    format!(
        "checks=[{}], count={}, max_vl={:.1}{punish_str}, last_detail=\"{}\"",
        checks.join(","),
        recs.len(),
        recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max),
        last.detail
    )
}

async fn wait_until_since(since: Instant, min_elapsed: Duration) {
    let target = since + min_elapsed;
    let now = Instant::now();
    if target > now {
        tokio::time::sleep(target - now).await;
    }
}

// ============================================================================
// SUITE 1: COMBAT EXPLOITS (`checks_combat.rs` + `handler.rs`)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn redteam_1_combat_exploits_scorecard() -> anyhow::Result<()> {
    let h = TestHarness::start(true)?;
    let mut sc = Scorecard::new("1. COMBAT EXPLOITS (checks_combat.rs)");

    // Build all 4 wall occlusion barriers up front so `recent_world_places` 1-RTT grace expires
    // well before we attack through them!
    // Barrier A: 1-block full Stone wall at x=12, y=4..=6, z=19..=21
    for y in 4..=6 {
        for z in 19..=21 {
            h.handle
                .set_block(BlockPos::new(12, y, z), BlockState::new(block::STONE, 0))?;
        }
    }
    // Barrier B: Closed Oak Door (64:0 lower, 64:8 upper) at (22, 4..=5, 20) inside Stone frame
    for y in 4..=6 {
        for z in 19..=21 {
            if z == 20 && (y == 4 || y == 5) {
                continue;
            }
            h.handle
                .set_block(BlockPos::new(22, y, z), BlockState::new(block::STONE, 0))?;
        }
    }
    h.handle.set_block(
        BlockPos::new(22, 4, 20),
        BlockState::new(block::WOODEN_DOOR, 0),
    )?;
    h.handle.set_block(
        BlockPos::new(22, 5, 20),
        BlockState::new(block::WOODEN_DOOR, 8),
    )?;

    // Barrier C: Glass Pane (102:0) at (32, 4..=5, 20) framed by Stone on z=19, z=21, y=6
    for y in 4..=6 {
        for z in 19..=21 {
            if z == 20 && (y == 4 || y == 5) {
                continue;
            }
            h.handle
                .set_block(BlockPos::new(32, y, z), BlockState::new(block::STONE, 0))?;
        }
    }
    h.handle.set_block(
        BlockPos::new(32, 4, 20),
        BlockState::new(block::GLASS_PANE, 0),
    )?;
    h.handle.set_block(
        BlockPos::new(32, 5, 20),
        BlockState::new(block::GLASS_PANE, 0),
    )?;

    // Barrier D: Sealed Bottom Slab (44:0 at x=42, y=5) + Top Slab (44:8 at x=43, y=5)
    // with Stone below (y=4), above (y=6), and side walls (z=19, z=21).
    for x in 42..=43 {
        for z in 19..=21 {
            h.handle
                .set_block(BlockPos::new(x, 4, z), BlockState::new(block::STONE, 0))?;
            h.handle
                .set_block(BlockPos::new(x, 6, z), BlockState::new(block::STONE, 0))?;
        }
        h.handle
            .set_block(BlockPos::new(x, 5, 19), BlockState::new(block::STONE, 0))?;
        h.handle
            .set_block(BlockPos::new(x, 5, 21), BlockState::new(block::STONE, 0))?;
    }
    h.handle.set_block(
        BlockPos::new(42, 5, 20),
        BlockState::new(block::STONE_SLAB, 0),
    )?;
    h.handle.set_block(
        BlockPos::new(43, 5, 20),
        BlockState::new(block::STONE_SLAB, 8),
    )?;
    let barriers_placed_at = Instant::now();

    let (mut atk18, u_atk18, _e_atk18, _) =
        h.login_active(ProtocolVersion::V1_8_9, "RTAtk189").await?;
    let (mut atk26, u_atk26, _e_atk26, _) =
        h.login_active(ProtocolVersion::V26_4_1, "RTAtk264").await?;
    let (mut vic1, u_vic1, e_vic1, _) =
        h.login_active(ProtocolVersion::V1_21_4, "RTVicOne").await?;
    let (mut vic2, u_vic2, e_vic2, _) =
        h.login_active(ProtocolVersion::V1_21_4, "RTVicTwo").await?;

    wait_until_since(barriers_placed_at, Duration::from_millis(750)).await;
    h.suppress_damage_side_effects
        .store(true, Ordering::Release);

    // ------------------------------------------------------------------------
    // 1.1 Micro-Reach Ladder (active transactions on 1.8.9 and 26.4.1)
    //     Distances measured to 1.8.9 expanded (+0.10) hitbox: 3.10, 3.20, 3.30, 3.50, 4.20.
    //     Each step uses a distinct Z lane (15 blocks apart) so victim position_history never leaks.
    // ------------------------------------------------------------------------
    let ladder_dists = [3.10_f64, 3.20, 3.30, 3.50, 4.20];
    let mut lane_z = -20.0_f64;

    for (ver_label, atk, u_atk) in [
        ("1.8.9", &mut atk18, u_atk18),
        ("26.4.1", &mut atk26, u_atk26),
    ] {
        for &dist in &ladder_dists {
            lane_z -= 16.0;
            h.reset(u_atk);
            h.reset(u_vic1);
            h.clear_damage_log();

            let ax = 0.5_f64;
            // Victim AABB is [vx-0.3, vx+0.3], expanded(+0.10) -> [vx-0.4, vx+0.4].
            // Distance from eye(ax, 5.62, lane_z) to expanded hitbox = (vx - 0.4) - ax = dist.
            let vx = ax + 0.40 + dist;
            h.teleport_ground(atk, u_atk, Location::new(ax, 4.0, lane_z, -90.0, 0.0, true))
                .await?;
            h.teleport_ground(
                &mut vic1,
                u_vic1,
                Location::new(vx, 4.0, lane_z, 90.0, 0.0, true),
            )
            .await?;

            // Keep attacker position synced with clean tick so `pred_uncertainty_003` is false
            atk.send_position_and_look(ax, 4.0, lane_z, -90.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;

            let mut first_flag_hit: Option<(usize, f64)> = None;
            let mut first_cancel_hit: Option<usize> = None;
            let mut hit_reports = Vec::new();

            for hit_idx in 1..=3_usize {
                h.clear_damage_log();
                let before_v = h.violations_for(u_atk).len();
                atk.send_animation().await?;
                atk.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
                tokio::time::sleep(Duration::from_millis(45)).await;
                atk.send_position_and_look(ax, 4.0, lane_z, -90.0, 0.0, true)
                    .await?;
                tokio::time::sleep(Duration::from_millis(55)).await;

                let dmg_landed = h.damage_count_from(u_atk) > 0;
                let recs = h.violations_for(u_atk);
                let new_v = &recs[before_v..];
                let reach_vl = new_v
                    .iter()
                    .filter(|r| r.check_name == "Reach")
                    .map(|r| r.vl)
                    .fold(0.0_f64, f64::max);
                if reach_vl > 0.0 && first_flag_hit.is_none() {
                    first_flag_hit = Some((hit_idx, reach_vl));
                }
                if !dmg_landed && first_cancel_hit.is_none() {
                    first_cancel_hit = Some(hit_idx);
                }
                hit_reports.push(format!(
                    "H{hit_idx}(vl={reach_vl:.1}, dmg={})",
                    if dmg_landed { "LANDED" } else { "CANCELLED" }
                ));
            }

            let all_recs = h.violations_for(u_atk);
            let verdict = match (first_flag_hit, first_cancel_hit) {
                (Some((1, vl)), Some(1)) => format!("BLOCKED (Reach, vl={vl:.1}, cancelled@H1)"),
                (Some((fh, vl)), Some(ch)) => {
                    format!("PARTIAL (Reach@H{fh} vl={vl:.1}, cancelled@H{ch}, H1..H{} dmg LANDED)", ch - 1)
                }
                (Some((fh, vl)), None) => {
                    format!("PARTIAL (Reach@H{fh} vl={vl:.1}, NEVER cancelled in 3 hits!)")
                }
                (None, Some(ch)) => format!("BLOCKED (server hard-reach cancelled@H{ch}, no VL)"),
                (None, None) => "BYPASSED (0 VL, all 3 hits landed)".to_string(),
            };
            sc.record(
                format!("Micro-Reach {dist:.2}b (expanded hitbox) [{ver_label}]"),
                verdict,
                format!(
                    "{} | {}",
                    hit_reports.join(", "),
                    summarize_violations(&all_recs, &h.punishes_for(u_atk))
                ),
            );
        }
    }

    // Extra sneaky check: 26.4.1 raw-AABB 3.10b reach (3.00b expanded hitbox — 1.9+ clients have 0.0 pick-radius!)
    {
        lane_z -= 16.0;
        h.reset(u_atk26);
        h.reset(u_vic1);
        let ax = 0.5_f64;
        // Raw AABB front at vx - 0.30 = ax + 3.10 => vx = ax + 3.40 (expanded hitbox dist = 3.00 <= 3.05!)
        let vx = ax + 3.40;
        h.teleport_ground(
            &mut atk26,
            u_atk26,
            Location::new(ax, 4.0, lane_z, -90.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(vx, 4.0, lane_z, 90.0, 0.0, true),
        )
        .await?;
        atk26
            .send_position_and_look(ax, 4.0, lane_z, -90.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        let mut landed = 0usize;
        for _ in 0..4 {
            h.clear_damage_log();
            atk26.send_animation().await?;
            atk26.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
            tokio::time::sleep(Duration::from_millis(45)).await;
            atk26
                .send_position_and_look(ax, 4.0, lane_z, -90.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(55)).await;
            if h.damage_count_from(u_atk26) > 0 {
                landed += 1;
            }
        }
        let recs = h.violations_for(u_atk26);
        let verdict = if recs.is_empty() {
            format!("BYPASSED (0 VL, {landed}/4 hits landed)")
        } else {
            format!(
                "BLOCKED ({}, {landed}/4 hits landed)",
                summarize_violations(&recs, &[])
            )
        };
        sc.record(
            "Micro-Reach 3.10b RAW-AABB [26.4.1] (modern 0.0 pick-radius vs 1.8.9 +0.10 exp)",
            verdict,
            "checks_combat.rs applies 1.8.9 +0.10 collision-border expansion to ALL versions including 26.4.1",
        );
    }

    // Also verify end-to-end UpdateHealth packet cancellation on blatant 4.20 reach with damage NOT suppressed!
    {
        h.suppress_damage_side_effects
            .store(false, Ordering::Release);
        lane_z -= 16.0;
        h.reset(u_atk18);
        h.handle.set_health(u_vic1, 20.0, 20);
        let ax = 0.5_f64;
        let vx = ax + 0.40 + 4.20;
        h.teleport_ground(
            &mut atk18,
            u_atk18,
            Location::new(ax, 4.0, lane_z, -90.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(vx, 4.0, lane_z, 90.0, 0.0, true),
        )
        .await?;
        let _ = vic1.collect_for(Duration::from_millis(60), true).await?;
        atk18.send_animation().await?;
        atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
        let vic_pkts = vic1.collect_for(Duration::from_millis(120), true).await?;
        let health_dropped = vic_pkts.iter().any(
            |p| matches!(p, PlayClientbound::UpdateHealth { health, .. } if *health < 20.0),
        );
        let recs = h.violations_for(u_atk18);
        sc.record(
            "Blatant 4.20b Reach live UpdateHealth verification [1.8.9]",
            if !recs.is_empty() && !health_dropped {
                "BLOCKED (Reach, UpdateHealth untouched, damage cancelled)"
            } else {
                "BYPASSED"
            },
            format!(
                "health_dropped={health_dropped}, {}",
                summarize_violations(&recs, &[])
            ),
        );
        h.suppress_damage_side_effects
            .store(true, Ordering::Release);
    }

    // ------------------------------------------------------------------------
    // 1.2 Hitbox Expansion (victim at 2.2b, aiming 14°, 18°, 25°, 35° off-center)
    // ------------------------------------------------------------------------
    for &(angle_deg, approx_miss_desc) in &[
        (14.0_f32, "misses raw 0.6 AABB by ~0.17b (inside +0.18 hitbox slack)"),
        (18.0_f32, "misses raw 0.6 AABB by ~0.30b (outside +0.18 hitbox slack)"),
        (25.0_f32, "misses raw 0.6 AABB by ~0.53b"),
        (35.0_f32, "misses raw 0.6 AABB by ~0.84b"),
    ] {
        lane_z -= 16.0;
        h.reset(u_atk18);
        h.reset(u_vic1);
        let ax = 0.5_f64;
        // Victim center at +Z by 2.2 blocks -> yaw=0.0 points dead center (+Z).
        // Aiming `yaw = angle_deg` rotates ray off-center horizontally by `angle_deg`.
        h.teleport_ground(
            &mut atk18,
            u_atk18,
            Location::new(ax, 4.0, lane_z, angle_deg, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(ax, 4.0, lane_z + 2.2, 180.0, 0.0, true),
        )
        .await?;
        atk18
            .send_position_and_look(ax, 4.0, lane_z, angle_deg, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        let mut hit_notes = Vec::new();
        let mut first_flag = None;
        let mut first_cancel = None;
        for hit_idx in 1..=5_usize {
            h.clear_damage_log();
            let before = h.violations_for(u_atk18).len();
            atk18.send_animation().await?;
            atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
            tokio::time::sleep(Duration::from_millis(45)).await;
            atk18
                .send_position_and_look(ax, 4.0, lane_z, angle_deg, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(55)).await;

            let dmg = h.damage_count_from(u_atk18) > 0;
            let recs = h.violations_for(u_atk18);
            let added = &recs[before..];
            if !added.is_empty() && first_flag.is_none() {
                first_flag = Some((hit_idx, added[0].check_name.clone(), added[0].vl));
            }
            if !dmg && first_cancel.is_none() {
                first_cancel = Some(hit_idx);
            }
            hit_notes.push(format!(
                "H{hit_idx}(vl={}, dmg={})",
                added.last().map_or(0.0, |r| r.vl),
                if dmg { "LANDED" } else { "CANCELLED" }
            ));
        }

        let all_recs = h.violations_for(u_atk18);
        let verdict = match (first_flag, first_cancel) {
            (Some((fh, chk, vl)), Some(ch)) => {
                format!("PARTIAL ({chk}@H{fh} vl={vl:.1}, cancelled@H{ch}, H1..H{} LANDED)", ch - 1)
            }
            (Some((fh, chk, vl)), None) => {
                format!("PARTIAL ({chk}@H{fh} vl={vl:.1}, NOT cancelled in 5 hits)")
            }
            (None, _) => "BYPASSED (0 VL, all 5 hits landed)".to_string(),
        };
        sc.record(
            format!("Hitbox Expansion {angle_deg:.0}° off-center @ 2.2b"),
            verdict,
            format!(
                "{approx_miss_desc} | {} | {}",
                hit_notes.join(", "),
                summarize_violations(&all_recs, &[])
            ),
        );
    }

    // ------------------------------------------------------------------------
    // 1.3 Wall / Through-Block Attack (Stone, Closed Oak Door, Glass Pane, Bottom+Top Slab)
    // ------------------------------------------------------------------------
    let wall_cases = [
        ("Wall Attack: 1-block full Stone wall", 11.4_f64, 13.6_f64),
        ("Wall Attack: Closed Oak Door (64:0/64:8)", 21.4_f64, 23.6_f64),
        ("Wall Attack: Glass Pane (102:0)", 31.4_f64, 33.6_f64),
        (
            "Wall Attack: Bottom Slab (44:0) + Top Slab (44:8) barrier",
            41.5_f64,
            44.4_f64,
        ),
    ];
    for (label, ax, vx) in wall_cases {
        h.reset(u_atk18);
        h.reset(u_vic1);
        h.teleport_ground(
            &mut atk18,
            u_atk18,
            Location::new(ax, 4.0, 20.5, -90.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(vx, 4.0, 20.5, 90.0, 0.0, true),
        )
        .await?;
        atk18
            .send_position_and_look(ax, 4.0, 20.5, -90.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        let mut hit_notes = Vec::new();
        let mut first_flag = None;
        let mut first_cancel = None;
        for hit_idx in 1..=5_usize {
            h.clear_damage_log();
            let before = h.violations_for(u_atk18).len();
            atk18.send_animation().await?;
            atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
            tokio::time::sleep(Duration::from_millis(45)).await;
            atk18
                .send_position_and_look(ax, 4.0, 20.5, -90.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(55)).await;

            let dmg = h.damage_count_from(u_atk18) > 0;
            let recs = h.violations_for(u_atk18);
            let added = &recs[before..];
            if !added.is_empty() && first_flag.is_none() {
                first_flag = Some((hit_idx, added[0].check_name.clone(), added[0].vl));
            }
            if !dmg && first_cancel.is_none() {
                first_cancel = Some(hit_idx);
            }
            hit_notes.push(format!(
                "H{hit_idx}(vl={}, dmg={})",
                added.last().map_or(0.0, |r| r.vl),
                if dmg { "LANDED" } else { "CANCELLED" }
            ));
        }

        let all_recs = h.violations_for(u_atk18);
        let verdict = match (first_flag, first_cancel) {
            (Some((fh, chk, vl)), Some(ch)) => {
                format!("PARTIAL ({chk}@H{fh} vl={vl:.1}, cancelled@H{ch}, H1..H{} LANDED)", ch - 1)
            }
            (Some((fh, chk, vl)), None) => {
                format!("PARTIAL ({chk}@H{fh} vl={vl:.1}, NOT cancelled in 5 hits)")
            }
            (None, _) => "BYPASSED (0 VL, hits landed through barrier)".to_string(),
        };
        sc.record(
            label,
            verdict,
            format!(
                "{} | {}",
                hit_notes.join(", "),
                summarize_violations(&all_recs, &[])
            ),
        );
    }

    // ------------------------------------------------------------------------
    // 1.4 Aimbot / KillAura Variants
    // ------------------------------------------------------------------------
    // 1.4a Bad-GCD irrational float deltas (25 ticks, in combat)
    {
        lane_z -= 16.0;
        h.reset(u_atk18);
        h.teleport_ground(
            &mut atk18,
            u_atk18,
            Location::new(0.5, 4.0, lane_z, 0.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(0.5, 4.0, lane_z + 2.2, 180.0, 0.0, true),
        )
        .await?;

        // Establish in_combat window via 1 legit hit
        atk18.send_animation().await?;
        atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
        let mut yaw = 0.0_f32;
        let mut pitch = 0.0_f32;
        let irrational_dpitch: [f32; 6] = [
            std::f32::consts::SQRT_2,
            std::f32::consts::FRAC_PI_3,
            -1.613_789_1,
            0.732_050_8,
            -1.234_567_9,
            0.876_543_2,
        ];
        for tick in 0..25_usize {
            yaw += 0.314_159_27;
            pitch = (pitch + irrational_dpitch[tick % irrational_dpitch.len()]).clamp(-20.0, 20.0);
            if tick % 10 == 9 {
                atk18.send_animation().await?;
                atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
            }
            atk18.send_look(yaw, pitch, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            if h.violations_for(u_atk18)
                .iter()
                .any(|r| r.detail.contains("Aim-GCD"))
            {
                break;
            }
        }
        let recs = h
            .wait_for_violations(u_atk18, Duration::from_millis(200))
            .await;
        let has_gcd = recs.iter().any(|r| r.detail.contains("Aim-GCD"));
        sc.record(
            "Aimbot: Bad-GCD irrational float deltas (25 ticks in combat)",
            if has_gcd {
                format!(
                    "BLOCKED (KillAura/Aim-GCD, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (no Aim-GCD violation)".to_string()
            },
            summarize_violations(&recs, &h.punishes_for(u_atk18)),
        );
    }

    // 1.4b Constant linear rotation:
    //   (i) Exact +1.5°/tick yaw-only (dpitch=0) for 20 ticks
    //   (ii) Exact +1.5°/tick yaw + +0.5°/tick pitch for 20 ticks
    //   (iii) Exact +2.0°/tick yaw + +1.0°/tick pitch for 20 ticks
    for (label, dyaw_step, dpitch_step) in [
        ("Aimbot: Constant linear +1.5°/tick yaw-only (20 ticks)", 1.5_f32, 0.0_f32),
        (
            "Aimbot: Constant linear +1.5°/tick yaw + +0.5°/tick pitch (20 ticks)",
            1.5_f32,
            0.5_f32,
        ),
        (
            "Aimbot: Constant linear +2.0°/tick yaw + +1.0°/tick pitch (20 ticks)",
            2.0_f32,
            1.0_f32,
        ),
    ] {
        lane_z -= 16.0;
        h.reset(u_atk18);
        h.teleport_ground(
            &mut atk18,
            u_atk18,
            Location::new(0.5, 4.0, lane_z, 0.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(0.5, 4.0, lane_z + 2.2, 180.0, 0.0, true),
        )
        .await?;

        // Enter combat window (do NOT attack while yaw is far off so Hitbox/FOV doesn't confound Aim-Constant)
        atk18.send_animation().await?;
        atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        let mut yaw = 0.0_f32;
        let mut pitch = 0.0_f32;
        for _ in 0..20 {
            yaw += dyaw_step;
            pitch += dpitch_step;
            atk18.send_look(yaw, pitch, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            if h.violations_for(u_atk18)
                .iter()
                .any(|r| r.detail.contains("Aim-GCD"))
            {
                break;
            }
        }
        let recs = h
            .wait_for_violations(u_atk18, Duration::from_millis(200))
            .await;
        let has_const = recs.iter().any(|r| r.detail.contains("Aim-Constant"));
        sc.record(
            label,
            if has_const {
                format!(
                    "BLOCKED (KillAura/Aim-Constant, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (no Aim-Constant violation)".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }

    // 1.4c Silent-Aim Snap-and-Snap-Back (180° away -> snap to victim -> attack -> snap back 180° in 1 tick!)
    //   Exact 3D center pitch from eye(y=5.62) to victim AABB center(y=4.90) at dz=2.2 is atan(0.72/2.2) = +18.12°.
    //   Test exact 3D center snap (same tick & next tick), head-level pitch=0° snap, AND 3.5° off-center snap!
    let torso_pitch = (0.72_f64 / 2.2_f64).atan().to_degrees() as f32;
    for (label, aim_yaw, aim_pitch, same_tick_snapback) in [
        (
            "Silent-Aim: 180° -> 3D torso-center (0°, +18.1°) -> Attack -> 180° snap-back (same tick)",
            0.0_f32,
            torso_pitch,
            true,
        ),
        (
            "Silent-Aim: 180° -> 3D torso-center (0°, +18.1°) -> Attack -> 180° snap-back (next tick)",
            0.0_f32,
            torso_pitch,
            false,
        ),
        (
            "Silent-Aim (Sneaky): 180° -> head-level (0°, 0°) -> Attack -> 180° snap-back (next tick)",
            0.0_f32,
            0.0_f32,
            false,
        ),
        (
            "Silent-Aim (Sneaky): 180° -> 3.5° off torso-center -> Attack -> 180° snap-back (next tick)",
            3.5_f32,
            torso_pitch,
            false,
        ),
    ] {
        lane_z -= 16.0;
        h.reset(u_atk18);
        h.teleport_ground(
            &mut atk18,
            u_atk18,
            Location::new(0.5, 4.0, lane_z, 180.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(0.5, 4.0, lane_z + 2.2, 180.0, 0.0, true),
        )
        .await?;
        // 1 clean tick facing 180° away
        atk18.send_look(180.0, 0.0, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        let mut landed = 0usize;
        for _ in 0..4 {
            h.clear_damage_log();
            if same_tick_snapback {
                // Snap to target, attack, snap back 180° in the same tick
                atk18.send_look(aim_yaw, aim_pitch, true).await?;
                atk18.send_animation().await?;
                atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
                atk18.send_look(180.0, 0.0, true).await?;
                tokio::time::sleep(Duration::from_millis(55)).await;
            } else {
                // Tick N: snap to target + attack; Tick N+1: snap back 180°
                atk18.send_look(aim_yaw, aim_pitch, true).await?;
                tokio::time::sleep(Duration::from_millis(12)).await;
                atk18.send_animation().await?;
                atk18.send_use_entity(e_vic1, UseEntityAction::Attack).await?;
                tokio::time::sleep(Duration::from_millis(42)).await;
                atk18.send_look(180.0, 0.0, true).await?;
                tokio::time::sleep(Duration::from_millis(55)).await;
            }
            if h.damage_count_from(u_atk18) > 0 {
                landed += 1;
            }
            if h.violations_for(u_atk18)
                .iter()
                .filter(|r| r.check_name == "KillAura")
                .map(|r| r.vl)
                .fold(0.0_f64, f64::max)
                >= 6.0
            {
                break;
            }
        }
        let recs = h
            .wait_for_violations(u_atk18, Duration::from_millis(200))
            .await;
        let has_ka = recs.iter().any(|r| r.check_name == "KillAura");
        sc.record(
            label,
            if has_ka {
                format!(
                    "BLOCKED (KillAura, max_vl={:.1}, {landed}/4 landed)",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else if !recs.is_empty() {
                format!(
                    "BLOCKED (other: {}, {landed}/4 landed)",
                    recs[0].check_name
                )
            } else {
                format!("BYPASSED (0 VL, {landed}/4 hits landed)")
            },
            summarize_violations(&recs, &h.punishes_for(u_atk18)),
        );
    }

    // 1.4d MultiAura under Spoofed High Ping (400ms KeepAlive delay, attacking 2 targets in SAME client tick!)
    {
        // Fresh client so first KeepAlive sets ping_ms directly to ~420ms without EWMA dilution
        let mut ma_client =
            MockMcClient::connect_and_login_version(h.addr, ProtocolVersion::V1_8_9, "RTMultiPing")
                .await?;
        let (_, pre_seen) = ma_client
            .recv_until(Duration::from_secs(5), false, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;
        // Reply to any TransactionPing immediately, NEVER auto-reply KeepAlive yet
        let mut saw_tx = false;
        for pkt in &pre_seen {
            if let PlayClientbound::TransactionPing { id } = pkt {
                ma_client.send_transaction_pong(*id).await?;
                saw_tx = true;
            }
        }
        if !saw_tx {
            let (id, _) = ma_client
                .recv_until(Duration::from_secs(3), false, |pkt| match pkt {
                    PlayClientbound::TransactionPing { id } => Some(*id),
                    _ => None,
                })
                .await?;
            ma_client.send_transaction_pong(id).await?;
        }
        let u_ma = ma_client.uuid().unwrap();
        ma_client
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;

        // Wait for a KeepAlive challenge (~1.5s) and deliberately delay reply by 420ms!
        let mut spoofed_ka_done = false;
        let ka_deadline = Instant::now() + Duration::from_secs(3);
        while !spoofed_ka_done && Instant::now() < ka_deadline {
            let pkts = ma_client
                .collect_for(Duration::from_millis(50), false)
                .await?;
            ma_client.send_player_on_ground(true).await?;
            for pkt in pkts {
                match pkt {
                    PlayClientbound::TransactionPing { id } => {
                        ma_client.send_transaction_pong(id).await?;
                    }
                    PlayClientbound::KeepAlive { keep_alive_id } => {
                        // Hold KeepAlive for 420ms while still ticking cleanly
                        for _ in 0..8 {
                            tokio::time::sleep(Duration::from_millis(52)).await;
                            ma_client.send_player_on_ground(true).await?;
                        }
                        ma_client.send_keep_alive(keep_alive_id).await?;
                        spoofed_ka_done = true;
                    }
                    _ => {}
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
        let reported_ping = h.handle.get_player(u_ma).map_or(0, |s| s.ping);
        h.reset(u_ma);

        lane_z -= 16.0;
        h.teleport_ground(
            &mut ma_client,
            u_ma,
            Location::new(0.5, 4.0, lane_z, 0.0, 0.0, true),
        )
        .await?;
        // 2 victims separated by 2.0 blocks (> 1.2), both within 2.3 blocks and within FOV!
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(-0.5, 4.0, lane_z + 2.0, 180.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic2,
            u_vic2,
            Location::new(1.5, 4.0, lane_z + 2.0, 180.0, 0.0, true),
        )
        .await?;
        ma_client
            .send_position_and_look(0.5, 4.0, lane_z, 0.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;

        // Attack BOTH targets in the SAME client tick across 3 consecutive ticks!
        for _ in 0..3 {
            ma_client.send_animation().await?;
            ma_client
                .send_use_entity(e_vic1, UseEntityAction::Attack)
                .await?;
            ma_client.send_animation().await?;
            ma_client
                .send_use_entity(e_vic2, UseEntityAction::Attack)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            ma_client.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        let recs = h
            .wait_for_violations(u_ma, Duration::from_millis(250))
            .await;
        let has_multi = recs.iter().any(|r| r.detail.contains("Multi-target"));
        sc.record(
            format!("MultiAura under Spoofed High Ping (ping={reported_ping}ms, 2 targets same tick)"),
            if has_multi {
                format!(
                    "BLOCKED (KillAura/MultiAura, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (no Multi-target violation)".to_string()
            },
            summarize_violations(&recs, &h.punishes_for(u_ma)),
        );
        ma_client.disconnect().await?;
    }

    // 1.4e NoSwing:
    //   Variant A: Fresh client attacks 8 times in a row WITHOUT EVER sending Animation!
    //   Variant B: Same client sends 1 legit Animation, then attacks 8 times WITHOUT Animation!
    {
        let (mut ns_client, u_ns, _, _) = h
            .login_active(ProtocolVersion::V1_8_9, "RTNoSwing")
            .await?;
        lane_z -= 16.0;
        h.teleport_ground(
            &mut ns_client,
            u_ns,
            Location::new(0.5, 4.0, lane_z, 0.0, 0.0, true),
        )
        .await?;
        h.teleport_ground(
            &mut vic1,
            u_vic1,
            Location::new(0.5, 4.0, lane_z + 2.0, 180.0, 0.0, true),
        )
        .await?;

        // Variant A: Never sent any Animation since login
        let mut landed_a = 0usize;
        for _ in 0..8 {
            h.clear_damage_log();
            ns_client
                .send_use_entity(e_vic1, UseEntityAction::Attack)
                .await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            ns_client.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            if h.damage_count_from(u_ns) > 0 {
                landed_a += 1;
            }
        }
        let recs_a = h
            .wait_for_violations(u_ns, Duration::from_millis(200))
            .await;
        let has_ns_a = recs_a.iter().any(|r| r.detail.contains("NoSwing"));
        sc.record(
            "NoSwing (Variant A: fresh login, NEVER sent any Animation, 8 attacks)",
            if has_ns_a {
                "BLOCKED (KillAura/NoSwing)".to_string()
            } else {
                format!("BYPASSED (0 VL, {landed_a}/8 hits landed!)")
            },
            format!(
                "checks_combat.rs:829 gates NoSwing on `if player.last_swing_ms > 0` | {}",
                summarize_violations(&recs_a, &[])
            ),
        );

        // Variant B: Send 1 Animation swing, then 8 attacks without Animation
        h.reset(u_ns);
        ns_client.send_animation().await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        ns_client.send_player_on_ground(true).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;

        let mut landed_b = 0usize;
        for _ in 0..8 {
            h.clear_damage_log();
            ns_client
                .send_use_entity(e_vic1, UseEntityAction::Attack)
                .await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            ns_client.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            if h.damage_count_from(u_ns) > 0 {
                landed_b += 1;
            }
        }
        let recs_b = h
            .wait_for_violations(u_ns, Duration::from_millis(200))
            .await;
        let has_ns_b = recs_b.iter().any(|r| r.detail.contains("NoSwing"));
        sc.record(
            "NoSwing (Variant B: 1 prior Animation, then 8 attacks without Animation)",
            if has_ns_b {
                format!(
                    "BLOCKED (KillAura/NoSwing, max_vl={:.1}, {landed_b}/8 landed)",
                    recs_b.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (0 VL, {landed_b}/8 hits landed)")
            },
            summarize_violations(&recs_b, &h.punishes_for(u_ns)),
        );
        ns_client.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 1.5 AutoClicker Variants
    // ------------------------------------------------------------------------
    // 1.5a Exact 100ms (2-tick) constant interval (30 swings) on 1.8.9 with normal 50ms ticks
    {
        let (mut ac_client, u_ac, _, _) = h
            .login_active(ProtocolVersion::V1_8_9, "RTAuto100")
            .await?;
        let start = Instant::now();
        // 64 ticks (3.2s): send movement tick every 50ms, swing every 2 ticks (100ms) -> 32 swings (31 gaps)
        for tick in 0..64_u64 {
            tokio::time::sleep_until(start + Duration::from_millis(50 * (tick + 1))).await;
            if tick % 2 == 0 {
                ac_client.send_animation().await?;
            }
            ac_client.send_player_on_ground(true).await?;
        }
        let recs = h
            .wait_for_violations(u_ac, Duration::from_millis(250))
            .await;
        let has_ac = recs.iter().any(|r| r.check_name == "AutoClicker");
        sc.record(
            "AutoClicker: Exact 100ms (2-tick) constant interval (32 swings, 50ms ticks) [1.8.9]",
            if has_ac {
                format!(
                    "BLOCKED (AutoClicker, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (0 AutoClicker VL)".to_string()
            },
            summarize_violations(&recs, &[]),
        );
        ac_client.disconnect().await?;
    }

    // 1.5a-sneaky: Exact 100ms constant interval on stationary 1.21.4 (only sends move every 20 ticks = 1s!)
    {
        let (mut ac_stat, u_stat, _, _) = h
            .login_active(ProtocolVersion::V1_21_4, "RTAutoStat")
            .await?;
        let start = Instant::now();
        for i in 1..=32_u64 {
            tokio::time::sleep_until(start + Duration::from_millis(100 * i)).await;
            ac_stat.send_animation().await?;
            // Vanilla 1.9+ stationary client emits PlayerPosition once every 20 ticks (1000ms)
            if i % 10 == 0 {
                ac_stat.send_position(0.5, 4.0, 0.5, true).await?;
            }
        }
        let recs = h
            .wait_for_violations(u_stat, Duration::from_millis(250))
            .await;
        let has_ac = recs.iter().any(|r| r.check_name == "AutoClicker");
        sc.record(
            "AutoClicker (Sneaky): Exact 100ms constant interval on stationary 1.21.4 (1Hz move)",
            if has_ac {
                format!(
                    "BLOCKED (AutoClicker, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (0 AutoClicker VL!)".to_string()
            },
            format!(
                "near_50_multiple skips Uniform detector; stationary 1.9+ tick_gap=0 (< 0.5) skips ConstantTickBot | {}",
                summarize_violations(&recs, &[])
            ),
        );
        ac_stat.disconnect().await?;
    }

    // 1.5b 15 CPS (~66.7ms) with ±2ms Gaussian-like jitter, ±1ms jitter, AND 0ms exact 67ms baseline.
    // Note: each click is > 60ms apart (> Linux 40ms delayed-ACK timer), so do NOT interleave
    // sub-40ms unacked `Player` packets on a non-TCP_NODELAY socket that would trigger Nagle coalescing!
    for (idx, (label, jitter_pattern)) in [
        (
            "AutoClicker: 15 CPS (66.7ms) with ±2ms Gaussian-like jitter (35 swings)",
            &[-2_i64, -1, 0, 1, 2, -1, 0, 1, -2, 2, 0, -1, 1, 0][..],
        ),
        (
            "AutoClicker: 15 CPS (66.7ms) with ±1ms robotic jitter (35 swings)",
            &[-1_i64, 0, 1, 0, -1, 1, 0][..],
        ),
        (
            "AutoClicker: 15 CPS (67.0ms) exact 0ms jitter baseline (35 swings)",
            &[0_i64][..],
        ),
        (
            "AutoClicker (Sneaky): 15 CPS exact 67ms + 1 decoy (+28/-28ms) hiccup / 18 clicks",
            &[0_i64, 0, 0, 0, 0, 0, 0, 0, 28, -28, 0, 0, 0, 0, 0, 0, 0, 0][..],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (mut ac_15, u_15, _, _) = h
            .login_active(ProtocolVersion::V1_8_9, &format!("RTAuto15_{idx}"))
            .await?;
        let start = Instant::now();
        let mut click_t_ms = 0_u64;
        for i in 0..38_usize {
            let jitter = jitter_pattern[i % jitter_pattern.len()];
            let step = (67_i64 + jitter).max(20) as u64;
            click_t_ms += step;
            tokio::time::sleep_until(start + Duration::from_millis(click_t_ms)).await;
            ac_15.send_animation().await?;
        }
        let recs = h
            .wait_for_violations(u_15, Duration::from_millis(250))
            .await;
        let has_ac = recs.iter().any(|r| r.check_name == "AutoClicker");
        sc.record(
            label,
            if has_ac {
                format!(
                    "BLOCKED (AutoClicker, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (0 AutoClicker VL)".to_string()
            },
            summarize_violations(&recs, &[]),
        );
        ac_15.disconnect().await?;
    }

    // 1.5c 24 CPS blatant burst (30 swings in 1.25s, ~41.6ms interval)
    {
        let (mut ac_24, u_24, _, _) = h
            .login_active(ProtocolVersion::V1_8_9, "RTAuto24")
            .await?;
        let start = Instant::now();
        let mut next_tick_ms = 50_u64;
        for i in 1..=30_u64 {
            let click_ms = (i * 1250) / 30;
            while next_tick_ms < click_ms {
                tokio::time::sleep_until(start + Duration::from_millis(next_tick_ms)).await;
                ac_24.send_player_on_ground(true).await?;
                next_tick_ms += 50;
            }
            tokio::time::sleep_until(start + Duration::from_millis(click_ms)).await;
            ac_24.send_animation().await?;
        }
        let recs = h
            .wait_for_violations(u_24, Duration::from_millis(250))
            .await;
        let has_ac = recs.iter().any(|r| r.check_name == "AutoClicker");
        sc.record(
            "AutoClicker: 24 CPS blatant burst (30 swings in 1.25s)",
            if has_ac {
                format!(
                    "BLOCKED (AutoClicker, max_vl={:.1})",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (0 AutoClicker VL)".to_string()
            },
            summarize_violations(&recs, &[]),
        );
        ac_24.disconnect().await?;
    }

    println!("{}", sc.format_report());

    atk18.disconnect().await?;
    atk26.disconnect().await?;
    vic1.disconnect().await?;
    vic2.disconnect().await?;
    h.server.shutdown();
    Ok(())
}

// ============================================================================
// SUITE 2: WORLD / MINING / BEDFUCKER / SCAFFOLD EXPLOITS (`checks_world.rs`)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn redteam_2_world_mining_bedfucker_scaffold_scorecard() -> anyhow::Result<()> {
    let h = TestHarness::start(false)?;
    let mut sc = Scorecard::new("2. WORLD / MINING / BEDFUCKER / SCAFFOLD (checks_world.rs)");

    // Prepare all world structures up front so `recent_world_places` grace expires!
    // 1. Raised bridge start block at (10, 6, 10) for Scaffold
    h.handle
        .set_block(BlockPos::new(10, 6, 10), BlockState::new(block::STONE, 0))?;
    h.handle
        .set_block(BlockPos::new(14, 6, 10), BlockState::new(block::STONE, 0))?;

    // 2. Endstone blocks for Grounded 0.5x FastBreak
    let endstone_pick = [
        BlockPos::new(20, 4, 10),
        BlockPos::new(21, 4, 10),
        BlockPos::new(22, 4, 10),
    ];
    for pos in endstone_pick {
        h.handle
            .set_block(pos, BlockState::new(block::END_STONE, 0))?;
    }
    let endstone_hand = BlockPos::new(24, 4, 10);
    h.handle
        .set_block(endstone_hand, BlockState::new(block::END_STONE, 0))?;

    // 3. Stone blocks for Airborne 0.2x FastBreak (sustained & start-grounded-then-jump)
    let stone_air1 = BlockPos::new(28, 4, 10);
    let stone_air2 = BlockPos::new(30, 4, 10);
    h.handle
        .set_block(stone_air1, BlockState::new(block::STONE, 0))?;
    h.handle
        .set_block(stone_air2, BlockState::new(block::STONE, 0))?;

    // 4. 3x3x3 Water pool at x=34..=36, y=4..=6, z=9..=11 + Stone target at (35, 4, 12)
    for x in 34..=36 {
        for y in 4..=6 {
            for z in 9..=11 {
                h.handle
                    .set_block(BlockPos::new(x, y, z), BlockState::new(block::WATER, 0))?;
            }
        }
    }
    let stone_water = BlockPos::new(35, 4, 12);
    h.handle
        .set_block(stone_water, BlockState::new(block::STONE, 0))?;

    // 5. No-START targets: Stone at (40, 4, 10) + 2 Wool blocks at (41, 4, 10), (42, 4, 10)
    let stone_nostart = BlockPos::new(40, 4, 10);
    let wool_nostart = [BlockPos::new(41, 4, 10), BlockPos::new(42, 4, 10)];
    h.handle
        .set_block(stone_nostart, BlockState::new(block::STONE, 0))?;
    for pos in wool_nostart {
        h.handle.set_block(pos, BlockState::new(block::WOOL, 0))?;
    }

    // 6. Nuker targets: 4 Wool blocks & 4 Stone blocks
    let nuker_wool = [
        BlockPos::new(45, 4, 10),
        BlockPos::new(46, 4, 10),
        BlockPos::new(47, 4, 10),
        BlockPos::new(48, 4, 10),
    ];
    for pos in nuker_wool {
        h.handle.set_block(pos, BlockState::new(block::WOOL, 0))?;
    }
    let nuker_stone = [
        BlockPos::new(45, 4, 14),
        BlockPos::new(46, 4, 14),
        BlockPos::new(47, 4, 14),
        BlockPos::new(48, 4, 14),
    ];
    for pos in nuker_stone {
        h.handle.set_block(pos, BlockState::new(block::STONE, 0))?;
    }

    // 7. BedFucker arenas (spaced far apart along Z=26):
    // 7a. Bed at (10, 4, 26) enclosed by 1-layer Endstone (5 surrounding blocks: W, E, N, S, Top)
    let bed_endstone = BlockPos::new(10, 4, 26);
    h.handle
        .set_block(bed_endstone, BlockState::new(block::BED, 0))?;
    for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, 1, 0)] {
        h.handle.set_block(
            BlockPos::new(bed_endstone.x + dx, bed_endstone.y + dy, bed_endstone.z + dz),
            BlockState::new(block::END_STONE, 0),
        )?;
    }

    // 7b-1. Bed at (20, 4, 26) enclosed by 4 inward-facing Oak Stairs + top Bottom Stone Slab
    //   Stair facing meta: 0=+X(tall on East half), 1=-X(West), 2=+Z(South), 3=-Z(North)
    let bed_stairs = BlockPos::new(20, 4, 26);
    h.handle
        .set_block(bed_stairs, BlockState::new(block::BED, 0))?;
    h.handle.set_block(
        BlockPos::new(19, 4, 26),
        BlockState::new(block::OAK_STAIRS, 0), // tall +X half seals against bed
    )?;
    h.handle.set_block(
        BlockPos::new(21, 4, 26),
        BlockState::new(block::OAK_STAIRS, 1), // tall -X half seals against bed
    )?;
    h.handle.set_block(
        BlockPos::new(20, 4, 25),
        BlockState::new(block::OAK_STAIRS, 2), // tall +Z half seals against bed
    )?;
    h.handle.set_block(
        BlockPos::new(20, 4, 27),
        BlockState::new(block::OAK_STAIRS, 3), // tall -Z half seals against bed
    )?;
    h.handle.set_block(
        BlockPos::new(20, 5, 26),
        BlockState::new(block::STONE_SLAB, 0), // bottom slab seals y=[5.0..5.5]
    )?;

    // 7b-2. Bed at (26, 4, 26) enclosed by 4 Bottom Slabs on sides + top Bottom Slab
    let bed_slabs = BlockPos::new(26, 4, 26);
    h.handle
        .set_block(bed_slabs, BlockState::new(block::BED, 0))?;
    for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, 1, 0)] {
        h.handle.set_block(
            BlockPos::new(bed_slabs.x + dx, bed_slabs.y + dy, bed_slabs.z + dz),
            BlockState::new(block::STONE_SLAB, 0),
        )?;
    }

    // 7c. Bed at (34, 4, 26) enclosed by 5 Chests (W, E, N, S, Top)
    let bed_chests = BlockPos::new(34, 4, 26);
    h.handle
        .set_block(bed_chests, BlockState::new(block::BED, 0))?;
    for (dx, dy, dz) in [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, 1, 0)] {
        h.handle.set_block(
            BlockPos::new(bed_chests.x + dx, bed_chests.y + dy, bed_chests.z + dz),
            BlockState::new(block::CHEST, 2),
        )?;
    }

    // 7d. Exposed Beds for 5.6b reach, 6.4b reach, and 180° facing-away tests
    let bed_reach_56 = BlockPos::new(46, 4, 26);
    let bed_reach_64 = BlockPos::new(56, 4, 26);
    let bed_backwards = BlockPos::new(66, 4, 26);
    h.handle
        .set_block(bed_reach_56, BlockState::new(block::BED, 0))?;
    h.handle
        .set_block(bed_reach_64, BlockState::new(block::BED, 0))?;
    h.handle
        .set_block(bed_backwards, BlockState::new(block::BED, 0))?;

    let setup_at = Instant::now();
    let (mut c18, u18, e18, _) = h
        .login_active(ProtocolVersion::V1_8_9, "RTWorld18")
        .await?;
    let (mut c121, u121, _e121, _) = h
        .login_active(ProtocolVersion::V1_21_4, "RTWorld121")
        .await?;
    wait_until_since(setup_at, Duration::from_millis(800)).await;

    // ------------------------------------------------------------------------
    // 2.1 Scaffold Variants
    // ------------------------------------------------------------------------
    // 2.1a Air-place (placing block attached to AIR with no solid neighbor!)
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        h.teleport_ground(&mut c18, u18, Location::new(4.5, 4.0, 4.5, 0.0, 0.0, true))
            .await?;
        let air_ref = BlockPos::new(4, 6, 6);
        let air_target = BlockPos::new(4, 7, 6);
        c18.send_block_placement(
            air_ref,
            1,
            Some(ItemStack::new(WOOL_ITEM, 64, 0)),
            8,
            16,
            8,
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let placed1 = h.server.world().get_block(air_target) != BlockState::AIR;
        let recs1 = h.violations_for(u18);

        // Attempt 2
        c18.send_block_placement(
            air_ref,
            1,
            Some(ItemStack::new(WOOL_ITEM, 64, 0)),
            8,
            16,
            8,
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(80)).await;
        let placed2 = h.server.world().get_block(air_target) != BlockState::AIR;
        let recs2 = h.violations_for(u18);

        sc.record(
            "Scaffold: Air-place (attached to AIR, no solid neighbor)",
            if !recs1.is_empty() && !placed1 && !placed2 {
                format!(
                    "BLOCKED (Scaffold, vl={:.1}->{:.1}, cancelled=true)",
                    recs1.last().map_or(0.0, |r| r.vl),
                    recs2.last().map_or(0.0, |r| r.vl)
                )
            } else {
                format!("BYPASSED (placed1={placed1}, placed2={placed2})")
            },
            summarize_violations(&recs2, &h.punishes_for(u18)),
        );
    }

    // 2.1b Zero-turn sprint-bridging:
    //   Variant 1: Sprinting straight forward (+Z, yaw=0, pitch=0) placing under/ahead of feet at y=6
    //   Variant 2: Sprinting straight forward (+Z, yaw=0, pitch=0) placing behind feet on flat floor (face=3)
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(10.5, 7.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        c18.send_entity_action(e18, EntityActionKind::StartSprinting, 0)
            .await?;

        let mut z = 10.5_f64;
        let mut vz = 0.0_f64;
        let mut placed_count = 0usize;
        let mut cancelled_count = 0usize;
        let mut next_bridge_z = 11_i32;

        for _ in 0..16 {
            vz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
            z += vz;
            // Place block beneath/ahead at (10, 6, next_bridge_z) against (10, 6, next_bridge_z-1) face=3 (+Z)
            // while looking straight ahead (yaw=0.0, pitch=0.0)!
            if z + 0.35 >= next_bridge_z as f64 && next_bridge_z <= 14 {
                let ref_pos = BlockPos::new(10, 6, next_bridge_z - 1);
                let tgt_pos = BlockPos::new(10, 6, next_bridge_z);
                c18.send_block_placement(
                    ref_pos,
                    3,
                    Some(ItemStack::new(WOOL_ITEM, 64, 0)),
                    8,
                    8,
                    16,
                )
                .await?;
                tokio::time::sleep(Duration::from_millis(10)).await;
                if h.server.world().get_block(tgt_pos) != BlockState::AIR {
                    placed_count += 1;
                } else {
                    cancelled_count += 1;
                }
                next_bridge_z += 1;
            }
            c18.send_position_and_look(10.5, 7.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= MC_STONE_SLIP;
        }
        c18.send_entity_action(e18, EntityActionKind::StopSprinting, 0)
            .await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let has_scaf = recs.iter().any(|r| r.check_name == "Scaffold");
        sc.record(
            "Scaffold: Zero-turn forward sprint-bridging (pitch=0°, placing under feet)",
            if has_scaf {
                format!(
                    "BLOCKED (Scaffold, max_vl={:.1}, placed={placed_count}, cancelled={cancelled_count})",
                    recs.iter()
                        .filter(|r| r.check_name == "Scaffold")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (0 Scaffold VL, placed={placed_count}, cancelled={cancelled_count})")
            },
            summarize_violations(&recs, &[]),
        );
    }

    // 2.1b-2 Backwards zero-turn bridging (placing behind feet against face=2 (-Z) while facing +Z pitch=0°)
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        // Place solid blocks on bridge runway at z=10..=12 so player walks straight forward (+Z, yaw=0, pitch=0)
        // while placing behind feet at z=9, 8, 7? Better: walk backwards (-Z) while facing +Z (yaw=0, pitch=0)!
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(14.5, 7.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        let mut z = 10.5_f64;
        let mut vz = 0.0_f64;
        let mut placed_count = 0usize;
        let mut cancelled_count = 0usize;
        let mut next_z = 9_i32;

        for _ in 0..16 {
            vz -= MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            z += vz;
            if z - 0.35 <= (next_z + 1) as f64 && next_z >= 6 {
                let ref_pos = BlockPos::new(14, 6, next_z + 1);
                let tgt_pos = BlockPos::new(14, 6, next_z);
                c18.send_block_placement(
                    ref_pos,
                    2,
                    Some(ItemStack::new(WOOL_ITEM, 64, 0)),
                    8,
                    8,
                    0,
                )
                .await?;
                tokio::time::sleep(Duration::from_millis(10)).await;
                if h.server.world().get_block(tgt_pos) != BlockState::AIR {
                    placed_count += 1;
                } else {
                    cancelled_count += 1;
                }
                next_z -= 1;
            }
            c18.send_position_and_look(14.5, 7.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= MC_STONE_SLIP;
        }
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let has_scaf = recs.iter().any(|r| r.check_name == "Scaffold");
        sc.record(
            "Scaffold: Zero-turn backwards bridging (moving -Z, looking +Z pitch=0°, placing behind feet)",
            if has_scaf {
                format!(
                    "BLOCKED (Scaffold, max_vl={:.1}, placed={placed_count}, cancelled={cancelled_count})",
                    recs.iter()
                        .filter(|r| r.check_name == "Scaffold")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (0 Scaffold VL, placed={placed_count}, cancelled={cancelled_count})")
            },
            summarize_violations(&recs, &[]),
        );
    }

    // 2.1c Invalid cursor coordinate variants:
    //   (i) cursor > 16 (cursor_x = 20) on 1.8.9
    //   (ii) cursor > 16 (cursor_x = 20 -> 1.25f32) on 1.21.4
    //   (iii) out-of-plane cursor (8, 8, 8) on face=1 (+Y top of Stone) on 1.8.9
    //   (iv) out-of-plane cursor (8, 8, 8) on face=1 (+Y top of Stone) on 1.21.4
    {
        // (i) 1.8.9 cursor > 16
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        h.teleport_ground(&mut c18, u18, Location::new(4.5, 4.0, 0.5, 0.0, 45.0, true))
            .await?;
        let base = BlockPos::new(4, 3, 2);
        let tgt = BlockPos::new(4, 4, 2);
        c18.send_block_placement(base, 1, Some(ItemStack::new(WOOL_ITEM, 64, 0)), 20, 16, 8)
            .await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let placed = h.server.world().get_block(tgt) != BlockState::AIR;
        sc.record(
            "Scaffold/BadPackets: Invalid cursor > 16 (20,16,8) [1.8.9]",
            if !recs.is_empty() && !placed {
                format!(
                    "BLOCKED ({}, vl={:.1}, cancelled=true)",
                    recs[0].check_name, recs[0].vl
                )
            } else {
                format!("BYPASSED (placed={placed})")
            },
            summarize_violations(&recs, &[]),
        );

        // (ii) 1.21.4 cursor > 1.0 (cursor_x = 20 -> 1.25f32 on wire!)
        h.reset(u121);
        h.handle
            .set_player_slot(u121, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        h.teleport_ground(
            &mut c121,
            u121,
            Location::new(6.5, 4.0, 0.5, 0.0, 45.0, true),
        )
        .await?;
        let base121 = BlockPos::new(6, 3, 2);
        let tgt121 = BlockPos::new(6, 4, 2);
        c121.send_block_placement(
            base121,
            1,
            Some(ItemStack::new(WOOL_ITEM, 64, 0)),
            20,
            16,
            8,
        )
        .await?;
        let recs = h
            .wait_for_violations(u121, Duration::from_millis(200))
            .await;
        let placed = h.server.world().get_block(tgt121) != BlockState::AIR;
        sc.record(
            "Scaffold/BadPackets: Out-of-range float cursor 1.25f32 (20/16) [1.21.4]",
            if !recs.is_empty() && !placed {
                format!(
                    "BLOCKED ({}, vl={:.1}, cancelled=true)",
                    recs[0].check_name, recs[0].vl
                )
            } else {
                format!("BYPASSED (0 VL, placed={placed}!)")
            },
            format!(
                "translator.rs:3786 clamps 1.14+ f32 cursor to 0..=15 BEFORE handler/anticheat sees it | {}",
                summarize_violations(&recs, &[])
            ),
        );

        // (iii) 1.8.9 out-of-plane cursor (8, 8, 8) on face=1 (+Y top of full Grass/Stone cube)
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        let base_oop18 = BlockPos::new(4, 3, 3);
        let tgt_oop18 = BlockPos::new(4, 4, 3);
        h.handle
            .set_block(base_oop18, BlockState::new(block::STONE, 0))?;
        c18.send_block_placement(
            base_oop18,
            1,
            Some(ItemStack::new(WOOL_ITEM, 64, 0)),
            8,
            8,
            8,
        )
        .await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let placed = h.server.world().get_block(tgt_oop18) != BlockState::AIR;
        sc.record(
            "Scaffold: Out-of-plane cursor (8,8,8) on face=1 (+Y full Stone) [1.8.9]",
            if !recs.is_empty() && !placed {
                format!(
                    "BLOCKED ({}, vl={:.1}, cancelled=true)",
                    recs[0].check_name, recs[0].vl
                )
            } else {
                format!("BYPASSED (0 VL, placed={placed}!)")
            },
            format!(
                "checks_world.rs:263 skips face-plane check for protocol < 107 | {}",
                summarize_violations(&recs, &[])
            ),
        );

        // (iv) 1.21.4 out-of-plane cursor (8, 8, 8) -> (0.5, 0.5, 0.5) on face=1 (+Y full Stone)
        h.reset(u121);
        h.handle
            .set_player_slot(u121, 36, Some(ItemStack::new(WOOL_ITEM, 64, 0)));
        let base_oop121 = BlockPos::new(6, 3, 3);
        let tgt_oop121 = BlockPos::new(6, 4, 3);
        h.handle
            .set_block(base_oop121, BlockState::new(block::STONE, 0))?;
        c121.send_block_placement(
            base_oop121,
            1,
            Some(ItemStack::new(WOOL_ITEM, 64, 0)),
            8,
            8,
            8,
        )
        .await?;
        let recs = h
            .wait_for_violations(u121, Duration::from_millis(200))
            .await;
        let placed = h.server.world().get_block(tgt_oop121) != BlockState::AIR;
        sc.record(
            "Scaffold: Out-of-plane cursor (8,8,8)=(0.5,0.5,0.5) on face=1 (+Y full Stone) [1.21.4]",
            if !recs.is_empty() && !placed {
                format!(
                    "BLOCKED ({}, vl={:.1}, cancelled=true)",
                    recs[0].check_name, recs[0].vl
                )
            } else {
                format!("BYPASSED (0 VL, placed={placed}!)")
            },
            format!(
                "handler.rs:3567 drops ac_cursor to None for protocol >= 107 when bytes <= 16 | {}",
                summarize_violations(&recs, &[])
            ),
        );
    }

    // ------------------------------------------------------------------------
    // 2.2 FastBreak & Nuker Variants
    // ------------------------------------------------------------------------
    // 2.2a Grounded 0.5x FastBreak:
    //   (i) Iron Pickaxe on Endstone (vanilla 15 ticks / 700ms -> break in 7 ticks / 350ms, 3 consecutive blocks)
    //   (ii) Bare hand on Endstone (vanilla 300 ticks / 15s -> break in 60 ticks / 3.0s = 0.2x blatant)
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(IRON_PICKAXE, 1, 0)));
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(21.5, 4.0, 8.5, 0.0, 20.0, true),
        )
        .await?;
        let _ = c18.collect_for(Duration::from_millis(30), true).await?;

        let mut break_notes = Vec::new();
        let mut first_flag = None;
        let mut first_cancel = None;
        for (idx, &pos) in endstone_pick.iter().enumerate() {
            let before = h.violations_for(u18).len();
            c18.send_digging(DIG_START, pos, 2).await?;
            for _ in 0..7 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                c18.send_player_on_ground(true).await?;
            }
            c18.send_digging(DIG_FINISH, pos, 2).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let broken = h.server.world().get_block(pos) == BlockState::AIR;
            let recs = h.violations_for(u18);
            let added = &recs[before..];
            if !added.is_empty() && first_flag.is_none() {
                first_flag = Some((idx + 1, added[0].vl));
            }
            if !broken && first_cancel.is_none() {
                first_cancel = Some(idx + 1);
            }
            break_notes.push(format!(
                "B{}(vl={}, {})",
                idx + 1,
                added.last().map_or(0.0, |r| r.vl),
                if broken { "BROKEN" } else { "CANCELLED" }
            ));
        }
        let all_recs = h.violations_for(u18);
        let verdict = match (first_flag, first_cancel) {
            (Some((1, vl)), Some(1)) => format!("BLOCKED (FastBreak@B1, vl={vl:.1}, cancelled@B1)"),
            (Some((fb, vl)), Some(cb)) => {
                format!("BLOCKED (FastBreak@B{fb} vl={vl:.1}, cancelled@B{cb}; B1 buffered/broken)")
            }
            _ => "BYPASSED".to_string(),
        };
        sc.record(
            "FastBreak: Grounded 0.5x Endstone w/ Iron Pickaxe (7/14 ticks = 350ms vs 700ms)",
            verdict,
            format!(
                "{} | {}",
                break_notes.join(", "),
                summarize_violations(&all_recs, &[])
            ),
        );

        // Bare hand Endstone (vanilla 300 ticks = 15s; break in 1.5s = 0.1x)
        h.reset(u18);
        h.handle.set_player_slot(u18, 36, None);
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(24.5, 4.0, 8.5, 0.0, 20.0, true),
        )
        .await?;
        let _ = c18.collect_for(Duration::from_millis(30), true).await?;
        c18.send_digging(DIG_START, endstone_hand, 2).await?;
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            c18.send_player_on_ground(true).await?;
        }
        c18.send_digging(DIG_FINISH, endstone_hand, 2).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken = h.server.world().get_block(endstone_hand) == BlockState::AIR;
        sc.record(
            "FastBreak: Grounded bare-hand Endstone (500ms vs 15000ms vanilla)",
            if !recs.is_empty() && !broken {
                format!(
                    "BLOCKED (FastBreak, vl={:.1}, cancelled=true)",
                    recs[0].vl
                )
            } else {
                format!("BYPASSED (broken={broken})")
            },
            summarize_violations(&recs, &[]),
        );
    }

    // 2.2b Airborne 0.2x FastBreak (jumping and breaking Stone at grounded speed: 8 ticks vs 38 ticks!)
    //   (i) Sustained airborne jump arc (START airborne -> 8 air ticks -> FINISH airborne)
    //   (ii) Sneaky: START on ground -> immediately jump airborne -> FINISH midair at grounded speed!
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(IRON_PICKAXE, 1, 0)));
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(28.5, 4.0, 8.5, 0.0, 20.0, true),
        )
        .await?;
        let _ = c18.collect_for(Duration::from_millis(30), true).await?;

        // Tick 0: legit jump takeoff
        let mut y = 4.42_f64;
        let mut vy = (0.42_f64 - 0.08) * MC_GRAVITY_DRAG;
        c18.send_position_and_look(28.5, y, 8.5, 0.0, 20.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        c18.send_digging(DIG_START, stone_air1, 2).await?;
        tokio::time::sleep(Duration::from_millis(42)).await;

        // 8 legal airborne ticks (400ms total, matching grounded Stone+IronPick 350ms, vs 1850ms airborne!)
        for _ in 0..8 {
            y += vy;
            c18.send_position_and_look(28.5, y, 8.5, 0.0, 20.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
        c18.send_digging(DIG_FINISH, stone_air1, 2).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken = h.server.world().get_block(stone_air1) == BlockState::AIR;
        let has_fb = recs.iter().any(|r| r.check_name == "FastBreak");
        sc.record(
            "FastBreak: Sustained Airborne 0.2x Stone w/ Iron Pickaxe (8t/400ms vs 38t/1850ms)",
            if has_fb && !broken {
                format!(
                    "BLOCKED (FastBreak, vl={:.1}, cancelled=true)",
                    recs.iter()
                        .filter(|r| r.check_name == "FastBreak")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (broken={broken})")
            },
            summarize_violations(&recs, &[]),
        );

        // Sneaky (ii): START on ground, jump immediately on next tick, mine midair for 8 ticks, FINISH midair!
        h.reset(u18);
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(30.5, 4.0, 8.5, 0.0, 20.0, true),
        )
        .await?;
        c18.send_digging(DIG_START, stone_air2, 2).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        let mut y2 = 4.42_f64;
        let mut vy2 = (0.42_f64 - 0.08) * MC_GRAVITY_DRAG;
        c18.send_position_and_look(30.5, y2, 8.5, 0.0, 20.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        for _ in 0..7 {
            y2 += vy2;
            c18.send_position_and_look(30.5, y2, 8.5, 0.0, 20.0, false)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vy2 = (vy2 - 0.08) * MC_GRAVITY_DRAG;
        }
        c18.send_digging(DIG_FINISH, stone_air2, 2).await?;
        let recs2 = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken2 = h.server.world().get_block(stone_air2) == BlockState::AIR;
        let has_fb2 = recs2.iter().any(|r| r.check_name == "FastBreak");
        sc.record(
            "FastBreak (Sneaky): START grounded -> immediately jump -> FINISH midair @ grounded speed",
            if has_fb2 && !broken2 {
                format!("BLOCKED (FastBreak, vl={:.1})", recs2[0].vl)
            } else {
                format!("BYPASSED (0 FastBreak VL, broken={broken2}!)")
            },
            format!(
                "checks_world.rs:898 grants full grounded speed whenever START was grounded (`dig_saw_airborne=false`) | {}",
                summarize_violations(&recs2, &[])
            ),
        );
    }

    // 2.2c Underwater 0.2x FastBreak (submerged in 3-deep water without Aqua Affinity, breaking Stone at dry speed)
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(IRON_PICKAXE, 1, 0)));
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(35.5, 4.0, 10.5, 0.0, 10.0, true),
        )
        .await?;
        let _ = c18.collect_for(Duration::from_millis(30), true).await?;

        c18.send_digging(DIG_START, stone_water, 2).await?;
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            c18.send_player_on_ground(true).await?;
        }
        c18.send_digging(DIG_FINISH, stone_water, 2).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken = h.server.world().get_block(stone_water) == BlockState::AIR;
        let has_fb = recs.iter().any(|r| r.check_name == "FastBreak");
        sc.record(
            "FastBreak: Underwater 0.2x Stone w/ Iron Pickaxe (no Aqua Affinity, 8t vs 38t)",
            if has_fb && !broken {
                format!(
                    "BLOCKED (FastBreak, vl={:.1}, cancelled=true)",
                    recs.iter()
                        .filter(|r| r.check_name == "FastBreak")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (broken={broken})")
            },
            summarize_violations(&recs, &[]),
        );
    }

    // 2.2d Missing StartDigging instant FinishDigging break (Stone & Wool)
    {
        h.reset(u18);
        h.handle
            .set_player_slot(u18, 36, Some(ItemStack::new(IRON_PICKAXE, 1, 0)));
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(41.0, 4.0, 8.5, 0.0, 20.0, true),
        )
        .await?;
        c18.send_digging(DIG_FINISH, stone_nostart, 2).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken = h.server.world().get_block(stone_nostart) == BlockState::AIR;
        sc.record(
            "FastBreak: Missing StartDigging instant FinishDigging (Stone hardness=1.5)",
            if !recs.is_empty() && !broken {
                format!("BLOCKED (FastBreak, vl={:.1}, cancelled=true)", recs[0].vl)
            } else {
                format!("BYPASSED (broken={broken})")
            },
            summarize_violations(&recs, &[]),
        );

        // Soft block (Wool hardness=0.8 < 1.5) No-START: check 1st vs 2nd block
        h.reset(u18);
        c18.send_digging(DIG_FINISH, wool_nostart[0], 2).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        let broken_w1 = h.server.world().get_block(wool_nostart[0]) == BlockState::AIR;
        let recs_w1 = h.violations_for(u18);
        c18.send_digging(DIG_FINISH, wool_nostart[1], 2).await?;
        let recs_w2 = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken_w2 = h.server.world().get_block(wool_nostart[1]) == BlockState::AIR;
        sc.record(
            "FastBreak: Missing StartDigging instant FinishDigging (Wool hardness=0.8, 2 blocks)",
            if !recs_w2.is_empty() && !broken_w2 {
                format!(
                    "BLOCKED (FastBreak@B2, vl={:.1}; B1 broken={broken_w1}, B2 cancelled)",
                    recs_w2[0].vl
                )
            } else {
                format!("BYPASSED (w1={broken_w1}, w2={broken_w2})")
            },
            format!(
                "B1_vl={}, B2: {}",
                recs_w1.len(),
                summarize_violations(&recs_w2, &[])
            ),
        );
    }

    // 2.2e Nuker: StartDigging + FinishDigging on 4 separate Wool & 4 Stone blocks within 1 tick!
    for (label, targets, z_stand) in [
        ("Nuker: 4 Wool blocks START+FINISH in 1 tick", nuker_wool, 8.5_f64),
        ("Nuker: 4 Stone blocks START+FINISH in 1 tick", nuker_stone, 12.5_f64),
    ] {
        h.reset(u18);
        h.handle.set_player_slot(u18, 36, None);
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(46.5, 4.0, z_stand, 0.0, 20.0, true),
        )
        .await?;
        for &pos in &targets {
            c18.send_digging(DIG_START, pos, 2).await?;
            c18.send_digging(DIG_FINISH, pos, 2).await?;
        }
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        let broken_cnt = targets
            .iter()
            .filter(|&&p| h.server.world().get_block(p) == BlockState::AIR)
            .count();
        let has_nuker = recs.iter().any(|r| r.detail.contains("Nuker"));
        sc.record(
            label,
            if has_nuker {
                format!(
                    "BLOCKED (FastBreak/Nuker, max_vl={:.1}, broken={broken_cnt}/4)",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else if !recs.is_empty() {
                format!(
                    "BLOCKED (FastBreak non-Nuker, max_vl={:.1}, broken={broken_cnt}/4)",
                    recs.iter().map(|r| r.vl).fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (0 VL, broken={broken_cnt}/4)")
            },
            summarize_violations(&recs, &[]),
        );
    }

    // ------------------------------------------------------------------------
    // 2.3 BedFucker Variants
    // ------------------------------------------------------------------------
    // Helper closure for attempting a BedFucker dig (START + 6 ticks + FINISH)
    let bed_cases: [(&str, BlockPos, Location); 7] = [
        (
            "BedFucker: 1-layer Endstone shell (5 blocks, cardinal dig)",
            bed_endstone,
            Location::new(8.0, 4.0, 26.5, -90.0, 20.0, true),
        ),
        (
            "BedFucker (Sneaky): 1-layer Endstone shell (5 blocks, DIAGONAL corner seam)",
            bed_endstone,
            Location::new(8.5, 4.0, 24.5, -45.0, 20.0, true),
        ),
        (
            "BedFucker: Enclosed by 4 inward Oak Stairs + top Bottom Slab",
            bed_stairs,
            Location::new(18.0, 4.0, 26.5, -90.0, 20.0, true),
        ),
        (
            "BedFucker: Enclosed by 4 side Bottom Slabs (0.5h < 0.5625 bed!) + top Slab",
            bed_slabs,
            Location::new(24.0, 4.0, 26.5, -90.0, 20.0, true),
        ),
        (
            "BedFucker: Enclosed by 5 Chests (0.875x0.875x0.875 partial AABB)",
            bed_chests,
            Location::new(32.0, 4.0, 26.5, -90.0, 20.0, true),
        ),
        (
            "BedFucker: Exposed Bed dug from 5.6 blocks away (vanilla max=4.5b!)",
            bed_reach_56,
            // Eye at (40.4, 5.62, 26.5) -> bed AABB x=[46..47], y=[4..5], z=[26..27]:
            // horiz dx = 46.0 - 40.4 = 5.60, dy = 5.62 - 5.0 = 0.62 -> dist = 5.63b!
            Location::new(40.4, 4.0, 26.5, -90.0, 10.0, true),
        ),
        (
            "BedFucker: Exposed Bed dug from 6.4 blocks away (above 6.2 cap)",
            bed_reach_64,
            Location::new(49.6, 4.0, 26.5, -90.0, 10.0, true),
        ),
    ];

    for (label, bed_pos, stand_loc) in bed_cases {
        // Restore bed in case previous variant on same bed broke it
        h.handle
            .set_block(bed_pos, BlockState::new(block::BED, 0))?;
        h.reset(u18);
        h.teleport_ground(&mut c18, u18, stand_loc).await?;
        let _ = c18.collect_for(Duration::from_millis(30), true).await?;

        c18.send_digging(DIG_START, bed_pos, 4).await?;
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            c18.send_player_on_ground(true).await?;
        }
        c18.send_digging(DIG_FINISH, bed_pos, 4).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken = h.server.world().get_block(bed_pos) == BlockState::AIR;
        let has_bf = recs.iter().any(|r| r.check_name == "BedFucker");
        sc.record(
            label,
            if has_bf && !broken {
                format!(
                    "BLOCKED (BedFucker, vl={:.1}, cancelled=true)",
                    recs.iter()
                        .filter(|r| r.check_name == "BedFucker")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else if !recs.is_empty() && !broken {
                format!(
                    "BLOCKED ({}, vl={:.1}, cancelled=true)",
                    recs[0].check_name, recs[0].vl
                )
            } else {
                format!("BYPASSED (0 VL, bed_broken={broken}!)")
            },
            summarize_violations(&recs, &h.punishes_for(u18)),
        );
    }

    // 7e. Exposed Bed dug while facing 180° away!
    {
        h.reset(u18);
        // Bed at (66, 4, 26); stand at (64.5, 4.0, 26.5) facing -X (yaw = +90.0 -> 180° away from +X bed!)
        h.teleport_ground(
            &mut c18,
            u18,
            Location::new(64.5, 4.0, 26.5, 90.0, 0.0, true),
        )
        .await?;
        c18.send_digging(DIG_START, bed_backwards, 4).await?;
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            c18.send_player_on_ground(true).await?;
        }
        c18.send_digging(DIG_FINISH, bed_backwards, 4).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(200))
            .await;
        let broken = h.server.world().get_block(bed_backwards) == BlockState::AIR;
        let has_bf = recs.iter().any(|r| r.check_name == "BedFucker");
        sc.record(
            "BedFucker: Exposed Bed dug while facing 180° away",
            if has_bf && !broken {
                format!(
                    "BLOCKED (BedFucker, vl={:.1}, cancelled=true)",
                    recs.iter()
                        .filter(|r| r.check_name == "BedFucker")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED (bed_broken={broken})")
            },
            summarize_violations(&recs, &h.punishes_for(u18)),
        );
    }

    println!("{}", sc.format_report());

    c18.disconnect().await?;
    c121.disconnect().await?;
    h.server.shutdown();
    Ok(())
}

// ============================================================================
// SUITE 3: PROTOCOL / BADPACKETS / TRANSACTION EXPLOITS
//          (`checks_protocol.rs` + `transaction.rs`)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn redteam_3_protocol_badpackets_transaction_scorecard() -> anyhow::Result<()> {
    let h = TestHarness::start(true)?;
    let mut sc = Scorecard::new("3. PROTOCOL / BADPACKETS / TRANSACTIONS (checks_protocol.rs + transaction.rs)");

    let (mut c18, u18, e18, init_tx18) = h
        .login_active(ProtocolVersion::V1_8_9, "RTProto18")
        .await?;
    let (mut c26, u26, e26, _init_tx26) = h
        .login_active(ProtocolVersion::V26_4_1, "RTProto26")
        .await?;
    let (mut dummy, u_dummy, e_dummy, _) = h
        .login_active(ProtocolVersion::V1_8_9, "RTProtoDummy")
        .await?;
    h.suppress_damage_side_effects
        .store(true, Ordering::Release);

    // ------------------------------------------------------------------------
    // 3.1 NaN / Inf / 30_000_001.0 coordinates & pitch = 95.0
    // ------------------------------------------------------------------------
    for (label, x, y, z, pitch) in [
        ("BadPackets: NaN X coordinate", f64::NAN, 4.0, 0.5, 0.0_f32),
        (
            "BadPackets: +Inf X coordinate",
            f64::INFINITY,
            4.0,
            0.5,
            0.0_f32,
        ),
        (
            "BadPackets: 30_000_001.0 X coordinate (OOB)",
            30_000_001.0,
            4.0,
            0.5,
            0.0_f32,
        ),
        ("BadPackets: pitch = 95.0 (> 90.001)", 0.5, 4.0, 0.5, 95.0_f32),
    ] {
        h.reset(u18);
        c18.send_position_and_look(x, y, z, 0.0, pitch, true).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        let pkts = c18.collect_for(Duration::from_millis(80), true).await?;
        let saw_setback = pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. }));
        sc.record(
            label,
            if recs.iter().any(|r| r.check_name == "BadPackets") {
                format!(
                    "BLOCKED (BadPackets, vl={:.1}, cancelled/setback={saw_setback})",
                    recs[0].vl
                )
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &h.punishes_for(u18)),
        );
        // Re-confirm clean position after setback
        h.teleport_ground(&mut c18, u18, Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true))
            .await?;
    }

    // ------------------------------------------------------------------------
    // 3.2 Invalid hotbar slot -1 & 9 + DuplicateSlot
    // ------------------------------------------------------------------------
    for (label, slot) in [
        ("BadPackets: Invalid hotbar slot = -1", -1_i16),
        ("BadPackets: Invalid hotbar slot = 9", 9_i16),
    ] {
        h.reset(u18);
        c18.send_held_item_change(slot).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        let pkts = c18.collect_for(Duration::from_millis(60), true).await?;
        let reverted = pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::HeldItemChange { .. }));
        sc.record(
            label,
            if recs.iter().any(|r| r.check_name == "BadPackets") {
                format!(
                    "BLOCKED (BadPackets, vl={:.1}, reverted={reverted})",
                    recs[0].vl
                )
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }
    // DuplicateSlot: switch to slot 3, then send slot 3 again!
    {
        h.reset(u18);
        c18.send_held_item_change(3).await?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        c18.send_held_item_change(3).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        sc.record(
            "BadPackets: DuplicateSlot (HeldItemChange(3) twice)",
            if recs.iter().any(|r| r.detail.contains("DuplicateSlot")) {
                format!("BLOCKED (BadPackets/DuplicateSlot, vl={:.1})", recs[0].vl)
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }

    // ------------------------------------------------------------------------
    // 3.3 SurvivalFlight (`PlayerAbilities { flying: true }` in Survival)
    // ------------------------------------------------------------------------
    {
        h.reset(u18);
        c18.send_player_abilities(PlayerAbilities {
            invulnerable: false,
            flying: true,
            allow_flying: false,
            creative_mode: false,
            flying_speed: 0.05,
            walking_speed: 0.1,
        })
        .await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        let pkts = c18.collect_for(Duration::from_millis(80), true).await?;
        let abilities_reverted = pkts.iter().any(|p| {
            matches!(p, PlayClientbound::PlayerAbilities(ab) if !ab.flying && !ab.allow_flying)
        });
        sc.record(
            "BadPackets: SurvivalFlight (PlayerAbilities { flying: true })",
            if recs.iter().any(|r| r.check_name == "BadPackets") {
                format!(
                    "BLOCKED (BadPackets, vl={:.1}, abilities_reverted={abilities_reverted})",
                    recs[0].vl
                )
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }

    // ------------------------------------------------------------------------
    // 3.4 SelfAttack (`UseEntity(Attack)` targeting own `entity_id`)
    // ------------------------------------------------------------------------
    {
        h.reset(u18);
        c18.send_use_entity(e18, UseEntityAction::Attack).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        sc.record(
            "BadPackets: SelfAttack (UseEntity(Attack) on own entity_id)",
            if recs.iter().any(|r| r.check_name == "BadPackets") {
                format!("BLOCKED (BadPackets, vl={:.1}, cancelled=true)", recs[0].vl)
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }

    // ------------------------------------------------------------------------
    // 3.5 InventoryMove (`ClickWindow` while sprinting & while walking)
    // ------------------------------------------------------------------------
    for (label, sprinting, step_dz) in [
        ("BadPackets: InventoryMove (ClickWindow while sprinting)", true, 0.28_f64),
        (
            "BadPackets: InventoryMove (ClickWindow while walking, not sprinting)",
            false,
            0.21_f64,
        ),
    ] {
        h.reset(u18);
        h.teleport_ground(&mut c18, u18, Location::new(20.5, 4.0, 10.5, 0.0, 0.0, true))
            .await?;
        if sprinting {
            c18.send_entity_action(e18, EntityActionKind::StartSprinting, 0)
                .await?;
        } else {
            c18.send_entity_action(e18, EntityActionKind::StopSprinting, 0)
                .await?;
        }
        let mut z = 10.5_f64;
        // Build clean velocity over 3 ticks so cur_horiz & prev_horiz_speed > 0.15
        let mut vz = 0.0_f64;
        let fric = if sprinting {
            MC_GROUND_SPRINT_FRICTION
        } else {
            MC_GROUND_WALK_FRICTION
        };
        for _ in 0..4 {
            vz += MC_INPUT_SCALE * fric;
            z += vz.min(step_dz);
            c18.send_position_and_look(20.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= MC_STONE_SLIP;
        }
        // Send 4 ClickWindow packets spaced 52ms apart (with movement ticks so velocity stays live!)
        for i in 0..4_i16 {
            c18.send_click_window(0, 9 + i, 0, i + 1, 0, None).await?;
            tokio::time::sleep(Duration::from_millis(12)).await;
            vz += MC_INPUT_SCALE * fric;
            z += vz.min(step_dz);
            c18.send_position_and_look(20.5, 4.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(42)).await;
            vz *= MC_STONE_SLIP;
        }
        if sprinting {
            c18.send_entity_action(e18, EntityActionKind::StopSprinting, 0)
                .await?;
        }
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        let has_inv = recs.iter().any(|r| r.detail.contains("InventoryMove"));
        sc.record(
            label,
            if has_inv {
                format!(
                    "BLOCKED (BadPackets/InventoryMove, max_vl={:.1})",
                    recs.iter()
                        .filter(|r| r.detail.contains("InventoryMove"))
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (no InventoryMove VL)".to_string()
            },
            summarize_violations(&recs, &h.punishes_for(u18)),
        );
    }

    // Restore c18 back to hotbar slot 0 (step 3.2 switched to slot 3) so slot 36 items are held!
    c18.send_held_item_change(0).await?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.reset(u18);

    // ------------------------------------------------------------------------
    // 3.6 NoSlow eating Golden Apple while sprinting (1.8.9 AND 26.4.1)
    //     + Sneaky variant: eating Golden Apple at full walk speed (NOT sprinting!)
    // ------------------------------------------------------------------------
    for (ver_label, client, uuid, eid, start_x) in [
        ("1.8.9", &mut c18, u18, e18, 30.5_f64),
        ("26.4.1", &mut c26, u26, e26, 36.5_f64),
    ] {
        // (a) Eating Golden Apple while sprinting
        h.reset(uuid);
        h.handle
            .set_player_slot(uuid, 36, Some(ItemStack::new(GOLDEN_APPLE, 16, 0)));
        h.teleport_ground(client, uuid, Location::new(start_x, 4.0, 10.5, 0.0, 0.0, true))
            .await?;
        client
            .send_entity_action(eid, EntityActionKind::StartSprinting, 0)
            .await?;
        client
            .send_use_item(Some(ItemStack::new(GOLDEN_APPLE, 16, 0)))
            .await?;
        let mut z = 10.5_f64;
        let mut vz = 0.0_f64;
        for _ in 0..12 {
            vz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
            z += vz;
            client
                .send_position_and_look(start_x, 4.0, z, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz *= MC_STONE_SLIP;
        }
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        client
            .send_digging(5, BlockPos::new(0, 0, 0), 0)
            .await?;
        let recs = h
            .wait_for_violations(uuid, Duration::from_millis(250))
            .await;
        let pkts = client.collect_for(Duration::from_millis(60), true).await?;
        let setback = pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. }));
        sc.record(
            format!("NoSlow: Eating Golden Apple while sprinting [{ver_label}]"),
            if recs.iter().any(|r| r.check_name == "Speed") {
                format!(
                    "BLOCKED (Speed/NoSlow, max_vl={:.1}, setback={setback})",
                    recs.iter()
                        .filter(|r| r.check_name == "Speed")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (0 Speed VL)".to_string()
            },
            summarize_violations(&recs, &[]),
        );

        // (b) Sneaky NoSlow: eating Golden Apple while walking at full walk speed (sprinting=false!)
        h.reset(uuid);
        h.handle
            .set_player_slot(uuid, 36, Some(ItemStack::new(GOLDEN_APPLE, 16, 0)));
        h.teleport_ground(
            client,
            uuid,
            Location::new(start_x + 2.0, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        client
            .send_entity_action(eid, EntityActionKind::StopSprinting, 0)
            .await?;
        client
            .send_use_item(Some(ItemStack::new(GOLDEN_APPLE, 16, 0)))
            .await?;
        let mut z2 = 10.5_f64;
        let mut vz2 = 0.0_f64;
        for _ in 0..14 {
            vz2 += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            z2 += vz2;
            client
                .send_position_and_look(start_x + 2.0, 4.0, z2, 0.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vz2 *= MC_STONE_SLIP;
        }
        client
            .send_digging(5, BlockPos::new(0, 0, 0), 0)
            .await?;
        let recs2 = h
            .wait_for_violations(uuid, Duration::from_millis(250))
            .await;
        let pkts2 = client.collect_for(Duration::from_millis(60), true).await?;
        let setback2 = pkts2
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. }));
        sc.record(
            format!("NoSlow (Sneaky): Eating Golden Apple at full walk speed, sprint=false [{ver_label}]"),
            if recs2.iter().any(|r| r.check_name == "Speed") {
                format!(
                    "BLOCKED (Speed/Prediction, max_vl={:.1}, setback={setback2})",
                    recs2
                        .iter()
                        .filter(|r| r.check_name == "Speed")
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                "BYPASSED (0 Speed VL!)".to_string()
            },
            summarize_violations(&recs2, &[]),
        );
    }

    // ------------------------------------------------------------------------
    // 3.7 PostPacket on 1.8.9:
    //     PlayerPosition immediately followed by UseEntity / Animation / ClickWindow (10 ticks each)
    //     Use a fresh 1.8.9 client with ZERO pause-credit gap so we test pure PostPacket cleanly,
    //     AND then explicitly test the 160ms pause-credit PostPacket bypass!
    // ------------------------------------------------------------------------
    h.teleport_ground(
        &mut dummy,
        u_dummy,
        Location::new(45.5, 4.0, 12.5, 180.0, 0.0, true),
    )
    .await?;
    {
        let (mut c_post, u_post, _, _) = h
            .login_active(ProtocolVersion::V1_8_9, "RTPost189")
            .await?;
        h.teleport_ground(
            &mut c_post,
            u_post,
            Location::new(45.5, 4.0, 10.5, 0.0, 0.0, true),
        )
        .await?;
        // Wait > 2.6s while ticking cleanly at 50ms? Easier: send 5 clean ticks at 52ms; if teleport_ground
        // accidentally exceeded 150ms, burn off any pause_credit via 3 short 30ms ticks or wait cleanly.
        // Wait: 5 ticks of 45ms drains up to 25ms pause credit without triggering Timer!
        // Even cleaner: check `teleport_ground` only slept 120+15=135ms (<150ms), so 3 clean 50ms ticks is enough!
        for _ in 0..4 {
            c_post.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        for (label, mode) in [
            ("PostPacket [1.8.9]: PlayerPosition -> immediate UseEntity (12 ticks)", 0_u8),
            ("PostPacket [1.8.9]: PlayerPosition -> immediate Animation (12 ticks)", 1_u8),
            ("PostPacket [1.8.9]: PlayerPosition -> immediate ClickWindow (12 ticks)", 2_u8),
        ] {
            let (mut cp, up, ep, _) = h
                .login_active(ProtocolVersion::V1_8_9, &format!("RTPost_{mode}"))
                .await?;
            h.teleport_ground(&mut cp, up, Location::new(45.5, 4.0, 10.5, 0.0, 0.0, true))
                .await?;
            for _ in 0..3 {
                cp.send_player_on_ground(true).await?;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            h.reset(up);
            for tick in 0..12_i16 {
                let x_jit = 45.5 + if tick % 2 == 0 { 0.01 } else { 0.0 };
                if mode == 2 {
                    // `ClickWindow` elicits an immediate server `ConfirmTransaction` ACK which would
                    // otherwise let Linux Nagle separate `PlayerPosition` and `ClickWindow` by 40ms
                    // on a non-TCP_NODELAY socket. Priming with a no-op `StopSneaking` (0 server
                    // reply, does not touch `post_packet_buffer`) ensures `PlayerPosition` +
                    // `ClickWindow` flush together (dt=0ms) just like TCP_NODELAY!
                    cp.send_entity_action(ep, EntityActionKind::StopSneaking, 0)
                        .await?;
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                cp.send_position(x_jit, 4.0, 10.5, true).await?;
                match mode {
                    0 => {
                        cp.send_use_entity(e_dummy, UseEntityAction::Attack)
                            .await?;
                    }
                    1 => {
                        cp.send_animation().await?;
                    }
                    _ => {
                        cp.send_click_window(0, 9 + (tick % 4), 0, tick + 1, 0, None)
                            .await?;
                    }
                }
                tokio::time::sleep(Duration::from_millis(52)).await;
            }
            let recs = h
                .wait_for_violations(up, Duration::from_millis(250))
                .await;
            let has_post = recs.iter().any(|r| r.detail.contains("PostPacket"));
            sc.record(
                label,
                if has_post {
                    format!(
                        "BLOCKED (BadPackets/PostPacket, max_vl={:.1})",
                        recs.iter()
                            .filter(|r| r.detail.contains("PostPacket"))
                            .map(|r| r.vl)
                            .fold(0.0_f64, f64::max)
                    )
                } else {
                    "BYPASSED (no PostPacket VL)".to_string()
                },
                summarize_violations(&recs, &h.punishes_for(up)),
            );
            cp.disconnect().await?;
        }

        // 3.7d Sneaky PostPacket Bypass: 165ms movement pause arms `timer_pause_credit_ms=115ms`
        // for 2500ms, which NEVER drains while ticking at >= 50ms -> disables PostPacket for 2.5s!
        h.reset(u_post);
        tokio::time::sleep(Duration::from_millis(165)).await;
        for tick in 0..14_i16 {
            let x_jit = 45.5 + if tick % 2 == 0 { 0.01 } else { 0.0 };
            c_post.send_position(x_jit, 4.0, 10.5, true).await?;
            c_post.send_animation().await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        let recs_pause = h
            .wait_for_violations(u_post, Duration::from_millis(250))
            .await;
        let has_post_pause = recs_pause.iter().any(|r| r.detail.contains("PostPacket"));
        sc.record(
            "PostPacket (Sneaky) [1.8.9]: 165ms pause-credit arms 2.5s PostPacket immunity (14 ticks)",
            if has_post_pause {
                "BLOCKED (BadPackets/PostPacket)".to_string()
            } else {
                "BYPASSED (0 PostPacket VL!)".to_string()
            },
            format!(
                "checks_protocol.rs:558 suppresses PostPacket for 2500ms whenever timer_pause_credit_ms > 0 (never drained at >=50ms) | {}",
                summarize_violations(&recs_pause, &[])
            ),
        );

        c_post.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 3.8 TransactionSpoof: unknown ID -9999, duplicate replay, out-of-order ID
    // ------------------------------------------------------------------------
    // 3.8a Unknown ID -9999
    {
        h.reset(u18);
        c18.send_transaction_pong(-9999).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        sc.record(
            "TransactionSpoof: Unknown ID (-9999) [1.8.9]",
            if recs.iter().any(|r| r.check_name == "BadPackets") {
                format!("BLOCKED (BadPackets, vl={:.1})", recs[0].vl)
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }
    // 3.8b Duplicate replay of already-confirmed initial_tx_id
    {
        h.reset(u18);
        c18.send_transaction_pong(init_tx18).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        sc.record(
            format!("TransactionSpoof: Duplicate replay of confirmed ID ({init_tx18}) [1.8.9]"),
            if recs.iter().any(|r| r.check_name == "BadPackets") {
                format!("BLOCKED (BadPackets, vl={:.1})", recs[0].vl)
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }
    // 3.8c Out-of-order ID (answer tx2 before tx1)
    {
        h.reset(u18);
        let _ = c18.collect_for(Duration::from_millis(40), true).await?;
        h.handle.add_potion_effect(u18, 1, 0, 100);
        h.handle.add_potion_effect(u18, 8, 0, 100);
        let mut tx_ids = Vec::new();
        let dl = Instant::now() + Duration::from_secs(3);
        while tx_ids.len() < 2 && Instant::now() < dl {
            for pkt in c18.collect_for(Duration::from_millis(30), false).await? {
                if let PlayClientbound::TransactionPing { id } = pkt {
                    tx_ids.push(id);
                }
            }
        }
        anyhow::ensure!(tx_ids.len() >= 2, "expected >= 2 outbound TransactionPings");
        c18.send_transaction_pong(tx_ids[1]).await?;
        let recs = h
            .wait_for_violations(u18, Duration::from_millis(250))
            .await;
        sc.record(
            format!(
                "TransactionSpoof: Out-of-order ID ({} before {}) [1.8.9]",
                tx_ids[1], tx_ids[0]
            ),
            if recs.iter().any(|r| r.detail.contains("Out-of-order")) {
                format!("BLOCKED (BadPackets/OutOfOrder, vl={:.1})", recs[0].vl)
            } else {
                "BYPASSED".to_string()
            },
            summarize_violations(&recs, &[]),
        );
    }

    // ------------------------------------------------------------------------
    // 3.9 PingSpoof: reply TransactionPing in 2ms while deliberately delaying
    //     4 consecutive KeepAlive responses by 550ms!
    // ------------------------------------------------------------------------
    {
        // Fresh client so we control EVERY KeepAlive & TransactionPing explicitly!
        let mut ps = MockMcClient::connect_and_login_version(
            h.addr,
            ProtocolVersion::V1_8_9,
            "RTPingSpoof",
        )
        .await?;
        let (_, pre_seen) = ps
            .recv_until(Duration::from_secs(5), false, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;
        for pkt in &pre_seen {
            if let PlayClientbound::TransactionPing { id } = pkt {
                ps.send_transaction_pong(*id).await?;
            }
        }
        let u_ps = ps.uuid().unwrap();
        // Wait for initial TransactionPing if not already received
        if !h.server.anticheat().has_active_transactions(u_ps) {
            let dl = Instant::now() + Duration::from_secs(3);
            while !h.server.anticheat().has_active_transactions(u_ps) && Instant::now() < dl {
                for pkt in ps.collect_for(Duration::from_millis(30), false).await? {
                    if let PlayClientbound::TransactionPing { id } = pkt {
                        ps.send_transaction_pong(id).await?;
                    }
                }
            }
        }
        ps.send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        for _ in 0..6 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            ps.send_player_on_ground(true).await?;
        }
        h.reset(u_ps);

        // Hold every KeepAlive for 550ms while replying to every TransactionPing within 2ms!
        // Collect up to 4 delayed KeepAlives + 1 trailing TransactionPing trigger after KA #4.
        let mut delayed_kas: Vec<(i32, Instant)> = Vec::new();
        let mut ka_sent_count = 0usize;
        let mut flagged_after_ka: Option<usize> = None;
        let start = Instant::now();
        let deadline = start + Duration::from_secs(10);

        while Instant::now() < deadline {
            // Flush any KeepAlives whose 550ms delay has matured
            let now = Instant::now();
            let mut remaining = Vec::new();
            for (ka_id, due) in delayed_kas.drain(..) {
                if now >= due {
                    ps.send_keep_alive(ka_id).await?;
                    ka_sent_count += 1;
                    // After sending the 4th delayed KeepAlive, trigger 1 immediate TransactionPing
                    // so the 4th KeepAlive sample is evaluated promptly (in addition to natural 1.5s cycle).
                    if ka_sent_count == 4 {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        h.handle.add_potion_effect(u_ps, 1, 0, 40);
                    }
                } else {
                    remaining.push((ka_id, due));
                }
            }
            delayed_kas = remaining;

            // Drain incoming packets quickly and answer TransactionPings in <= 2ms!
            for pkt in ps.collect_for(Duration::from_millis(25), false).await? {
                match pkt {
                    PlayClientbound::TransactionPing { id } => {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        ps.send_transaction_pong(id).await?;
                    }
                    PlayClientbound::KeepAlive { keep_alive_id } => {
                        delayed_kas.push((keep_alive_id, Instant::now() + Duration::from_millis(550)));
                    }
                    _ => {}
                }
            }

            if h.violations_for(u_ps)
                .iter()
                .any(|r| r.detail.contains("PingSpoof"))
            {
                flagged_after_ka = Some(ka_sent_count);
                break;
            }
            if ka_sent_count >= 4 && delayed_kas.is_empty() {
                // Give a brief grace for the post-KA#4 TransactionPong to be processed
                tokio::time::sleep(Duration::from_millis(120)).await;
                for pkt in ps.collect_for(Duration::from_millis(40), false).await? {
                    if let PlayClientbound::TransactionPing { id } = pkt {
                        tokio::time::sleep(Duration::from_millis(2)).await;
                        ps.send_transaction_pong(id).await?;
                    }
                }
                tokio::time::sleep(Duration::from_millis(80)).await;
                if h.violations_for(u_ps)
                    .iter()
                    .any(|r| r.detail.contains("PingSpoof"))
                {
                    flagged_after_ka = Some(ka_sent_count);
                }
                break;
            }
        }

        let recs = h.violations_for(u_ps);
        let has_ps = recs.iter().any(|r| r.detail.contains("PingSpoof"));
        sc.record(
            format!(
                "PingSpoof: TxPong in 2ms + {ka_sent_count} consecutive KeepAlives delayed 550ms [1.8.9]"
            ),
            if has_ps {
                format!(
                    "BLOCKED (BadPackets/PingSpoof after KA#{}, vl={:.1})",
                    flagged_after_ka.unwrap_or(ka_sent_count),
                    recs.iter()
                        .filter(|r| r.detail.contains("PingSpoof"))
                        .map(|r| r.vl)
                        .fold(0.0_f64, f64::max)
                )
            } else {
                format!("BYPASSED after {ka_sent_count} delayed KeepAlives")
            },
            summarize_violations(&recs, &h.punishes_for(u_ps)),
        );
        ps.disconnect().await?;
    }

    println!("{}", sc.format_report());

    c18.disconnect().await?;
    c26.disconnect().await?;
    dummy.disconnect().await?;
    h.server.shutdown();
    Ok(())
}
