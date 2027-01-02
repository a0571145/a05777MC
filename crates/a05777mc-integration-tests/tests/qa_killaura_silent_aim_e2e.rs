//! End-to-End Real-TCP Verification Suite for Silent-Aim & KillAura v2.1 Detection.
//!
//! Covers EVERY real-world Silent-Aim and rotational KillAura wire pattern across
//! `1.8.9` (`47`), `1.20.4` (`765`), `1.21.4` (`769`), and `26.4.1` (`779`) against a real
//! `a05777mc-server` with default `AnticheatConfig::default()`:
//!
//! 1. **1.8.9 Pre-Move Silent-Aim (`UseEntity -> PosLook(target) -> PosLook(orig)`)**:
//!    - 180° behind-the-back Silent-Aim (flags `SilentSnapBack` + kicks at `max_vl = 15.0`)
//!    - 45° side-angle Silent-Aim aiming at victim hitbox feet/edge (NOT torso/head center!)
//! 2. **1.21.4 / 26.4.1 Post-Move & 1.17+ Same-Tick Dupe-PosRot Silent-Aim**:
//!    - `PosLook(target) -> Attack -> PosLook(orig)` across ticks AND inside same tick (`dup_posrot`)
//! 3. **Continuous Silent-Aim WITHOUT MoveFix (even with GCD fix ON!)**:
//!    - Walking off-angle (`22.5°` from WASD) -> flags `KillAura (SilentStrafe)` + kicks
//!    - Sprinting off-angle (`120°` from camera) -> flags `KillAura (SilentSprint)` + kicks
//! 4. **Continuous Silent-Aim WITH MoveFix — Flat-Ground Non-GCD Yaw**:
//!    - `pitch = 0.0` constant flat ground, irrational `atan2` yaw -> flags `KillAura (Aim-GCD)` + kicks
//! 5. **Continuous Silent-Aim WITH MoveFix + GCD Fix**:
//!    - Zero-lag exact tracking on a strafing opponent -> flags `KillAura (Aim-Lock)`
//!    - Holding lock for 15 ticks then instantaneously snapping back to pre-combat camera -> flags `SilentExitSnap`
//! 6. **Smooth Multi-Tick Silent-Aim V-Return** (2–4 tick turn-in + hit + exact-pitch turn-back) -> flags `SilentVReturn`
//! 7. **Multi-Tick SwitchAura** (alternating 2 separated targets every 2 ticks) -> flags `SwitchAura`
//! 8. **AutoBlock (attacking while blocking/eating)** -> flags & cancels `AutoBlock`
//! 9. **Zero-FP Legit PvP Matrix (1.8.9 & 26.4.1)**:
//!    - One-time 180° flick-hit staying on target, valid mouse-GCD (`0%`, `50%`, `100%`) strafe PvP,
//!      legitimate BedWars bridge 180° turn-around, and slow target switching -> strictly **0.0 VL**!

use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, PlayerDamageEvent,
    PlayerInteractEvent, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{EntityActionKind, PlayClientbound, UseEntityAction};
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

const MC_STONE_SLIP: f64 = 0.6 * 0.91;
const MC_GROUND_WALK_FRICTION: f64 =
    0.10 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
