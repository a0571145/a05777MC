use super::*;
use crate::blocks::ClosureBlockLookup;
use a05777mc_world::block;
use std::collections::HashMap as StdMap;
use std::sync::Arc;

fn flat_ground() -> impl BlockLookup {
    ClosureBlockLookup(|_w: &str, pos: BlockPos| {
        if pos.y <= 63 {
            BlockState::new(block::STONE, 0)
        } else {
            BlockState::AIR
        }
    })
}

fn map_world(blocks: StdMap<BlockPos, BlockState>) -> impl BlockLookup {
    ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
        if pos.y <= 63 {
            return *blocks.get(&pos).unwrap_or(&BlockState::new(block::STONE, 0));
        }
        *blocks.get(&pos).unwrap_or(&BlockState::AIR)
    })
}

fn setup_player(engine: &AnticheatEngine, loc: Location) -> Uuid {
    let id = Uuid::new_v4();
    engine.on_player_join(id, "Tester", "world", loc, GameMode::Survival);
    // Clear initial 5 join grace ticks
    for tick in 1..=6 {
        engine.tick_decay(tick);
    }
    id
}

#[test]
fn fly_true_positive_and_legit_zero_false_positive() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Legitimate vanilla sprint-jump parabola (exact 0.546 ground takeoff drag -> 0.91 air drag)
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut y = 64.0;
    let mut z = 0.5;
    let mut vy = 0.42;
    let mut vz = 0.28;
    for i in 1..=10u64 {
        y += vy;
        z += vz;
        let on_ground = y <= 64.0;
        if on_ground {
            y = 64.0;
        }
        let v = engine.check_movement(
            legit,
            "world",
            Location::new(0.5, y, z, 0.0, 0.0, on_ground),
            &world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "legit jump triggered: {:?}", v);
        vy = (vy - 0.08) * 0.98;
        vz = vz * (if i == 1 { 0.546 } else { 0.91 }) + 0.026 * 0.98;
    }

    // Cheated mid-air hover / upward fly
    let cheater = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    let mut flagged = false;
    for i in 1..=8u64 {
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, 70.0 + (i as f64) * 0.3, 0.5, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Fly) {
            flagged = true;
        }
    }
    assert!(flagged, "Fly check must flag mid-air ascension");

    // Ladder climbing and water swimming must NOT trigger Fly
    let mut special = StdMap::new();
    for y_pos in 64..=70 {
        special.insert(BlockPos::new(0, y_pos, 0), BlockState::new(block::LADDER, 2));
        special.insert(BlockPos::new(5, y_pos, 5), BlockState::new(block::WATER, 0));
    }
    let special_world = map_world(special);
    let climber = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false));
    for i in 1..=8u64 {
        let v = engine.check_movement(
            climber,
            "world",
            Location::new(0.5, 64.0 + (i as f64) * 0.12, 0.5, 0.0, 0.0, false),
            &special_world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "ladder climbing false-flagged: {:?}", v);
    }

    // Fireball / exempt grace ticks exempt Fly
    let fb_player = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    engine.exempt_player_ticks(fb_player, 10);
    let v = engine.check_movement(
        fb_player,
        "world",
        Location::new(0.5, 72.0, 0.5, 0.0, 0.0, false),
        &world,
        50,
        1,
    );
    assert!(v.is_empty());
}

#[test]
fn speed_true_positive_and_legit_zero_false_positive() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Legitimate sprinting (0.285 blocks/tick)
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    for i in 1..=10u64 {
        let v = engine.check_movement(
            legit,
            "world",
            Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.285, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "legit sprint triggered: {:?}", v);
    }

    // Speed hack (0.85 blocks/tick on flat stone)
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut flagged = false;
    for i in 1..=5u64 {
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.85, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Speed) {
            flagged = true;
        }
    }
    assert!(flagged, "Speed check must flag 0.85 blocks/tick ground speed");
}

#[test]
fn nofall_true_positive_and_legit_zero_false_positive() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Legitimate standing on ground
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let v = engine.check_movement(
        legit,
        "world",
        Location::new(0.7, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    assert!(v.is_empty());

    // NoFall spoofing on_ground=true while falling mid-air at y=80
    let cheater = setup_player(&engine, Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false));
    let mut flagged = false;
    for i in 1..=6u64 {
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, 80.0 - (i as f64) * 0.6, 0.5, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::NoFall) {
            flagged = true;
        }
    }
    assert!(flagged, "NoFall check must flag spoofed on_ground=true mid-air");
}

#[test]
fn phase_true_positive_and_legit_zero_false_positive() {
    let mut blocks = StdMap::new();
    for y in 64..=66 {
        blocks.insert(BlockPos::new(2, y, 0), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Legitimate movement beside wall
    let legit = setup_player(&engine, Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
    let v = engine.check_movement(
        legit,
        "world",
        Location::new(1.65, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    assert!(v.is_empty(), "walking flush next to wall false-flagged: {:?}", v);

    // Phase clipping straight into/through solid wall at x=2
    let cheater = setup_player(&engine, Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
    let v = engine.check_movement(
        cheater,
        "world",
        Location::new(2.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    assert!(
        v.iter().any(|x| x.check == CheckType::Phase && x.setback_to.is_some()),
        "Phase must flag clipping into solid wall: {:?}",
        v
    );
}

#[test]
fn timer_true_positive_and_lag_burst_tolerance() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Lag spike (350ms gap) followed by 6 burst packets at 5ms must NOT flag Timer
    let laggy = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut t = 1000u64;
    assert!(engine
        .check_movement(laggy, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, 1)
        .is_empty());
    t += 350;
    assert!(engine
        .check_movement(laggy, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, 2)
        .is_empty());
    for i in 1..=6u64 {
        t += 5;
        let v = engine.check_movement(
            laggy,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            t,
            i + 2,
        );
        assert!(v.is_empty(), "lag catch-up burst false-flagged Timer: {:?}", v);
    }

    // Sustained 1.4x Timer (35ms per move packet -> ~28.5 pkt/s) MUST flag Timer
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut flagged = false;
    let mut ct = 1000u64;
    for i in 1..=30u64 {
        ct += 35;
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            ct,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Timer) {
            flagged = true;
        }
    }
    assert!(flagged, "Timer check must flag sustained 1.4x packet speedup");
}

#[test]
fn step_true_positive_and_slab_zero_false_positive() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE_SLAB, 0));
    blocks.insert(BlockPos::new(5, 64, 1), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);

    // Legitimate 0.5-block slab step up onto real STONE_SLAB at (0, 64, 1)
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.65, 0.0, 0.0, true));
    assert!(engine
        .check_movement(legit, "world", Location::new(0.5, 64.5, 0.85, 0.0, 0.0, true), &world, 50, 1)
        .is_empty());

    // Step hack: 1.0 block in 1 tick onto real STONE block at (5, 64, 1)
    let cheater = setup_player(&engine, Location::new(5.5, 64.0, 0.65, 0.0, 0.0, true));
    let v = engine.check_movement(
        cheater,
        "world",
        Location::new(5.5, 65.0, 0.85, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    assert!(v.iter().any(|x| x.check == CheckType::Step));
}

#[test]
fn velocity_true_positive_and_legit_kb_taken() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Legitimate player takes knockback (full 0.40 horizontal + 0.36 vertical impulse on tick 1)
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(legit, 0.4, 0.36, 0.0);
    for i in 1..=8u64 {
        let x = 0.90;
        let y = if i == 1 { 64.36 } else { 64.0 };
        let v = engine.check_movement(
            legit,
            "world",
            Location::new(x, y, 0.5, 0.0, 0.0, i > 1),
            &world,
            i * 50,
            i,
        );
        assert!(
            v.iter().all(|x| x.check != CheckType::Velocity),
            "legit KB tick {i} flagged Velocity: {v:?}"
        );
    }

    // AntiKB cheater takes 0 displacement after knockback
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(cheater, 0.4, 0.36, 0.0);
    let mut flagged = false;
    for i in 1..=14u64 {
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Velocity) {
            flagged = true;
        }
    }
    assert!(flagged, "Velocity check must flag 0% knockback compliance");
}

#[test]
fn reach_lag_compensated_and_true_positive() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Attacker at (0, 64, 0) looking South (+Z, yaw=0)
    let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let victim = setup_player(&engine, Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true));

    // Victim moves from z=3.0 (at t=100ms) to z=4.5 (at t=200ms).
    // With lag compensation, attacker hitting at t=220ms when victim was at z=3.0 at t=100ms is LEGIT!
    engine.check_movement(
        victim,
        "world",
        Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true),
        &world,
        100,
        2,
    );
    engine.check_movement(
        victim,
        "world",
        Location::new(0.5, 64.0, 4.5, 0.0, 0.0, true),
        &world,
        200,
        4,
    );
    let v_legit = engine.check_attack(
        attacker,
        Some(victim),
        EntityId(2),
        Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true),
        &world,
        220,
        5,
    );
    assert!(
        v_legit.iter().all(|x| x.check != CheckType::Reach),
        "lag-compensated 3.0 reach hit false-flagged: {:?}",
        v_legit
    );

    // Victim far away (4.5 blocks, never within 3.15 blocks) MUST flag Reach!
    let far_victim = setup_player(&engine, Location::new(0.5, 64.0, 5.2, 0.0, 0.0, true));
    let v_cheat = engine.check_attack(
        attacker,
        Some(far_victim),
        EntityId(3),
        Location::new(0.5, 64.0, 5.2, 0.0, 0.0, true),
        &world,
        300,
        6,
    );
    assert!(v_cheat.iter().any(|x| x.check == CheckType::Reach));
}

#[test]
fn killaura_fov_multi_wall_and_legit_melee() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Legitimate front hit (yaw=0 -> +Z)
    let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_ok = engine.check_attack(
        attacker,
        None,
        EntityId(10),
        Location::new(0.5, 64.0, 2.8, 0.0, 0.0, true),
        &world,
        100,
        2,
    );
    assert!(v_ok.is_empty(), "legit front hit false-flagged: {:?}", v_ok);

    // MultiAura: attacking separated entities in the exact same tick (tick 2; 2-conflict buffer)
    let _ = engine.check_attack(
        attacker,
        None,
        EntityId(11),
        Location::new(1.8, 64.0, 2.7, 0.0, 0.0, true),
        &world,
        110,
        2,
    );
    let v_multi = engine.check_attack(
        attacker,
        None,
        EntityId(14),
        Location::new(-0.8, 64.0, 2.7, 0.0, 0.0, true),
        &world,
        120,
        2,
    );
    assert!(v_multi.iter().any(|x| x.check == CheckType::KillAura));

    // FOV check: hitting entity directly behind (z = -2.0 while facing +Z)
    let v_behind = engine.check_attack(
        attacker,
        None,
        EntityId(12),
        Location::new(0.5, 64.0, -1.8, 0.0, 0.0, true),
        &world,
        200,
        4,
    );
    assert!(v_behind.iter().any(|x| x.check == CheckType::KillAura));

    // Wall occlusion check: full solid stone wall between attacker (z=0.5) and victim (z=3.0; 2-hit buffer)
    let mut wall_blocks = StdMap::new();
    for x in -1..=1 {
        for y in 64..=66 {
            wall_blocks.insert(BlockPos::new(x, y, 1), BlockState::new(block::STONE, 0));
        }
    }
    let wall_world = map_world(wall_blocks);
    let _ = engine.check_attack(
        attacker,
        None,
        EntityId(13),
        Location::new(0.5, 64.0, 2.8, 0.0, 0.0, true),
        &wall_world,
        300,
        6,
    );
    let v_wall = engine.check_attack(
        attacker,
        None,
        EntityId(13),
        Location::new(0.5, 64.0, 2.8, 0.0, 0.0, true),
        &wall_world,
        400,
        8,
    );
    assert!(v_wall.iter().any(|x| x.check == CheckType::KillAura));
}

#[test]
fn autoclicker_cps_consistency_and_human_clicking() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let victim_loc = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);

    // Legitimate human 10 CPS with natural variance (80..120ms)
    let human = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut ts = 1000u64;
    for i in 0..28u64 {
        ts += if i % 3 == 0 { 80 } else if i % 3 == 1 { 120 } else { 95 };
        let v = engine.check_attack(human, None, EntityId(5), victim_loc, &world, ts, i + 1);
        assert!(v.iter().all(|x| x.check != CheckType::AutoClicker));
    }

    // Robotic 0-variance autoclicker (exact 60ms interval = ~16.6 CPS, std_dev = 0)
    let bot = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut bot_flagged = false;
    for i in 1..=30u64 {
        let v = engine.check_attack(bot, None, EntityId(6), victim_loc, &world, i * 60, i);
        if v.iter().any(|x| x.check == CheckType::AutoClicker) {
            bot_flagged = true;
        }
    }
    assert!(bot_flagged, "AutoClicker must flag 0-variance robotic intervals");

    // Blatant 26 CPS autoclicker
    let fast_bot = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut fast_flagged = false;
    for i in 1..=27u64 {
        let v = engine.check_attack(fast_bot, None, EntityId(7), victim_loc, &world, 1000 + i * 38, i);
        if v.iter().any(|x| x.check == CheckType::AutoClicker) {
            fast_flagged = true;
        }
    }
    assert!(fast_flagged, "AutoClicker must flag >20 CPS");
}

#[test]
fn scaffold_true_positive_and_legit_bridge() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Legitimate Ninja bridge: sneaking near edge (z=1.15), looking down/back toward (0,63,1) (North, yaw=180, pitch=70)
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 1.15, 180.0, 70.0, true));
    engine.set_player_sneaking(legit, true);
    let v_legit = engine.check_block_place(
        legit,
        "world",
        BlockPos::new(0, 63, 1),
        Direction::South.to_u8(),
        &world,
        100,
    );
    assert!(v_legit.is_empty(), "legit bridge false-flagged: {:?}", v_legit);

    // Scaffold hack: looking straight ahead horizontally (yaw=0, pitch=0) while placing under feet
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.9, 0.0, 0.0, true));
    let v_cheat = engine.check_block_place(
        cheater,
        "world",
        BlockPos::new(0, 63, 1),
        Direction::South.to_u8(),
        &world,
        100,
    );
    assert!(v_cheat.iter().any(|x| x.check == CheckType::Scaffold));

    // AirPlace: placing block high in thin air with zero adjacent solid blocks
    let v_air = engine.check_block_place(
        cheater,
        "world",
        BlockPos::new(0, 75, 0),
        Direction::Up.to_u8(),
        &world,
        150,
    );
    assert!(v_air.iter().any(|x| x.check == CheckType::Scaffold));
}

#[test]
fn fastbreak_true_positive_and_legit_timing() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::OBSIDIAN, 0));
    blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(2, 64, 1), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(3, 64, 1), BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Legitimate obsidian break (> 2000ms)
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    let obs = BlockPos::new(0, 64, 1);
    assert!(engine
        .check_dig(legit, "world", obs, dig_status::START, 2, &world, 1000, 20)
        .is_empty());
    assert!(engine
        .check_dig(legit, "world", obs, dig_status::FINISH, 2, &world, 3500, 70)
        .is_empty());

    // FastBreak obsidian in 100ms
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    engine.check_dig(cheater, "world", obs, dig_status::START, 2, &world, 1000, 20);
    let v_fast = engine.check_dig(cheater, "world", obs, dig_status::FINISH, 2, &world, 1100, 22);
    assert!(v_fast.iter().any(|x| x.check == CheckType::FastBreak));

    // Nuker: breaking 3 wool blocks in the same tick
    for x in 1..=3 {
        let p = BlockPos::new(x, 64, 1);
        engine.check_dig(cheater, "world", p, dig_status::START, 2, &world, 2000, 40);
        let v = engine.check_dig(cheater, "world", p, dig_status::FINISH, 2, &world, 2100, 42);
        if x == 3 {
            assert!(v.iter().any(|e| e.check == CheckType::FastBreak));
        }
    }
}

#[test]
fn bedfucker_true_positive_and_clear_los_zero_false_positive() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Exposed bed at (0, 64, 0) -> clear LOS from (0.5, 64.0, 2.5)
    let mut open_blocks = StdMap::new();
    open_blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::BED, 0));
    let open_world = map_world(open_blocks);
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
    let v_open = engine.check_dig(
        legit,
        "world",
        BlockPos::new(0, 64, 0),
        dig_status::START,
        3,
        &open_world,
        100,
        2,
    );
    assert!(v_open.is_empty(), "open bed break false-flagged: {:?}", v_open);

    // Completely encased bed at (0, 64, 0) surrounded on all 5 exposed faces + corners
    let mut encased_blocks = StdMap::new();
    encased_blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::BED, 0));
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in 0..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                encased_blocks.insert(
                    BlockPos::new(dx, 64 + dy, dz),
                    BlockState::new(block::END_STONE, 0),
                );
            }
        }
    }
    let encased_world = map_world(encased_blocks);
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 3.0, 180.0, 20.0, true));
    let v_encased = engine.check_dig(
        cheater,
        "world",
        BlockPos::new(0, 64, 0),
        dig_status::START,
        3,
        &encased_world,
        100,
        2,
    );
    assert!(
        v_encased.iter().any(|x| x.check == CheckType::BedFucker),
        "BedFucker must flag digging encased bed through solid defense"
    );
}

#[test]
fn bad_packets_and_management_helpers() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // Pitch > 90
    let v_pitch = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 95.0, true),
        &world,
        50,
        1,
    );
    assert!(v_pitch.iter().any(|x| x.check == CheckType::BadPackets));

    // Invalid hotbar slot
    let v_slot = engine.check_held_slot(p, 9);
    assert!(v_slot.iter().any(|x| x.check == CheckType::BadPackets));

    // Self-attack
    let v_self = engine.check_attack(
        p,
        Some(p),
        EntityId(1),
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        100,
        2,
    );
    assert!(v_self.iter().any(|x| x.check == CheckType::BadPackets));

    // Alerts, VL query, decay, and reset
    assert!(engine.toggle_alerts(p));
    assert_eq!(engine.alert_subscribers(), vec![p]);
    assert!(!engine.get_violations(p).is_empty());
    engine.tick_decay(600);
    engine.reset_violations(p);
    assert!(engine.get_violations(p).is_empty());

    // BlockLookup impl for Arc<a05777mc_world::World> and multi-world HashMap
    let gen = a05777mc_world::create_generator("flat", 0);
    let rw_world = Arc::new(a05777mc_world::World::new(
        "flat",
        gen,
        None,
        a05777mc_types::Difficulty::Normal,
        a05777mc_types::Dimension::Overworld,
    ));
    // BlockLookup does NOT generate unloaded chunks on demand; once loaded, reports blocks & solidity.
    assert!(!rw_world.is_chunk_loaded("flat", BlockPos::new(0, 0, 0)));
    assert_eq!(rw_world.get_block("flat", BlockPos::new(0, 0, 0)), BlockState::AIR);
    rw_world.ensure_chunk_loaded(a05777mc_types::ChunkPos::new(0, 0));
    assert!(rw_world.is_chunk_loaded("flat", BlockPos::new(0, 0, 0)));
    assert!(rw_world.is_solid(rw_world.get_block("flat", BlockPos::new(0, 0, 0))));

    let mut worlds = StdMap::new();
    worlds.insert("flat".to_string(), rw_world);
    assert!(worlds.is_solid(worlds.get_block("flat", BlockPos::new(0, 0, 0))));
    assert_eq!(worlds.get_block("missing", BlockPos::new(0, 0, 0)), BlockState::AIR);
}

#[test]
fn hover_fly_escalation_and_exemptions() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Hover Fly (dy = 0.0 mid-air) escalates Alert -> Setback -> Kick
    let hoverer = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    let mut saw_alert = false;
    let mut saw_setback = false;
    let mut saw_kick = false;
    for i in 1..=25u64 {
        let v = engine.check_movement(
            hoverer,
            "world",
            Location::new(0.5, 70.0, 0.5 + ((i % 2) as f64) * 0.1, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        for item in v {
            if item.check == CheckType::Fly {
                match item.action {
                    ViolationAction::Alert => saw_alert = true,
                    ViolationAction::Setback(_) => saw_setback = true,
                    ViolationAction::Kick(_) => saw_kick = true,
                    _ => {}
                }
            }
        }
    }
    assert!(saw_alert, "initial Fly violation should Alert");
    assert!(saw_setback, "exceeding setback_vl should Setback");
    assert!(saw_kick, "exceeding max_vl should Kick");

    // Creative mode and set_player_exempt bypass movement checks
    let creative = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    engine.on_player_gamemode_change(creative, GameMode::Creative);
    for tick in 1..=6 {
        engine.tick_decay(tick);
    }
    for i in 1..=10u64 {
        assert!(engine
            .check_movement(
                creative,
                "world",
                Location::new(0.5, 70.0 + (i as f64), 0.5, 0.0, 0.0, false),
                &world,
                i * 50,
                i,
            )
            .is_empty());
    }

    // Disabling Fly check prevents Fly violations while keeping BadPackets active
    let disabled_fly = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    engine.set_check_enabled(CheckType::Fly, false);
    for i in 1..=10u64 {
        let v = engine.check_movement(
            disabled_fly,
            "world",
            Location::new(0.5, 70.0 + (i as f64) * 0.3, 0.5, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        assert!(v.iter().all(|x| x.check != CheckType::Fly));
    }

    // Place face=255 (use item in air) is valid; face=6 is BadPackets
    assert!(engine
        .check_block_place(disabled_fly, "world", BlockPos::new(0, 64, 0), 255, &world, 100)
        .is_empty());
    assert!(engine
        .check_block_place(disabled_fly, "world", BlockPos::new(0, 64, 0), 6, &world, 100)
        .iter()
        .any(|v| v.check == CheckType::BadPackets));

    // C2: High-ping player with normal 50ms±jitter intervals passes Timer cleanly,
    // while high-ping (or spoofed KeepAlive) player sending sustained 35ms Timer MUST flag!
    let high_ping_legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(high_ping_legit, 350);
    let mut lt = 1000u64;
    for i in 1..=30u64 {
        lt += if i % 2 == 0 { 42 } else { 58 }; // mean 50ms with ±8ms network jitter
        let v = engine.check_movement(
            high_ping_legit,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            lt,
            i,
        );
        assert!(
            v.iter().all(|x| x.check != CheckType::Timer),
            "legit high-ping jitter false-flagged Timer: {:?}",
            v
        );
    }
    let high_ping_cheat = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(high_ping_cheat, 350);
    let mut high_ping_timer_flagged = false;
    for i in 1..=30u64 {
        let v = engine.check_movement(
            high_ping_cheat,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1000 + i * 35,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Timer) {
            high_ping_timer_flagged = true;
        }
    }
    assert!(
        high_ping_timer_flagged,
        "high-ping/spoofed-KeepAlive player must NEVER disable Timer check"
    );
}

#[test]
fn speed_setback_preserves_last_safe_ground() {
    let mut cfg = AnticheatConfig::default();
    if let Some(speed_cfg) = cfg.checks.get_mut("speed") {
        speed_cfg.setback_vl = 1.0;
    }
    let engine = AnticheatEngine::new(cfg);
    let world = flat_ground();

    let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
    let p = setup_player(&engine, start);

    // Single huge ground speed packet to (6.5, 64.0, 0.5) must set back to (0.5, 64.0, 0.5), NOT 6.5!
    let v = engine.check_movement(
        p,
        "world",
        Location::new(6.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    let speed_v = v
        .iter()
        .find(|x| x.check == CheckType::Speed)
        .expect("Speed violation expected");
    assert_eq!(speed_v.setback_to, Some(start));
    assert_eq!(speed_v.action, ViolationAction::Setback(start));

    // Also test multi-packet escalation (default setback_vl = 4.0) keeps safe ground at start
    let engine_default = AnticheatEngine::new(AnticheatConfig::default());
    let p2 = setup_player(&engine_default, start);
    let mut setbacks = Vec::new();
    for i in 1..=5u64 {
        let v2 = engine_default.check_movement(
            p2,
            "world",
            Location::new(0.5 + (i as f64) * 6.0, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        for item in v2 {
            if let Some(loc) = item.setback_to {
                setbacks.push(loc);
            }
        }
    }
    assert!(!setbacks.is_empty());
    for loc in setbacks {
        assert_eq!(loc, start, "setback must target pre-violation safe ground");
    }
}

#[test]
fn chinese_localization_and_staff_alert_format() {
    assert_eq!(CheckType::Fly.display_name_zh(), "飞行 (Fly)");
    assert_eq!(CheckType::BedFucker.display_name_zh(), "隔墙挖床 (BedFucker)");
    assert_eq!(CheckType::BadPackets.display_name_zh(), "异常发包 (BadPackets)");
    assert_eq!(CheckType::from_config_key("bedfucker"), Some(CheckType::BedFucker));

    for check in CheckType::ALL {
        assert_eq!(CheckType::from_config_key(check.config_key()), Some(check));
        assert_eq!(check.to_string(), check.display_name_zh());
    }

    let v = CheckViolation {
        player_uuid: Uuid::nil(),
        player_name: "Cheater".to_string(),
        check: CheckType::BedFucker,
        vl: 4.0,
        added_vl: 2.0,
        max_vl: 6.0,
        detail: "无视线尝试挖掘床 (0,64,0)".to_string(),
        action: ViolationAction::Cancel,
        cancelled: true,
        setback_to: None,
    };
    assert_eq!(
        v.format_staff_alert(),
        "§c§l[反作弊] §fCheater §7触发 §e隔墙挖床 (BedFucker) §7(VL: 4.0/6.0) §8- 无视线尝试挖掘床 (0,64,0)"
    );
}

#[test]
fn high_velocity_launch_exempt_and_knockback_zero_false_positives() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    let launched = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // High-velocity launch: 3.0x horizontal + 1.5+ vertical + 60-tick exemption
    let mut vx = 2.4_f64;
    let mut vy = 1.65_f64;
    let mut vz = 1.2_f64;
    engine.exempt_player_ticks(launched, 60);
    engine.register_knockback(launched, vx, vy, vz);

    let mut x = 0.5_f64;
    let mut y = 64.0_f64;
    let mut z = 0.5_f64;
    for tick in 1..=80u64 {
        engine.tick_decay(tick);
        x += vx;
        y += vy;
        z += vz;
        let on_ground = y <= 64.0;
        if on_ground {
            y = 64.0;
            vx = 0.0;
            vy = 0.0;
            vz = 0.0;
        } else {
            vx *= 0.91;
            vz *= 0.91;
            vy = (vy - 0.08) * 0.98;
        }

        let v = engine.check_movement(
            launched,
            "world",
            Location::new(x, y, z, 0.0, 0.0, on_ground),
            &world,
            tick * 50,
            tick,
        );
        assert!(
            v.is_empty(),
            "High-velocity launch tick {tick} produced false positive: {:?}",
            v
        );
    }
    assert!(engine.get_violations(launched).is_empty());
}

#[test]
fn offhand_swap_and_potion_effect_lifecycle() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // AC-01: 1.9+ SwapItemWithOffhand (status=6) must NOT trigger BadPackets
    for _ in 0..5 {
        let v = engine.check_dig(
            p,
            "world",
            BlockPos::new(0, 0, 0),
            dig_status::SWAP_ITEM_WITH_OFFHAND,
            0,
            &world,
            100,
            2,
        );
        assert!(v.is_empty(), "offhand swap triggered BadPackets: {:?}", v);
    }

    // AC-03: Applying Speed I then Jump II must preserve Speed I, and expire after duration_ticks
    engine.apply_potion_effect(p, 1, 0, 20);
    engine.apply_potion_effect(p, 8, 1, 10);
    // Sprint-jump with Speed I (horiz ~0.55) while Jump II is active must not trigger Speed
    let v_speed = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.42, 1.05, 0.0, 0.0, false),
        &world,
        50,
        1,
    );
    assert!(v_speed.is_empty(), "Speed I overwritten by Jump II: {:?}", v_speed);

    // Expire both potions via tick_decay
    for tick in 10..=35 {
        engine.tick_decay(tick);
    }
    engine.flush_player_decay(p);
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.speed_amplifier, 0);
        assert_eq!(d.jump_amplifier, 0);
    }
}

#[test]
fn lag_compensation_world_isolation_teleport_reset_and_killaura_sync() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let victim = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true));
    engine.on_player_ping(attacker, 200);

    // Victim was in front of attacker at t=100ms, then moved behind attacker at t=250ms
    engine.check_movement(
        victim,
        "world",
        Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
        &world,
        100,
        2,
    );
    engine.check_movement(
        victim,
        "world",
        Location::new(0.5, 64.0, -1.5, 0.0, 0.0, true),
        &world,
        250,
        5,
    );

    // AC-04: Attack at t=270ms while looking South (+Z) hits victim's lag-compensated AABB cleanly
    let v_lag = engine.check_attack(
        attacker,
        Some(victim),
        EntityId(2),
        Location::new(0.5, 64.0, -1.5, 0.0, 0.0, true),
        &world,
        270,
        6,
    );
    assert!(
        v_lag.iter().all(|x| x.check != CheckType::KillAura && x.check != CheckType::Reach),
        "lag-compensated KillAura/Reach false-flagged: {:?}",
        v_lag
    );

    // AC-05: Teleporting victim to another world/far away clears position_history immediately
    engine.on_player_teleport(victim, "arena_1", Location::new(500.0, 64.0, 500.0, 0.0, 0.0, true));
    let v_after_tp = engine.check_attack(
        attacker,
        Some(victim),
        EntityId(2),
        Location::new(500.0, 64.0, 500.0, 0.0, 0.0, true),
        &world,
        290,
        7,
    );
    assert!(
        v_after_tp.iter().any(|x| x.check == CheckType::Reach),
        "old position_history must not allow post-teleport/cross-world Reach"
    );
}

#[test]
fn phase_partial_blocks_and_glass_bedfucker_occlusion() {
    let mut blocks = StdMap::new();
    // Ascending +Z spruce stairs (meta = 2)
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::SPRUCE_STAIRS, 2));
    blocks.insert(BlockPos::new(0, 63, 2), BlockState::new(block::SOUL_SAND, 0));
    blocks.insert(BlockPos::new(0, 63, 3), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(0, 64, 3), BlockState::new(block::WATERLILY, 0));
    // Bed at (10, 64, 10) completely encased in BedWars Blast-Proof Stained Glass (ID 95)
    let bed = BlockPos::new(10, 64, 10);
    blocks.insert(bed, BlockState::new(block::BED, 0));
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in 0..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                blocks.insert(
                    BlockPos::new(10 + dx, 64 + dy, 10 + dz),
                    BlockState::new(block::STAINED_GLASS, 14),
                );
            }
        }
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // AC-06: Spruce stairs, Soul Sand (y=63.875), and Waterlily must NOT trigger Phase
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.65, 0.0, 0.0, true));
    let v_stairs = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.5, 0.85, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    assert!(v_stairs.is_empty(), "spruce stairs triggered: {:?}", v_stairs);
    let p_soul = setup_player(&engine, Location::new(0.5, 63.875, 2.35, 0.0, 0.0, true));
    let v_soul = engine.check_movement(
        p_soul,
        "world",
        Location::new(0.5, 63.875, 2.63, 0.0, 0.0, true),
        &world,
        100,
        2,
    );
    assert!(v_soul.is_empty(), "soul sand triggered: {:?}", v_soul);
    let p2 = setup_player(&engine, Location::new(0.5, 64.0, 2.75, 0.0, 0.0, true));
    let v_lily = engine.check_movement(
        p2,
        "world",
        Location::new(0.5, 64.0156, 3.05, 0.0, 0.0, true),
        &world,
        200,
        4,
    );
    assert!(v_lily.is_empty(), "waterlily triggered: {:?}", v_lily);

    // AC-06: Digging bed encased in Stained Glass (95) MUST trigger BedFucker
    let glass_hacker = setup_player(&engine, Location::new(10.5, 64.0, 13.0, 180.0, 20.0, true));
    let v_bed = engine.check_dig(
        glass_hacker,
        "world",
        bed,
        dig_status::START,
        3,
        &world,
        100,
        2,
    );
    assert!(
        v_bed.iter().any(|x| x.check == CheckType::BedFucker),
        "BedFucker must detect beds encased in Blast-Proof Stained Glass"
    );
}

#[test]
fn speed_fly_step_nofall_velocity_fixes() {
    let mut blocks = StdMap::new();
    // 2-block-high ceiling at y=66 above (0,64,0..=5)
    for z in 0..=5 {
        blocks.insert(BlockPos::new(0, 66, z), BlockState::new(block::STONE, 0));
    }
    // Water pool at y=63, x=10..=15
    for x in 10..=15 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 0));
    }
    // Cobweb at (20, 64, 0..=2)
    for z in 0..=2 {
        blocks.insert(BlockPos::new(20, 64, z), BlockState::new(block::WEB, 0));
    }
    // Slime at (30, 63, 0)
    blocks.insert(BlockPos::new(30, 63, 0), BlockState::new(block::SLIME, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // AC-07: Authentic vanilla head-hitter sprint-jump under 2-block ceiling (y=66) must not trigger Speed/Fly
    let hh = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(hh, true);
    let mut hz = 0.5_f64;
    let mut hvz = 0.0_f64;
    let mut hy = 64.0_f64;
    let mut hvy = 0.0_f64;
    let mut hon_ground = true;
    for i in 1..=6u64 {
        let drag = if hon_ground { 0.546 } else { 0.91 };
        let accel = if hon_ground { 0.13 * (0.16277136 / (drag * drag * drag)) } else { 0.026 };
        if hon_ground {
            hvy = 0.42;
            hvz += 0.2;
        }
        hvz += 0.98 * accel;
        hz += hvz;
        if hy + hvy + 1.8 >= 66.0 {
            hy = 64.2;
            hvy = 0.0;
            hon_ground = false;
        } else if hy + hvy <= 64.0 {
            hy = 64.0;
            hvy = 0.0;
            hon_ground = true;
        } else {
            hy += hvy;
            hon_ground = false;
        }
        let v = engine.check_movement(
            hh,
            "world",
            Location::new(0.5, hy, hz, 0.0, 0.0, hon_ground),
            &world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "head-hitter false-flagged: {:?}", v);
        hvy = (hvy - 0.08) * 0.98;
        hvz *= drag;
    }

    // AC-07: NoWeb speed (0.35 in cobweb) must flag Speed
    let noweb = setup_player(&engine, Location::new(20.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut web_flagged = false;
    for i in 1..=4u64 {
        let v = engine.check_movement(
            noweb,
            "world",
            Location::new(20.5, 64.0, 0.5 + (i as f64) * 0.35, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Speed) {
            web_flagged = true;
        }
    }
    assert!(web_flagged, "NoWeb speed in cobweb must trigger Speed");

    // AC-08: Jesus walking on top of water at y=64.0 must trigger Fly
    let jesus = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut jesus_flagged = false;
    for i in 1..=6u64 {
        let v = engine.check_movement(
            jesus,
            "world",
            Location::new(10.5 + (i as f64) * 0.25, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Fly) {
            jesus_flagged = true;
        }
    }
    assert!(jesus_flagged, "Jesus walking over water must trigger Fly");

    // AC-08: Slime bounce upward (tick 1 dy=0.8, tick 2 dy=0.7) must NOT trigger Step or Fly
    let slime = setup_player(&engine, Location::new(30.5, 64.0, 0.5, 0.0, 0.0, true));
    let v1 = engine.check_movement(slime, "world", Location::new(30.5, 64.8, 0.5, 0.0, 0.0, false), &world, 50, 1);
    let v2 = engine.check_movement(slime, "world", Location::new(30.5, 65.5, 0.5, 0.0, 0.0, false), &world, 100, 2);
    assert!(v1.is_empty() && v2.is_empty(), "slime bounce false-flagged: {:?} {:?}", v1, v2);

    // AC-08: 2-packet 1.0-block Step (+0.54, +0.46) with on_ground=true must trigger Step
    let stepper = setup_player(&engine, Location::new(0.5, 64.0, 10.5, 0.0, 0.0, true));
    let s1 = engine.check_movement(stepper, "world", Location::new(0.5, 64.54, 10.7, 0.0, 0.0, true), &world, 50, 1);
    let s2 = engine.check_movement(stepper, "world", Location::new(0.5, 65.0, 10.9, 0.0, 0.0, true), &world, 100, 2);
    assert!(
        s1.iter().chain(s2.iter()).any(|x| x.check == CheckType::Step),
        "2-packet 1-block Step must flag Step"
    );

    // AC-09: NoGround NoFall (persistent on_ground=false while walking flat) must trigger NoFall
    let noground = setup_player(&engine, Location::new(0.5, 64.0, 20.5, 0.0, 0.0, true));
    let mut nf_flagged = false;
    for i in 1..=10u64 {
        let v = engine.check_movement(
            noground,
            "world",
            Location::new(0.5 + (i as f64) * 0.2, 64.0, 20.5, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::NoFall) {
            nf_flagged = true;
        }
    }
    assert!(nf_flagged, "NoGround NoFall must trigger NoFall");

    // AC-10: Velocity under 2-block ceiling (dy=0, horizontal taken) must NOT false-flag Velocity
    let under_roof = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(under_roof, 0.0, 0.36, 0.4);
    for i in 1..=10u64 {
        let v = engine.check_movement(
            under_roof,
            "world",
            Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.25, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
        assert!(
            v.iter().all(|x| x.check != CheckType::Velocity),
            "knockback under 2-block roof false-flagged Velocity: {:?}",
            v
        );
    }
}

#[test]
fn autoclicker_20cps_fastbreak_low_hardness_and_auto_kick_fallback() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::BED, 0));
    blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let cfg = AnticheatConfig {
        auto_kick_enabled: false,
        ..Default::default()
    };
    let engine = AnticheatEngine::new(cfg);

    // AC-12: Exact 20.0 CPS with natural human variance (42/58ms alternating -> mean 50ms) must NOT flag AutoClicker
    let clicker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let target_loc = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);
    let mut ts = 1000u64;
    for i in 0..=25u64 {
        let v = engine.check_attack(clicker, None, EntityId(5), target_loc, &world, ts, i + 1);
        assert!(
            v.iter().all(|x| x.check != CheckType::AutoClicker),
            "20 CPS with natural variance false-flagged AutoClicker at i={i}: {:?}",
            v
        );
        ts += if i % 2 == 0 { 42 } else { 58 };
    }

    // AC-13: Breaking Bed and Wool via FINISH without START must flag FastBreak (2-hit buffer)
    let breaker = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    let v_bed = engine.check_dig(
        breaker,
        "world",
        BlockPos::new(0, 64, 1),
        dig_status::FINISH,
        2,
        &world,
        1000,
        20,
    );
    assert!(v_bed.iter().all(|x| x.check != CheckType::FastBreak));
    let v_wool = engine.check_dig(
        breaker,
        "world",
        BlockPos::new(1, 64, 1),
        dig_status::FINISH,
        2,
        &world,
        1050,
        21,
    );
    assert!(v_wool.iter().any(|x| x.check == CheckType::FastBreak));

    // AC-14: Remote BedFucker beyond 6.5 blocks must flag even without wall occlusion
    let remote = setup_player(&engine, Location::new(0.5, 64.0, 20.0, 0.0, 0.0, true));
    let v_far_bed = engine.check_dig(
        remote,
        "world",
        BlockPos::new(0, 64, 1),
        dig_status::START,
        2,
        &world,
        1000,
        20,
    );
    assert!(v_far_bed.iter().any(|x| x.check == CheckType::BedFucker));

    // AC-17: auto_kick_enabled = false degrades Fly max_vl ("kick") to Setback instead of Alert
    let flyer = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    let mut saw_post_max_setback = false;
    for i in 1..=25u64 {
        let v = engine.check_movement(
            flyer,
            "world",
            Location::new(0.5, 70.0, 0.5 + ((i % 2) as f64) * 0.1, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        for item in v {
            if item.check == CheckType::Fly && item.vl >= item.max_vl {
                assert!(
                    matches!(item.action, ViolationAction::Setback(_)),
                    "expected Setback when auto_kick_enabled=false, got {:?}",
                    item.action
                );
                saw_post_max_setback = true;
            }
        }
    }
    assert!(saw_post_max_setback);
}

#[test]
fn teleport_inflight_packet_protection_and_badpackets_nan_order() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let tp_dest = Location::new(100.5, 64.0, 100.5, 0.0, 0.0, true);
    engine.on_player_teleport(p, "world", tp_dest);

    // AC-18: Stale pre-teleport in-flight packet must NOT overwrite location or last_safe_ground
    let _ = engine.check_movement(p, "world", Location::new(0.6, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.location, tp_dest);
        assert_eq!(d.last_safe_ground, tp_dest);
    }

    // AC-21: NaN coordinates on a world switch must still flag BadPackets and never poison state
    let v_nan = engine.check_movement(
        p,
        "other_world",
        Location::new(f64::NAN, 64.0, 0.0, 0.0, 0.0, true),
        &world,
        100,
        2,
    );
    assert!(v_nan.iter().any(|x| x.check == CheckType::BadPackets && x.cancelled));
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(d.location.x.is_finite());
    }
}

#[test]
fn legit_void_bridging_flick_and_sneak_eye_height_zero_false_positive() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(0, 63, 1), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(0, 63, 2), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(block::CARPET, 0));
    blocks.insert(BlockPos::new(1, 63, 2), BlockState::new(block::YELLOW_FLOWER, 0));
    let world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
        *blocks.get(&pos).unwrap_or(&BlockState::AIR)
    });
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1.14+ 1.27 sneak eye height + 1-tick edge-peek lag (face_side = -0.15)
    let sneak_bridger =
        setup_player(&engine, Location::new(0.5, 64.0, 0.85, 180.0, 72.0, true));
    engine.set_player_sneaking(sneak_bridger, true);
    let v_sneak = engine.check_block_place(
        sneak_bridger,
        "world",
        BlockPos::new(0, 63, 1),
        Direction::South.to_u8(),
        &world,
        100,
    );
    assert!(v_sneak.is_empty(), "1.14+ sneak void bridge false-flagged: {:?}", v_sneak);

    // 1-tick flick / PlayerLook before PlayerBlockPlacement (prev_tick_angles within 150ms)
    let flick_bridger =
        setup_player(&engine, Location::new(0.5, 64.0, 1.85, 180.0, 72.0, true));
    engine.set_player_sneaking(flick_bridger, true);
    assert!(engine
        .check_movement(
            flick_bridger,
            "world",
            Location::new(0.5, 64.0, 1.91, 180.0, 72.0, true),
            &world,
            50,
            1,
        )
        .is_empty());
    assert!(engine
        .check_movement(
            flick_bridger,
            "world",
            Location::new(0.5, 64.0, 1.97, 0.0, 10.0, true),
            &world,
            100,
            2,
        )
        .is_empty());
    let v_flick = engine.check_block_place(
        flick_bridger,
        "world",
        BlockPos::new(0, 63, 2),
        Direction::South.to_u8(),
        &world,
        100,
    );
    assert!(v_flick.is_empty(), "1-tick bridge flick false-flagged: {:?}", v_flick);

    // Expanded is_placeable_against (CARPET, flowers, plants) & partial-block face_side skip
    for id in [
        block::CARPET,
        block::YELLOW_FLOWER,
        block::RED_FLOWER,
        block::DOUBLE_PLANT,
        block::TALLGRASS,
        block::DEADBUSH,
        block::SAPLING,
        block::REEDS,
        block::WHEAT,
        block::BROWN_MUSHROOM,
        block::RED_MUSHROOM,
    ] {
        assert!(
            is_placeable_against(&world, BlockState::new(id, 0)),
            "block id {id} should be placeable-against"
        );
    }

    // Prime Scaffold VL with 1 AirPlace (+2.5) then verify clean placement decays by 0.25 -> 2.25
    let _ = engine.check_block_place(
        flick_bridger,
        "world",
        BlockPos::new(0, 80, 0),
        Direction::Up.to_u8(),
        &world,
        150,
    );
    let vl_before = *engine
        .get_violations(flick_bridger)
        .get(&CheckType::Scaffold)
        .unwrap_or(&0.0);
    assert!((vl_before - 2.5).abs() < 1e-6);

    assert!(engine
        .check_movement(
            flick_bridger,
            "world",
            Location::new(0.5, 64.0, 1.95, 0.0, 58.0, true),
            &world,
            180,
            3,
        )
        .is_empty());
    let v_carpet = engine.check_block_place(
        flick_bridger,
        "world",
        BlockPos::new(0, 64, 3),
        Direction::South.to_u8(),
        &world,
        180,
    );
    assert!(v_carpet.is_empty(), "placing on carpet false-flagged: {:?}", v_carpet);
    let vl_after = *engine
        .get_violations(flick_bridger)
        .get(&CheckType::Scaffold)
        .unwrap_or(&0.0);
    assert!((vl_after - 2.25).abs() < 1e-6);
}

#[test]
fn legit_vanilla_sprint_jump_and_water_entry_zero_false_positive() {
    let mut blocks = StdMap::new();
    for x in 10..=15 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Full 11-air-tick exact vanilla sprint-jump decay (0.546 ground takeoff drag -> 0.91 air drag)
    let jumper = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(jumper, true);
    let mut y = 64.0;
    let mut z = 0.5;
    let mut vy = 0.42;
    let mut vz = 0.61;
    for tick in 1..=11u64 {
        y += vy;
        z += vz;
        let v = engine.check_movement(
            jumper,
            "world",
            Location::new(0.5, y, z, 0.0, 0.0, false),
            &world,
            tick * 50,
            tick,
        );
        assert!(
            v.is_empty(),
            "vanilla sprint-jump tick {tick} (h={vz:.3}) false-flagged: {:?}",
            v
        );
        vy = (vy - 0.08) * 0.98;
        vz = vz * (if tick == 1 { 0.546 } else { 0.91 }) + 0.026 * 0.98;
    }
    // Landing tick
    let land_tick = 12u64;
    let v_land = engine.check_movement(
        jumper,
        "world",
        Location::new(0.5, 64.0, z + vz, 0.0, 0.0, true),
        &world,
        land_tick * 50,
        land_tick,
    );
    assert!(v_land.is_empty(), "sprint-jump landing false-flagged: {:?}", v_land);

    // Jumping from land into water must not trigger Speed/Fly on entry tick
    let swimmer = setup_player(&engine, Location::new(6.5, 64.0, 0.5, -90.0, 0.0, true));
    engine.set_player_sprinting(swimmer, true);
    let mut sx = 6.5_f64;
    let mut sy = 64.0_f64;
    let mut svx = 0.61_f64;
    let mut svy = 0.42_f64;
    for t_idx in 1..=12u64 {
        sx += svx;
        sy += svy;
        let v_entry = engine.check_movement(
            swimmer,
            "world",
            Location::new(sx, sy, 0.5, -90.0, 0.0, false),
            &world,
            t_idx * 50,
            t_idx,
        );
        assert!(v_entry.is_empty(), "water entry tick {t_idx} false-flagged: {:?}", v_entry);
        svy = (svy - 0.08) * 0.98;
        svx = svx * (if t_idx == 1 { 0.546 } else { 0.91 }) + 0.026 * 0.98;
    }
    assert!(sx > 10.0 && sy < 64.0, "swimmer must enter water pool at x>=10, y<64 (got {sx:.2}, {sy:.2})");
    // Next tick submerged in water with vanilla 0.8 horizontal drag & water gravity
    svx = svx * 0.8 + 0.02 * 0.98;
    svy = (svy - 0.02) * 0.8;
    sx += svx;
    sy = (sy + svy).max(63.0);
    let v_water = engine.check_movement(
        swimmer,
        "world",
        Location::new(sx, sy, 0.5, -90.0, 0.0, sy <= 63.0),
        &world,
        650,
        13,
    );
    assert!(v_water.is_empty(), "water entry submerged tick false-flagged: {:?}", v_water);
}

#[test]
fn legit_staircase_ascent_zero_false_positive() {
    let mut blocks = StdMap::new();
    // Ascending +Z oak stairs (meta = 2)
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::OAK_STAIRS, 2));
    blocks.insert(BlockPos::new(0, 65, 2), BlockState::new(block::OAK_STAIRS, 2));
    blocks.insert(BlockPos::new(0, 66, 3), BlockState::new(block::OAK_STAIRS, 2));
    blocks.insert(BlockPos::new(0, 67, 4), BlockState::new(block::OAK_STAIRS, 2));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    let climber = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(climber, true);
    let mut z = 0.5_f64;
    let mut y = 64.0_f64;
    let mut vz = 0.0_f64;
    let drag = 0.546_f64;
    let accel = 0.13 * (0.16277136 / (drag * drag * drag));
    for step in 1..=18u64 {
        vz += 0.98 * accel;
        z += vz;
        // Exact +Z stair shelf height: each block z in [1..=4] has lower shelf (y0+0.5) at [z..z+0.5]
        // and upper shelf (y0+1.0) at [z+0.5..z+1.0], contacted when player front edge `z + 0.3` crosses.
        let front = z + 0.3;
        if (1.0..5.0).contains(&front) {
            let half_steps = ((front - 1.0) * 2.0).floor() as i32 + 1;
            y = 64.0 + (half_steps.min(8) as f64) * 0.5;
        }
        let v = engine.check_movement(
            climber,
            "world",
            Location::new(0.5, y, z, 0.0, 0.0, true),
            &world,
            step * 50,
            step,
        );
        assert!(v.is_empty(), "legit stair step {step} (y={y}, z={z:.3}) false-flagged: {:?}", v);
        vz *= drag;
    }
}

#[test]
fn weighted_pressure_plates_and_sneak_tunnel_phase_zero_fp() {
    struct ForceSolidLookup(StdMap<BlockPos, BlockState>);
    impl BlockLookup for ForceSolidLookup {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            if pos.y <= 63 {
                return *self.0.get(&pos).unwrap_or(&BlockState::new(block::STONE, 0));
            }
            *self.0.get(&pos).unwrap_or(&BlockState::AIR)
        }
        fn is_solid(&self, state: BlockState) -> bool {
            state.block_id() != block::AIR
        }
    }

    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(147, 0));
    blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(148, 0));
    // 1.5-block tunnel: bottom slab at y=63 (top y=63.5) and full stone ceiling at y=65 over x=5
    blocks.insert(BlockPos::new(5, 63, 0), BlockState::new(block::STONE_SLAB, 0));
    blocks.insert(BlockPos::new(5, 63, 1), BlockState::new(block::STONE_SLAB, 0));
    blocks.insert(BlockPos::new(5, 65, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(5, 65, 1), BlockState::new(block::STONE, 0));
    let world = ForceSolidLookup(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    for id in [36_u16, 104, 105, 115, 131, 132, 141, 142, 143, 147, 148, 157] {
        assert!(
            !is_full_cube(&world, BlockState::new(id, 0)),
            "block id {id} must be excluded from is_full_cube"
        );
    }

    let plate_walker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    for (i, z) in [0.75_f64, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5].iter().enumerate() {
        let tick = (i as u64) + 1;
        let v = engine.check_movement(
            plate_walker,
            "world",
            Location::new(0.5, 64.0, *z, 0.0, 0.0, true),
            &world,
            tick * 50,
            tick,
        );
        assert!(v.is_empty(), "weighted pressure plate Phase FP at z={z}: {:?}", v);
    }

    // 1.14+ sneaking in 1.5-block tunnel (y=63.5 under y=65 ceiling) must not flag Phase/Speed
    let tunnel_sneaker = setup_player(&engine, Location::new(5.5, 63.5, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(tunnel_sneaker, 769);
    engine.set_player_sneaking(tunnel_sneaker, true);
    let v_tunnel = engine.check_movement(
        tunnel_sneaker,
        "world",
        Location::new(5.5, 63.5, 0.56, 0.0, 0.0, true),
        &world,
        50,
        1,
    );
    assert!(v_tunnel.is_empty(), "1.14+ sneak tunnel false-flagged Phase: {:?}", v_tunnel);
}

#[test]
fn on_player_respawn_clears_sneak_sprint_and_potions() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    engine.set_player_sneaking(p, true);
    engine.set_player_sprinting(p, true);
    engine.apply_potion_effect(p, 1, 1, 200);
    engine.apply_potion_effect(p, 2, 1, 200);
    engine.apply_potion_effect(p, 3, 1, 200);
    engine.apply_potion_effect(p, 4, 1, 200);
    engine.apply_potion_effect(p, 8, 1, 200);
    for i in 1..=3u64 {
        let _ = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.1, 0.0, 0.0, true),
            &world,
            i * 50,
            i,
        );
    }

    engine.on_player_respawn(p);
    let entry = engine.players.get(&p).unwrap();
    let d = entry.lock();
    assert!(!d.sneaking);
    assert_eq!(d.sneak_ticks, 0);
    assert!(!d.sprinting);
    assert_eq!(d.speed_amplifier, 0);
    assert_eq!(d.slowness_amplifier, 0);
    assert_eq!(d.haste_amplifier, 0);
    assert_eq!(d.mining_fatigue_amplifier, 0);
    assert_eq!(d.jump_amplifier, 0);
}

#[test]
fn pending_teleport_ignores_stale_player_look_and_cross_world_packets() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    let tp_dest = Location::new(100.5, 64.0, 100.5, 0.0, 0.0, true);
    engine.on_player_teleport(p, "arena_1", tp_dest);
    assert!(engine.has_pending_teleport(p));

    // Stale PlayerLook (has_position = false) stamped with tp_dest coords must NOT confirm teleport
    let v_look = engine.check_movement_with_pos_flag(
        p,
        "arena_1",
        Location::new(tp_dest.x, tp_dest.y, tp_dest.z, 90.0, 15.0, true),
        &world,
        50,
        1,
        false,
    );
    assert!(v_look.is_empty());
    assert!(
        engine.has_pending_teleport(p),
        "PlayerLook must not clear pending_teleport"
    );

    // Stale pre-transfer packet for old world must NOT overwrite data.world back to "world"
    let v_old_world = engine.check_movement_with_pos_flag(
        p,
        "world",
        Location::new(0.6, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        60,
        1,
        true,
    );
    assert!(v_old_world.is_empty());
    assert!(engine.has_pending_teleport(p));
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.world.as_ref(), "arena_1");
        assert_eq!(d.location, tp_dest);
    }

    // Stale pre-teleport PlayerPosition in new world is ignored while pending
    let v_stale_pos = engine.check_movement_with_pos_flag(
        p,
        "arena_1",
        Location::new(0.6, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        70,
        1,
        true,
    );
    assert!(v_stale_pos.is_empty());
    assert!(engine.has_pending_teleport(p));

    // Real confirming PlayerPositionAndLook (has_position = true) at tp_dest clears pending_teleport
    let v_confirm = engine.check_movement_with_pos_flag(
        p,
        "arena_1",
        tp_dest,
        &world,
        100,
        2,
        true,
    );
    assert!(v_confirm.is_empty());
    assert!(!engine.has_pending_teleport(p));
}

#[test]
fn timer_freeze_burst_haste_instant_break_and_safe_ground_reverify() {
    use std::sync::atomic::AtomicBool;

    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);

    // 600ms lag freeze followed by 12 queued packets in 1 server tick must NOT flag Timer
    let laggy = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut t = 1000u64;
    assert!(engine
        .check_movement(laggy, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, 1)
        .is_empty());
    t += 600;
    for j in 0..12u64 {
        let v = engine.check_movement(
            laggy,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            t + j * 5,
            20,
        );
        assert!(v.is_empty(), "600ms freeze catch-up burst false-flagged Timer at j={j}: {:?}", v);
    }

    // FastBreak: START during exempt_ticks > 0, FINISH after expiry + Haste II 0ms WOOL break
    let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    let wool_pos = BlockPos::new(0, 64, 1);
    engine.exempt_player_ticks(miner, 2);
    assert!(engine
        .check_dig(miner, "world", wool_pos, dig_status::START, 2, &world, 1000, 10)
        .is_empty());
    engine.tick_decay(11);
    engine.tick_decay(12);
    let v_finish = engine.check_dig(miner, "world", wool_pos, dig_status::FINISH, 2, &world, 1100, 12);
    assert!(v_finish.is_empty(), "START during exempt + FINISH after expiry false-flagged: {:?}", v_finish);

    engine.apply_potion_effect(miner, 3, 1, 200); // Haste II (amplifier 1 -> 2)
    assert!(engine
        .check_dig(miner, "world", wool_pos, dig_status::START, 2, &world, 2000, 30)
        .is_empty());
    let v_haste = engine.check_dig(miner, "world", wool_pos, dig_status::FINISH, 2, &world, 2000, 30);
    assert!(v_haste.is_empty(), "Haste II 0ms WOOL break false-flagged: {:?}", v_haste);

    // Setback safe_ground re-verification when original safe ground block is destroyed
    let mut cfg = AnticheatConfig::default();
    if let Some(speed_cfg) = cfg.checks.get_mut("speed") {
        speed_cfg.setback_vl = 2.0;
    }
    let sb_engine = AnticheatEngine::new(cfg);
    let orig_broken = Arc::new(AtomicBool::new(false));
    let orig_flag = Arc::clone(&orig_broken);
    let dyn_world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
        if pos == BlockPos::new(0, 63, 0) && orig_flag.load(Ordering::Relaxed) {
            return BlockState::AIR;
        }
        if pos.y <= 63 && (0..=1).contains(&pos.x) && pos.z == 0 {
            BlockState::new(block::STONE, 0)
        } else {
            BlockState::AIR
        }
    });
    let p = setup_player(&sb_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    // Step 1: non-setback Speed Alert (vl=1.5 < 2.0) moves location to prev_safe=(1.35, 64, 0.5)
    // on block (1, 63, 0) while leaving last_safe_ground at (0.5, 64, 0.5) over (0, 63, 0).
    let prev_safe = Location::new(1.35, 64.0, 0.5, 0.0, 0.0, true);
    let v_alert = sb_engine.check_movement(p, "world", prev_safe, &dyn_world, 50, 1);
    assert!(v_alert
        .iter()
        .any(|x| x.check == CheckType::Speed && x.setback_to.is_none()));

    // Destroy (0, 63, 0) so old last_safe_ground (0.5, 64, 0.5) is now unsupported void,
    // then trigger Speed Setback: setback_to & action must re-anchor to prev_safe (1.35, 64, 0.5).
    orig_broken.store(true, Ordering::Relaxed);
    let v_sb = sb_engine.check_movement(
        p,
        "world",
        Location::new(8.0, 64.0, 0.5, 0.0, 0.0, true),
        &dyn_world,
        100,
        2,
    );
    let sv = v_sb
        .iter()
        .find(|x| x.setback_to.is_some())
        .expect("Speed setback expected");
    assert_eq!(sv.setback_to, Some(prev_safe));
    assert_eq!(sv.action, ViolationAction::Setback(prev_safe));
}

#[test]
fn multiversion_sneak_eye_height_ceiling_and_setback_confirm() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. 1.14+ (477) sneaking uses 1.27 eye height in Reach & BedFucker
    let mut bed_blocks = StdMap::new();
    // Bed at (0, 64, 2); stone overhang at (0, 65, 1) blocks eye_y=65.54 (1.8.9) but NOT eye_y=65.27 (1.14+)
    bed_blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(block::BED, 0));
    // Build 1.5-block ceiling at y=65 over z=0..=3 for 1.14+ sneaking ceiling test
    for z in 0..=3 {
        bed_blocks.insert(BlockPos::new(5, 65, z), BlockState::new(block::STONE, 0));
    }
    let world = map_world(bed_blocks);

    let p114 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 35.0, true));
    engine.set_player_protocol(p114, 769);
    engine.set_player_sneaking(p114, true);

    // Victim below at y=62.0 (AABB max_y=63.8, expanded=63.9):
    // At horizontal offset dx=3.25 (closest_x=2.85):
    // 1.27 eye: sqrt(2.85^2 + 1.37^2) = 3.162 <= 3.18 (legit for 1.14+!),
    // 1.54 eye: sqrt(2.85^2 + 1.64^2) = 3.288 > 3.18 (borderline Reach for 1.8.9, flags after buffer!)
    let low_victim_loc = Location::new(0.5 + 3.25, 62.0, 0.5, 0.0, 0.0, true);
    for hit in 0..2u64 {
        let v_reach_114 = engine.check_attack(
            p114,
            None,
            EntityId(42),
            low_victim_loc,
            &world,
            100 + hit * 100,
            2 + hit * 2,
        );
        assert!(
            v_reach_114.iter().all(|v| v.check != CheckType::Reach),
            "1.14+ sneaking 1.27 eye height should not false-flag Reach: {:?}",
            v_reach_114
        );
    }

    let p189 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 35.0, true));
    engine.set_player_protocol(p189, 47);
    engine.set_player_sneaking(p189, true);
    let mut flagged_189 = false;
    for hit in 0..2u64 {
        let v_reach_189 = engine.check_attack(
            p189,
            None,
            EntityId(43),
            low_victim_loc,
            &world,
            100 + hit * 100,
            2 + hit * 2,
        );
        if v_reach_189.iter().any(|v| v.check == CheckType::Reach) {
            flagged_189 = true;
        }
    }
    assert!(
        flagged_189,
        "1.8.9 sneaking 1.54 eye height should flag Reach at same coords"
    );

    // 2. Low 1.5-block ceiling detection while sneaking on 1.14+ (y=64.3 -> 64.3+1.5=65.8 -> y=65)
    assert!(has_ceiling_above(
        "world",
        &Location::new(5.5, 64.3, 0.5, 0.0, 0.0, true),
        true,
        477,
        &world
    ));
    assert!(!has_ceiling_above(
        "world",
        &Location::new(5.5, 64.3, 0.5, 0.0, 0.0, true),
        true,
        47,
        &world
    ));

    // 3. Setback timeout scales with ping (>= 12 ticks, > old 3 ticks); on_teleport_confirm
    //    retains pending_teleport for coordinate confirmation (absorbing stale pre-teleport
    //    positions without Phase false-flags) while capping grace to <= 2 ticks.
    let high_ping_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(high_ping_p, 769);
    engine.on_player_ping(high_ping_p, 400); // 8 RTT ticks -> grace = max(12, 8+6) = 14 ticks
    let safe = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
    engine.on_player_setback(high_ping_p, "world", safe);
    for t in 1..=5 {
        engine.tick_decay(100 + t);
    }
    assert!(
        engine.has_pending_teleport(high_ping_p),
        "setback pending_teleport must not expire at 3-5 ticks for high-ping player"
    );
    // ConfirmTeleportation retains pending_teleport for the confirming PosRot while capping ticks <= 2
    engine.on_teleport_confirm(high_ping_p, 1);
    assert!(
        engine.has_pending_teleport(high_ping_p),
        "on_teleport_confirm must keep pending_teleport until confirming PosRot or <= 2 ticks"
    );
    // A stale pre-teleport position packet arriving before confirming PosRot must NOT false-flag Phase
    let stale_v = engine.check_movement(
        high_ping_p,
        "world",
        Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
        &world,
        200,
        106,
    );
    assert!(
        stale_v.is_empty(),
        "stale pre-teleport Pos after ConfirmTeleportation must not false-flag: {:?}",
        stale_v
    );
    assert!(engine.has_pending_teleport(high_ping_p));
    // Confirming PosRot at the exact teleport destination immediately clears pending_teleport
    let confirm_v = engine.check_movement(high_ping_p, "world", safe, &world, 250, 107);
    assert!(confirm_v.is_empty());
    assert!(
        !engine.has_pending_teleport(high_ping_p),
        "confirming PosRot at teleport coordinates must clear pending_teleport immediately"
    );
    // Even without a confirming PosRot, on_teleport_confirm caps remaining high-ping grace to <= 2 ticks
    engine.on_player_setback(high_ping_p, "world", safe);
    for t in 1..=5 {
        engine.tick_decay(110 + t);
    }
    assert!(engine.has_pending_teleport(high_ping_p));
    engine.on_teleport_confirm(high_ping_p, 2);
    engine.tick_decay(116);
    engine.tick_decay(117);
    assert!(
        !engine.has_pending_teleport(high_ping_p),
        "on_teleport_confirm must cap remaining setback/teleport grace to <= 2 ticks"
    );
}

#[test]
fn block_collision_top_y_and_ground_support_exact_geometry() {
    // Verify exact MC 1.8.9 per-block collision heights
    assert_eq!(block_collision_top_y(BlockState::AIR), None);
    assert_eq!(block_collision_top_y(BlockState::new(block::WATER, 0)), None);
    assert_eq!(block_collision_top_y(BlockState::new(block::LADDER, 2)), None);
    assert_eq!(block_collision_top_y(BlockState::new(block::SNOW_LAYER, 0)), None);
    assert_eq!(block_collision_top_y(BlockState::new(block::SNOW_LAYER, 3)), Some(0.375));
    assert_eq!(block_collision_top_y(BlockState::new(block::FENCE_GATE, 4)), None); // open
    assert_eq!(block_collision_top_y(BlockState::new(block::FENCE_GATE, 0)), Some(1.5)); // closed
    assert_eq!(block_collision_top_y(BlockState::new(block::CARPET, 0)), Some(0.0625));
    assert_eq!(block_collision_top_y(BlockState::new(block::WATERLILY, 0)), Some(0.015625));
    assert_eq!(block_collision_top_y(BlockState::new(93, 0)), Some(0.125));
    assert_eq!(block_collision_top_y(BlockState::new(block::TRAPDOOR, 0)), Some(0.1875));
    assert_eq!(block_collision_top_y(BlockState::new(block::TRAPDOOR, 4)), Some(1.0));
    assert_eq!(block_collision_top_y(BlockState::new(block::TRAPDOOR, 8)), Some(1.0));
    assert_eq!(block_collision_top_y(BlockState::new(151, 0)), Some(0.375));
    assert_eq!(block_collision_top_y(BlockState::new(block::STONE_SLAB, 0)), Some(0.5));
    assert_eq!(block_collision_top_y(BlockState::new(block::STONE_SLAB, 8)), Some(1.0));
    assert_eq!(block_collision_top_y(BlockState::new(block::CAKE, 0)), Some(0.5));
    assert_eq!(block_collision_top_y(BlockState::new(block::BED, 0)), Some(0.5625));
    assert_eq!(block_collision_top_y(BlockState::new(block::ENCHANTING_TABLE, 0)), Some(0.75));
    assert_eq!(block_collision_top_y(BlockState::new(block::END_PORTAL_FRAME, 0)), Some(0.8125));
    assert_eq!(block_collision_top_y(BlockState::new(block::CHEST, 0)), Some(0.875));
    assert_eq!(block_collision_top_y(BlockState::new(block::SOUL_SAND, 0)), Some(0.875));
    assert_eq!(block_collision_top_y(BlockState::new(block::FARMLAND, 0)), Some(1.0));
    assert_eq!(
        block_collision_top_y_for_protocol(BlockState::new(block::FARMLAND, 0), 315),
        Some(0.9375)
    );
    assert_eq!(block_collision_top_y(BlockState::new(block::CACTUS, 0)), Some(0.9375));
    assert_eq!(block_collision_top_y(BlockState::new(block::FENCE, 0)), Some(1.5));
    assert_eq!(block_collision_top_y(BlockState::new(block::STONE, 0)), Some(1.0));

    // Build world with carpet, wall, fence, and open fence gate
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::CARPET, 0));
    blocks.insert(BlockPos::new(2, 64, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(2, 65, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(2, 66, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(5, 64, 0), BlockState::new(block::FENCE, 0));
    blocks.insert(BlockPos::new(7, 64, 0), BlockState::new(block::FENCE_GATE, 4)); // open
    let world = map_world(blocks);

    // Standing on carpet vs hovering mid-air above carpet
    assert!(has_ground_support_below("world", &Location::new(0.5, 64.0625, 0.5, 0.0, 0.0, true), &world));
    assert!(!has_ground_support_below("world", &Location::new(0.5, 64.45, 0.5, 0.0, 0.0, false), &world));

    // Falling flush beside side wall (x=1.70) must NOT grant false ground or false ceiling
    assert!(!has_ground_support_below("world", &Location::new(1.70, 64.96, 0.5, 0.0, 0.0, false), &world));
    assert!(!has_ceiling_above("world", &Location::new(1.70, 64.0, 0.5, 0.0, 0.0, true), false, 47, &world));

    // Standing on 1.5-tall fence IS supported; open fence gate at y=65.5 is NOT
    assert!(has_ground_support_below("world", &Location::new(5.5, 65.5, 0.5, 0.0, 0.0, true), &world));
    assert!(!has_ground_support_below("world", &Location::new(7.5, 65.5, 0.5, 0.0, 0.0, false), &world));
}

#[test]
fn protocol_117_duplicate_posrot_filter_and_timer_pause_credit() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1.17+ duplicate PosRot within <45ms on right-click interaction updates look without Timer FP
    let p117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p117, 769);
    let mut t = 1000u64;
    for tick in 1..=35u64 {
        t += 50;
        let v1 = engine.check_movement(p117, "world", Location::new(0.5, 64.0, 0.5, tick as f32, 0.0, true), &world, t, tick);
        assert!(v1.is_empty(), "normal tick failed: {:?}", v1);
        engine.record_right_click(p117);
        // Duplicate PosRot 8ms later with updated look on right-click interaction
        let v2 = engine.check_movement(p117, "world", Location::new(0.5, 64.0, 0.5, tick as f32 + 5.0, 10.0, true), &world, t + 8, tick);
        assert!(v2.is_empty(), "1.17+ duplicate PosRot false-flagged: {:?}", v2);
    }
    {
        let entry = engine.players.get(&p117).unwrap();
        let d = entry.lock();
        assert_eq!(d.client_tick_counter, 35, "duplicate PosRot must not increment client_tick_counter");
        assert!((d.location.yaw - 40.0).abs() < 1e-3);
    }

    // 1.17+ stationary Timer cheat (35ms intervals continuously) MUST still flag Timer
    let timer_117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(timer_117, 769);
    let mut flagged_117 = false;
    let mut ct = 1000u64;
    for i in 1..=45u64 {
        ct += 35;
        let v = engine.check_movement(timer_117, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, ct, i);
        if v.iter().any(|x| x.check == CheckType::Timer) {
            flagged_117 = true;
        }
    }
    assert!(flagged_117, "1.17+ stationary Timer cheat must still be caught");

    // 500ms GC freeze followed by 10 catch-up packets split across 2 server ticks: ZERO Timer FP
    // (fits within tightened 600ms pause credit & 650ms Blink burst cap).
    let gc_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
    let mut gt = 1500u64;
    assert!(engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, gt, 11).is_empty());
    for i in 0..9u64 {
        gt += 2;
        let v = engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, gt, 11 + i / 5);
        assert!(v.is_empty(), "GC freeze pause-debt catch-up false-flagged at i={i}: {:?}", v);
    }

    // Blink cheat exceeding pause debt (25 burst packets beyond 600ms credit) MUST flag Timer
    let mut blink_flagged = false;
    for i in 0..16u64 {
        gt += 2;
        let v = engine.check_movement(gc_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, gt, 14 + i / 5);
        if v.iter().any(|x| x.check == CheckType::Timer) {
            blink_flagged = true;
        }
    }
    assert!(blink_flagged, "excessive packets beyond actual pause debt must flag Timer");
}

#[test]
fn potion_rtt_tail_debuff_delay_and_levitation_slow_falling() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Speed II removed via remove_potion_effect retains RTT tail for in-flight packets
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(p, 150);
    engine.apply_potion_effect(p, 1, 1, 200);
    engine.remove_potion_effect(p, 1);
    for i in 1..=3u64 {
        engine.tick_decay(10 + i);
        let v = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.42, 0.0, 0.0, true),
            &world,
            i * 50,
            10 + i,
        );
        assert!(v.is_empty(), "Speed removal RTT tail false-flagged at tick {i}: {:?}", v);
    }

    // Levitation (25) and Slow Falling (28) exempt Fly while active
    let lev = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    engine.apply_potion_effect(lev, 25, 0, 40);
    for i in 1..=6u64 {
        let v = engine.check_movement(
            lev,
            "world",
            Location::new(0.5, 70.0 + (i as f64) * 0.15, 0.5, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "Levitation false-flagged Fly: {:?}", v);
    }
    let sf = setup_player(&engine, Location::new(0.5, 80.0, 0.5, 0.0, 0.0, false));
    engine.apply_potion_effect(sf, 28, 0, 40);
    for i in 1..=6u64 {
        let v = engine.check_movement(
            sf,
            "world",
            Location::new(0.5, 80.0 - (i as f64) * 0.04, 0.5, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "Slow Falling false-flagged Fly: {:?}", v);
    }

    // Mining Fatigue applied mid-dig (BedWars trap) must NOT retroactively false-flag FastBreak
    let mut blocks = StdMap::new();
    let bed = BlockPos::new(0, 64, 1);
    blocks.insert(bed, BlockState::new(block::BED, 0));
    let bed_world = map_world(blocks);
    let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    engine.on_player_ping(miner, 120);
    assert!(engine.check_dig(miner, "world", bed, dig_status::START, 2, &bed_world, 1000, 20).is_empty());
    engine.apply_potion_effect(miner, 4, 0, 200); // Miner Fatigue trap triggers mid-dig!
    let v_fin = engine.check_dig(miner, "world", bed, dig_status::FINISH, 2, &bed_world, 1250, 25);
    assert!(v_fin.is_empty(), "mid-dig Miner Fatigue trap retroactively false-flagged FastBreak: {:?}", v_fin);
}

#[test]
fn flight_passenger_cancelled_place_and_teleport_confirm_with_loc() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Flight ability: spoofed flying=true without permission flags BadPackets; allowed flight exempts Fly
    let flyer = setup_player(&engine, Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false));
    let v_spoof = engine.check_flight_ability(flyer, true);
    assert!(v_spoof.iter().any(|x| x.check == CheckType::BadPackets));

    engine.set_player_flight(flyer, true, true);
    assert!(engine.check_flight_ability(flyer, true).is_empty());
    for i in 1..=6u64 {
        let v = engine.check_movement(
            flyer,
            "world",
            Location::new(0.5, 70.0 + (i as f64) * 0.4, 0.5, 0.0, 0.0, false),
            &world,
            i * 50,
            i,
        );
        assert!(v.is_empty(), "server-authorized flight false-flagged: {:?}", v);
    }

    // Passenger sync & eject must NOT set pending_teleport or wipe position_history
    let rider = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.sync_passenger_position(rider, "world", Location::new(10.5, 65.0, 10.5, 0.0, 0.0, false), 500);
    assert!(!engine.has_pending_teleport(rider));
    engine.on_passenger_eject(rider, "world", Location::new(11.0, 64.0, 10.5, 0.0, 0.0, true), 550);
    assert!(!engine.has_pending_teleport(rider));

    // Cancelled block place prevents 1-RTT ghost-block Fly/NoFall FPs
    let ghost = setup_player(&engine, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    engine.on_cancelled_block_place(ghost, BlockPos::new(0, 64, 0), 1000);
    for i in 1..=4u64 {
        let v = engine.check_movement(
            ghost,
            "world",
            Location::new(0.5, 65.0 + if i == 1 { 0.42 } else { 0.0 }, 0.5, 0.0, 0.0, true),
            &world,
            1000 + i * 40,
            i,
        );
        assert!(v.is_empty(), "1-RTT cancelled ghost block false-flagged: {:?}", v);
    }

    // 26.3+ on_teleport_confirm_with_loc confirms immediately and preserves negative timer balance
    let tp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let dest = Location::new(50.5, 64.0, 50.5, 90.0, 0.0, true);
    engine.on_player_teleport(tp_p, "world", dest);
    {
        engine.players.get(&tp_p).unwrap().lock().timer_balance_ms = -150.0;
    }
    engine.on_teleport_confirm_with_loc(tp_p, 7, Some(dest));
    assert!(!engine.has_pending_teleport(tp_p));
    {
        let entry = engine.players.get(&tp_p).unwrap();
        let d = entry.lock();
        assert_eq!(d.location, dest);
        assert!(d.movement_exempt_ticks <= 1);
        assert!((d.timer_balance_ms - (-150.0)).abs() < 1e-6);
    }

    // Pop-Up Tower setback safety: if both last_safe_ground and prev are encased, search upward
    let mut cfg = AnticheatConfig::default();
    cfg.checks.get_mut("speed").unwrap().setback_vl = 1.0;
    let sb_engine = AnticheatEngine::new(cfg);
    let encased_world = ClosureBlockLookup(|_w: &str, pos: BlockPos| {
        if pos.y <= 63 || (pos.x == 0 && pos.z == 0 && (64..=65).contains(&pos.y)) {
            BlockState::new(block::STONE, 0)
        } else {
            BlockState::AIR
        }
    });
    let trapped = setup_player(&sb_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_sb = sb_engine.check_movement(
        trapped,
        "world",
        Location::new(8.5, 64.0, 0.5, 0.0, 0.0, true),
        &encased_world,
        50,
        1,
    );
    let safe_loc = v_sb.iter().find_map(|v| v.setback_to).expect("setback expected");
    assert!(safe_loc.y >= 66.0, "encased safe_ground must lift upward, got {:?}", safe_loc);

    // revert_cancelled_setback restores location cleanly
    let resume = Location::new(2.0, 64.0, 0.5, 0.0, 0.0, true);
    sb_engine.revert_cancelled_setback(trapped, resume);
    assert_eq!(sb_engine.players.get(&trapped).unwrap().lock().location, resume);
}

#[test]
fn fly_112_bed_bounce_ceiling_clamp_117_apex_and_kb_arrival_tick() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::BED, 0));
    blocks.insert(BlockPos::new(5, 66, 0), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1.12+ (protocol 340) bed bounce upward must NOT flag Fly or Step
    let p112 = setup_player(&engine, Location::new(0.5, 64.5625, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p112, 340);
    let v1 = engine.check_movement(p112, "world", Location::new(0.5, 65.22, 0.5, 0.0, 0.0, false), &world, 50, 1);
    let v2 = engine.check_movement(p112, "world", Location::new(0.5, 65.78, 0.5, 0.0, 0.0, false), &world, 100, 2);
    assert!(v1.is_empty() && v2.is_empty(), "1.12+ bed bounce false-flagged: {:?} {:?}", v1, v2);

    // 1.8.9 (protocol 47) bed bounce is NOT vanilla and MUST flag Step/Fly
    let p189 = setup_player(&engine, Location::new(0.5, 64.5625, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p189, 47);
    let v189 = engine.check_movement(p189, "world", Location::new(0.5, 65.22, 0.5, 0.0, 0.0, false), &world, 50, 1);
    assert!(v189.iter().any(|x| matches!(x.check, CheckType::Step | CheckType::Fly)));

    // Ceiling-clamped jump under stone at y=66 must NOT flag Fly
    let roof = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(roof, "world", Location::new(5.5, 64.20, 0.5, 0.0, 0.0, false), &world, 50, 1).is_empty());
    assert!(engine.check_movement(roof, "world", Location::new(5.5, 64.20, 0.5, 0.0, 0.0, false), &world, 100, 2).is_empty());
    assert!(engine.check_movement(roof, "world", Location::new(5.5, 64.1216, 0.5, 0.0, 0.0, false), &world, 150, 3).is_empty());

    // 1.17+ 2-tick summed apex gravity (elapsed=100ms near apex) must NOT flag Fly
    let apex = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(apex, 769);
    let mut y = 64.0;
    let mut vy = 0.42;
    let mut t = 0u64;
    for tick in 1..=5u64 {
        y += vy;
        t += 50;
        assert!(engine.check_movement(apex, "world", Location::new(10.5, y, 0.5, 0.0, 0.0, false), &world, t, tick).is_empty());
        vy = (vy - 0.08) * 0.98;
    }
    // Now near apex (vy ~ 0.015), skip 1 position packet and send 2-tick combined displacement after 100ms
    let step1 = (vy - 0.08) * 0.98;
    let step2 = (step1 - 0.08) * 0.98;
    y += step1 + step2;
    t += 100;
    let v_apex = engine.check_movement(apex, "world", Location::new(10.5, y, 0.5, 0.0, 0.0, false), &world, t, 7);
    assert!(v_apex.is_empty(), "1.17+ 2-tick summed apex false-flagged Fly: {:?}", v_apex);

    // KB arrival tick: even if kb_grace_ticks was 0 when KB arrives and gets popped, arrival tick is kb_exempt
    let kbp = setup_player(&engine, Location::new(15.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(kbp, 1.8, 0.9, 0.0);
    engine.players.get(&kbp).unwrap().lock().kb_grace_ticks = 0; // simulate late KB arrival after grace drained
    let v_kb = engine.check_movement(kbp, "world", Location::new(17.3, 64.9, 0.5, 0.0, 0.0, false), &world, 50, 1);
    assert!(v_kb.is_empty(), "KB arrival tick false-flagged Fly/Speed/Step: {:?}", v_kb);
    assert!(engine.players.get(&kbp).unwrap().lock().kb_grace_ticks >= 15, "KB consumption must refresh dynamic kb_grace_ticks");
}

#[test]
fn speed_landing_carryover_water_decay_ice_air_sneak_edge_and_strict_tp() {
    let mut blocks = StdMap::new();
    for x in 10..=20 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 0));
    }
    for z in 0..=2 {
        blocks.insert(BlockPos::new(30, 63, z), BlockState::new(block::ICE, 0));
    }
    blocks.insert(BlockPos::new(40, 64, 1), BlockState::new(block::WEB, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Sprint-jump landing 0.91 friction carryover + immediate sprint-jump chain
    let chainer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(chainer, true);
    let mut z = 0.5;
    let mut y = 64.0;
    let mut vy = 0.42;
    let mut vz = 0.61;
    let mut t = 0u64;
    let mut tick = 0u64;
    for idx in 0..11u64 {
        tick += 1;
        t += 50;
        y += vy;
        z += vz;
        let on_g = y <= 64.0;
        if on_g {
            y = 64.0;
        }
        let v = engine.check_movement(chainer, "world", Location::new(0.5, y, z, 0.0, 0.0, on_g), &world, t, tick);
        assert!(v.is_empty(), "parabola tick {tick} false-flagged: {:?}", v);
        vy = (vy - 0.08) * 0.98;
        vz = vz * (if idx == 0 { 0.546 } else { 0.91 }) + 0.026 * 0.98;
    }
    // Landing tick (!prev_supported && to_supported)
    tick += 1;
    t += 50;
    z += vz;
    let v_land = engine.check_movement(chainer, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &world, t, tick);
    assert!(v_land.is_empty(), "landing tick false-flagged: {:?}", v_land);
    // 1st tick after landing: exact 0.91 carryover allows vz * 0.91 + 0.1274 b/t!
    tick += 1;
    t += 50;
    let carry_dz = vz * 0.91 + 0.1274;
    z += carry_dz;
    let v_carry = engine.check_movement(chainer, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &world, t, tick);
    assert!(v_carry.is_empty(), "post-landing 0.91 carryover false-flagged Speed: {:?}", v_carry);

    // Steady flat-ground Speed cheat (0.42 b/t) MUST still flag strictly
    let flat_cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut flat_flagged = false;
    for i in 1..=8u64 {
        let v = engine.check_movement(flat_cheater, "world", Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.42, 0.0, 0.0, true), &world, i * 50, i);
        if v.iter().any(|x| x.check == CheckType::Speed) {
            flat_flagged = true;
        }
    }
    assert!(flat_flagged, "flat-ground 0.42 b/t Speed cheat must still be caught strictly");

    // 2. Water entry exponential drag decay (ticks 1-4 after sprint-jumping into water)
    let swimmer = setup_player(&engine, Location::new(6.5, 64.0, 0.5, -90.0, 0.0, true));
    engine.set_player_sprinting(swimmer, true);
    let mut sx = 6.5_f64;
    let mut sy = 64.0_f64;
    let mut svx = 0.61_f64;
    let mut svy = 0.42_f64;
    let mut stick = 0u64;
    for idx in 0..12u64 {
        stick += 1;
        sx += svx;
        sy += svy;
        let v = engine.check_movement(
            swimmer,
            "world",
            Location::new(sx, sy, 0.5, -90.0, 0.0, false),
            &world,
            stick * 50,
            stick,
        );
        assert!(v.is_empty(), "water jump tick {stick} false-flagged: {:?}", v);
        svy = (svy - 0.08) * 0.98;
        svx = svx * (if idx == 0 { 0.546 } else { 0.91 }) + 0.026 * 0.98;
    }
    assert!(sx > 10.0 && sy < 64.0);
    // Ticks 0..4 inside water: exact vanilla 0.8 horizontal drag & water gravity (floor y=63.0)
    // First in-water tick carries end-of-air velocity (`svx` already multiplied by 0.91 + 0.026*0.98;
    // swap the last air accel for water `0.02*0.98` and apply water drag thereafter).
    svx = (svx - 0.026 * 0.98) + 0.02 * 0.98;
    for i in 0..4u64 {
        stick += 1;
        sx += svx;
        let next_y = sy + svy;
        let hit_floor = next_y <= 63.0;
        sy = next_y.max(63.0);
        let v = engine.check_movement(
            swimmer,
            "world",
            Location::new(sx, sy, 0.5, -90.0, 0.0, hit_floor),
            &world,
            stick * 50,
            stick,
        );
        assert!(v.is_empty(), "water entry drag tick {i} false-flagged: {:?}", v);
        svx = svx * 0.8 + 0.02 * 0.98;
        svy = if hit_floor { -0.02 } else { svy * 0.8 - 0.02 };
    }

    // 3. Ice air momentum persists across full 11-tick jump off ice (exact 0.98*0.91 -> 0.91 air drag)
    let ice_p = setup_player(&engine, Location::new(30.5, 64.0, 1.5, 0.0, 0.0, true));
    engine.set_player_sprinting(ice_p, true);
    let mut iz = 1.5;
    let mut iy = 64.0;
    let mut ivy = 0.42;
    let mut ivz = 0.90;
    for tick in 1..=10u64 {
        iy += ivy;
        iz += ivz; // past ice at z=2, still airborne with ice momentum!
        let v = engine.check_movement(ice_p, "world", Location::new(30.5, iy, iz, 0.0, 0.0, false), &world, tick * 50, tick);
        assert!(v.is_empty(), "ice air momentum tick {tick} false-flagged: {:?}", v);
        ivy = (ivy - 0.08) * 0.98;
        ivz = ivz * (if tick == 1 { 0.98 * 0.91 } else { 0.91 }) + 0.026 * 0.98;
    }

    // 4. Mid-air Shift edge-catch does NOT enforce 0.18 sneak cap on landing tick
    let edge = setup_player(&engine, Location::new(0.5, 68.0, 0.5, 0.0, 0.0, false));
    engine.set_player_sneaking(edge, true);
    let mut ey = 68.0_f64;
    let mut evy = 0.0_f64;
    let mut ez = 0.5_f64;
    let mut evz = 0.28_f64;
    for tick in 1..=8u64 {
        evy = (evy - 0.08) * 0.98;
        ey = (ey + evy).max(64.0);
        ez += evz;
        let on_g = ey <= 64.0;
        let v = engine.check_movement(edge, "world", Location::new(0.5, ey, ez, 0.0, 0.0, on_g), &world, tick * 50, tick);
        assert!(v.is_empty(), "mid-air Shift edge-catch tick {tick} false-flagged: {:?}", v);
        if on_g {
            break;
        }
        evz = evz * 0.91 + 0.02 * 0.98 * 0.3;
    }

    // 5. Cobweb entry tick (prev not in web -> to in web at 0.28) must NOT flag Speed
    let web_e = setup_player(&engine, Location::new(40.5, 64.0, 0.6, 0.0, 0.0, true));
    let v_web = engine.check_movement(web_e, "world", Location::new(40.5, 64.0, 0.88, 0.0, 0.0, true), &world, 50, 1);
    assert!(v_web.is_empty(), "cobweb entry tick false-flagged Speed: {:?}", v_web);
}

#[test]
fn step_jitter_staircase_and_split_step_onto_solid_wall() {
    let mut blocks = StdMap::new();
    // Ascending +Z oak stairs (meta = 2)
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::OAK_STAIRS, 2));
    blocks.insert(BlockPos::new(0, 65, 2), BlockState::new(block::OAK_STAIRS, 2));
    blocks.insert(BlockPos::new(5, 64, 1), BlockState::new(block::STONE, 0)); // 1-block solid wall
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Legitimate staircase with 5ms wall-clock jitter must NOT flag Step
    let stair_p = setup_player(&engine, Location::new(0.5, 64.0, 0.65, 0.0, 0.0, true));
    let steps = [
        (64.5, 0.90, 100u64),
        (65.0, 1.35, 105),
        (65.5, 1.85, 110),
        (66.0, 2.35, 115),
    ];
    for (i, (y, z, ts)) in steps.iter().enumerate() {
        let v = engine.check_movement(stair_p, "world", Location::new(0.5, *y, *z, 0.0, 0.0, true), &world, *ts, (i as u64) + 1);
        assert!(v.iter().all(|x| x.check != CheckType::Step), "jittery staircase step {i} false-flagged Step: {:?}", v);
    }

    // Split-step cheat (+0.54, +0.46) climbing a real 1-block solid stone wall MUST flag Step
    let split_p = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    let s1 = engine.check_movement(split_p, "world", Location::new(5.5, 64.54, 0.65, 0.0, 0.0, true), &world, 50, 1);
    let s2 = engine.check_movement(split_p, "world", Location::new(5.5, 65.0, 1.2, 0.0, 0.0, true), &world, 100, 2);
    assert!(
        s1.iter().chain(s2.iter()).any(|x| x.check == CheckType::Step),
        "split-step cheat onto 1-block solid stone wall must trigger Step"
    );
}

#[test]
fn nofall_ceiling_jump_single_tick_ghost_and_two_tick_cheat() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 66, 0), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Holding Space under 2-block ceiling (on_ground=false, horiz=0) must NOT flag NoFall
    let roof_j = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    for i in 1..=12u64 {
        let v = engine.check_movement(roof_j, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false), &world, i * 50, i);
        assert!(v.iter().all(|x| x.check != CheckType::NoFall), "holding Space under ceiling false-flagged NoFall: {:?}", v);
    }

    // Single-tick spleefed landing (dy=-0.6, on_ground=true for 1 tick) must NOT flag NoFall
    let spleef = setup_player(&engine, Location::new(5.5, 80.0, 0.5, 0.0, 0.0, false));
    let mut y = 80.0;
    let mut vy = 0.0;
    for i in 1..=3u64 {
        vy = (vy - 0.08) * 0.98;
        y += vy;
        assert!(engine.check_movement(spleef, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, false), &world, i * 50, i).is_empty());
    }
    let v_one = engine.check_movement(spleef, "world", Location::new(5.5, y - 0.6, 0.5, 0.0, 0.0, true), &world, 200, 4);
    assert!(v_one.iter().all(|x| x.check != CheckType::NoFall), "single-tick spleef false-flagged NoFall: {:?}", v_one);

    // Second consecutive spoofed on_ground=true mid-air tick MUST flag NoFall
    let v_two = engine.check_movement(spleef, "world", Location::new(5.5, y - 1.2, 0.5, 0.0, 0.0, true), &world, 250, 5);
    assert!(v_two.iter().any(|x| x.check == CheckType::NoFall), "2-tick NoFall must trigger immediately on tick 2");
}

#[test]
fn phase_axis_separated_corner_114_auto_crouch_113_swim_and_extended_piston() {
    let mut blocks = StdMap::new();
    // Pillar at (1, 64..=65, 0)
    blocks.insert(BlockPos::new(1, 64, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(1, 65, 0), BlockState::new(block::STONE, 0));
    // Solid wall at x=10, y=64..=66, z=-1..=1
    for z in -1..=1 {
        for y in 64..=66 {
            blocks.insert(BlockPos::new(10, y, z), BlockState::new(block::STONE, 0));
        }
    }
    // 1.5-block tunnel at x=20: bottom slab at y=63 (top 63.5) + stone ceiling at y=65
    blocks.insert(BlockPos::new(20, 63, 0), BlockState::new(block::STONE_SLAB, 0));
    blocks.insert(BlockPos::new(20, 63, 1), BlockState::new(block::STONE_SLAB, 0));
    blocks.insert(BlockPos::new(20, 65, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(20, 65, 1), BlockState::new(block::STONE, 0));
    // 1-block swim tunnel at x=30: water at y=64 + stone ceiling at y=65
    blocks.insert(BlockPos::new(30, 64, 0), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(30, 64, 1), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(30, 65, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(30, 65, 1), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Extended piston is NOT a full cube; retracted piston IS a full cube
    assert!(!is_full_cube(&world, BlockState::new(block::PISTON, 0x08)));
    assert!(!is_full_cube(&world, BlockState::new(block::STICKY_PISTON, 0x09)));
    assert!(is_full_cube(&world, BlockState::new(block::PISTON, 0x00)));

    // Diagonal corner turn around pillar (0.5,64,0.5) -> (1.5,64,1.5): straight line clips corner, Z->X->Y is clear
    let corner = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(corner, 1.0, 0.0, 1.0); // allow horizontal speed so we isolate Phase
    let v_corner = engine.check_movement(corner, "world", Location::new(1.5, 64.0, 1.5, 0.0, 0.0, true), &world, 50, 1);
    assert!(v_corner.iter().all(|x| x.check != CheckType::Phase), "axis-separated corner turn false-flagged Phase: {:?}", v_corner);

    // Tunneling straight through 1-block wall at x=10 (9.5 -> 11.5) fails ALL paths and MUST flag Phase
    let tunneler = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_wall = engine.check_movement(tunneler, "world", Location::new(11.5, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
    assert!(v_wall.iter().any(|x| x.check == CheckType::Phase), "tunneling through solid wall must flag Phase");

    // 1.14+ auto-crouch in 1.5-block tunnel WITHOUT sneaking=true must NOT flag Phase
    let ac = setup_player(&engine, Location::new(20.5, 63.5, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(ac, 769);
    let v_ac = engine.check_movement(ac, "world", Location::new(20.5, 63.5, 0.8, 0.0, 0.0, true), &world, 50, 1);
    assert!(v_ac.iter().all(|x| x.check != CheckType::Phase), "1.14+ auto-crouch false-flagged Phase: {:?}", v_ac);

    // 1.13+ sprint-swimming in 1-block water tunnel must NOT flag Phase
    let swim = setup_player(&engine, Location::new(30.5, 64.0, 0.5, 0.0, 0.0, false));
    engine.set_player_protocol(swim, 769);
    let v_swim = engine.check_movement(swim, "world", Location::new(30.5, 64.0, 0.8, 0.0, 0.0, false), &world, 50, 1);
    assert!(v_swim.iter().all(|x| x.check != CheckType::Phase), "1.13+ swim tunnel false-flagged Phase: {:?}", v_swim);

    // Huge coordinate jump must terminate instantaneously (steps capped to <=64)
    assert!(!check_phase("world", &Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false), &Location::new(1_000_000.5, 70.0, 0.5, 0.0, 0.0, false), false, 47, false, &world));
}

#[test]
fn velocity_counter_accel_hit_slowdown_wall_latch_and_strict_antikb() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(1, 64, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(1, 65, 0), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Legit PvP jump-reset (dy=0.42, horizontal counter-reduced to 0.05) must NOT flag Velocity
    let jr = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(jr, 0.40, 0.36, 0.0);
    for i in 1..=8u64 {
        let v = engine.check_movement(
            jr,
            "world",
            Location::new(5.55, if i == 1 { 64.42 } else { 64.0 }, 0.5, 0.0, 0.0, i > 1),
            &world,
            i * 50,
            i,
        );
        assert!(v.iter().all(|x| x.check != CheckType::Velocity), "legit jump-reset false-flagged Velocity: {:?}", v);
    }

    // 2. Wall-blocked KB latched on tick 1 even if player sidesteps on tick 2
    let walled = setup_player(&engine, Location::new(0.65, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(walled, 0.80, 0.36, 0.0); // pushed +X into wall at x=1
    for i in 1..=8u64 {
        let v = engine.check_movement(
            walled,
            "world",
            Location::new(0.65, if i == 1 { 64.36 } else { 64.0 }, 0.5 + (i as f64) * 0.1, 0.0, 0.0, i > 1),
            &world,
            i * 50,
            i,
        );
        assert!(v.iter().all(|x| x.check != CheckType::Velocity), "wall-blocked KB false-flagged Velocity: {:?}", v);
    }

    // 3. Strong horizontal AntiKB (vx=1.2, dy taken, dx=0.0 in open air) MUST flag Velocity
    let h_cheat = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(h_cheat, 1.2, 0.36, 0.0);
    let mut h_flagged = false;
    for i in 1..=14u64 {
        let v = engine.check_movement(
            h_cheat,
            "world",
            Location::new(10.5, if i == 1 { 64.36 } else { 64.0 }, 0.5, 0.0, 0.0, i > 1),
            &world,
            i * 50,
            i,
        );
        if v.iter().any(|x| x.check == CheckType::Velocity) {
            h_flagged = true;
        }
    }
    assert!(h_flagged, "strong horizontal AntiKB must flag Velocity");
}

#[test]
fn reach_prev_before_window_velocity_pred_and_custom_entity_aabb() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1. aabbs_in_window includes immediately preceding sample before min_ts
    let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let victim = setup_player(&engine, Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true));
    engine.check_movement(victim, "world", Location::new(0.5, 64.0, 3.0, 0.0, 0.0, true), &world, 100, 2);
    engine.check_movement(victim, "world", Location::new(0.5, 64.0, 4.8, 0.0, 0.0, true), &world, 600, 12);
    let v_prev = engine.check_attack(attacker, Some(victim), EntityId(2), Location::new(0.5, 64.0, 4.8, 0.0, 0.0, true), &world, 650, 13);
    assert!(v_prev.iter().all(|x| x.check != CheckType::Reach), "prev-before-window sample should prevent Reach FP: {:?}", v_prev);

    // 2. Forward sprint-chase attack (UseEntity before PlayerPosition, velocity +0.28 +Z)
    let chaser = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(chaser, "world", Location::new(0.5, 64.0, 0.78, 0.0, 0.0, true), &world, 50, 1).is_empty());
    // Victim at z=4.55: from loc (0.78) expanded box edge is 4.15 -> dist=3.37 > 3.20,
    // but from 1-tick predicted loc (1.06) dist=3.09 <= 3.20 (legit!)
    let v_chase = engine.check_attack(chaser, None, EntityId(5), Location::new(0.5, 64.0, 4.55, 0.0, 0.0, true), &world, 55, 1);
    assert!(v_chase.iter().all(|x| x.check != CheckType::Reach), "forward sprint-chase false-flagged Reach: {:?}", v_chase);

    // 3. Custom Iron Golem AABB (width 1.4, height 2.7) via check_attack_with_aabb
    let golem_loc = Location::new(0.5, 64.0, 4.3, 0.0, 0.0, true);
    let golem_aabb = Aabb::new(0.5 - 0.7, 64.0, 4.3 - 0.7, 0.5 + 0.7, 66.7, 4.3 + 0.7);
    let v_golem = engine.check_attack_with_aabb(attacker, None, EntityId(99), golem_loc, Some(golem_aabb), &world, 700, 14);
    assert!(v_golem.is_empty(), "Iron Golem large AABB false-flagged Reach/KillAura: {:?}", v_golem);
}

#[test]
fn killaura_close_range_ray_fov_snap_reset_and_client_tick_multiaura() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1. Close-range melee where attacker eye is inside victim's expanded AABB (old 90° bug!)
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_close = engine.check_attack(p, None, EntityId(10), Location::new(0.5, 64.0, 1.0, 0.0, 0.0, true), &world, 100, 2);
    assert!(v_close.iter().all(|x| x.check != CheckType::KillAura), "close-range overlapping AABB false-flagged KillAura FOV: {:?}", v_close);

    // 2. Legit 90° turn onto target + 4 steady clicks must NOT trigger KillAura Snap
    let turner = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true));
    assert!(engine.check_movement(turner, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1).is_empty());
    for i in 0..4u64 {
        let v = engine.check_attack(turner, None, EntityId(20), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 60 + i * 50, 2 + i);
        assert!(v.iter().all(|x| x.check != CheckType::KillAura), "steady clicks after 1 legit turn false-flagged Snap at i={i}: {:?}", v);
    }

    // 3. TCP burst coalescing (Attack A -> Move -> Attack B in SAME server tick): ZERO MultiAura FP
    let burst = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 100, 2).is_empty());
    assert!(engine.check_attack(burst, None, EntityId(30), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 105, 5).is_empty());
    assert!(engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 106, 5).is_empty());
    let v_burst = engine.check_attack(burst, None, EntityId(31), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 107, 5);
    assert!(v_burst.iter().all(|x| x.check != CheckType::KillAura), "TCP burst with movement packet between attacks false-flagged MultiAura: {:?}", v_burst);

    // 4. True MultiAura (2 separated entities with ZERO movement packets between them) MUST flag
    let ma = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut ma_flagged = false;
    for round in 0..3u64 {
        let base_t = 100 + round * 100;
        let move_tick = 2 + round * 2;
        let atk_tick = move_tick + 1;
        assert!(engine.check_movement(ma, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, base_t, move_tick).is_empty());
        let _ = engine.check_attack(ma, None, EntityId(40), Location::new(-0.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t + 10, atk_tick);
        let v_ma = engine.check_attack(ma, None, EntityId(41), Location::new(1.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t + 20, atk_tick);
        if v_ma.iter().any(|x| x.check == CheckType::KillAura) {
            ma_flagged = true;
        }
    }
    assert!(ma_flagged, "real MultiAura across separated entities must trigger");
}

#[test]
fn autoclicker_tick_quantization_butterfly_and_tcp_burst() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let victim = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);

    // 1. 1.8.9 client-tick-quantized human clicking (exact 100ms for 25 clicks): ZERO FP
    let quant = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    for i in 1..=25u64 {
        let v = engine.check_attack(quant, None, EntityId(5), victim, &world, 1000 + i * 100, i * 2);
        assert!(v.iter().all(|x| x.check != CheckType::AutoClicker), "50ms-quantized human clicking false-flagged at i={i}: {:?}", v);
    }

    // 2. Butterfly double-clicking (10ms, 90ms alternating): ZERO FP (dt < 30ms NOT dropped!)
    let bfly = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut ts = 1000u64;
    for i in 0..30u64 {
        ts += if i % 2 == 0 { 10 } else { 90 };
        let v = engine.check_attack(bfly, None, EntityId(6), victim, &world, ts, i + 1);
        assert!(v.iter().all(|x| x.check != CheckType::AutoClicker), "butterfly clicking false-flagged at i={i}: {:?}", v);
    }

    // 3. TCP burst delivering 15 CPS over 20 client ticks in compressed wall time: ZERO FP
    let burst = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut wall = 2000u64;
    for tick in 1..=25u64 {
        wall += 15; // compressed arrival wall-clock time
        let _ = engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, wall, tick);
        if tick % 4 != 0 {
            // 15 clicks per 20 client ticks
            let v = engine.check_attack(burst, None, EntityId(7), victim, &world, wall + 1, tick);
            assert!(v.iter().all(|x| x.check != CheckType::AutoClicker), "TCP burst 15 client-CPS false-flagged at tick={tick}: {:?}", v);
        }
    }
}

#[test]
fn scaffold_replacing_in_place_velocity_edge_and_face_aabb_reach() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::TALLGRASS, 1));
    blocks.insert(BlockPos::new(2, 64, 1), BlockState::new(block::WEB, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Replacing tallgrass in-place skips synthetic face_side rejection
    let rep = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 45.0, true));
    let v_rep = engine.check_block_place_ext(rep, "world", BlockPos::new(0, 64, 1), Direction::Up.to_u8(), true, &world, 100);
    assert!(v_rep.is_empty(), "replacing_in_place tallgrass false-flagged Scaffold: {:?}", v_rep);

    // 2. Placing against WEB is allowed (not AirPlace)
    assert!(is_placeable_against(&world, BlockState::new(block::WEB, 0)));
    assert!(is_placeable_against(&world, BlockState::new(block::REDSTONE_WIRE, 0)));
    assert!(is_placeable_against(&world, BlockState::new(block::CARROTS, 0)));

    // 3. Reach-place cheat beyond 5.8 blocks from face AABB MUST flag Scaffold
    let far = setup_player(&engine, Location::new(0.5, 64.0, -7.0, 0.0, 0.0, true));
    let v_far = engine.check_block_place(far, "world", BlockPos::new(0, 63, 1), Direction::South.to_u8(), &world, 100);
    assert!(v_far.iter().any(|x| x.check == CheckType::Scaffold), "remote block placement >5.8 must flag Scaffold");
}

#[test]
fn fastbreak_tool_exact_bedfucker_los_continuity_and_26_1_stab() {
    let mut blocks = StdMap::new();
    let wool = BlockPos::new(0, 64, 1);
    let stone = BlockPos::new(1, 64, 1);
    let obs = BlockPos::new(2, 64, 1);
    let bed = BlockPos::new(5, 64, 2);
    blocks.insert(wool, BlockState::new(block::WOOL, 0));
    blocks.insert(stone, BlockState::new(block::STONE, 0));
    blocks.insert(obs, BlockState::new(block::OBSIDIAN, 0));
    blocks.insert(bed, BlockState::new(block::BED, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Exact tool speed math: Shears+Eff V on Wool = 0ms, Gold Pick+Eff V+Haste I on Stone = 0ms
    assert_eq!(expected_break_time_ms(block::WOOL, Some(359), 5, 0, 0), 0);
    assert_eq!(expected_break_time_ms(block::STONE, Some(285), 5, 1, 0), 0);
    assert!(expected_break_time_ms(block::WOOL, Some(0), 0, 0, 0) >= 800);
    assert!(expected_break_time_ms(block::OBSIDIAN, Some(257), 0, 0, 0) >= 20_000);

    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    // Bare-hand FastBreak on Wool in 150ms MUST flag via check_dig_with_tool
    assert!(engine.check_dig_with_tool(p, "world", wool, dig_status::START, 2, Some(0), 0, &world, 1000, 20).is_empty());
    let v_hand = engine.check_dig_with_tool(p, "world", wool, dig_status::FINISH, 2, Some(0), 0, &world, 1150, 23);
    assert!(v_hand.iter().any(|x| x.check == CheckType::FastBreak), "bare-hand 150ms wool FastBreak must flag");

    // Shears + Eff V on Wool in 0ms MUST pass cleanly
    assert!(engine.check_dig_with_tool(p, "world", wool, dig_status::START, 2, Some(359), 5, &world, 1500, 30).is_empty());
    assert!(engine.check_dig_with_tool(p, "world", wool, dig_status::FINISH, 2, Some(359), 5, &world, 1500, 30).is_empty());

    // 2. BedFucker START->FINISH LOS continuity (defender encases bed mid-break -> ZERO FP)
    let wall_placed = std::sync::atomic::AtomicBool::new(false);
    let dyn_bed_world = ClosureBlockLookup(|_w: &str, pos: BlockPos| {
        if pos.y <= 63 {
            return BlockState::new(block::STONE, 0);
        }
        if pos == bed {
            return BlockState::new(block::BED, 0);
        }
        if wall_placed.load(Ordering::Relaxed)
            && (4..=6).contains(&pos.x)
            && (64..=65).contains(&pos.y)
            && (1..=3).contains(&pos.z)
        {
            return BlockState::new(block::WOOL, 0);
        }
        BlockState::AIR
    });
    let breaker = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    assert!(engine.check_dig(breaker, "world", bed, dig_status::START, 2, &dyn_bed_world, 2000, 40).is_empty());
    wall_placed.store(true, Ordering::Relaxed); // defender places wool over peephole!
    let v_cont = engine.check_dig(breaker, "world", bed, dig_status::FINISH, 2, &dyn_bed_world, 2300, 46);
    assert!(v_cont.is_empty(), "defender covering peephole mid-break false-flagged BedFucker: {:?}", v_cont);

    // Skipping START and sending raw FINISH on encased bed MUST flag BedFucker
    let cheater = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    let v_skip = engine.check_dig(cheater, "world", bed, dig_status::FINISH, 2, &dyn_bed_world, 2500, 50);
    assert!(v_skip.iter().any(|x| x.check == CheckType::BedFucker), "encased bed FINISH without verified START must flag BedFucker");

    // 3. MC 26.1+ (protocol >= 774) dig_status::STAB allowed cleanly, flagged on 1.8.9 (47)
    let p261 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p261, 774);
    assert!(engine.check_dig(p261, "world", BlockPos::new(0, 0, 0), dig_status::STAB, 0, &world, 100, 2).is_empty());
    let p18 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p18, 47);
    assert!(engine.check_dig(p18, "world", BlockPos::new(0, 0, 0), dig_status::STAB, 0, &world, 100, 2).iter().any(|x| x.check == CheckType::BadPackets));
}

#[test]
fn protocol_1_9_stationary_killaura_autoclicker_and_fastbreak_zero_fp() {
    let mut blocks = StdMap::new();
    for x in 0..=4 {
        blocks.insert(BlockPos::new(x, 64, 1), BlockState::new(block::WOOL, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. 1.9+ stationary KillAura MultiAura: after walking (has_received_movement=true),
    //    stopping movement and attacking two separated entities 60ms apart must NOT flag MultiAura!
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p, 769);
    assert!(engine
        .check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 20)
        .is_empty());
    assert!(engine
        .check_attack(p, None, EntityId(10), Location::new(-0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 1020, 20)
        .is_empty());
    let v_sep_60ms = engine.check_attack(
        p,
        None,
        EntityId(11),
        Location::new(1.5, 64.0, 2.5, 0.0, 0.0, true),
        &world,
        1080, // 60ms >= 45ms later without movement packet
        22,
    );
    assert!(
        v_sep_60ms.iter().all(|v| v.check != CheckType::KillAura),
        "1.9+ stationary attacks 60ms apart false-flagged MultiAura: {:?}",
        v_sep_60ms
    );

    // Butterfly double-click (<20ms) on two OVERLAPPING entities must NOT flag MultiAura
    let v_overlap = engine.check_attack(
        p,
        None,
        EntityId(12),
        Location::new(1.55, 64.0, 2.5, 0.0, 0.0, true),
        &world,
        1090, // 10ms later on overlapping hitbox
        22,
    );
    assert!(
        v_overlap.iter().all(|v| v.check != CheckType::KillAura),
        "butterfly double-click on overlapping hitboxes false-flagged MultiAura: {:?}",
        v_overlap
    );

    // 2. 1.9+ sparse-movement AutoClicker: 13 CPS player sending look packet every 200ms
    //    must NEVER be counted as 24+ CPS across a >1150ms sparse client_tick window!
    let ac_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(ac_p, 769);
    let victim = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);
    let mut ts = 2000u64;
    for i in 0..45u64 {
        // Send sparse look packet every 200ms (still keeps movement_active=true!)
        if i % 3 == 0 {
            let _ = engine.check_movement_with_pos_flag(
                ac_p,
                "world",
                Location::new(0.5, 64.0, 0.5, (i % 3) as f32 * 0.5, 0.0, true),
                &world,
                ts,
                i,
                false,
            );
        }
        ts += if i % 2 == 0 { 70 } else { 84 }; // ~13 CPS with natural jitter
        let v = engine.check_attack(ac_p, None, EntityId(50), victim, &world, ts, i);
        assert!(
            v.iter().all(|x| x.check != CheckType::AutoClicker),
            "1.9+ stationary 13 CPS false-flagged AutoClicker at i={i}: {:?}",
            v
        );
    }

    // 50ms tick-quantized human clicking past 40 samples (50 clicks at exact 100ms) stays immune
    let quant45 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    for i in 1..=50u64 {
        let v = engine.check_attack(quant45, None, EntityId(51), victim, &world, 1000 + i * 100, i * 2);
        assert!(
            v.iter().all(|x| x.check != CheckType::AutoClicker),
            "50ms tick-quantized clicking past 40 samples false-flagged at i={i}: {:?}",
            v
        );
    }

    // Synthetic steady non-50ms autoclicker (77ms interval) MUST still flag
    let bot77 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut bot77_flagged = false;
    for i in 1..=30u64 {
        let v = engine.check_attack(bot77, None, EntityId(52), victim, &world, 1000 + i * 77, i);
        if v.iter().any(|x| x.check == CheckType::AutoClicker) {
            bot77_flagged = true;
        }
    }
    assert!(bot77_flagged, "synthetic 77ms steady autoclicker must still trigger AutoClicker");

    // 3. 1.9+ stationary FastBreak: breaking 4 wool blocks with Shears+Eff V spaced 55ms apart
    //    without intervening movement packets must NOT share one client_tick_counter!
    let digger = setup_player(&engine, Location::new(2.0, 64.0, 0.0, 0.0, 0.0, true));
    engine.set_player_protocol(digger, 769);
    let _ = engine.check_movement(digger, "world", Location::new(2.0, 64.0, 0.0, 0.0, 0.0, true), &world, 5000, 100);
    for x in 0..=3 {
        let t_start = 5050 + (x as u64) * 55;
        let pos = BlockPos::new(x, 64, 1);
        assert!(engine
            .check_dig_with_tool(digger, "world", pos, dig_status::START, 2, Some(359), 5, &world, t_start, 101 + x as u64)
            .is_empty());
        let v_fin = engine.check_dig_with_tool(
            digger,
            "world",
            pos,
            dig_status::FINISH,
            2,
            Some(359),
            5,
            &world,
            t_start,
            101 + x as u64,
        );
        assert!(
            v_fin.is_empty(),
            "1.9+ stationary multi-wool break false-flagged FastBreak at x={x}: {:?}",
            v_fin
        );
    }
}

#[test]
fn recent_placed_block_phase_grace_and_shallow_buffer_vs_deep_tunnel() {
    let mut blocks = StdMap::new();
    // Pop-Up Tower / enemy wall-off blocks at x=2, y=64..=65, z=0
    let wall_lo = BlockPos::new(2, 64, 0);
    let wall_hi = BlockPos::new(2, 65, 0);
    blocks.insert(wall_lo, BlockState::new(block::WOOL, 0));
    blocks.insert(wall_hi, BlockState::new(block::WOOL, 0));
    // Old pre-existing stone wall at x=10, y=64..=65, z=0
    blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(10, 65, 0), BlockState::new(block::STONE, 0));
    // Support block for check_block_place auto-recording at (20, 63, 0)
    blocks.insert(BlockPos::new(20, 64, 0), BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Pop-Up Tower / Bridge Egg / enemy wall-off recorded via record_recent_block_places:
    //    moving through those freshly placed blocks within eff_ping + 300ms must NOT flag Phase!
    let p = setup_player(&engine, Location::new(1.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(p, 120);
    assert!(engine
        .check_movement(p, "world", Location::new(1.6, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 20)
        .is_empty());
    engine.record_recent_block_places("world", &[wall_lo, wall_hi]);
    let v_recent = engine.check_movement(
        p,
        "world",
        Location::new(2.2, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        1150, // 150ms <= 120 + 300ms
        23,
    );
    assert!(
        v_recent.iter().all(|v| v.check != CheckType::Phase),
        "recently placed Pop-Up Tower / wall-off false-flagged Phase: {:?}",
        v_recent
    );

    // Auto-recording via check_block_place also protects against Phase on the next tick
    let bridger = setup_player(&engine, Location::new(19.5, 64.0, 0.5, -90.0, 45.0, true));
    assert!(engine
        .check_block_place(bridger, "world", BlockPos::new(20, 64, 0), Direction::Up.to_u8(), &world, 1200)
        .is_empty());
    let v_self_place = engine.check_movement(
        bridger,
        "world",
        Location::new(20.2, 64.0, 0.5, -90.0, 45.0, true),
        &world,
        1250,
        25,
    );
    assert!(
        v_self_place.iter().all(|v| v.check != CheckType::Phase),
        "self-placed block via check_block_place false-flagged Phase: {:?}",
        v_self_place
    );

    // 2. Shallow boundary clip (< 0.15 overlap) on old stone wall at x=10 gets 2-tick buffer,
    //    whereas deep wall clip (>= 0.15) triggers immediate 1-tick setback!
    //    Player aabb half-width is 0.24 -> at x=9.82, max_x=10.06 -> overlap=0.06 < 0.15.
    let clipper = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_shallow_1 = engine.check_movement(
        clipper,
        "world",
        Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        2000,
        40,
    );
    assert!(
        v_shallow_1.iter().all(|v| v.check != CheckType::Phase),
        "single-tick shallow <0.15 clip should be buffered: {:?}",
        v_shallow_1
    );

    // Deep clip straight into old wall (x=9.5 -> 10.5, overlap=0.48 >= 0.15): immediate 1-tick setback!
    let deep = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_deep = engine.check_movement(
        deep,
        "world",
        Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        2000,
        40,
    );
    assert!(
        v_deep.iter().any(|v| v.check == CheckType::Phase && v.setback_to.is_some()),
        "deep wall clip must trigger immediate 1-tick Phase setback"
    );
}

#[test]
fn fireball_jump_high_ping_kb_grace_jump_reset_and_movement_only_exempt() {
    let mut blocks = StdMap::new();
    // Corner pillar at (2, 64..=66, 0) to verify kb_exempt skips strict diagonal polyline Phase
    for y in 64..=66 {
        blocks.insert(BlockPos::new(2, y, 0), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. High-ping (350ms > 250ms) fireball jump: rtt_ticks added upfront to kb_grace_ticks,
    //    and skip_kb popping pending_knockbacks must NOT wipe kb_grace_ticks!
    let fb = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(fb, 350); // 7 RTT ticks added upfront
    engine.register_knockback_with_grace(fb, 1.8, 1.1, 0.6, 5);
    let initial_grace = engine.players.get(&fb).unwrap().lock().kb_grace_ticks;
    assert!(initial_grace >= 25, "expected upfront RTT + decay + extra grace, got {initial_grace}");

    // Tick 1: pre-arrival movement triggers skip_kb (high ping) and pops pending_knockbacks,
    //         but MUST preserve kb_grace_ticks for when the fireball launch arrives 7 ticks later!
    for tick in 1..=6u64 {
        engine.tick_decay(tick);
        let v = engine.check_movement(fb, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
        assert!(v.is_empty(), "pre-arrival tick {tick} false-flagged: {:?}", v);
    }
    assert!(
        engine.players.get(&fb).unwrap().lock().kb_grace_ticks >= 15,
        "skip_kb must not wipe kb_grace_ticks on high-ping player"
    );
    // Tick 7: high-speed fireball diagonal launch past corner pillar (0.5,64,0.5) -> (2.5,65.1,1.6)
    let v_arc = engine.check_movement(fb, "world", Location::new(2.5, 65.1, 1.6, 0.0, 0.0, false), &world, 350, 7);
    assert!(v_arc.is_empty(), "high-ping fireball jump arc false-flagged: {:?}", v_arc);

    // 2. Jump-Reset + Hit-Trade against Knockback Stick stays latched across the full KB window
    let jr = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine
        .check_attack(jr, None, EntityId(77), Location::new(10.5, 64.0, 2.5, 0.0, 0.0, true), &world, 1000, 20)
        .is_empty());
    engine.register_knockback(jr, 1.0, 0.40, 0.0); // Knockback Stick horizontal 1.0
    for i in 1..=8u64 {
        // Tick 1: Jump-Reset (dy=0.42 > 0.35) + hit slowdown reduces horiz to 0.14 on tick 1 only
        let x = 10.64;
        let y = if i == 1 { 64.42 } else { 64.0 };
        let v = engine.check_movement(jr, "world", Location::new(x, y, 0.5, 0.0, 0.0, i > 1), &world, 1000 + i * 50, 20 + i);
        assert!(
            v.iter().all(|e| e.check != CheckType::Velocity),
            "latched jump-reset + hit-trade vs KB stick false-flagged Velocity on tick {i}: {:?}",
            v
        );
    }

    // 3. grant_movement_exempt_ticks exempts Fly/Speed/Phase WITHOUT disabling Reach/KillAura,
    //    and revoking real flight grants dedicated flight_revoke_grace_ticks for in-flight PlayerAbilities!
    let mv = setup_player(&engine, Location::new(20.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.grant_movement_exempt_ticks(mv, 15);
    // High-speed movement during movement_exempt_ticks: clean!
    assert!(engine
        .check_movement(mv, "world", Location::new(20.5, 70.0, 0.5, 0.0, 0.0, false), &world, 50, 1)
        .is_empty());
    // Flight revocation grace: allow_flying true -> false forgives in-flight PlayerAbilities(flying=true)
    engine.set_player_flight(mv, true, true);
    engine.set_player_flight(mv, false, false);
    assert!(engine.check_flight_ability(mv, true).is_empty());
    // Blatant 5.0-block Reach cheat MUST STILL flag during grant_movement_exempt_ticks!
    let v_reach = engine.check_attack(
        mv,
        None,
        EntityId(88),
        Location::new(20.5, 70.0, 6.0, 0.0, 0.0, false),
        &world,
        100,
        2,
    );
    assert!(
        v_reach.iter().any(|v| v.check == CheckType::Reach),
        "grant_movement_exempt_ticks must NOT disable combat checks"
    );
}

#[test]
fn expiring_miner_fatigue_fastbreak_zero_fp_and_vanilla_instant_break_accuracy() {
    use crate::blocks::is_vanilla_instant_break;

    // 1. Hardness & strict vanilla instant-break accuracy (never misclassifies 2-tick blocks!)
    assert!((block_hardness(block::CARPET) - 0.1).abs() < 1e-9);
    assert!((block_hardness(block::SLIME) - 0.0).abs() < 1e-9);
    assert!((block_hardness(block::TNT) - 0.0).abs() < 1e-9);
    assert!(is_vanilla_instant_break(block::TNT, 0, 0, None, Some(3), false, true));
    assert!(is_vanilla_instant_break(block::SLIME, 0, 0, None, None, false, false));
    assert!(!is_vanilla_instant_break(block::BEDROCK, 278, 5, Some(1), None, true, false));
    assert!(!is_vanilla_instant_break(block::CARPET, 0, 0, None, None, true, false));
    // Shears + Eff IV on Wool: damage_per_tick = 22/24 = 0.9167 < 1.0 (2-tick block, NOT instant!)
    assert!(!is_vanilla_instant_break(block::WOOL, 359, 4, None, None, true, false));
    // Shears + Eff V on Wool: 31/24 >= 1.0 on ground -> instant; airborne (0.2x) -> NOT instant!
    assert!(is_vanilla_instant_break(block::WOOL, 359, 5, None, None, true, false));
    assert!(!is_vanilla_instant_break(block::WOOL, 359, 5, None, None, false, false));
    assert!(!is_vanilla_instant_break(block::WOOL, 359, 5, None, None, true, true));
    // Stone: Diamond Pick Eff V + Haste I (Some(0)) = 40.8/45 < 1.0 (2-tick!); Haste II (Some(1)) = 47.6/45 >= 1.0!
    assert!(!is_vanilla_instant_break(block::STONE, 278, 5, Some(0), None, true, false));
    assert!(is_vanilla_instant_break(block::STONE, 278, 5, Some(1), None, true, false));
    // Mining Fatigue I (Some(0)) blocks instant-break
    assert!(!is_vanilla_instant_break(block::STONE, 278, 5, Some(1), Some(0), true, false));

    // 2. Expiring Miner Fatigue mid-dig must NOT false-flag FastBreak
    let mut blocks = StdMap::new();
    let wool = BlockPos::new(0, 64, 1);
    blocks.insert(wool, BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    engine.on_player_ping(miner, 50);
    // Apply Mining Fatigue I for 4 ticks; wait until active_after_ms passes
    engine.apply_potion_effect(miner, 4, 0, 4);
    assert!(engine
        .check_dig_with_tool(miner, "world", wool, dig_status::START, 2, Some(359), 0, &world, 1000, 20)
        .is_empty());
    // Miner Fatigue expires mid-dig!
    for t in 21..=25 {
        engine.tick_decay(t);
    }
    // Shears (no Eff) on Wool without fatigue takes ~250ms (min_ms ~150ms); with fatigue would be ~800ms!
    let v_exp = engine.check_dig_with_tool(
        miner,
        "world",
        wool,
        dig_status::FINISH,
        2,
        Some(359),
        0,
        &world,
        1250,
        25,
    );
    assert!(
        v_exp.is_empty(),
        "expiring Miner Fatigue trap mid-dig false-flagged FastBreak: {:?}",
        v_exp
    );

    // 3. 60ms jitter tolerance on borderline break vs blatant <0.45 instant cancel
    // Bare-hand Wool: raw_ms = 1150, min_ms = 862. 810ms is within 60ms jitter -> clean!
    assert!(engine
        .check_dig_with_tool(miner, "world", wool, dig_status::START, 2, Some(0), 0, &world, 2000, 40)
        .is_empty());
    assert!(engine
        .check_dig_with_tool(miner, "world", wool, dig_status::FINISH, 2, Some(0), 0, &world, 2810, 56)
        .is_empty());
    // Blatant 200ms (< 0.45 ratio) bare-hand wool break: instant flag & cancel!
    assert!(engine
        .check_dig_with_tool(miner, "world", wool, dig_status::START, 2, Some(0), 0, &world, 3000, 60)
        .is_empty());
    let v_blatant = engine.check_dig_with_tool(
        miner,
        "world",
        wool,
        dig_status::FINISH,
        2,
        Some(0),
        0,
        &world,
        3200,
        64,
    );
    assert!(v_blatant.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled));
}

#[test]
fn protocol_117_right_click_bridging_timer_and_rate_limit_zero_fp() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1.17+ right-click bridging emitting up to 2 dup PosRot packets within 50ms of right-click
    // AND normal 62ms jittered tick intervals must produce ZERO Timer FPs!
    let bridger = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 180.0, 72.0, true));
    engine.set_player_protocol(bridger, 769);
    let mut t = 1000u64;
    for tick in 1..=40u64 {
        t += if tick % 3 == 0 { 62 } else { 50 }; // includes 62ms jitter ticks (<=68ms)
        let v1 = engine.check_movement(
            bridger,
            "world",
            Location::new(0.5, 64.0, 0.5, 180.0, 72.0, true),
            &world,
            t,
            tick,
        );
        assert!(v1.is_empty(), "1.17+ real tick {tick} false-flagged Timer: {:?}", v1);
        engine.record_right_click(bridger);
        // Two duplicate PosRot packets from double right-click interaction within same tick
        let v2 = engine.check_movement(
            bridger,
            "world",
            Location::new(0.5, 64.0, 0.5, 181.0, 72.0, true),
            &world,
            t + 5,
            tick,
        );
        let v3 = engine.check_movement(
            bridger,
            "world",
            Location::new(0.5, 64.0, 0.5, 182.0, 72.0, true),
            &world,
            t + 12,
            tick,
        );
        assert!(
            v2.is_empty() && v3.is_empty(),
            "1.17+ 2x right-click dup PosRot false-flagged Timer at tick={tick}: {:?} {:?}",
            v2,
            v3
        );
    }

    // 550ms realistic JVM GC pause catch-up absorbed by tightened 600ms pause credit (0 FP),
    // while a 2400ms / 30-packet Balance-Banking Blink burst MUST now flag Timer!
    let lag = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(lag, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
    let mut lt = 1550u64; // 550ms GC freeze
    assert!(engine.check_movement(lag, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, lt, 12).is_empty());
    for i in 0..10u64 {
        lt += 5;
        let v = engine.check_movement(lag, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, lt, 12 + i / 5);
        assert!(v.is_empty(), "550ms GC pause catch-up false-flagged Timer at i={i}: {:?}", v);
    }
    let blink_bank = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(blink_bank, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
    let mut bbt = 4000u64; // 3000ms idle banking attempt (60 queued ticks exceeds 1900ms idle pause cap)
    assert!(engine.check_movement(blink_bank, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, bbt, 61).is_empty());
    let mut banked_blink_flagged = false;
    for i in 0..60u64 {
        bbt += 5;
        let v = engine.check_movement(blink_bank, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, bbt, 61 + i / 5);
        if v.iter().any(|x| x.check == CheckType::Timer) {
            banked_blink_flagged = true;
        }
    }
    assert!(banked_blink_flagged, "3000ms balance-banking Blink burst must flag Timer");

    // Timer violations rate-limited to at most 1 per server tick
    let burst = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut bt = 1000u64;
    let _ = engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, bt, 1);
    let mut timer_flags_same_tick = 0usize;
    for _ in 0..25 {
        bt += 2;
        let v = engine.check_movement(burst, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, bt, 2);
        timer_flags_same_tick += v.iter().filter(|x| x.check == CheckType::Timer).count();
    }
    assert_eq!(timer_flags_same_tick, 1, "Timer must emit at most 1 violation per server tick");
}

#[test]
fn jump_v_mid_jump_potion_expiry_step_jump_and_1_9_apex_fly_zero_fp() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE_SLAB, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Jump V (amplifier 4 -> level 5) potion expires mid-jump: cleanly decelerating parabola
    //    with dy > 0.43 (e.g. 0.82 -> 0.72 -> 0.63 -> ...) must NOT flag Fly or Step!
    let jumper = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.apply_potion_effect(jumper, 8, 4, 20); // Jump V
    let mut y = 64.0;
    let mut vy = 0.42 + 5.0 * 0.10; // 0.92
    for tick in 1..=22u64 {
        y += vy;
        let on_g = y <= 64.0;
        if on_g {
            y = 64.0;
        }
        let v = engine.check_movement(jumper, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, on_g), &world, tick * 50, tick);
        assert!(v.is_empty(), "Jump V mid-jump expiry tick {tick} (vy={vy:.3}) false-flagged Fly/Step: {:?}", v);
        if tick == 1 {
            // Immediately strip jump boost right after takeoff so ticks 2..22 run with jump_amplifier=0!
            let entry = engine.players.get(&jumper).unwrap();
            let mut d = entry.lock();
            d.jump_amplifier = 0;
            d.jump_ticks = 0;
        }
        if on_g {
            break;
        }
        vy = (vy - 0.08) * 0.98;
    }

    // 2. Single-tick step-jump (dy=0.55 <= 0.60) off adjacent slab at (0, 64, 1) must NOT flag Fly
    let stepper = setup_player(&engine, Location::new(0.5, 64.0, 0.85, 0.0, 0.0, true));
    let v_sj = engine.check_movement(stepper, "world", Location::new(0.5, 64.55, 1.35, 0.0, 0.0, false), &world, 50, 1);
    assert!(v_sj.is_empty(), "step-jump off adjacent slab false-flagged Fly: {:?}", v_sj);

    // 3. 1.9+ (protocol 107) two-tick apex match with move_elapsed_ms=75ms must NOT flag Fly
    let apex19 = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(apex19, 107);
    let mut ay = 64.0;
    let mut avy = 0.42;
    let mut t = 0u64;
    for tick in 1..=5u64 {
        ay += avy;
        t += 50;
        assert!(engine.check_movement(apex19, "world", Location::new(10.5, ay, 0.5, 0.0, 0.0, false), &world, t, tick).is_empty());
        avy = (avy - 0.08) * 0.98;
    }
    let s1 = (avy - 0.08) * 0.98;
    let s2 = (s1 - 0.08) * 0.98;
    ay += s1 + s2;
    t += 75;
    let v_apex19 = engine.check_movement(apex19, "world", Location::new(10.5, ay, 0.5, 0.0, 0.0, false), &world, t, 7);
    assert!(v_apex19.is_empty(), "1.9+ two-tick apex match at 75ms false-flagged Fly: {:?}", v_apex19);
}

#[test]
fn anticheat_disabled_has_pending_teleport_false_and_partial_block_ground_support() {
    use crate::blocks::block_collision_top_y_for_protocol;

    // 1. Anticheat disabled: on_player_teleport must NOT set pending_teleport and
    //    has_pending_teleport must return false (fixes 1.8.9 teleport movement freeze)
    let disabled_cfg = AnticheatConfig {
        enabled: false,
        ..Default::default()
    };
    let disabled_engine = AnticheatEngine::new(disabled_cfg);
    let p = Uuid::new_v4();
    let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
    disabled_engine.on_player_join(p, "DisabledTester", "world", start, GameMode::Survival);
    disabled_engine.on_player_teleport(p, "world", Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true));
    assert!(
        !disabled_engine.has_pending_teleport(p),
        "anticheat-disabled engine must never leave pending_teleport active"
    );
    {
        let entry = disabled_engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(d.pending_teleport.is_none());
        assert_eq!(d.pending_teleport_ticks, 0);
    }

    // 2. Exact partial-block heights: Skull, Flower Pot, Brewing Stand, Cauldron, Hopper, 1.9+ Lily Pad
    assert_eq!(block_collision_top_y(BlockState::new(block::SKULL, 1)), Some(0.5));
    assert_eq!(block_collision_top_y(BlockState::new(block::FLOWER_POT, 0)), Some(0.375));
    assert_eq!(block_collision_top_y(BlockState::new(block::BREWING_STAND, 0)), Some(0.875));
    assert_eq!(block_collision_top_y(BlockState::new(block::CAULDRON, 0)), Some(1.0));
    assert_eq!(block_collision_top_y(BlockState::new(block::HOPPER, 0)), Some(1.0));
    assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::WATERLILY, 0), 47), Some(0.015625));
    assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::WATERLILY, 0), 107), Some(0.09375));

    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::SKULL, 1));
    blocks.insert(BlockPos::new(2, 64, 0), BlockState::new(block::FLOWER_POT, 0));
    blocks.insert(BlockPos::new(4, 64, 0), BlockState::new(block::CAULDRON, 0));
    blocks.insert(BlockPos::new(6, 64, 0), BlockState::new(block::HOPPER, 0));
    blocks.insert(BlockPos::new(8, 64, 0), BlockState::new(block::BREWING_STAND, 0));
    blocks.insert(BlockPos::new(10, 63, 0), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::WATERLILY, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Standing on Skull (64.5), Flower Pot (64.375), inside Cauldron (64.3125),
    // inside Hopper (64.625), Brewing Stand base (64.125) & rod (64.875), and 1.9+ Lily Pad (64.09375)
    for (idx, &(x, y, proto)) in [
        (0.5_f64, 64.5_f64, 47_i32),
        (2.5, 64.375, 47),
        (4.5, 64.3125, 47),
        // Standing on the 3D Cauldron outer rim wall [4.0..4.125] at top y=65.0 (x=4.5 is the hollow bowl!)
        (4.15, 65.0, 47),
        (6.5, 64.625, 47),
        (8.5, 64.125, 47),
        (8.5, 64.875, 47),
        (10.5, 64.09375, 769),
    ]
    .iter()
    .enumerate()
    {
        let walker = setup_player(&engine, Location::new(x, y, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(walker, proto);
        for tick in 1..=6u64 {
            let v = engine.check_movement(
                walker,
                "world",
                Location::new(x + if tick % 2 == 0 { 0.02 } else { -0.02 }, y, 0.5, 0.0, 0.0, true),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "partial block case {idx} (x={x}, y={y}, proto={proto}) false-flagged: {:?}",
                v
            );
        }
    }

    // Partial-block teleport confirmation (Y snapped by 0.5 onto Skull while |dx|,|dz| < 0.15)
    let tp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_teleport(tp_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.has_pending_teleport(tp_p));
    let v_tp = engine.check_movement(tp_p, "world", Location::new(0.55, 64.5, 0.52, 0.0, 0.0, true), &world, 50, 1);
    assert!(v_tp.is_empty());
    assert!(
        !engine.has_pending_teleport(tp_p),
        "teleport confirmation over partial block with |dy|=0.5 <= 0.6 must confirm cleanly"
    );
}

#[test]
fn same_tick_ordering_pillar_peek_bedfucker_scaffold_telly_and_p1_safety() {
    let mut blocks = StdMap::new();
    // Wool pillar at (1, 64..=65, 1) for KillAura pillar-peek test
    blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(1, 65, 1), BlockState::new(block::WOOL, 0));
    // Bed at (10, 64, 10) enclosed by wool so we can test recent-place & adjacent-cancel-dig START grace
    let bed = BlockPos::new(10, 64, 10);
    blocks.insert(bed, BlockState::new(block::BED, 0));
    let front_wool = BlockPos::new(10, 64, 9);
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in 0..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                blocks.insert(BlockPos::new(10 + dx, 64 + dy, 10 + dz), BlockState::new(block::WOOL, 0));
            }
        }
    }
    // Bridge block at (20, 63, 0) for Telly bridge post-look confirmation
    blocks.insert(BlockPos::new(20, 63, 0), BlockState::new(block::WOOL, 0));
    // Settled flowing water (id=9, meta=3) at (30..=35, 63, 0)
    for x in 30..=35 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::WATER, 3));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. KillAura Wall Occlusion: strafing out around wool pillar (1, 64..=65, 1) using pred_loc
    //    From (1.95, 64, 0.5) moving +X at 0.30 -> pred_loc=(2.25, 64, 0.5) peeks cleanly past x=2.0
    //    to victim at (1.6, 64, 2.8) (whose +X corner is 1.96, blocked from location but clear from pred_loc)!
    let peeker = setup_player(&engine, Location::new(1.65, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine
        .check_movement(peeker, "world", Location::new(1.95, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1)
        .is_empty());
    let v_peek = engine.check_attack(
        peeker,
        None,
        EntityId(101),
        Location::new(1.6, 64.0, 2.8, 0.0, 0.0, true),
        &world,
        55,
        1,
    );
    assert!(
        v_peek.iter().all(|v| v.check != CheckType::KillAura),
        "pillar peek via pred_loc false-flagged KillAura: {:?}",
        v_peek
    );

    // 2. BedFucker START exemption for recently placed wool over peephole AND adjacent cancelled dig
    let raider = setup_player(&engine, Location::new(10.5, 64.0, 8.2, 0.0, 25.0, true));
    engine.on_player_ping(raider, 80);
    // Case A: defender just placed front_wool & above it
    engine.record_recent_block_places("world", &[front_wool, BlockPos::new(10, 65, 9)]);
    let v_bed_recent = engine.check_dig(raider, "world", bed, dig_status::START, 2, &world, 100, 2);
    assert!(
        v_bed_recent.is_empty(),
        "BedFucker START false-flagged through recently placed wool: {:?}",
        v_bed_recent
    );
    // Case B: after recent-place expires (>330ms), cancelling a genuinely started dig on
    // adjacent front_wool suppresses BedFucker START (while forged CANCEL without START does not)
    let _ = engine.check_dig(raider, "world", front_wool, dig_status::START, 2, &world, 950, 19);
    let _ = engine.check_dig(raider, "world", front_wool, dig_status::CANCEL, 2, &world, 1000, 20);
    let v_bed_cancel = engine.check_dig(raider, "world", bed, dig_status::START, 2, &world, 1050, 21);
    assert!(
        v_bed_cancel.is_empty(),
        "BedFucker START false-flagged after adjacent cancelled dig: {:?}",
        v_bed_cancel
    );

    // 3. Scaffold Telly bridge 1-tick post-look confirmation (Action before Move/Look): ZERO FP!
    let telly = setup_player(&engine, Location::new(20.5, 64.0, 0.7, 0.0, 0.0, true));
    assert!(engine
        .check_movement(telly, "world", Location::new(20.5, 64.0, 0.9, 0.0, 0.0, true), &world, 50, 1)
        .is_empty());
    // Action arrives BEFORE Look (still yaw=0, pitch=0)
    let v_t1 = engine.check_block_place(telly, "world", BlockPos::new(20, 63, 1), Direction::South.to_u8(), &world, 95);
    assert!(v_t1.is_empty(), "Telly bridge 1st flick should buffer/confirm cleanly: {:?}", v_t1);
    // Move/Look arrives 10ms later facing the placed block (yaw=180, pitch=72) -> refunds buffer!
    let v_telly_move = engine.check_movement(
        telly,
        "world",
        Location::new(20.5, 64.0, 1.05, 180.0, 72.0, true),
        &world,
        105,
        2,
    );
    assert!(
        v_telly_move.is_empty(),
        "Telly post-look move flagged: {v_telly_move:?}"
    );
    assert_eq!(engine.players.get(&telly).unwrap().lock().scaffold_angle_buffer, 0.0);

    // Repeated backward Scaffold WITHOUT post-look confirmation MUST still flag!
    let scaf = setup_player(&engine, Location::new(20.5, 64.0, 0.9, 0.0, 0.0, true));
    assert!(engine
        .check_movement(scaf, "world", Location::new(20.5, 64.0, 1.0, 0.0, 0.0, true), &world, 50, 1)
        .is_empty());
    let _ = engine.check_block_place(scaf, "world", BlockPos::new(20, 63, 1), Direction::South.to_u8(), &world, 100);
    // Next Move/Look still faces forward (yaw=0, pitch=0) -> buffer NOT refunded!
    let _ = engine.check_movement(scaf, "world", Location::new(20.5, 64.0, 1.1, 0.0, 0.0, true), &world, 150, 3);
    let v_scaf2 = engine.check_block_place(scaf, "world", BlockPos::new(20, 63, 1), Direction::South.to_u8(), &world, 200);
    assert!(
        v_scaf2.iter().any(|v| v.check == CheckType::Scaffold),
        "repeated backward Scaffold without post-look confirmation must still flag"
    );

    // 4. P1/C12 fixes: recent_cancelled_place VecDeque(cap 16), 1.8.9 min setback grace=6,
    //    revert_cancelled_setback preserves kinematics + grants 2 movement_exempt_ticks
    let p1 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    for i in 0..20 {
        engine.on_cancelled_block_place(p1, BlockPos::new(i, 64, 0), 1000 + i as u64);
    }
    assert_eq!(engine.players.get(&p1).unwrap().lock().recent_cancelled_place.len(), 16);

    engine.on_player_ping(p1, 20);
    engine.set_player_protocol(p1, 47);
    engine.on_player_setback(p1, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.players.get(&p1).unwrap().lock().pending_teleport_ticks >= 6);

    {
        let entry = engine.players.get(&p1).unwrap();
        let mut d = entry.lock();
        d.movement_exempt_ticks = 0;
        d.velocity = (0.25, 0.12, -0.10);
        d.predicted_vy = 0.12;
        d.prev_horiz_speed = 0.27;
    }
    engine.revert_cancelled_setback(p1, Location::new(1.0, 64.0, 0.5, 0.0, 0.0, true));
    {
        let entry = engine.players.get(&p1).unwrap();
        let d = entry.lock();
        assert_eq!(d.velocity, (0.25, 0.12, -0.10));
        assert!((d.predicted_vy - 0.12).abs() < 1e-9);
        assert!((d.prev_horiz_speed - 0.27).abs() < 1e-9);
        assert!(d.movement_exempt_ticks >= 2);
    }

    // Settled flowing water (id=9, meta=3) allows flowing-water boost without Speed FP
    let fw = setup_player(&engine, Location::new(30.5, 63.5, 0.5, 0.0, 0.0, false));
    let v_fw1 = engine.check_movement(fw, "world", Location::new(30.90, 63.5, 0.5, 0.0, 0.0, false), &world, 50, 1);
    let v_fw2 = engine.check_movement(fw, "world", Location::new(31.32, 63.5, 0.5, 0.0, 0.0, false), &world, 100, 2);
    assert!(
        v_fw1.is_empty() && v_fw2.is_empty(),
        "settled flowing water (id=9, meta=3) false-flagged Speed: {:?} {:?}",
        v_fw1,
        v_fw2
    );
}

#[test]
fn killaura_close_range_flick_buffer_clean_vl_decay_and_void_setback_safety() {
    let mut blocks = StdMap::new();
    let bed = BlockPos::new(0, 64, 2);
    let wool = BlockPos::new(1, 64, 2);
    blocks.insert(bed, BlockState::new(block::BED, 0));
    blocks.insert(wool, BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Close-range (<1.8 blocks) KillAura FOV 1-hit flick tolerance vs persistent KillAura
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    // 1st close-range flick (dist=1.4 < 1.8, behind attacker): buffered, NO flag!
    let v1 = engine.check_attack(p, None, EntityId(10), Location::new(0.5, 64.0, -0.9, 0.0, 0.0, true), &world, 100, 2);
    assert!(v1.iter().all(|v| v.check != CheckType::KillAura), "single close-range flick should buffer: {:?}", v1);
    // 2nd consecutive close-range off-FOV hit: MUST flag KillAura!
    let v2 = engine.check_attack(p, None, EntityId(10), Location::new(0.5, 64.0, -0.9, 0.0, 0.0, true), &world, 200, 4);
    assert!(v2.iter().any(|v| v.check == CheckType::KillAura), "persistent close-range KillAura must flag");

    // 2. Clean-action -0.20 VL decay for Reach, KillAura, FastBreak, and BedFucker
    // Prime Reach VL via blatant 5.0-block hit (+2.0)
    let v_r = engine.check_attack(p, None, EntityId(11), Location::new(0.5, 64.0, 6.0, 0.0, 0.0, true), &world, 300, 6);
    assert!(v_r.iter().any(|v| v.check == CheckType::Reach));
    let r_before = *engine.get_violations(p).get(&CheckType::Reach).unwrap();
    let ka_before = *engine.get_violations(p).get(&CheckType::KillAura).unwrap();
    // Clean front melee hit immediately decays Reach by 0.20, while protecting KillAura VL
    // against rapid-click self-erasure within 3s of a KillAura violation; after 3s quiet it
    // gently decays KillAura VL by 0.05.
    let v_clean_hit = engine.check_attack(p, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 400, 8);
    assert!(v_clean_hit.is_empty());
    let r_after = *engine.get_violations(p).get(&CheckType::Reach).unwrap();
    let ka_after_soon = *engine.get_violations(p).get(&CheckType::KillAura).unwrap();
    assert!((r_before - r_after - 0.20).abs() < 1e-6);
    assert!((ka_before - ka_after_soon).abs() < 1e-6);
    let v_clean_later = engine.check_attack(p, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 3500, 70);
    assert!(v_clean_later.is_empty());
    let ka_after_quiet = *engine.get_violations(p).get(&CheckType::KillAura).unwrap();
    assert!((ka_before - ka_after_quiet - 0.05).abs() < 1e-6);

    // Prime BedFucker & FastBreak VLs, then verify clean bed START + clean wool break decay by 0.20
    let _ = engine.check_dig(p, "world", BlockPos::new(0, 64, 20), dig_status::START, 2, &world, 500, 10);
    // Force BedFucker VL directly via remote dig on real bed
    let remote = setup_player(&engine, Location::new(0.5, 64.0, 20.0, 0.0, 0.0, true));
    let v_bf = engine.check_dig(remote, "world", bed, dig_status::START, 2, &world, 500, 10);
    assert!(v_bf.iter().any(|v| v.check == CheckType::BedFucker));
    let bf_before = *engine.get_violations(remote).get(&CheckType::BedFucker).unwrap();
    // Teleport close to exposed bed (clear teleport) and cleanly START digging bed -> decays BedFucker VL by 0.20
    {
        let entry = engine.players.get(&remote).unwrap();
        let mut d = entry.lock();
        d.location = Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true);
        d.prev_location = Some(d.location);
    }
    assert!(engine.check_dig(remote, "world", bed, dig_status::START, 2, &world, 600, 12).is_empty());
    let bf_after = *engine.get_violations(remote).get(&CheckType::BedFucker).unwrap();
    assert!((bf_before - bf_after - 0.20).abs() < 1e-6);

    // Prime FastBreak VL via FINISH without START (2-hit buffer), then clean wool break decays by 0.20
    assert!(engine
        .check_dig(remote, "world", wool, dig_status::FINISH, 2, &world, 700, 14)
        .is_empty());
    let v_fb = engine.check_dig(remote, "world", wool, dig_status::FINISH, 2, &world, 750, 15);
    assert!(v_fb.iter().any(|v| v.check == CheckType::FastBreak));
    let fb_before = *engine.get_violations(remote).get(&CheckType::FastBreak).unwrap();
    assert!(engine.check_dig_with_tool(remote, "world", wool, dig_status::START, 2, Some(359), 5, &world, 800, 16).is_empty());
    assert!(engine.check_dig_with_tool(remote, "world", wool, dig_status::FINISH, 2, Some(359), 5, &world, 800, 16).is_empty());
    let fb_after = *engine.get_violations(remote).get(&CheckType::FastBreak).unwrap();
    assert!((fb_before - fb_after - 0.20).abs() < 1e-6);

    // 3. Safe setback lift ONLY runs when last_safe_ground is encased in a full cube (NOT over void!)
    let mut cfg = AnticheatConfig::default();
    cfg.checks.get_mut("speed").unwrap().setback_vl = 1.0;
    let sb_engine = AnticheatEngine::new(cfg);
    let void_world = ClosureBlockLookup(|_w: &str, _pos: BlockPos| BlockState::AIR);
    let void_p = setup_player(&sb_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false));
    let v_void_sb = sb_engine.check_movement(
        void_p,
        "world",
        Location::new(8.5, 64.0, 0.5, 0.0, 0.0, false),
        &void_world,
        50,
        1,
    );
    let sb_loc = v_void_sb.iter().find_map(|v| v.setback_to).expect("setback expected");
    assert!(
        (sb_loc.y - 64.0).abs() < 1e-6,
        "non-encased void setback must NOT lift upward +1..+4, got {:?}",
        sb_loc
    );
}

#[test]
fn c1_pending_teleport_still_enforces_non_position_checks() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::BEDROCK, 0));
    blocks.insert(BlockPos::new(1, 64, 1), BlockState::new(block::OBSIDIAN, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_teleport(p, "world", Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true));
    assert!(engine.has_pending_teleport(p));

    // 1. AutoClicker (> 26 CPS) MUST still flag during pending_teleport!
    let mut ac_flagged = false;
    for i in 1..=30u64 {
        let v = engine.check_attack(
            p,
            None,
            EntityId(10),
            Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
            &world,
            1000 + i * 20,
            i,
        );
        // Position-dependent Reach/FOV must NOT flag during pending_teleport
        assert!(v.iter().all(|x| x.check != CheckType::Reach));
        if v.iter().any(|x| x.check == CheckType::AutoClicker) {
            ac_flagged = true;
        }
    }
    assert!(ac_flagged, "AutoClicker must still flag during pending_teleport");

    // 2. KillAura MultiAura MUST still flag during pending_teleport!
    let p_ma = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_teleport(p_ma, "world", Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true));
    let mut ma_flagged = false;
    for round in 0..3u64 {
        let base_t = 2000 + round * 60;
        let tick = 40 + round;
        let _ = engine.check_attack(p_ma, None, EntityId(1), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t, tick);
        let v_ma = engine.check_attack(p_ma, None, EntityId(2), Location::new(3.5, 64.0, 2.5, 0.0, 0.0, true), &world, base_t + 10, tick);
        if v_ma.iter().any(|x| x.check == CheckType::KillAura) {
            ma_flagged = true;
        }
    }
    assert!(
        ma_flagged,
        "MultiAura must still flag during pending_teleport"
    );

    // 3. FastBreak (unbreakable Bedrock + no-START Obsidian) MUST still flag during pending_teleport!
    let v_bed = engine.check_dig(p_ma, "world", BlockPos::new(0, 64, 1), dig_status::FINISH, 2, &world, 2180, 43);
    assert!(
        v_bed.iter().any(|x| x.check == CheckType::FastBreak),
        "FastBreak unbreakable must still flag during pending_teleport"
    );
    // Hardened FastBreak catches no-START Obsidian (`hardness >= 1.5`) immediately on hit 1!
    let v_obs = engine.check_dig(p_ma, "world", BlockPos::new(1, 64, 1), dig_status::FINISH, 2, &world, 2230, 44);
    assert!(
        v_obs.iter().any(|x| x.check == CheckType::FastBreak),
        "FastBreak no-START must still flag during pending_teleport"
    );

    // 4. Scaffold AirPlace MUST still flag during pending_teleport!
    let v_air = engine.check_block_place(p_ma, "world", BlockPos::new(0, 80, 0), Direction::Up.to_u8(), &world, 2330);
    assert!(
        v_air.iter().any(|x| x.check == CheckType::Scaffold),
        "Scaffold AirPlace must still flag during pending_teleport"
    );
}

#[test]
fn c2_spoofed_keepalive_ping_cannot_bypass_checks_or_grace_windows() {
    let mut blocks = StdMap::new();
    let obs = BlockPos::new(0, 64, 1);
    let wall = BlockPos::new(5, 64, 0);
    let wall_hi = BlockPos::new(5, 65, 0);
    blocks.insert(obs, BlockState::new(block::OBSIDIAN, 0));
    blocks.insert(wall, BlockState::new(block::STONE, 0));
    blocks.insert(wall_hi, BlockState::new(block::STONE, 0));
    for x in 10..=15 {
        blocks.insert(BlockPos::new(x, 64, 1), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Spoofed 10,000ms KeepAlive ping MUST NOT disable Velocity (catches blatant 0% AntiKB <= 22 ticks)
    let akb = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(akb, 10_000);
    engine.register_knockback(akb, 1.0, 0.42, 0.0);
    let mut vel_flagged = false;
    for tick in 1..=24u64 {
        let v = engine.check_movement(akb, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
        if v.iter().any(|x| x.check == CheckType::Velocity) {
            vel_flagged = true;
        }
    }
    assert!(vel_flagged, "10s spoofed KeepAlive must not disable Velocity 0% AntiKB detection");

    // 2. Spoofed 10,000ms ping MUST cap apply_potion_effect Miner Fatigue debuff delay to <= 700ms
    let fat = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    engine.on_player_ping(fat, 10_000);
    assert!(engine.check_movement(fat, "world", Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true), &world, 1000, 20).is_empty());
    engine.apply_potion_effect(fat, 4, 0, 200);
    {
        let ready_ms = engine.players.get(&fat).unwrap().lock().mining_fatigue_active_after_ms;
        assert!(
            ready_ms <= 1000 + 700,
            "debuff_ready_ms must cap spoofed ping to 600ms (+100ms), got {ready_ms}"
        );
    }

    // 3. Spoofed 10,000ms ping MUST cap cancelled ghost-block & Phase recent-world-place windows
    let ghost = setup_player(&engine, Location::new(4.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(ghost, 10_000);
    engine.on_cancelled_block_place(ghost, BlockPos::new(4, 64, 0), 1000);
    {
        let entry = engine.players.get(&ghost).unwrap();
        let d = entry.lock();
        assert!(!is_on_recent_cancelled_place(&Location::new(4.5, 65.0, 0.5, 0.0, 0.0, true), &d, 2000));
    }
    engine.record_recent_block_places_at("world", &[wall, wall_hi], 1000);
    // At t=2500 (1500ms > capped 600+300=900ms), phasing into wall MUST flag!
    let v_phase = engine.check_movement(ghost, "world", Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true), &world, 2500, 50);
    assert!(
        v_phase.iter().any(|x| x.check == CheckType::Phase),
        "10s spoofed ping must not grant 10s Phase immunity"
    );

    // 4. FastBreak: dummy Player packet spam (200 moves in 2ms) breaking Obsidian in 2ms MUST flag & cancel!
    let fb = setup_player(&engine, Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true));
    assert!(engine.check_dig_with_tool(fb, "world", obs, dig_status::START, 2, Some(278), 5, &world, 5000, 100).is_empty());
    for i in 1..=200u64 {
        let _ = engine.check_movement_with_pos_flag(
            fb,
            "world",
            Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true),
            &world,
            5000 + (i / 100),
            100,
            false,
        );
    }
    let v_obs_spam = engine.check_dig_with_tool(fb, "world", obs, dig_status::FINISH, 2, Some(278), 5, &world, 5002, 100);
    assert!(
        v_obs_spam.iter().any(|x| x.check == CheckType::FastBreak && x.cancelled),
        "2ms Obsidian break via dummy Player packet spam must flag & cancel FastBreak"
    );

    // 5. FastBreak wall-time Nuker burst cap: 4 non-instant stone blocks in 5ms alternating [Player, START, FINISH]
    let nuker = setup_player(&engine, Location::new(12.5, 64.0, 0.0, 0.0, 0.0, true));
    let mut nuker_flagged = false;
    for (idx, x) in (10..=13).enumerate() {
        let ts = 6000 + idx as u64;
        let _ = engine.check_movement_with_pos_flag(nuker, "world", Location::new(12.5, 64.0, 0.0, 0.0, 0.0, true), &world, ts, 120, false);
        let pos = BlockPos::new(x, 64, 1);
        let _ = engine.check_dig_with_tool(nuker, "world", pos, dig_status::START, 2, Some(278), 5, &world, ts, 120);
        let v = engine.check_dig_with_tool(nuker, "world", pos, dig_status::FINISH, 2, Some(278), 5, &world, ts + 1, 120);
        if v.iter().any(|e| e.check == CheckType::FastBreak) {
            nuker_flagged = true;
        }
    }
    assert!(nuker_flagged, "4 non-instant stone breaks in 5ms via [Player, Dig] must flag wall-time Nuker");

    // 6. AutoClicker hard wall-time CPS cap: alternating [Player, Attack] at 50 CPS MUST flag!
    let ac_spam = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut ac_wall_flagged = false;
    for i in 1..=32u64 {
        let ts = 8000 + i * 18; // ~55 CPS
        let _ = engine.check_movement_with_pos_flag(ac_spam, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, ts, i, false);
        let v = engine.check_attack(ac_spam, None, EntityId(55), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, ts + 1, i);
        if v.iter().any(|x| x.check == CheckType::AutoClicker) {
            ac_wall_flagged = true;
        }
    }
    assert!(ac_wall_flagged, "alternating [Player, Attack] at 55 CPS must flag hard wall_cps cap");
}

#[test]
fn c3_non_bed_block_break_reach_survival_and_creative() {
    let mut blocks = StdMap::new();
    let near_stone = BlockPos::new(0, 64, 4);
    let far_stone = BlockPos::new(0, 64, 10);
    let creative_near = BlockPos::new(0, 64, 6);
    let creative_far = BlockPos::new(0, 64, 12);
    for pos in [near_stone, far_stone, creative_near, creative_far] {
        blocks.insert(pos, BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Survival: legitimate 4-block dig passes cleanly
    let surv = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_dig_with_tool(surv, "world", near_stone, dig_status::START, 2, Some(278), 0, &world, 1000, 20).is_empty());
    assert!(engine.check_dig_with_tool(surv, "world", near_stone, dig_status::FINISH, 2, Some(278), 0, &world, 1500, 30).is_empty());

    // Survival: remote Stone dig beyond 6.2 blocks MUST flag FastBreak & cancel on BOTH START and FINISH!
    let v_start = engine.check_dig_with_tool(surv, "world", far_stone, dig_status::START, 2, Some(278), 0, &world, 2000, 40);
    assert!(
        v_start.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled),
        "remote Survival dig START must flag & cancel FastBreak: {:?}",
        v_start
    );
    let v_fin = engine.check_dig_with_tool(surv, "world", far_stone, dig_status::FINISH, 2, Some(278), 0, &world, 2500, 50);
    assert!(
        v_fin.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled),
        "remote Survival dig FINISH must flag & cancel FastBreak: {:?}",
        v_fin
    );

    // Creative: 5.5-block dig passes, > 7.5-block dig flags & cancels FastBreak
    let cre = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_gamemode_change(cre, GameMode::Creative);
    for tick in 10..=20 {
        engine.tick_decay(tick);
    }
    assert!(engine.check_dig(cre, "world", creative_near, dig_status::START, 2, &world, 3000, 60).is_empty());
    let v_cre_far = engine.check_dig(cre, "world", creative_far, dig_status::START, 2, &world, 3100, 62);
    assert!(
        v_cre_far.iter().any(|v| v.check == CheckType::FastBreak && v.cancelled),
        "remote Creative dig >7.5 blocks must flag & cancel FastBreak: {:?}",
        v_cre_far
    );
}

#[test]
fn c4_h11_decaying_kb_envelope_and_additive_explosion_knockback() {
    let mut blocks = StdMap::new();
    for z in -1..=1 {
        for y in 64..=66 {
            blocks.insert(BlockPos::new(10, y, z), BlockState::new(block::STONE, 0));
        }
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. C4: Melee KB MUST NOT permit 50-block teleport or 50-block wall-phase tunneling!
    let tp_cheat = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(tp_cheat, 0.4, 0.36, 0.0);
    let v_tp = engine.check_movement(tp_cheat, "world", Location::new(55.5, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
    assert!(
        v_tp.iter().any(|x| x.check == CheckType::Phase),
        "50-block wall tunneling during KB must flag Phase: {:?}",
        v_tp
    );
    assert!(
        v_tp.iter().any(|x| x.check == CheckType::Speed),
        "50-block teleport during KB must flag Speed: {:?}",
        v_tp
    );

    // 2. C4: Melee KB MUST NOT permit +5.0 vertical Fly/Step or sustained mid-air hover!
    let fly_kb = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_knockback(fly_kb, 0.4, 0.36, 0.0);
    let v_step = engine.check_movement(fly_kb, "world", Location::new(0.9, 69.0, 0.5, 0.0, 0.0, false), &world, 50, 1);
    assert!(
        v_step.iter().any(|x| matches!(x.check, CheckType::Fly | CheckType::Step)),
        "+5.0 vertical jump during melee KB must flag Fly/Step: {:?}",
        v_step
    );

    // 3. H11: Falling into a fireball/TNT explosion (cur_vy=-0.7, blast vy=+0.9 -> net dy=+0.2)
    //    must NOT false-flag Velocity, Fly, Speed, or Step!
    let fb_fall = setup_player(&engine, Location::new(20.5, 72.0, 0.5, 0.0, 0.0, false));
    // Fall naturally until vy ~ -0.65
    let mut y = 72.0;
    let mut vy = 0.0;
    for tick in 1..=9u64 {
        vy = (vy - 0.08) * 0.98;
        y += vy;
        assert!(engine.check_movement(fb_fall, "world", Location::new(20.5, y, 0.5, 0.0, 0.0, false), &world, tick * 50, tick).is_empty());
    }
    // Explosion impulse adds (+0.9, +0.9, 0.0) onto falling velocity (0, vy ~ -0.65, 0)
    engine.register_explosion_knockback(fb_fall, 0.9, 0.9, 0.0, 4);
    let mut x = 20.5;
    let mut vx = 0.9;
    vy += 0.9; // net upward ~ +0.25 (much less than 0.9!)
    for tick in 10..=18u64 {
        x += vx;
        y += vy;
        let on_g = y <= 64.0;
        if on_g {
            y = 64.0;
            vx = 0.0;
            vy = 0.0;
        }
        let v = engine.check_movement(fb_fall, "world", Location::new(x, y, 0.5, 0.0, 0.0, on_g), &world, tick * 50, tick);
        assert!(v.is_empty(), "falling into explosion tick {tick} false-flagged: {:?}", v);
        if on_g {
            break;
        }
        vx *= 0.91;
        vy = (vy - 0.08) * 0.98;
    }

    // 4. H11: Standing still in explosion with 0% movement MUST still flag Velocity!
    let exp_akb = setup_player(&engine, Location::new(30.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_explosion_knockback(exp_akb, 1.2, 0.8, 0.0, 4);
    let mut exp_vel_flagged = false;
    for tick in 1..=14u64 {
        let v = engine.check_movement(exp_akb, "world", Location::new(30.5, 64.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
        if v.iter().any(|e| e.check == CheckType::Velocity) {
            exp_vel_flagged = true;
        }
    }
    assert!(exp_vel_flagged, "0% KB in register_explosion_knockback must still flag Velocity");
}

#[test]
fn h1_slime_grace_strictly_decrements_blocks_infinite_fly_and_allows_legit_bounce() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::SLIME, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Cheater touches Slime once and attempts infinite upward fly (dy = +0.5/tick): MUST flag Fly!
    let flyer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut fly_flagged = false;
    for tick in 1..=14u64 {
        let v = engine.check_movement(
            flyer,
            "world",
            Location::new(0.5, 64.0 + (tick as f64) * 0.5, 0.5, 0.0, 0.0, false),
            &world,
            tick * 50,
            tick,
        );
        if v.iter().any(|x| x.check == CheckType::Fly) {
            fly_flagged = true;
        }
    }
    assert!(fly_flagged, "slime_grace_ticks must not self-refresh to permit infinite 3D Fly");

    // 2. Legitimate huge Slime bounce (vy = 2.0 following vanilla gravity): ZERO FP!
    let bouncer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut y = 64.0;
    let mut vy = 2.0;
    for tick in 1..=25u64 {
        y += vy;
        let on_g = y <= 64.0;
        if on_g {
            y = 64.0;
        }
        let v = engine.check_movement(bouncer, "world", Location::new(0.5, y, 0.5, 0.0, 0.0, on_g), &world, tick * 50, tick);
        assert!(v.is_empty(), "legit huge slime bounce tick {tick} false-flagged: {:?}", v);
        if on_g {
            break;
        }
        vy = (vy - 0.08) * 0.98;
    }
}

#[test]
fn h2_phase_shallow_clip_walkthrough_blocked_while_escape_allowed() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(10, 65, 0), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. 1-tick ShallowClip (9.5 -> 9.82, depth=0.06) then walking deeper into wall (9.82 -> 10.5)
    //    MUST IMMEDIATELY trigger DeepPhase & setback!
    let walker = setup_player(&engine, Location::new(9.5, 64.0, 0.5, 0.0, 0.0, true));
    let v1 = engine.check_movement(walker, "world", Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
    assert!(v1.iter().all(|x| x.check != CheckType::Phase));
    // Staying stationary inside wall at 9.82 must NOT decay phase_buffer
    let _ = engine.check_movement(walker, "world", Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true), &world, 100, 2);
    assert!(
        engine.players.get(&walker).unwrap().lock().phase_buffer >= 1.0,
        "phase_buffer must not decay while to_hits is non-empty"
    );
    // Stepping deeper (9.82 -> 9.86) MUST flag Phase immediately!
    let v_deeper = engine.check_movement(walker, "world", Location::new(9.86, 64.0, 0.5, 0.0, 0.0, true), &world, 150, 3);
    assert!(
        v_deeper.iter().any(|x| x.check == CheckType::Phase && x.setback_to.is_some()),
        "increasing penetration depth after ShallowClip must immediately flag Phase: {:?}",
        v_deeper
    );

    // 2. Legitimately backing OUT of an already-overlapping block (strictly decreasing depth): ZERO FP!
    let stuck = setup_player(&engine, Location::new(9.82, 64.0, 0.5, 0.0, 0.0, true));
    let v_out1 = engine.check_movement(stuck, "world", Location::new(9.78, 64.0, 0.5, 0.0, 0.0, true), &world, 50, 1);
    let v_out2 = engine.check_movement(stuck, "world", Location::new(9.50, 64.0, 0.5, 0.0, 0.0, true), &world, 100, 2);
    assert!(
        v_out1.iter().all(|x| x.check != CheckType::Phase)
            && v_out2.iter().all(|x| x.check != CheckType::Phase),
        "escaping outward from wall false-flagged Phase: {:?} {:?}",
        v_out1,
        v_out2
    );
}

#[test]
fn h3_m8_scaffold_air_click_blocked_and_kb_post_move_allowed() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
    blocks.insert(BlockPos::new(0, 62, 1), BlockState::AIR);
    blocks.insert(BlockPos::new(0, 62, 2), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(0, 63, 2), BlockState::AIR);
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::SNOW_LAYER, 1));
    let world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
        *blocks.get(&pos).unwrap_or(&BlockState::AIR)
    });
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. H3: Full-speed forward Scaffold bypass — clicking Up face of AIR (0,62,1) to place
    //    (0,63,1) next to solid (0,63,0) MUST flag Scaffold AirPlace!
    let scaf = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 65.0, true));
    let v_air_click = engine.check_block_place(scaf, "world", BlockPos::new(0, 63, 1), Direction::Up.to_u8(), &world, 100);
    assert!(
        v_air_click.iter().any(|v| v.check == CheckType::Scaffold),
        "clicking AIR with adjacent neighbor must flag Scaffold AirPlace"
    );
    // Clicking liquid WATER at (0,62,2) must also flag Scaffold AirPlace
    let v_water_click = engine.check_block_place(scaf, "world", BlockPos::new(0, 63, 2), Direction::Up.to_u8(), &world, 150);
    assert!(v_water_click.iter().any(|v| v.check == CheckType::Scaffold));

    // Genuine replacing_in_place on SNOW_LAYER still passes cleanly
    let v_snow = engine.check_block_place_ext(scaf, "world", BlockPos::new(0, 64, 0), Direction::Up.to_u8(), true, &world, 200);
    assert!(v_snow.is_empty(), "replacing SNOW_LAYER in place false-flagged: {:?}", v_snow);

    // 2. M8: Active KB relaxes min_face_side for emergency KB-clutch placement
    let clutcher = setup_player(&engine, Location::new(0.5, 64.0, 0.15, 180.0, 60.0, true));
    engine.register_knockback(clutcher, 0.0, 0.36, 0.8);
    let v_clutch = engine.check_block_place(clutcher, "world", BlockPos::new(0, 63, 1), Direction::South.to_u8(), &world, 100);
    assert!(v_clutch.is_empty(), "KB-clutch placement false-flagged Scaffold: {:?}", v_clutch);

    // 3. M8: Action-before-Move borderline face_side (-0.65) confirmed & refunded on next movement within 75ms
    let edge_p = setup_player(&engine, Location::new(0.5, 64.0, 0.16, 180.0, 65.0, true));
    assert!(engine.check_movement(edge_p, "world", Location::new(0.5, 64.0, 0.35, 180.0, 65.0, true), &world, 50, 1).is_empty());
    // face_center z=1.0 -> face_side = 0.35 - 1.0 = -0.65 (< -0.55 but >= -1.40 -> buffered!)
    let v_edge = engine.check_block_place(edge_p, "world", BlockPos::new(0, 63, 1), Direction::South.to_u8(), &world, 95);
    assert!(v_edge.is_empty(), "borderline Action-before-Move face_side should buffer cleanly: {:?}", v_edge);
    // Move arrives 10ms later at z=0.55 (legal walk step, face_side = -0.45 >= -0.55) facing block -> refunds buffer!
    assert!(engine.check_movement(edge_p, "world", Location::new(0.5, 64.0, 0.55, 180.0, 72.0, true), &world, 105, 2).is_empty());
    assert_eq!(engine.players.get(&edge_p).unwrap().lock().scaffold_angle_buffer, 0.0);
}

#[test]
fn h4_m7_m10_crawl_eyes_occluded_synthetic_eyes_and_proportional_aabb() {
    let mut blocks = StdMap::new();
    // 1-block crawl tunnel at x=0, y=64 (stone ceiling at y=65 over z=0..=2)
    for z in 0..=2 {
        blocks.insert(BlockPos::new(0, 65, z), BlockState::new(block::STONE, 0));
    }
    // Bed at (0, 64, 2) exposed at y=64 through the crawl tunnel
    let bed = BlockPos::new(0, 64, 2);
    blocks.insert(bed, BlockState::new(block::BED, 0));

    // 1-block-tall stone wall at x=10, y=64, z=1 (air at y=65..66) for M10 Silverfish vs Iron Golem test
    for x in 9..=11 {
        blocks.insert(BlockPos::new(x, 64, 1), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. M7: 1.14+ dry-land crawling under stone ceiling at y=65 can dig bed & hit target through y=64!
    let crawler = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(crawler, 769);
    assert!(
        engine.check_dig(crawler, "world", bed, dig_status::START, 2, &world, 100, 2).is_empty(),
        "1.14+ dry-land crawler digging exposed bed through 1-block tunnel must not false-flag BedFucker"
    );
    let v_crawl_hit = engine.check_attack(crawler, None, EntityId(10), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &world, 150, 3);
    assert!(
        v_crawl_hit.iter().all(|v| v.check != CheckType::KillAura),
        "1.14+ dry-land crawler attacking through 1-block tunnel must not false-flag KillAura: {:?}",
        v_crawl_hit
    );

    // 2. M10: Proportional AABB wall-occlusion sampling:
    //    Short Silverfish (height 0.3, y=64.0..64.3) behind 1-block stone wall at z=1 MUST flag KillAura!
    let atk = setup_player(&engine, Location::new(10.5, 64.0, 0.2, 0.0, 25.0, true));
    let sf_aabb = Aabb::new(10.3, 64.0, 2.0, 10.7, 64.3, 2.4);
    let _ = engine.check_attack_with_aabb(
        atk,
        None,
        EntityId(20),
        Location::new(10.5, 64.0, 2.2, 0.0, 0.0, true),
        Some(sf_aabb),
        &world,
        200,
        4,
    );
    let v_sf = engine.check_attack_with_aabb(
        atk,
        None,
        EntityId(20),
        Location::new(10.5, 64.0, 2.2, 0.0, 0.0, true),
        Some(sf_aabb),
        &world,
        250,
        5,
    );
    assert!(
        v_sf.iter().any(|v| v.check == CheckType::KillAura),
        "attacking short Silverfish completely hidden behind 1-block wall must flag KillAura: {:?}",
        v_sf
    );

    // Tall Iron Golem (height 2.7, y=64.0..66.7) behind same 1-block wall: upper torso visible -> ZERO FP!
    let golem_aabb = Aabb::new(9.8, 64.0, 2.0, 11.2, 66.7, 3.4);
    let v_golem = engine.check_attack_with_aabb(
        atk,
        None,
        EntityId(21),
        Location::new(10.5, 64.0, 2.7, 0.0, 0.0, true),
        Some(golem_aabb),
        &world,
        300,
        6,
    );
    assert!(
        v_golem.iter().all(|v| v.check != CheckType::KillAura),
        "attacking visible upper body of Iron Golem above 1-block wall must not FP: {:?}",
        v_golem
    );
}

#[test]
fn h5_nofall_hover_zero_dy_and_hard_landing_noground() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1. Mid-air hover with dy = 0.0 and on_ground = true MUST flag NoFall!
    let hover_nf = setup_player(&engine, Location::new(0.5, 75.0, 0.5, 0.0, 0.0, false));
    let mut hover_nf_flagged = false;
    for tick in 1..=6u64 {
        let v = engine.check_movement(hover_nf, "world", Location::new(0.5, 75.0, 0.5, 0.0, 0.0, true), &world, tick * 50, tick);
        if v.iter().any(|x| x.check == CheckType::NoFall) {
            hover_nf_flagged = true;
        }
    }
    assert!(hover_nf_flagged, "dy == 0.0 mid-air on_ground=true must flag NoFall");

    // 2. Hard landing transition onto exact floor with on_ground = false (dy < -0.25 after air_ticks >= 3) MUST flag NoFall!
    let land_nf = setup_player(&engine, Location::new(5.5, 70.0, 0.5, 0.0, 0.0, false));
    let mut y = 70.0;
    let mut vy = 0.0;
    for tick in 1..=5u64 {
        vy = (vy - 0.08) * 0.98;
        y += vy;
        assert!(engine.check_movement(land_nf, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, false), &world, tick * 50, tick).is_empty());
    }
    // Spoof on_ground=false on exact landing at y=64.0 with dy < -0.25 (2-hit buffer)
    {
        engine.players.get(&land_nf).unwrap().lock().location.y = 64.55;
    }
    let v_land1 = engine.check_movement(land_nf, "world", Location::new(5.5, 64.0, 0.5, 0.0, 0.0, false), &world, 300, 6);
    assert!(v_land1.iter().all(|x| x.check != CheckType::NoFall));
    {
        let entry = engine.players.get(&land_nf).unwrap();
        let mut d = entry.lock();
        assert!(d.nofall_buffer >= 1.0);
        d.location.y = 64.55;
        d.air_ticks = 4;
        d.predicted_vy = -0.55;
    }
    let v_land = engine.check_movement(land_nf, "world", Location::new(5.5, 64.0, 0.5, 0.0, 0.0, false), &world, 350, 7);
    assert!(
        v_land.iter().any(|x| x.check == CheckType::NoFall),
        "landing onto exact ground with on_ground=false and dy=-0.55 must flag NoFall: {:?}",
        v_land
    );
}

#[test]
fn h6_air_ice_ticks_bounded_blocks_infinite_ice_bhop() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::ICE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // Jump off ice at z=0.5, land on stone, then try 1-tick bhop at 1.2 b/t: MUST flag Speed!
    let bhop = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut y = 64.0;
    let mut vy = 0.42;
    let mut z = 0.5;
    let mut tick = 0u64;
    // 1st jump off ice -> clean while airborne!
    for _ in 0..11 {
        tick += 1;
        y += vy;
        z += 0.85;
        if y <= 64.0 {
            y = 64.0;
        }
        let _ = engine.check_movement(bhop, "world", Location::new(0.5, y, z, 0.0, 0.0, y <= 64.0), &world, tick * 50, tick);
        vy = (vy - 0.08) * 0.98;
    }
    // Land on stone -> clears air_ice_ticks immediately!
    tick += 1;
    z += 0.5;
    let _ = engine.check_movement(bhop, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &world, tick * 50, tick);
    assert_eq!(engine.players.get(&bhop).unwrap().lock().air_ice_ticks, 0);

    // Immediately bhop off stone at 1.2 b/t -> MUST flag Speed!
    let mut speed_flagged = false;
    let mut y2 = 64.0;
    let mut vy2 = 0.42;
    for _ in 0..6 {
        tick += 1;
        y2 += vy2;
        z += 1.2;
        let v = engine.check_movement(bhop, "world", Location::new(0.5, y2, z, 0.0, 0.0, false), &world, tick * 50, tick);
        if v.iter().any(|x| x.check == CheckType::Speed) {
            speed_flagged = true;
        }
        vy2 = (vy2 - 0.08) * 0.98;
    }
    assert!(speed_flagged, "1-tick bhop off ice onto stone must NOT keep permanent 2.5x-4x ice speed");
}

#[test]
fn h7_l3_m2_block_hardness_tool_classes_overflow_and_collision_heights() {
    use crate::blocks::{block_collision_top_y_for_protocol, is_climbable_at};

    // H7: Unbreakable blocks return -1.0
    for id in [
        block::PORTAL,
        block::WATER,
        block::FLOWING_WATER,
        block::LAVA,
        block::FLOWING_LAVA,
        block::PISTON_EXTENSION,
    ] {
        assert_eq!(block_hardness(id), -1.0, "block id {id} must be unbreakable (-1.0)");
        assert!(!is_vanilla_instant_break(id, 278, 5, Some(1), None, true, false));
    }

    // H7: Exact 0.0 instant-break blocks
    for id in [
        block::DOUBLE_PLANT,
        block::FLOWER_POT,
        block::FIRE,
        block::CARROTS,
        block::POTATOES,
        block::NETHER_WART,
        block::PUMPKIN_STEM,
        block::MELON_STEM,
        block::TRIPWIRE,
        block::TRIPWIRE_HOOK,
        block::UNPOWERED_REPEATER,
        block::POWERED_REPEATER,
        block::UNPOWERED_COMPARATOR,
        block::POWERED_COMPARATOR,
    ] {
        assert_eq!(block_hardness(id), 0.0, "block id {id} should have hardness 0.0");
        assert!(is_vanilla_instant_break(id, 0, 0, None, None, true, false));
    }

    // H7: Leaves (0.2, Shears 15.0 instant-break), Snow Layer (0.1, Stone+ Shovel instant-break), Vine (0.2)
    assert_eq!(block_hardness(block::LEAVES), 0.2);
    assert_eq!(block_hardness(block::LEAVES2), 0.2);
    assert!(is_vanilla_instant_break(block::LEAVES, 359, 0, None, None, true, false));
    assert!(is_vanilla_instant_break(block::LEAVES2, 359, 0, None, None, true, false));
    assert_eq!(block_hardness(block::SNOW_LAYER), 0.1);
    assert!(is_vanilla_instant_break(block::SNOW_LAYER, 273, 0, None, None, true, false));
    assert_eq!(block_hardness(block::VINE), 0.2);
    assert_eq!(expected_break_time_ms(block::VINE, Some(359), 0, 0, 0), 0);
    assert_eq!(block_hardness(block::REDSTONE_LAMP), 0.3);
    assert_eq!(block_hardness(block::DAYLIGHT_DETECTOR), 0.2);
    assert_eq!(block_hardness(block::COCOA), 0.2);
    assert_eq!(block_hardness(block::BROWN_MUSHROOM_BLOCK), 0.2);
    assert_eq!(block_hardness(block::CACTUS), 0.4);
    assert_eq!(block_hardness(block::CAKE), 0.5);
    assert_eq!(block_hardness(block::LEVER), 0.5);
    assert_eq!(block_hardness(block::RAIL), 0.7);
    // Pickaxe speeds up Rails & Dropper & Double Stone Slab2; Axe speeds up Signs & Jukebox
    assert!(expected_break_time_ms(block::RAIL, Some(278), 0, 0, 0) < expected_break_time_ms(block::RAIL, Some(0), 0, 0, 0));
    assert!(expected_break_time_ms(block::DROPPER, Some(278), 0, 0, 0) < expected_break_time_ms(block::DROPPER, Some(0), 0, 0, 0));
    assert!(expected_break_time_ms(block::DOUBLE_STONE_SLAB2, Some(278), 0, 0, 0) < expected_break_time_ms(block::DOUBLE_STONE_SLAB2, Some(0), 0, 0, 0));
    assert!(expected_break_time_ms(block::STANDING_SIGN, Some(279), 0, 0, 0) < expected_break_time_ms(block::STANDING_SIGN, Some(0), 0, 0, 0));
    assert!(expected_break_time_ms(block::JUKEBOX, Some(279), 0, 0, 0) < expected_break_time_ms(block::JUKEBOX, Some(0), 0, 0, 0));

    // L3: mining_fatigue_amplifier = 255 must NOT overflow u8!
    let fat_255 = expected_break_time_ms(block::STONE, None, 0, 0, 255);
    assert!(fat_255 >= 35 * 256);

    // M2: wall SKULL (0.75), floor SKULL (0.5), eyed END_PORTAL_FRAME ([0.8125, 1.0]), COCOA (0.75)
    for meta in 2..=5 {
        assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::SKULL, meta), 47), Some(0.75));
    }
    assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::SKULL, 1), 47), Some(0.5));
    assert_eq!(block_collision_top_y_for_protocol(BlockState::new(block::COCOA, 0), 47), Some(0.75));
    assert_eq!(
        block_collision_heights_for_protocol(BlockState::new(block::END_PORTAL_FRAME, 0x04), 47),
        [Some(0.8125), Some(1.0)]
    );
    assert_eq!(
        block_collision_heights_for_protocol(BlockState::new(block::END_PORTAL_FRAME, 0x00), 47),
        [Some(0.8125), None]
    );

    // M2: open trapdoor directly above a ladder is climbable on protocol >= 107, NOT on 47!
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::LADDER, 2));
    blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::TRAPDOOR, 0x04)); // open
    let world = map_world(blocks);
    assert!(is_climbable_at(&world, "world", BlockPos::new(0, 65, 0), 107));
    assert!(!is_climbable_at(&world, "world", BlockPos::new(0, 65, 0), 47));

    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p109 = setup_player(&engine, Location::new(0.5, 65.0, 0.5, 0.0, 0.0, false));
    engine.set_player_protocol(p109, 107);
    for i in 1..=5u64 {
        let v = engine.check_movement(p109, "world", Location::new(0.5, 65.0 + (i as f64) * 0.12, 0.5, 0.0, 0.0, false), &world, i * 50, i);
        assert!(v.is_empty(), "1.9+ climbing open trapdoor above ladder false-flagged: {:?}", v);
    }
}

#[test]
fn h8_killaura_180_flick_post_look_and_recent_wall_place_grace() {
    let mut blocks = StdMap::new();
    let wall_lo = BlockPos::new(0, 64, 1);
    let wall_hi = BlockPos::new(0, 65, 1);
    blocks.insert(wall_lo, BlockState::new(block::WOOL, 0));
    blocks.insert(wall_hi, BlockState::new(block::WOOL, 0));
    let wall_world = map_world(blocks);
    let flat = flat_ground();
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Legitimate 180° PvP flick-hit (UseEntity arrives before Move/Look, then stays facing
    //    opponent): 0 FP! Meanwhile repeating 0° -> Attack -> 180° -> 0° (Silent-Aim!) MUST flag!
    let flicker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 50, 1).is_empty());
    assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 1000, 20).is_empty());
    let v_atk = engine.check_attack(flicker, None, EntityId(10), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, 1010, 20);
    assert!(v_atk.is_empty(), "single 180° flick-hit false-flagged before Move/Look: {:?}", v_atk);
    // 15ms later, Move/Look arrives facing -Z (yaw=180) -> refunds killaura_fov_buffer!
    assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true), &flat, 1025, 21).is_empty());
    assert_eq!(engine.players.get(&flicker).unwrap().lock().killaura_fov_buffer, 0.0);
    // Staying facing -Z (yaw=180) for follow-up hits produces 0 FP!
    for i in 1..=5u64 {
        let t = 1025 + i * 100;
        assert!(engine.check_movement(flicker, "world", Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true), &flat, t, 21 + i * 2).is_empty());
        assert!(engine.check_attack(flicker, None, EntityId(10), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, t + 10, 21 + i * 2).is_empty());
    }
    // 1b. 1.8.9 Silent-Aim (`0° -> Attack -> 180° -> 0°` snap-back next tick): MUST flag SilentSnapBack!
    let silent = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(silent, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 50, 1).is_empty());
    assert!(engine.check_movement(silent, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 1000, 20).is_empty());
    let _ = engine.check_attack(silent, None, EntityId(10), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, 1010, 20);
    let _ = engine.check_movement(silent, "world", Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true), &flat, 1025, 21);
    let v_back = engine.check_movement(silent, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 1075, 22);
    assert!(
        v_back.iter().any(|v| v.check == CheckType::KillAura),
        "1.8.9 Silent-Aim snap-back after post-look must flag KillAura: {:?}",
        v_back
    );

    // 2. Real KillAura backwards cheat (NEVER turns to face victim): flags & cancels on 2nd hit!
    let ka = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(ka, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 50, 1).is_empty());
    let _ = engine.check_attack(ka, None, EntityId(11), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, 100, 2);
    let v_ka2 = engine.check_attack(ka, None, EntityId(11), Location::new(0.5, 64.0, -1.6, 0.0, 0.0, true), &flat, 250, 5);
    assert!(
        v_ka2.iter().any(|v| v.check == CheckType::KillAura && v.cancelled),
        "2nd unconfirmed backwards KillAura hit must flag & cancel: {:?}",
        v_ka2
    );

    // 3. Enemy Pop-Up Tower / wall-off placed right between attacker & victim: ZERO KillAura wall FP within grace!
    let pvp = setup_player(&engine, Location::new(0.5, 64.0, 0.2, 0.0, 0.0, true));
    engine.on_player_ping(pvp, 100);
    engine.record_recent_block_places_at("world", &[wall_lo, wall_hi], 1000);
    let v_wall_recent = engine.check_attack(pvp, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &wall_world, 1150, 23);
    assert!(
        v_wall_recent.iter().all(|v| v.check != CheckType::KillAura),
        "recently placed wall-off false-flagged KillAura wall occlusion: {:?}",
        v_wall_recent
    );
    // After grace expires (t=2500), wall occlusion MUST flag (2-hit buffer)!
    let _ = engine.check_attack(pvp, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &wall_world, 2500, 50);
    let v_wall_old = engine.check_attack(pvp, None, EntityId(12), Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true), &wall_world, 2550, 51);
    assert!(v_wall_old.iter().any(|v| v.check == CheckType::KillAura));
}

#[test]
fn h9_timer_no_pause_double_dip_and_117_stationary_30ms_caught() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1. Removing double-counted -= 50ms: 150ms pause must NOT drop timer_balance_ms below initial -150ms
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1000, 1).is_empty());
    assert!(engine.check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1200, 5).is_empty());
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!((d.timer_balance_ms - (-150.0)).abs() < 1e-6, "pause must not double-subtract 50ms from balance, got {}", d.timer_balance_ms);
        assert!((d.timer_pause_credit_ms - 150.0).abs() < 1e-6);
    }

    // 2. 1.17+ stationary 30ms Timer cheat (WITHOUT right-clicking) MUST flag Timer!
    for dt in [25u64, 30u64] {
        let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(cheater, 769);
        let mut flagged = false;
        let mut t = 1000u64;
        for i in 1..=35u64 {
            t += dt;
            let v = engine.check_movement(
                cheater,
                "world",
                Location::new(0.5, 64.0, 0.5, (i % 5) as f32, 0.0, true),
                &world,
                t,
                i,
            );
            if v.iter().any(|x| x.check == CheckType::Timer) {
                flagged = true;
            }
        }
        assert!(flagged, "1.17+ stationary {dt}ms Timer cheat must be caught!");
    }

    // 3. 1.17+ single pre-UseItem mid-air duplicate PosRot followed by record_right_click: 0 Fly/Timer FP!
    let legit117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(legit117, 769);
    let mut y = 64.0;
    let mut vy = 0.42;
    let mut t = 1000u64;
    for tick in 1..=10u64 {
        t += 50;
        y += vy;
        let on_g = y <= 64.0;
        if on_g {
            y = 64.0;
        }
        assert!(engine.check_movement(legit117, "world", Location::new(0.5, y, 0.5, 0.0, 0.0, on_g), &world, t, tick).is_empty());
        if tick == 2 || tick == 7 {
            // Dup PosRot arrives BEFORE UseItem (record_right_click)!
            let v_dup = engine.check_movement(legit117, "world", Location::new(0.5, y, 0.5, 5.0, 10.0, on_g), &world, t + 8, tick);
            assert!(v_dup.is_empty(), "1.17+ pre-UseItem mid-air dup PosRot false-flagged at tick {tick}: {:?}", v_dup);
            engine.record_right_click(legit117);
        }
        vy = (vy - 0.08) * 0.98;
    }
}

#[test]
fn h10_m1_m3_m4_m5_movement_physics_hardening() {
    let mut blocks = StdMap::new();
    // 1-block solid wall at (0, 64, 1) for H10 2-tick climb test
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE, 0));
    // Partial step surfaces for M1
    blocks.insert(BlockPos::new(10, 64, 1), BlockState::new(block::CARPET, 0));
    blocks.insert(BlockPos::new(12, 64, 1), BlockState::new(block::TRAPDOOR, 0));
    blocks.insert(BlockPos::new(14, 64, 1), BlockState::new(block::SNOW_LAYER, 2));
    blocks.insert(BlockPos::new(16, 64, 1), BlockState::new(block::CAKE, 0));
    blocks.insert(BlockPos::new(18, 64, 1), BlockState::new(block::FLOWER_POT, 0));
    blocks.insert(BlockPos::new(20, 64, 1), BlockState::new(block::DAYLIGHT_DETECTOR, 0));
    blocks.insert(BlockPos::new(22, 64, 1), BlockState::new(block::UNPOWERED_REPEATER, 0));
    // Water wall at x=30 for M3 inset test
    blocks.insert(BlockPos::new(30, 64, 0), BlockState::new(block::WATER, 0));
    // 2-block stone ceiling at x=40, y=66 for M4 flat-sprint test
    for z in 0..=8 {
        blocks.insert(BlockPos::new(40, 66, z), BlockState::new(block::STONE, 0));
    }
    // Non-ceiling blocks at y=66 for M4 exclusion test
    blocks.insert(BlockPos::new(50, 66, 0), BlockState::new(block::LADDER, 2));
    blocks.insert(BlockPos::new(52, 66, 0), BlockState::new(block::CARPET, 0));
    blocks.insert(BlockPos::new(54, 66, 0), BlockState::new(block::WATERLILY, 0));
    blocks.insert(BlockPos::new(56, 66, 0), BlockState::new(block::FLOWER_POT, 0));
    blocks.insert(BlockPos::new(58, 65, 0), BlockState::new(block::WOODEN_DOOR, 0x04)); // open lower half
    blocks.insert(BlockPos::new(58, 66, 0), BlockState::new(block::WOODEN_DOOR, 0x08)); // upper half
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. H10: 2-tick 1.0-block wall climb (+0.42 then +0.58 onto solid stone wall) MUST flag Fly!
    let climber = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_climb1 = engine.check_movement(
        climber,
        "world",
        Location::new(0.5, 64.42, 0.75, 0.0, 0.0, false),
        &world,
        50,
        1,
    );
    assert!(v_climb1.is_empty(), "climber tick 1 flagged: {v_climb1:?}");
    let v_climb = engine.check_movement(climber, "world", Location::new(0.5, 65.0, 1.15, 0.0, 0.0, true), &world, 100, 2);
    assert!(
        v_climb.iter().any(|x| x.check == CheckType::Fly),
        "2-tick +0.42/+0.58 1-block wall climb must trigger Fly: {:?}",
        v_climb
    );

    // 2. M1: Step-jump (dy=0.55) off Carpet/Trapdoor/Snow/Cake/FlowerPot/DaylightDetector/Repeater: ZERO FP!
    for x in [10.5_f64, 12.5, 14.5, 16.5, 18.5, 20.5, 22.5] {
        let sj = setup_player(&engine, Location::new(x, 64.0, 0.85, 0.0, 0.0, true));
        let v_sj = engine.check_movement(sj, "world", Location::new(x, 64.55, 1.35, 0.0, 0.0, false), &world, 50, 1);
        assert!(v_sj.is_empty(), "step-jump at x={x} false-flagged Fly: {:?}", v_sj);
    }

    // 3. M3: Standing flush at x=29.70 beside water at x=30 must NOT register as inside water!
    assert!(!is_in_medium("world", &Location::new(29.70, 64.0, 0.5, 0.0, 0.0, true), &world, is_liquid));
    assert!(is_in_medium("world", &Location::new(29.75, 64.0, 0.5, 0.0, 0.0, true), &world, is_liquid));

    // 4. M4: Flat-ground speed cheat (0.55 b/t, dy=0) under 2-block stone ceiling MUST flag Speed!
    let flat_ceil = setup_player(&engine, Location::new(40.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut flat_ceil_flagged = false;
    for i in 1..=6u64 {
        let v = engine.check_movement(flat_ceil, "world", Location::new(40.5, 64.0, 0.5 + (i as f64) * 0.55, 0.0, 0.0, true), &world, i * 50, i);
        if v.iter().any(|x| x.check == CheckType::Speed) {
            flat_ceil_flagged = true;
        }
    }
    assert!(flat_ceil_flagged, "flat-ground 0.55 b/t under ceiling without jumping must flag Speed");
    // Non-ceiling blocks excluded from has_ceiling_above
    for x in [50.5_f64, 52.5, 54.5, 56.5, 58.5] {
        assert!(
            !has_ceiling_above("world", &Location::new(x, 64.0, 0.5, 0.0, 0.0, true), false, 47, &world),
            "non-ceiling block at x={x} must not trigger has_ceiling_above"
        );
    }

    // 5. M5: Low-gravity drift cheat (+0.0299/tick) MUST flag Fly instead of compounding into 1.91-block jump!
    let lowg = setup_player(&engine, Location::new(70.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut ly = 64.0;
    let mut lvy = 0.42;
    let mut lowg_flagged = false;
    for tick in 1..=12u64 {
        ly += lvy;
        let v = engine.check_movement(lowg, "world", Location::new(70.5, ly, 0.5, 0.0, 0.0, false), &world, tick * 50, tick);
        if v.iter().any(|x| x.check == CheckType::Fly) {
            lowg_flagged = true;
        }
        lvy = (lvy - 0.08) * 0.98 + 0.0299;
    }
    assert!(lowg_flagged, "+0.0299/tick low-gravity drift cheat must be caught by Fly");
}

#[test]
fn m6_m9_m11_m12_l2_l3_validation_hotreload_refund_ban_and_cleanup() {
    let mut blocks = StdMap::new();
    // Encased safe ground at (0, 64..=65, 0) for L2 BadPackets setback lift test
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::STONE, 0));
    // Encased bed at (10, 64, 10) for L3 forged CANCEL test
    let bed = BlockPos::new(10, 64, 10);
    let front_wool = BlockPos::new(10, 64, 9);
    blocks.insert(bed, BlockState::new(block::BED, 0));
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in 0..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                blocks.insert(BlockPos::new(10 + dx, 64 + dy, 10 + dz), BlockState::new(block::WOOL, 0));
            }
        }
    }
    let world = map_world(blocks);
    let flat = flat_ground();

    // 1. M6: on_teleport_confirm_with_loc rejects NaN/OOB; update_player_look syncs stationary passenger yaw
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    let dest = Location::new(20.5, 64.0, 20.5, 0.0, 0.0, true);
    engine.on_player_teleport(p, "world", dest);
    engine.on_teleport_confirm_with_loc(p, 1, Some(Location::new(f64::NAN, 64.0, 0.0, 0.0, 0.0, true)));
    engine.on_teleport_confirm_with_loc(p, 2, Some(Location::new(20.5, 20_000.0, 20.5, 0.0, 0.0, true)));
    engine.on_teleport_confirm_with_loc(p, 3, Some(Location::new(20.5, 64.0, 20.5, 0.0, 95.0, true)));
    assert!(engine.has_pending_teleport(p), "invalid confirmed_loc must be rejected");
    assert_eq!(engine.players.get(&p).unwrap().lock().location, dest);

    let passenger = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.update_player_look(passenger, 180.0, 5.0);
    assert!(
        engine
            .check_attack(passenger, None, EntityId(1), Location::new(5.5, 64.0, -1.5, 0.0, 0.0, true), &flat, 100, 2)
            .is_empty(),
        "update_player_look must keep stationary passenger KillAura FOV synchronized"
    );

    // 2. M9: At 600ms ping + sprint, non-tx max_reach is strictly capped at 3.18 + 0.12 = 3.30
    //    (immune to high-ping spoof), and blatant_reach = max_reach + 0.25 = 3.55.
    //    Expanded box at z=4.23 gives dist = 4.23 - 0.40 - 0.50 = 3.33 (> 3.30, < 3.55 -> buffers hit 1!).
    let lag_atk = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(lag_atk, 600);
    engine.set_player_sprinting(lag_atk, true);
    let v_m9 = engine.check_attack(lag_atk, None, EntityId(2), Location::new(0.5, 64.0, 4.23, 0.0, 0.0, true), &flat, 200, 4);
    assert!(
        v_m9.iter().all(|v| v.check != CheckType::Reach),
        "marginal Reach (max_reach + 0.03) at 600ms ping must buffer on hit 1 instead of instant blatant: {:?}",
        v_m9
    );

    // 3. M11: aabbs_in_window caps prev_before to window_ms+250ms & skips >8-block interpolation;
    //    sync_passenger_position clears history on world switch or >8-block jump
    let vic = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    {
        let entry = engine.players.get(&vic).unwrap();
        let mut d = entry.lock();
        d.position_history.clear();
        d.push_position_sample("world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), 100);
        d.push_position_sample("world", Location::new(50.5, 64.0, 0.5, 0.0, 0.0, true), 900);
        // At now_ms=1000, window_ms=200 -> prev_before_cutoff=550, so t=100 is excluded!
        let boxes = d.aabbs_in_window(Some("world"), 1000, 200);
        assert_eq!(boxes.len(), 1, "stale prev_before (>window+250ms) must be excluded");
        // Even within window, 50-block jump (dist_sq=2500 > 64) must NOT interpolate!
        let boxes_wide = d.aabbs_in_window(Some("world"), 1000, 1000);
        assert_eq!(boxes_wide.len(), 2, "dist_sq > 64 must not inject interpolated ghost AABBs");
    }
    engine.sync_passenger_position(vic, "world", Location::new(100.5, 64.0, 0.5, 0.0, 0.0, false), 1100);
    assert_eq!(engine.players.get(&vic).unwrap().lock().position_history.len(), 1);

    // 4. M12: enabled false -> true hot-reload tracks location cleanly; refund_violation_vl;
    //    revert_cancelled_setback pushes position_history; ban respects auto_kick_enabled=false!
    let mut cfg = AnticheatConfig {
        enabled: false,
        auto_kick_enabled: false,
        ..Default::default()
    };
    cfg.checks.get_mut("fly").unwrap().punish_action = "ban".to_string();
    cfg.checks.get_mut("fly").unwrap().max_vl = 2.0;
    let hr = AnticheatEngine::new(cfg.clone());
    let mover = Uuid::new_v4();
    hr.on_player_join(mover, "Mover", "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), GameMode::Survival);
    for tick in 1..=6 {
        hr.tick_decay(tick);
    }
    // Walk to x=50 while anticheat is disabled
    assert!(hr.check_movement(mover, "world", Location::new(50.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 1000, 20).is_empty());
    // Hot-reload enabled = true
    cfg.enabled = true;
    hr.update_config(cfg);
    // Normal step at x=50.75 must produce ZERO violations/setbacks!
    let v_after_reload = hr.check_movement(mover, "world", Location::new(50.75, 64.0, 0.5, 0.0, 0.0, true), &flat, 1050, 21);
    assert!(v_after_reload.is_empty(), "enabled false->true hot-reload caused setback: {:?}", v_after_reload);

    // ban with auto_kick_enabled = false degrades to Setback (not Ban!)
    let v_ban_deg = hr.check_movement(mover, "world", Location::new(50.75, 68.0, 0.5, 0.0, 0.0, false), &flat, 1100, 22);
    assert!(
        v_ban_deg.iter().any(|v| v.check == CheckType::Fly && matches!(v.action, ViolationAction::Setback(_))),
        "ban with auto_kick_enabled=false must degrade to Setback: {:?}",
        v_ban_deg
    );
    // refund_violation_vl refunds exact VL and removes entry at 0
    let fly_added_vl = v_ban_deg
        .iter()
        .find(|v| v.check == CheckType::Fly)
        .expect("Fly violation expected")
        .added_vl;
    hr.refund_violation_vl(mover, CheckType::Fly, fly_added_vl);
    assert!(!hr.get_violations(mover).contains_key(&CheckType::Fly));

    // revert_cancelled_setback pushes `to` into position_history
    let hist_before = hr.players.get(&mover).unwrap().lock().position_history.len();
    hr.revert_cancelled_setback(mover, Location::new(51.0, 64.0, 0.5, 0.0, 0.0, true));
    let hist_after = hr.players.get(&mover).unwrap().lock().position_history.len();
    assert_eq!(hist_after, hist_before + 1);

    // 5. L2: BadPackets |y| > 10_000.0 + safe-ground unobstructed lift on BadPackets setback
    let bp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let v_bp = engine.check_movement(bp_p, "world", Location::new(0.5, 15_000.0, 0.5, 0.0, 0.0, false), &world, 50, 1);
    let bp_sb = v_bp.iter().find_map(|v| v.setback_to).expect("BadPackets setback expected");
    assert!(bp_sb.y >= 66.0, "BadPackets setback must lift encased safe_ground, got {:?}", bp_sb);

    // 6. L3: Forged CANCEL without START must NOT suppress BedFucker; reset_on_teleport clears dig/bed-LOS
    let forger = setup_player(&engine, Location::new(10.5, 64.0, 8.2, 0.0, 25.0, true));
    let _ = engine.check_dig(forger, "world", front_wool, dig_status::CANCEL, 2, &world, 1000, 20);
    let v_forged = engine.check_dig(forger, "world", bed, dig_status::START, 2, &world, 1050, 21);
    assert!(
        v_forged.iter().any(|v| v.check == CheckType::BedFucker),
        "forged CANCEL without prior START must NOT suppress BedFucker!"
    );
    {
        let entry = engine.players.get(&forger).unwrap();
        let mut d = entry.lock();
        d.dig_start_bed_los_clear = true;
        d.dig_start_bed_pos = Some(bed);
        d.digging_target = Some(bed);
        d.reset_on_teleport("world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(!d.dig_start_bed_los_clear);
        assert!(d.dig_start_bed_pos.is_none());
        assert!(d.digging_target.is_none());
        assert!(d.digging_start_ms.is_none());
    }
}

#[test]
fn nofall_recent_world_place_and_ledge_edge_landing_zero_fp() {
    let mut blocks = StdMap::new();
    let bridge_block = BlockPos::new(1, 63, 0);
    blocks.insert(bridge_block, BlockState::new(block::WOOL, 0));
    // Void everywhere else (only block at (1, 63, 0), top y = 64.0)
    let void_ledge_world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
        *blocks.get(&pos).unwrap_or(&BlockState::AIR)
    });
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Falling onto a just-placed Fast Bridge / Pop-Up Tower / Bridge Egg block with
    //    on_ground = false within eff_ping_ms + 300ms must NOT false-flag NoFall.
    let p = setup_player(&engine, Location::new(1.5, 70.0, 0.5, 0.0, 0.0, false));
    engine.on_player_ping(p, 120);
    let mut y = 70.0;
    let mut vy = 0.0;
    for tick in 1..=4u64 {
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        y += vy;
        assert!(engine
            .check_movement(
                p,
                "world",
                Location::new(1.5, y, 0.5, 0.0, 0.0, false),
                &void_ledge_world,
                1000 + tick * 50,
                tick,
            )
            .is_empty());
    }
    engine.record_recent_block_places_at("world", &[bridge_block], 1210);
    {
        engine.players.get(&p).unwrap().lock().location.y = 64.55;
    }
    let v_recent = engine.check_movement(
        p,
        "world",
        Location::new(1.5, 64.0, 0.5, 0.0, 0.0, false),
        &void_ledge_world,
        1250, // 40ms <= 120 + 300ms
        5,
    );
    assert!(
        v_recent.iter().all(|v| v.check != CheckType::NoFall),
        "landing onto recently placed bridge block false-flagged NoFall: {:?}",
        v_recent
    );

    // 2. Once the recent_world_places window expires (> eff_ping_ms + 300ms), hard landing
    //    on the same block with on_ground = false STILL flags NoFall!
    let cheater = setup_player(&engine, Location::new(1.5, 70.0, 0.5, 0.0, 0.0, false));
    engine.on_player_ping(cheater, 120);
    let mut cy = 70.0;
    let mut cvy = 0.0;
    for tick in 1..=4u64 {
        cvy = (cvy - 0.08) * MC_GRAVITY_DRAG;
        cy += cvy;
        assert!(engine
            .check_movement(
                cheater,
                "world",
                Location::new(1.5, cy, 0.5, 0.0, 0.0, false),
                &void_ledge_world,
                2000 + tick * 50,
                20 + tick,
            )
            .is_empty());
    }
    {
        engine.players.get(&cheater).unwrap().lock().location.y = 64.55;
    }
    let v_expired1 = engine.check_movement(
        cheater,
        "world",
        Location::new(1.5, 64.0, 0.5, 0.0, 0.0, false),
        &void_ledge_world,
        2250, // 1040ms > 120 + 300ms
        25,
    );
    assert!(v_expired1.iter().all(|v| v.check != CheckType::NoFall));
    {
        let entry = engine.players.get(&cheater).unwrap();
        let mut d = entry.lock();
        assert!(d.nofall_buffer >= 1.0);
        d.location.y = 64.55;
        d.air_ticks = 4;
        d.predicted_vy = -0.55;
    }
    let v_expired = engine.check_movement(
        cheater,
        "world",
        Location::new(1.5, 64.0, 0.5, 0.0, 0.0, false),
        &void_ledge_world,
        2300,
        26,
    );
    assert!(
        v_expired.iter().any(|v| v.check == CheckType::NoFall),
        "expired recent-place block with spoofed on_ground=false must still flag NoFall: {:?}",
        v_expired
    );

    // 3. Vanilla Y-before-XZ ledge-edge landing: falling past bx=0 (prev.x=0.65 -> no block
    //    under prev XZ) and sliding horizontally onto ledge at bx=1 (to.x=0.75, y=64.0,
    //    on_ground=false) must NOT false-flag NoFall!
    let ledge_p = setup_player(&engine, Location::new(0.65, 70.0, 0.5, 0.0, 0.0, false));
    let mut ly = 70.0;
    let mut lvy = 0.0;
    for tick in 1..=4u64 {
        lvy = (lvy - 0.08) * MC_GRAVITY_DRAG;
        ly += lvy;
        assert!(engine
            .check_movement(
                ledge_p,
                "world",
                Location::new(0.65, ly, 0.5, 0.0, 0.0, false),
                &void_ledge_world,
                3000 + tick * 50,
                40 + tick,
            )
            .is_empty());
    }
    {
        engine.players.get(&ledge_p).unwrap().lock().location.y = 64.55;
    }
    let v_ledge = engine.check_movement(
        ledge_p,
        "world",
        Location::new(0.75, 64.0, 0.5, 0.0, 0.0, false),
        &void_ledge_world,
        3250,
        45,
    );
    assert!(
        v_ledge.iter().all(|v| v.check != CheckType::NoFall),
        "vanilla Y-before-XZ ledge-edge landing false-flagged NoFall: {:?}",
        v_ledge
    );
}

#[test]
fn scaffold_recent_world_break_by_other_exempt_while_self_break_and_air_flagged() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WOOL, 0));
    // (0, 63, 1) was just broken to AIR; (0, 63, 2) was absorbed WATER
    let world = ClosureBlockLookup(move |_w: &str, pos: BlockPos| {
        *blocks.get(&pos).unwrap_or(&BlockState::AIR)
    });
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 60.0, true));
    engine.on_player_ping(p, 100);
    let other = Uuid::new_v4();
    let ref_pos = BlockPos::new(0, 63, 1);
    let target_pos = BlockPos::new(0, 64, 1);

    // 1. Another player breaks `ref_pos` (WOOL -> AIR); placing against it within
    //    eff_ping_ms + 300ms must NOT emit a Scaffold violation.
    engine.record_recent_block_breaks_at_by(
        "world",
        &[(ref_pos, BlockState::new(block::WOOL, 0))],
        1000,
        Some(other),
    );
    let v_other_break =
        engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 1200);
    assert!(
        v_other_break.iter().all(|v| v.check != CheckType::Scaffold),
        "recent break by another player false-flagged Scaffold: {:?}",
        v_other_break
    );

    // Explosion (breaker = None) within window also exempts Scaffold AirPlace
    engine.record_recent_block_breaks_at_by(
        "world",
        &[(ref_pos, BlockState::new(block::WOOL, 0))],
        2000,
        None,
    );
    let v_explosion =
        engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 2350);
    assert!(
        v_explosion.iter().all(|v| v.check != CheckType::Scaffold),
        "recent explosion break false-flagged Scaffold: {:?}",
        v_explosion
    );

    // 2. After eff_ping_ms + 300ms expires (2000 + 400 < 2500), AirPlace MUST still flag!
    let v_expired =
        engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 2500);
    assert!(
        v_expired.iter().any(|v| v.check == CheckType::Scaffold),
        "expired recent break must still flag Scaffold AirPlace"
    );

    // 3. Self-broken block (breaker == Some(p)) MUST STILL flag Scaffold AirPlace!
    engine.record_recent_block_breaks_at_by(
        "world",
        &[(ref_pos, BlockState::new(block::WOOL, 0))],
        3000,
        Some(p),
    );
    let v_self =
        engine.check_block_place(p, "world", target_pos, Direction::Up.to_u8(), &world, 3050);
    assert!(
        v_self.iter().any(|v| v.check == CheckType::Scaffold),
        "self-broken reference block must NOT exempt Scaffold AirPlace"
    );

    // 4. Recently removed non-placeable block (e.g. sponge-absorbed WATER) MUST STILL flag!
    let water_ref = BlockPos::new(0, 63, 2);
    engine.record_recent_block_breaks_at_by(
        "world",
        &[(water_ref, BlockState::new(block::WATER, 0))],
        4000,
        None,
    );
    let v_water = engine.check_block_place(
        p,
        "world",
        BlockPos::new(0, 64, 2),
        Direction::Up.to_u8(),
        &world,
        4050,
    );
    assert!(
        v_water.iter().any(|v| v.check == CheckType::Scaffold),
        "recently removed liquid must NOT exempt Scaffold AirPlace"
    );
}

#[test]
fn phase_still_inside_non_minimum_axis_escape_allowed() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(10, 64, 0), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let empty = HashMap::new();

    // Player deeply overlapping block (10, 64, 0) at x=10.0, y=64.0, z=0.5:
    // shrunk AABB: x=[9.76, 10.24] (ox=0.24 >= 0.15, min axis!), y=[64.1, 65.7] (oy=0.90), z=[0.26, 0.74] (oz=0.48)
    let prev = Location::new(10.0, 64.0, 0.5, 0.0, 0.0, true);

    // 1. Escaping strictly UP (oy shrinks 0.90 -> 0.48 while min axis ox stays 0.24): StillInside!
    let up_escape = Location::new(10.0, 64.42, 0.5, 0.0, 0.0, false);
    assert_eq!(
        check_phase_detailed("world", &prev, &up_escape, false, 47, false, 0.0, &empty, 100, 0, &world),
        PhaseResult::StillInside,
        "jumping up out of an overlapping block must be recognized as escaping (StillInside)"
    );

    // 2. Escaping strictly along Z (oz shrinks 0.48 -> 0.34 while min axis ox stays 0.24): StillInside!
    let z_escape = Location::new(10.0, 64.0, 0.90, 0.0, 0.0, true);
    assert_eq!(
        check_phase_detailed("world", &prev, &z_escape, false, 47, false, 0.0, &empty, 100, 0, &world),
        PhaseResult::StillInside,
        "stepping out along non-minimum Z axis must be recognized as escaping (StillInside)"
    );

    // 3. Staying stationary inside block (depth <= prev_depth + 1e-4): StillInside (does not escalate)!
    assert_eq!(
        check_phase_detailed("world", &prev, &prev, false, 47, false, 0.0, &empty, 100, 0, &world),
        PhaseResult::StillInside,
        "staying stationary inside a solid block without deepening must remain StillInside"
    );

    // 4. Moving deeper along X while jumping UP (ox increases 0.24 -> 0.34): STILL DeepPhase!
    let deeper_x = Location::new(10.10, 64.42, 0.5, 0.0, 0.0, false);
    assert_eq!(
        check_phase_detailed("world", &prev, &deeper_x, false, 47, false, 0.0, &empty, 100, 0, &world),
        PhaseResult::DeepPhase,
        "increasing overlap on X while escaping on Y must still trigger DeepPhase"
    );
}

#[test]
fn fly_and_step_high_speed_graze_continuation_zero_fp_and_cheat_caught() {
    let mut blocks = StdMap::new();
    // Slime launchpad at (0, 63, 0) (top 64.0) and a bridge block at (0, 70, 1) (top 71.0)
    // that the player grazes horizontally on tick 5 after slime_grace_ticks has expired!
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::SLIME, 0));
    blocks.insert(BlockPos::new(0, 70, 1), BlockState::new(block::WOOL, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Legitimate Slime bounce grazing bridge top at y~71.0 on tick 5 (slime_grace_ticks == 0),
    //    then continuing upward mid-air along exact gravity on tick 6+ (dy > 0.625): ZERO FP!
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.39, 0.0, 0.0, true));
    let mut y = 64.0;
    let mut z = 0.39;
    let mut vy = 1.62;
    let mut vz = 0.0;
    let mut saw_graze = false;
    for tick in 1..=12u64 {
        y += vy;
        // Accelerate smoothly forward in air (`0.026 * 0.98`) on ticks 1..=5 so player AABB
        // reaches z >= 0.72 and overlaps bridge at (0, 70, 1) (top=71.0) right as y passes ~71.014!
        if tick <= 5 {
            vz = vz * 0.91 + 0.026 * 0.98;
        } else {
            vz *= 0.91;
        }
        z += vz;
        let v = engine.check_movement(
            p,
            "world",
            Location::new(0.5, y, z, 0.0, 0.0, false),
            &world,
            tick * 50,
            tick,
        );
        assert!(
            v.is_empty(),
            "high-speed bounce grazing bridge top false-flagged on tick {tick} (y={y:.3}, dy={vy:.3}): {:?}",
            v
        );
        if engine.players.get(&p).unwrap().lock().prev_was_high_speed_graze {
            saw_graze = true;
        }
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
    }
    assert!(
        saw_graze,
        "test trajectory must actually exercise high_speed_graze on the bridge top"
    );
    assert!(
        !engine.players.get(&p).unwrap().lock().prev_was_high_speed_graze,
        "prev_was_high_speed_graze must be cleared once mid-air continuation completes"
    );

    // 2. Cheater exploiting a high_speed_graze tick by boosting ABOVE gravity on tick N+1
    //    MUST STILL be caught by Fly / Step!
    let cheater = setup_player(&engine, Location::new(0.5, 64.0, 0.39, 0.0, 0.0, true));
    let mut cy = 64.0;
    let mut cz = 0.39;
    let mut cvy = 1.62;
    let mut cvz = 0.0;
    let mut graze_tick = None;
    for tick in 1..=8u64 {
        cy += cvy;
        cvz = cvz * 0.91 + 0.026 * 0.98;
        cz += cvz;
        let v = engine.check_movement(
            cheater,
            "world",
            Location::new(0.5, cy, cz, 0.0, 0.0, false),
            &world,
            tick * 50,
            tick,
        );
        assert!(v.is_empty(), "cheater warm-up tick {tick} false-flagged: {:?}", v);
        if engine.players.get(&cheater).unwrap().lock().prev_was_high_speed_graze {
            graze_tick = Some(tick);
            break;
        }
        cvy = (cvy - 0.08) * MC_GRAVITY_DRAG;
    }
    let gt = graze_tick.expect("expected cheater trajectory to hit high_speed_graze");
    // On tick gt+1, boost way above expected gravity (+2.0 instead of ~1.0)
    let v_cheat = engine.check_movement(
        cheater,
        "world",
        Location::new(0.5, cy + 2.0, cz + cvz * 0.91, 0.0, 0.0, false),
        &world,
        (gt + 1) * 50,
        gt + 1,
    );
    assert!(
        v_cheat
            .iter()
            .any(|v| matches!(v.check, CheckType::Fly | CheckType::Step)),
        "boosting upward above gravity after high_speed_graze must still flag Fly/Step: {:?}",
        v_cheat
    );
}

#[test]
fn bedfucker_miner_fatigue_and_water_extended_start_verified_and_recent_place_finish() {
    let bed = BlockPos::new(5, 64, 2);
    let wall_placed = std::sync::atomic::AtomicBool::new(false);
    let water_active = std::sync::atomic::AtomicBool::new(false);
    let dyn_world = ClosureBlockLookup(|_w: &str, pos: BlockPos| {
        if pos.y <= 63 {
            return BlockState::new(block::STONE, 0);
        }
        if pos == bed {
            return BlockState::new(block::BED, 0);
        }
        if water_active.load(Ordering::Relaxed)
            && pos.x == 5
            && (64..=65).contains(&pos.y)
            && pos.z == 0
        {
            return BlockState::new(block::WATER, 0);
        }
        if wall_placed.load(Ordering::Relaxed)
            && (4..=6).contains(&pos.x)
            && (64..=65).contains(&pos.y)
            && (1..=3).contains(&pos.z)
        {
            return BlockState::new(block::WOOL, 0);
        }
        BlockState::AIR
    });
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. Miner Fatigue II slow bed break (~3350ms > old 1500ms cap): defender covers peephole
    //    mid-break -> FINISH at +3400ms must NOT false-flag BedFucker!
    let mf_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    engine.apply_potion_effect(mf_p, 4, 1, 200); // Mining Fatigue II
    assert!(engine
        .check_dig_with_tool(mf_p, "world", bed, dig_status::START, 2, Some(0), 0, &dyn_world, 1000, 20)
        .is_empty());
    wall_placed.store(true, Ordering::Relaxed);
    let v_mf = engine.check_dig_with_tool(
        mf_p,
        "world",
        bed,
        dig_status::FINISH,
        2,
        Some(0),
        0,
        &dyn_world,
        4400, // 3400ms > old 1500ms timeout
        88,
    );
    assert!(
        v_mf.iter().all(|v| v.check != CheckType::BedFucker),
        "Miner Fatigue II bed break false-flagged BedFucker: {:?}",
        v_mf
    );

    // 2. Underwater bed break (~1500-2000ms > old 1500ms cap): defender covers peephole -> ZERO FP!
    wall_placed.store(false, Ordering::Relaxed);
    water_active.store(true, Ordering::Relaxed);
    let water_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    assert!(engine
        .check_dig(water_p, "world", bed, dig_status::START, 2, &dyn_world, 1000, 20)
        .is_empty());
    wall_placed.store(true, Ordering::Relaxed);
    let v_water = engine.check_dig(
        water_p,
        "world",
        bed,
        dig_status::FINISH,
        2,
        &dyn_world,
        2800, // 1800ms > old 1500ms timeout
        56,
    );
    assert!(
        v_water.iter().all(|v| v.check != CheckType::BedFucker),
        "underwater bed break false-flagged BedFucker: {:?}",
        v_water
    );

    // 3. Dry, on-ground, no-fatigue bed break delayed 5000ms behind an old wall MUST STILL flag!
    wall_placed.store(false, Ordering::Relaxed);
    water_active.store(false, Ordering::Relaxed);
    let stale_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    assert!(engine
        .check_dig(stale_p, "world", bed, dig_status::START, 2, &dyn_world, 1000, 20)
        .is_empty());
    wall_placed.store(true, Ordering::Relaxed);
    let v_stale =
        engine.check_dig(stale_p, "world", bed, dig_status::FINISH, 2, &dyn_world, 6000, 120);
    assert!(
        v_stale.iter().any(|v| v.check == CheckType::BedFucker),
        "stale 5000ms dry FINISH behind non-recent wall must still flag BedFucker: {:?}",
        v_stale
    );

    // 4. Verified START + defender places wool right before FINISH even past 12000ms:
    //    recent_world_places exemption on FINISH prevents FP, whereas raw FINISH without START flags!
    wall_placed.store(false, Ordering::Relaxed);
    let slow_p = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    engine.on_player_ping(slow_p, 100);
    assert!(engine
        .check_dig(slow_p, "world", bed, dig_status::START, 2, &dyn_world, 1000, 20)
        .is_empty());
    wall_placed.store(true, Ordering::Relaxed);
    let mut wall_cells = Vec::new();
    for x in 4..=6 {
        for y in 64..=65 {
            for z in 1..=3 {
                let p = BlockPos::new(x, y, z);
                if p != bed {
                    wall_cells.push(p);
                }
            }
        }
    }
    engine.record_recent_block_places_at("world", &wall_cells, 15_900);
    let v_recent_fin =
        engine.check_dig(slow_p, "world", bed, dig_status::FINISH, 2, &dyn_world, 16_000, 320);
    assert!(
        v_recent_fin.iter().all(|v| v.check != CheckType::BedFucker),
        "verified START with freshly placed wall on FINISH false-flagged BedFucker: {:?}",
        v_recent_fin
    );
    // Raw FINISH without verified START through the same freshly placed wall MUST flag!
    let no_start = setup_player(&engine, Location::new(5.5, 64.0, 0.2, 0.0, 20.0, true));
    let v_raw =
        engine.check_dig(no_start, "world", bed, dig_status::FINISH, 2, &dyn_world, 16_000, 320);
    assert!(
        v_raw.iter().any(|v| v.check == CheckType::BedFucker),
        "raw FINISH without verified START must flag BedFucker even on recently placed wall"
    );
}

#[test]
fn respawn_clears_pending_knockbacks_and_tick_decay_clears_slowness_and_prunes_maps() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // 1. on_player_respawn clears pending_knockbacks
    engine.register_knockback(p, 0.8, 0.4, 0.0);
    assert!(!engine.players.get(&p).unwrap().lock().pending_knockbacks.is_empty());
    engine.on_player_respawn(p);
    assert!(
        engine.players.get(&p).unwrap().lock().pending_knockbacks.is_empty(),
        "on_player_respawn must clear pending_knockbacks"
    );

    // 2. tick_decay zeroes slowness_active_after_ms when slowness expires
    engine.apply_potion_effect(p, 2, 0, 2); // Slowness I for 2 ticks
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.slowness_amplifier, 1);
        assert!(d.slowness_active_after_ms > 0);
    }
    engine.tick_decay(10);
    engine.tick_decay(11);
    engine.flush_player_decay(p);
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.slowness_amplifier, 0);
        assert_eq!(
            d.slowness_active_after_ms, 0,
            "tick_decay must zero slowness_active_after_ms on expiry"
        );
    }

    // 3. Nested recent_world_places & recent_world_breaks prune cleanly and drop empty world maps
    engine.record_recent_block_places_at("arena1", &[BlockPos::new(1, 64, 1)], 100);
    engine.record_recent_block_breaks_at_by(
        "arena1",
        &[(BlockPos::new(2, 64, 2), BlockState::new(block::WOOL, 0))],
        100,
        None,
    );
    assert!(engine.recent_world_places.contains_world("arena1"));
    assert!(engine.recent_world_breaks.contains_world("arena1"));
    // Insert a newer entry > 1500ms later to trigger pruning of expired entries
    engine.record_recent_block_places_at("arena2", &[BlockPos::new(3, 64, 3)], 2500);
    engine.record_recent_block_breaks_at_by(
        "arena2",
        &[(BlockPos::new(4, 64, 4), BlockState::new(block::STONE, 0))],
        2500,
        None,
    );
    assert!(!engine.recent_world_places.contains_world("arena1"));
    assert!(engine.recent_world_places.contains_world("arena2"));
    assert!(!engine.recent_world_breaks.contains_world("arena1"));
    assert!(engine.recent_world_breaks.contains_world("arena2"));
}

#[test]
fn bw_lobby_east_parkour_consecutive_plus_one_jumps_zero_false_positive() {
    use a05777mc_world::map_builder::{
        build_bw_lobby_in_memory, ParkourPad, BW_LOBBY_PARKOUR_PADS, BW_LOBBY_PARKOUR_TAKEOFF,
    };

    let world = build_bw_lobby_in_memory();
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    let mut route: Vec<ParkourPad> = Vec::with_capacity(1 + BW_LOBBY_PARKOUR_PADS.len());
    route.push(BW_LOBBY_PARKOUR_TAKEOFF);
    route.extend_from_slice(&BW_LOBBY_PARKOUR_PADS);

    let mut cur_x = 16.8;
    let mut cur_y = BW_LOBBY_PARKOUR_TAKEOFF.standing_y(); // 65.0
    let mut cur_z = 1.0;

    let runner = Uuid::new_v4();
    engine.on_player_join(
        runner,
        "ParkourRunner",
        "bw_lobby",
        Location::new(cur_x, cur_y, cur_z, -90.0, 0.0, true),
        GameMode::Adventure,
    );
    // Expire initial join grace completely so all checks run at full sensitivity.
    let mut tick = 1u64;
    for _ in 0..6 {
        engine.tick_decay(tick);
        tick += 1;
    }
    engine.set_player_sprinting(runner, true);

    // Authentic vanilla Minecraft 1.8.9–26.4+ 9-tick +1 jump vertical trajectory
    // (vy0 = 0.42, vy = (vy - 0.08) * 0.98; tick 8 is y+1.0244, tick 9 lands cleanly at y+1.0).
    let mut jump_y_offsets = Vec::with_capacity(8);
    let mut rel_y = 0.0;
    let mut vy = 0.42;
    for _ in 0..8 {
        rel_y += vy;
        jump_y_offsets.push(rel_y);
        vy = (vy - 0.08) * 0.98;
    }
    // Exact geometric sums for 8 air ticks under vanilla `0.91` air drag:
    //   `AIR_CARRY = sum_{k=0..7} 0.91^k`, `AIR_ACCEL_SUM = sum_{k=1..=8} sum_{j=0..k-1} 0.91^j`
    let mut air_carry = 0.0_f64;
    let mut air_accel_sum = 0.0_f64;
    let mut pow91 = 1.0_f64;
    for _ in 0..8 {
        air_carry += pow91;
        air_accel_sum += air_carry;
        pow91 *= 0.91;
    }

    let mut vx = 0.0_f64;
    let mut vz = 0.0_f64;
    let mut last_yaw = -90.0_f32;

    for (jump_idx, pair) in route.windows(2).enumerate() {
        let prev = pair[0];
        let next = pair[1];
        assert_eq!(next.y - prev.y, 1, "parkour jump {jump_idx} must be Δy = +1");

        // Pick clean takeoff edge on `prev` facing `next` and landing point solidly inside `next`.
        let (takeoff_x, takeoff_z) = if jump_idx == 0 {
            (16.8, 1.0)
        } else {
            let inset = 0.20;
            (
                next.center_x()
                    .clamp(prev.min_x as f64 + inset, prev.max_x_exclusive() as f64 - inset),
                next.center_z()
                    .clamp(prev.min_z as f64 + inset, prev.max_z_exclusive() as f64 - inset),
            )
        };
        let land_inset = 0.25;
        let land_x = prev
            .center_x()
            .clamp(next.min_x as f64 + land_inset, next.max_x_exclusive() as f64 - land_inset);
        let land_z = prev
            .center_z()
            .clamp(next.min_z as f64 + land_inset, next.max_z_exclusive() as f64 - land_inset);

        let raw_jdx = land_x - takeoff_x;
        let raw_jdz = land_z - takeoff_z;
        let raw_jdist = raw_jdx.hypot(raw_jdz).max(1e-6);
        let (jux, juz) = (raw_jdx / raw_jdist, raw_jdz / raw_jdist);

        // 1. Authentic vanilla ground run-up on `prev` pad: steer smoothly to staging point behind
        //    `takeoff`, settle velocity, then accelerate straight along the jump vector to takeoff.
        let stage_x = (takeoff_x - jux * 0.55)
            .clamp(prev.min_x as f64 + 0.18, prev.max_x_exclusive() as f64 - 0.18);
        let stage_z = (takeoff_z - juz * 0.55)
            .clamp(prev.min_z as f64 + 0.18, prev.max_z_exclusive() as f64 - 0.18);
        engine.set_player_sprinting(runner, false);
        for _ in 0..40 {
            let rx = stage_x - cur_x;
            let rz = stage_z - cur_z;
            let rem = rx.hypot(rz);
            let spd = vx.hypot(vz);
            if rem < 0.05 && spd < 0.02 {
                break;
            }
            // Desired next displacement moves toward `stage` while damping excess speed
            let desired_dx = if rem < 0.12 { rx } else { (rx / rem) * 0.14 };
            let desired_dz = if rem < 0.12 { rz } else { (rz / rem) * 0.14 };
            let mut ax = desired_dx - vx;
            let mut az = desired_dz - vz;
            let amag = ax.hypot(az);
            let max_walk_a = 0.098_f64;
            if amag > max_walk_a {
                ax *= max_walk_a / amag;
                az *= max_walk_a / amag;
            }
            if amag > 1e-6 {
                last_yaw = (-ax).atan2(az).to_degrees() as f32;
            }
            let disp_x = vx + ax;
            let disp_z = vz + az;
            cur_x += disp_x;
            cur_z += disp_z;
            engine.tick_decay(tick);
            let v = engine.check_movement(
                runner,
                "bw_lobby",
                Location::new(cur_x, cur_y, cur_z, last_yaw, 0.0, true),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "ground approach before jump {jump_idx} tick {tick} false-flagged: {v:?}"
            );
            vx = disp_x * 0.546;
            vz = disp_z * 0.546;
            tick += 1;
        }
        // Sprint straight along `(jux, juz)` up to the takeoff edge on `prev`.
        engine.set_player_sprinting(runner, true);
        let jump_yaw = (-jux).atan2(juz).to_degrees() as f32;
        for _ in 0..8 {
            let disp_x = vx + jux * 0.1274;
            let disp_z = vz + juz * 0.1274;
            let nx = cur_x + disp_x;
            let nz = cur_z + disp_z;
            let proj_rem = (takeoff_x - nx) * jux + (takeoff_z - nz) * juz;
            if nx < prev.min_x as f64 + 0.15
                || nx > prev.max_x_exclusive() as f64 - 0.15
                || nz < prev.min_z as f64 + 0.15
                || nz > prev.max_z_exclusive() as f64 - 0.15
                || proj_rem < -0.05
            {
                break;
            }
            cur_x = nx;
            cur_z = nz;
            engine.tick_decay(tick);
            let v = engine.check_movement(
                runner,
                "bw_lobby",
                Location::new(cur_x, cur_y, cur_z, jump_yaw, 0.0, true),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "sprint run-up before jump {jump_idx} tick {tick} false-flagged: {v:?}"
            );
            vx = disp_x * 0.546;
            vz = disp_z * 0.546;
            tick += 1;
        }

        // 2. Execute exact 9-tick vanilla +1 jump from `(cur_x, cur_z)` onto `(land_x, land_z)`.
        let jdx = land_x - cur_x;
        let jdz = land_z - cur_z;
        let jdist = jdx.hypot(jdz).max(1e-6);
        let (ux, uz) = (jdx / jdist, jdz / jdist);
        let yaw = (-jdx).atan2(jdz).to_degrees() as f32;
        last_yaw = yaw;

        // Solve exact constant air steering `(ax, az)` for sprint-jump (with fallback to walk-jump
        // for very short pads) so the runner lands squarely on `(land_x, land_z)`.
        let sprint_d0x = vx + ux * (0.20 + 0.1274);
        let sprint_d0z = vz + uz * (0.20 + 0.1274);
        let sprint_ax = (jdx - sprint_d0x * (1.0 + 0.546 * air_carry)) / air_accel_sum;
        let sprint_az = (jdz - sprint_d0z * (1.0 + 0.546 * air_carry)) / air_accel_sum;
        let use_sprint = sprint_ax.hypot(sprint_az) <= 0.0254;
        engine.set_player_sprinting(runner, use_sprint);
        let (d0x, d0z, air_ax, air_az) = if use_sprint {
            (sprint_d0x, sprint_d0z, sprint_ax, sprint_az)
        } else {
            let wd0x = vx + ux * 0.098;
            let wd0z = vz + uz * 0.098;
            let wax = (jdx - wd0x * (1.0 + 0.546 * air_carry)) / air_accel_sum;
            let waz = (jdz - wd0z * (1.0 + 0.546 * air_carry)) / air_accel_sum;
            assert!(
                wax.hypot(waz) <= 0.0196 + 1e-6,
                "jump {jump_idx} span {jdist:.2} out of vanilla walk/sprint jump envelope"
            );
            (wd0x, wd0z, wax, waz)
        };

        for air_idx in 0..9usize {
            let (disp_x, disp_z) = if air_idx == 0 {
                (d0x, d0z)
            } else {
                (vx + air_ax, vz + air_az)
            };
            cur_x += disp_x;
            cur_z += disp_z;
            let (ny, on_ground) = if air_idx < jump_y_offsets.len() {
                (cur_y + jump_y_offsets[air_idx], false)
            } else {
                (next.standing_y(), true)
            };
            engine.tick_decay(tick);
            let v = engine.check_movement(
                runner,
                "bw_lobby",
                Location::new(cur_x, ny, cur_z, yaw, 0.0, on_ground),
                &world,
                tick * 50,
                tick,
            );
            assert!(
                v.is_empty(),
                "parkour jump {jump_idx} (y {} -> {}) sub-tick {air_idx} at ({cur_x:.2}, {ny:.3}, {cur_z:.2}, ground={on_ground}) false-flagged: {v:?}",
                prev.y,
                next.y
            );
            let drag = if air_idx == 0 { 0.546 } else { 0.91 };
            vx = disp_x * drag;
            vz = disp_z * drag;
            tick += 1;
        }

        cur_y = next.standing_y();
    }

    // Confirm runner reached the 3×3 summit reward viewing deck cleanly at y = 76.0!
    let summit = BW_LOBBY_PARKOUR_PADS.last().unwrap();
    assert_eq!(cur_y, summit.standing_y());
    assert!(summit.contains_xz(cur_x.floor() as i32, cur_z.floor() as i32));
}

#[test]
fn perf_invariants_cached_volume_history_cap_batch_cap_dig_cancel_and_alerts() {
    struct CountingLookup {
        get_calls: AtomicUsize,
        sample_box_calls: AtomicUsize,
    }
    impl BlockLookup for CountingLookup {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            self.get_calls.fetch_add(1, Ordering::Relaxed);
            if pos.y <= 63 {
                BlockState::new(block::STONE, 0)
            } else {
                BlockState::AIR
            }
        }

        fn sample_box(
            &self,
            _world: &str,
            _min_x: i32,
            min_y: i32,
            _min_z: i32,
            dx: usize,
            dy: usize,
            dz: usize,
            out: &mut [BlockState],
        ) {
            self.sample_box_calls.fetch_add(1, Ordering::Relaxed);
            for iy in 0..dy {
                let y = min_y + iy as i32;
                let state = if y <= 63 {
                    BlockState::new(block::STONE, 0)
                } else {
                    BlockState::AIR
                };
                let start = iy * dz * dx;
                out[start..start + dz * dx].fill(state);
            }
        }
    }

    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let counting = CountingLookup {
        get_calls: AtomicUsize::new(0),
        sample_box_calls: AtomicUsize::new(0),
    };

    // 1. Movement uses 1 `sample_box` call and 0 fallback `get_block` calls!
    let res = engine.check_movement_detailed(
        p,
        "world",
        Location::new(0.75, 64.0, 0.5, 0.0, 0.0, true),
        &counting,
        500,
        10,
        true,
    );
    assert!(res.violations.is_empty());
    assert!(!res.pending_teleport);
    assert_eq!(counting.sample_box_calls.load(Ordering::Relaxed), 1);
    assert_eq!(counting.get_calls.load(Ordering::Relaxed), 0);

    // 2. `check_movement_detailed` reports pending_teleport without second lock round-trip.
    let tp_dest = Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true);
    engine.on_player_teleport(p, "world", tp_dest);
    let stale_res = engine.check_movement_detailed(
        p,
        "world",
        Location::new(0.9, 64.0, 0.5, 0.0, 0.0, true),
        &counting,
        550,
        11,
        true,
    );
    assert!(stale_res.violations.is_empty());
    assert!(stale_res.pending_teleport);
    let confirm_res = engine.check_movement_detailed(
        p,
        "world",
        tp_dest,
        &counting,
        600,
        12,
        true,
    );
    assert!(confirm_res.violations.is_empty());
    assert!(!confirm_res.pending_teleport);

    // 3. `dig_status::CANCEL` performs ZERO `blocks.get_block()` queries!
    counting.get_calls.store(0, Ordering::Relaxed);
    let cancel_v = engine.check_dig_with_tool(
        p,
        "world",
        BlockPos::new(51, 64, 50),
        dig_status::CANCEL,
        1,
        None,
        0,
        &counting,
        650,
        13,
    );
    assert!(cancel_v.is_empty());
    assert_eq!(counting.get_calls.load(Ordering::Relaxed), 0);

    // 4. `position_history` coalesces stationary duplicates and caps at MAX_POSITION_HISTORY.
    {
        let player = engine.player_mutex(p).unwrap();
        let mut d = player.lock();
        d.position_history.clear();
        let still = Location::new(10.0, 64.0, 10.0, 0.0, 0.0, true);
        for i in 0..20u64 {
            d.push_position_sample_with_window("world", still, 1000 + i * 10, 1000);
        }
        assert_eq!(d.position_history.len(), 1);
        assert_eq!(d.position_history.back().unwrap().timestamp_ms, 1190);

        for i in 0..100u64 {
            let loc = Location::new(10.0 + (i as f64) * 0.1, 64.0, 10.0, 0.0, 0.0, true);
            d.push_position_sample_with_window("world", loc, 2000 + i * 5, 5000);
        }
        assert_eq!(d.position_history.len(), crate::player::MAX_POSITION_HISTORY);
    }

    // 5. Mass batch insertion into RecentWorldPlaces & RecentWorldBreaks is capped at 512.
    let massive_places: Vec<BlockPos> =
        (0..2000).map(|i| BlockPos::new(i, 64, 0)).collect();
    engine.record_recent_block_places_at("mass_world", &massive_places, 100);
    assert!(
        engine
            .recent_world_places
            .world_shard("mass_world")
            .unwrap()
            .map
            .read()
            .len()
            <= MAX_RECENT_BATCH_INSERT
    );
    let massive_breaks: Vec<(BlockPos, BlockState)> = (0..2000)
        .map(|i| (BlockPos::new(i, 64, 1), BlockState::new(block::STONE, 0)))
        .collect();
    engine.record_recent_block_breaks_at_by("mass_world", &massive_breaks, 100, None);
    assert!(
        engine
            .recent_world_breaks
            .world_shard("mass_world")
            .unwrap()
            .map
            .read()
            .len()
            <= MAX_RECENT_BATCH_INSERT
    );

    // 6. `alert_subscribers()` tracks toggles/sets and cleans up on quit.
    assert!(engine.alert_subscribers().is_empty());
    assert!(engine.toggle_alerts(p));
    assert_eq!(engine.alert_subscribers(), vec![p]);
    engine.set_alerts(p, false);
    assert!(engine.alert_subscribers().is_empty());
    engine.set_alerts(p, true);
    assert_eq!(engine.alert_subscribers(), vec![p]);
    engine.on_player_quit(p);
    assert!(engine.alert_subscribers().is_empty());

    // 7. `set_check_enabled` and `set_language` take effect immediately on compiled config/atomic lang.
    engine.set_language(ServerLanguage::En);
    assert_eq!(engine.language(), ServerLanguage::En);
    engine.set_check_enabled(CheckType::Fly, false);
    assert!(!engine.compiled_config().check(CheckType::Fly).enabled);
}

#[test]
fn fp_remediation_regressions() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let flat = flat_ground();

    // 1. EmptyGenerator worlds report unloaded empty-void chunks as loaded air via BlockLookup.
    let empty_world = Arc::new(a05777mc_world::World::new(
        "void_empty",
        a05777mc_world::create_generator("empty", 0),
        None,
        a05777mc_types::Difficulty::Normal,
        a05777mc_types::Dimension::Overworld,
    ));
    let far_chunk = a05777mc_types::ChunkPos::new(12, -7);
    let far_pos = BlockPos::new(12 * 16 + 3, 64, -7 * 16 + 5);
    assert!(!a05777mc_world::World::is_chunk_loaded(empty_world.as_ref(), far_chunk));
    assert!(empty_world.is_chunk_loaded_or_empty(far_chunk));
    assert!(BlockLookup::is_chunk_loaded(empty_world.as_ref(), "void_empty", far_pos));
    assert!(BlockLookup::is_chunk_loaded(&empty_world, "void_empty", far_pos));
    let mut world_map: StdMap<String, Arc<a05777mc_world::World>> = StdMap::new();
    world_map.insert("void_empty".to_string(), Arc::clone(&empty_world));
    assert!(BlockLookup::is_chunk_loaded(&world_map, "void_empty", far_pos));
    assert!(!BlockLookup::is_chunk_loaded(&world_map, "missing", far_pos));
    let flat_world = Arc::new(a05777mc_world::World::new(
        "flat_unloaded",
        a05777mc_world::create_generator("flat", 0),
        None,
        a05777mc_types::Difficulty::Normal,
        a05777mc_types::Dimension::Overworld,
    ));
    assert!(!flat_world.is_chunk_loaded_or_empty(far_chunk));
    assert!(!BlockLookup::is_chunk_loaded(&flat_world, "flat_unloaded", far_pos));

    // 2. Scaffold: FIRE allowed when replacing_in_place, flagged when not; cancelled ref_pos suppressed.
    let mut fire_blocks = StdMap::new();
    let fire_pos = BlockPos::new(0, 64, 2);
    fire_blocks.insert(fire_pos, BlockState::new(block::FIRE, 0));
    let fire_world = map_world(fire_blocks);
    let builder = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 25.0, true));
    let v_fire_replace = engine.check_block_place_ext(
        builder,
        "world",
        fire_pos,
        Direction::Up.to_u8(),
        true,
        &fire_world,
        1000,
    );
    assert!(
        v_fire_replace.iter().all(|v| v.check != CheckType::Scaffold),
        "replacing FIRE in place must not flag Scaffold: {:?}",
        v_fire_replace
    );
    let v_fire_against = engine.check_block_place_ext(
        builder,
        "world",
        BlockPos::new(0, 65, 2),
        Direction::Up.to_u8(),
        false,
        &fire_world,
        1050,
    );
    assert!(v_fire_against.iter().any(|v| v.check == CheckType::Scaffold));
    let cancelled_ref = BlockPos::new(0, 75, 0);
    engine.on_cancelled_block_place(builder, cancelled_ref, 2000);
    let v_cancel_suppressed = engine.check_block_place(
        builder,
        "world",
        BlockPos::new(0, 76, 0),
        Direction::Up.to_u8(),
        &fire_world,
        2100,
    );
    assert!(v_cancel_suppressed.iter().all(|v| v.check != CheckType::Scaffold));
    let v_cancel_expired = engine.check_block_place(
        builder,
        "world",
        BlockPos::new(0, 76, 0),
        Direction::Up.to_u8(),
        &fire_world,
        3000,
    );
    assert!(v_cancel_expired.iter().any(|v| v.check == CheckType::Scaffold));

    // 3. BedFucker: START charges VL once (2.5); FINISH on the same encased bed keeps VL at 2.5
    //    and emits a 0-VL Cancel instead of double-charging or escalating to Kick/Ban.
    let mut bed_blocks = StdMap::new();
    let bed_pos = BlockPos::new(0, 64, 0);
    bed_blocks.insert(bed_pos, BlockState::new(block::BED, 0));
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in 0..=1 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                bed_blocks.insert(BlockPos::new(dx, 64 + dy, dz), BlockState::new(block::STONE, 0));
            }
        }
    }
    let bed_world = map_world(bed_blocks);
    let bf_p = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 180.0, 20.0, true));
    let v_start = engine.check_dig(bf_p, "world", bed_pos, dig_status::START, 2, &bed_world, 1000, 20);
    assert!(v_start.iter().any(|v| v.check == CheckType::BedFucker && (v.added_vl - 2.5).abs() < 1e-6));
    assert!((engine.get_violations(bf_p)[&CheckType::BedFucker] - 2.5).abs() < 1e-6);
    let v_finish = engine.check_dig(bf_p, "world", bed_pos, dig_status::FINISH, 2, &bed_world, 1300, 26);
    assert!((engine.get_violations(bf_p)[&CheckType::BedFucker] - 2.5).abs() < 1e-6);
    let bf_fin: Vec<&CheckViolation> = v_finish
        .iter()
        .filter(|v| v.check == CheckType::BedFucker)
        .collect();
    assert_eq!(bf_fin.len(), 1);
    assert!(bf_fin[0].cancelled);
    assert!(bf_fin[0].added_vl.abs() < 1e-6);
    assert_eq!(bf_fin[0].action, ViolationAction::Cancel);

    // 4. Timer: confirmed 1.17+ right-click duplicate PosRot is NOT split into two intervals.
    let timer_engine = AnticheatEngine::new(AnticheatConfig::default());
    let tp_timer = setup_player(&timer_engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    timer_engine.set_player_protocol(tp_timer, 769);
    assert!(timer_engine
        .check_movement(tp_timer, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 10_000, 1)
        .is_empty());
    timer_engine.record_right_click(tp_timer);
    assert!(timer_engine
        .check_movement(tp_timer, "world", Location::new(0.5, 64.0, 0.5, 2.0, 0.0, true), &flat, 10_030, 1)
        .is_empty());
    assert!(timer_engine
        .check_movement(tp_timer, "world", Location::new(0.5, 64.0, 0.5, 4.0, 0.0, true), &flat, 10_062, 2)
        .is_empty());
    {
        let entry = timer_engine.players.get(&tp_timer).unwrap();
        let d = entry.lock();
        // Exact 50.0ms vanilla baseline from -150.0ms start: single 62ms interval -> -150 + (50 - 62) = -162.0ms (NOT split!)
        assert!((d.timer_balance_ms - (-162.0)).abs() < 1e-6, "got {}", d.timer_balance_ms);
        assert!(d.last_dup_posrot_ms.is_none());
    }

    // 5. record_violation: NoFall/Timer with is_movement_check=false and Setback punish return Alert.
    let cfg = engine.compiled_config();
    let rv_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    {
        let entry = engine.players.get(&rv_p).unwrap();
        let mut d = entry.lock();
        for (check, sb_vl, max_vl) in [(CheckType::NoFall, 5.0, 20.0), (CheckType::Timer, 6.0, 18.0)] {
            let v1 = engine
                .record_violation(&cfg, &mut d, check, sb_vl, false, false, "t1".into())
                .unwrap();
            assert_eq!(v1.action, ViolationAction::Alert);
            assert!(!v1.cancelled);
            assert!(v1.setback_to.is_none());
            let v2 = engine
                .record_violation(&cfg, &mut d, check, max_vl, false, false, "t2".into())
                .unwrap();
            assert_eq!(v2.action, ViolationAction::Alert);
            assert!(!v2.cancelled);
            assert!(v2.setback_to.is_none());
            let v3 = engine
                .record_violation(&cfg, &mut d, check, 1.0, true, false, "t3".into())
                .unwrap();
            assert!(matches!(v3.action, ViolationAction::Setback(_)));
            assert!(v3.cancelled);
            assert!(v3.setback_to.is_some());
        }
    }

    // 6. Speed: sprint-jump landing carryover across premature to_supported (y~64.121) leaves speed_buffer == 0.
    let jumper = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(jumper, true);
    let mut z = 0.5_f64;
    let mut y = 64.0_f64;
    let mut vy = 0.42_f64;
    let mut vz = 0.61_f64;
    for tick in 1..=11u64 {
        y += vy;
        z += vz;
        let v = engine.check_movement(jumper, "world", Location::new(0.5, y, z, 0.0, 0.0, false), &flat, tick * 50, tick);
        assert!(v.iter().all(|x| x.check != CheckType::Speed), "tick {tick}: {:?}", v);
        vy = (vy - 0.08) * 0.98;
        vz = vz * (if tick == 1 { 0.546 } else { 0.91 }) + 0.026 * 0.98;
    }
    assert!(y > 64.10 && y < 64.15);
    assert!(engine.players.get(&jumper).unwrap().lock().prev_supported_last);
    z += vz;
    let v12 = engine.check_movement(jumper, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &flat, 600, 12);
    assert!(v12.iter().all(|x| x.check != CheckType::Speed));
    z += vz * 0.91 + 0.1274;
    let v13 = engine.check_movement(jumper, "world", Location::new(0.5, 64.0, z, 0.0, 0.0, true), &flat, 650, 13);
    assert!(v13.iter().all(|x| x.check != CheckType::Speed));
    assert!(engine.players.get(&jumper).unwrap().lock().speed_buffer.abs() < 1e-9);

    // 7. on_ignored_dig_start, stale teleport confirm (>0.1), and reset_on_teleport invariants.
    let mut wool_blocks = StdMap::new();
    let wool_pos = BlockPos::new(1, 64, 1);
    wool_blocks.insert(wool_pos, BlockState::new(block::WOOL, 0));
    let wool_world = map_world(wool_blocks);
    let dig_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_ignored_dig_start(dig_p, wool_pos, 1000);
    assert!(engine
        .check_dig(dig_p, "world", wool_pos, dig_status::FINISH, 2, &wool_world, 1200, 24)
        .is_empty());
    assert!(engine.players.get(&dig_p).unwrap().lock().fastbreak_buffer.abs() < 1e-9);

    let dest = Location::new(50.5, 64.0, 50.5, 0.0, 0.0, true);
    engine.on_player_teleport(dig_p, "world", dest);
    engine.on_teleport_confirm_with_loc(dig_p, 1, Some(Location::new(50.7, 64.0, 50.5, 0.0, 0.0, true)));
    assert!(engine.has_pending_teleport(dig_p));
    engine.on_teleport_confirm_with_loc(dig_p, 2, Some(Location::new(50.55, 64.0, 50.5, 0.0, 0.0, true)));
    assert!(!engine.has_pending_teleport(dig_p));

    {
        let entry = engine.players.get(&dig_p).unwrap();
        let mut d = entry.lock();
        d.push_position_sample_with_window("world", dest, 2000, 1000);
        d.click_history.push_back((10, 2000));
        d.timer_balance_ms = 50.0;
        d.reset_on_teleport("world", Location::new(60.5, 64.0, 60.5, 0.0, 0.0, true));
        assert!(!d.position_history.is_empty());
        assert!((d.timer_balance_ms - (-150.0)).abs() < 1e-6);
        assert!(d.click_history.is_empty());

        d.timer_balance_ms = -400.0;
        d.reset_on_teleport("world", Location::new(70.5, 64.0, 70.5, 0.0, 0.0, true));
        assert!((d.timer_balance_ms - (-400.0)).abs() < 1e-6);

        d.reset_on_teleport("arena_2", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        assert!(d.position_history.is_empty());
    }
}

#[test]
fn wave4_transaction_bridge_confirms_events_and_flags_anomalies() {
    let world = map_world(StdMap::new());
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    assert!(!engine.has_active_transactions(p));

    // 1. Allocate negative transaction IDs and confirm Velocity + PotionAdd/Remove + Abilities + Gamemode + BlockChange.
    let id1 = engine.next_transaction_id(p).expect("tx id 1");
    let id2 = engine.next_transaction_id(p).expect("tx id 2");
    let id3 = engine.next_transaction_id(p).expect("tx id 3");
    let id4 = engine.next_transaction_id(p).expect("tx id 4");
    let id5 = engine.next_transaction_id(p).expect("tx id 5");
    let id6 = engine.next_transaction_id(p).expect("tx id 6");
    assert!(id1 < 0 && id2 == id1 - 1 && id6 < id5);

    engine.record_outbound_transaction(
        p,
        id1,
        TxEvent::Velocity {
            vx: 0.0,
            vy: 0.42,
            vz: 0.45,
            is_explosion: false,
            grace_ticks: 4,
        },
    );
    engine.record_outbound_transaction(
        p,
        id2,
        TxEvent::PotionAdd {
            effect_id: 1, // Speed II (protocol amplifier 1 -> level 2)
            amplifier: 1,
            duration_ticks: 200,
        },
    );
    engine.record_outbound_transaction(p, id3, TxEvent::PotionRemove { effect_id: 1 });
    engine.record_outbound_transaction(
        p,
        id4,
        TxEvent::Abilities {
            allow_flying: true,
            is_flying: true,
        },
    );
    engine.record_outbound_transaction(p, id5, TxEvent::Gamemode(GameMode::Survival));
    let ghost_pos = BlockPos::new(1, 64, 1);
    engine.on_cancelled_block_place(p, ghost_pos, 100);
    engine.record_outbound_transaction(
        p,
        id6,
        TxEvent::BlockChange {
            pos: ghost_pos,
            prev: BlockState::new(block::STONE, 0),
            next: BlockState::AIR,
        },
    );

    // Confirm Velocity -> populates confirmed_kbs and activates transaction tracking
    let v1 = engine.on_transaction_response(p, id1, 100);
    assert!(v1.is_empty(), "valid tx1 pong false-flagged: {:?}", v1);
    assert!(engine.has_active_transactions(p));
    assert_eq!(engine.players.get(&p).unwrap().lock().confirmed_kbs.len(), 1);

    // Confirm PotionAdd -> applies Speed II
    assert!(engine.on_transaction_response(p, id2, 120).is_empty());
    assert_eq!(engine.players.get(&p).unwrap().lock().speed_amplifier, 2);

    // Confirm PotionRemove -> clears Speed immediately on confirmed client timeline
    assert!(engine.on_transaction_response(p, id3, 140).is_empty());
    assert_eq!(engine.players.get(&p).unwrap().lock().speed_amplifier, 0);

    // Confirm Abilities -> grants flight, then Gamemode(Survival) -> revokes flight cleanly
    assert!(engine.on_transaction_response(p, id4, 160).is_empty());
    assert!(engine.players.get(&p).unwrap().lock().is_flying);
    assert!(engine.on_transaction_response(p, id5, 180).is_empty());
    assert!(!engine.players.get(&p).unwrap().lock().is_flying);
    assert!(!engine.players.get(&p).unwrap().lock().allow_flying);

    // Confirm BlockChange -> clears cancelled ghost block
    assert!(engine.on_transaction_response(p, id6, 200).is_empty());
    assert!(engine.players.get(&p).unwrap().lock().recent_cancelled_place.is_empty());

    // 2. Duplicate/unknown transaction IDs MUST flag BadPackets!
    let v_dup = engine.on_transaction_response(p, id1, 220);
    assert!(
        v_dup.iter().any(|v| v.check == CheckType::BadPackets),
        "duplicate tx pong must flag BadPackets: {:?}",
        v_dup
    );

    // Confirm strict confirmed-KB AntiKB: 0% velocity after confirmed KB must flag Velocity!
    let mut anti_kb_flagged = false;
    for t in 1..=5u64 {
        let v = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            250 + t * 50,
            t,
        );
        if v.iter().any(|x| x.check == CheckType::Velocity) {
            anti_kb_flagged = true;
            break;
        }
    }
    assert!(anti_kb_flagged, "0% KB after tx-confirmed Velocity must flag Velocity");
}

#[test]
fn wave4_arm_swing_window_click_using_item_cursor_and_tick_end() {
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(0, 63, 1), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 70.0, true));

    // 1. on_arm_swing + on_client_tick_end (PostPacket ordering)
    let _ = engine.check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 70.0, true), &world, 50, 1);
    assert!(engine.players.get(&p).unwrap().lock().saw_movement_this_tick);
    engine.on_client_tick_end(p);
    assert!(!engine.players.get(&p).unwrap().lock().saw_movement_this_tick);
    assert!(engine.on_arm_swing(p, 55).is_empty());

    // 2. on_window_open / check_window_click / on_window_close
    engine.on_window_open(p, 1);
    assert_eq!(engine.players.get(&p).unwrap().lock().open_window_id, Some(1));
    // Valid slot click while standing still passes cleanly
    let v_ok_click = engine.check_window_click(p, 1, 5, 0, 0, 60);
    assert!(v_ok_click.is_empty(), "valid stationary window click false-flagged: {:?}", v_ok_click);
    // Out-of-bounds negative slot (`slot = -5`) and invalid mode (`mode = 9`) flag BadPackets
    let v_bad_slot = engine.check_window_click(p, 1, -5, 0, 0, 65);
    assert!(
        v_bad_slot.iter().any(|v| v.check == CheckType::BadPackets),
        "invalid ClickWindow slot=-5 must flag BadPackets: {:?}",
        v_bad_slot
    );
    let v_bad_mode = engine.check_window_click(p, 1, 5, 0, 9, 70);
    assert!(
        v_bad_mode.iter().any(|v| v.check == CheckType::BadPackets),
        "invalid ClickWindow mode=9 must flag BadPackets: {:?}",
        v_bad_mode
    );
    engine.on_window_close(p);
    assert_eq!(engine.players.get(&p).unwrap().lock().open_window_id, None);
    assert_eq!(engine.players.get(&p).unwrap().lock().inv_move_buffer, 0.0);

    // 3. set_using_item: sprinting while using item across >= 3 movement ticks flags Speed (NoSlow-SprintUse)
    engine.set_player_sprinting(p, true);
    let _ = engine.set_using_item(p, true, 100);
    let mut noslow_flagged = false;
    for t in 1..=8u64 {
        let ts = 100 + t * 60;
        let vm = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            ts,
            t,
        );
        let v = engine.set_using_item(p, true, ts);
        if vm.iter().chain(v.iter()).any(|x| x.check == CheckType::Speed) {
            noslow_flagged = true;
            break;
        }
    }
    assert!(noslow_flagged, "sustained sprinting while using_item=true must flag NoSlow Speed");
    assert!(engine.set_using_item(p, false, 700).is_empty());
    assert!(!engine.players.get(&p).unwrap().lock().using_item);

    // 4. check_block_place_with_cursor: out-of-range cursor flags BadPackets; valid cursor passes
    let v_bad_cursor = engine.check_block_place_with_cursor(
        p,
        "world",
        BlockPos::new(0, 64, 1),
        Direction::Up.to_u8(),
        false,
        Some((1.5, 0.5, 0.5)),
        &world,
        750,
    );
    assert!(
        v_bad_cursor.iter().any(|v| v.check == CheckType::BadPackets),
        "cursor_x=1.5 > 1.0 must flag BadPackets: {:?}",
        v_bad_cursor
    );
    let v_good_cursor = engine.check_block_place_with_cursor(
        p,
        "world",
        BlockPos::new(0, 64, 1),
        Direction::Up.to_u8(),
        false,
        Some((0.5, 1.0, 0.5)),
        &world,
        800,
    );
    assert!(v_good_cursor.is_empty(), "valid block place with cursor false-flagged: {:?}", v_good_cursor);
}

#[test]
fn early_kb_match_before_tx_pong_prevents_duplicate_confirmed_kb() {
    let mut blocks = StdMap::new();
    for x in -2..=6 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true));

    // Settle 1 tick on ground.
    assert!(engine
        .check_movement(p, "world", Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true), &world, 1000, 1)
        .is_empty());

    // Server sends EntityVelocity followed by TransactionPing (with 1/8000 proto quantization diff).
    engine.register_knockback(p, 0.35, 0.40, 0.0);
    let tx_id = engine.next_transaction_id(p).expect("tx_id");
    engine.record_outbound_transaction(
        p,
        tx_id,
        TxEvent::Velocity {
            vx: 0.350125,
            vy: 0.40,
            vz: 0.0,
            is_explosion: false,
            grace_ticks: 6,
        },
    );

    // Client processes EntityVelocity and sends its KB tick BEFORE TransactionPong arrives!
    let v_kb = engine.check_movement(
        p,
        "world",
        Location::new(0.85, 64.40, 0.5, -90.0, 0.0, false),
        &world,
        1050,
        2,
    );
    assert!(v_kb.is_empty(), "early KB tick should match pending_knockbacks cleanly: {v_kb:?}");
    {
        let entry = engine.players.get(&p).unwrap();
        let data = entry.lock();
        assert!(data.pending_knockbacks.is_empty());
        assert_eq!(data.recently_consumed_kbs.len(), 1);
    }

    // 1 tick later, TransactionPong arrives for that already-consumed KB.
    let v_pong = engine.on_transaction_response(p, tx_id, 1080);
    assert!(v_pong.is_empty(), "tx pong should not flag: {v_pong:?}");
    {
        let entry = engine.players.get(&p).unwrap();
        let data = entry.lock();
        assert!(
            data.confirmed_kbs.is_empty(),
            "already-consumed KB must NOT be re-queued into confirmed_kbs!"
        );
        assert!(
            data.recently_consumed_kbs.is_empty(),
            "matching recently_consumed_kbs marker should be cleared on TxPong"
        );
    }

    // Subsequent vanilla gravity arc must incur 0 AntiKB / Velocity false positives.
    let mut x = 0.85_f64;
    let mut y = 64.40_f64;
    let mut vx = 0.35_f64 * 0.546;
    let mut vy = (0.40_f64 - 0.08) * 0.9800000190734863;
    for t in 3..=14u64 {
        if vy.abs() < 0.005 {
            vy = 0.0;
        }
        x += vx;
        vx *= 0.91;
        let landed = y + vy <= 64.0;
        if landed {
            y = 64.0;
        } else {
            y += vy;
            vy = (vy - 0.08) * 0.9800000190734863;
        }
        let v = engine.check_movement(
            p,
            "world",
            Location::new(x, y, 0.5, -90.0, 0.0, landed),
            &world,
            1050 + (t - 2) * 50,
            t,
        );
        assert!(v.is_empty(), "post-KB arc tick {t} false-flagged: {v:?}");
        if landed {
            break;
        }
    }
}

#[test]
fn ping_spoof_evaluated_once_per_keepalive_sample_prevents_burst_false_kick() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    let send_ping_tx = |t_send: u64| -> i32 {
        let id = engine.next_transaction_id(p).unwrap();
        engine
            .players
            .get(&p)
            .unwrap()
            .lock()
            .tx_tracker
            .record_sent(id, t_send, TxEvent::PingMarker);
        id
    };

    // Prime baseline KeepAlive + first TransactionPong so `had_prior_pong == true`.
    engine.on_player_ping(p, 20);
    let tx0 = send_ping_tx(1000);
    assert!(engine.on_transaction_response(p, tx0, 1020).is_empty());

    // Simulate 1 lagged KeepAlive (650ms) followed by 8 rapid fast TransactionPongs (5ms RTT each)
    // WITHOUT a new KeepAlive sample: must NEVER build a multi-tick PingSpoof streak!
    engine.on_player_ping(p, 650);
    for i in 0..8u64 {
        let t_send = 2000 + i * 20;
        let tx = send_ping_tx(t_send);
        let v = engine.on_transaction_response(p, tx, t_send + 5);
        assert!(
            v.is_empty(),
            "single lagged KeepAlive must NOT re-trigger PingSpoof on burst tx pong #{i}: {v:?}"
        );
    }

    // Now simulate 2 MORE fresh spoofed KeepAlive samples (total 3 distinct spoofed samples) -> MUST flag!
    let mut flagged_ping_spoof = false;
    for sample in 0..3u64 {
        engine.on_player_ping(p, 650);
        let t_send = 4000 + sample * 1500;
        let tx = send_ping_tx(t_send);
        let v = engine.on_transaction_response(p, tx, t_send + 5);
        if v.iter().any(|x| x.check == CheckType::BadPackets) {
            flagged_ping_spoof = true;
            break;
        }
    }
    assert!(
        flagged_ping_spoof,
        "3 consecutive distinct spoofed KeepAlive samples must flag BadPackets (PingSpoof)"
    );
}

#[test]
fn trapdoor_crawl_pose_1_14_and_forced_slow_walk_zero_fp() {
    let mut blocks = StdMap::new();
    for x in -1..=6 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::STONE, 0));
    }
    // Single closed top-half trapdoor at (0, 64, 0) with air above it, followed by 1.0-block stone tunnel
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::TRAPDOOR, 0x08));
    for x in 1..=4 {
        blocks.insert(BlockPos::new(x, 65, 0), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 0.0, true));
    engine.set_player_protocol(p, 769); // 1.21.4

    let mut x = 0.5_f64;
    let mut vx = 0.0_f64;
    for t in 1..=25u64 {
        // Exact vanilla 1.14+ `isMovingSlowly` (`0.3x` crouch/crawl scale) WITHOUT pressing Shift!
        vx += 0.1 * 0.98 * 0.3;
        x += vx;
        vx *= 0.546;
        let v = engine.check_movement(
            p,
            "world",
            Location::new(x, 64.0, 0.5, -90.0, 0.0, true),
            &world,
            1000 + t * 50,
            t,
        );
        assert!(
            v.is_empty(),
            "1.21.4 trapdoor crawl tunnel tick {t} (x={x:.3}) false-flagged: {v:?}"
        );
    }
}

#[test]
fn liquid_exit_air_gravity_transition_zero_fp() {
    let mut blocks = StdMap::new();
    for x in -1..=1 {
        for z in -1..=2 {
            blocks.insert(BlockPos::new(x, 62, z), BlockState::new(block::STONE, 0));
        }
    }
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(0, 63, 1), BlockState::new(block::STONE, 0));
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 63.92, 0.68, 0.0, 0.0, false));
    engine.set_player_protocol(p, 47); // 1.8.9

    // Tick 1: swim up +0.04 and push +0.02 to wall edge (z=0.70, max_z=1.00)
    let v1 = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 63.96, 0.70, 0.0, 0.0, false),
        &world,
        1050,
        1,
    );
    assert!(v1.is_empty(), "water swim tick 1 false-flagged: {v1:?}");

    // Tick 2+: shoreline +0.30 exit followed by exact vanilla air gravity parabola
    let mut y = 63.96_f64;
    let mut vy = 0.30_f64;
    for t in 2..=9u64 {
        if vy.abs() < 0.005 {
            vy = 0.0;
        }
        y += vy;
        if y <= 63.96 && vy < 0.0 {
            break;
        }
        let v = engine.check_movement(
            p,
            "world",
            Location::new(0.5, y, 0.70, 0.0, 0.0, false),
            &world,
            1000 + t * 50,
            t,
        );
        assert!(v.is_empty(), "liquid exit air-gravity tick {t} (y={y:.3}) false-flagged: {v:?}");
        vy = (vy - 0.08) * 0.9800000190734863;
    }
}

#[test]
fn same_world_teleport_invalidates_pending_velocity_tx_without_false_antikb() {
    let mut blocks = StdMap::new();
    for x in -1..=2 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(x, 127, 0), BlockState::new(block::STONE, 0));
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // Queue EntityVelocity + TxEvent::Velocity before a same-world teleport.
    engine.register_knockback(p, 0.37, 0.40, 0.0);
    let tx_id = engine.next_transaction_id(p).unwrap();
    engine.record_outbound_transaction(
        p,
        tx_id,
        TxEvent::Velocity {
            vx: 0.37,
            vy: 0.40,
            vz: 0.0,
            is_explosion: false,
            grace_ticks: 6,
        },
    );

    // Server initiates a same-world teleport (cancels pre-teleport velocity on the client).
    let dest = Location::new(0.5, 128.0, 0.5, 0.0, 0.0, true);
    engine.on_player_teleport(p, "world", dest);

    // Pre-teleport TransactionPong arrives after teleport: must NOT enqueue stale confirmed_kbs
    // and must NOT flag UnknownOrDuplicateId!
    let v_pong = engine.on_transaction_response(p, tx_id, 1050);
    assert!(v_pong.is_empty(), "pre-teleport tx pong false-flagged: {v_pong:?}");
    assert!(
        engine.players.get(&p).unwrap().lock().confirmed_kbs.is_empty(),
        "stale pre-teleport Velocity tx must NOT populate confirmed_kbs"
    );

    // Confirm teleport and stand on new platform -> 0 AntiKB violations.
    engine.on_teleport_confirm_with_loc(p, 1, Some(dest));
    for t in 1..=6u64 {
        let v = engine.check_movement(p, "world", dest, &world, 1050 + t * 50, t);
        assert!(v.is_empty(), "post-teleport tick {t} false-flagged: {v:?}");
    }
}

#[test]
fn water_sprint_swim_1_13_horizontal_drag_09_zero_fp() {
    let mut blocks = StdMap::new();
    for x in 0..=8 {
        blocks.insert(BlockPos::new(x, 63, 0), BlockState::new(block::STONE, 0));
        blocks.insert(BlockPos::new(x, 64, 0), BlockState::new(block::WATER, 0));
        if (1..=6).contains(&x) {
            blocks.insert(BlockPos::new(x, 65, 0), BlockState::new(block::STONE, 0));
        }
    }
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, -90.0, 0.0, false));
    engine.set_player_protocol(p, 754); // 1.16.5 (>= 1.13)
    engine.set_player_sprinting(p, true);

    let mut x = 0.5_f64;
    let mut vx = 0.0_f64;
    for t in 1..=25u64 {
        vx += 0.02 * 0.98;
        x += vx;
        vx *= 0.9;
        let v = engine.check_movement(
            p,
            "world",
            Location::new(x, 64.0, 0.5, -90.0, 0.0, false),
            &world,
            1000 + t * 50,
            t,
        );
        assert!(
            v.is_empty(),
            "1.16.5 water sprint-swim tick {t} (x={x:.3}, vx={vx:.4}) false-flagged: {v:?}"
        );
    }
}

#[test]
fn recent_world_maps_concurrent_record_prune_no_deadlock_and_hard_cap() {
    use std::sync::Barrier;
    use std::thread;

    // 1. Concurrent stress: 8 threads hammering record() + maybe_prune() + world_shard()
    //    across overlapping worlds and advancing timestamps (proves 0 AB-BA deadlock).
    let engine = Arc::new(AnticheatEngine::new(AnticheatConfig::default()));
    let threads = 8usize;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::with_capacity(threads);

    for tid in 0..threads {
        let eng = Arc::clone(&engine);
        let bar = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            bar.wait();
            let world = if tid % 2 == 0 { "arena_a" } else { "arena_b" };
            let breaker = Some(Uuid::from_u128((tid as u128) + 1));
            for iter in 0..400u64 {
                // Advance time past RECENT_TTL_MS repeatedly to force continuous retire + remove_if.
                let ts = (iter / 4) * 2_000 + (tid as u64) * 7;
                let pos = BlockPos::new((tid as i32) * 16 + (iter as i32 % 16), 64, iter as i32);
                eng.recent_world_places.record(world, &[pos], ts);
                eng.recent_world_breaks
                    .record(world, &[(pos, BlockState::new(block::STONE, 0))], ts, breaker);
                if iter % 3 == 0 {
                    eng.recent_world_places.maybe_prune(ts + 2_000);
                    eng.recent_world_breaks.maybe_prune(ts + 2_000);
                }
                if let Some(s) = eng.recent_world_places.world_shard(world) {
                    let _ = s.map.read().len();
                }
                if let Some(s) = eng.recent_world_breaks.world_shard(world) {
                    let _ = s.map.read().len();
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("concurrent worker must not panic or deadlock");
    }

    // 2. Hard per-world cap `MAX_RECENT_WORLD_ENTRIES` (4096) prevents OOM under placement/break spam.
    let cap_eng = AnticheatEngine::new(AnticheatConfig::default());
    for batch in 0..12i32 {
        let places: Vec<BlockPos> = (0..512)
            .map(|i| BlockPos::new(batch * 512 + i, 64, 0))
            .collect();
        let breaks: Vec<(BlockPos, BlockState)> = (0..512)
            .map(|i| {
                (
                    BlockPos::new(batch * 512 + i, 64, 1),
                    BlockState::new(block::STONE, 0),
                )
            })
            .collect();
        cap_eng.record_recent_block_places_at("spam_world", &places, 1_000);
        cap_eng.record_recent_block_breaks_at_by("spam_world", &breaks, 1_000, None);
    }
    let place_len = cap_eng
        .recent_world_places
        .world_shard("spam_world")
        .expect("spam_world shard present")
        .map
        .read()
        .len();
    let break_len = cap_eng
        .recent_world_breaks
        .world_shard("spam_world")
        .expect("spam_world shard present")
        .map
        .read()
        .len();
    assert!(
        place_len <= MAX_RECENT_WORLD_ENTRIES,
        "RecentWorldPlaces exceeded hard cap: {place_len} > {MAX_RECENT_WORLD_ENTRIES}"
    );
    assert!(
        break_len <= MAX_RECENT_WORLD_ENTRIES,
        "RecentWorldBreaks exceeded hard cap: {break_len} > {MAX_RECENT_WORLD_ENTRIES}"
    );

    // Once expired (> RECENT_TTL_MS), new inserts prune expired entries and succeed cleanly.
    let fresh_pos = BlockPos::new(99_999, 64, 0);
    cap_eng.record_recent_block_places_at("spam_world", &[fresh_pos], 3_000);
    assert!(
        cap_eng
            .recent_world_places
            .world_shard("spam_world")
            .unwrap()
            .map
            .read()
            .contains_key(&fresh_pos),
        "expired entries must be pruned to admit fresh placements"
    );

    // 3. Bounding-box lookup path in step 10b (`breaks_map.len() > LOCAL_WORLD_CACHE_CAP` = 216):
    //    spleefed floor block under the player is still rescued in O(cache_cells) time.
    let mut blocks = StdMap::new();
    blocks.insert(BlockPos::new(0, 63, 0), BlockState::AIR);
    let world = map_world(blocks);
    let p = setup_player(&cap_eng, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut many_breaks: Vec<(BlockPos, BlockState)> = (0..300)
        .map(|i| (BlockPos::new(100 + i, 64, 100), BlockState::new(block::STONE, 0)))
        .collect();
    many_breaks.push((BlockPos::new(0, 63, 0), BlockState::new(block::STONE, 0)));
    cap_eng.record_recent_block_breaks_at_by("world", &many_breaks, 1_000, None);
    let v_spleef = cap_eng.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        1_050,
        1,
    );
    assert!(
        v_spleef.is_empty(),
        "step 10b bounding-box lookup with >216 breaks must still rescue 1-RTT spleef: {v_spleef:?}"
    );
}

#[test]
fn ghost_block_fly_hard_cap_and_last_safe_ground_unpoisoned() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Scenario A: Repeatedly hovering/walking atop cancelled ghost blocks at y=65.0
    // MUST hit `MAX_GHOST_AIR_TICKS` (6), emit violations, and NEVER poison `last_safe_ground` (y=64.0).
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    // Establish real safe ground at y=64.0.
    assert!(engine
        .check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1_000,
            1,
        )
        .is_empty());

    // Legitimately jump up to y=65.0 above empty air at (0, 64, 0), then spam cancelled ghost blocks.
    let mut y = 64.0_f64;
    let mut vy = 0.42_f64;
    let mut tick = 1u64;
    for _ in 0..2 {
        tick += 1;
        y += vy;
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        assert!(engine
            .check_movement(
                p,
                "world",
                Location::new(0.5, y, 0.5, 0.0, 0.0, false),
                &world,
                1_000 + tick * 50,
                tick,
            )
            .is_empty());
    }

    let mut flagged_after_cap = false;
    let mut observed_ghost_ticks_max = 0u8;
    for step in 1..=12u64 {
        tick += 1;
        let now_ms = 1_000 + tick * 50;
        let gx = (step as i32) / 3;
        engine.on_cancelled_block_place(p, BlockPos::new(gx, 64, 0), now_ms - 10);
        let x = gx as f64 + 0.5;
        let v = engine.check_movement(
            p,
            "world",
            Location::new(x, 65.0, 0.5, 0.0, 0.0, true),
            &world,
            now_ms,
            tick,
        );
        let (safe_y, ghost_air) = {
            let entry = engine.players.get(&p).unwrap();
            let d = entry.lock();
            (d.last_safe_ground.y, d.ghost_air_ticks)
        };
        observed_ghost_ticks_max = observed_ghost_ticks_max.max(ghost_air);
        assert!(
            (safe_y - 64.0).abs() < 1e-6,
            "ghost block overlay MUST NOT poison last_safe_ground at step={step} (safe_y={safe_y})"
        );
        if v.iter()
            .any(|x| matches!(x.check, CheckType::Fly | CheckType::NoFall))
        {
            flagged_after_cap = true;
            if let Some(sb) = v.iter().find_map(|x| x.setback_to) {
                assert!(
                    (sb.y - 64.0).abs() < 1e-6,
                    "ghost-fly setback must return to real ground y=64.0, got y={}",
                    sb.y
                );
            }
        }
    }
    assert!(
        observed_ghost_ticks_max >= MAX_GHOST_AIR_TICKS,
        "ghost_air_ticks must accumulate up to MAX_GHOST_AIR_TICKS without resetting (max={observed_ghost_ticks_max})"
    );
    assert!(
        flagged_after_cap,
        "hovering on cancelled ghost blocks beyond MAX_GHOST_AIR_TICKS must flag Fly/NoFall"
    );

    // Scenario B: Upward ghost-block pillaring MUST stop once `MAX_GHOST_UP_TICKS` (2) is exhausted.
    let climber = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut t_ms = 2_000u64;
    let mut t_num = 1u64;
    assert!(engine
        .check_movement(
            climber,
            "world",
            Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            t_ms,
            t_num,
        )
        .is_empty());

    let mut climb_flagged = false;
    for level in 0..4i32 {
        let base_y = 64.0 + f64::from(level);
        // Jump tick 1 (+0.42) & tick 2 (+0.3332)
        for dy in [0.42_f64, 0.3332_f64] {
            t_num += 1;
            t_ms += 50;
            let cur_y = {
                let entry = engine.players.get(&climber).unwrap();
                let y = entry.lock().location.y;
                y
            };
            let _ = engine.check_movement(
                climber,
                "world",
                Location::new(10.5, cur_y + dy, 0.5, 0.0, 0.0, false),
                &world,
                t_ms,
                t_num,
            );
        }
        // Tick 3: land/snap upward (+0.2468) onto cancelled ghost block at (10, 64 + level, 0)
        t_num += 1;
        t_ms += 50;
        engine.on_cancelled_block_place(climber, BlockPos::new(10, 64 + level, 0), t_ms - 10);
        let v = engine.check_movement(
            climber,
            "world",
            Location::new(10.5, base_y + 1.0, 0.5, 0.0, 0.0, true),
            &world,
            t_ms,
            t_num,
        );
        let safe_y = engine.players.get(&climber).unwrap().lock().last_safe_ground.y;
        assert!(
            (safe_y - 64.0).abs() < 1e-6,
            "upward ghost pillaring poisoned last_safe_ground to y={safe_y} at level={level}"
        );
        if v.iter()
            .any(|x| matches!(x.check, CheckType::Fly | CheckType::NoFall))
        {
            climb_flagged = true;
            break;
        }
    }
    assert!(
        climb_flagged,
        "upward ghost-block pillaring past MAX_GHOST_UP_TICKS must flag Fly/NoFall"
    );

    // Scenario C: Returning to REAL solid stone resets ghost_air_ticks & ghost_up_ticks to 0.
    let reset_p = setup_player(&engine, Location::new(20.5, 64.0, 0.5, 0.0, 0.0, true));
    {
        let entry = engine.players.get(&reset_p).unwrap();
        let mut d = entry.lock();
        d.ghost_air_ticks = 4;
        d.ghost_up_ticks = 2;
    }
    assert!(engine
        .check_movement(
            reset_p,
            "world",
            Location::new(20.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            5_000,
            10,
        )
        .is_empty());
    let (ga, gu) = {
        let entry = engine.players.get(&reset_p).unwrap();
        let d = entry.lock();
        (d.ghost_air_ticks, d.ghost_up_ticks)
    };
    assert_eq!((ga, gu), (0, 0), "real ground contact must reset ghost counters");
}

#[test]
fn transaction_freeze_flagged_after_12s_and_rate_limited() {
    let engine = AnticheatEngine::with_language(AnticheatConfig::default(), ServerLanguage::En);
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // Advance past the 40-tick warmup (`client_tick_counter > 40`).
    let mut now_ms = 1_000u64;
    let mut tick = 0u64;
    for _ in 0..45 {
        tick += 1;
        now_ms += 50;
        assert!(engine
            .check_movement(
                p,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                now_ms,
                tick,
            )
            .is_empty());
    }

    // Server sends an outbound PingMarker transaction at `now_ms` (= 3250ms).
    let tx_id = engine.next_transaction_id(p).expect("tx id");
    engine.record_outbound_transaction(p, tx_id, TxEvent::PingMarker);

    // At age = 17,500ms (< 18,000ms): no TransactionFreeze violation yet.
    now_ms += 17_500;
    tick += 1;
    let v_before = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        now_ms,
        tick,
    );
    assert!(
        v_before.iter().all(|v| v.check != CheckType::BadPackets),
        "must not flag TransactionFreeze before 18s: {v_before:?}"
    );

    // At age = 18,100ms (>= 18,000ms): MUST flag BadPackets (TransactionFreeze, vl=2.5).
    now_ms += 600;
    tick += 1;
    let v_freeze1 = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        now_ms,
        tick,
    );
    let f1 = v_freeze1
        .iter()
        .find(|v| v.check == CheckType::BadPackets)
        .expect("TransactionFreeze must emit BadPackets after 12s");
    assert!(f1.detail.contains("TransactionFreeze"), "detail={}", f1.detail);
    assert!((f1.added_vl - 2.5).abs() < 1e-9);

    // 50ms later (< 2000ms rate-limit): must NOT emit another TransactionFreeze violation.
    now_ms += 50;
    tick += 1;
    let v_rate_limited = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        now_ms,
        tick,
    );
    assert!(
        v_rate_limited.iter().all(|v| v.check != CheckType::BadPackets),
        "TransactionFreeze must be rate-limited to once per 2000ms: {v_rate_limited:?}"
    );

    // 2000ms later (Chinese localization check): emits 2nd violation (`vl=5.0 >= max_vl`).
    engine.set_language(ServerLanguage::Zh);
    now_ms += 2_000;
    tick += 1;
    let v_freeze2 = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        now_ms,
        tick,
    );
    let f2 = v_freeze2
        .iter()
        .find(|v| v.check == CheckType::BadPackets)
        .expect("2nd TransactionFreeze must emit after 2000ms cooldown");
    assert!(f2.detail.contains("TransactionFreeze"), "zh detail={}", f2.detail);
    assert!(matches!(f2.action, ViolationAction::Kick(_)));

    // Once client responds with TransactionPong, queue clears and future ticks are clean.
    assert!(engine.on_transaction_response(p, tx_id, now_ms + 50).is_empty());
    now_ms += 3_000;
    tick += 1;
    assert!(engine
        .check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            now_ms,
            tick,
        )
        .is_empty());
}

#[test]
fn aqua_affinity_underwater_mining_zero_fp_and_airborne_dig_counters() {
    let mut blocks = StdMap::new();
    // Submerge player's feet + eyes in water while standing on stone floor at y=63.
    blocks.insert(BlockPos::new(0, 64, 0), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::WATER, 0));
    blocks.insert(BlockPos::new(0, 64, 1), BlockState::new(block::STONE, 0));
    let world = map_world(blocks);
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let target = BlockPos::new(0, 64, 1);

    // 1. With Aqua Affinity (`has_aqua_affinity = true`), Diamond Pickaxe (278) breaks STONE
    //    underwater at normal dry speed (~6 ticks = 300ms) with ZERO FastBreak FP.
    let aqua = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine
        .check_dig_with_tool_ext(
            aqua,
            "world",
            target,
            dig_status::START,
            2,
            Some(278),
            0,
            true,
            &world,
            1_000,
            20,
        )
        .is_empty());
    let v_aqua = engine.check_dig_with_tool_ext(
        aqua,
        "world",
        target,
        dig_status::FINISH,
        2,
        Some(278),
        0,
        true,
        &world,
        1_300,
        26,
    );
    assert!(
        v_aqua.is_empty(),
        "Aqua Affinity underwater mining false-flagged FastBreak: {v_aqua:?}"
    );

    // 2. Without Aqua Affinity (`has_aqua_affinity = false`), 300ms underwater stone break MUST flag FastBreak!
    let no_aqua = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine
        .check_dig_with_tool_ext(
            no_aqua,
            "world",
            target,
            dig_status::START,
            2,
            Some(278),
            0,
            false,
            &world,
            1_000,
            20,
        )
        .is_empty());
    let v_no_aqua = engine.check_dig_with_tool_ext(
        no_aqua,
        "world",
        target,
        dig_status::FINISH,
        2,
        Some(278),
        0,
        false,
        &world,
        1_300,
        26,
    );
    assert!(
        v_no_aqua.iter().any(|v| v.check == CheckType::FastBreak),
        "underwater FastBreak without Aqua Affinity must flag: {v_no_aqua:?}"
    );

    // 3. Airborne dig counters increment during active dig in check_movement_detailed and reset on START/CANCEL/slot switch.
    let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let flat = flat_ground();
    let _ = engine.check_dig_with_tool_ext(
        miner,
        "world",
        target,
        dig_status::START,
        2,
        Some(278),
        0,
        false,
        &world,
        2_000,
        40,
    );
    let _ = engine.check_movement(
        miner,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &flat,
        2_050,
        41,
    );
    let _ = engine.check_movement(
        miner,
        "world",
        Location::new(0.5, 64.42, 0.5, 0.0, 0.0, false),
        &flat,
        2_100,
        42,
    );
    {
        let entry = engine.players.get(&miner).unwrap();
        let d = entry.lock();
        assert_eq!(d.dig_total_ticks, 2);
        assert_eq!(d.dig_airborne_ticks, 1);
    }
    // Switching hotbar slot clears active dig state including airborne/total counters.
    let _ = engine.check_held_slot(miner, 1);
    {
        let entry = engine.players.get(&miner).unwrap();
        let d = entry.lock();
        assert_eq!(d.dig_total_ticks, 0);
        assert_eq!(d.dig_airborne_ticks, 0);
    }
}

#[test]
fn disabled_worlds_skips_all_checks_case_insensitively() {
    let cfg = AnticheatConfig {
        disabled_worlds: vec!["Lobby_Hub".to_string()],
        ..AnticheatConfig::default()
    };
    let engine = AnticheatEngine::new(cfg);
    let world = flat_ground();

    let p = Uuid::new_v4();
    engine.on_player_join(
        p,
        "LobbyPlayer",
        "lobby_hub",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        GameMode::Survival,
    );
    for tick in 1..=6 {
        engine.tick_decay(tick);
    }

    // All checks must return empty in the disabled world (case-insensitive match).
    assert!(engine
        .check_movement_detailed(
            p,
            "LOBBY_HUB",
            Location::new(0.5, 90.0, 0.5, 0.0, 95.0, false),
            &world,
            1_000,
            1,
            true,
        )
        .violations
        .is_empty());
    assert!(engine
        .check_attack(
            p,
            Some(p),
            EntityId(1),
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1_050,
            2,
        )
        .is_empty());
    assert!(engine
        .check_dig_with_tool_ext(
            p,
            "lobby_hub",
            BlockPos::new(0, 64, 1),
            99,
            9,
            None,
            0,
            false,
            &world,
            1_100,
            3,
        )
        .is_empty());
    assert!(engine
        .check_block_place_with_cursor_ext(
            p,
            "lobby_hub",
            BlockPos::new(0, 80, 0),
            Direction::Up.to_u8(),
            false,
            Some((2.0, 2.0, 2.0)),
            &world,
            1_150,
            false,
        )
        .is_empty());
    assert!(engine.check_held_slot(p, 9).is_empty());
    assert!(engine.check_window_click(p, 0, -50, 0, 9, 1_200).is_empty());
    assert!(engine.check_flight_ability(p, true).is_empty());
    assert!(engine.on_transaction_response(p, -999, 1_250).is_empty());

    // After teleporting into an enabled world, checks enforce normally!
    engine.on_player_teleport(
        p,
        "bedwars_1",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
    );
    for tick in 10..=55 {
        engine.tick_decay(tick);
    }
    assert!(engine
        .check_held_slot(p, 9)
        .iter()
        .any(|v| v.check == CheckType::BadPackets));
    assert!(engine
        .check_flight_ability(p, true)
        .iter()
        .any(|v| v.check == CheckType::BadPackets));
}

#[test]
fn record_right_click_refund_respawn_slot_reset_and_engine_hooks() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));

    // 1. `record_right_click` refunds billed 1.17+ duplicate PosRot timer delta within <= 25ms.
    engine.set_player_protocol(p, 755);
    {
        let entry = engine.players.get(&p).unwrap();
        let mut d = entry.lock();
        d.timer_balance_ms = 120.0;
        d.last_dup_posrot_billed_ms = 5_000;
        d.last_dup_posrot_billed_delta = 45.0;
        d.last_seen_now_ms = 5_015;
    }
    engine.last_seen_now_ms.store(5_015, Ordering::Relaxed);
    engine.record_right_click(p);
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(
            (d.timer_balance_ms - 75.0).abs() < 1e-6,
            "expected 120 - 45 = 75.0, got {}",
            d.timer_balance_ms
        );
        assert_eq!(d.last_dup_posrot_billed_ms, 0);
        assert_eq!(d.last_dup_posrot_billed_delta, 0.0);
    }
    // Beyond 120ms confirmation window -> MUST NOT refund.
    {
        let entry = engine.players.get(&p).unwrap();
        let mut d = entry.lock();
        d.timer_balance_ms = 120.0;
        d.last_dup_posrot_billed_ms = 5_000;
        d.last_dup_posrot_billed_delta = 45.0;
        d.last_seen_now_ms = 5_150;
    }
    engine.last_seen_now_ms.store(5_150, Ordering::Relaxed);
    engine.record_right_click(p);
    assert!(
        (engine.players.get(&p).unwrap().lock().timer_balance_ms - 120.0).abs() < 1e-6,
        "stale >120ms dup PosRot must not be refunded"
    );

    // 2. `on_player_respawn` clears `last_held_slot`, `using_item`, and `open_window_id`.
    assert!(engine.check_held_slot(p, 3).is_empty());
    engine.on_window_open(p, 2);
    let _ = engine.set_using_item(p, true, 5_100);
    engine.on_player_respawn(p);
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.last_held_slot, None);
        assert!(!d.using_item);
        assert_eq!(d.using_item_since_ms, 0);
        assert_eq!(d.open_window_id, None);
    }
    // Re-selecting slot 3 immediately after respawn must NOT false-flag DuplicateSlot!
    assert!(engine.check_held_slot(p, 3).is_empty());

    // 3. `check_held_slot`: DuplicateSlot gated on `exempt_ticks == 0`, InvalidSlot still enforced.
    engine.exempt_player_ticks(p, 5);
    assert!(
        engine.check_held_slot(p, 3).is_empty(),
        "DuplicateSlot must be suppressed during exempt_ticks > 0"
    );
    assert!(
        engine
            .check_held_slot(p, 9)
            .iter()
            .any(|v| v.check == CheckType::BadPackets),
        "InvalidSlot must remain enforced during exempt_ticks > 0"
    );
    for tick in 10..=16 {
        engine.tick_decay(tick);
    }
    // Buffered DuplicateSlot triggers after 3 consecutive duplicate slot packets once exempt_ticks == 0.
    let mut dup_slot_flagged = false;
    for _ in 0..3 {
        if engine
            .check_held_slot(p, 3)
            .iter()
            .any(|v| v.check == CheckType::BadPackets)
        {
            dup_slot_flagged = true;
        }
    }
    assert!(
        dup_slot_flagged,
        "DuplicateSlot must flag once exempt_ticks == 0"
    );

    // 4. `on_transaction_response` deduplicates additive explosion `PendingVerticalKb`.
    engine.register_explosion_knockback(p, 0.5, 0.85, 0.0, 4);
    let tx_exp = engine.next_transaction_id(p).unwrap();
    engine.record_outbound_transaction(
        p,
        tx_exp,
        TxEvent::Velocity {
            vx: 0.5,
            vy: 0.85,
            vz: 0.0,
            is_explosion: true,
            grace_ticks: 4,
        },
    );
    assert!(engine.on_transaction_response(p, tx_exp, 5_200).is_empty());
    assert_eq!(
        engine
            .players
            .get(&p)
            .unwrap()
            .lock()
            .pending_vertical_kbs
            .len(),
        1,
        "confirmed explosion Velocity tx must not push duplicate PendingVerticalKb"
    );

    // 5. `check_attack` latches `pending_attack_slowdown` / `was_sprinting_on_attack` /
    //    `must_attack_slow` ONLY on remote player targets (`victim_uuid.is_some()`) while sprinting
    //    (NEVER on non-player mobs!), increments `same_tick_attack_count`, and
    //    `note_entity_push_nearby` grants >= 3 ticks.
    let target_player = Uuid::new_v4();
    let _ = engine.check_attack(
        p,
        Some(target_player),
        EntityId(42),
        Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
        &world,
        5_300,
        100,
    );
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(!d.pending_attack_slowdown);
        assert!(!d.was_sprinting_on_attack);
        assert!(!d.must_attack_slow);
        assert_eq!(d.same_tick_attack_count, 1);
    }
    engine.set_player_sprinting(p, true);
    let _ = engine.check_attack(
        p,
        Some(target_player),
        EntityId(42),
        Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
        &world,
        5_310,
        100,
    );
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(d.pending_attack_slowdown);
        assert!(d.was_sprinting_on_attack);
        assert!(d.must_attack_slow);
        assert_eq!(d.same_tick_attack_count, 2);
    }
    engine.set_player_sprinting(p, false);
    engine.note_entity_push_nearby(p);
    assert!(engine.players.get(&p).unwrap().lock().entity_push_hint_ticks >= 3);

    // 6. `check_block_place_with_cursor_no_record` does NOT poison `recent_world_places`.
    let place_pos = BlockPos::new(0, 64, 1);
    let v_place = engine.check_block_place_with_cursor_no_record(
        p,
        "world",
        place_pos,
        Direction::Up.to_u8(),
        false,
        Some((0.5, 1.0, 0.5)),
        &world,
        5_400,
    );
    assert!(v_place.is_empty(), "legit place failed: {v_place:?}");
    let poisoned = engine
        .recent_world_places
        .world_shard("world")
        .is_some_and(|s| s.map.read().contains_key(&place_pos));
    assert!(
        !poisoned,
        "check_block_place_with_cursor_no_record must NOT insert into recent_world_places"
    );
}

#[test]
fn wave3_engine_fp_wiring_and_new_public_apis() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let flat = flat_ground();

    // 1. `on_arm_swing_digging`: updates NoSwing state WITHOUT adding AutoClicker clicks or PostPacket.
    let digger = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine
        .check_movement(digger, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 1_000, 1)
        .is_empty());
    {
        let entry = engine.players.get(&digger).unwrap();
        let mut d = entry.lock();
        d.no_swing_buffer = 1.0;
        d.swing_since_last_attack = false;
    }
    engine.on_arm_swing_digging(digger, 1_002);
    {
        let entry = engine.players.get(&digger).unwrap();
        let d = entry.lock();
        assert_eq!(d.last_swing_ms, 1_002);
        assert!(d.swing_since_last_attack);
        assert!((d.no_swing_buffer - 0.75).abs() < 1e-9);
        assert!(d.click_timestamps_ms.is_empty());
        assert!(d.click_history.is_empty());
        assert!(d.pending_post_action_ms.is_none());
    }

    // 2. `set_using_item_ext` + C5 Creative/flying NoSlow-SprintUse exemption.
    let eater = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(eater, true);
    assert!(engine.set_using_item_ext(eater, true, true, 2_000).is_empty());
    assert!(engine.players.get(&eater).unwrap().lock().last_using_item_is_consumable);
    assert!(engine.set_using_item(eater, false, 2_100).is_empty());
    assert!(!engine.players.get(&eater).unwrap().lock().last_using_item_is_consumable);

    let creative = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_gamemode_change(creative, GameMode::Creative);
    for tick in 1..=30 {
        engine.tick_decay(tick);
    }
    engine.set_player_sprinting(creative, true);
    assert!(engine.set_using_item_ext(creative, true, false, 2_000).is_empty());
    for i in 1..=12u64 {
        let t = 2_000 + i * 50;
        let v_move = engine.check_movement(
            creative,
            "world",
            Location::new(0.5, 64.0, 0.5 + (i as f64) * 0.25, 0.0, 0.0, true),
            &flat,
            t,
            30 + i,
        );
        assert!(
            v_move.is_empty(),
            "Creative player must never trigger NoSlow-SprintUse on movement: {v_move:?}"
        );
        let v_use = engine.set_using_item_ext(creative, true, false, t);
        assert!(
            v_use.is_empty(),
            "Creative player must never trigger NoSlow-SprintUse in set_using_item_ext: {v_use:?}"
        );
    }

    // 3. `mark_keepalive_pair_tx` + `on_raw_keepalive_rtt`: WiFi spike 0 FP, real spoof caught,
    //    and `on_transaction_response` suppresses legacy EWMA PingSpoof once paired KA is active.
    let ka_legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.on_player_ping(ka_legit, 2_000); // stale high EWMA ping after a WiFi stall
    for i in 0..8u64 {
        let sent_ms = 10_000 + i * 500;
        engine.last_seen_now_ms.store(sent_ms, Ordering::Relaxed);
        engine.players.get(&ka_legit).unwrap().lock().last_seen_now_ms = sent_ms;
        let tx_id = engine.next_transaction_id(ka_legit).unwrap();
        engine.record_outbound_transaction(ka_legit, tx_id, TxEvent::PingMarker);
        engine.mark_keepalive_pair_tx(ka_legit, tx_id);
        let rtt = if i == 0 { 2_500 } else { 30 };
        let v_tx = engine.on_transaction_response(ka_legit, tx_id, sent_ms + u64::from(rtt));
        assert!(
            v_tx.is_empty(),
            "paired KA connection must not double-flag legacy EWMA PingSpoof: {v_tx:?}"
        );
        let v_ka = engine.on_raw_keepalive_rtt(ka_legit, rtt, sent_ms + u64::from(rtt) + 5);
        assert!(v_ka.is_empty(), "legit WiFi spike + recovery false-flagged PingSpoof: {v_ka:?}");
    }
    let ka_spoof = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut spoof_flagged = false;
    for i in 0..6u64 {
        let sent_ms = 20_000 + i * 500;
        engine.last_seen_now_ms.store(sent_ms, Ordering::Relaxed);
        engine.players.get(&ka_spoof).unwrap().lock().last_seen_now_ms = sent_ms;
        let tx_id = engine.next_transaction_id(ka_spoof).unwrap();
        engine.record_outbound_transaction(ka_spoof, tx_id, TxEvent::PingMarker);
        engine.mark_keepalive_pair_tx(ka_spoof, tx_id);
        assert!(engine.on_transaction_response(ka_spoof, tx_id, sent_ms + 30).is_empty());
        let v_ka = engine.on_raw_keepalive_rtt(ka_spoof, 600, sent_ms + 600);
        if v_ka
            .iter()
            .any(|v| v.check == CheckType::BadPackets && v.detail.contains("PingSpoof"))
        {
            spoof_flagged = true;
        }
    }
    assert!(spoof_flagged, "sustained raw KeepAlive PingSpoof must flag BadPackets");

    // 4. `check_attack_with_aabbs`: moving mob multi-AABB slice passes cleanly; out-of-reach flags Reach.
    let mob_fighter = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let far_mob = Aabb::new(0.2, 64.0, 4.7, 0.8, 64.4, 5.3);
    let prev_in_reach_mob = Aabb::new(0.2, 64.0, 2.5, 0.8, 64.4, 3.1);
    let v_mob_ok = engine.check_attack_with_aabbs(
        mob_fighter,
        EntityId(300),
        &[far_mob, prev_in_reach_mob],
        30_000,
    );
    assert!(
        v_mob_ok.is_empty(),
        "moving mob with valid previous-tick AABB in slice false-flagged: {v_mob_ok:?}"
    );
    let v_mob_far = engine.check_attack_with_aabbs(
        mob_fighter,
        EntityId(301),
        &[Aabb::new(0.2, 64.0, 6.2, 0.8, 64.4, 6.8)],
        30_100,
    );
    assert!(
        v_mob_far.iter().any(|v| v.check == CheckType::Reach),
        "out-of-reach mob attack must flag Reach: {v_mob_far:?}"
    );

    // 5. `record_outbound_transaction` HeldSlot + Abilities flight-revoke transaction lifecycle.
    let tx_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    assert!(engine.check_held_slot(tx_p, 2).is_empty());
    let tx_slot = engine.next_transaction_id(tx_p).unwrap();
    engine.record_outbound_transaction(tx_p, tx_slot, TxEvent::HeldSlot(2));
    assert!(engine.players.get(&tx_p).unwrap().lock().pending_server_slot_change);
    for _ in 0..5 {
        assert!(
            engine.check_held_slot(tx_p, 2).is_empty(),
            "pending server slot change must suppress DuplicateSlot"
        );
    }
    assert!(engine.on_transaction_response(tx_p, tx_slot, 31_000).is_empty());
    assert!(!engine.players.get(&tx_p).unwrap().lock().pending_server_slot_change);

    engine.set_player_flight(tx_p, true, true);
    engine.set_player_flight(tx_p, false, false);
    {
        let entry = engine.players.get(&tx_p).unwrap();
        let d = entry.lock();
        assert!(d.flight_revoke_tx_pending);
        assert!(d.flight_revoke_grace_ticks >= 60);
    }
    let tx_ab = engine.next_transaction_id(tx_p).unwrap();
    engine.record_outbound_transaction(
        tx_p,
        tx_ab,
        TxEvent::Abilities {
            allow_flying: false,
            is_flying: false,
        },
    );
    assert!(engine.check_flight_ability(tx_p, true).is_empty());
    assert!(engine.on_transaction_response(tx_p, tx_ab, 31_050).is_empty());
    {
        let entry = engine.players.get(&tx_p).unwrap();
        let d = entry.lock();
        assert!(!d.flight_revoke_tx_pending);
        assert!(d.flight_revoke_grace_ticks <= 1);
    }

    // 6. C2 PostPacket: frame hitch (<35ms to next Move) -> 0 FP; sustained PostPacket (>=35ms) -> flags!
    let post_hitch = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut t = 40_000u64;
    for i in 1..=8u64 {
        t += 50;
        let _ = engine.check_movement(post_hitch, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, t, i * 2);
        let _ = engine.on_arm_swing(post_hitch, t + 2);
        t += 10; // next Move arrives 8ms after Action (<35ms -> frame hitch)
        let v = engine.check_movement(post_hitch, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, t, i * 2 + 1);
        assert!(
            v.iter().all(|x| x.check != CheckType::BadPackets),
            "frame hitch false-flagged PostPacket: {v:?}"
        );
    }
    let post_cheat = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut pt = 50_000u64;
    let mut post_flagged = false;
    for i in 1..=8u64 {
        let v = engine.check_movement(post_cheat, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, pt, i);
        if v.iter().any(|x| x.check == CheckType::BadPackets && x.detail.contains("PostPacket")) {
            post_flagged = true;
        }
        let _ = engine.on_arm_swing(post_cheat, pt + 2);
        pt += 50; // next Move arrives 48ms after Action (>=35ms -> confirmed PostPacket!)
    }
    assert!(post_flagged, "sustained PostPacket must flag on next Move resolution");

    // 7. C7 & H4: 1.13+ open-water sprint-swimming pose = 0.6 and ±0.30 ceiling clearance probe.
    let mut water_map = StdMap::new();
    for x in -1..=1 {
        for z in -1..=1 {
            water_map.insert(BlockPos::new(x, 63, z), BlockState::new(block::STONE, 0));
            water_map.insert(BlockPos::new(x, 64, z), BlockState::new(block::WATER, 0));
        }
    }
    let water_world = map_world(water_map);
    let swimmer = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, false));
    engine.set_player_protocol(swimmer, 393);
    engine.set_player_sprinting(swimmer, true);
    {
        let entry = engine.players.get(&swimmer).unwrap();
        let d = entry.lock();
        let cache = LocalWorldCache::sample(
            &water_world,
            "world",
            Aabb::from_player_location(&d.location),
        );
        assert!(
            (effective_pose_height_in_cache(&d, &d.location, &cache) - 0.6).abs() < 1e-9,
            "1.13+ open-water sprint-swimming must use 0.6 pose height"
        );
    }

    // 8. C9: melee knockback retains in-flight explosion knockbacks.
    let kb_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.register_explosion_knockback(kb_p, 1.2, 0.8, 0.0, 4);
    engine.register_knockback(kb_p, 0.35, 0.36, 0.0);
    {
        let entry = engine.players.get(&kb_p).unwrap();
        let d = entry.lock();
        assert!(
            d.pending_knockbacks.iter().any(|kb| kb.is_explosion),
            "melee KB must NEVER evict an in-flight explosion KB"
        );
    }

    // 9. C11: movement tick integrates `dig_accum_progress` (+1.0 grounded dry, +0.2 airborne/water).
    let miner = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    {
        let entry = engine.players.get(&miner).unwrap();
        let mut d = entry.lock();
        d.digging_target = Some(BlockPos::new(0, 64, 2));
        d.digging_start_ms = Some(60_000);
        d.dig_accum_progress = 0.0;
    }
    let _ = engine.check_movement(miner, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 60_050, 1);
    let _ = engine.check_movement(miner, "world", Location::new(0.5, 64.42, 0.5, 0.0, 0.0, false), &flat, 60_100, 2);
    {
        let entry = engine.players.get(&miner).unwrap();
        let d = entry.lock();
        assert!(
            (d.dig_accum_progress - 1.2).abs() < 1e-6,
            "expected 1.0 (grounded) + 0.2 (airborne) = 1.2, got {}",
            d.dig_accum_progress
        );
    }

    // 10. H9: `pending_bed_break` resolves on next movement/look tick (flick refunded; facing away flagged).
    let mut bed_map = StdMap::new();
    for x in -2..=4 {
        for z in -2..=4 {
            bed_map.insert(BlockPos::new(x, 63, z), BlockState::new(block::STONE, 0));
        }
    }
    let bed_pos = BlockPos::new(0, 64, 3);
    bed_map.insert(bed_pos, BlockState::new(block::BED, 0));
    let bed_world = map_world(bed_map);

    // 10a. Facing away (yaw=180) on START, then flicking onto bed (yaw=0, pitch=20) next tick -> 0 FP!
    let flick_bed = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true));
    let _ = engine.check_movement(
        flick_bed,
        "world",
        Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true),
        &bed_world,
        70_000,
        1,
    );
    let v_start_ok = engine.check_dig(
        flick_bed,
        "world",
        bed_pos,
        dig_status::START,
        2,
        &bed_world,
        70_020,
        1,
    );
    assert!(v_start_ok.is_empty(), "exposed bed START should defer 1 tick: {v_start_ok:?}");
    assert!(engine.players.get(&flick_bed).unwrap().lock().pending_bed_break.is_some());
    let v_resolve_ok = engine.check_movement(
        flick_bed,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 20.0, true),
        &bed_world,
        70_050,
        2,
    );
    assert!(
        v_resolve_ok.iter().all(|v| v.check != CheckType::BedFucker),
        "legit post-look flick onto exposed bed must refund cleanly: {v_resolve_ok:?}"
    );
    assert!(engine.players.get(&flick_bed).unwrap().lock().pending_bed_break.is_none());

    // 10b. Facing away on START AND still facing away (yaw=180) on next tick -> flags BedFucker!
    let cheat_bed = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true));
    let _ = engine.check_movement(
        cheat_bed,
        "world",
        Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true),
        &bed_world,
        71_000,
        1,
    );
    let _ = engine.check_dig(
        cheat_bed,
        "world",
        bed_pos,
        dig_status::START,
        2,
        &bed_world,
        71_020,
        1,
    );
    let v_resolve_cheat = engine.check_movement(
        cheat_bed,
        "world",
        Location::new(0.5, 64.0, 0.5, 180.0, 0.0, true),
        &bed_world,
        71_050,
        2,
    );
    assert!(
        v_resolve_cheat.iter().any(|v| v.check == CheckType::BedFucker),
        "BedFucker still facing away on next tick must flag: {v_resolve_cheat:?}"
    );

    // 11. `on_window_open` stamps `open_window_since_ms`, `killaura_suppress_until_ms` requires vl >= 6.0,
    //     and `tick_decay` decays all 12 buffers by >= 0.02.
    let ui_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.last_seen_now_ms.store(80_000, Ordering::Relaxed);
    engine.on_window_open(ui_p, 4);
    assert_eq!(engine.players.get(&ui_p).unwrap().lock().open_window_since_ms, 80_000);
    engine.on_window_close(ui_p);
    assert_eq!(engine.players.get(&ui_p).unwrap().lock().open_window_since_ms, 0);

    {
        let entry = engine.players.get(&ui_p).unwrap();
        let mut d = entry.lock();
        d.bad_gcd_buffer = 1.0;
        d.snap_back_buffer = 1.0;
        d.silent_v_return_buffer = 1.0;
        d.aim_lock_buffer = 1.0;
        d.snap_stop_buffer = 1.0;
        d.switch_aura_buffer = 1.0;
        d.post_look_desync_buffer = 1.0;
        d.wall_cps_buffer = 1.0;
        d.silent_strafe_buffer = 1.0;
        d.blink_burst_buffer = 1.0;
        d.dup_slot_buffer = 1.0;
        d.noslow_proto_buffer = 1.0;
    }
    engine.tick_decay(200);
    engine.flush_player_decay(ui_p);
    {
        let entry = engine.players.get(&ui_p).unwrap();
        let d = entry.lock();
        for (name, val) in [
            ("bad_gcd", d.bad_gcd_buffer),
            ("snap_back", d.snap_back_buffer),
            ("silent_v_return", d.silent_v_return_buffer),
            ("aim_lock", d.aim_lock_buffer),
            ("snap_stop", d.snap_stop_buffer),
            ("switch_aura", d.switch_aura_buffer),
            ("post_look_desync", d.post_look_desync_buffer),
            ("wall_cps", d.wall_cps_buffer),
            ("silent_strafe", d.silent_strafe_buffer),
            ("blink_burst", d.blink_burst_buffer),
            ("dup_slot", d.dup_slot_buffer),
            ("noslow_proto", d.noslow_proto_buffer),
        ] {
            assert!(val <= 0.98 + 1e-9, "{name} decay < 0.02 (got {val})");
        }
    }

    let cfg = engine.compiled_config();
    {
        let entry = engine.players.get(&ui_p).unwrap();
        let mut d = entry.lock();
        let f1 = CombatFinding {
            check: CheckType::KillAura,
            vl: 4.5,
            detail_en: "blip".to_string(),
            detail_zh: "blip".to_string(),
            force_cancel: false,
        };
        let _ = engine.record_combat_finding_from_movement(&cfg, &mut d, f1, 90_000);
        assert_eq!(
            d.killaura_suppress_until_ms, 0,
            "vl=4.5 < 6.0 must not engage 1.5s attack suppression"
        );
        let f2 = CombatFinding {
            check: CheckType::KillAura,
            vl: 2.0,
            detail_en: "repeat".to_string(),
            detail_zh: "repeat".to_string(),
            force_cancel: false,
        };
        let _ = engine.record_combat_finding_from_movement(&cfg, &mut d, f2, 90_050);
        assert!(
            d.killaura_suppress_until_ms >= 91_550,
            "vl=6.5 >= 6.0 must engage 1.5s attack suppression"
        );
    }
}

#[test]
fn generic_kick_and_ban_messages_hide_check_names_vl_and_details_bilingual() {
    use crate::checks::{generic_ban_message, generic_ban_reason, generic_kick_message};
    use a05777mc_types::AnticheatCheckConfig;

    let has_cjk = |s: &str| s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c));

    let assert_generic = |msg: &str, lang: ServerLanguage, detail: &str| {
        match lang {
            ServerLanguage::Zh => {
                assert!(
                    msg.contains("疑似作弊"),
                    "Zh punish message must contain '疑似作弊', got: {msg}"
                );
            }
            ServerLanguage::En => {
                assert!(
                    msg.contains("Suspected cheating"),
                    "En punish message must contain 'Suspected cheating', got: {msg}"
                );
                assert!(
                    !has_cjk(msg),
                    "En punish message must not contain CJK characters: {msg}"
                );
            }
        }
        for check in CheckType::ALL {
            assert!(
                !msg.contains(check.display_name()),
                "punish message leaked English check name {:?}: {msg}",
                check.display_name()
            );
            assert!(
                !msg.contains(check.display_name_zh()),
                "punish message leaked Chinese check name {:?}: {msg}",
                check.display_name_zh()
            );
        }
        for forbidden in [
            "VL",
            "vl",
            "[反作弊]",
            "[AntiCheat]",
            "Aim-GCD",
            "SilentSnapBack",
            "InvalidPitch",
            "TransactionFreeze",
            "飞行",
            "杀戮光环",
            "异常发包",
            detail,
        ] {
            if !forbidden.is_empty() {
                assert!(
                    !msg.contains(forbidden),
                    "punish message leaked forbidden token {forbidden:?}: {msg}"
                );
            }
        }
    };

    // 1. Direct helper checks for both Zh & En.
    assert_eq!(generic_ban_reason(ServerLanguage::Zh), "疑似作弊");
    assert_eq!(generic_ban_reason(ServerLanguage::En), "Suspected cheating");
    assert!(!has_cjk(generic_ban_reason(ServerLanguage::En)));
    assert_generic(generic_kick_message(ServerLanguage::Zh), ServerLanguage::Zh, "");
    assert_generic(generic_kick_message(ServerLanguage::En), ServerLanguage::En, "");
    assert_generic(generic_ban_message(ServerLanguage::Zh), ServerLanguage::Zh, "");
    assert_generic(generic_ban_message(ServerLanguage::En), ServerLanguage::En, "");

    // 2. Engine-generated Kick and Ban actions across both languages must stay generic while
    //    internal VL and staff alerts retain full diagnostic detail.
    for lang in [ServerLanguage::Zh, ServerLanguage::En] {
        for (punish_action, expect_ban) in [("kick", false), ("ban", true)] {
            let mut cfg = AnticheatConfig::default();
            cfg.checks.insert(
                "badpackets".to_string(),
                AnticheatCheckConfig::new(true, 1.0, 0.5, punish_action),
            );
            cfg.checks.insert(
                "killaura".to_string(),
                AnticheatCheckConfig::new(true, 1.0, 0.5, punish_action),
            );
            let engine = AnticheatEngine::with_language(cfg, lang);
            let world = flat_ground();

            // BadPackets (invalid pitch)
            let p1 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
            let vs = engine.check_movement(
                p1,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 120.0, true),
                &world,
                500,
                10,
            );
            let v = vs
                .iter()
                .find(|v| v.check == CheckType::BadPackets)
                .expect("BadPackets violation expected");
            assert!(
                engine
                    .get_violations(p1)
                    .get(&CheckType::BadPackets)
                    .copied()
                    .unwrap_or(0.0)
                    >= 1.0
            );
            let staff_alert = v.format_staff_alert_localized(lang);
            assert!(
                staff_alert.contains(CheckType::BadPackets.localized_name(lang))
                    && staff_alert.contains("VL:")
                    && staff_alert.contains(&v.detail),
                "staff alert must remain detailed: {staff_alert}"
            );
            match &v.action {
                ViolationAction::Ban(msg) if expect_ban => {
                    assert_generic(msg, lang, &v.detail);
                }
                ViolationAction::Kick(msg) if !expect_ban => {
                    assert_generic(msg, lang, &v.detail);
                }
                other => panic!(
                    "expected {} for lang={lang:?}, got {other:?}",
                    if expect_ban { "Ban" } else { "Kick" }
                ),
            }

            // KillAura finding via record_violation
            let p2 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
            let compiled = engine.compiled_config();
            let kv = {
                let entry = engine.players.get(&p2).unwrap();
                let mut d = entry.lock();
                engine
                    .record_combat_finding_from_movement(
                        &compiled,
                        &mut d,
                        CombatFinding {
                            check: CheckType::KillAura,
                            vl: 5.0,
                            detail_en: "Aim-GCD SilentSnapBack diagnostic".to_string(),
                            detail_zh: "Aim-GCD SilentSnapBack 诊断详情".to_string(),
                            force_cancel: true,
                        },
                        1_000,
                    )
                    .expect("KillAura violation expected")
            };
            assert!(
                engine
                    .get_violations(p2)
                    .get(&CheckType::KillAura)
                    .copied()
                    .unwrap_or(0.0)
                    >= 5.0
            );
            let ka_alert = kv.format_staff_alert_localized(lang);
            assert!(
                ka_alert.contains(CheckType::KillAura.localized_name(lang))
                    && ka_alert.contains("SilentSnapBack"),
                "KillAura staff alert must remain detailed: {ka_alert}"
            );
            match &kv.action {
                ViolationAction::Ban(msg) if expect_ban => {
                    assert_generic(msg, lang, &kv.detail);
                }
                ViolationAction::Kick(msg) if !expect_ban => {
                    assert_generic(msg, lang, &kv.detail);
                }
                other => panic!(
                    "expected KillAura {} for lang={lang:?}, got {other:?}",
                    if expect_ban { "Ban" } else { "Kick" }
                ),
            }
        }
    }
}

#[test]
fn issue1_chunk_grace_1214_walk_jump_zero_fp_and_server_unloaded_fly_caught() {
    use std::sync::atomic::AtomicBool;

    struct GraceTestWorld {
        grace_active: Arc<AtomicBool>,
    }

    impl BlockLookup for GraceTestWorld {
        fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
            if pos.y <= 63 {
                BlockState::new(block::STONE, 0)
            } else {
                BlockState::AIR
            }
        }

        fn is_chunk_loaded(&self, _world: &str, pos: BlockPos) -> bool {
            let (cx, cz) = (pos.x >> 4, pos.z >> 4);
            if cx == 5 && cz == 5 {
                return false; // genuinely unloaded on server
            }
            if cx == -1 && cz == 0 && self.grace_active.load(Ordering::Relaxed) {
                return false; // server-loaded, client chunk-grace window active
            }
            true
        }

        fn is_chunk_server_loaded(&self, _world: &str, pos: BlockPos) -> bool {
            let (cx, cz) = (pos.x >> 4, pos.z >> 4);
            !(cx == 5 && cz == 5)
        }
    }

    let grace_active = Arc::new(AtomicBool::new(true));
    let world = GraceTestWorld {
        grace_active: Arc::clone(&grace_active),
    };
    let engine = AnticheatEngine::new(AnticheatConfig::default());

    // 1. 1.21.4 player sprints across x=0 into a server-loaded chunk-grace chunk (-1, 0),
    //    jumps inside the grace window, and exits grace mid-sprint & mid-jump -> 0 Fly/Speed FP!
    let p = setup_player(&engine, Location::new(0.4, 64.0, 0.5, 90.0, 0.0, true));
    engine.set_player_protocol(p, 769);
    engine.set_player_sprinting(p, true);

    let mut x = 0.4_f64;
    let mut y = 64.0_f64;
    let mut vx = 0.0_f64;
    let mut vy = 0.0_f64;
    let mut on_ground = true;
    let mut t = 1_000_u64;
    let mut tick = 10_u64;

    // Sprint west (-X, yaw=90) across x=0 into chunk (-1, 0) while grace_active = true
    for step in 0..10_u64 {
        t += 50;
        tick += 1;
        // Ground sprint accel on stone: 0.98 * 0.13 * (0.16277136 / 0.6^3) = 0.1274
        let accel = 0.98 * 0.13 * (0.16277136 / (0.6_f64 * 0.6 * 0.6));
        vx -= accel;
        x += vx;
        vx *= 0.6 * 0.91;
        // Turn off chunk grace at step 6 to verify clean boundary handoff into full prediction!
        if step == 6 {
            grace_active.store(false, Ordering::Relaxed);
        }
        let vs = engine.check_movement(p, "world", Location::new(x, y, 0.5, 90.0, 0.0, true), &world, t, tick);
        assert!(
            vs.is_empty(),
            "1.21.4 sprint across server-loaded chunk-grace boundary false-flagged at step={step} (x={x:.3}): {vs:?}"
        );
    }

    // Re-enable chunk grace on (-1, 0), perform a full vanilla sprint-jump inside chunk-grace,
    // and expire chunk grace mid-air -> 0 Fly/Speed FP!
    grace_active.store(true, Ordering::Relaxed);
    for jtick in 0..14_u64 {
        t += 50;
        tick += 1;
        if jtick == 0 {
            // Takeoff jump + sprint-jump boost west (-X)
            let ground_accel = 0.98 * 0.13 * (0.16277136 / (0.6_f64 * 0.6 * 0.6));
            vx -= 0.2 + ground_accel;
            vy = 0.42;
            on_ground = false;
            x += vx;
            y += vy;
            vx *= 0.6 * 0.91;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        } else if !on_ground {
            vx -= 0.98 * 0.026;
            x += vx;
            y += vy;
            if y <= 64.0 {
                y = 64.0;
                vy = 0.0;
                on_ground = true;
            }
            vx *= 0.91;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        } else {
            let ground_accel = 0.98 * 0.13 * (0.16277136 / (0.6_f64 * 0.6 * 0.6));
            vx -= ground_accel;
            x += vx;
            vx *= 0.6 * 0.91;
        }
        // Expire chunk grace mid-jump (jtick == 3) to test airborne boundary velocity handoff!
        if jtick == 3 {
            grace_active.store(false, Ordering::Relaxed);
        }
        let vs = engine.check_movement(
            p,
            "world",
            Location::new(x, y, 0.5, 90.0, 0.0, on_ground),
            &world,
            t,
            tick,
        );
        assert!(
            vs.is_empty(),
            "1.21.4 jump in/out of server-loaded chunk-grace false-flagged at jtick={jtick} (x={x:.3}, y={y:.3}): {vs:?}"
        );
    }

    // 2. Blatant vertical burst (dy = 1.6) even inside client chunk-grace -> STILL flags Fly!
    grace_active.store(true, Ordering::Relaxed);
    let burst_cheater = setup_player(&engine, Location::new(-2.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(burst_cheater, 769);
    let vs_burst = engine.check_movement(
        burst_cheater,
        "world",
        Location::new(-2.5, 65.6, 0.5, 0.0, 0.0, false),
        &world,
        2_000,
        50,
    );
    assert!(
        vs_burst.iter().any(|v| v.check == CheckType::Fly),
        "blatant dy=1.6 vertical burst inside chunk-grace must still flag Fly: {vs_burst:?}"
    );

    // 3. Genuinely server-unloaded chunk (5, 5): dy = 0.42 ascent -> STILL flags Fly!
    let unloaded_cheater = setup_player(&engine, Location::new(84.5, 64.0, 84.5, 0.0, 0.0, false));
    engine.set_player_protocol(unloaded_cheater, 769);
    let vs_unloaded = engine.check_movement(
        unloaded_cheater,
        "world",
        Location::new(84.5, 64.42, 84.5, 0.0, 0.0, false),
        &world,
        2_050,
        51,
    );
    assert!(
        vs_unloaded.iter().any(|v| v.check == CheckType::Fly),
        "dy=0.42 ascent inside genuinely server-unloaded chunk must still flag Fly: {vs_unloaded:?}"
    );
}

#[test]
fn issue1_tcp_relay_jitter_and_post_tp_burst_zero_fp_and_real_timer_blink_caught() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // 1. Alternating TCP L4 relay stalls (250–1500ms) + coalesced bursts + interleaved slow
    //    jittered ticks + 60ms RTT-drop spillover tail at ~1.0x average rate -> 0 Timer/Blink FP!
    let relay = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(relay, 769);
    let mut t = 1_000_u64;
    let mut tick = 10_u64;
    assert!(engine
        .check_movement(relay, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, tick)
        .is_empty());

    let stall_patterns: &[(u64, usize, Option<u64>)] = &[
        (250, 4, None),
        (500, 9, Some(80)),  // 500ms stall + interleaved 80ms slow tick mid-burst
        (900, 17, None),
        (1_200, 23, Some(55)), // 1200ms stall + interleaved 55ms tick
        (1_500, 30, None),   // 1500ms stall + 1 extra packet (~60ms RTT-drop tail spillover!)
        (800, 15, None),
        (1_400, 27, None),
    ];
    for (cycle, &(stall_ms, burst_pkts, mid_slow_ms)) in stall_patterns.iter().enumerate() {
        t += stall_ms;
        tick += stall_ms / 50;
        let v_first = engine.check_movement(
            relay,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            t,
            tick,
        );
        assert!(v_first.is_empty(), "relay cycle={cycle} stall anchor flagged: {v_first:?}");

        for b in 0..burst_pkts {
            if let Some(slow_dt) = mid_slow_ms {
                if b == burst_pkts / 2 {
                    t += slow_dt;
                    tick += 1;
                    let v_slow = engine.check_movement(
                        relay,
                        "world",
                        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                        &world,
                        t,
                        tick,
                    );
                    assert!(v_slow.is_empty(), "relay cycle={cycle} mid-burst slow tick flagged: {v_slow:?}");
                    continue;
                }
            }
            t += 1;
            let v_burst = engine.check_movement(
                relay,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                t,
                tick,
            );
            assert!(
                v_burst.is_empty(),
                "TCP L4 relay jitter cycle={cycle} (stall={stall_ms}ms) false-flagged at burst #{b}: {v_burst:?}"
            );
        }
        // 10 steady 50ms ticks between stalls
        for _ in 0..10 {
            t += 50;
            tick += 1;
            engine.tick_decay(tick);
            let v_steady = engine.check_movement(
                relay,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                t,
                tick,
            );
            assert!(v_steady.is_empty(), "relay cycle={cycle} steady tick flagged: {v_steady:?}");
        }
    }

    // 2. Post-teleport coalesced burst after 900ms world-load/relay stall -> 0 Timer/Blink FP!
    let tp_loc = Location::new(20.5, 64.0, 20.5, 0.0, 0.0, true);
    engine.on_player_teleport(relay, "world", tp_loc);
    t += 900;
    tick += 18;
    // Exact teleport confirmation packet arrives after 900ms stall
    let v_conf = engine.check_movement(relay, "world", tp_loc, &world, t, tick);
    assert!(v_conf.is_empty(), "teleport confirm flagged: {v_conf:?}");
    // Clear the single remaining post-confirm movement_exempt_tick so Timer is actively evaluated
    engine.tick_decay(tick + 1);
    // 16 coalesced post-teleport ticks arrive right behind ConfirmTeleportation at 2ms spacing
    for b in 0..16_u64 {
        t += 2;
        let v_post_tp = engine.check_movement(relay, "world", tp_loc, &world, t, tick + 2 + b / 4);
        assert!(
            v_post_tp.is_empty(),
            "post-teleport coalesced burst false-flagged Timer/Blink at pkt #{b}: {v_post_tp:?}"
        );
    }

    // 3. Real 1.20x Timer (41ms/tick) on 1.21.4 -> STILL flags Timer!
    let timer_cheater = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(timer_cheater, 769);
    let mut ct = 1_000_u64;
    let mut caught_120x = false;
    for i in 1..=60_u64 {
        ct += 41;
        let vs = engine.check_movement(
            timer_cheater,
            "world",
            Location::new(5.5, 64.0, 0.5, (i % 7) as f32, 0.0, true),
            &world,
            ct,
            i,
        );
        if vs.iter().any(|v| v.check == CheckType::Timer) {
            caught_120x = true;
            break;
        }
    }
    assert!(caught_120x, "real 1.20x (41ms/tick) Timer on 1.21.4 must still flag");

    // 4. Real extreme Blink (4000ms hold + 75 moving packets @ 1ms) -> STILL flags Timer (Blink)!
    let blink_cheater = setup_player(&engine, Location::new(8.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(blink_cheater, 769);
    let mut bt = 1_000_u64;
    assert!(engine
        .check_movement(blink_cheater, "world", Location::new(8.5, 64.0, 0.5, 0.0, 0.0, true), &world, bt, 1)
        .is_empty());
    bt += 4_000;
    assert!(engine
        .check_movement(blink_cheater, "world", Location::new(8.5, 64.0, 0.5, 0.0, 0.0, true), &world, bt, 81)
        .is_empty());
    let mut caught_extreme_blink = false;
    for i in 0..75_u64 {
        bt += 1;
        let vs = engine.check_movement(
            blink_cheater,
            "world",
            Location::new(8.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            bt,
            82 + i / 5,
        );
        if vs.iter().any(|v| v.check == CheckType::Timer) {
            caught_extreme_blink = true;
            break;
        }
    }
    assert!(caught_extreme_blink, "extreme 4000ms/75-pkt Blink on 1.21.4 must still flag");
}

#[test]
fn issue1_velocity_1214_high_jitter_render_frame_and_exempt_zero_fp_and_antikb_caught() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Helper: activate Grim-style transaction tracking with given RTT (ms)
    let activate_tx = |p: Uuid, rtt_ms: u64| {
        let tx0 = engine.next_transaction_id(p).expect("tx0");
        engine.record_outbound_transaction(p, tx0, TxEvent::PingMarker);
        let sent = engine.players.get(&p).unwrap().lock().tx_tracker.pending.back().unwrap().sent_ms;
        assert!(engine.on_transaction_response(p, tx0, sent + rtt_ms).is_empty());
        assert!(engine.has_active_transactions(p));
    };

    // 1. 1.21.4 high-jitter delayed TransactionPong (+350ms = 7 pre-KB ticks) + render-frame
    //    early TransactionPong (3 ticks BEFORE KB movement arrives on tick 4) -> 0 Velocity FP!
    let legit = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(legit, 769);
    engine.on_player_ping(legit, 150);
    activate_tx(legit, 150);
    let mut t = 1_000_u64;
    let mut tick = 10_u64;
    assert!(engine
        .check_movement(legit, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, tick)
        .is_empty());

    // Emit KB (0.0, 0.40, 0.40) + trailing TxEvent::Velocity
    engine.register_knockback(legit, 0.0, 0.40, 0.40);
    let vel_tx = engine.next_transaction_id(legit).expect("vel_tx");
    engine.record_outbound_transaction(
        legit,
        vel_tx,
        TxEvent::Velocity {
            vx: 0.0,
            vy: 0.40,
            vz: 0.40,
            is_explosion: false,
            grace_ticks: 4,
        },
    );

    // 7 stationary pre-KB ticks (350ms jitter delay before TransactionPong lands) -> 0 Velocity FP
    for i in 0..7_u64 {
        t += 50;
        tick += 1;
        let vs = engine.check_movement(legit, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, tick);
        assert!(
            vs.iter().all(|v| v.check != CheckType::Velocity),
            "delayed TxPong pre-KB tick {i} false-flagged Velocity: {vs:?}"
        );
    }

    // TransactionPong now lands in render loop (3 ticks BEFORE client game tick applies KB!)
    assert!(engine.on_transaction_response(legit, vel_tx, t + 5).is_empty());
    assert_eq!(engine.players.get(&legit).unwrap().lock().confirmed_kbs.len(), 1);
    assert_eq!(engine.players.get(&legit).unwrap().lock().confirmed_kbs[0].max_wait_ticks, 6);

    // 3 pre-KB ticks after render-frame TransactionPong -> STILL 0 Velocity FP on 1.14+!
    for i in 0..3_u64 {
        t += 50;
        tick += 1;
        let vs = engine.check_movement(legit, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, t, tick);
        assert!(
            vs.iter().all(|v| v.check != CheckType::Velocity),
            "1.21.4 render-frame early TxPong pre-KB tick {i} false-flagged Velocity: {vs:?}"
        );
    }

    // Tick 4 after TransactionPong: client applies exact KB (0.0, 0.40, 0.40)!
    t += 50;
    tick += 1;
    let vs_kb = engine.check_movement(
        legit,
        "world",
        Location::new(0.5, 64.40, 0.90, 0.0, 0.0, false),
        &world,
        t,
        tick,
    );
    assert!(vs_kb.is_empty(), "1.21.4 tick-4 KB arrival false-flagged: {vs_kb:?}");
    assert!(engine.players.get(&legit).unwrap().lock().confirmed_kbs.is_empty());

    // 2. Movement-exempt cleanup: pre-exempt knockback cleared so late TxPong & post-exempt
    //    movement incur 0 Velocity FP!
    let ex = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(ex, 769);
    activate_tx(ex, 80);
    engine.register_knockback(ex, 0.0, 0.40, 0.40);
    let ex_tx = engine.next_transaction_id(ex).expect("ex_tx");
    engine.record_outbound_transaction(
        ex,
        ex_tx,
        TxEvent::Velocity {
            vx: 0.0,
            vy: 0.40,
            vz: 0.40,
            is_explosion: false,
            grace_ticks: 4,
        },
    );
    engine.grant_movement_exempt_ticks(ex, 2);
    assert!(engine.players.get(&ex).unwrap().lock().pending_knockbacks.is_empty());
    // Late TransactionPong arrives after exempt: recently_consumed_kbs suppresses stale confirmed_kb!
    let now_ex = engine.players.get(&ex).unwrap().lock().last_seen_now_ms.max(engine.elapsed_ms());
    assert!(engine.on_transaction_response(ex, ex_tx, now_ex + 100).is_empty());
    assert!(
        engine.players.get(&ex).unwrap().lock().confirmed_kbs.is_empty(),
        "stale pre-exempt Velocity tx must NOT re-populate confirmed_kbs"
    );

    // 3. Real 1.21.4 AntiKB WITH TransactionPong (0% KB across 4 confirmed ticks) -> STILL flags!
    let antikb_tx = setup_player(&engine, Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(antikb_tx, 769);
    activate_tx(antikb_tx, 20);
    let mut at = 2_000_u64;
    assert!(engine
        .check_movement(antikb_tx, "world", Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true), &world, at, 1)
        .is_empty());
    engine.register_knockback(antikb_tx, 0.0, 0.40, 0.40);
    let ak_tx = engine.next_transaction_id(antikb_tx).expect("ak_tx");
    engine.record_outbound_transaction(
        antikb_tx,
        ak_tx,
        TxEvent::Velocity {
            vx: 0.0,
            vy: 0.40,
            vz: 0.40,
            is_explosion: false,
            grace_ticks: 4,
        },
    );
    assert!(engine.on_transaction_response(antikb_tx, ak_tx, at + 20).is_empty());
    let mut caught_tx_antikb = false;
    for i in 1..=7_u64 {
        at += 50;
        let vs = engine.check_movement(
            antikb_tx,
            "world",
            Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            at,
            1 + i,
        );
        if vs.iter().any(|v| v.check == CheckType::Velocity) {
            caught_tx_antikb = true;
            break;
        }
    }
    assert!(caught_tx_antikb, "1.21.4 tx-confirmed 0% AntiKB must still flag Velocity");

    // 4. Real 1.21.4 AntiKB WITHHELD TransactionPong (low RTT, 0% KB for 26 ticks) -> STILL flags,
    //    AND a late TransactionPong afterwards must NOT double-flag!
    let antikb_hold = setup_player(&engine, Location::new(15.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(antikb_hold, 769);
    engine.on_player_ping(antikb_hold, 10);
    activate_tx(antikb_hold, 10);
    let mut ht = 3_000_u64;
    assert!(engine
        .check_movement(antikb_hold, "world", Location::new(15.5, 64.0, 0.5, 0.0, 0.0, true), &world, ht, 1)
        .is_empty());
    engine.register_knockback(antikb_hold, 0.0, 0.40, 0.40);
    let hold_tx = engine.next_transaction_id(antikb_hold).expect("hold_tx");
    engine.record_outbound_transaction(
        antikb_hold,
        hold_tx,
        TxEvent::Velocity {
            vx: 0.0,
            vy: 0.40,
            vz: 0.40,
            is_explosion: false,
            grace_ticks: 4,
        },
    );
    let mut caught_withheld_antikb = false;
    for i in 1..=26_u64 {
        ht += 50;
        let vs = engine.check_movement(
            antikb_hold,
            "world",
            Location::new(15.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            ht,
            1 + i,
        );
        if vs.iter().any(|v| v.check == CheckType::Velocity) {
            caught_withheld_antikb = true;
            break;
        }
    }
    assert!(caught_withheld_antikb, "1.21.4 withheld-TxPong AntiKB must still flag within 26 ticks");
    // Late TransactionPong arrives right after pending_knockbacks expired -> must NOT re-queue!
    assert!(engine.on_transaction_response(antikb_hold, hold_tx, ht + 50).is_empty());
    assert!(
        engine.players.get(&antikb_hold).unwrap().lock().confirmed_kbs.is_empty(),
        "expired pending_knockbacks must record in recently_consumed_kbs to prevent double-flagging"
    );
}

#[test]
fn issue1_1214_omitted_jump_apex_with_wasd_zero_fp_and_fly_caught() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();

    // Test both non-sprint forward (W), sprint-air forward (W+sprint), and diagonal (W+A) on resume tick!
    for (case_idx, &(sprinting, forward_in, strafe_in)) in [
        (false, 1.0_f64, 0.0_f64),
        (true, 1.0_f64, 0.0_f64),
        (false, 1.0_f64, 1.0_f64),
    ]
    .iter()
    .enumerate()
    {
        let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
        engine.set_player_protocol(p, 769);
        engine.set_player_sprinting(p, sprinting);

        let mut x = 0.5_f64;
        let mut y = 64.0_f64;
        let mut z = 0.5_f64;
        let mut vx = 0.0_f64;
        let mut vy = 0.42_f64;
        let mut vz = 0.0_f64;
        let mut t = 1_000_u64;
        let mut tick = 10_u64;

        // Ticks 1..=5: straight vertical jump up to apex (vy after tick 5 is ~+0.00417 <= 0.01414)
        for i in 1..=5_u64 {
            t += 50;
            tick += 1;
            y += vy;
            let vs = engine.check_movement(p, "world", Location::new(x, y, z, 0.0, 0.0, false), &world, t, tick);
            assert!(vs.is_empty(), "case={case_idx} ascent tick {i} false-flagged: {vs:?}");
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
        // Tick 6 (apex, vy ≈ 0.00417): client silently omits position packet (dist < 0.01414)!
        let apex_dy = vy;
        let vy_resume = (vy - 0.08) * MC_GRAVITY_DRAG;
        // Tick 7 (resume tick, 100ms after tick 5): player holds WASD in mid-air!
        let air_fric = if sprinting && forward_in > 0.0 { 0.026 } else { 0.02 };
        let f_scaled = forward_in * 0.98;
        let s_scaled = strafe_in * 0.98;
        let dist_sq = f_scaled * f_scaled + s_scaled * s_scaled;
        let scale = air_fric / dist_sq.sqrt().max(1.0);
        // yaw = 0 -> sin(0) = 0, cos(0) = 1 => vx += s_scaled * scale, vz += f_scaled * scale
        vx += s_scaled * scale;
        vz += f_scaled * scale;
        x += vx;
        y += apex_dy + vy_resume;
        z += vz;
        t += 100;
        tick += 2;
        let vs_resume = engine.check_movement(p, "world", Location::new(x, y, z, 0.0, 0.0, false), &world, t, tick);
        assert!(
            vs_resume.is_empty(),
            "1.21.4 omitted jump-apex followed by WASD case={case_idx} false-flagged: {vs_resume:?}"
        );
        vx *= 0.91;
        vz *= 0.91;
        vy = (vy_resume - 0.08) * MC_GRAVITY_DRAG;

        // Continue descending with WASD all the way to landing -> 0 Fly/Speed FP!
        for d in 0..8_u64 {
            t += 50;
            tick += 1;
            vx += s_scaled * scale;
            vz += f_scaled * scale;
            x += vx;
            y += vy;
            z += vz;
            let on_ground = y <= 64.0;
            if on_ground {
                y = 64.0;
            }
            let vs = engine.check_movement(
                p,
                "world",
                Location::new(x, y, z, 0.0, 0.0, on_ground),
                &world,
                t,
                tick,
            );
            assert!(
                vs.is_empty(),
                "1.21.4 post-apex WASD descent case={case_idx} tick={d} false-flagged: {vs:?}"
            );
            if on_ground {
                break;
            }
            vx *= 0.91;
            vz *= 0.91;
            vy = (vy - 0.08) * MC_GRAVITY_DRAG;
        }
    }

    // Upward Fly cheat right at jump apex (dy = +0.25) -> STILL flags Fly!
    let cheater = setup_player(&engine, Location::new(5.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(cheater, 769);
    let mut y = 64.0_f64;
    let mut vy = 0.42_f64;
    let mut t = 1_000_u64;
    for i in 1..=5_u64 {
        t += 50;
        y += vy;
        assert!(engine
            .check_movement(cheater, "world", Location::new(5.5, y, 0.5, 0.0, 0.0, false), &world, t, i)
            .is_empty());
        vy = (vy - 0.08) * MC_GRAVITY_DRAG;
    }
    let vs_fly = engine.check_movement(
        cheater,
        "world",
        Location::new(5.5, y + 0.25, 0.52, 0.0, 0.0, false),
        &world,
        t + 100,
        7,
    );
    assert!(
        vs_fly.iter().any(|v| v.check == CheckType::Fly),
        "upward Fly cheat at jump apex must still flag Fly: {vs_fly:?}"
    );
}

#[test]
fn issue1_1214_stationary_client_tick_end_leaks_positive_timer_balance() {
    let engine = AnticheatEngine::new(AnticheatConfig::default());
    let world = flat_ground();
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p, 769);

    // Move once so `saw_movement_this_tick == true`, then set positive timer balance (+100ms).
    assert!(engine
        .check_movement(p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &world, 1_000, 1)
        .is_empty());
    engine.players.get(&p).unwrap().lock().timer_balance_ms = 100.0;

    // 1. ClientTickEnd ending a moving tick resets `saw_movement_this_tick` (PostPacket latch)
    //    WITHOUT leaking `timer_balance_ms`!
    engine.on_client_tick_end_at(p, 1_010);
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert!(!d.saw_movement_this_tick);
        assert!((d.timer_balance_ms - 100.0).abs() < 1e-9);
    }

    // 2. Spamming ClientTickEnd at 5ms intervals (< 40ms rate limit) must NOT drain balance!
    for i in 1..=5_u64 {
        engine.on_client_tick_end_at(p, 1_010 + i * 5);
    }
    assert!(
        (engine.players.get(&p).unwrap().lock().timer_balance_ms - 100.0).abs() < 1e-9,
        "rapid ClientTickEnd spam must not drain timer_balance_ms"
    );

    // 3. Stationary 1.21.4 ClientTickEnd every 50ms gently leaks positive timer_balance_ms -> 0.0!
    let mut t = 1_060_u64;
    for _ in 0..55 {
        engine.on_client_tick_end_at(p, t);
        t += 50;
    }
    let final_bal = engine.players.get(&p).unwrap().lock().timer_balance_ms;
    assert!(
        final_bal.abs() < 1e-9,
        "stationary 50ms ClientTickEnd ticks should leak positive timer_balance_ms to 0.0, got {final_bal}"
    );
}

#[test]
fn wave3c_tls_compiled_config_hot_reload_and_multi_engine_isolation() {
    let mut cfg_a = AnticheatConfig {
        hide_enemy_health_and_enchants: false,
        lag_compensation_ms: 250,
        ..Default::default()
    };
    let engine_a = AnticheatEngine::new(cfg_a.clone());

    let cfg_b = AnticheatConfig {
        hide_enemy_health_and_enchants: true,
        lag_compensation_ms: 550,
        ..Default::default()
    };
    let engine_b = AnticheatEngine::new(cfg_b);

    // Distinct engine_ids ensure zero TLS cache cross-contamination on the same thread.
    assert_ne!(engine_a.engine_id, engine_b.engine_id);
    assert!(!engine_a.hide_enemy_health_and_enchants());
    assert!(engine_b.hide_enemy_health_and_enchants());
    assert_eq!(engine_a.compiled_config().lag_compensation_ms, 250);
    assert_eq!(engine_b.compiled_config().lag_compensation_ms, 550);
    assert_eq!(engine_a.compiled_config().lag_compensation_ms, 250);

    // Instant hot-reload via `set_check_enabled` invalidates TLS cache via `config_gen`.
    assert!(engine_a.compiled_config().check(CheckType::Fly).enabled);
    engine_a.set_check_enabled(CheckType::Fly, false);
    assert!(!engine_a.compiled_config().check(CheckType::Fly).enabled);
    assert!(engine_b.compiled_config().check(CheckType::Fly).enabled);
    engine_a.set_check_enabled(CheckType::Fly, true);
    assert!(engine_a.compiled_config().check(CheckType::Fly).enabled);

    // Instant hot-reload via `update_config` updates `hide_enemy_health_and_enchants` and TLS config.
    cfg_a.hide_enemy_health_and_enchants = true;
    cfg_a.lag_compensation_ms = 420;
    engine_a.update_config(cfg_a.clone());
    assert!(engine_a.hide_enemy_health_and_enchants());
    assert_eq!(engine_a.compiled_config().lag_compensation_ms, 420);

    cfg_a.hide_enemy_health_and_enchants = false;
    cfg_a.enabled = false;
    engine_a.update_config(cfg_a);
    assert!(!engine_a.hide_enemy_health_and_enchants());
    assert!(!engine_a.compiled_config().enabled);
    assert!(engine_b.compiled_config().enabled);
}

#[test]
fn wave3c_lazy_tick_decay_catchup_across_entrypoints_and_new_join() {
    let cfg = AnticheatConfig {
        vl_decay_interval_secs: 1, // 20 ticks
        vl_decay_amount: 1.0,
        ..Default::default()
    };
    let engine = AnticheatEngine::new(cfg);
    let world = flat_ground();

    // Advance engine to a high tick BEFORE joining a player: new player must NOT lose initial
    // `exempt_ticks = 5` on their very next tick!
    for t in 1..=500 {
        engine.tick_decay(t);
    }
    let p_late = Uuid::new_v4();
    engine.on_player_join(
        p_late,
        "LateJoin",
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        GameMode::Survival,
    );
    engine.tick_decay(501);
    engine.flush_player_decay(p_late);
    assert_eq!(
        engine.players.get(&p_late).unwrap().lock().exempt_ticks,
        4,
        "newly joined player at high server_tick must only decay by 1 tick"
    );

    // Setup active player and seed deferred potion downgrade, Wave 3A/3B buffers, and VL.
    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.apply_potion_effect(p, 1, 1, 20); // Speed II (20 + 6 tail = 26 ticks)
    engine.apply_potion_effect(p, 1, 0, 12); // Deferred downgrade -> Speed I after RTT tail
    {
        let entry = engine.players.get(&p).unwrap();
        let mut d = entry.lock();
        d.vl_map[CheckType::Fly.index()] = 3.0;
        d.backtrack_buffer = 1.0;
        d.autoblock_same_tick_buf = 1.0;
        d.autoblock_cadence_buf = 1.0;
        d.aim_track_buffer = 1.0;
        d.aim_reversal_buffer = 1.0;
        d.scaffold_rot_gcd_buffer = 1.0;
        d.scaffold_snapback_buffer = 1.0;
        d.autoclicker_stat_buffer = 1.0;
        d.autoclicker_dup_buffer = 1.0;
        d.autoclicker_doubleclick_buffer = 1.0;
        d.rmb_autoclicker_buffer = 1.0;
        d.fastplace_buffer = 1.0;
        d.tower_buffer = 1.0;
        d.eagle_buffer = 1.0;
        d.safewalk_buffer = 1.0;
        d.noslow_cycle_buffer = 1.0;
    }

    // Advance 40 server ticks without touching `p` (O(1) zero player locks!).
    for t in 510..550 {
        engine.tick_decay(t);
    }

    // `get_violations` lazily catches up VL decay (40 ticks = 2 intervals -> 3.0 - 2.0 = 1.0).
    let vls = engine.get_violations(p);
    let fly_vl = *vls.get(&CheckType::Fly).unwrap_or(&0.0);
    assert!(
        (fly_vl - 1.0).abs() < 1e-6,
        "lazy get_violations catch-up should decay Fly VL from 3.0 to 1.0, got {fly_vl}"
    );
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.speed_amplifier, 0, "deferred Speed downgrade must expire after 40 ticks");
        for (name, val) in [
            ("backtrack", d.backtrack_buffer),
            ("autoblock_same_tick", d.autoblock_same_tick_buf),
            ("autoblock_cadence", d.autoblock_cadence_buf),
            ("aim_track", d.aim_track_buffer),
            ("aim_reversal", d.aim_reversal_buffer),
            ("scaffold_rot_gcd", d.scaffold_rot_gcd_buffer),
            ("scaffold_snapback", d.scaffold_snapback_buffer),
            ("autoclicker_stat", d.autoclicker_stat_buffer),
            ("autoclicker_dup", d.autoclicker_dup_buffer),
            ("autoclicker_doubleclick", d.autoclicker_doubleclick_buffer),
            ("rmb_autoclicker", d.rmb_autoclicker_buffer),
            ("fastplace", d.fastplace_buffer),
            ("tower", d.tower_buffer),
            ("eagle", d.eagle_buffer),
            ("safewalk", d.safewalk_buffer),
            ("noslow_cycle", d.noslow_cycle_buffer),
        ] {
            assert!(val < 0.85, "Wave 3 buffer {name} did not lazily decay: {val}");
        }
    }

    // Advance 25 more ticks and verify `check_movement` catches up remaining 1.0 VL -> 0.0.
    for t in 550..575 {
        engine.tick_decay(t);
    }
    let _ = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        5_000,
        575,
    );
    assert!(
        !engine.get_violations(p).contains_key(&CheckType::Fly),
        "remaining Fly VL must lazily decay to 0 on movement"
    );
}

#[test]
fn wave3c_tx_entity_pos_batch_3tick_lerp_fair_reach_and_unaccepted_pong() {
    use crate::transaction::EntityPosUpdate;

    let engine = AnticheatEngine::with_language(AnticheatConfig::default(), ServerLanguage::En);
    let world = flat_ground();

    let attacker = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let victim = setup_player(&engine, Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true));
    let vid = EntityId(42);

    // Warm up movement clock to 1000ms.
    assert!(engine
        .check_movement(
            attacker,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1_000,
            1,
        )
        .is_empty());

    // 1. Send initial EntityPosBatch at (0.5, 64.0, 2.5) and confirm via `on_transaction_response_checked`.
    let tx1 = engine
        .allocate_and_record_outbound_tx(
            attacker,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: vid.0,
                fx: 16,
                fy: 64 * 32,
                fz: 80, // 2.5
                is_teleport: false,
            }]),
        )
        .expect("tx1 allocated");
    assert!(engine
        .on_transaction_response_checked(attacker, tx1, true, 1_040)
        .is_empty());

    // 2. Unaccepted ConfirmTransaction (`accepted: false`) MUST emit BadPackets without corrupting queue.
    let tx2 = engine
        .allocate_and_record_outbound_tx(
            attacker,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: vid.0,
                fx: 16,
                fy: 64 * 32,
                fz: 96, // 3.0
                is_teleport: false,
            }]),
        )
        .expect("tx2 allocated");
    let v_unacc = engine.on_transaction_response_checked(attacker, tx2, false, 1_080);
    assert!(
        v_unacc
            .iter()
            .any(|v| v.check == CheckType::BadPackets && v.detail.contains("accepted=false")),
        "accepted=false must flag UnacceptedTransaction BadPackets: {v_unacc:?}"
    );
    assert_eq!(
        engine.players.get(&attacker).unwrap().lock().tx_tracker.pending_len(),
        1,
        "accepted=false must NOT pop pending tx"
    );

    // 3. Confirm `tx2` with `accepted=true` -> sets `has_confirmed = true`, `lerp_steps = 3`,
    //    and 1-step arrival-order envelope `[2.5, 2.5 + 0.5/3.0]` (NOT jumping straight to `3.0`!),
    //    then 3 movement ticks converge `interp_min/max` strictly to (0.5, 64.0, 3.0).
    assert!(engine
        .on_transaction_response_checked(attacker, tx2, true, 1_100)
        .is_empty());
    {
        let entry = engine.players.get(&attacker).unwrap();
        let d = entry.lock();
        let ent = d.tracked_entities.iter().find(|e| e.entity_id == vid.0).unwrap();
        assert!(ent.has_confirmed);
        assert_eq!(ent.lerp_steps, 3);
        assert!((ent.interp_min.2 - 2.5).abs() < 1e-6);
        assert!(
            (ent.interp_max.2 - (2.5 + 0.5 / 3.0)).abs() < 1e-6,
            "1-step arrival-order envelope must expand to 2.5 + 0.5/3.0, got {}",
            ent.interp_max.2
        );
    }
    for step in 1..=3_u64 {
        let _ = engine.check_movement(
            attacker,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            1_100 + step * 50,
            1 + step,
        );
        let entry = engine.players.get(&attacker).unwrap();
        let d = entry.lock();
        let ent = d.tracked_entities.iter().find(|e| e.entity_id == vid.0).unwrap();
        assert_eq!(ent.lerp_steps, (3 - step) as u8);
    }
    {
        let entry = engine.players.get(&attacker).unwrap();
        let d = entry.lock();
        let ent = d.tracked_entities.iter().find(|e| e.entity_id == vid.0).unwrap();
        assert!((ent.interp_min.2 - 3.0).abs() < 1e-6);
        assert!((ent.interp_max.2 - 3.0).abs() < 1e-6);
    }

    // 4. FairReach Backtrack catch: victim runs away to z = 6.5 while attacker stalls tx pongs
    //    for 1,600ms (with >= 10 movement ticks) and tries to hit the stale z = 3.0 ghost!
    let mut now_ms = 1_300_u64;
    for step in 0..12_u64 {
        let vz = 3.25 + (step as f64) * 0.30;
        let _ = engine.check_movement(
            attacker,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            now_ms,
            10 + step,
        );
        let _ = engine.allocate_and_record_outbound_tx(
            attacker,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: vid.0,
                fx: 16,
                fy: 64 * 32,
                fz: (vz * 32.0).round() as i32,
                is_teleport: false,
            }]),
        );
        now_ms += 150;
    }
    let live_victim_loc = Location::new(0.5, 64.0, 6.55, 0.0, 0.0, true);
    let v_bt = engine.check_attack(
        attacker,
        Some(victim),
        vid,
        live_victim_loc,
        &world,
        now_ms,
        40,
    );
    assert!(
        v_bt.iter()
            .any(|v| v.check == CheckType::Reach && v.cancelled && v.detail.contains("FairReach")),
        "stalled Backtrack attack on z=3.0 ghost while victim is at z=6.55 must trip FairReach: {v_bt:?}"
    );

    // 5. BlockChangeBatch clears `recent_cancelled_place` & EntityDestroy removes tracked entity.
    let ghost_pos = BlockPos::new(2, 64, 2);
    engine.on_cancelled_block_place(attacker, ghost_pos, now_ms);
    let tx_cleanup = engine
        .allocate_and_record_outbound_tx(attacker, TxEvent::BlockChangeBatch(vec![ghost_pos]))
        .unwrap();
    let tx_destroy = engine
        .allocate_and_record_outbound_tx(attacker, TxEvent::EntityDestroy(vec![vid.0]))
        .unwrap();
    let _ = engine.on_transaction_response_checked(attacker, tx_cleanup, true, now_ms + 40);
    assert!(engine
        .players
        .get(&attacker)
        .unwrap()
        .lock()
        .recent_cancelled_place
        .is_empty());
    let _ = engine.on_transaction_response_checked(attacker, tx_destroy, true, now_ms + 80);
    assert!(engine
        .players
        .get(&attacker)
        .unwrap()
        .lock()
        .tracked_entities
        .is_empty());
}

#[test]
fn wave3c_4_tier_transaction_freeze_soft_and_hard_tiers() {
    let mut cfg = AnticheatConfig::default();
    cfg.checks.insert(
        "badpackets".to_string(),
        a05777mc_types::AnticheatCheckConfig::new(true, 20.0, 10.0, "kick"),
    );
    let engine = AnticheatEngine::with_language(cfg, ServerLanguage::En);
    let world = flat_ground();

    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut now_ms = 1_000_u64;
    let mut tick = 1_u64;

    // Warm up > 40 movement ticks AND establish active transaction sync (`is_active() == true`).
    for _ in 0..45 {
        now_ms += 50;
        tick += 1;
        assert!(engine
            .check_movement(
                p,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                now_ms,
                tick,
            )
            .is_empty());
    }
    let tx_init = engine
        .allocate_and_record_outbound_tx(p, TxEvent::PingMarker)
        .unwrap();
    assert!(engine
        .on_transaction_response_checked(p, tx_init, true, now_ms + 30)
        .is_empty());
    assert!(engine.has_active_transactions(p));

    // Send a transaction that the cheater withholds while continuing to move.
    now_ms += 50;
    tick += 1;
    let _ = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        now_ms,
        tick,
    );
    let tx_stalled = engine
        .allocate_and_record_outbound_tx(p, TxEvent::PingMarker)
        .unwrap();
    let stall_start_ms = now_ms;

    let mut saw_soft = false;
    let mut saw_hard_before_8s = false;
    let mut saw_hard = false;
    let mut tier1_had_bp = false;
    // Part A: Downstream TCP RTO (NO live KeepAlive during freeze):
    // - Tier 1 (< 3.0s): NO BadPackets yet
    // - Tier 2 (~3.0s..7.9s, active_ticks >= 25): TransactionFreeze-Soft (vl=1.0, shared 3s cooldown)
    // - Tier 3 (>= 8.0s, active_ticks >= 80 without live KeepAlive): TransactionFreeze (vl=2.0)
    for _ in 0..190 {
        now_ms += 50;
        tick += 1;
        let age = now_ms - stall_start_ms;
        let vs = engine.check_movement(
            p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            now_ms,
            tick,
        );
        for v in vs {
            if v.check == CheckType::BadPackets {
                if age < 3_000 {
                    tier1_had_bp = true;
                } else if v.detail.contains("TransactionFreeze-Soft") {
                    assert!((v.added_vl - 1.0).abs() < 1e-9);
                    saw_soft = true;
                } else if v.detail.contains("TransactionFreeze") {
                    if age < 8_000 {
                        saw_hard_before_8s = true;
                    }
                    assert!((v.added_vl - 2.0).abs() < 1e-9);
                    saw_hard = true;
                }
            }
        }
    }
    assert!(!tier1_had_bp, "Tier 1 (< 3s) must not emit BadPackets");
    assert!(saw_soft, "Tier 2 (>= 3s & >= 25 active ticks) must emit TransactionFreeze-Soft");
    assert!(
        !saw_hard_before_8s,
        "Without live KeepAlive (downstream RTO), Tier 3 must NOT fire before 8s"
    );
    assert!(saw_hard, "Tier 3 (>= 8s & >= 80 active ticks) must emit TransactionFreeze hard");

    // Responding clears queue and resets `tx_freeze_move_ticks`.
    assert!(engine
        .on_transaction_response_checked(p, tx_stalled, true, now_ms + 20)
        .is_empty());
    assert_eq!(
        engine.players.get(&p).unwrap().lock().tx_freeze_move_ticks,
        0
    );

    // Part B: Selective TransactionFreeze WITH live KeepAlive during freeze -> Tier 3 fires fast
    // once `age >= 5s && active_ticks >= 45` (respecting shared 3s cooldown after Tier 2 at 3s).
    let p_sel = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut t2 = 1_000_u64;
    let mut k2 = 1_u64;
    for _ in 0..45 {
        t2 += 50;
        k2 += 1;
        assert!(engine
            .check_movement(
                p_sel,
                "world",
                Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
                &world,
                t2,
                k2,
            )
            .is_empty());
    }
    let tx_sel_init = engine
        .allocate_and_record_outbound_tx(p_sel, TxEvent::PingMarker)
        .unwrap();
    assert!(engine
        .on_transaction_response_checked(p_sel, tx_sel_init, true, t2 + 30)
        .is_empty());
    t2 += 50;
    k2 += 1;
    let _ = engine.check_movement(
        p_sel,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        t2,
        k2,
    );
    let _ = engine
        .allocate_and_record_outbound_tx(p_sel, TxEvent::PingMarker)
        .unwrap();
    let sel_start = t2;
    let mut sel_soft_ms: Option<u64> = None;
    let mut sel_hard_ms: Option<u64> = None;
    for step in 1..=130_u64 {
        t2 += 50;
        k2 += 1;
        // Client keeps answering KeepAlive every 1s while selectively dropping transactions!
        if step % 20 == 0 {
            engine.on_player_ping(p_sel, 40);
        }
        let vs = engine.check_movement(
            p_sel,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &world,
            t2,
            k2,
        );
        for v in vs {
            if v.check == CheckType::BadPackets {
                if v.detail.contains("TransactionFreeze-Soft") {
                    sel_soft_ms.get_or_insert(t2 - sel_start);
                } else if v.detail.contains("TransactionFreeze") {
                    assert!((v.added_vl - 2.0).abs() < 1e-9);
                    sel_hard_ms.get_or_insert(t2 - sel_start);
                }
            }
        }
    }
    let soft_age = sel_soft_ms.expect("selective freeze must emit Tier 2 Soft at >= 3s");
    let hard_age = sel_hard_ms.expect("selective freeze with live KeepAlive must emit Tier 3 Hard by 6.5s");
    assert!(
        hard_age >= soft_age + 3_000,
        "Tier 2 & Tier 3 must share 3000ms cooldown (soft={soft_age}ms, hard={hard_age}ms)"
    );
    assert!(
        hard_age < 7_000,
        "selective freeze with live KeepAlive must flag hard before 7s (got {hard_age}ms)"
    );
}

#[test]
fn wave3c_autoblock_noslow_cycle_entity_action_interact_and_bed_defense_occlusion() {
    let engine = AnticheatEngine::with_language(AnticheatConfig::default(), ServerLanguage::En);
    let flat = flat_ground();

    // 1. 1.8.9 `set_using_item_ext(SwordBlock)` -> 20 robotic 1-tick RELEASE->Attack->SwordBlock
    //    cycles (two 10-cycle cadence windows) trigger `KillAura (AutoBlock-Cadence)`.
    let ab = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let dummy_loc = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);
    let mut t = 1_000_u64;
    let mut tick = 1_u64;
    let _ = engine.check_movement(
        ab,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &flat,
        t,
        tick,
    );
    let _ = engine.set_using_item_ext(ab, true, ItemUseKind::SwordBlock, t + 5);
    let mut saw_ab_cadence = false;
    for _ in 0..22 {
        t += 50;
        tick += 1;
        let _ = engine.check_movement(
            ab,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            t,
            tick,
        );
        // Release sword block via explicit `PlayerDigging(RELEASE_USE_ITEM)`, swing+attack, and re-block on the exact same tick!
        let _ = engine.on_release_use_item(ab, t + 1);
        let _ = engine.on_arm_swing(ab, t + 2);
        let _ = engine.check_attack(ab, None, EntityId(77), dummy_loc, &flat, t + 3, tick);
        let v_reblock = engine.set_using_item_ext(ab, true, ItemUseKind::SwordBlock, t + 4);
        if v_reblock
            .iter()
            .any(|v| v.check == CheckType::KillAura && v.detail.contains("AutoBlock-Cadence"))
        {
            saw_ab_cadence = true;
            break;
        }
    }
    assert!(
        saw_ab_cadence,
        "20 robotic 1-tick 1.8.9 SwordBlock reblock cycles must flag KillAura (AutoBlock-Cadence)"
    );

    // 2. `set_using_item_ext` short-window `NoSlow-PacketCycle` (4 sprint pulses of 100ms).
    let ns = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_sprinting(ns, true);
    let mut z = 0.5_f64;
    let mut nt = 10_000_u64;
    let mut ntick = 1_u64;
    let mut saw_cycle = false;
    for _ in 0..5 {
        let _ = engine.set_using_item_ext(ns, true, ItemUseKind::Consumable, nt);
        for _ in 0..2 {
            nt += 50;
            ntick += 1;
            z += 0.25;
            let _ = engine.check_movement(
                ns,
                "world",
                Location::new(0.5, 64.0, z, 0.0, 0.0, true),
                &flat,
                nt,
                ntick,
            );
        }
        let v_rel = engine.set_using_item_ext(ns, false, ItemUseKind::None, nt + 5);
        if v_rel
            .iter()
            .any(|v| v.check == CheckType::Speed && v.detail.contains("NoSlow-PacketCycle"))
        {
            saw_cycle = true;
            break;
        }
        nt += 50;
    }
    assert!(
        saw_cycle,
        "rapid sprint item-use pulses must trigger Speed (NoSlow-PacketCycle)"
    );

    // 3. `on_entity_action_post`: `NoSlow-SprintStart` + `EntityAction` PostPacket on 1.8.9.
    let ea = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let _ = engine.set_using_item_ext(ea, true, ItemUseKind::Consumable, 20_800);
    // Advance 2 movement ticks during item use (`use_pulse_move_ticks >= 2` required by anti-stall gate).
    let _ = engine.check_movement(ea, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 20_850, 1);
    let _ = engine.check_movement(ea, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 20_900, 2);
    let _ = engine.on_entity_action_post_at(ea, true, 20_920);
    let v_sprint_start = engine.on_entity_action_post_at(ea, true, 20_940);
    assert!(
        v_sprint_start
            .iter()
            .any(|v| v.check == CheckType::Speed && v.detail.contains("NoSlow-SprintStart")),
        "StartSprinting while using item must trigger Speed (NoSlow-SprintStart): {v_sprint_start:?}"
    );
    let _ = engine.set_using_item(ea, false, 20_950);
    let _ = engine.check_movement(ea, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 20_950, 3);

    let mut saw_ea_post = false;
    for i in 0..7_u64 {
        let mt = 21_000 + i * 50;
        let vm = engine.check_movement(
            ea,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            mt,
            10 + i,
        );
        if vm
            .iter()
            .any(|v| v.check == CheckType::BadPackets && v.detail.contains("PostPacket"))
        {
            saw_ea_post = true;
            break;
        }
        let _ = engine.on_entity_action_post_at(ea, false, mt + 2);
    }
    assert!(
        saw_ea_post,
        "repeated post-move EntityAction on 1.8.9 must trigger PostPacket"
    );

    // 4. `on_entity_interact`: flags PostPacket on 1.8.9, 0 FP on 1.17+.
    let ei_18 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let ei_117 = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(ei_117, 756);
    let mut saw_ei_18_post = false;
    let mut saw_ei_117_post = false;
    for i in 0..7_u64 {
        let mt = 25_000 + i * 50;
        let v18 = engine.check_movement(
            ei_18,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            mt,
            20 + i,
        );
        if v18
            .iter()
            .any(|v| v.check == CheckType::BadPackets && v.detail.contains("PostPacket"))
        {
            saw_ei_18_post = true;
        }
        let _ = engine.on_entity_interact_at(ei_18, mt + 2);

        let v117 = engine.check_movement(
            ei_117,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            mt,
            20 + i,
        );
        if v117
            .iter()
            .any(|v| v.check == CheckType::BadPackets && v.detail.contains("PostPacket"))
        {
            saw_ei_117_post = true;
        }
        let _ = engine.on_entity_interact_at(ei_117, mt + 2);
    }
    assert!(
        saw_ei_18_post,
        "repeated post-move UseEntityInteract on 1.8.9 must trigger PostPacket"
    );
    assert!(
        !saw_ei_117_post,
        "1.17+ UseEntityInteract must stay 0 FP for legacy PostPacket"
    );

    // 5. BedWars 1–2 block defense-shell occlusion + self-break exemption!
    let mut def_blocks = StdMap::new();
    let bed_pos = BlockPos::new(10, 64, 10);
    let inner_endstone = BlockPos::new(10, 64, 9);
    let outer_front_wool = BlockPos::new(10, 64, 8);
    def_blocks.insert(bed_pos, BlockState::new(block::BED, 0));
    def_blocks.insert(inner_endstone, BlockState::new(block::END_STONE, 0));
    // Completely seal inner_endstone on all exposed faces (front, left, right, top, plus front-above).
    def_blocks.insert(outer_front_wool, BlockState::new(block::WOOL, 0));
    def_blocks.insert(BlockPos::new(9, 64, 9), BlockState::new(block::WOOL, 0));
    def_blocks.insert(BlockPos::new(11, 64, 9), BlockState::new(block::WOOL, 0));
    def_blocks.insert(BlockPos::new(10, 65, 9), BlockState::new(block::WOOL, 0));
    def_blocks.insert(BlockPos::new(10, 65, 8), BlockState::new(block::WOOL, 0));
    def_blocks.insert(BlockPos::new(9, 64, 8), BlockState::new(block::WOOL, 0));
    def_blocks.insert(BlockPos::new(11, 64, 8), BlockState::new(block::WOOL, 0));
    let def_world = map_world(def_blocks);

    let miner = setup_player(&engine, Location::new(10.5, 64.0, 6.8, 0.0, 20.0, true));
    let v_sealed = engine.check_dig(
        miner,
        "world",
        inner_endstone,
        dig_status::START,
        2,
        &def_world,
        30_000,
        100,
    );
    assert!(
        v_sealed
            .iter()
            .any(|v| v.check == CheckType::BedFucker && v.cancelled && v.detail.contains("DefenseOccluded")),
        "digging sealed inner BedWars endstone defense through wool must flag BedFucker (DefenseOccluded): {v_sealed:?}"
    );

    // Self-break of the outer wool layer MUST NOT be filtered out, so immediately mining the
    // exposed inner endstone on the next tick stays 0 FP!
    engine.record_recent_block_breaks_at_by(
        "world",
        &[(outer_front_wool, BlockState::new(block::WOOL, 0))],
        30_050,
        Some(miner),
    );
    let v_after_self_break = engine.check_dig(
        miner,
        "world",
        inner_endstone,
        dig_status::START,
        2,
        &def_world,
        30_100,
        102,
    );
    assert!(
        v_after_self_break
            .iter()
            .all(|v| v.check != CheckType::BedFucker),
        "mining inner endstone right after self-breaking outer wool must stay 0 FP: {v_after_self_break:?}"
    );
}

#[test]
fn harden_c1_release_use_item_vs_set_using_item_false_and_noslow_noop() {
    let engine = AnticheatEngine::with_language(AnticheatConfig::default(), ServerLanguage::En);
    let flat = flat_ground();
    let victim_loc = Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true);

    // 1. 1.8.9 `HeldItemChange` / `Drop` / `OpenWindow` calling `set_using_item_ext(false)`
    //    followed by a same-tick Attack MUST NOT stamp `last_use_release_*` or trigger
    //    `AutoBlock-SameTick`.
    let swap_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut t = 1_000_u64;
    let mut tick = 1_u64;
    let _ = engine.check_movement(
        swap_p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &flat,
        t,
        tick,
    );
    for _ in 0..8 {
        let _ = engine.set_using_item_ext(swap_p, true, ItemUseKind::SwordBlock, t + 5);
        t += 50;
        tick += 1;
        let _ = engine.check_movement(
            swap_p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            t,
            tick,
        );
        // Simulate HeldItemChange clearing item use via `set_using_item_ext(false)`.
        let _ = engine.set_using_item_ext(swap_p, false, ItemUseKind::None, t + 1);
        let _ = engine.on_arm_swing(swap_p, t + 2);
        let v_atk = engine.check_attack(swap_p, None, EntityId(88), victim_loc, &flat, t + 3, tick);
        assert!(
            v_atk
                .iter()
                .all(|v| !v.detail.contains("AutoBlock-SameTick") && !v.detail.contains("AutoBlock")),
            "HeldItemChange set_using_item_ext(false) must never trigger AutoBlock: {v_atk:?}"
        );
    }
    {
        let entry = engine.players.get(&swap_p).unwrap();
        let d = entry.lock();
        assert_eq!(d.last_use_release_tick, 0);
        assert_eq!(d.last_use_release_ms, 0);
        assert_eq!(d.autoblock_same_tick_buf, 0.0);
    }

    // 2. Explicit `PlayerDigging(RELEASE_USE_ITEM, status == 5)` via `on_release_use_item`
    //    followed by same-tick Attack MUST stamp release tick and trigger `AutoBlock-SameTick`!
    let cheat_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let mut ct = 5_000_u64;
    let mut ctick = 1_u64;
    let _ = engine.check_movement(
        cheat_p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &flat,
        ct,
        ctick,
    );
    let mut saw_same_tick = false;
    for _ in 0..6 {
        let _ = engine.set_using_item_ext(cheat_p, true, ItemUseKind::SwordBlock, ct + 5);
        ct += 50;
        ctick += 1;
        let _ = engine.check_movement(
            cheat_p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            ct,
            ctick,
        );
        let _ = engine.on_release_use_item(cheat_p, ct + 1);
        let _ = engine.on_arm_swing(cheat_p, ct + 2);
        let v_atk = engine.check_attack(cheat_p, None, EntityId(89), victim_loc, &flat, ct + 3, ctick);
        if v_atk
            .iter()
            .any(|v| v.check == CheckType::KillAura && v.detail.contains("AutoBlock-SameTick"))
        {
            saw_same_tick = true;
            break;
        }
    }
    assert!(
        saw_same_tick,
        "explicit on_release_use_item + same-tick Attack must flag KillAura (AutoBlock-SameTick)"
    );

    // 3. Redundant `set_using_item(false)` when `!using_item` is a strict no-op (no double-decay
    //    of `noslow_buffer` / `noslow_proto_buffer`).
    let ns_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let _ = engine.set_using_item(ns_p, true, 10_000);
    {
        let entry = engine.players.get(&ns_p).unwrap();
        let mut d = entry.lock();
        d.noslow_buffer = 2.0;
        d.noslow_proto_buffer = 2.0;
    }
    // First clear transitions `using_item: true -> false` -> decays each by 0.5 once.
    assert!(engine.set_using_item(ns_p, false, 10_010).is_empty());
    // Subsequent redundant clears while `!using_item` MUST NOT decay again!
    assert!(engine.set_using_item(ns_p, false, 10_020).is_empty());
    assert!(engine.set_using_item_ext(ns_p, false, ItemUseKind::None, 10_030).is_empty());
    assert!(engine.on_release_use_item(ns_p, 10_040).is_empty());
    {
        let entry = engine.players.get(&ns_p).unwrap();
        let d = entry.lock();
        assert!((d.noslow_buffer - 1.5).abs() < 1e-9, "got {}", d.noslow_buffer);
        assert!(
            (d.noslow_proto_buffer - 1.5).abs() < 1e-9,
            "got {}",
            d.noslow_proto_buffer
        );
    }
}

#[test]
fn harden_c1_keepsprint_mob_hit_and_wtap_grace_and_target_clear() {
    let engine = AnticheatEngine::with_language(AnticheatConfig::default(), ServerLanguage::En);
    let flat = flat_ground();

    // 1. Sprinting player hitting a BedWars mob (`victim_uuid = None`) at full sprint speed
    //    MUST NOT latch `must_attack_slow`, `was_sprinting_on_attack`, or `pending_attack_slowdown`,
    //    MUST clear stale `last_attack_target`, and MUST stay 0 FP for `KeepSprint`.
    let mob_fighter = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let prev_victim = Uuid::new_v4();
    let _ = engine.check_attack(
        mob_fighter,
        Some(prev_victim),
        EntityId(10),
        Location::new(0.5, 64.0, 2.5, 0.0, 0.0, true),
        &flat,
        1_000,
        1,
    );
    assert!(engine.last_attack_target.contains_key(&mob_fighter));

    engine.set_player_sprinting(mob_fighter, true);
    let mut z = 0.5_f64;
    let mut vz = 0.0_f64;
    let mut now_ms = 1_050_u64;
    for tick in 2..=18_u64 {
        // Exact vanilla ground sprint step (`vz = vz * 0.546 + 0.13`) without any 0.6x attack slow.
        let accel = 0.13 * (0.6_f64 / 0.6_f64).powi(3);
        vz = vz * 0.546 + accel;
        z += vz;
        let loc = Location::new(0.5, 64.0, z, 0.0, 0.0, true);
        if tick >= 6 {
            let mob_loc = Location::new(0.5, 64.0, z + 2.0, 0.0, 0.0, true);
            let _ = engine.on_arm_swing(mob_fighter, now_ms - 5);
            let _ = engine.check_attack(
                mob_fighter,
                None,
                EntityId(500),
                mob_loc,
                &flat,
                now_ms - 2,
                tick,
            );
            assert!(
                !engine.last_attack_target.contains_key(&mob_fighter),
                "mob hit must clear last_attack_target so tracked_victim never stays pinned to prior player"
            );
            let entry = engine.players.get(&mob_fighter).unwrap();
            let d = entry.lock();
            assert!(!d.must_attack_slow, "mob hit must never set must_attack_slow");
            assert!(!d.was_sprinting_on_attack, "mob hit must never set was_sprinting_on_attack");
            assert!(!d.pending_attack_slowdown, "mob hit must never set pending_attack_slowdown");
        }
        let vm = engine.check_movement(mob_fighter, "world", loc, &flat, now_ms, tick);
        assert!(
            vm.iter().all(|v| !v.detail.contains("KeepSprint")),
            "mob hits while sprinting must stay 0 FP for KeepSprint at tick {tick}: {vm:?}"
        );
        now_ms += 50;
    }

    // 2. W-tap grace: player stops sprinting on tick T-1 (`last_sprinted_tick = T-1`), then
    //    attacks a remote player (`Some(victim)`) on tick T with `sprinting == false` ->
    //    sets permissive `pending_attack_slowdown = true`, but `must_attack_slow == false`!
    let wtap = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let _ = engine.check_movement(
        wtap,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &flat,
        2_000,
        1,
    );
    engine.set_player_sprinting(wtap, true);
    engine.set_player_sprinting(wtap, false); // StopSprinting right before attack (W-tap)
    let _ = engine.check_movement(
        wtap,
        "world",
        Location::new(0.5, 64.0, 0.7, 0.0, 0.0, true),
        &flat,
        2_050,
        2,
    );
    let _ = engine.on_arm_swing(wtap, 2_055);
    let _ = engine.check_attack(
        wtap,
        Some(prev_victim),
        EntityId(10),
        Location::new(0.5, 64.0, 2.7, 0.0, 0.0, true),
        &flat,
        2_060,
        2,
    );
    {
        let entry = engine.players.get(&wtap).unwrap();
        let d = entry.lock();
        assert!(d.pending_attack_slowdown, "W-tap 1-tick grace must keep pending_attack_slowdown");
        assert!(!d.must_attack_slow, "W-tap with sprinting==false must NOT set must_attack_slow");
        assert!(!d.was_sprinting_on_attack, "W-tap with sprinting==false must NOT set was_sprinting_on_attack");
    }

    // 3. Attacking a remote player with `attack_kb_enchant_level > 0` sets `must_attack_slow = true`
    //    even without sprinting.
    engine.set_attack_kb_enchant(wtap, 1);
    let _ = engine.check_attack(
        wtap,
        Some(prev_victim),
        EntityId(10),
        Location::new(0.5, 64.0, 2.7, 0.0, 0.0, true),
        &flat,
        2_070,
        2,
    );
    assert!(
        engine.players.get(&wtap).unwrap().lock().must_attack_slow,
        "KB-enchanted attack on remote player must set must_attack_slow"
    );
}

#[test]
fn harden_c1_clear_tracked_entities_fifo_barrier_and_fairreach_zero_vl_no_kick() {
    use crate::transaction::EntityPosUpdate;

    let mut cfg = AnticheatConfig {
        auto_kick_enabled: true,
        ..Default::default()
    };
    cfg.checks.insert(
        "reach".to_string(),
        a05777mc_types::AnticheatCheckConfig::new(true, 4.0, 2.0, "kick"),
    );
    let engine = AnticheatEngine::with_language(cfg, ServerLanguage::En);
    let world = flat_ground();

    let p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let _ = engine.check_movement(
        p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &world,
        1_000,
        1,
    );

    // 1. Outbound `EntityPosBatch` (tx_old) -> outbound `ClearTrackedEntities` (tx_clear) ->
    //    outbound new-world `EntityPosBatch` (tx_new).
    let tx_old = engine
        .allocate_and_record_outbound_tx(
            p,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: 101,
                fx: 16,
                fy: 64 * 32,
                fz: 80,
                is_teleport: false,
            }]),
        )
        .unwrap();
    assert_eq!(engine.players.get(&p).unwrap().lock().tracked_entities.len(), 1);

    let tx_clear = engine
        .allocate_and_record_outbound_tx(p, TxEvent::ClearTrackedEntities)
        .unwrap();
    // `record_outbound_tx_locked` clears immediately on send.
    assert!(
        engine.players.get(&p).unwrap().lock().tracked_entities.is_empty(),
        "outbound ClearTrackedEntities must clear tracked_entities immediately"
    );

    let tx_new = engine
        .allocate_and_record_outbound_tx(
            p,
            TxEvent::EntityPosBatch(vec![EntityPosUpdate {
                entity_id: 202,
                fx: 32,
                fy: 64 * 32,
                fz: 96,
                is_teleport: false,
            }]),
        )
        .unwrap();

    // Confirming stale `tx_old` first temporarily re-inserts entity 101...
    assert!(engine
        .on_transaction_response_checked(p, tx_old, true, 1_040)
        .is_empty());
    assert!(engine
        .players
        .get(&p)
        .unwrap()
        .lock()
        .tracked_entities
        .iter()
        .any(|e| e.entity_id == 101 && e.has_confirmed));

    // ...then confirming FIFO barrier `tx_clear` wipes stale old-world entity 101 completely!
    assert!(engine
        .on_transaction_response_checked(p, tx_clear, true, 1_060)
        .is_empty());
    assert!(
        engine.players.get(&p).unwrap().lock().tracked_entities.is_empty(),
        "confirming TxEvent::ClearTrackedEntities must clear stale tracked_entities in FIFO order"
    );

    // Confirming `tx_new` afterwards creates a fresh `has_confirmed == true` entry for entity 202.
    assert!(engine
        .on_transaction_response_checked(p, tx_new, true, 1_080)
        .is_empty());
    {
        let entry = engine.players.get(&p).unwrap();
        let d = entry.lock();
        assert_eq!(d.tracked_entities.len(), 1);
        assert_eq!(d.tracked_entities[0].entity_id, 202);
        assert!(d.tracked_entities[0].has_confirmed);
    }

    // 2. `record_violation` with `added_vl == 0.0 && force_cancel == true` MUST NOT escalate
    //    to Kick/Ban even when prior VL is already `>= max_vl`!
    let compiled = engine.compiled_config();
    {
        let entry = engine.players.get(&p).unwrap();
        let mut d = entry.lock();
        d.vl_map[CheckType::Reach.index()] = 10.0; // already > max_vl (4.0)
        let v = engine
            .record_violation(
                &compiled,
                &mut d,
                CheckType::Reach,
                0.0,
                false,
                true,
                "FairReach silent cancel #1".into(),
            )
            .expect("violation returned");
        assert_eq!(
            v.action,
            ViolationAction::Cancel,
            "added_vl == 0.0 && force_cancel must stay Cancel (never escalate to Kick/Ban)"
        );
        assert!(v.cancelled);
        assert!((v.added_vl - 0.0).abs() < 1e-9);
        assert!((v.vl - 10.0).abs() < 1e-9);
    }
}

#[test]
fn harden_c1_last_stall_packed_eye_in_water_shallow_flowing_and_pose_1ulp() {
    let engine = AnticheatEngine::with_language(AnticheatConfig::default(), ServerLanguage::En);

    // 1. `last_stall_packed`: a smaller subsequent stutter MUST preserve the remaining grace of
    //    a larger prior GC stall instead of overwriting it.
    let p_stall = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let cur_seq = engine.decay_seq.load(Ordering::Acquire);
    // Simulate a big 20-tick GC stall at `cur_seq`, then advance 2 ticks and trigger a small 200ms stutter.
    engine
        .last_stall_packed
        .store((cur_seq << 16) | 20, Ordering::Release);
    engine.decay_seq.store(cur_seq + 1, Ordering::Release);
    let now_elapsed = engine.elapsed_ms().max(250);
    engine
        .last_tick_decay_at_ms
        .store(now_elapsed.saturating_sub(200), Ordering::Relaxed);
    // Wait only if elapsed_ms() < 200? Instead directly test with `last_tick_decay_at_ms` relative to real elapsed:
    // Make sure `engine.elapsed_ms() - prev_decay_ms >= 120`: on a brand new engine `elapsed_ms()` may be < 120,
    // so run the exact merge test if elapsed >= 120, OR test by advancing `started_at` via a 150ms stall check.
    let prev_packed = (10_u64 << 16) | 20;
    engine.decay_seq.store(11, Ordering::Release);
    engine.last_stall_packed.store(prev_packed, Ordering::Release);
    // Ensure `prev_decay_ms > 0` and `gap >= 120` by sleeping 130ms once (tiny single sleep for exact `tick_decay` test).
    std::thread::sleep(std::time::Duration::from_millis(130));
    engine.last_tick_decay_at_ms.store(1, Ordering::Relaxed);
    engine.tick_decay(12);
    let merged = engine.last_stall_packed.load(Ordering::Acquire);
    let merged_seq = merged >> 16;
    let merged_ticks = (merged & 0xFFFF) as u32;
    assert_eq!(merged_seq, 12);
    assert!(
        merged_ticks >= 18,
        "small follow-up stutter must preserve remaining 18 ticks of prior 20-tick GC stall, got {merged_ticks}"
    );
    // Player catching up from seq 0 to seq 12 receives `timer_stall_grace_ticks >= 18`.
    engine.flush_player_decay(p_stall);
    assert!(
        engine.players.get(&p_stall).unwrap().lock().timer_stall_grace_ticks >= 18,
        "catching-up player must inherit preserved large GC stall grace"
    );

    // 2. Exact `eye_in_water` surface height in `check_movement`: shallow flowing water
    //    (`FLOWING_WATER`, meta=6 -> surface_y = 65.0 + 1.0 - 7/9 = 65.222 < eye_y = 65.62)
    //    at eye voxel MUST NOT mark `dig_saw_water` (0 FastBreak FP!), while full source water
    //    (`WATER`, meta=0 -> surface_y = 65.889 > eye_y = 65.62) MUST mark `dig_saw_water = true`!
    let mut shallow_blocks = StdMap::new();
    shallow_blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::FLOWING_WATER, 6));
    shallow_blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(block::STONE, 0));
    let shallow_world = map_world(shallow_blocks);

    let p_shallow = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true));
    let _ = engine.check_dig(
        p_shallow,
        "world",
        BlockPos::new(0, 64, 2),
        dig_status::START,
        2,
        &shallow_world,
        5_000,
        10,
    );
    let _ = engine.check_movement(
        p_shallow,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true),
        &shallow_world,
        5_050,
        11,
    );
    {
        let entry = engine.players.get(&p_shallow).unwrap();
        let d = entry.lock();
        assert!(
            !d.dig_saw_water,
            "shallow flowing water (surface_y=65.222 < eye_y=65.62) must NOT mark dig_saw_water"
        );
        assert!(
            (d.dig_accum_progress - 1.0).abs() < 1e-6,
            "dig above shallow water surface must earn full 1.0 progress, got {}",
            d.dig_accum_progress
        );
    }

    let mut deep_blocks = StdMap::new();
    deep_blocks.insert(BlockPos::new(0, 65, 0), BlockState::new(block::WATER, 0));
    deep_blocks.insert(BlockPos::new(0, 64, 2), BlockState::new(block::STONE, 0));
    let deep_world = map_world(deep_blocks);

    let p_deep = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true));
    let _ = engine.check_dig(
        p_deep,
        "world",
        BlockPos::new(0, 64, 2),
        dig_status::START,
        2,
        &deep_world,
        5_000,
        10,
    );
    let _ = engine.check_movement(
        p_deep,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 10.0, true),
        &deep_world,
        5_050,
        11,
    );
    assert!(
        engine.players.get(&p_deep).unwrap().lock().dig_saw_water,
        "deep source water (surface_y=65.889 > eye_y=65.62) must mark dig_saw_water"
    );

    // 3. `effective_pose_height_in_cache`: 1.14+ player flush against a solid wall at `x = 1`
    //    (`loc.x = 0.70`, within 1 ULP of `x = 1.0`) MUST stay standing (`1.8`), never crawl (`0.6`).
    let mut wall_blocks = StdMap::new();
    wall_blocks.insert(BlockPos::new(1, 64, 0), BlockState::new(block::STONE, 0));
    wall_blocks.insert(BlockPos::new(1, 65, 0), BlockState::new(block::STONE, 0));
    let wall_world = map_world(wall_blocks);
    let p_wall = setup_player(&engine, Location::new(0.70, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(p_wall, 767);
    let loc_wall = Location::new(0.70, 64.0, 0.5, 0.0, 0.0, true);
    let wall_cache =
        LocalWorldCache::sample(&wall_world, "world", Aabb::from_player_location(&loc_wall));
    let pose = {
        let entry = engine.players.get(&p_wall).unwrap();
        let d = entry.lock();
        effective_pose_height_in_cache(&d, &loc_wall, &wall_cache)
    };
    assert!(
        (pose - PLAYER_HEIGHT).abs() < 1e-9,
        "1.14+ player flush against wall at 1 ULP must keep standing pose 1.8, got {pose}"
    );
}

#[test]
fn wave2a_engine_kb_queue_server_hooks_tp_timeout_and_117_deferred_hover() {
    let mut cfg = AnticheatConfig::default();
    if let Some(fly_cfg) = cfg.checks.get_mut("fly") {
        fly_cfg.setback_vl = 2.0;
    }
    let engine = AnticheatEngine::new(cfg);

    let mut flat_blocks = StdMap::new();
    for x in -12..=12 {
        for z in -12..=12 {
            flat_blocks.insert(BlockPos::new(x, 63, z), BlockState::new(block::STONE, 0));
        }
    }
    let flat = map_world(flat_blocks.clone());

    // 1. Rapid 2-hit rod + sword KB queue: BOTH KBs stay queued (no destructive wipe!), wire
    //    quantized to i16/8000, and taking the 2nd (sword) KB cleanly supersedes the 1st (rod) KB!
    let kb_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(kb_p, 47);
    engine.on_player_ping(kb_p, 60);
    engine.register_knockback(kb_p, 0.30001, 0.35001, 0.0); // Rod hit
    engine.register_knockback(kb_p, 0.50001, 0.40001, 0.0); // Sword hit immediately after
    {
        let entry = engine.players.get(&kb_p).unwrap();
        let d = entry.lock();
        assert_eq!(
            d.pending_knockbacks.len(),
            2,
            "rapid 2-hit rod+sword KB must keep BOTH entries in FIFO queue"
        );
        // Verify exact i16 / 8000.0 wire quantization
        assert!((d.pending_knockbacks[0].vx - 2400.0 / 8000.0).abs() < 1e-12);
        assert!((d.pending_knockbacks[1].vx - 4000.0 / 8000.0).abs() < 1e-12);
    }
    let v_kb = engine.check_movement(
        kb_p,
        "world",
        Location::new(0.5 + 0.50, 64.40, 0.5, 0.0, 0.0, false),
        &flat,
        1_000,
        1,
    );
    assert!(v_kb.is_empty(), "taking 2nd (sword) KB must supersede 1st (rod) KB cleanly: {v_kb:?}");
    assert!(
        engine.players.get(&kb_p).unwrap().lock().pending_knockbacks.is_empty(),
        "older superseded rod KB must be cleared when sword KB matches"
    );

    // 2. New Wave 2B server hooks:
    //    (a) `on_cancelled_block_break` & `on_cancelled_block_toggle` Phase 1-RTT grace (including 2-block door!)
    let mut hook_blocks = flat_blocks.clone();
    hook_blocks.insert(BlockPos::new(2, 64, 0), BlockState::new(block::STONE, 0));
    hook_blocks.insert(BlockPos::new(2, 65, 0), BlockState::new(block::STONE, 0));
    hook_blocks.insert(BlockPos::new(4, 64, 0), BlockState::new(block::WOODEN_DOOR, 0)); // closed West x=[4.0..4.1875]
    hook_blocks.insert(BlockPos::new(4, 65, 0), BlockState::new(block::WOODEN_DOOR, 8));
    let hook_world = map_world(hook_blocks);

    let ph = setup_player(&engine, Location::new(1.5, 64.0, 0.5, -90.0, 0.0, true));
    engine.set_player_protocol(ph, 769);
    // Prime last_seen_now_ms at 2_000
    assert!(engine
        .check_movement(ph, "world", Location::new(1.5, 64.0, 0.5, -90.0, 0.0, true), &hook_world, 2_000, 1)
        .is_empty());
    engine.on_cancelled_block_break(ph, BlockPos::new(2, 64, 0));
    engine.on_cancelled_block_break(ph, BlockPos::new(2, 65, 0));
    let v_cb = engine.check_movement(
        ph,
        "world",
        Location::new(1.90, 64.0, 0.5, -90.0, 0.0, true),
        &hook_world,
        2_050,
        2,
    );
    assert!(
        v_cb.iter().all(|v| v.check != CheckType::Phase),
        "on_cancelled_block_break must grant 1-RTT Phase grace: {v_cb:?}"
    );
    // Toggle lower door half -> grants Phase grace to BOTH lower and upper door halves!
    let door_p = setup_player(&engine, Location::new(3.6, 64.0, 0.5, -90.0, 0.0, true));
    assert!(engine
        .check_movement(door_p, "world", Location::new(3.6, 64.0, 0.5, -90.0, 0.0, true), &hook_world, 2_000, 1)
        .is_empty());
    engine.on_cancelled_block_toggle(door_p, BlockPos::new(4, 64, 0));
    let v_door = engine.check_movement(
        door_p,
        "world",
        Location::new(4.15, 64.0, 0.5, -90.0, 0.0, true),
        &hook_world,
        2_050,
        2,
    );
    assert!(
        v_door.iter().all(|v| v.check != CheckType::Phase),
        "on_cancelled_block_toggle on lower door must grant Phase grace to both halves: {v_door:?}"
    );

    //    (b) `on_food_crossed_eat_threshold` suppresses NoSlow-SprintUse & prediction NoSlow during grace
    let food_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(food_p, 47);
    engine.set_player_sprinting(food_p, true);
    assert!(engine
        .check_movement(food_p, "world", Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true), &flat, 3_000, 1)
        .is_empty());
    engine.on_food_crossed_eat_threshold(food_p);
    let _ = engine.set_using_item_ext(food_p, true, ItemUseKind::Consumable, 3_000);
    for i in 1..=4u64 {
        let v_f = engine.check_movement(
            food_p,
            "world",
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
            &flat,
            3_000 + i * 50,
            1 + i,
        );
        assert!(
            v_f.iter().all(|v| v.check != CheckType::Speed),
            "on_food_crossed_eat_threshold must suppress NoSlow within RTT+250ms grace: {v_f:?}"
        );
    }

    //    (c) `clear_must_attack_slow` disables strict KeepSprint enforcement while preserving
    //        permissive 0.6x attack slowdown so vanilla clients that still slowed locally on
    //        cancelled / zero-damage / 1.9+ charged hits stay 0-FP in Speed prediction (and
    //        non-slowed clients stay 0-FP in KeepSprint).
    let atk_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    engine.set_player_protocol(atk_p, 765);
    engine.set_player_sprinting(atk_p, true);
    let mut z_atk = 0.5_f64;
    let mut vz_atk = 0.0_f64;
    let mut t_atk = 6_000_u64;
    let mut tick_atk = 1_u64;
    for _ in 0..3 {
        vz_atk += 0.13 * 0.98;
        z_atk += vz_atk;
        vz_atk *= 0.546;
        let vs = engine.check_movement(
            atk_p,
            "world",
            Location::new(0.5, 64.0, z_atk, 0.0, 0.0, true),
            &flat,
            t_atk,
            tick_atk,
        );
        assert!(vs.is_empty(), "sprint warmup must be clean: {vs:?}");
        t_atk += 50;
        tick_atk += 1;
    }
    {
        let entry = engine.players.get(&atk_p).unwrap();
        let mut d = entry.lock();
        d.must_attack_slow = true;
        d.pending_attack_slowdown = true;
        d.was_sprinting_on_attack = true;
    }
    engine.clear_must_attack_slow(atk_p);
    {
        let entry = engine.players.get(&atk_p).unwrap();
        let d = entry.lock();
        assert!(
            !d.must_attack_slow && d.pending_attack_slowdown && d.was_sprinting_on_attack,
            "clear_must_attack_slow must clear strict must_attack_slow while preserving permissive slowdown"
        );
    }
    // Vanilla client still applies 0.6x W-tap slowdown + StopSprinting on 1.20.4 charged / 0-damage hit:
    // prediction MUST accept with 0 residual and 0 Speed VL!
    engine.set_player_sprinting(atk_p, false);
    vz_atk *= 0.6;
    z_atk += vz_atk;
    let vs_slow = engine.check_movement(
        atk_p,
        "world",
        Location::new(0.5, 64.0, z_atk, 0.0, 0.0, true),
        &flat,
        t_atk,
        tick_atk,
    );
    assert!(
        vs_slow.is_empty(),
        "0.6x W-tap slowdown after clear_must_attack_slow must stay 0 Speed FP: {vs_slow:?}"
    );
    {
        let entry = engine.players.get(&atk_p).unwrap();
        let d = entry.lock();
        assert!(
            d.pred_horiz_offset_buffer == 0.0,
            "0.6x W-tap hit must match with zero residual buffer drift, got {}",
            d.pred_horiz_offset_buffer
        );
    }

    // 3. Server teleport timeout (`on_player_teleport`) with stale distant position NEVER falls
    //    through into `DeepPhase + Speed + Fly` triple VL bomb — silently re-syncs to `tp_loc`!
    let tp_p = setup_player(&engine, Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true));
    let dest = Location::new(10.5, 64.0, 0.5, 0.0, 0.0, true);
    engine.on_player_teleport(tp_p, "world", dest);
    for t in 1..=25u64 {
        engine.tick_decay(t);
    }
    // Stale packet far from `dest` (horiz = 10.0 > 2.5) after teleport grace expires
    let v_tp_timeout = engine.check_movement(
        tp_p,
        "world",
        Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true),
        &flat,
        5_000,
        10,
    );
    assert!(
        v_tp_timeout.is_empty(),
        "server teleport timeout must silently re-sync without emitting Phase/Speed/Fly VL: {v_tp_timeout:?}"
    );
    assert!(
        engine.has_pending_teleport(tp_p),
        "silent teleport timeout re-sync must re-arm pending_teleport at tp_loc"
    );

    // 4. `1.17–1.20.6` airborne pre-`UseItem` dup `PosRot` defers `Fly (Hover)` for 1 packet:
    //    - If `UseItem` (`record_right_click`) arrives within 25ms -> cancelled cleanly (0 Fly VL, 0 setback)!
    //    - If `UseItem` does NOT arrive -> flushed on the very next packet (real Hover still caught)!
    let mid_air_start = Location::new(0.5, 70.0, 0.5, 0.0, 0.0, false);
    let dup_ok = setup_player(&engine, mid_air_start);
    engine.set_player_protocol(dup_ok, 765);
    // Warm up mid-air fall (`vy < -0.15` so stationary same_xyz triggers `Fly (Hover)`!)
    let mut y = 70.0;
    let mut vy = -0.0784000015258789;
    let mut t_ms = 10_000u64;
    let mut tick = 1u64;
    for _ in 0..3 {
        let next_y = y + vy;
        assert!(engine
            .check_movement(
                dup_ok,
                "world",
                Location::new(0.5, next_y, 0.5, 0.0, 0.0, false),
                &flat,
                t_ms,
                tick,
            )
            .is_empty());
        y = next_y;
        vy = (vy - 0.08) * 0.9800000190734863;
        t_ms += 50;
        tick += 1;
    }
    // Stationary airborne PosRot at `+70ms` (past `check_timer`'s 65ms fast-skip so prediction
    // runs directly): `Fly (Hover)` MUST be deferred for 1 packet!
    let posrot_ts = t_ms + 20;
    let v_defer = engine.check_movement(
        dup_ok,
        "world",
        Location::new(0.5, y, 0.5, 1.5, 0.0, false),
        &flat,
        posrot_ts,
        tick,
    );
    assert!(
        v_defer.is_empty(),
        "1.20.4 pre-UseItem airborne dup PosRot must defer Fly (Hover) for 1 packet: {v_defer:?}"
    );
    assert!(
        engine.players.get(&dup_ok).unwrap().lock().deferred_dup_hover_fly.is_some(),
        "expected deferred_dup_hover_fly to be armed on airborne dup PosRot"
    );
    // `UseItem` arrives 5ms later -> cancels deferred hover!
    engine.players.get(&dup_ok).unwrap().lock().last_seen_now_ms = posrot_ts + 5;
    engine.record_right_click(dup_ok);
    assert!(
        engine.players.get(&dup_ok).unwrap().lock().deferred_dup_hover_fly.is_none(),
        "UseItem within 25ms must cancel deferred_dup_hover_fly"
    );
    // Real Move arrives 10ms after PosRot with exact vanilla falling `y + vy` -> ZERO Fly VL!
    let v_real_move = engine.check_movement(
        dup_ok,
        "world",
        Location::new(0.5, y + vy, 0.5, 1.5, 0.0, false),
        &flat,
        posrot_ts + 10,
        tick + 1,
    );
    assert!(
        v_real_move.is_empty(),
        "confirmed 1.20.4 PosRot->UseItem->Move must emit ZERO Fly VL / setback: {v_real_move:?}"
    );
    assert_eq!(engine.players.get(&dup_ok).unwrap().lock().vl(CheckType::Fly), 0.0);

    // Without `UseItem`, the next packet MUST flush the deferred `Fly (Hover)` violation!
    let dup_cheat = setup_player(&engine, mid_air_start);
    engine.set_player_protocol(dup_cheat, 765);
    let mut yc = 70.0;
    let mut vyc = -0.0784000015258789;
    let mut tc = 20_000u64;
    let mut k = 1u64;
    for _ in 0..3 {
        let ny = yc + vyc;
        let _ = engine.check_movement(
            dup_cheat,
            "world",
            Location::new(0.5, ny, 0.5, 0.0, 0.0, false),
            &flat,
            tc,
            k,
        );
        yc = ny;
        vyc = (vyc - 0.08) * 0.9800000190734863;
        tc += 50;
        k += 1;
    }
    let cheat_posrot_ts = tc + 20; // +70ms from last move -> enters prediction & defers once
    let _ = engine.check_movement(
        dup_cheat,
        "world",
        Location::new(0.5, yc, 0.5, 0.0, 0.0, false),
        &flat,
        cheat_posrot_ts,
        k,
    );
    assert!(engine.players.get(&dup_cheat).unwrap().lock().deferred_dup_hover_fly.is_some());
    let v_flush = engine.check_movement(
        dup_cheat,
        "world",
        Location::new(0.5, yc, 0.5, 0.0, 0.0, false),
        &flat,
        cheat_posrot_ts + 70,
        k + 1,
    );
    assert!(
        v_flush.iter().any(|v| v.check == CheckType::Fly),
        "uncancelled mid-air hover without UseItem must flush Fly on next packet: {v_flush:?}"
    );
}

#[test]
fn engine_record_recent_liquid_places_1rtt_zero_fp_and_prunes_after_ttl() {
    let cfg = AnticheatConfig {
        enabled: true,
        ..Default::default()
    };
    let engine = AnticheatEngine::new(cfg);

    let start = Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true);
    let uuid = setup_player(&engine, start);
    engine.set_player_protocol(uuid, 47);
    engine.set_player_sprinting(uuid, true);

    let dry_world = flat_ground();

    // Advance 3 clean dry sprint ticks on stone (`yaw = 0` -> +Z)
    let mut x = 0.5_f64;
    let mut y = 64.0_f64;
    let mut z = 0.5_f64;
    let mut vx = 0.0_f64;
    let mut vz = 0.0_f64;
    let mut t_ms = 5_000_u64;
    let mut tick = 1_u64;
    let ground_sprint_accel = 0.1 * 1.3 * (0.16277136 / (0.546_f64.powi(3))) * 0.98;
    for _ in 0..3 {
        vz += ground_sprint_accel;
        z += vz;
        let v = engine.check_movement(
            uuid,
            "world",
            Location::new(x, y, z, 0.0, 0.0, true),
            &dry_world,
            t_ms,
            tick,
        );
        assert!(v.is_empty(), "warmup tick {tick} unexpected violations: {v:?}");
        vx *= 0.546;
        vz *= 0.546;
        t_ms += 50;
        tick += 1;
    }

    // Server places BuildUHC water bucket at player's feet + path ahead and calls public hook
    // `AnticheatEngine::record_recent_liquid_places`.
    let mut wet_blocks = StdMap::new();
    let mut liquid_positions = Vec::new();
    for bz in 0..=5 {
        for by in 64..=65 {
            let pos = BlockPos::new(0, by, bz);
            wet_blocks.insert(pos, BlockState::new(block::FLOWING_WATER, 0));
            liquid_positions.push(pos);
        }
    }
    let wet_world = map_world(wet_blocks);
    engine.record_recent_liquid_places("world", &liquid_positions);

    // Client hasn't received the liquid BlockChange yet -> performs dry-air sprint-jump (+0.42)
    // and 2 dry-air airborne ticks!
    let mut vy = 0.42_f64;
    vz += ground_sprint_accel + 0.2;
    for i in 0..3 {
        if i > 0 {
            vz += 0.026 * 0.98;
        }
        x += vx;
        y += vy;
        z += vz;
        let v = engine.check_movement(
            uuid,
            "world",
            Location::new(x, y, z, 0.0, 0.0, false),
            &wet_world,
            t_ms,
            tick,
        );
        assert!(
            v.is_empty(),
            "1-RTT BuildUHC liquid placement tick {i} false-flagged: {v:?}"
        );
        let slip = if i == 0 { 0.546 } else { 0.91 };
        vx *= slip;
        vz *= slip;
        vy = (vy - 0.08) * 0.9800000190734863;
        t_ms += 50;
        tick += 1;
    }

    // Pruning after > 1500ms empties `recent_world_liquid_places`.
    engine
        .last_seen_now_ms
        .store(t_ms + 2_000, Ordering::Relaxed);
    engine.tick_decay(tick + 40);
    assert!(
        engine.recent_world_liquid_places.is_empty_fast(),
        "recent_world_liquid_places must prune expired entries after 1500ms TTL"
    );
}
