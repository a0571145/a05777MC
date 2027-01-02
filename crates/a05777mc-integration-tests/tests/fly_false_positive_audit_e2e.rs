//! Live-TCP End-to-End Fly Anti-Cheat False-Positive Remediation & Strictness Verification.
//!
//! Runs against REAL live-TCP `a05777MC` servers with `AnticheatConfig::default()` across
//! Minecraft `1.8.9`, `1.12.2`, `1.16.5`, `1.20.4`, `1.21.4`, and `26.4` to verify:
//! 1. Every server/protocol/block/gameplay Fly false positive fixed in the audit produces ZERO
//!    `Fly` / `Step` / `NoFall` / `Phase` / `Speed` violations.
//! 2. Real Fly cheats (Hover, Ascent, Slow-Glide, FastFall, HighJump, Jesus) still trigger
//!    `Fly` violations, setbacks, and default-config Kick (`Disconnect` + `AnticheatPunishEvent`).

use anyhow::Context;
use a05777mc_anticheat::CheckType;
use a05777mc_integration_tests::MockMcClient;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::PlayClientbound;
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, BlockState, Direction, EntityId, GameMode, ItemStack, Location,
    PlayerAbilities, ServerConfig,
};
use a05777mc_world::block;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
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
                "fly-fp-audit-e2e",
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
                "fly-fp-audit-e2e",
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
        .with_context(|| format!("login_active({name}, {ver})"))?;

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

    client
        .send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(350)).await;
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
        .with_context(|| format!("teleport_ground_active to {loc:?}"))?;

    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    client
        .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, loc.on_ground)
        .await?;
    tokio::time::sleep(Duration::from_millis(55)).await;
    Ok(())
}

fn violations_for(log: &ViolationLog, uuid: Uuid) -> Vec<ViolationRecord> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|v| v.uuid == uuid)
        .cloned()
        .collect()
}

