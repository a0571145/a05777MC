//! Real-TCP End-to-End integration test suite verifying Anticheat v3 upgrades
//! (`DEBUG_REPORT.md` P0/P1/P2 remediation):
//!
//! 1. `e2e_v3_20hz_tx_fair_reach_backtrack_and_unaccepted_pong_189`:
//!    - 20Hz combat-scoped `EntityPosBatch` transactions flow cleanly while nearby players move,
//!      with 0 FP on legit close-range melee hits.
//!    - Stalling `TransactionPong` (`>= 1.6s`) while continuing active movement ticks and attacking
//!      a victim's stale pre-stall ghost (`> 3.5` blocks away live) flags `Reach` (`FairReach` / `Backtrack`).
//!    - Sending `TransactionPong { id, accepted: false }` on `1.8.9` flags `BadPackets` (`Unaccepted`).
//! 2. `e2e_v3_micro_antikb_keepsprint_speed2_and_autoblock_189`:
//!    - `100%` legit knockback produces 0 FP; `92%` horizontal Micro-AntiKB across <= 4 hits
//!      accumulates `velocity_pred_buffer` and flags `Velocity` (`MicroAntiKB`).
//!    - `KeepSprint` catches sprinting attacks without `0.6x` slowdown BOTH under active Speed II
//!      AND during post-KB `kb_grace_ticks` (after landing with `confirmed_kbs` empty).
//!    - Same-tick `RELEASE_USE_ITEM -> Attack` on `1.8.9` flags `KillAura` (`AutoBlock-SameTick`),
//!      while legit 1.8.9 `Attack -> BlockPlace(-1)` block-hitting produces 0 FP.
//! 3. `e2e_v3_enemy_health_and_enchant_spoofing_opt_in_189_and_1214`:
//!    - Opt-in `hide_enemy_health_and_enchants = true` across real `1.8.9 (47)` and `1.21.4 (769)`
//!      clients: spoofs living enemy health -> `20.0`, absorption -> `0.0`, sword durability -> `0`
//!      with dummy Unbreaking I `(34, 1)` (hiding Sharpness V), dyed leather chestplate preserves
//!      `display.color = 0xFF0000` while hiding Protection III, wool preserves `damage = 14` with
//!      `count = 1`; self HUD & cooperative `friendly_fire = 3` teammates receive unspoofed values;
//!      dead enemy (`health == 0.0`) preserves `0.0` for death animations.
//! 4. `e2e_v3_bed_defense_shell_occlusion_and_self_break_zero_fp`:
//!    - Digging fully sealed inner End Stone through intact outer Wool around a Bed flags
//!      `BedFucker` (`DefenseOccluded`).
//!    - Breaking outer Wool first and immediately starting inner End Stone on the next tick gets 0 FP.
//! 5. `e2e_v3_adversarial_189_hotbar_swap_autoblock_mob_keepsprint_and_12b_walkout`:
//!    - Hotbar swap (`HeldItemChange`) out of 1.8.9 SwordBlock into immediate same-tick melee
//!      attack produces 0 `KillAura` (`AutoBlock-SameTick`) FP across 5 cycles.
//!    - Same-tick `C08(SwordBlock) -> C02(Attack)` bypass is closed and flags `KillAura` (`AutoBlock`).
//!    - Sprinting melee attacks on a BedWars mob (Iron Golem) produce 0 `KeepSprint` FP.
//!    - 12-block walk-out emits `TxEvent::EntityDestroy` so attacking from `x = 9.1` against a
//!      victim who walked out from `x = 11.5 -> 15.8` flags `Reach` immediately (P0-2 closed).
//! 6. `e2e_v3_adversarial_1214_and_2641_stationary_world_and_mc152728_zero_fp`:
//!    - Stationary `1.21.4 (769)` 5-CPS building (no movement packets for >= 1s) produces 0
//!      `Scaffold` (`FastPlace`) FP.
//!    - Stationary `1.21.4 (769)` jump-2-ticks -> land -> stand End Stone mining produces 0
//!      `FastBreak` FP.
//!    - `26.4.1 (779)` MC-152728 / `25w04a` sprint-eating Golden Apple at `0.2x` without
//!      `StopSprinting` produces 0 `Speed` (`NoSlow-SprintUse` / `NoSlow-PacketCycle`) FP.