const MC_GROUND_SPRINT_FRICTION: f64 =
    0.13 * (0.162_771_36 / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
const MC_AIR_FRICTION: f64 = 0.02;
const MC_AIR_SPRINT_FRICTION: f64 = 0.026;
const MC_INPUT_SCALE: f64 = 0.98;
const MC_JUMP_VY: f64 = 0.42;
const MC_SPRINT_JUMP_BOOST: f64 = 0.2;
const MC_GRAVITY: f64 = 0.08;
const MC_GRAVITY_DRAG: f64 = 0.98;
const MC_AIR_SLIP: f64 = 0.91;
const VANILLA_GCD_50: f32 = 0.15;
const DIG_START: u8 = 0;
const DIG_ABORT: u8 = 1;

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct VRec {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

#[derive(Clone, Debug)]
struct PRec {
    uuid: Uuid,
    check_name: String,
    action: String,
}

struct Harness {
    server: RunningServer,
    addr: SocketAddr,
    handle: Arc<dyn ServerHandle>,
    v_log: Arc<Mutex<Vec<VRec>>>,
    p_log: Arc<Mutex<Vec<PRec>>>,
}

impl Harness {
    fn start() -> anyhow::Result<Self> {
        let mut cfg = ServerConfig {
            language: ServerLanguage::En,
            anticheat: AnticheatConfig::default(),
            ..Default::default()
        };
        cfg.network.bind_address = "127.0.0.1:0".to_string();
        cfg.network.online_mode = false;
        cfg.world.level_type = "flat".to_string();
        cfg.world.view_distance = 4;
        cfg.world.pvp = true;
        cfg.plugins.enabled = false;

        let server = ServerBuilder::new(cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .build()?
            .start()?;
        server
            .world()
            .set_spawn_location(Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));

        let v_log = Arc::new(Mutex::new(Vec::new()));
        let p_log = Arc::new(Mutex::new(Vec::new()));

        {
            let log = Arc::clone(&v_log);
            server
                .plugin_events()
                .register::<AnticheatViolationEvent, _>(
                    "qa-silent-aim",
                    EventPriority::Monitor,
                    move |ev| {
                        log.lock().unwrap().push(VRec {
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
                    "qa-silent-aim",
                    EventPriority::Monitor,
                    move |ev| {
                        log.lock().unwrap().push(PRec {
                            uuid: ev.uuid,
                            check_name: ev.check_name.clone(),
                            action: ev.action.clone(),
                        });
                    },
                );
        }
        // Keep victims alive during sustained combat tests without blocking anticheat hooks.
        server
            .plugin_events()
            .register::<PlayerDamageEvent, _>("qa-silent-aim", EventPriority::Normal, |ev| {
                ev.damage = 0.0;
            });

        let addr = server.local_addr();
        let handle = server.server_handle();
        Ok(Self {
            server,
            addr,
            handle,
            v_log,
            p_log,
        })
    }

    async fn login(
        &self,
        ver: ProtocolVersion,
        name: &str,
        loc: Location,
    ) -> anyhow::Result<(MockMcClient, Uuid, EntityId)> {
        let mut client = MockMcClient::connect_and_login_version(self.addr, ver, name).await?;
        let _ = client
            .recv_until(Duration::from_secs(5), true, |pkt| {
                matches!(pkt, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;
        let uuid = client.uuid().expect("logged-in uuid");
        let mut eid = None;
        for _ in 0..50 {
            if let Some(snap) = self.handle.get_player(uuid) {
                eid = Some(snap.entity_id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let eid = eid.expect("online player");

        // Drain initial chunk stream & answer initial KeepAlive/TransactionPing cleanly.
        for _ in 0..120 {
            let pkts = client.collect_for(Duration::from_millis(25), true).await?;
            if self.server.anticheat().has_active_transactions(uuid) && pkts.is_empty() {
                break;
            }
        }
        self.handle.teleport_player(uuid, loc)?;
        let _ = client
            .recv_until(Duration::from_secs(3), true, |pkt| {
                matches!(
                    pkt,
                    PlayClientbound::PlayerPositionAndLook { x, z, .. }
                        if (*x - loc.x).abs() < 0.25 && (*z - loc.z).abs() < 0.25
                )
                .then_some(())
            })
            .await?;
        client
            .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
            .await?;
        let _ = client.collect_for(Duration::from_millis(55), true).await?;
        // Let join exempt_ticks (5 ticks = 250ms) expire completely while staying grounded & draining pings.
        for _ in 0..8 {
            client
                .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
                .await?;
            let _ = client.collect_for(Duration::from_millis(52), true).await?;
        }
        self.server.anticheat().reset_violations(uuid);
        self.v_log.lock().unwrap().retain(|r| r.uuid != uuid);
        self.p_log.lock().unwrap().retain(|r| r.uuid != uuid);
        Ok((client, uuid, eid))
    }

    fn violations(&self, uuid: Uuid) -> Vec<VRec> {
        self.v_log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.uuid == uuid)
            .cloned()
            .collect()
    }

    fn has_killaura_detail(&self, uuid: Uuid, substr: &str) -> bool {
        self.v_log
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.uuid == uuid && r.check_name == "KillAura" && r.detail.contains(substr))
    }

    fn was_kicked_killaura(&self, uuid: Uuid) -> bool {
        self.p_log
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.uuid == uuid && r.check_name == "KillAura" && r.action == "kick")
    }
}

fn wrap_deg(mut d: f64) -> f64 {
    d %= 360.0;
    if d >= 180.0 {
        d -= 360.0;
    } else if d < -180.0 {
        d += 360.0;
    }
    d
}

fn quantize_gcd(v: f32, step: f32) -> f32 {
    (v / step).round() * step
}

fn move_flying_step(
    vx: f64,
    vz: f64,
    strafe: f64,
    forward: f64,
    friction: f64,
    yaw_deg: f32,
) -> (f64, f64) {
    let mut s = strafe * MC_INPUT_SCALE;
    let mut f = forward * MC_INPUT_SCALE;
    let dist_sq = s * s + f * f;
    if dist_sq >= 1e-4 {
        let dist = dist_sq.sqrt().max(1.0);
        let scale = friction / dist;
        s *= scale;
        f *= scale;
        let rad = f64::from(yaw_deg).to_radians();
        let sin = rad.sin();
        let cos = rad.cos();
        (vx + s * cos - f * sin, vz + f * cos + s * sin)
    } else {
        (vx, vz)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn silent_aim_1_8_9_and_1_21_snap_back_and_desync_caught_and_kicked() -> anyhow::Result<()> {
    let h = Harness::start()?;

    let (_vic, _u_vic, e_vic) = h
        .login(
            ProtocolVersion::V1_21_4,
            "TargetDummy",
            Location::new(0.5, 4.0, -1.6, 0.0, 0.0, true),
        )
        .await?;

    // 1A. Classic 1.8.9 Pre-Move 180° Silent-Aim (`UseEntity` -> `PosLook(target)` -> next tick `PosLook(orig)`).
    //     Previously got 0.0 VL forever because `resolve_pending_attack_look` wiped the buffers!
    {
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_8_9,
                "Silent189",
                Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            )
            .await?;

        for round in 0..8 {
            if h.was_kicked_killaura(u_atk) {
                break;
            }
            // Attack while facing +Z (0°), victim is behind at -Z (180°)
            if atk.send_animation().await.is_err() {
                break;
            }
            if atk
                .send_use_entity(e_vic, UseEntityAction::Attack)
                .await
                .is_err()
            {
                break;
            }
            // 10ms later in same tick: client sends spoofed rotation aiming at victim's lower torso/feet!
            tokio::time::sleep(Duration::from_millis(10)).await;
            if atk
                .send_position_and_look(0.5, 4.0, 0.5, 180.0, 22.0, true)
                .await
                .is_err()
            {
                break;
            }
            // Next tick: client snaps back to real camera heading (0°, 0°)
            tokio::time::sleep(Duration::from_millis(50)).await;
            if atk
                .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
                .await
                .is_err()
            {
                break;
            }
            let _ = atk.collect_for(Duration::from_millis(10), true).await;
            tokio::time::sleep(Duration::from_millis(50 + (round % 3) * 15)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SilentSnapBack"),
            "1.8.9 180° pre-move Silent-Aim must flag SilentSnapBack; got: {vs:?}"
        );
        assert!(
            h.was_kicked_killaura(u_atk),
            "1.8.9 180° Silent-Aim must reach max_vl and kick; got: {vs:?}"
        );
    }

    // 1B. 45° Side-Angle Silent-Aim aiming at victim hitbox EDGE/FEET (not torso/head center!)
    {
        let (_vic2, _u_vic2, e_vic2) = h
            .login(
                ProtocolVersion::V1_8_9,
                "SideVictim",
                Location::new(2.0, 4.0, 2.0, 135.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_8_9,
                "SideSilent",
                Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            )
            .await?;

        // Victim center from (0.5, 4.0, 0.5) is at yaw = -45°; aiming at hitbox edge/lower torso (-41°, +26°)
        for round in 0..10 {
            if h.was_kicked_killaura(u_atk) {
                break;
            }
            if atk.send_animation().await.is_err() {
                break;
            }
            if atk
                .send_use_entity(e_vic2, UseEntityAction::Attack)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            if atk
                .send_position_and_look(0.5, 4.0, 0.5, -41.0, 26.0, true)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            if atk
                .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(60 + (round % 2) * 20)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SilentSnapBack")
                || h.has_killaura_detail(u_atk, "SilentLookDesync"),
            "45° side-angle edge-aim Silent-Aim must flag KillAura; got: {vs:?}"
        );
        assert!(
            h.was_kicked_killaura(u_atk),
            "45° side-angle Silent-Aim must escalate to kick; got: {vs:?}"
        );
    }

    // 2. 1.21.4 / 26.4.1 Same-Tick Packet Silent-Aim (`PosRot(target)` -> `Attack` -> `PosRot(orig)`)
    //    even while right-click `dup_posrot` filter is active!
    {
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V26_4_1,
                "Silent2641",
                Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            )
            .await?;

        for _ in 0..8 {
            if h.was_kicked_killaura(u_atk) {
                break;
            }
            // Send right-click to arm 1.17+ dup_posrot window, then packet-level PosRot -> Attack -> PosRot!
            let _ = atk.send_use_item(None).await;
            if atk
                .send_position_and_look(0.5, 4.0, 0.5, 180.0, 12.0, true)
                .await
                .is_err()
            {
                break;
            }
            if atk
                .send_use_entity(e_vic, UseEntityAction::Attack)
                .await
                .is_err()
            {
                break;
            }
            let _ = atk.send_animation().await;
            if atk
                .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SilentSnapBack"),
            "26.4.1 same-tick dup_posrot Silent-Aim must flag SilentSnapBack; got: {vs:?}"
        );
        assert!(
            h.was_kicked_killaura(u_atk),
            "26.4.1 packet Silent-Aim must kick; got: {vs:?}"
        );
    }

    h.server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn continuous_silent_aim_silent_strafe_flat_yaw_gcd_aim_lock_and_exit_snap_caught()
-> anyhow::Result<()> {
    let h = Harness::start()?;

    // 3. Continuous Silent-Aim WITHOUT MoveFix (with valid GCD fixed yaw = 22.5° off movement!)
    {
        let (_vic, _u_vic, e_vic) = h
            .login(
                ProtocolVersion::V1_8_9,
                "StrafeVic",
                Location::new(0.5, 4.0, 12.0, 180.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_8_9,
                "NoMoveFix",
                Location::new(0.5, 4.0, 10.0, 0.0, 0.0, true),
            )
            .await?;

        // Establish combat window first
        atk.send_animation().await?;
        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;

        // Walk strictly along camera_yaw = 0.0° (+Z), while Silent-Aim holds spoofed packet_yaw = 22.5°
        // (exact multiple of 0.15 GCD, so Aim-GCD cannot trigger; ONLY SilentStrafe catches it!)
        let mut x = 0.5_f64;
        let mut z = 10.0_f64;
        let mut vx = 0.0_f64;
        let mut vz = 0.0_f64;
        for tick in 0..30 {
            if h.was_kicked_killaura(u_atk) {
                break;
            }
            (vx, vz) = move_flying_step(vx, vz, 0.0, 1.0, MC_GROUND_WALK_FRICTION, 0.0);
            x += vx;
            z += vz;
            vx *= MC_STONE_SLIP;
            vz *= MC_STONE_SLIP;
            if tick % 5 == 0 {
                let _ = atk.send_animation().await;
                let _ = atk.send_use_entity(e_vic, UseEntityAction::Attack).await;
            }
            // Send exact movement from camera_yaw=0° with spoofed packet_yaw=22.5°!
            if atk
                .send_position_and_look(x, 4.0, z, 22.5, 0.0, true)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SilentStrafe"),
            "Continuous Silent-Aim without MoveFix (22.5° off WASD, valid GCD) must flag KillAura (SilentStrafe); got: {vs:?}"
        );
        assert!(
            h.was_kicked_killaura(u_atk),
            "Sustained SilentStrafe must escalate to KillAura kick; got: {vs:?}"
        );
    }

    // 3B. Continuous Silent-Aim Sprinting WITHOUT MoveFix (`SilentSprint` at 120° off camera!)
    {
        let (_vic, _u_vic, e_vic) = h
            .login(
                ProtocolVersion::V1_21_4,
                "SprintVic",
                Location::new(11.73, 4.0, 9.5, 60.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, e_atk) = h
            .login(
                ProtocolVersion::V1_21_4,
                "SilentSprinter",
                Location::new(10.0, 4.0, 10.5, -120.0, 0.0, true),
            )
            .await?;

        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
        atk.send_animation().await?;
        atk.send_entity_action(e_atk, EntityActionKind::StartSprinting, 0)
            .await?;

        let mut x = 10.0_f64;
        let mut z = 10.5_f64;
        let mut vx = 0.0_f64;
        let mut vz = 0.0_f64;
        for tick in 0..25 {
            if h.was_kicked_killaura(u_atk) {
                break;
            }
            // Sprinting along camera_yaw = 0° (+Z) while Silent-Aim holds packet_yaw = -120°
            (vx, vz) = move_flying_step(vx, vz, 0.0, 1.0, MC_GROUND_SPRINT_FRICTION, 0.0);
            x += vx;
            z += vz;
            vx *= MC_STONE_SLIP;
            vz *= MC_STONE_SLIP;
            if tick % 5 == 0 {
                let _ = atk.send_use_entity(e_vic, UseEntityAction::Attack).await;
                let _ = atk.send_animation().await;
            }
            if atk
                .send_position_and_look(x, 4.0, z, -120.0, 0.0, true)
                .await
                .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SilentSprint")
                || h.has_killaura_detail(u_atk, "SilentStrafe"),
            "Sprinting Silent-Aim without MoveFix must flag KillAura (SilentSprint/SilentStrafe); got: {vs:?}"
        );
        assert!(
            h.was_kicked_killaura(u_atk),
            "Sustained SilentSprint must kick for KillAura; got: {vs:?}"
        );
    }

    // 4. Flat-Ground Continuous Silent-Aim (dpitch == 0.0, non-GCD irrational yaw deltas) -> Aim-GCD (yaw)!
    {
        let (_vic, _u_vic, e_vic) = h
            .login(
                ProtocolVersion::V1_21_4,
                "FlatVic",
                Location::new(20.5, 4.0, 22.8, 180.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_21_4,
                "FlatYawAura",
                Location::new(20.5, 4.0, 20.5, 0.0, 0.0, true),
            )
            .await?;

        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
        atk.send_animation().await?;
        let mut yaw = 0.0_f32;
        for i in 0..45 {
            if h.was_kicked_killaura(u_atk) {
                break;
            }
            let sign = if (i / 3) % 2 == 0 { 1.0_f32 } else { -1.0_f32 };
            let dy = if i % 2 == 0 {
                0.314_159_27_f32
            } else {
                0.508_320_4_f32
            };
            yaw += sign * dy;
            if i % 6 == 0 {
                let _ = atk.send_use_entity(e_vic, UseEntityAction::Attack).await;
                let _ = atk.send_animation().await;
            }
            // Pure flat-ground rotation (`pitch = 0.0` constant!): previously 100% blind!
            if atk.send_look(yaw, 0.0, true).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "Aim-GCD"),
            "Flat-ground non-GCD yaw KillAura must flag Aim-GCD; got: {vs:?}"
        );
        assert!(
            h.was_kicked_killaura(u_atk),
            "Flat-ground non-GCD yaw KillAura must kick (VL not erased by clicks!); got: {vs:?}"
        );
    }

    // 5A. GCD-Fixed Continuous Silent-Aim Zero-Lag Exact Tracking (`Aim-Lock`) on a strafing opponent!
    {
        let (mut vic, _u_vic, e_vic) = h
            .login(
                ProtocolVersion::V1_8_9,
                "StrafingTarget",
                Location::new(40.5, 4.0, 42.8, 180.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_8_9,
                "GcdLockAura",
                Location::new(40.5, 4.0, 40.5, 0.0, 0.0, true),
            )
            .await?;

        atk.send_animation().await?;
        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;

        let mut vx_v = 0.0_f64;
        let mut vz_v = 0.0_f64;
        let mut x_v = 40.5_f64;
        let z_v = 42.8_f64;
        for tick in 0..24 {
            if h.has_killaura_detail(u_atk, "Aim-Lock") {
                break;
            }
            // Victim strafes right (+X) then left (-X) cleanly with vanilla physics
            let strafe = if tick < 12 { -1.0 } else { 1.0 };
            (vx_v, vz_v) = move_flying_step(vx_v, vz_v, strafe, 0.0, MC_GROUND_WALK_FRICTION, 180.0);
            x_v += vx_v;
            vx_v *= MC_STONE_SLIP;
            vz_v *= MC_STONE_SLIP;
            vic.send_position_and_look(x_v, 4.0, z_v, 180.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(12)).await;

            // GCD-fixed KillAura tracks victim's exact live X with zero human reaction lag!
            let exact_yaw = (-(x_v - 40.5)).atan2(z_v - 40.5).to_degrees() as f32;
            let gcd_yaw = quantize_gcd(exact_yaw, VANILLA_GCD_50);
            if tick % 5 == 0 {
                let _ = atk.send_animation().await;
                let _ = atk.send_use_entity(e_vic, UseEntityAction::Attack).await;
            }
            atk.send_look(gcd_yaw, 0.0, true).await?;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "Aim-Lock"),
            "GCD-fixed zero-lag tracking KillAura must flag Aim-Lock; got: {vs:?}"
        );
    }

    // 5B. Continuous Silent-Aim Exit Snap (`SilentExitSnap`): snaps onto target, fights 12 ticks,
    //     then instantaneously releases straight back to exact saved pre-combat camera!
    {
        let (_vic, _u_vic, e_vic) = h
            .login(
                ProtocolVersion::V1_21_4,
                "ExitVic",
                Location::new(60.5, 4.0, 58.3, 0.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_21_4,
                "ExitSnapAura",
                Location::new(60.5, 4.0, 60.5, 0.0, 7.5, true),
            )
            .await?;

        // Snap 180° onto target behind attacker, fight continuously for 12 ticks, then snap right back!
        atk.send_look(180.0, 12.0, true).await?;
        for tick in 0..12 {
            if tick % 4 == 0 {
                atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
                atk.send_animation().await?;
            }
            atk.send_look(180.0 + ((tick % 2) as f32) * 0.15, 12.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        // Combat ends -> instant release straight back to saved camera (0.0°, 7.5°)!
        atk.send_look(0.0, 7.5, true).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SilentExitSnap"),
            "Continuous Silent-Aim release back to exact saved camera must flag SilentExitSnap; got: {vs:?}"
        );
    }

    h.server.shutdown();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switch_aura_autoblock_and_legit_pvp_zero_fp_e2e() -> anyhow::Result<()> {
    let h = Harness::start()?;

    // 7. Multi-Tick SwitchAura (alternating between two targets 180° apart every 2 ticks!)
    {
        let (_v1, _uv1, e_v1) = h
            .login(
                ProtocolVersion::V1_8_9,
                "SwitchT1",
                Location::new(0.5, 4.0, 2.7, 180.0, 0.0, true),
            )
            .await?;
        let (_v2, _uv2, e_v2) = h
            .login(
                ProtocolVersion::V1_8_9,
                "SwitchT2",
                Location::new(0.5, 4.0, -1.7, 0.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_8_9,
                "SwitchAuraBot",
                Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            )
            .await?;

        for round in 0..8 {
            if h.has_killaura_detail(u_atk, "SwitchAura") {
                break;
            }
            let (eid, yaw) = if round % 2 == 0 {
                (e_v1, 0.0_f32)
            } else {
                (e_v2, 180.0_f32)
            };
            if atk.send_look(yaw, 0.0, true).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            if atk.send_animation().await.is_err() {
                break;
            }
            if atk
                .send_use_entity(eid, UseEntityAction::Attack)
                .await
                .is_err()
            {
                break;
            }
            if atk.send_player_on_ground(true).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "SwitchAura")
                || h.has_killaura_detail(u_atk, "SilentSnapBack")
                || h.has_killaura_detail(u_atk, "Instant head snap"),
            "Multi-tick SwitchAura must flag KillAura; got: {vs:?}"
        );
    }

    // 8. AutoBlock: attacking while actively blocking with sword / eating (> 120ms)!
    {
        let (_vic, _uv, e_vic) = h
            .login(
                ProtocolVersion::V1_8_9,
                "BlockVic",
                Location::new(20.5, 4.0, 22.5, 180.0, 0.0, true),
            )
            .await?;
        let (mut atk, u_atk, _) = h
            .login(
                ProtocolVersion::V1_8_9,
                "AutoBlocker",
                Location::new(20.5, 4.0, 20.5, 0.0, 0.0, true),
            )
            .await?;
        // Give diamond sword (276) in hotbar slot 0 and hold right-click to block
        let sword = ItemStack::new(276, 1, 0);
        assert!(h.handle.set_player_slot(u_atk, 36, Some(sword.clone())));
        tokio::time::sleep(Duration::from_millis(30)).await;
        atk.send_use_item(Some(sword)).await?;
        tokio::time::sleep(Duration::from_millis(160)).await;
        // Attack while STILL blocking (never sent ReleaseUseItem!)
        for _ in 0..3 {
            atk.send_animation().await?;
            atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            atk.send_player_on_ground(true).await?;
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let vs = h.violations(u_atk);
        assert!(
            h.has_killaura_detail(u_atk, "AutoBlock"),
            "Attacking while actively blocking/using item must flag KillAura (AutoBlock); got: {vs:?}"
        );
    }

    // 9. ZERO-FP Legitimate PvP Matrix (1.8.9 & 26.4.1):
    //    - Legit 180° flick-hit staying on target
    //    - Legit BedWars bridge 180° turn-around (3-tick smooth turn, non-identical pitch)
    //    - Legit WASD sprint + counter-strafe + human-lagged GCD-quantized aim on moving opponent
    for (ver, uname, base_x) in [
        (ProtocolVersion::V1_8_9, "LegitPvp189", 50.0_f64),
        (ProtocolVersion::V26_4_1, "LegitPvp2641", 70.0_f64),
    ] {
        let (mut vic, _uv, e_vic) = h
            .login(
                ver,
                &format!("{uname}Vic"),
                Location::new(base_x, 4.0, 2.3, 180.0, 0.0, true),
            )
            .await?;
        let (mut legit, u_legit, e_legit) = h
            .login(
                ver,
                uname,
                Location::new(base_x, 4.0, 0.5, 180.0, 0.0, true),
            )
            .await?;

        // 9a. Legit one-time 180° flick-hit and STAY facing opponent
        legit.send_animation().await?;
        legit
            .send_use_entity(e_vic, UseEntityAction::Attack)
            .await?;
        tokio::time::sleep(Duration::from_millis(12)).await;
        legit
            .send_position_and_look(base_x, 4.0, 0.5, 0.0, 4.5, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(55)).await;

        // 9b. Legit 30-tick strafe PvP with realistic human aim lag (3-tick delayed tracking + mouse GCD jitter)
        let mut x = base_x;
        let mut z = 0.5_f64;
        let mut vx = 0.0_f64;
        let mut vz = 0.0_f64;
        let mut yaw = 0.0_f32;
        let mut pitch = 4.5_f32;
        let mut vx_v = 0.0_f64;
        let mut vz_v = 0.0_f64;
        let mut x_v = base_x;
        let z_v = 2.8_f64;
        let mut delayed_bearings: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
        let human_yaw_jitter: [i32; 8] = [4, -6, 3, 7, -5, -3, 6, -4];
        let human_pitch_jitter: [i32; 7] = [2, -3, 1, -2, 4, -1, -3];

        for tick in 0..30usize {
            let strafe_v = if tick < 15 { -1.0 } else { 1.0 };
            (vx_v, vz_v) = move_flying_step(vx_v, vz_v, strafe_v, 0.0, MC_GROUND_WALK_FRICTION, 180.0);
            x_v += vx_v;
            vx_v *= MC_STONE_SLIP;
            vz_v *= MC_STONE_SLIP;
            vic.send_position_and_look(x_v, 4.0, z_v, 180.0, 0.0, true)
                .await?;

            let true_bearing = (-(x_v - x)).atan2(z_v - z).to_degrees() as f32;
            delayed_bearings.push_back(true_bearing);
            let target_b = if delayed_bearings.len() > 3 {
                delayed_bearings.pop_front().unwrap()
            } else {
                yaw
            };
            let raw_dy = wrap_deg(f64::from(target_b - yaw)).clamp(-10.0, 10.0) as f32;
            let dy_q = quantize_gcd(raw_dy, VANILLA_GCD_50)
                + (human_yaw_jitter[tick % human_yaw_jitter.len()] as f32) * VANILLA_GCD_50;
            let dp_q = (human_pitch_jitter[tick % human_pitch_jitter.len()] as f32) * VANILLA_GCD_50;
            yaw = wrap_deg(f64::from(yaw + dy_q)) as f32;
            pitch = (pitch + dp_q).clamp(-45.0, 45.0);

            // Legit discrete WASD movement aligned to `yaw`
            let strafe_a = if tick % 10 < 5 { 1.0 } else { -1.0 };
            (vx, vz) = move_flying_step(vx, vz, strafe_a, 0.0, MC_GROUND_WALK_FRICTION, yaw);
            x += vx;
            z += vz;
            vx *= MC_STONE_SLIP;
            vz *= MC_STONE_SLIP;

            if tick % 7 == 3 {
                legit.send_animation().await?;
                legit
                    .send_use_entity(e_vic, UseEntityAction::Attack)
                    .await?;
            }
            legit
                .send_position_and_look(x, 4.0, z, yaw, pitch, true)
                .await?;
            let _ = tokio::try_join!(
                legit.collect_for(Duration::from_millis(52), true),
                vic.collect_for(Duration::from_millis(52), true),
            )?;
        }

        // 9c. Legit single BedWars bridge 180° turn-around (3-tick turn to hit behind, 3-tick turn back
        //     with natural human pitch drift -> 0 FP!)
        legit
            .send_entity_action(e_legit, EntityActionKind::StartSprinting, 0)
            .await?;
        for step in 1..=3 {
            yaw = wrap_deg(f64::from(yaw + 60.0)) as f32;
            pitch = (pitch + 1.5).clamp(-45.0, 45.0);
            legit
                .send_position_and_look(x, 4.0, z, yaw, pitch, true)
                .await?;
            let _ = legit.collect_for(Duration::from_millis(52), true).await?;
            let _ = step;
        }
        legit.send_animation().await?;
        legit
            .send_position_and_look(x, 4.0, z, yaw, pitch, true)
            .await?;
        let _ = legit.collect_for(Duration::from_millis(52), true).await?;
        for _ in 1..=3 {
            yaw = wrap_deg(f64::from(yaw - 60.0)) as f32;
            pitch = (pitch - 2.25).clamp(-45.0, 45.0);
            legit
                .send_position_and_look(x, 4.0, z, yaw, pitch, true)
                .await?;
            let _ = legit.collect_for(Duration::from_millis(52), true).await?;
        }
        // Drain any trailing packets cleanly
        let pkts = legit.collect_for(Duration::from_millis(80), true).await?;
        let kicked = pkts
            .iter()
            .any(|p| matches!(p, PlayClientbound::Disconnect { .. }));
        assert!(!kicked, "{uname} legit PvP player must never be kicked");
        let vs = h.violations(u_legit);
        assert!(
            vs.is_empty(),
            "{uname} legit PvP player must have ZERO violations; got: {vs:?}"
        );
    }

    h.server.shutdown();
    Ok(())
}

/// Exact vanilla flat-ground / jump kinematic stepper for real-client Zero-FP E2E tests.
#[derive(Clone, Debug)]
struct VanillaFlatMover {
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    on_ground: bool,
    prev_sprinting: bool,
    floor_y: f64,
    protocol: i32,
}

impl VanillaFlatMover {
    fn new(x: f64, y: f64, z: f64, protocol: i32) -> Self {
        Self {
            x,
            y,
            z,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            on_ground: true,
            prev_sprinting: false,
            floor_y: y,
            protocol,
        }
    }

    /// Applies vanilla `EntityPlayer::attackTargetEntityWithCurrentItem` (`0.6x` horizontal hit slowdown).
    fn apply_attack_slowdown(&mut self) {
        self.vx *= 0.6;
        self.vz *= 0.6;
    }

    /// Steps one vanilla tick (`forward`, `strafe` in `{-1.0, 0.0, 1.0}`) and returns `(x, y, z, on_ground)`.
    fn step_tick(
        &mut self,
        forward: f64,
        strafe: f64,
        sprint: bool,
        jump: bool,
        yaw_deg: f32,
    ) -> (f64, f64, f64, bool) {
        let zero_clamp = if self.protocol < 107 { 0.005 } else { 0.003 };
        if self.vx.abs() < zero_clamp {
            self.vx = 0.0;
        }
        if self.vy.abs() < zero_clamp {
            self.vy = 0.0;
        }
        if self.vz.abs() < zero_clamp {
            self.vz = 0.0;
        }

        let was_on_ground = self.on_ground;
        if jump && was_on_ground {
            self.vy = MC_JUMP_VY;
            if sprint {
                let rad = f64::from(yaw_deg).to_radians();
                self.vx -= rad.sin() * MC_SPRINT_JUMP_BOOST;
                self.vz += rad.cos() * MC_SPRINT_JUMP_BOOST;
            }
        }

        let friction = if was_on_ground {
            if sprint && forward > 0.0 {
                MC_GROUND_SPRINT_FRICTION
            } else {
                MC_GROUND_WALK_FRICTION
            }
        } else if sprint && (forward > 0.0 || (self.protocol < 761 && self.prev_sprinting)) {
            MC_AIR_SPRINT_FRICTION
        } else {
            MC_AIR_FRICTION
        };

        (self.vx, self.vz) =
            move_flying_step(self.vx, self.vz, strafe, forward, friction, yaw_deg);

        self.x += self.vx;
        self.z += self.vz;
        let mut next_y = self.y + self.vy;
        let landed = next_y <= self.floor_y;
        if landed {
            next_y = self.floor_y;
            self.vy = 0.0;
        }
        self.y = next_y;
        self.on_ground = landed;

        let pre_slip = if was_on_ground {
            MC_STONE_SLIP
        } else {
            MC_AIR_SLIP
        };
        self.vx *= pre_slip;
        self.vz *= pre_slip;
        self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
        self.prev_sprinting = sprint;

        (self.x, self.y, self.z, self.on_ground)
    }
}

/// Reproduces vanilla `1.13–26.4.1` `Entity::turn` multi-frame `f32` mouse accumulation at
/// 50% sensitivity (`Q = 0.15°`) across `frames_per_tick` render frames (e.g. 12..=25 frames/tick
/// for 240–500 FPS), injecting authentic per-frame `f32` rounding drift.
fn accumulate_mouse_50pct_high_fps(
    yaw: &mut f32,
    pitch: &mut f32,
    total_dx_px: i32,
    total_dy_px: i32,
    frames_per_tick: i32,
) {
    let frames = frames_per_tick.max(1);
    let sx = if total_dx_px < 0 { -1 } else { 1 };
    let sy = if total_dy_px < 0 { -1 } else { 1 };
    let ax = total_dx_px.abs();
    let ay = total_dy_px.abs();
    let base_x = ax / frames;
    let rem_x = ax % frames;
    let base_y = ay / frames;
    let rem_y = ay % frames;
    for frame in 0..frames {
        let step_x = (base_x + i32::from(frame < rem_x)) * sx;
        let step_y = (base_y + i32::from(frame < rem_y)) * sy;
        if step_x != 0 {
            let g = (f64::from(step_x)) as f32 * VANILLA_GCD_50;
            *yaw += g;
        }
        if step_y != 0 {
            let f = (f64::from(step_y)) as f32 * VANILLA_GCD_50;
            *pitch = (*pitch + f).clamp(-75.0, 75.0);
        }
    }
}

/// Returns the unwrapped target yaw (degrees) closest to `ref_yaw` aiming from `(ax, az)` to `(vx, vz)`.
fn nearest_target_yaw(ax: f64, az: f64, vx: f64, vz: f64, ref_yaw: f32) -> f32 {
    let raw = (-(vx - ax)).atan2(vz - az).to_degrees();
    let diff = wrap_deg(raw - f64::from(ref_yaw));
    (f64::from(ref_yaw) + diff) as f32
}

/// Returns the target pitch (degrees) aiming from eye `(ax, ay + 1.62, az)` to torso `(vx, vy + 1.0, vz)`.
fn target_torso_pitch(ax: f64, ay: f64, az: f64, vx: f64, vy: f64, vz: f64) -> f32 {
    let hdist = (vx - ax).hypot(vz - az).max(1e-6);
    let dy = (vy + 1.0) - (ay + 1.62);
    (-dy.atan2(hdist).to_degrees()) as f32
}

/// Drains inbound server packets (echoing `KeepAlive` / `TransactionPing` in FIFO order)
/// for the remainder of a tick period so clients never accelerate past 20 TPS or starve pings.
async fn drain_tick_remainder(
    client: &mut MockMcClient,
    tick_start: Instant,
    target_ms: u64,
) -> anyhow::Result<()> {
    let target = Duration::from_millis(target_ms);
    let remaining = target.saturating_sub(tick_start.elapsed());
    let wait = remaining.max(Duration::from_millis(2));
    let _ = client.collect_for(wait, true).await?;
    Ok(())
}

/// Parallel version of [`drain_tick_remainder`] keeping two live TCP clients draining simultaneously.
async fn drain_pair_tick_remainder(
    a: &mut MockMcClient,
    b: &mut MockMcClient,
    tick_start: Instant,
    target_ms: u64,
) -> anyhow::Result<()> {
    let target = Duration::from_millis(target_ms);
    let remaining = target.saturating_sub(tick_start.elapsed());
    let wait = remaining.max(Duration::from_millis(2));
    let _ = tokio::try_join!(a.collect_for(wait, true), b.collect_for(wait, true))?;
    Ok(())
}

/// Drains trailing packets and asserts the player is still connected with strictly 0.0 VL across ALL checks.
async fn assert_connected_and_zero_vl(
    h: &Harness,
    client: &mut MockMcClient,
    uuid: Uuid,
    label: &str,
) -> anyhow::Result<()> {
    let pkts = client.collect_for(Duration::from_millis(120), true).await?;
    let kicked = pkts
        .iter()
        .any(|p| matches!(p, PlayClientbound::Disconnect { .. }));
    assert!(
        !kicked,
        "{label}: real client must never receive Disconnect"
    );
    assert!(
        h.handle.get_player(uuid).is_some(),
        "{label}: real client must remain online on server"
    );
    let punishes: Vec<PRec> = h
        .p_log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.uuid == uuid)
        .cloned()
        .collect();
    assert!(
        punishes.is_empty(),
        "{label}: real client must have ZERO punishments; got: {punishes:?}"
    );
    let vs = h.violations(uuid);
    assert!(
        vs.is_empty(),
        "{label}: real client must have 0.0 VL across ALL anticheat checks; got: {vs:?}"
    );
    Ok(())
}

/// Test A: Real-Client 240–500 FPS multi-frame `f32` PvP at 50% sensitivity (`Q = 0.15°`).
///
/// Explicitly replays the real user trace deltas (`5.7000, 4.0500, 15.4500, 1.2000, 0.3000, 19.2000`)
/// with multi-frame `f32` accumulation noise across 20 seconds (400 ticks) of active non-OP PvP
/// combat (flicks, strafing, W-tapping, combo hits) and asserts strictly 0.0 VL across ALL checks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_client_high_fps_pvp_50pct_sens_exact_user_trace_zero_fp() -> anyhow::Result<()> {
    let h = Harness::start()?;

    // Place attacker at yaw = 215.0° (exact magnitude of the real user trace) facing victim 2.3 blocks away.
    let init_yaw: f32 = 215.0;
    let rad = f64::from(init_yaw).to_radians();
    let vic_x = 0.5 - rad.sin() * 2.3;
    let vic_z = 0.5 + rad.cos() * 2.3;

    let (mut vic, u_vic, e_vic) = h
        .login(
            ProtocolVersion::V1_20_4,
            "HighFpsVic",
            Location::new(vic_x, 4.0, vic_z, 35.0, 0.0, true),
        )
        .await?;
    // Exempt the stationary punching-bag victim from Anticheat so it is not kicked for ignoring KB
    // while echoing TransactionPings across 400 ticks; attacker `pvp` remains strictly non-OP!
    h.server.server_handle().anticheat_exempt_ticks(u_vic, 1000);
    let (mut pvp, u_pvp, e_pvp) = h
        .login(
            ProtocolVersion::V1_20_4,
            "HighFpsPvp",
            Location::new(0.5, 4.0, 0.5, init_yaw, 5.0, true),
        )
        .await?;

    // Verify player is non-OP Survival (anticheat fully enforced).
    assert!(
        !h.server.permissions().is_op(u_pvp),
        "Test A attacker must be non-OP"
    );

    // Exact pixel counts for the real flagged 50%-sensitivity trace:
    // 38*0.15=5.7000, 27*0.15=4.0500, 103*0.15=15.4500, 8*0.15=1.2000, 2*0.15=0.3000, 128*0.15=19.2000
    const USER_TRACE_PX: [i32; 6] = [38, 27, 103, 8, 2, 128];
    const EXPECTED_DEG: [f64; 6] = [5.7000, 4.0500, 15.4500, 1.2000, 0.3000, 19.2000];
    for (px, exp) in USER_TRACE_PX.iter().zip(EXPECTED_DEG.iter()) {
        assert!((f64::from(*px) * 0.15 - *exp).abs() < 1e-6);
    }
    // High-entropy human inter-hit gaps (in client ticks) across 20 seconds (~3.3 CPS combo rhythm).
    const HIT_GAPS: [usize; 10] = [5, 7, 4, 6, 8, 5, 6, 9, 4, 7];

    let mut mover = VanillaFlatMover::new(0.5, 4.0, 0.5, ProtocolVersion::V1_20_4.protocol);
    let mut yaw: f32 = init_yaw;
    let mut pitch: f32 = 5.0;
    let mut sprinting = false;
    let mut trace_idx: usize = 0;
    let mut hit_gap_idx: usize = 0;
    let mut next_hit_tick: usize = 4;
    let mut hit_count: usize = 0;
    let mut wtap_hit_count: usize = 0;
    let mut wtap_release_ticks: usize = 0;

    // 400 ticks * 51ms ≈ 20.4 seconds of continuous active PvP combat.
    for tick in 0..400usize {
        let tick_start = Instant::now();
        // Vary render framerate across 240–500 FPS (12..=25 render frames per 50ms tick).
        let frames_per_tick = 12 + ((tick * 5 + 3) % 14) as i32;

        let target_yaw = nearest_target_yaw(mover.x, mover.z, vic_x, vic_z, yaw);
        let target_pitch = target_torso_pitch(mover.x, mover.y, mover.z, vic_x, 4.0, vic_z);
        let dist_to_vic = (vic_x - mover.x).hypot(vic_z - mover.z);

        let is_pre_hit = tick + 1 == next_hit_tick;
        let is_hit_tick = tick == next_hit_tick;

        if is_pre_hit {
            // Re-acquire victim cleanly (quantized 0.15° with ±2px human offset) before attacking.
            let aim_offset_px = [2, -2, 1, -1, 3, -2][(tick / 5) % 6];
            let p_offset_px = [1, -1, 2, -2, 0, 1][(tick / 7) % 6];
            let dx_px =
                ((f64::from(target_yaw - yaw) / 0.15).round() as i32).clamp(-160, 160)
                    + aim_offset_px;
            let dy_px =
                ((f64::from(target_pitch - pitch) / 0.15).round() as i32).clamp(-60, 60)
                    + p_offset_px;
            accumulate_mouse_50pct_high_fps(&mut yaw, &mut pitch, dx_px, dy_px, frames_per_tick);
        } else if is_hit_tick {
            // On hit tick: small natural tracking delta from the user's trace (`0.3000°` or `1.2000°`)
            // kept strictly on the victim's hitbox.
            let raw_dx = (f64::from(target_yaw - yaw) / 0.15).round() as i32;
            let nudge = if hit_count.is_multiple_of(2) { 2 } else { -2 };
            let dx_px = (raw_dx + nudge).clamp(-16, 16);
            let dy_px = ((f64::from(target_pitch - pitch) / 0.15).round() as i32).clamp(-10, 10);
            accumulate_mouse_50pct_high_fps(&mut yaw, &mut pitch, dx_px, dy_px, frames_per_tick);
        } else {
            // Active combat tracking & flicks replaying ALL 6 exact user trace deltas
            // (`5.7000, 4.0500, 15.4500, 1.2000, 0.3000, 19.2000`) with 240–500 FPS `f32` noise!
            let total_px = USER_TRACE_PX[trace_idx % USER_TRACE_PX.len()];
            trace_idx += 1;
            let sign_x = if yaw > target_yaw + 6.0 {
                -1
            } else if yaw < target_yaw - 6.0 || trace_idx.is_multiple_of(2) {
                1
            } else {
                -1
            };
            let pitch_px = if total_px <= 38 {
                let sign_y = if pitch > 14.0 {
                    -1
                } else if pitch < -4.0 || trace_idx.is_multiple_of(3) {
                    1
                } else {
                    -1
                };
                total_px * sign_y
            } else {
                let sign_y = if pitch > 10.0 { -1 } else { 1 };
                8 * sign_y
            };
            accumulate_mouse_50pct_high_fps(
                &mut yaw,
                &mut pitch,
                total_px * sign_x,
                pitch_px,
                frames_per_tick,
            );
        }

        // Discrete WASD strafing + W-tapping keeping attacker strictly inside [1.5, 2.55] blocks of victim.
        let (forward, strafe, want_sprint) = if wtap_release_ticks > 0 {
            wtap_release_ticks -= 1;
            (
                0.0,
                if (tick / 8).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                },
                false,
            )
        } else if dist_to_vic < 1.75 {
            // S-tap back slightly while strafing so player never overlaps victim hitbox.
            (
                -1.0,
                if (tick / 10).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                },
                false,
            )
        } else if dist_to_vic > 2.05 || (is_hit_tick && dist_to_vic > 1.85) {
            // W-tap sprint in towards victim!
            let st = if (tick / 6).is_multiple_of(3) {
                0.0
            } else if (tick / 6).is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            (1.0, st, true)
        } else {
            // Pure A/D combat strafing around victim.
            (
                0.0,
                if (tick / 9).is_multiple_of(2) {
                    1.0
                } else {
                    -1.0
                },
                false,
            )
        };

        // Sync EntityAction sprint transitions BEFORE PosLook (vanilla 1.20.4 wire order).
        if want_sprint && !sprinting {
            pvp.send_entity_action(e_pvp, EntityActionKind::StartSprinting, 0)
                .await?;
            sprinting = true;
        } else if !want_sprint && sprinting {
            pvp.send_entity_action(e_pvp, EntityActionKind::StopSprinting, 0)
                .await?;
            sprinting = false;
        }

        // Execute melee combo hit strictly BEFORE PosLook when crosshair & reach are clean.
        let mut did_attack = false;
        if is_hit_tick && dist_to_vic <= 2.65 {
            let yaw_off = wrap_deg(f64::from(yaw - target_yaw)).abs();
            let pitch_off = (f64::from(pitch - target_pitch)).abs();
            if yaw_off <= 6.0 && pitch_off <= 12.0 {
                pvp.send_animation().await?;
                pvp.send_use_entity(e_vic, UseEntityAction::Attack).await?;
                did_attack = true;
                hit_count += 1;
                if sprinting {
                    // Authentic vanilla W-tap hit: 0.6x slowdown + StopSprinting + 1-tick W release.
                    mover.apply_attack_slowdown();
                    pvp.send_entity_action(e_pvp, EntityActionKind::StopSprinting, 0)
                        .await?;
                    sprinting = false;
                    wtap_release_ticks = 1;
                    wtap_hit_count += 1;
                }
            }
            next_hit_tick = tick + HIT_GAPS[hit_gap_idx % HIT_GAPS.len()];
            hit_gap_idx += 1;
        } else if is_hit_tick {
            next_hit_tick = tick + 2;
        }

        let eff_forward = if did_attack && wtap_release_ticks > 0 {
            0.0
        } else {
            forward
        };
        let (nx, ny, nz, on_ground) = mover.step_tick(eff_forward, strafe, sprinting, false, yaw);
        pvp.send_position_and_look(nx, ny, nz, yaw, pitch, on_ground)
            .await?;

        // Keep victim alive & ticking, and echo KeepAlive / TransactionPing on both clients every tick across 20s.
        if tick.is_multiple_of(4) {
            h.server.server_handle().set_health(u_vic, 20.0, 20);
            vic.send_player_on_ground(true).await?;
        }
        drain_pair_tick_remainder(&mut pvp, &mut vic, tick_start, 51).await?;
    }

    assert!(
        hit_count >= 35,
        "Test A must exercise sustained active PvP combat (>= 35 hits over 20s); got {hit_count}"
    );
    assert!(
        wtap_hit_count >= 10,
        "Test A must exercise authentic W-tap sprint-reset hits (>= 10); got {wtap_hit_count}"
    );
    assert_connected_and_zero_vl(&h, &mut pvp, u_pvp, "Test A (240-500 FPS 50% sens PvP)").await?;

    h.server.shutdown();
    Ok(())
}

/// Test B: Real-Client Ctrl / ToggleSprint Melee PvP + 1.8.9 Pre-Move Flick-Hits & Butterfly Double-Clicks.
///
/// Exercises:
/// 1. Ground W+D melee hits where client keeps `sprinting = true` in the same tick after `0.6x`
///    attack slowdown WITHOUT resending `StartSprinting`
/// 2. Sprint-jump melee hits (`0.6x` slowdown + `+0.42` jump + `+0.2` sprint-jump boost, keeping
///    `sprinting = true` without resending `StartSprinting`)
/// 3. Repeated 1.8.9 pre-move flick-hits (`UseEntity` before `PosLook`, resolving ON target)
/// 4. Same-tick butterfly double-clicks before `PosLook` (2 attacks 3ms apart before `PosLook`)
///
/// Asserts strictly 0.0 VL across ALL checks (no `KillAura`, `Speed`, `SilentStrafe`, `KeepSprint`,
/// `SilentLookDesync`, `Hitbox`, or `AutoClicker`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_client_ctrl_togglesprint_pvp_and_butterfly_doubleclick_zero_fp() -> anyhow::Result<()>
{
    let h = Harness::start()?;

    let (mut vic, _u_vic, e_vic) = h
        .login(
            ProtocolVersion::V1_8_9,
            "CtrlVic",
            Location::new(0.5, 4.0, 2.7, 180.0, 0.0, true),
        )
        .await?;
    let (mut atk, u_atk, e_atk) = h
        .login(
            ProtocolVersion::V1_8_9,
            "CtrlPvp",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
        )
        .await?;

    let mut m_atk = VanillaFlatMover::new(0.5, 4.0, 0.5, ProtocolVersion::V1_8_9.protocol);
    let mut m_vic = VanillaFlatMover::new(0.5, 4.0, 2.7, ProtocolVersion::V1_8_9.protocol);
    let mut yaw: f32 = 0.0;
    let mut pitch: f32 = 4.5;

    // Send `StartSprinting` ONCE (Ctrl / ToggleSprint held continuously — NEVER resent after hits!).
    atk.send_entity_action(e_atk, EntityActionKind::StartSprinting, 0)
        .await?;

    // Phase B1: Ctrl / ToggleSprint Ground W+D melee hits (4 hits, no StartSprinting resent!).
    let mut b1_hits = 0usize;
    for tick in 0..24usize {
        let tick_start = Instant::now();

        // Victim walks cleanly along (-X, +Z) (`yaw=180°, forward=-1, strafe=+1`), keeping reach ~1.8..2.3b.
        let (vx, vy, vz, v_gnd) = m_vic.step_tick(-1.0, 1.0, false, false, 180.0);
        vic.send_position_and_look(vx, vy, vz, 180.0, 0.0, v_gnd)
            .await?;

        // Track victim with valid 0.15° mouse increments + human ±2px jitter.
        let ty = nearest_target_yaw(m_atk.x, m_atk.z, vx, vz, yaw);
        let tp = target_torso_pitch(m_atk.x, m_atk.y, m_atk.z, vx, vy, vz);
        let jx = [2, -3, 1, -2, 3, -1][tick % 6];
        let jp = [1, -1, 2, -2, 1, 0][tick % 6];
        let dx_px = ((f64::from(ty - yaw) / 0.15).round() as i32).clamp(-30, 30) + jx;
        let dy_px = ((f64::from(tp - pitch) / 0.15).round() as i32).clamp(-15, 15) + jp;
        accumulate_mouse_50pct_high_fps(&mut yaw, &mut pitch, dx_px, dy_px, 16);

        let dist = (vx - m_atk.x).hypot(vz - m_atk.z);
        if matches!(tick, 4 | 9 | 15 | 20) && dist <= 2.7 {
            atk.send_animation().await?;
            atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            // Vanilla Ctrl/ToggleSprint: `clickMouse()` applies 0.6x slowdown, then `onLivingUpdate()`
            // keeps `sprinting = true` in the same tick WITHOUT resending `StartSprinting`!
            m_atk.apply_attack_slowdown();
            b1_hits += 1;
        }

        // Ground W+D (`forward = 1.0, strafe = -1.0`, `sprint = true`)!
        let (ax, ay, az, a_gnd) = m_atk.step_tick(1.0, -1.0, true, false, yaw);
        atk.send_position_and_look(ax, ay, az, yaw, pitch, a_gnd)
            .await?;

        drain_pair_tick_remainder(&mut atk, &mut vic, tick_start, 52).await?;
    }
    assert_eq!(b1_hits, 4, "Phase B1 must land 4 Ctrl/ToggleSprint W+D hits");

    // Phase B2: Ctrl / ToggleSprint Sprint-Jump melee hits (still NEVER resending StartSprinting!).
    // Victim sprints straight forward along the line from attacker -> victim so attacker stays in reach
    // across 3 complete sprint-jump arcs.
    let chase_yaw = quantize_gcd(
        nearest_target_yaw(m_atk.x, m_atk.z, m_vic.x, m_vic.z, yaw),
        VANILLA_GCD_50,
    );
    vic.send_entity_action(e_vic, EntityActionKind::StartSprinting, 0)
        .await?;
    let mut b2_jump_hits = 0usize;
    let mut air_ticks_since_jump = 0usize;
    // Give victim 2 ticks head-start to ensure ~2.3b spacing before starting sprint-jumps.
    for t in 0..40usize {
        let tick_start = Instant::now();

        let (vx, vy, vz, v_gnd) = m_vic.step_tick(1.0, 0.0, true, false, chase_yaw);
        vic.send_position_and_look(vx, vy, vz, chase_yaw, 0.0, v_gnd)
            .await?;

        let ty = nearest_target_yaw(m_atk.x, m_atk.z, vx, vz, yaw);
        let tp = target_torso_pitch(m_atk.x, m_atk.y, m_atk.z, vx, vy, vz);
        let jx = [1, -2, 2, -1, 3, -2][t % 6];
        let jp = [1, -1, 0, 2, -1, 1][t % 6];
        let dx_px = ((f64::from(ty - yaw) / 0.15).round() as i32).clamp(-40, 40) + jx;
        let dy_px = ((f64::from(tp - pitch) / 0.15).round() as i32).clamp(-15, 15) + jp;
        accumulate_mouse_50pct_high_fps(&mut yaw, &mut pitch, dx_px, dy_px, 16);

        let dist = (vx - m_atk.x).hypot(vz - m_atk.z);
        let do_jump_hit = m_atk.on_ground && t >= 2 && b2_jump_hits < 3 && dist <= 2.75;
        if do_jump_hit {
            atk.send_animation().await?;
            atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
            m_atk.apply_attack_slowdown();
            b2_jump_hits += 1;
            air_ticks_since_jump = 0;
        } else if !m_atk.on_ground {
            air_ticks_since_jump += 1;
        }

        let (ax, ay, az, a_gnd) = m_atk.step_tick(1.0, 0.0, true, do_jump_hit, yaw);
        atk.send_position_and_look(ax, ay, az, yaw, pitch, a_gnd)
            .await?;

        drain_pair_tick_remainder(&mut atk, &mut vic, tick_start, 52).await?;

        if b2_jump_hits >= 3 && m_atk.on_ground && air_ticks_since_jump >= 8 {
            break;
        }
    }
    assert_eq!(
        b2_jump_hits, 3,
        "Phase B2 must land 3 Ctrl/ToggleSprint sprint-jump hits"
    );

    // Stop sprinting and coast smoothly to rest for Phases B3 & B4.
    atk.send_entity_action(e_atk, EntityActionKind::StopSprinting, 0)
        .await?;
    vic.send_entity_action(e_vic, EntityActionKind::StopSprinting, 0)
        .await?;
    for _ in 0..8 {
        let tick_start = Instant::now();
        let (ax, ay, az, a_gnd) = m_atk.step_tick(0.0, 0.0, false, false, yaw);
        atk.send_position_and_look(ax, ay, az, yaw, pitch, a_gnd)
            .await?;
        let (vx, vy, vz, v_gnd) = m_vic.step_tick(0.0, 0.0, false, false, chase_yaw);
        vic.send_position_and_look(vx, vy, vz, chase_yaw, 0.0, v_gnd)
            .await?;
        drain_pair_tick_remainder(&mut atk, &mut vic, tick_start, 52).await?;
    }

    // Ensure victim is ~2.1 blocks away for clean melee flick-hits & butterfly double-clicks.
    let v_loc = Location::new(m_atk.x, 4.0, m_atk.z + 2.1, 180.0, 0.0, true);
    h.handle.teleport_player(vic.uuid().unwrap(), v_loc)?;
    let _ = vic
        .recv_until(Duration::from_secs(2), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    vic.send_position_and_look(v_loc.x, v_loc.y, v_loc.z, v_loc.yaw, v_loc.pitch, true)
        .await?;
    let _ = tokio::try_join!(
        atk.collect_for(Duration::from_millis(60), true),
        vic.collect_for(Duration::from_millis(60), true),
    )?;

    let base_target_yaw = nearest_target_yaw(m_atk.x, m_atk.z, v_loc.x, v_loc.z, 0.0);
    let on_target_yaw = quantize_gcd(base_target_yaw, VANILLA_GCD_50);
    let on_target_pitch = quantize_gcd(
        target_torso_pitch(m_atk.x, 4.0, m_atk.z, v_loc.x, 4.0, v_loc.z),
        VANILLA_GCD_50,
    );

    // Phase B3: 1.8.9 Pre-Move Flick-Hits (`UseEntity` before `PosLook`, staying ON target afterward).
    for flick in 0..5usize {
        // Turn smoothly away (`+45°`) over 3 ticks (non-snap-back setup).
        let off_yaw = on_target_yaw + 45.0;
        for step in 1..=3 {
            let y_step = on_target_yaw + (step as f32) * 15.0;
            atk.send_position_and_look(m_atk.x, 4.0, m_atk.z, y_step, 0.0, true)
                .await?;
            let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        }
        // Hold off-target heading for 2 ticks so pre-attack look is strictly 45° off victim.
        for _ in 0..2 {
            atk.send_position_and_look(m_atk.x, 4.0, m_atk.z, off_yaw, 0.0, true)
                .await?;
            let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        }
        // 1.8.9 pre-move flick-hit: `Animation` + `UseEntity(Attack)` BEFORE `PosLook`!
        atk.send_animation().await?;
        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
        tokio::time::sleep(Duration::from_millis(20 + (flick % 3) as u64 * 12)).await;
        // Post-attack `PosLook` arrives cleanly ON target and STAYS on target for 5 ticks!
        atk.send_position_and_look(
            m_atk.x,
            4.0,
            m_atk.z,
            on_target_yaw,
            on_target_pitch,
            true,
        )
        .await?;
        let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        for hold in 0..5usize {
            let dy = if hold.is_multiple_of(2) {
                0.30_f32
            } else {
                -0.30_f32
            };
            let dp = if hold.is_multiple_of(2) {
                0.15_f32
            } else {
                -0.15_f32
            };
            atk.send_position_and_look(
                m_atk.x,
                4.0,
                m_atk.z,
                on_target_yaw + dy,
                on_target_pitch + dp,
                true,
            )
            .await?;
            let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        }
    }

    // Phase B4: Same-tick butterfly double-clicks BEFORE `PosLook` (2 attacks 3ms apart before `PosLook`!).
    for bf in 0..3usize {
        // Smoothly rotate 105° away from victim over 5 ticks (21°/tick).
        for step in 1..=5 {
            let y_step = on_target_yaw + (step as f32) * 21.0;
            atk.send_position_and_look(m_atk.x, 4.0, m_atk.z, y_step, 0.0, true)
                .await?;
            let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        }
        let off_yaw = on_target_yaw + 105.0;
        for _ in 0..3 {
            atk.send_position_and_look(m_atk.x, 4.0, m_atk.z, off_yaw, 0.0, true)
                .await?;
            let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        }
        // Butterfly double-click on the SAME tick before `PosLook`:
        atk.send_animation().await?;
        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
        tokio::time::sleep(Duration::from_millis(3)).await;
        atk.send_animation().await?;
        atk.send_use_entity(e_vic, UseEntityAction::Attack).await?;
        // 15ms later: `PosLook` lands cleanly ON target -> refunds both pending Hitbox/FOV buffers!
        tokio::time::sleep(Duration::from_millis(15)).await;
        atk.send_position_and_look(
            m_atk.x,
            4.0,
            m_atk.z,
            on_target_yaw,
            on_target_pitch,
            true,
        )
        .await?;
        let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        // Stay on target with natural micro-aim for 6 ticks (plus space between butterfly bursts).
        for hold in 0..(6 + bf) {
            let dy = if hold.is_multiple_of(2) {
                0.45_f32
            } else {
                -0.30_f32
            };
            let dp = if hold.is_multiple_of(2) {
                0.15_f32
            } else {
                -0.30_f32
            };
            atk.send_position_and_look(
                m_atk.x,
                4.0,
                m_atk.z,
                on_target_yaw + dy,
                on_target_pitch + dp,
                true,
            )
            .await?;
            let _ = atk.collect_for(Duration::from_millis(52), true).await?;
        }
    }

    assert_connected_and_zero_vl(
        &h,
        &mut atk,
        u_atk,
        "Test B (Ctrl/ToggleSprint + 1.8.9 flick + butterfly double-click)",
    )
    .await?;

    h.server.shutdown();
    Ok(())
}

/// Test C: Real-Client BedWars Bridge Whip-Hits + Holding LMB on a Protected / Spawn-Protected Block.
///
/// Exercises:
/// 1. BedWars bridge whip-hits (`70°` flick -> hit -> return within `15°` 4 ticks later, repeated)
///    plus pitch-clamped (`89°`) bridge clutch turns -> 0 `SilentSnapBack` / `SilentExitSnap` / `SilentVReturn`
/// 2. Holding LMB (`Dig(START)` + 60 consecutive 50ms `Animation` swings + `Dig(ABORT)`) on a
///    plugin-cancelled / spawn-protected stone block -> 0 `AutoClicker ConstantTickBot` VL and no kick!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_client_bedwars_bridge_whiphit_and_protected_block_lmb_hold_zero_fp()
-> anyhow::Result<()> {
    let h = Harness::start()?;

    let protected_pos = BlockPos::new(12, 4, 10);
    // Register spawn/map protection canceling left-click `PlayerInteractEvent` on `protected_pos`.
    h.server
        .plugin_events()
        .register::<PlayerInteractEvent, _>("qa-spawn-protect", EventPriority::Normal, move |ev| {
            if !ev.is_right_click && ev.clicked_block == Some(protected_pos) {
                ev.cancelled = true;
            }
        });

    let (_vic, _u_vic, e_vic) = h
        .login(
            ProtocolVersion::V1_8_9,
            "BridgeVic",
            Location::new(10.5, 4.0, 12.6, 180.0, 0.0, true),
        )
        .await?;
    let (mut bridge, u_bridge, _) = h
        .login(
            ProtocolVersion::V1_8_9,
            "BridgePlayer",
            Location::new(10.5, 4.0, 10.5, 70.05, 0.0, true),
        )
        .await?;

    // Place the protected stone block next to the player (eye distance ~2.29 blocks).
    h.handle
        .set_block(protected_pos, BlockState::new(block::STONE, 0))?;
    let _ = bridge.collect_for(Duration::from_millis(50), true).await?;

    // Phase C1: BedWars bridge whip-hits (`70.05°` flick -> hit -> return to `56.10°` [within 15°] 4 ticks later).
    for _round in 0..4usize {
        // Hold bridge heading `(70.05°, 0.0°)` for 4 ticks.
        for _ in 0..4 {
            bridge
                .send_position_and_look(10.5, 4.0, 10.5, 70.05, 0.0, true)
                .await?;
            let _ = bridge.collect_for(Duration::from_millis(52), true).await?;
        }
        // Whip `70.05°` onto victim behind/beside bridge.
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 0.0, 4.95, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(52), true).await?;

        // Attack victim on the tick facing them.
        bridge.send_animation().await?;
        bridge
            .send_use_entity(e_vic, UseEntityAction::Attack)
            .await?;
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 0.30, 5.10, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(52), true).await?;

        // 3 combat/recovery ticks with natural `0.15°`-quantized micro-drift before turning back on tick +4.
        for step in 1..=3usize {
            let y_m = 0.30 + (step as f32) * 0.45;
            let p_m = 5.10 - (step as f32) * 0.30;
            bridge
                .send_position_and_look(10.5, 4.0, 10.5, y_m, p_m, true)
                .await?;
            let _ = bridge.collect_for(Duration::from_millis(52), true).await?;
        }

        // Tick +4 after hit: whip back to `56.10°` (`13.95° <= 15°` from original `70.05°` bridge heading!).
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 56.10, 1.95, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(52), true).await?;

        // Settle smoothly back toward `70.05°` over 4 ticks before next round.
        for step in 1..=4usize {
            let y_s = 56.10 + (step as f32) * 3.45;
            let p_s = (1.95 - (step as f32) * 0.45).max(0.0);
            bridge
                .send_position_and_look(10.5, 4.0, 10.5, y_s, p_s, true)
                .await?;
            let _ = bridge.collect_for(Duration::from_millis(52), true).await?;
        }
    }

    // Bonus C1b: Pitch-clamped bridge clutch (`pitch = 89.0°` -> flick up to `18.0°` -> hit -> back to `89.0°`).
    for _ in 0..2 {
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 0.0, 89.0, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(52), true).await?;
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 0.0, 18.0, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(52), true).await?;
        bridge.send_animation().await?;
        bridge
            .send_use_entity(e_vic, UseEntityAction::Attack)
            .await?;
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 0.0, 18.0, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(52), true).await?;
        bridge
            .send_position_and_look(10.5, 4.0, 10.5, 0.0, 89.0, true)
            .await?;
        let _ = bridge.collect_for(Duration::from_millis(120), true).await?;
    }

    // Phase C2: Holding LMB on a protected / spawn-protected block:
    // `Dig(START)` (cancelled by `PlayerInteractEvent`) + 60 consecutive exact-50ms `Animation` swings!
    bridge
        .send_position_and_look(10.5, 4.0, 10.5, -90.0, 15.0, true)
        .await?;
    let _ = bridge.collect_for(Duration::from_millis(60), true).await?;

    bridge.send_digging(DIG_START, protected_pos, 4).await?;
    for _tick in 0..60usize {
        let tick_start = Instant::now();
        // Exact vanilla 1.8.9 LMB-hold stream: 1 `Animation` swing every 50ms tick while mining!
        bridge.send_animation().await?;
        bridge.send_player_on_ground(true).await?;
        drain_tick_remainder(&mut bridge, tick_start, 50).await?;
    }
    bridge.send_digging(DIG_ABORT, protected_pos, 4).await?;

    // Confirm protected stone block is still intact in the world.
    assert_eq!(
        h.server.world().get_block(protected_pos).block_id(),
        block::STONE,
        "protected stone block must remain intact"
    );
    assert_connected_and_zero_vl(
        &h,
        &mut bridge,
        u_bridge,
        "Test C (BedWars whip-hit + protected block LMB hold)",
    )
    .await?;

    h.server.shutdown();
    Ok(())
}

/// Test D: Real-Client `1.20.4` (`protocol 765`) Duplicate `PosRot` + `UseItem` + `<1ms` Move Bridging,
/// `1.13+` LWJGL3 `ClickWindow` Immediately After `Move`, `850ms` WiFi Stall Burst, and `1.13+` Water Sinking.
///
/// Asserts strictly 0.0 VL across ALL anticheat checks (`Timer`, `Blink`, `BadPackets`, `Speed`,
/// `Fly`, `Gravity`, `InventoryMove`, `KillAura`) and player remains connected!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_client_1_17_dup_posrot_wifi_stall_lwjgl3_inv_and_water_zero_fp() -> anyhow::Result<()>
{
    let h = Harness::start()?;

    let (mut client, u_mod, _) = h
        .login(
            ProtocolVersion::V1_20_4,
            "Modern1204",
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
        )
        .await?;

    // Build a deep contained water pool (`x=18..=22, z=18..=22, y=4..=12`) for Phase D4.
    for x in 17..=23 {
        for z in 17..=23 {
            let is_wall = x == 17 || x == 23 || z == 17 || z == 23;
            h.handle
                .set_block(BlockPos::new(x, 3, z), BlockState::new(block::STONE, 0))?;
            for y in 4..=12 {
                let state = if is_wall {
                    BlockState::new(block::STONE, 0)
                } else {
                    BlockState::new(block::WATER, 0)
                };
                h.handle.set_block(BlockPos::new(x, y, z), state)?;
            }
        }
    }
    let _ = client.collect_for(Duration::from_millis(60), true).await?;
    assert_eq!(
        h.server.world().get_block(BlockPos::new(20, 11, 20)).block_id(),
        block::WATER,
        "deep water pool must be populated before Phase D4"
    );

    let mut mover = VanillaFlatMover::new(0.5, 4.0, 0.5, ProtocolVersion::V1_20_4.protocol);

    // Phase D1: `1.17–1.20.6` (`protocol 765`) `+50ms` `PosRot(same_xyz)` + `UseItem` + `<1ms` real `Move` bridging.
    for _tick in 0..20usize {
        let tick_start = Instant::now();
        // Start of tick T+1 (`+50ms` after previous Move): `startUseItem()` sends stationary PosRot + UseItem.
        client
            .send_position_and_look(mover.x, mover.y, mover.z, 0.0, 75.0, mover.on_ground)
            .await?;
        client.send_use_item(None).await?;
        // `<1ms` later (immediately): real tick movement packet!
        let (nx, ny, nz, on_ground) = mover.step_tick(1.0, 0.0, false, false, 0.0);
        client
            .send_position_and_look(nx, ny, nz, 0.0, 75.0, on_ground)
            .await?;
        drain_tick_remainder(&mut client, tick_start, 52).await?;
    }

    // Coast to a clean standstill before inventory clicks.
    for _ in 0..6 {
        let tick_start = Instant::now();
        let (nx, ny, nz, on_ground) = mover.step_tick(0.0, 0.0, false, false, 0.0);
        client
            .send_position_and_look(nx, ny, nz, 0.0, 0.0, on_ground)
            .await?;
        drain_tick_remainder(&mut client, tick_start, 52).await?;
    }

    // Phase D2: `1.13+` (`protocol 765`) LWJGL3 render-frame `ClickWindow` immediately (2ms) after `Move`.
    for i in 0..15i16 {
        let tick_start = Instant::now();
        client
            .send_position_and_look(mover.x, mover.y, mover.z, 0.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(2)).await;
        client
            .send_click_window(0, 36 + (i % 9), 0, i + 1, 0, None)
            .await?;
        drain_tick_remainder(&mut client, tick_start, 52).await?;
    }

    // Phase D3: Single `850ms` WiFi TCP RTO stall followed by a 16-packet catch-up burst (`1ms` apart).
    // First run 10 steady normal ticks so timer balance is clean (`<= 0`).
    for _ in 0..10 {
        let tick_start = Instant::now();
        let (nx, ny, nz, on_ground) = mover.step_tick(1.0, 0.0, false, false, 0.0);
        client
            .send_position_and_look(nx, ny, nz, 0.0, 0.0, on_ground)
            .await?;
        drain_tick_remainder(&mut client, tick_start, 52).await?;
    }
    // 850ms WiFi stall (no packets delivered across the link).
    tokio::time::sleep(Duration::from_millis(850)).await;
    // TCP RTO recovery delivers 16 queued movement packets ~1ms apart!
    for _ in 0..16 {
        let (nx, ny, nz, on_ground) = mover.step_tick(1.0, 0.0, false, false, 0.0);
        client
            .send_position_and_look(nx, ny, nz, 0.0, 0.0, on_ground)
            .await?;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    // Resume 15 normal steady ticks and echo KeepAlive / TransactionPing.
    for _tick in 0..15usize {
        let tick_start = Instant::now();
        let (nx, ny, nz, on_ground) = mover.step_tick(1.0, 0.0, false, false, 0.0);
        client
            .send_position_and_look(nx, ny, nz, 0.0, 0.0, on_ground)
            .await?;
        drain_tick_remainder(&mut client, tick_start, 52).await?;
    }

    // Phase D4: `1.13+` non-sprinting water sinking (`-0.005` gravity -> `-0.025` terminal velocity).
    let water_start = Location::new(20.5, 11.0, 20.5, 0.0, 0.0, false);
    h.handle.teleport_player(u_mod, water_start)?;
    let _ = client
        .recv_until(Duration::from_secs(2), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    client
        .send_position_and_look(20.5, 11.0, 20.5, 0.0, 0.0, false)
        .await?;
    let _ = client.collect_for(Duration::from_millis(52), true).await?;

    let mut wy = 11.0_f64;
    let mut wvy = 0.0_f64;
    for _tick in 0..28usize {
        let tick_start = Instant::now();
        if wvy.abs() < 0.003 {
            wvy = 0.0;
        }
        wy += wvy;
        client.send_position(20.5, wy, 20.5, false).await?;
        wvy = wvy * 0.8 - 0.005;
        drain_tick_remainder(&mut client, tick_start, 52).await?;
    }
    assert!(
        (wvy - (-0.025)).abs() < 1e-4,
        "1.13+ water sinking must converge to -0.025 terminal velocity; got {wvy}"
    );

    assert_connected_and_zero_vl(
        &h,
        &mut client,
        u_mod,
        "Test D (1.20.4 dup_posrot + LWJGL3 inv + 850ms WiFi stall + 1.13+ water sinking)",
    )
    .await?;

    h.server.shutdown();
    Ok(())
}