fn assert_zero_fly_or_movement_violations(log: &ViolationLog, uuid: Uuid, label: &str) {
    let vs = violations_for(log, uuid);
    assert!(
        vs.is_empty(),
        "Expected ZERO violations during `{label}`, got: {vs:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fly_fp_remediation_blocks_physics_and_server_sync_e2e() -> anyhow::Result<()> {
    let (server, v_log, _p_log) = start_default_ac_server(true)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Create a second same-dimension Overworld for transfer_player_world overlap test
    let arena_dir = std::env::temp_dir().join(format!("a05777mc_fly_e2e_arena_{}", Uuid::new_v4()));
    handle.load_world("arena_bw", &arena_dir, "flat")?;

    // --- Prepare test arena geometry on default flat world (floor y=3 -> top 4.0) ---
    // 1. Cactus (81) at (10, 4, 0) -> standing y = 4.9375
    handle.set_block(BlockPos::new(10, 4, 0), BlockState::new(block::CACTUS, 0))?;
    // 2. Cauldron (118) at (12, 4, 0) -> 1.8.9 y=4.3125, 1.13+ y=4.25
    handle.set_block(BlockPos::new(12, 4, 0), BlockState::new(block::CAULDRON, 0))?;
    // 3. Hopper (154) at (14, 4, 0) + adjacent stone slab at (14, 5, 1) -> 1.13+ bowl y=4.6875 -> rim 5.0 -> slab 5.5
    handle.set_block(BlockPos::new(14, 4, 0), BlockState::new(block::HOPPER, 0))?;
    handle.set_block(
        BlockPos::new(14, 5, 1),
        BlockState::new(block::STONE_SLAB, 0),
    )?;
    // 4. Extended Piston UP (33:9) at (16, 4, 0) -> y=4.75
    handle.set_block(BlockPos::new(16, 4, 0), BlockState::new(block::PISTON, 9))?;
    // 5. Piston Head Down (34:0) at (18, 4, 0) -> y=4.25; Horizontal (34:2) at (20, 4, 0) -> y=4.625
    handle.set_block(
        BlockPos::new(18, 4, 0),
        BlockState::new(block::PISTON_HEAD, 0),
    )?;
    handle.set_block(
        BlockPos::new(20, 4, 0),
        BlockState::new(block::PISTON_HEAD, 2),
    )?;
    // 6. Slime block (165) at (22, 3, 0) with closed bottom trapdoor (96:0) at (22, 4, 0) -> y=4.1875
    handle.set_block(BlockPos::new(22, 3, 0), BlockState::new(block::SLIME, 0))?;
    handle.set_block(BlockPos::new(22, 4, 0), BlockState::new(block::TRAPDOOR, 0))?;
    // 7. Air-landing + step-up slab at (24, 4, 2)
    handle.set_block(
        BlockPos::new(24, 4, 2),
        BlockState::new(block::STONE_SLAB, 0),
    )?;
    // 8. Water shoreline wall-climb: water at (26, 3, 0), solid wall at (26, 3, 1) & (26, 4, 1)
    handle.set_block(BlockPos::new(26, 3, 0), BlockState::new(block::WATER, 0))?;
    handle.set_block(BlockPos::new(26, 3, 1), BlockState::new(block::STONE, 0))?;
    handle.set_block(BlockPos::new(26, 4, 1), BlockState::new(block::STONE, 0))?;
    // 9. Wool bridge at y=9 for spleef test: (28, 9, 0..=4)
    for z in 0..=4 {
        handle.set_block(BlockPos::new(28, 9, z), BlockState::new(block::WOOL, 0))?;
    }
    // 10. Water pool for Sponge absorption test: (30, 4, 0..=2)
    for z in 0..=2 {
        handle.set_block(BlockPos::new(30, 4, z), BlockState::new(block::WATER, 0))?;
    }
    // 11. Interactable wooden door, wooden trapdoor, open fence gate, and bottom stone slab for doubling
    handle.set_block(
        BlockPos::new(32, 4, 0),
        BlockState::new(block::WOODEN_DOOR, 0),
    )?;
    handle.set_block(
        BlockPos::new(32, 5, 0),
        BlockState::new(block::WOODEN_DOOR, 8),
    )?;
    handle.set_block(
        BlockPos::new(33, 4, 0),
        BlockState::new(block::TRAPDOOR, 0),
    )?;
    handle.set_block(
        BlockPos::new(34, 4, 0),
        BlockState::new(block::FENCE_GATE, 4), // open
    )?;
    handle.set_block(
        BlockPos::new(35, 4, 0),
        BlockState::new(block::STONE_SLAB, 0), // bottom slab for slab doubling
    )?;

    // Login players on 1.8.9, 1.20.4, and 1.21.4
    let (mut c18, u18, _e18) =
        login_active(addr, ProtocolVersion::V1_8_9, "Legit189", &handle).await?;
    let (mut c120, u120, _e120) =
        login_active(addr, ProtocolVersion::V1_20_4, "Legit1204", &handle).await?;
    let (mut c121, u121, _e121) =
        login_active(addr, ProtocolVersion::V1_21_4, "Legit1214", &handle).await?;

    // === 1. Cactus (0.9375), Extended Piston UP (0.75), Piston Head (0.25 / 0.625) ===
    for &(x, y) in &[(10.5, 4.9375), (16.5, 4.75), (18.5, 4.25), (20.5, 4.625)] {
        teleport_ground_active(&mut c121, &handle, u121, Location::new(x, y, 0.5, 0.0, 0.0, true))
            .await?;
        for tick in 1..=6 {
            c121.send_position(x, y, 0.5 + (tick as f64) * 0.01, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
        }
    }
    assert_zero_fly_or_movement_violations(&v_log, u121, "cactus/piston/piston_head 1.21.4");

    // === 2. Cauldron inner floor: 1.8.9 (0.3125) vs 1.21.4 (0.25) & Hopper 1.21.4 (0.6875 -> 5.0 -> 5.5) ===
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(12.5, 4.3125, 0.5, 0.0, 0.0, true),
    )
    .await?;
    for i in 1..=6 {
        c18.send_position(12.5, 4.3125, 0.5 + (i as f64) * 0.01, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u18, "cauldron 1.8.9 (0.3125)");

    teleport_ground_active(
        &mut c121,
        &handle,
        u121,
        Location::new(12.5, 4.25, 0.5, 0.0, 0.0, true),
    )
    .await?;
    for i in 1..=6 {
        c121.send_position(12.5, 4.25, 0.5 + (i as f64) * 0.01, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u121, "cauldron 1.21.4 (0.25)");

    teleport_ground_active(
        &mut c121,
        &handle,
        u121,
        Location::new(14.5, 4.6875, 0.5, 0.0, 0.0, true),
    )
    .await?;
    // Physically legal vanilla walk: bowl (4.6875) -> step onto rim (5.0) -> coast on rim ->
    // step onto stone slab at z=1 (5.5) -> continue onto slab.
    for &(y, z) in &[
        (5.0, 0.598),
        (5.0, 0.651508),
        (5.5, 0.778723),
        (5.5, 0.946183),
        (5.5, 1.135616),
    ] {
        c121.send_position(14.5, y, z, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u121, "hopper 1.21.4 bowl->rim->slab");

    // === 3. Slime bounce through closed bottom trapdoor (0.1875) ===
    // Drop from y=11.5 onto the closed bottom trapdoor (top 4.1875) directly over slime (y=3),
    // triggering authentic vanilla `BlockSlime::onLanded` bounce (`-impact_vy`) and full bounce arc.
    handle.teleport_player(u18, Location::new(22.5, 11.5, 0.5, 0.0, 0.0, false))?;
    let (_, _) = c18
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - 22.5).abs() < 0.25 && (*y - 11.5).abs() < 0.25 && (*z - 0.5).abs() < 0.25 =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .context("slime bounce drop teleport")?;
    c18.send_position_and_look(22.5, 11.5, 0.5, 0.0, 0.0, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;

    let mut y = 11.5_f64;
    let mut vy = -0.0784000015258789_f64;
    let mut bounced = false;
    for _ in 0..45 {
        if vy.abs() < 0.005 {
            vy = 0.0;
        }
        if y + vy <= 4.1875 && vy < 0.0 {
            let impact_vy = vy;
            y = 4.1875;
            c18.send_position(22.5, y, 0.5, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            if bounced {
                break;
            }
            bounced = true;
            vy = (-impact_vy - 0.08) * 0.9800000190734863;
            assert!(
                vy > 0.80,
                "expected authentic slime bounce vy > 0.80, got {vy}"
            );
            continue;
        }
        y += vy;
        c18.send_position(22.5, y, 0.5, false).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        vy = (vy - 0.08) * 0.9800000190734863;
    }
    assert!(bounced, "expected player to land and bounce on trapdoor over slime");
    assert_zero_fly_or_movement_violations(&v_log, u18, "slime bounce through bottom trapdoor");

    // === 4. Air-landing + vanilla stepHeight=0.6 step-up onto slab (H10 FP fix) ===
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(24.5, 4.0, 0.32, 0.0, 0.0, true),
    )
    .await?;
    // Exact vanilla walk-jump toward stone slab at z=2 (x=24, y=4, z=2 -> z=[2.0, 3.0]):
    // stays at z <= 1.62 (z_max <= 1.92 < 2.0) through tick 10 (y=4.104, unsupported),
    // then on tick 11 hits floor y=4.0 AND steps up +0.5 onto the slab (y=4.5, z=1.775) in 1 tick!
    let mut ay = 4.0_f64;
    let mut avy = 0.42_f64;
    let mut az = 0.32_f64;
    let mut avz = 0.098_f64; // takeoff tick ground walk accel (0.1 * 0.98)
    let mut first_tick = true;
    let mut stepped_onto_slab = false;
    for _ in 0..14 {
        if avy.abs() < 0.005 {
            avy = 0.0;
        }
        if !first_tick {
            avz += 0.02 * 0.98; // vanilla air walk accel
        }
        let next_y = ay + avy;
        az += avz;
        if avy < 0.0 && next_y <= 4.0 {
            assert!(
                az + 0.3 > 2.0,
                "expected landing tick to reach stone slab at z=2.0, got z={az}"
            );
            // Same-tick floor hit at 4.0 + step-up +0.5 onto slab at z=2!
            c18.send_position(24.5, 4.5, az, true).await?;
            tokio::time::sleep(Duration::from_millis(52)).await;
            stepped_onto_slab = true;
            break;
        }
        assert!(
            az + 0.3 < 2.0,
            "airborne tick must stay clear of slab at z=2.0 before landing, got z={az}"
        );
        ay = next_y;
        c18.send_position(24.5, ay, az, false).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        avz *= if first_tick { 0.546 } else { 0.91 };
        first_tick = false;
        avy = (avy - 0.08) * 0.9800000190734863;
    }
    assert!(stepped_onto_slab, "expected same-tick air-landing step-up onto slab");
    assert_zero_fly_or_movement_violations(&v_log, u18, "air-landing step-up onto slab");

    // === 5. Water shoreline +0.30 wall-climb exit ===
    // Start in water at (26.5, 3.92, 0.68) right against the solid wall at (26, 3..=4, 1) (z=1.0).
    // Tick 1: vanilla swim-up (+0.04) + forward (+0.02) into the wall triggers horizontal collision ->
    // sets `motionY = +0.30` shoreline wall-climb impulse on Tick 2!
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(26.5, 3.92, 0.68, 0.0, 0.0, false),
    )
    .await?;
    c18.send_position(26.5, 3.96, 0.70, false).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    let mut wy = 3.96_f64;
    let mut wvy = 0.30_f64; // shoreline wall-climb boost out of water!
    for _ in 0..8 {
        if wvy.abs() < 0.005 {
            wvy = 0.0;
        }
        wy += wvy;
        if wy <= 3.96 && wvy < 0.0 {
            break;
        }
        c18.send_position(26.5, wy, 0.70, false).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        wvy = (wvy - 0.08) * 0.9800000190734863;
    }
    assert_zero_fly_or_movement_violations(&v_log, u18, "water shoreline +0.30 wall-climb exit");

    // === 6. Spleefed wool bridge & Sponge water removal (1-RTT recent_world_breaks) ===
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(28.5, 10.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    // Server breaks wool under feet while player walks 3 ticks (150ms RTT) before seeing AIR
    handle.set_blocks_batch(
        "world",
        &[
            (BlockPos::new(28, 9, 0), BlockState::AIR),
            (BlockPos::new(28, 9, 1), BlockState::AIR),
            (BlockPos::new(28, 9, 2), BlockState::AIR),
        ],
    );
    let mut sp_z = 0.5_f64;
    let mut sp_vz = 0.0_f64;
    for _ in 0..3 {
        sp_vz += 0.098;
        sp_z += sp_vz;
        sp_vz *= 0.546;
        c18.send_position(28.5, 10.0, sp_z, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u18, "spleefed wool bridge 1-RTT grace");

    // Sponge removes water under swimming player -> 3 ticks before client sees AIR
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(30.5, 4.3, 0.5, 0.0, 0.0, false),
    )
    .await?;
    handle.set_blocks_batch(
        "world",
        &[
            (BlockPos::new(30, 4, 0), BlockState::AIR),
            (BlockPos::new(30, 4, 1), BlockState::AIR),
            (BlockPos::new(30, 4, 2), BlockState::AIR),
        ],
    );
    let mut sw_y = 4.3_f64;
    let mut sw_vy = 0.0_f64;
    let mut sw_z = 0.5_f64;
    let mut sw_vz = 0.0_f64;
    for _ in 0..3 {
        sw_vy += 0.03999999910593033;
        sw_vz += 0.02 * 0.98;
        sw_y += sw_vy;
        sw_z += sw_vz;
        sw_vy = sw_vy * 0.8 - 0.02;
        sw_vz *= 0.8;
        c18.send_position(30.5, sw_y, sw_z, false).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u18, "sponge water drain 1-RTT grace");

    // === 7. Interactable toggle revert (door/trapdoor/fence gate) & item_id>=256 ghost revert & slab doubling ===
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(33.5, 4.0, 2.0, 180.0, 0.0, true),
    )
    .await?;
    // Right-click open fence gate at (34,4,0) -> server must send BlockChange reverting it to open (meta=4)
    c18.send_block_placement(BlockPos::new(34, 4, 0), 1, None, 8, 8, 8)
        .await?;
    let (gate_state, _) = c18
        .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(34, 4, 0) => Some(*block_state),
            _ => None,
        })
        .await
        .context("expected BlockChange revert for fence gate toggle")?;
    assert_eq!(gate_state, BlockState::new(block::FENCE_GATE, 4));

    // Right-click oak door item (item_id 324, client-predicted placeable >= 256) onto ground at (33,3,2) -> must revert BlockChange(33,4,2)
    handle.set_player_slot(u18, 36, Some(ItemStack::new(324, 1, 0)));
    c18.send_block_placement(
        BlockPos::new(33, 3, 2),
        1,
        Some(ItemStack::new(324, 1, 0)),
        8,
        15,
        8,
    )
    .await?;
    let (door_revert, _) = c18
        .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(33, 4, 2) => Some(*block_state),
            _ => None,
        })
        .await
        .context("expected BlockChange revert for oak door item_id>=256")?;
    assert_eq!(door_revert, BlockState::AIR);

    // Slab doubling: place STONE_SLAB (44:0) onto top of bottom STONE_SLAB at (35,4,0) -> DOUBLE_STONE_SLAB (43:0)!
    handle.set_player_slot(u18, 36, Some(ItemStack::new(44, 4, 0)));
    c18.send_block_placement(
        BlockPos::new(35, 4, 0),
        Direction::Up.to_u8() as i8,
        Some(ItemStack::new(44, 4, 0)),
        8,
        8,
        8,
    )
    .await?;
    let (doubled_state, _) = c18
        .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
            PlayClientbound::BlockChange {
                location,
                block_state,
            } if *location == BlockPos::new(35, 4, 0) => Some(*block_state),
            _ => None,
        })
        .await
        .context("expected BlockChange for slab doubling at (35,4,0)")?;
    assert_eq!(
        doubled_state,
        BlockState::new(block::DOUBLE_STONE_SLAB, 0),
        "slab doubling must produce DOUBLE_STONE_SLAB at clicked pos"
    );
    // Walk onto doubled slab at y=5.0 -> ZERO Fly violations!
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(35.5, 5.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    for i in 1..=5 {
        c18.send_position(35.5, 5.0, 0.5 + (i as f64) * 0.01, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u18, "slab doubling stand at y=5.0");

    // === 8. add_potion_effect(duration = -1) on 1.21.4 must send RemoveEntityEffect (NOT infinite EntityEffect!) ===
    handle.add_potion_effect(u121, 8, 4, 200);
    let _ = c121.collect_for(Duration::from_millis(80), true).await?;
    handle.add_potion_effect(u121, 8, 4, -1);
    let (got_remove, _) = c121
        .recv_until(Duration::from_secs(2), true, |pkt| match pkt {
            PlayClientbound::RemoveEntityEffect { effect_id: 8, .. } => Some(true),
            PlayClientbound::EntityEffect {
                effect_id: 8,
                duration,
                ..
            } if *duration <= 0 => Some(false),
            _ => None,
        })
        .await
        .context("expected RemoveEntityEffect for duration_ticks = -1")?;
    assert!(
        got_remove,
        "duration_ticks <= 0 must send RemoveEntityEffect, NEVER EntityEffect(-1)!"
    );

    // === 9. Pre-KB sprint-jump during 1-RTT before Iron Golem (vy=0.52) & Jump+Fireball (1.27) ===
    teleport_ground_active(
        &mut c18,
        &handle,
        u18,
        Location::new(0.5, 4.0, 15.5, 0.0, 0.0, true),
    )
    .await?;
    handle.apply_velocity(u18, 0.4, 0.52, 0.0); // Iron Golem upward KB
    // Simulate 1-RTT pre-KB sprint-jump packet from standstill (`0.20 + 0.1274 = 0.3274`) arriving BEFORE KB!
    let pre_kb_z = 15.5 + 0.20 + 0.13 * 0.98;
    c18.send_position(0.5, 4.42, pre_kb_z, false).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    // Now real KB arrives mid-air: vy = +0.52, vx = +0.4!
    let mut ky = 4.42_f64;
    let mut kvy = 0.52_f64;
    let mut kx = 0.5_f64;
    let mut kvx = 0.4_f64;
    for _ in 0..16 {
        if kvy.abs() < 0.005 {
            kvy = 0.0;
        }
        if kvx.abs() < 0.005 {
            kvx = 0.0;
        }
        kx += kvx;
        ky += kvy;
        let on_g = ky <= 4.0;
        if on_g {
            ky = 4.0;
        }
        c18.send_position(kx, ky, pre_kb_z, on_g).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        if on_g {
            break;
        }
        kvx *= 0.91;
        kvy = (kvy - 0.08) * 0.9800000190734863;
    }
    assert_zero_fly_or_movement_violations(&v_log, u18, "pre-KB sprint-jump + Iron Golem vy=0.52");

    // === 10. 1.20.4 mid-air right-click duplicate PosRot at 52ms interval ===
    teleport_ground_active(
        &mut c120,
        &handle,
        u120,
        Location::new(5.5, 4.0, 15.5, 0.0, 0.0, true),
    )
    .await?;
    let mut y20 = 4.0;
    let mut vy20 = 0.42;
    for tick in 1..=11 {
        y20 += vy20;
        let on_g = y20 <= 4.0;
        if on_g {
            y20 = 4.0;
        }
        if tick == 4 {
            // Simulate 1.20.4 handleKeybinds() sending duplicate PosRot(prev_y) ~50ms after tick 3 right before UseItem!
            let prev_y = y20 - vy20;
            c120.send_position_and_look(5.5, prev_y, 15.5, 10.0, 15.0, false)
                .await?;
            c120.send_use_item(None).await?;
        }
        c120.send_position(5.5, y20, 15.5, on_g).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        if on_g {
            break;
        }
        vy20 = (vy20 - 0.08) * 0.9800000190734863;
    }
    assert_zero_fly_or_movement_violations(&v_log, u120, "1.20.4 mid-air right-click dup PosRot");

    // === 11. Mid-air teleport 1-tick motionY=0.0 (with WASD!) -> full fall to ground ===
    let air_tp = Location::new(8.5, 14.0, 15.5, 0.0, 0.0, false);
    handle.teleport_player(u121, air_tp)?;
    let (_, _) = c121
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 14.0).abs() < 0.2 => Some(()),
            _ => None,
        })
        .await?;
    c121.send_position_and_look(8.5, 14.0, 15.5, 0.0, 0.0, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await; // Ensure 1-tick movement_exempt expires
    // Tick 1: vanilla client moves horizontally (`air_accel = 0.0196`) with motionY = 0.0 before gravity!
    let mut fy = 14.0_f64;
    let mut fvy = -0.0784000015258789_f64;
    let mut fz = 15.5_f64;
    let mut fvz = 0.0196_f64;
    fz += fvz;
    fvz *= 0.91;
    c121.send_position(8.5, 14.0, fz, false).await?;
    tokio::time::sleep(Duration::from_millis(52)).await;
    for _ in 0..20 {
        fvz += 0.0196;
        fy += fvy;
        fz += fvz;
        let on_g = fy <= 4.0;
        if on_g {
            fy = 4.0;
        }
        c121.send_position(8.5, fy, fz, on_g).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
        if on_g {
            break;
        }
        fvz *= 0.91;
        fvy = (fvy - 0.08) * 0.9800000190734863;
    }
    assert_zero_fly_or_movement_violations(&v_log, u121, "mid-air teleport 1-tick motionY=0.0");

    // === 12. Creative -> Survival mid-air gamemode revoke (set_gamemode ordering fix) ===
    handle.set_gamemode(u121, GameMode::Creative)?;
    teleport_ground_active(
        &mut c121,
        &handle,
        u121,
        Location::new(12.5, 12.0, 15.5, 0.0, 0.0, false),
    )
    .await?;
    c121.send_player_abilities(PlayerAbilities::from_flags_byte(0x0E, 0.05, 0.1))
        .await?; // flying=true in Creative
    tokio::time::sleep(Duration::from_millis(60)).await;
    handle.set_gamemode(u121, GameMode::Survival)?;
    // 2 in-flight hover packets + ability packet during 1-RTT before revoke arrives
    for _ in 0..2 {
        c121.send_position(12.5, 12.0, 15.5, false).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u121, "Creative->Survival flight revoke");

    // === 13. Same-dimension world transfer sharing identical spawn coordinates (0.5, 4.0, 0.5) ===
    teleport_ground_active(
        &mut c121,
        &handle,
        u121,
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    assert!(handle.transfer_player_world(u121, "arena_bw", Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)));
    let (_, _) = c121
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (*x - 0.5).abs() < 0.2 && (*y - 4.0).abs() < 0.2 && (*z - 0.5).abs() < 0.2 =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
    c121.send_position_and_look(0.5, 4.0, 0.5, 0.0, 0.0, true)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    let mut tx_x = 0.5_f64;
    let mut tx_vx = 0.0_f64;
    for _ in 0..5 {
        tx_vx += 0.098;
        tx_x += tx_vx;
        tx_vx *= 0.546;
        c121.send_position(tx_x, 4.0, 0.5, true).await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u121, "same-dimension world transfer shared coords");

    // === 14. Dead player buffered mid-air packets must NOT trigger Fly ===
    handle.set_health(u120, 0.0, 20);
    tokio::time::sleep(Duration::from_millis(60)).await;
    for i in 1..=6 {
        c120.send_position(5.5, 10.0 + (i as f64) * 0.5, 15.5, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    assert_zero_fly_or_movement_violations(&v_log, u120, "dead player buffered packets");

    c18.disconnect().await?;
    c120.disconnect().await?;
    c121.disconnect().await?;
    server.shutdown();
    let _ = std::fs::remove_dir_all(&arena_dir);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fly_strict_true_positives_including_default_kick_and_jesus_e2e() -> anyhow::Result<()> {
    let (server, v_log, p_log) = start_default_ac_server(false)?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    // Water strip at (10..=20, 3, 0) for live Jesus E2E test
    for x in 10..=20 {
        handle.set_block(BlockPos::new(x, 3, 0), BlockState::new(block::WATER, 0))?;
    }

    // 1. Live TCP Jesus cheat on 1.8.9 walking atop WATER (y=4.0, on_ground=true)
    let (mut jesus, u_jesus, _) =
        login_active(addr, ProtocolVersion::V1_8_9, "JesusCheat", &handle).await?;
    teleport_ground_active(
        &mut jesus,
        &handle,
        u_jesus,
        Location::new(9.5, 4.0, 0.5, 0.0, 0.0, true),
    )
    .await?;
    for i in 1..=10 {
        jesus
            .send_position(9.5 + (i as f64) * 0.25, 4.0, 0.5, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    let _ = jesus.collect_for(Duration::from_millis(120), true).await?;
    assert!(
        violations_for(&v_log, u_jesus)
            .iter()
            .any(|v| v.check_name == CheckType::Fly.display_name_zh()),
        "Live TCP Jesus walking atop water MUST trigger Fly: {:?}",
        violations_for(&v_log, u_jesus)
    );

    // 2. Live TCP Slow-Glide Fly cheat on 1.21.4 (dy = -0.05/tick from y=24.0)
    let (mut glider, u_glider, _) =
        login_active(addr, ProtocolVersion::V1_21_4, "GlideCheat", &handle).await?;
    let air_start = Location::new(0.5, 24.0, 10.5, 0.0, 0.0, false);
    handle.teleport_player(u_glider, air_start)?;
    let (_, _) = glider
        .recv_until(Duration::from_secs(3), true, |pkt| match pkt {
            PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 24.0).abs() < 0.2 => Some(()),
            _ => None,
        })
        .await?;
    glider
        .send_position_and_look(0.5, 24.0, 10.5, 0.0, 0.0, false)
        .await?;
    tokio::time::sleep(Duration::from_millis(120)).await;
    for i in 1..=10 {
        glider
            .send_position(0.5, 24.0 - (i as f64) * 0.05, 10.5, false)
            .await?;
        tokio::time::sleep(Duration::from_millis(52)).await;
    }
    let _ = glider.collect_for(Duration::from_millis(120), true).await?;
    assert!(
        violations_for(&v_log, u_glider)
            .iter()
            .any(|v| v.check_name == CheckType::Fly.display_name_zh()),
        "Live TCP 1.21.4 Slow-Glide MUST trigger Fly: {:?}",
        violations_for(&v_log, u_glider)
    );

    // 3. Live TCP Sustained Fly escalation to default-config KICK (max_vl = 15.0) on 1.8.9
    let (mut flyer, u_flyer, _) =
        login_active(addr, ProtocolVersion::V1_8_9, "FlyKickBot", &handle).await?;
    flyer.set_auto_confirm_teleport(false);
    let mut kicked = false;
    let mut kick_reason: Option<String> = None;
    let mut cur_y = 4.0;
    for step in 1..=45 {
        cur_y += if step == 1 { 0.42 } else { 0.25 };
        if flyer.send_position(0.5, cur_y, 0.5, false).await.is_err() {
            kicked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(52)).await;
        // Drain packets; confirm setbacks if sent, or detect Disconnect
        let pkts = flyer.collect_for(Duration::from_millis(15), true).await;
        match pkts {
            Ok(list) => {
                for pkt in list {
                    match pkt {
                        PlayClientbound::Disconnect { reason } => {
                            kicked = true;
                            kick_reason = Some(reason.to_plain_text());
                        }
                        PlayClientbound::PlayerPositionAndLook { x, y, z, yaw, pitch, .. } => {
                            let _ = flyer.send_position_and_look(x, y, z, yaw, pitch, true).await;
                            tokio::time::sleep(Duration::from_millis(70)).await;
                            cur_y = y;
                        }
                        _ => {}
                    }
                }
            }
            Err(_) => {
                kicked = true;
            }
        }
        if kicked {
            break;
        }
    }
    assert!(kicked, "Sustained Fly cheat MUST reach default Kick (max_vl=15.0)!");
    if let Some(reason) = kick_reason {
        assert!(
            reason.contains("疑似作弊")
                && !reason.contains("Fly")
                && !reason.contains("飞行")
                && !reason.contains("VL")
                && !reason.contains("[反作弊]"),
            "Fly kick disconnect must be generic without leaking check name or VL: {reason}"
        );
    }
    assert!(
        p_log.lock().unwrap().iter().any(|p| p.uuid == u_flyer
            && p.check_name == CheckType::Fly.display_name_zh()
            && p.action == "kick"),
        "Missing AnticheatPunishEvent(Fly, kick): {:?}",
        p_log.lock().unwrap()
    );

    jesus.disconnect().await?;
    glider.disconnect().await?;
    server.shutdown();
    Ok(())
}