use anyhow::Context;
use a05777mc_anticheat::CheckType;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{AnticheatViolationEvent, EventPriority, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{
    EntityActionKind, EntityMetadata, MetadataValue, PlayClientbound, UseEntityAction,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, EntityId, ItemStack, Location, ServerConfig,
    ServerLanguage,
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
/// Exact vanilla ground walk friction (`0.10 * (0.16277136 / 0.546^3)`).
const MC_GROUND_WALK_FRICTION: f64 =
    0.10 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
/// Exact vanilla ground sprint friction (`0.13 * (0.16277136 / 0.546^3)`).
const MC_GROUND_SPRINT_FRICTION: f64 =
    0.13 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
/// Vanilla input multiplier (`0.98F`).
const MC_INPUT_SCALE: f64 = 0.98;
/// Vanilla `PlayerDigging` statuses.
const DIG_START: u8 = 0;
const DIG_FINISH: u8 = 2;
const DIG_RELEASE_USE_ITEM: u8 = 5;

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;

fn start_ac_server(
    pvp: bool,
    hide_enemy_health_and_enchants: bool,
) -> anyhow::Result<(RunningServer, ViolationLog)> {
    let ac = AnticheatConfig {
        hide_enemy_health_and_enchants,
        ..Default::default()
    };

    let mut cfg = ServerConfig {
        language: ServerLanguage::En,
        anticheat: ac,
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
                "ac-v3-review-e2e",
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
        "[{name} {ver}] anticheat transactions did not activate after TransactionPong({initial_tx_id})"
    );

    // Confirm initial spawn coordinates and tick cleanly past the 5-tick join exemption.
    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    for _ in 0..7 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        client.send_player_on_ground(true).await?;
    }
    tokio::time::sleep(Duration::from_millis(52)).await;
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
    let _ = client.collect_for(Duration::from_millis(20), true).await?;
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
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

fn has_check_matching<F>(log: &ViolationLog, uuid: Uuid, check: CheckType, pred: F) -> bool
where
    F: Fn(&ViolationRecord) -> bool,
{
    let en = check.localized_name(ServerLanguage::En);
    let zh = check.localized_name(ServerLanguage::Zh);
    log.lock().unwrap().iter().any(|r| {
        r.uuid == uuid
            && (r.check_name == en || r.check_name == zh)
            && pred(r)
    })
}

async fn wait_for_check_matching<F>(
    log: &ViolationLog,
    uuid: Uuid,
    check: CheckType,
    wait: Duration,
    pred: F,
) -> bool
where
    F: Fn(&ViolationRecord) -> bool,
{
    let deadline = Instant::now() + wait;
    loop {
        if has_check_matching(log, uuid, check, &pred) {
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

/// Waits for `EntityVelocity` + its trailing negative `TransactionPing`, echoes `TransactionPong`,
/// and lets the server promote the knockback into `confirmed_kbs`.
async fn receive_and_confirm_velocity(
    client: &mut MockMcClient,
    label: &str,
) -> anyhow::Result<()> {
    let mut saw_vel = false;
    let mut vel_tx_id = None;
    let deadline = Instant::now() + Duration::from_secs(3);
    while vel_tx_id.is_none() && Instant::now() < deadline {
        let pkts = client
            .collect_for(Duration::from_millis(25), false)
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
    tokio::time::sleep(Duration::from_millis(40)).await;
    Ok(())
}

/// Applies an exact Vanilla 1.8.9 knockback jump + parabolic air/landing arc along `+X` and
/// optionally settles on flat ground (`y = 4.0`). Returns the final `(x, z)` position.
async fn execute_kb_arc_x(
    client: &mut MockMcClient,
    start_x: f64,
    start_z: f64,
    yaw: f32,
    kb_vx: f64,
    kb_vy: f64,
    settle_ground_ticks: usize,
) -> anyhow::Result<(f64, f64)> {
    // Tick 1 (takeoff from flat stone ground: `was_on_ground == true` -> end-of-tick drag is `MC_STONE_SLIP`!).
    let mut x = start_x + kb_vx;
    let mut y = 4.0 + kb_vy;
    let mut vx = kb_vx * MC_STONE_SLIP;
    let mut vy = (kb_vy - 0.08) * MC_GRAVITY_DRAG;

    client
        .send_position_and_look(x, y, start_z, yaw, 0.0, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;

    for _ in 0..24 {
        let next_x = x + vx;
        let next_y = y + vy;
        if next_y <= 4.0 && vy < 0.0 {
            // Landing tick started airborne (`was_on_ground == false`), so end-of-tick drag is `0.91`.
            x = next_x;
            y = 4.0;
            client
                .send_position_and_look(x, y, start_z, yaw, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            vx *= 0.91;
            break;
        }
        x = next_x;
        y = next_y;
        client
            .send_position_and_look(x, y, start_z, yaw, 0.0, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        vx *= 0.91;
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
    }

    // Decelerate to rest on ground so subsequent ticks start from a clean stationary baseline.
    for _ in 0..settle_ground_ticks {
        if vx.abs() < 0.005 {
            vx = 0.0;
        }
        x += vx;
        client
            .send_position_and_look(x, 4.0, start_z, yaw, 0.0, true)
            .await?;
        let _ = client.collect_for(Duration::from_millis(52), true).await?;
        vx *= MC_STONE_SLIP;
    }

    Ok((x, start_z))
}

/// Extracts `(health, absorption)` from version-specific decoded `EntityMetadata`.
fn extract_health_and_absorption(
    ver: ProtocolVersion,
    meta: &EntityMetadata,
) -> (Option<f32>, Option<f32>) {
    let (health_idx, abs_idx) = if ver.protocol >= 755 {
        (9u8, 15u8)
    } else {
        (6u8, 17u8)
    };
    let health = match meta.get(health_idx) {
        Some(MetadataValue::Float(v)) => Some(*v),
        _ => None,
    };
    let absorption = match meta.get(abs_idx) {
        Some(MetadataValue::Float(v)) => Some(*v),
        _ => None,
    };
    (health, absorption)
}

// ============================================================================
// TEST 1: 20Hz Combat-Scoped EntityPosBatch Tx, FairReach Backtrack & Unaccepted Pong
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v3_20hz_tx_fair_reach_backtrack_and_unaccepted_pong_189() -> anyhow::Result<()> {
    let (server, v_log) = start_ac_server(true, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut alice, alice_uuid, _alice_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "AliceBT", &server, &handle).await?;
    let (mut bob, bob_uuid, bob_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "BobBT", &server, &handle).await?;

    // Place Alice and Bob 2.0 blocks apart (well within 12-block combat tx scope).
    let alice_loc = Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true);
    let bob_start = Location::new(0.5, 4.0, 2.5, 180.0, 0.0, true);
    teleport_ground_active(&mut alice, &handle, alice_uuid, alice_loc).await?;
    teleport_ground_active(&mut bob, &handle, bob_uuid, bob_start).await?;

    // Drain any initial spawn/teleport traffic so both players track each other cleanly.
    let _ = alice.collect_for(Duration::from_millis(120), true).await?;
    let _ = bob.collect_for(Duration::from_millis(120), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);
    reset_player_ac_state(&server, &v_log, bob_uuid);

    // --- 1A: 20Hz combat-scoped EntityPosBatch transactions + legit close-range melee (0 FP) ---
    let mut bob_z = 2.5_f64;
    let mut bob_vz = 0.0_f64;
    let mut alice_tx_pings_during_bob_move = 0usize;
    let mut alice_saw_bob_move = false;

    // Bob takes 6 vanilla walking steps along +Z (stays within 2.5..3.1 blocks) while Alice
    // answers every combat-scoped TransactionPing in FIFO order.
    for _ in 0..6 {
        bob_vz += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
        bob_z += bob_vz;
        bob_vz *= MC_STONE_SLIP;
        bob.send_position_and_look(0.5, 4.0, bob_z, 0.0, 0.0, true)
            .await?;
        alice.send_player_on_ground(true).await?;

        let a_pkts = alice.collect_for(Duration::from_millis(55), true).await?;
        for pkt in &a_pkts {
            match pkt {
                PlayClientbound::TransactionPing { id } if *id < 0 => {
                    alice_tx_pings_during_bob_move += 1;
                }
                PlayClientbound::EntityRelativeMove { entity_id, .. }
                | PlayClientbound::EntityLookAndRelativeMove { entity_id, .. }
                | PlayClientbound::EntityTeleport { entity_id, .. }
                    if *entity_id == bob_eid =>
                {
                    alice_saw_bob_move = true;
                }
                _ => {}
            }
        }
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }
    assert!(
        alice_saw_bob_move,
        "Alice must observe Bob's entity movement packets within 12-block radius"
    );
    assert!(
        alice_tx_pings_during_bob_move >= 3,
        "Expected 20Hz combat-scoped EntityPosBatch TransactionPings when Bob moved nearby, got {alice_tx_pings_during_bob_move}"
    );

    // Move Bob back to z = 2.5 cleanly and let Alice confirm & converge 3-tick lerp.
    teleport_ground_active(&mut bob, &handle, bob_uuid, bob_start).await?;
    for _ in 0..5 {
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        alice
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
    }
    let _ = alice.collect_for(Duration::from_millis(50), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);

    // Perform 3 legit close-range melee hits on Bob (distance ~1.7 blocks, aiming straight at Bob).
    for _ in 0..3 {
        alice.send_animation().await?;
        alice
            .send_use_entity(bob_eid, UseEntityAction::Attack)
            .await?;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(52)).await;
            alice
                .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
                .await?;
            let _ = alice.collect_for(Duration::from_millis(5), true).await?;
        }
        handle.set_health(bob_uuid, 20.0, 20);
        let _ = bob.collect_for(Duration::from_millis(10), true).await?;
    }
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    assert_zero_violations(&v_log, alice_uuid, "1A legit close-range melee hits");

    // --- 1B: Stall TransactionPong (>= 1.6s) + active movement + Backtrack attack -> FairReach ---
    // Re-anchor Bob at z = 2.5 and make sure Alice confirms it with zero pending transactions.
    teleport_ground_active(&mut bob, &handle, bob_uuid, bob_start).await?;
    for _ in 0..5 {
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        alice
            .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
    }
    let _ = alice.collect_for(Duration::from_millis(60), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);
    reset_player_ac_state(&server, &v_log, bob_uuid);

    // Alice now WITHHOLDS all TransactionPongs (Backtrack / FakeLag) while continuing to send
    // active movement ticks every 52ms, and Bob walks smoothly away from z = 2.5 to z > 6.5!
    let mut stalled_tx_ids: Vec<i32> = Vec::new();
    let mut bob_walk_z = 2.5_f64;
    let mut bob_walk_vz = 0.0_f64;
    let stall_begin = Instant::now();

    for step in 0..36u32 {
        // Bob walks smoothly away along +Z using exact vanilla ground walk physics.
        if bob_walk_z < 6.8 {
            bob_walk_vz += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
            bob_walk_z += bob_walk_vz;
            bob_walk_vz *= MC_STONE_SLIP;
            bob.send_position_and_look(0.5, 4.0, bob_walk_z, 0.0, 0.0, true)
                .await?;
        } else {
            bob.send_player_on_ground(true).await?;
        }

        // Alice continues active movement ticks (slight yaw jitter keeping aim on stale z=2.5 ghost)
        // while refusing to echo TransactionPong!
        let tiny_yaw = if step % 2 == 0 { 0.0 } else { 0.4 };
        alice
            .send_position_and_look(0.5, 4.0, 0.5, tiny_yaw, 0.0, true)
            .await?;

        let a_pkts = alice.collect_for(Duration::from_millis(52), false).await?;
        for pkt in a_pkts {
            match pkt {
                PlayClientbound::TransactionPing { id } => stalled_tx_ids.push(id),
                PlayClientbound::KeepAlive { keep_alive_id } => {
                    alice.send_keep_alive(keep_alive_id).await?;
                }
                _ => {}
            }
        }
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }

    assert!(
        stall_begin.elapsed() >= Duration::from_millis(1_600),
        "expected >= 1.6s transaction stall before backtrack strike"
    );
    assert!(
        bob_walk_z > 6.0,
        "expected Bob live position > 6.0 blocks away from Alice (z=0.5), got z={bob_walk_z:.2}"
    );
    assert!(
        !stalled_tx_ids.is_empty(),
        "expected Alice to have received unconfirmed combat-scoped TransactionPings during stall"
    );

    // Alice attacks Bob's stale pre-stall ghost at (0.5, 4.0, 2.5) while Bob's live position is > 6.0!
    alice
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    alice.send_animation().await?;
    alice
        .send_use_entity(bob_eid, UseEntityAction::Attack)
        .await?;

    let flagged_fair_reach = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::Reach,
        Duration::from_millis(600),
        |r| r.detail.contains("FairReach") || r.detail.contains("Backtrack"),
    )
    .await;
    assert!(
        flagged_fair_reach,
        "Stalled Backtrack attack on stale z=2.5 ghost (live Bob z={bob_walk_z:.2}) must flag Reach (FairReach/Backtrack); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    // --- 1C: Send TransactionPong { id, accepted: false } on 1.8.9 -> BadPackets (Unaccepted) ---
    reset_player_ac_state(&server, &v_log, alice_uuid);
    let target_tx_id = stalled_tx_ids[0];
    alice
        .send_transaction_pong_with_accepted(target_tx_id, false)
        .await?;

    let flagged_unaccepted = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::BadPackets,
        Duration::from_millis(600),
        |r| r.detail.contains("Unaccepted"),
    )
    .await;
    assert!(
        flagged_unaccepted,
        "1.8.9 TransactionPong(id={target_tx_id}, accepted=false) must flag BadPackets (Unaccepted); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    alice.disconnect().await?;
    bob.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 2: Micro-AntiKB (92% vs 100%), KeepSprint (Speed II & kb_grace), AutoBlock-SameTick
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v3_micro_antikb_keepsprint_speed2_and_autoblock_189() -> anyhow::Result<()> {
    let (server, v_log) = start_ac_server(true, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut alice, alice_uuid, alice_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "AliceV3", &server, &handle).await?;
    let (mut dummy, dummy_uuid, dummy_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "DummyV3", &server, &handle).await?;

    // Place Dummy out of the way during the Velocity phase.
    teleport_ground_active(
        &mut dummy,
        &handle,
        dummy_uuid,
        Location::new(-15.5, 4.0, 0.5, 180.0, 0.0, true),
    )
    .await?;

    // --- 2A (i): 100% legit knockback -> 0 FP ---
    let mut cur_x = 0.5_f64;
    let cur_z = 0.5_f64;
    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(cur_x, 4.0, cur_z, 0.0, 0.0, true),
    )
    .await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);

    for hit in 1..=2 {
        handle.apply_velocity_with_grace(alice_uuid, 0.40, 0.40, 0.0, 0);
        receive_and_confirm_velocity(&mut alice, &format!("100% legit KB hit {hit}")).await?;
        let (nx, _) = execute_kb_arc_x(&mut alice, cur_x, cur_z, 0.0, 0.40, 0.40, 4).await?;
        cur_x = nx;
    }
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    assert_zero_violations(&v_log, alice_uuid, "2A(i) 100% legit KB");

    // --- 2A (ii): 92% horizontal Micro-AntiKB across <= 4 hits -> Velocity (MicroAntiKB) ---
    let mut saw_micro_antikb = false;
    for hit in 1..=4 {
        handle.apply_velocity_with_grace(alice_uuid, 0.40, 0.40, 0.0, 0);
        receive_and_confirm_velocity(&mut alice, &format!("92% micro-AntiKB hit {hit}")).await?;
        let (nx, _) =
            execute_kb_arc_x(&mut alice, cur_x, cur_z, 0.0, 0.40 * 0.92, 0.40, 5).await?;
        cur_x = nx;
        if wait_for_check_matching(
            &v_log,
            alice_uuid,
            CheckType::Velocity,
            Duration::from_millis(120),
            |r| r.detail.contains("MicroAntiKB"),
        )
        .await
        {
            saw_micro_antikb = true;
            break;
        }
    }
    assert!(
        saw_micro_antikb,
        "92% horizontal Micro-AntiKB across 4 hits must accumulate velocity_pred_buffer and flag Velocity (MicroAntiKB); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    // --- 2B (i): KeepSprint under Speed II potion (`effect_id=1, amp=1`) ---
    reset_player_ac_state(&server, &v_log, alice_uuid);
    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut dummy,
        &handle,
        dummy_uuid,
        Location::new(0.5, 4.0, 4.8, 180.0, 0.0, true),
    )
    .await?;
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    let _ = dummy.collect_for(Duration::from_millis(80), true).await?;

    // Grant Speed II (effect_id = 1, amplifier = 1 -> speed multiplier 1.4x) and confirm tx.
    handle.add_potion_effect(alice_uuid, 1, 1, 400);
    let _ = alice.collect_for(Duration::from_millis(100), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);

    // Warm up Speed II sprinting along +Z for 6 ticks, then attack Dummy on 4 consecutive ticks
    // WITHOUT applying vanilla 0.6x hit slowdown (KeepSprint!).
    let speed2_sprint_friction = MC_GROUND_SPRINT_FRICTION * 1.4;
    let mut z = 0.5_f64;
    let mut vz = 0.0_f64;
    alice
        .send_entity_action(alice_eid, EntityActionKind::StartSprinting, 0)
        .await?;
    for _ in 0..6 {
        vz += MC_INPUT_SCALE * speed2_sprint_friction;
        z += vz;
        vz *= MC_STONE_SLIP;
        alice
            .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    assert_zero_violations(&v_log, alice_uuid, "2B(i) Speed II legit sprint warm-up");

    for _ in 0..4 {
        // Re-assert sprint + attack Dummy straight ahead (within 0.6..2.6 blocks), then keep full
        // 1.0x Speed II sprint velocity instead of multiplying vz by 0.6!
        alice
            .send_entity_action(alice_eid, EntityActionKind::StartSprinting, 0)
            .await?;
        alice.send_animation().await?;
        alice
            .send_use_entity(dummy_eid, UseEntityAction::Attack)
            .await?;
        vz += MC_INPUT_SCALE * speed2_sprint_friction;
        z += vz;
        vz *= MC_STONE_SLIP;
        alice
            .send_position_and_look(0.5, 4.0, z, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        handle.set_health(dummy_uuid, 20.0, 20);
        let _ = dummy.collect_for(Duration::from_millis(5), true).await?;
    }
    let saw_ks_speed2 = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::Speed,
        Duration::from_millis(500),
        |r| r.detail.contains("KeepSprint") || r.detail.contains("0.6x"),
    )
    .await;
    assert!(
        saw_ks_speed2,
        "KeepSprint while Speed II is active must flag Speed (KeepSprint); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    // --- 2B (ii): KeepSprint during post-KB `kb_grace_ticks` (after landing, `confirmed_kbs` empty) ---
    handle.remove_potion_effect(alice_uuid, 1);
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(15.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    // Place Dummy ahead of Alice's post-KB landing position (`x ~ 18.2`, sprint along `+Z` to `z ~ 4.5`).
    // First apply KB along +X with extra_movement_grace_ticks = 40 so `kb_grace_ticks > 0`
    // remains active across the entire post-landing sprint-attack window!
    reset_player_ac_state(&server, &v_log, alice_uuid);

    handle.apply_velocity_with_grace(alice_uuid, 0.40, 0.40, 0.0, 40);
    receive_and_confirm_velocity(&mut alice, "2B(ii) pre-KeepSprint KB").await?;
    let (land_x, _) = execute_kb_arc_x(&mut alice, 15.5, 0.5, 0.0, 0.40, 0.40, 5).await?;

    // Teleport Dummy directly ahead of `land_x` at `z = 4.2` so Alice stays in melee reach while sprinting +Z.
    teleport_ground_active(
        &mut dummy,
        &handle,
        dummy_uuid,
        Location::new(land_x, 4.0, 4.2, 180.0, 0.0, true),
    )
    .await?;
    let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    alice
        .send_position_and_look(land_x, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(52)).await;

    // Sprint +Z toward Dummy for 5 warm-up ticks, then 4 KeepSprint attack ticks STILL inside `kb_grace_ticks > 0`!
    let mut kz = 0.5_f64;
    let mut kvz = 0.0_f64;
    alice
        .send_entity_action(alice_eid, EntityActionKind::StartSprinting, 0)
        .await?;
    for _ in 0..5 {
        kvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        kz += kvz;
        kvz *= MC_STONE_SLIP;
        alice
            .send_position_and_look(land_x, 4.0, kz, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    assert_zero_violations(&v_log, alice_uuid, "2B(ii) post-KB landing + sprint warm-up");
    for _ in 0..4 {
        alice
            .send_entity_action(alice_eid, EntityActionKind::StartSprinting, 0)
            .await?;
        alice.send_animation().await?;
        alice
            .send_use_entity(dummy_eid, UseEntityAction::Attack)
            .await?;
        kvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        kz += kvz;
        kvz *= MC_STONE_SLIP;
        alice
            .send_position_and_look(land_x, 4.0, kz, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        handle.set_health(dummy_uuid, 20.0, 20);
        let _ = dummy.collect_for(Duration::from_millis(5), true).await?;
    }
    let saw_ks_kb_grace = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::Speed,
        Duration::from_millis(500),
        |r| r.detail.contains("KeepSprint") || r.detail.contains("0.6x"),
    )
    .await;
    assert!(
        saw_ks_kb_grace,
        "KeepSprint during post-KB kb_grace_ticks must flag Speed (KeepSprint); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    // --- 2C: Legit 1.8.9 block-hitting (0 FP) vs AutoBlock-SameTick (KillAura) ---
    let sword = ItemStack::new(276, 1, 0);
    assert!(handle.set_player_slot(alice_uuid, 36, Some(sword.clone())));
    alice.send_held_item_change(0).await?;

    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(-5.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut dummy,
        &handle,
        dummy_uuid,
        Location::new(-5.5, 4.0, 2.5, 180.0, 0.0, true),
    )
    .await?;
    // Ensure Alice's timer_pause_credit_ms is cleanly drained via steady 52ms ticks.
    for _ in 0..8 {
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    reset_player_ac_state(&server, &v_log, alice_uuid);

    // (i) Legit 1.8.9 block-hitting: Attack -> BlockPlace(-1) -> hold 2-3 ticks -> RELEASE_USE_ITEM
    //     -> wait next tick -> Attack -> BlockPlace(-1) => 0 FP!
    for cycle in 0..4 {
        alice.send_animation().await?;
        alice
            .send_use_entity(dummy_eid, UseEntityAction::Attack)
            .await?;
        alice.send_use_item(Some(sword.clone())).await?;

        let hold_ticks = if cycle % 2 == 0 { 2 } else { 3 };
        for _ in 0..hold_ticks {
            alice
                .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
                .await?;
            let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        }
        // Release sword block, then advance to the NEXT client tick before attacking again.
        alice
            .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
            .await?;
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        handle.set_health(dummy_uuid, 20.0, 20);
        let _ = dummy.collect_for(Duration::from_millis(5), true).await?;
    }
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    assert_zero_violations(
        &v_log,
        alice_uuid,
        "2C(i) legit 1.8.9 Attack -> BlockPlace(-1) block-hitting",
    );

    // (ii) Cheat: 1.8.9 same-tick RELEASE_USE_ITEM -> Attack => KillAura (AutoBlock-SameTick)!
    // Arm sword block first.
    alice.send_use_item(Some(sword.clone())).await?;
    alice
        .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    let _ = alice.collect_for(Duration::from_millis(52), true).await?;

    for _ in 0..4 {
        // Fresh client tick boundary, then RELEASE_USE_ITEM + Animation + Attack + re-block
        // ALL inside the exact same client tick (< 5ms apart)!
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        alice
            .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
            .await?;
        alice.send_animation().await?;
        alice
            .send_use_entity(dummy_eid, UseEntityAction::Attack)
            .await?;
        alice.send_use_item(Some(sword.clone())).await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;

        // Intervening hold tick so client_tick_counter advances cleanly between cycles.
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        handle.set_health(dummy_uuid, 20.0, 20);
        let _ = dummy.collect_for(Duration::from_millis(5), true).await?;
    }
    let saw_ab_same_tick = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::KillAura,
        Duration::from_millis(600),
        |r| r.detail.contains("AutoBlock-SameTick"),
    )
    .await;
    assert!(
        saw_ab_same_tick,
        "1.8.9 same-tick RELEASE_USE_ITEM -> Attack must flag KillAura (AutoBlock-SameTick); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    alice.disconnect().await?;
    dummy.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 3: Opt-in Enemy Health, Absorption & Equipment Spoofing on 1.8.9 & 1.21.4
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v3_enemy_health_and_enchant_spoofing_opt_in_189_and_1214() -> anyhow::Result<()> {
    let (server, _v_log) = start_ac_server(true, true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    assert!(
        server.anticheat().hide_enemy_health_and_enchants(),
        "hide_enemy_health_and_enchants must be enabled on this server"
    );

    // Connect Target (1.8.9), cooperative teammates Ally189 (1.8.9) & Ally1214 (1.21.4),
    // and enemies Enemy189 (1.8.9) & Enemy1214 (1.21.4).
    let (mut target, target_uuid, target_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "TargetSpf", &server, &handle)
            .await?;
    let (mut ally189, ally189_uuid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Ally189", &server, &handle).await?;
    let (mut ally1214, ally1214_uuid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Ally1214", &server, &handle)
            .await?;
    let (mut enemy189, enemy189_uuid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "Enemy189", &server, &handle)
            .await?;
    let (mut enemy1214, _enemy1214_uuid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Enemy1214", &server, &handle)
            .await?;

    // Configure cooperative BedWars team (`see_friendly_invisibles = true` -> `friendly_fire = 3`)
    // for Ally189 & Ally1214 with TargetSpf, and a cosmetic non-cooperative rank team
    // (`see_friendly_invisibles = false` -> `friendly_fire = 1`) for Enemy189 to prove
    // cosmetic rank teams never leak enemy stats.
    handle.set_tablist_team_ex(ally189_uuid, "bw_red", "TargetSpf", "§c", "", 12, true);
    handle.set_tablist_team_ex(ally189_uuid, "bw_red", "Ally189", "§c", "", 12, true);
    handle.set_tablist_team_ex(ally1214_uuid, "bw_red", "TargetSpf", "§c", "", 12, true);
    handle.set_tablist_team_ex(ally1214_uuid, "bw_red", "Ally1214", "§c", "", 12, true);

    handle.set_tablist_team(enemy189_uuid, "rank_vip", "TargetSpf", "§a[VIP] ", "", 10);
    handle.set_tablist_team(enemy189_uuid, "rank_vip", "Enemy189", "§a[VIP] ", "", 10);

    // Drain initial spawn/team traffic so all viewers are cleanly tracking TargetSpf.
    for c in [
        &mut target,
        &mut ally189,
        &mut ally1214,
        &mut enemy189,
        &mut enemy1214,
    ] {
        let _ = c.collect_for(Duration::from_millis(120), true).await?;
    }

    // --- 3A: Living enemy health (8.0) + absorption (4.0) spoofing vs self HUD & teammates ---
    handle.set_health(target_uuid, 8.0, 20);
    handle.add_potion_effect(target_uuid, 22, 0, 400); // Absorption I = 4.0 hearts

    // Target (self HUD): UpdateHealth == 8.0 AND EntityMetadata health == 8.0, absorption == 4.0.
    let target_pkts = target.collect_for(Duration::from_millis(250), true).await?;
    assert!(
        target_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::UpdateHealth { health, .. } if (*health - 8.0).abs() < 1e-4
        )),
        "Target self HUD must receive unspoofed UpdateHealth(8.0); got: {target_pkts:?}"
    );
    let self_meta = target_pkts
        .iter()
        .rev()
        .find_map(|p| match p {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } if *entity_id == target_eid => Some(metadata),
            _ => None,
        })
        .context("Target did not receive self EntityMetadata after Absorption effect")?;
    assert_eq!(
        extract_health_and_absorption(ProtocolVersion::V1_8_9, self_meta),
        (Some(8.0), Some(4.0)),
        "Target self EntityMetadata must preserve exact health=8.0 & absorption=4.0"
    );

    // Helper to wait for the latest EntityMetadata for `target_eid` that includes absorption.
    async fn recv_target_meta(
        client: &mut MockMcClient,
        ver: ProtocolVersion,
        target_eid: EntityId,
        label: &str,
    ) -> anyhow::Result<(f32, f32)> {
        let pkts = client.collect_for(Duration::from_millis(250), true).await?;
        let pair = pkts
            .iter()
            .rev()
            .find_map(|p| match p {
                PlayClientbound::EntityMetadata {
                    entity_id,
                    metadata,
                } if *entity_id == target_eid => {
                    let (h, a) = extract_health_and_absorption(ver, metadata);
                    match (h, a) {
                        (Some(hv), Some(av)) => Some((hv, av)),
                        _ => None,
                    }
                }
                _ => None,
            });
        pair.with_context(|| {
            format!("[{label} {ver}] missing EntityMetadata(health, absorption) for target {target_eid:?}")
        })
    }

    // Cooperative teammates (`friendly_fire = 3`) receive UNSPOOFED health=8.0 & absorption=4.0!
    assert_eq!(
        recv_target_meta(&mut ally189, ProtocolVersion::V1_8_9, target_eid, "Ally189").await?,
        (8.0, 4.0),
        "1.8.9 cooperative teammate must receive unspoofed health=8.0 & absorption=4.0"
    );
    assert_eq!(
        recv_target_meta(
            &mut ally1214,
            ProtocolVersion::V1_21_4,
            target_eid,
            "Ally1214"
        )
        .await?,
        (8.0, 4.0),
        "1.21.4 cooperative teammate must receive unspoofed health=8.0 & absorption=4.0"
    );

    // Enemies receive SPOOFED health=20.0 & absorption=0.0 on BOTH 1.8.9 and 1.21.4!
    assert_eq!(
        recv_target_meta(
            &mut enemy189,
            ProtocolVersion::V1_8_9,
            target_eid,
            "Enemy189"
        )
        .await?,
        (20.0, 0.0),
        "1.8.9 enemy must receive spoofed health=20.0 & absorption=0.0"
    );
    assert_eq!(
        recv_target_meta(
            &mut enemy1214,
            ProtocolVersion::V1_21_4,
            target_eid,
            "Enemy1214"
        )
        .await?,
        (20.0, 0.0),
        "1.21.4 enemy must receive spoofed health=20.0 & absorption=0.0"
    );

    // --- 3B: Equipment spoofing (Sharpness V sword, dyed Prot III leather chestplate, 16 red wool) ---
    let sharp5_sword = ItemStack::new(276, 1, 50).with_enchants(&[(16, 5)]);
    let dyed_prot3_chest = ItemStack::new(299, 1, 20)
        .with_leather_color(0xFF0000)
        .with_enchants(&[(0, 3)]);
    let red_wool_16 = ItemStack::new(35, 16, 14);

    // Equip sword (hotbar slot 0 = inv slot 36 -> eq slot 0) and chestplate (inv slot 6 -> eq slot 3).
    assert!(handle.set_player_slot(target_uuid, 36, Some(sharp5_sword.clone())));
    assert!(handle.set_player_slot(target_uuid, 6, Some(dyed_prot3_chest.clone())));

    // Self SetSlot remains 100% unspoofed!
    let self_slot_pkts = target.collect_for(Duration::from_millis(200), true).await?;
    let self_sword = self_slot_pkts
        .iter()
        .rev()
        .find_map(|p| match p {
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item: Some(it),
            } => Some(it.clone()),
            _ => None,
        })
        .context("Target missing self SetSlot(36) for Sharpness V sword")?;
    assert_eq!(self_sword.damage, 50);
    assert_eq!(self_sword.enchants(), vec![(16, 5)]);

    let self_chest = self_slot_pkts
        .iter()
        .rev()
        .find_map(|p| match p {
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 6,
                item: Some(it),
            } => Some(it.clone()),
            _ => None,
        })
        .context("Target missing self SetSlot(6) for dyed leather chestplate")?;
    assert_eq!(self_chest.damage, 20);
    assert_eq!(self_chest.leather_color(), Some(0xFF0000));
    assert_eq!(self_chest.enchants(), vec![(0, 3)]);

    async fn recv_equipment_slot(
        client: &mut MockMcClient,
        target_eid: EntityId,
        expected_slot: i16,
        label: &str,
    ) -> anyhow::Result<ItemStack> {
        let (item, _) = client
            .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
                PlayClientbound::EntityEquipment {
                    entity_id,
                    slot,
                    item: Some(it),
                } if *entity_id == target_eid && *slot == expected_slot => Some(it.clone()),
                _ => None,
            })
            .await
            .with_context(|| {
                format!("[{label}] timed out waiting for EntityEquipment(slot={expected_slot})")
            })?;
        Ok(item)
    }

    // Teammates on 1.8.9 & 1.21.4 receive UNSPOOFED sword & chestplate!
    for (label, client) in [("Ally189", &mut ally189), ("Ally1214", &mut ally1214)] {
        let sw = recv_equipment_slot(client, target_eid, 0, label).await?;
        assert_eq!(sw.item_id, 276, "[{label}] sword item_id");
        assert_eq!(sw.damage, 50, "[{label}] teammate sword durability unspoofed");
        assert_eq!(sw.count, 1, "[{label}] sword count");
        assert_eq!(
            sw.enchants(),
            vec![(16, 5)],
            "[{label}] teammate must see real Sharpness V"
        );

        let ch = recv_equipment_slot(client, target_eid, 3, label).await?;
        assert_eq!(ch.item_id, 299, "[{label}] chestplate item_id");
        assert_eq!(ch.damage, 20, "[{label}] teammate chestplate durability unspoofed");
        assert_eq!(
            ch.leather_color(),
            Some(0xFF0000),
            "[{label}] teammate chestplate dye color"
        );
        assert_eq!(
            ch.enchants(),
            vec![(0, 3)],
            "[{label}] teammate must see real Protection III"
        );
    }

    // Enemies on 1.8.9 & 1.21.4 receive SPOOFED sword & chestplate!
    for (label, client) in [("Enemy189", &mut enemy189), ("Enemy1214", &mut enemy1214)] {
        let sw = recv_equipment_slot(client, target_eid, 0, label).await?;
        assert_eq!(sw.item_id, 276, "[{label}] sword item_id");
        assert_eq!(sw.damage, 0, "[{label}] enemy sword durability must be zeroed");
        assert_eq!(sw.count, 1, "[{label}] sword count");
        assert_eq!(
            sw.enchants(),
            vec![(34, 1)],
            "[{label}] enemy sword must replace Sharpness V with dummy Unbreaking I (34, 1)"
        );

        let ch = recv_equipment_slot(client, target_eid, 3, label).await?;
        assert_eq!(ch.item_id, 299, "[{label}] chestplate item_id");
        assert_eq!(
            ch.damage, 0,
            "[{label}] enemy chestplate durability must be zeroed"
        );
        assert_eq!(
            ch.leather_color(),
            Some(0xFF0000),
            "[{label}] enemy dyed leather chestplate MUST preserve display.color == 0xFF0000"
        );
        assert_eq!(
            ch.enchants(),
            vec![(34, 1)],
            "[{label}] enemy chestplate must hide Protection III behind dummy Unbreaking I (34, 1)"
        );
    }

    // Now equip 16 red wool (damage = 14, count = 16) in Target's held slot 36 -> eq slot 0.
    assert!(handle.set_player_slot(target_uuid, 36, Some(red_wool_16)));
    let self_wool_pkts = target.collect_for(Duration::from_millis(200), true).await?;
    let self_wool = self_wool_pkts
        .iter()
        .rev()
        .find_map(|p| match p {
            PlayClientbound::SetSlot {
                window_id: 0,
                slot: 36,
                item: Some(it),
            } => Some(it.clone()),
            _ => None,
        })
        .context("Target missing self SetSlot(36) for 16 red wool")?;
    assert_eq!(self_wool.item_id, 35);
    assert_eq!(self_wool.damage, 14);
    assert_eq!(self_wool.count, 16);

    for (label, client) in [("Ally189", &mut ally189), ("Ally1214", &mut ally1214)] {
        let wool = recv_equipment_slot(client, target_eid, 0, label).await?;
        assert_eq!(wool.item_id, 35, "[{label}] wool item_id");
        assert_eq!(wool.damage, 14, "[{label}] teammate wool color meta=14");
        assert_eq!(wool.count, 16, "[{label}] teammate wool count=16 unspoofed");
    }
    for (label, client) in [("Enemy189", &mut enemy189), ("Enemy1214", &mut enemy1214)] {
        let wool = recv_equipment_slot(client, target_eid, 0, label).await?;
        assert_eq!(wool.item_id, 35, "[{label}] wool item_id");
        assert_eq!(
            wool.damage, 14,
            "[{label}] enemy wool MUST preserve color damage=14 (non-damageable block)"
        );
        assert_eq!(
            wool.count, 1,
            "[{label}] enemy wool count MUST be clamped to 1"
        );
    }

    // --- 3C: Dead enemy (`health == 0.0`) still transmits `0.0` (death animation preserved!) ---
    handle.set_health(target_uuid, 0.0, 20);
    for (label, ver, client) in [
        ("Enemy189", ProtocolVersion::V1_8_9, &mut enemy189),
        ("Enemy1214", ProtocolVersion::V1_21_4, &mut enemy1214),
    ] {
        let (dead_hp, _) = recv_target_meta(client, ver, target_eid, label).await?;
        assert_eq!(
            dead_hp, 0.0,
            "[{label} {ver}] dead enemy health MUST remain 0.0 to preserve death animation"
        );
    }

    target.disconnect().await?;
    ally189.disconnect().await?;
    ally1214.disconnect().await?;
    enemy189.disconnect().await?;
    enemy1214.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 4: Bed Defense Shell Occlusion (`DefenseOccluded`) & Self-Break 0 FP
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v3_bed_defense_shell_occlusion_and_self_break_zero_fp() -> anyhow::Result<()> {
    let (server, v_log) = start_ac_server(false, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Build a Bed wrapped in inner End Stone + outer Wool shell at flat ground `y = 4`.
    let bed_foot = BlockPos::new(10, 4, 10);
    let bed_head = BlockPos::new(10, 4, 11);
    let inner_endstone = BlockPos::new(10, 4, 9);
    let outer_front_wool = BlockPos::new(10, 4, 8);

    handle.set_block(bed_foot, BlockState::new(block::BED, 0))?;
    handle.set_block(bed_head, BlockState::new(block::BED, 8))?;
    handle.set_block(inner_endstone, BlockState::new(block::END_STONE, 0))?;

    // Completely seal `inner_endstone` on all exposed faces (front, left, right, top, diagonals).
    for pos in [
        outer_front_wool,
        BlockPos::new(9, 4, 9),
        BlockPos::new(11, 4, 9),
        BlockPos::new(10, 5, 9),
        BlockPos::new(10, 5, 8),
        BlockPos::new(9, 4, 8),
        BlockPos::new(11, 4, 8),
        BlockPos::new(9, 5, 9),
        BlockPos::new(11, 5, 9),
    ] {
        handle.set_block(pos, BlockState::new(block::WOOL, 0))?;
    }
    let placed_at = Instant::now();

    let (mut miner, miner_uuid, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "BedMiner", &server, &handle)
            .await?;

    // Equip Shears (359) in hotbar slot 0 (slot 36) for fast, clean legit wool breaking.
    assert!(handle.set_player_slot(miner_uuid, 36, Some(ItemStack::new(359, 1, 0))));
    miner.send_held_item_change(0).await?;

    // Wait out the `recent_world_places` 1-RTT grace window before testing sealed occlusion.
    let grace_target = placed_at + Duration::from_millis(650);
    if Instant::now() < grace_target {
        tokio::time::sleep(grace_target - Instant::now()).await;
    }

    // Position miner directly in front of the outer wool looking at the defense shell.
    teleport_ground_active(
        &mut miner,
        &handle,
        miner_uuid,
        Location::new(10.5, 4.0, 6.8, 0.0, 20.0, true),
    )
    .await?;
    reset_player_ac_state(&server, &v_log, miner_uuid);

    // --- 4A: Digging sealed inner End Stone through intact outer Wool -> BedFucker (DefenseOccluded) ---
    miner.send_animation().await?;
    miner.send_digging(DIG_START, inner_endstone, 2).await?;

    let flagged_occluded = wait_for_check_matching(
        &v_log,
        miner_uuid,
        CheckType::BedFucker,
        Duration::from_millis(600),
        |r| r.detail.contains("DefenseOccluded"),
    )
    .await;
    assert!(
        flagged_occluded,
        "Digging sealed inner End Stone through intact outer Wool must flag BedFucker (DefenseOccluded); got: {:?}",
        violations_for(&v_log, miner_uuid)
    );
    assert_eq!(
        handle.get_block(inner_endstone)?.block_id(),
        block::END_STONE,
        "Sealed inner End Stone must remain intact"
    );

    // Wait out the cancelled-dig grace window (~550ms) with clean ticks and reset violations so
    // 4B tests genuine self-break exemption rather than 4A's cancelled-dig grace!
    for _ in 0..12 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        miner
            .send_position_and_look(10.5, 4.0, 6.8, 0.0, 20.0, true)
            .await?;
        let _ = miner.collect_for(Duration::from_millis(5), true).await?;
    }
    reset_player_ac_state(&server, &v_log, miner_uuid);

    // --- 4B: Legit break of outer Wool, then IMMEDIATELY start inner End Stone on next tick -> 0 FP ---
    // Vanilla Wool (hardness 0.8) with Shears (speed 5.0) takes 0.24s (5 ticks); mine for 7 ticks (~364ms).
    miner.send_animation().await?;
    miner.send_digging(DIG_START, outer_front_wool, 2).await?;
    for _ in 0..7 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        miner.send_animation().await?;
        miner.send_player_on_ground(true).await?;
    }
    miner.send_animation().await?;
    miner.send_digging(DIG_FINISH, outer_front_wool, 2).await?;

    // Very next tick (52ms): IMMEDIATELY start digging the newly exposed inner End Stone!
    tokio::time::sleep(Duration::from_millis(52)).await;
    miner.send_player_on_ground(true).await?;
    miner.send_animation().await?;
    miner.send_digging(DIG_START, inner_endstone, 2).await?;

    for _ in 0..4 {
        tokio::time::sleep(Duration::from_millis(52)).await;
        miner.send_player_on_ground(true).await?;
        let _ = miner.collect_for(Duration::from_millis(5), true).await?;
    }

    assert_eq!(
        handle.get_block(outer_front_wool)?,
        BlockState::AIR,
        "Legit outer Wool dig must have broken the block to AIR"
    );
    assert_zero_violations(
        &v_log,
        miner_uuid,
        "4B self-break outer Wool -> immediate next-tick START on inner End Stone",
    );

    miner.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 5: 1.8.9 Adversarial Hotbar-Swap AutoBlock, Same-Tick C08->C02, Mob KeepSprint & 12b Walk-Out
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v3_adversarial_189_hotbar_swap_autoblock_mob_keepsprint_and_12b_walkout(
) -> anyhow::Result<()> {
    let (server, v_log) = start_ac_server(true, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let world_name = server.world().name().to_string();

    let (mut alice, alice_uuid, alice_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "AdvAlice", &server, &handle).await?;
    let (mut bob, bob_uuid, bob_eid) =
        login_active_with_tx(addr, ProtocolVersion::V1_8_9, "AdvBob", &server, &handle).await?;

    // Equip Diamond Swords in hotbar slots 0 and 1 (inventory slots 36 & 37) for clean hotbar swaps.
    let sword = ItemStack::new(276, 1, 0);
    assert!(handle.set_player_slot(alice_uuid, 36, Some(sword.clone())));
    assert!(handle.set_player_slot(alice_uuid, 37, Some(sword.clone())));
    alice.send_held_item_change(0).await?;

    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(-5.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut bob,
        &handle,
        bob_uuid,
        Location::new(-5.5, 4.0, 2.5, 180.0, 0.0, true),
    )
    .await?;

    // Run 8 steady 52ms ticks so `timer_pause_credit_ms` is completely drained and AB-2 is armed.
    for _ in 0..8 {
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    let _ = bob.collect_for(Duration::from_millis(60), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);
    reset_player_ac_state(&server, &v_log, bob_uuid);

    // --- 5A: Hotbar swap out of SwordBlock into immediate same-tick melee attack (0 FP) ---
    let mut cur_slot: i16 = 0;
    for _ in 0..5 {
        // Tick T: start SwordBlock (`PlayerBlockPlacement face=255 / -1`) and advance tick.
        alice.send_use_item(Some(sword.clone())).await?;
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;

        // Tick T+1: switch hotbar slot (`HeldItemChange`) and IMMEDIATELY send `UseEntity(Attack)`
        // in the exact same client tick -> must NEVER trigger `AutoBlock-SameTick`!
        cur_slot = 1 - cur_slot;
        alice.send_held_item_change(cur_slot).await?;
        alice.send_animation().await?;
        alice
            .send_use_entity(bob_eid, UseEntityAction::Attack)
            .await?;
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        handle.set_health(bob_uuid, 20.0, 20);
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    assert!(
        !has_check_matching(&v_log, alice_uuid, CheckType::KillAura, |r| {
            r.detail.contains("AutoBlock-SameTick")
        }),
        "5A hotbar swap out of SwordBlock into same-tick attack must produce 0 AutoBlock-SameTick FP; got: {:?}",
        violations_for(&v_log, alice_uuid)
    );
    assert_zero_violations(
        &v_log,
        alice_uuid,
        "5A hotbar swap out of SwordBlock into immediate same-tick melee attack",
    );

    // --- 5B: Same-tick `C08(SwordBlock) -> C02(Attack)` bypass closed -> KillAura (AutoBlock) ---
    reset_player_ac_state(&server, &v_log, alice_uuid);
    for _ in 0..2 {
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    for _ in 0..3 {
        // Send `PlayerBlockPlacement(face=255)` with sword THEN `UseEntity(Attack)` in the EXACT
        // same client tick (and release after attack so block never spans across ticks).
        alice.send_use_item(Some(sword.clone())).await?;
        alice.send_animation().await?;
        alice
            .send_use_entity(bob_eid, UseEntityAction::Attack)
            .await?;
        alice
            .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
            .await?;
        alice
            .send_position_and_look(-5.5, 4.0, 0.5, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        handle.set_health(bob_uuid, 20.0, 20);
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }
    let flagged_same_tick_c08_c02 = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::KillAura,
        Duration::from_millis(600),
        |r| {
            r.detail.contains("AutoBlock")
                && !r.detail.contains("AutoBlock-SameTick")
                && !r.detail.contains("AutoBlock-Cadence")
        },
    )
    .await;
    assert!(
        flagged_same_tick_c08_c02,
        "5B same-tick C08(SwordBlock) -> C02(Attack) bypass must flag KillAura (AutoBlock); got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    // --- 5C: Sprinting melee hits on a BedWars mob (Iron Golem) -> 0 KeepSprint FP ---
    teleport_ground_active(
        &mut bob,
        &handle,
        bob_uuid,
        Location::new(-30.5, 4.0, 0.5, 180.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(-15.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    let golem_eid = handle.spawn_mob(
        &world_name,
        99, // Iron Golem (half_w = 0.7, height = 2.9 -> front face at z = 3.8)
        Location::new(-15.5, 4.0, 4.5, 180.0, 0.0, true),
        None,
    );
    let _ = alice.collect_for(Duration::from_millis(80), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);

    let mut mz = 0.5_f64;
    let mut mvz = 0.0_f64;
    alice
        .send_entity_action(alice_eid, EntityActionKind::StartSprinting, 0)
        .await?;
    for _ in 0..5 {
        mvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        mz += mvz;
        mvz *= MC_STONE_SLIP;
        alice
            .send_position_and_look(-15.5, 4.0, mz, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    for _ in 0..4 {
        alice.send_animation().await?;
        alice
            .send_use_entity(golem_eid, UseEntityAction::Attack)
            .await?;
        mvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        mz += mvz;
        mvz *= MC_STONE_SLIP;
        alice
            .send_position_and_look(-15.5, 4.0, mz, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
    }
    alice
        .send_entity_action(alice_eid, EntityActionKind::StopSprinting, 0)
        .await?;
    for _ in 0..4 {
        if mvz.abs() < 0.005 {
            mvz = 0.0;
        }
        mz += mvz;
        alice
            .send_position_and_look(-15.5, 4.0, mz, 0.0, 0.0, true)
            .await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        mvz *= MC_STONE_SLIP;
    }
    handle.despawn_entity(&world_name, golem_eid);
    assert_zero_violations(
        &v_log,
        alice_uuid,
        "5C sprinting melee attacks on Iron Golem mob (no KeepSprint FP)",
    );

    // --- 5D: 12-block walk-out Reach bypass closed (P0-2) ---
    // Alice stands at x = 0.1 (so the 12-block combat-tx radius boundary is x = 12.1),
    // Bob starts at x = 9.5 (9.4 blocks away, within 10 blocks) and walks to x = 11.5 so Bob
    // enters Alice's transaction-tracked `tracked_entities`.
    teleport_ground_active(
        &mut alice,
        &handle,
        alice_uuid,
        Location::new(0.1, 4.0, 0.5, -90.0, 0.0, true),
    )
    .await?;
    teleport_ground_active(
        &mut bob,
        &handle,
        bob_uuid,
        Location::new(9.5, 4.0, 0.5, -90.0, 0.0, true),
    )
    .await?;
    let _ = alice.collect_for(Duration::from_millis(120), true).await?;
    let _ = bob.collect_for(Duration::from_millis(120), true).await?;
    reset_player_ac_state(&server, &v_log, alice_uuid);
    reset_player_ac_state(&server, &v_log, bob_uuid);

    let mut bob_x = 9.5_f64;
    let mut bob_vx = 0.0_f64;
    let mut alice_within_12_pings = 0usize;
    while bob_x < 11.5 {
        bob_vx += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
        bob_x += bob_vx;
        bob_vx *= MC_STONE_SLIP;
        bob.send_position_and_look(bob_x, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        alice.send_player_on_ground(true).await?;
        let a_pkts = alice.collect_for(Duration::from_millis(52), true).await?;
        for pkt in &a_pkts {
            if matches!(pkt, PlayClientbound::TransactionPing { id } if *id < 0) {
                alice_within_12_pings += 1;
            }
        }
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }
    assert!(
        alice_within_12_pings >= 2,
        "5D expected combat-scoped EntityPosBatch TransactionPings while Bob walked within 12 blocks (9.5 -> {bob_x:.2}), got {alice_within_12_pings}"
    );

    // Bob now walks continuously from x ≈ 11.5 -> 15.8 (crossing the 12.0-block boundary at
    // x = 12.1 -> server emits `TxEvent::EntityDestroy` so Alice evicts Bob from `tracked_entities`!).
    let mut alice_boundary_pings = 0usize;
    while bob_x < 15.8 {
        let prev_x = bob_x;
        bob_vx += MC_INPUT_SCALE * MC_GROUND_WALK_FRICTION;
        bob_x += bob_vx;
        bob_vx *= MC_STONE_SLIP;
        bob.send_position_and_look(bob_x, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        alice.send_player_on_ground(true).await?;
        let a_pkts = alice.collect_for(Duration::from_millis(52), true).await?;
        if prev_x <= 12.6 {
            for pkt in &a_pkts {
                if matches!(pkt, PlayClientbound::TransactionPing { id } if *id < 0) {
                    alice_boundary_pings += 1;
                }
            }
        }
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }
    assert!(
        alice_boundary_pings >= 1,
        "5D expected TransactionPing (EntityDestroy boundary) as Bob crossed 12-block radius (11.5 -> {bob_x:.2})"
    );
    // Decelerate Bob cleanly to rest at x ≈ 15.8..16.1 so Bob stays completely stationary.
    for _ in 0..4 {
        if bob_vx.abs() < 0.005 {
            bob_vx = 0.0;
        }
        bob_x += bob_vx;
        bob.send_position_and_look(bob_x, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        alice.send_player_on_ground(true).await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
        bob_vx *= MC_STONE_SLIP;
    }

    // Attacker Alice now sprints cleanly along +X from x = 0.1 to x ≈ 9.1 (~6.7+ blocks from
    // live Bob, ~3.0 blocks from the stale 12.1 boundary!) while Bob stays stationary.
    let mut alice_x = 0.1_f64;
    let mut alice_vx = 0.0_f64;
    alice
        .send_entity_action(alice_eid, EntityActionKind::StartSprinting, 0)
        .await?;
    while alice_x < 8.75 {
        alice_vx += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        alice_x += alice_vx;
        alice_vx *= MC_STONE_SLIP;
        alice
            .send_position_and_look(alice_x, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        bob.send_player_on_ground(true).await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
    }
    alice
        .send_entity_action(alice_eid, EntityActionKind::StopSprinting, 0)
        .await?;
    for _ in 0..4 {
        if alice_vx.abs() < 0.005 {
            alice_vx = 0.0;
        }
        alice_x += alice_vx;
        alice
            .send_position_and_look(alice_x, 4.0, 0.5, -90.0, 0.0, true)
            .await?;
        bob.send_player_on_ground(true).await?;
        let _ = alice.collect_for(Duration::from_millis(52), true).await?;
        let _ = bob.collect_for(Duration::from_millis(5), true).await?;
        alice_vx *= MC_STONE_SLIP;
    }
    assert!(
        (8.95..=9.40).contains(&alice_x),
        "5D expected Alice to land near x = 9.1, got x = {alice_x:.3}"
    );
    assert!(
        bob_x - alice_x >= 6.5,
        "5D expected >= 6.5 blocks live separation (alice={alice_x:.2}, bob={bob_x:.2})"
    );
    assert_zero_violations(&v_log, alice_uuid, "5D legit approach to x = 9.1 before attack");
    assert_zero_violations(&v_log, bob_uuid, "5D Bob legit walk-out from 9.5 to 15.8+");

    // Single attack from x ≈ 9.1 toward Bob at x ≈ 15.8+: MUST flag `Reach` immediately (0 bypass)!
    alice.send_animation().await?;
    alice
        .send_use_entity(bob_eid, UseEntityAction::Attack)
        .await?;

    let flagged_walkout_reach = wait_for_check_matching(
        &v_log,
        alice_uuid,
        CheckType::Reach,
        Duration::from_millis(600),
        |_| true,
    )
    .await;
    assert!(
        flagged_walkout_reach,
        "5D 12-block walk-out Reach bypass must be closed: attack from x={alice_x:.2} against Bob at x={bob_x:.2} must flag Reach immediately; got: {:?}",
        violations_for(&v_log, alice_uuid)
    );

    alice.disconnect().await?;
    bob.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 6: 1.21.4 Stationary FastPlace/FastBreak & 26.4.1 MC-152728 Sprint-Eat 0 FP
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn e2e_v3_adversarial_1214_and_2641_stationary_world_and_mc152728_zero_fp(
) -> anyhow::Result<()> {
    let (server, v_log) = start_ac_server(false, false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // --- 6A: Stationary 1.21.4 (769) 5-CPS building (no movement packets for >= 1s) -> 0 FP ---
    let (mut c1214, u1214, _) =
        login_active_with_tx(addr, ProtocolVersion::V1_21_4, "Stat1214", &server, &handle)
            .await?;

    // Slot 0 (36): 64 Wool; Slot 1 (37): Iron Pickaxe (257).
    assert!(handle.set_player_slot(u1214, 36, Some(ItemStack::new(35, 64, 0))));
    assert!(handle.set_player_slot(u1214, 37, Some(ItemStack::new(257, 1, 0))));
    c1214.send_held_item_change(0).await?;

    teleport_ground_active(
        &mut c1214,
        &handle,
        u1214,
        Location::new(10.5, 4.0, 10.5, 0.0, 30.0, true),
    )
    .await?;
    for _ in 0..6 {
        c1214
            .send_position_and_look(10.5, 4.0, 10.5, 0.0, 30.0, true)
            .await?;
        c1214.send_client_tick_end().await?;
        let _ = c1214.collect_for(Duration::from_millis(52), true).await?;
    }
    reset_player_ac_state(&server, &v_log, u1214);

    // Stand completely still (ZERO movement packets for > 1.1s!) and place 6 blocks at 200ms spacing.
    let stationary_build_start = Instant::now();
    let _ = c1214.collect_for(Duration::from_millis(100), true).await?;
    let build_targets = [
        BlockPos::new(10, 3, 12),
        BlockPos::new(10, 3, 13),
        BlockPos::new(10, 3, 14),
        BlockPos::new(9, 3, 13),
        BlockPos::new(11, 3, 13),
        BlockPos::new(9, 3, 14),
    ];
    for pos in build_targets {
        c1214.place_block_at(pos, 1, 35, 0).await?;
        let _ = c1214.collect_for(Duration::from_millis(200), true).await?;
    }
    assert!(
        stationary_build_start.elapsed() >= Duration::from_millis(1_000),
        "6A stationary 5-CPS build must span >= 1s without movement packets"
    );
    for pos in build_targets {
        let placed = BlockPos::new(pos.x, pos.y + 1, pos.z);
        assert_eq!(
            handle.get_block(placed)?.block_id(),
            block::WOOL,
            "6A expected Wool block to be placed cleanly at {placed:?}"
        );
    }
    assert!(
        !has_check_matching(&v_log, u1214, CheckType::Scaffold, |_| true),
        "6A stationary 1.21.4 5-CPS building must produce 0 Scaffold (FastPlace) violations; got: {:?}",
        violations_for(&v_log, u1214)
    );
    assert_zero_violations(&v_log, u1214, "6A stationary 1.21.4 5-CPS building");

    // --- 6B: Stationary 1.21.4 (769) jump-2-ticks -> land -> stand End Stone mining (0 FP) ---
    let endstone_pos = BlockPos::new(20, 4, 12);
    handle.set_block(endstone_pos, BlockState::new(block::END_STONE, 0))?;
    c1214.send_held_item_change(1).await?; // Iron Pickaxe (End Stone vanilla = 15t -> 14t elapsed)

    teleport_ground_active(
        &mut c1214,
        &handle,
        u1214,
        Location::new(20.5, 4.0, 10.5, 0.0, 15.0, true),
    )
    .await?;
    for _ in 0..4 {
        c1214
            .send_position_and_look(20.5, 4.0, 10.5, 0.0, 15.0, true)
            .await?;
        c1214.send_client_tick_end().await?;
        let _ = c1214.collect_for(Duration::from_millis(52), true).await?;
    }
    reset_player_ac_state(&server, &v_log, u1214);

    // Precompute exact vanilla parabolic jump arc so DIG_START happens with exactly 2 airborne
    // ticks remaining before landing, followed by standing completely still (0 movement packets!).
    let mut jump_arc: Vec<(f64, bool)> = Vec::new();
    let mut jy = 4.0_f64;
    let mut jvy = 0.42_f64;
    for _ in 0..20 {
        let ny = jy + jvy;
        if ny <= 4.0 && jvy < 0.0 {
            jump_arc.push((4.0, true));
            break;
        }
        jy = ny;
        jump_arc.push((jy, false));
        jvy = (jvy - 0.08) * MC_GRAVITY_DRAG;
    }
    assert!(
        jump_arc.len() >= 4,
        "6B expected valid multi-tick parabolic jump arc"
    );
    let dig_start_idx = jump_arc.len() - 3; // 2 airborne ticks + 1 grounded landing tick

    let mut dig_started = None;
    for (idx, &(y, on_ground)) in jump_arc.iter().enumerate() {
        if idx == dig_start_idx {
            dig_started = Some(Instant::now());
            c1214.send_animation().await?;
            c1214.send_digging(DIG_START, endstone_pos, 2).await?;
        }
        c1214
            .send_position_and_look(20.5, y, 10.5, 0.0, 15.0, on_ground)
            .await?;
        c1214.send_client_tick_end().await?;
        let _ = c1214.collect_for(Duration::from_millis(52), true).await?;
    }
    let dig_started = dig_started.expect("dig_started initialized");

    // Stand completely still (ZERO movement packets sent!) until exact vanilla End Stone break
    // duration (2 air * 0.2 + 14 ground = 14.4 >= 14.0 -> 16 ticks = 800ms; finish at ~825ms).
    while dig_started.elapsed() < Duration::from_millis(825) {
        let remaining = Duration::from_millis(825).saturating_sub(dig_started.elapsed());
        let step = remaining.min(Duration::from_millis(45));
        let _ = c1214.collect_for(step, true).await?;
    }
    c1214.send_animation().await?;
    c1214.send_digging(DIG_FINISH, endstone_pos, 2).await?;
    let _ = c1214.collect_for(Duration::from_millis(120), true).await?;

    assert_eq!(
        handle.get_block(endstone_pos)?,
        BlockState::AIR,
        "6B legit jump-land-stand End Stone dig must break the block to AIR"
    );
    assert!(
        !has_check_matching(&v_log, u1214, CheckType::FastBreak, |_| true),
        "6B stationary 1.21.4 jump-land-stand End Stone dig must produce 0 FastBreak violations; got: {:?}",
        violations_for(&v_log, u1214)
    );
    assert_zero_violations(
        &v_log,
        u1214,
        "6B stationary 1.21.4 jump-land-stand End Stone mining",
    );

    // --- 6C: 26.4.1 (779) MC-152728 / 25w04a sprint-eating Golden Apple (0 FP) ---
    let (mut c2641, u2641, e2641) =
        login_active_with_tx(addr, ProtocolVersion::V26_4_1, "Gapple2641", &server, &handle)
            .await?;

    let gapple = ItemStack::new(322, 8, 0);
    assert!(handle.set_player_slot(u2641, 36, Some(gapple.clone())));
    c2641.send_held_item_change(0).await?;

    teleport_ground_active(
        &mut c2641,
        &handle,
        u2641,
        Location::new(30.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    let _ = c2641.collect_for(Duration::from_millis(80), true).await?;
    reset_player_ac_state(&server, &v_log, u2641);

    // Send `StartSprinting`, build vanilla sprint momentum, then `UseItem` Golden Apple for >= 400ms
    // moving at exact vanilla `0.2x` item-use speed WITHOUT sending `StopSprinting` (exact
    // unmodified Vanilla `1.21.5+` / `26.4.1` MC-152728 / 25w04a behavior).
    let mut gz = 0.5_f64;
    let mut gvz = 0.0_f64;
    c2641
        .send_entity_action(e2641, EntityActionKind::StartSprinting, 0)
        .await?;
    for _ in 0..4 {
        gvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
        gz += gvz;
        gvz *= MC_STONE_SLIP;
        c2641
            .send_position_and_look(30.5, 4.0, gz, 0.0, 0.0, true)
            .await?;
        c2641.send_client_tick_end().await?;
        let _ = c2641.collect_for(Duration::from_millis(52), true).await?;
    }

    let eat_started = Instant::now();
    c2641.send_use_item(Some(gapple.clone())).await?;
    for _ in 0..9 {
        gvz += MC_INPUT_SCALE * 0.2 * MC_GROUND_WALK_FRICTION;
        gz += gvz;
        gvz *= MC_STONE_SLIP;
        c2641
            .send_position_and_look(30.5, 4.0, gz, 0.0, 0.0, true)
            .await?;
        c2641.send_client_tick_end().await?;
        let _ = c2641.collect_for(Duration::from_millis(52), true).await?;
    }
    assert!(
        eat_started.elapsed() >= Duration::from_millis(400),
        "6C Golden Apple sprint-eat must span >= 400ms"
    );
    c2641
        .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
        .await?;
    gvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
    gz += gvz;
    gvz *= MC_STONE_SLIP;
    c2641
        .send_position_and_look(30.5, 4.0, gz, 0.0, 0.0, true)
        .await?;
    c2641.send_client_tick_end().await?;
    let _ = c2641.collect_for(Duration::from_millis(52), true).await?;

    // Also exercise short-window sprint-eat pulses (~104ms each without `StopSprinting`) to prove
    // `NoSlow-PacketCycle` also gets 0 FP on 26.4.1 (779).
    for _ in 0..3 {
        for _ in 0..2 {
            gvz += MC_INPUT_SCALE * MC_GROUND_SPRINT_FRICTION;
            gz += gvz;
            gvz *= MC_STONE_SLIP;
            c2641
                .send_position_and_look(30.5, 4.0, gz, 0.0, 0.0, true)
                .await?;
            c2641.send_client_tick_end().await?;
            let _ = c2641.collect_for(Duration::from_millis(52), true).await?;
        }
        c2641.send_use_item(Some(gapple.clone())).await?;
        for _ in 0..2 {
            gvz += MC_INPUT_SCALE * 0.2 * MC_GROUND_WALK_FRICTION;
            gz += gvz;
            gvz *= MC_STONE_SLIP;
            c2641
                .send_position_and_look(30.5, 4.0, gz, 0.0, 0.0, true)
                .await?;
            c2641.send_client_tick_end().await?;
            let _ = c2641.collect_for(Duration::from_millis(52), true).await?;
        }
        c2641
            .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
            .await?;
    }
    let _ = c2641.collect_for(Duration::from_millis(100), true).await?;

    assert!(
        !has_check_matching(&v_log, u2641, CheckType::Speed, |r| {
            r.detail.contains("NoSlow-SprintUse") || r.detail.contains("NoSlow-PacketCycle")
        }),
        "6C 26.4.1 MC-152728/25w04a sprint-eating Golden Apple must produce 0 Speed (NoSlow-SprintUse/NoSlow-PacketCycle) violations; got: {:?}",
        violations_for(&v_log, u2641)
    );
    assert_zero_violations(
        &v_log,
        u2641,
        "6C 26.4.1 MC-152728/25w04a sprint-eating Golden Apple",
    );

    c1214.disconnect().await?;
    c2641.disconnect().await?;
    server.shutdown();
    Ok(())
}
