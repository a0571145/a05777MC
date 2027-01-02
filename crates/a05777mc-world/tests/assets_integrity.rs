//! Real asset & TOML configuration integrity verification tests for a05777MC's BedWars
//! main lobby and ALL 70+ configured Hypixel & custom arenas.

use a05777mc_types::{BlockPos, Difficulty, Dimension};
use a05777mc_world::block;
use a05777mc_world::map_builder::inspect_world_stats;
use a05777mc_world::{EmptyGenerator, World, WorldManager};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[derive(Debug, Deserialize)]
struct SpawnPoint {
    x: f64,
    y: f64,
    z: f64,
    #[allow(dead_code)]
    yaw: f32,
    #[allow(dead_code)]
    pitch: f32,
}

#[derive(Debug, Deserialize)]
struct Point3 {
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Debug, Deserialize)]
struct IntPoint3 {
    x: i32,
    y: i32,
    z: i32,
}

#[derive(Debug, Deserialize)]
struct LobbyNpcCfg {
    id: String,
    name: String,
    x: f64,
    y: f64,
    z: f64,
    action: String,
    hologram_lines: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SubLobbyConfig {
    enabled: bool,
    world_name: String,
    world_dir: String,
    void_y: f64,
    scoreboard_title: String,
    spawn: SpawnPoint,
    npcs: Vec<LobbyNpcCfg>,
}

#[derive(Debug, Deserialize)]
struct LobbyConfig {
    world_name: String,
    world_dir: String,
    void_y: f64,
    protect_blocks: bool,
    disable_pvp: bool,
    scoreboard_title: String,
    spawn: SpawnPoint,
    npcs: Vec<LobbyNpcCfg>,
    bedwars_lobby: Option<SubLobbyConfig>,
    duels_lobby: Option<SubLobbyConfig>,
}

#[derive(Debug, Deserialize)]
struct ArenaTeamCfg {
    color: String,
    spawn: SpawnPoint,
    bed_foot: IntPoint3,
    bed_head: IntPoint3,
    forge: Point3,
    shop_npc: SpawnPoint,
    upgrade_npc: SpawnPoint,
}

#[derive(Debug, Deserialize)]
struct ArenaConfig {
    id: String,
    display_name: String,
    mode: String,
    min_players: usize,
    max_players: usize,
    team_size: usize,
    world_name: String,
    world_dir: String,
    void_y: f64,
    waiting_lobby: SpawnPoint,
    #[allow(dead_code)]
    spectator_spawn: SpawnPoint,
    bounds_min: IntPoint3,
    bounds_max: IntPoint3,
    teams: Vec<ArenaTeamCfg>,
    diamond_generators: Vec<Point3>,
    emerald_generators: Vec<Point3>,
}

#[derive(Debug, Deserialize)]
struct BedwarsGlobalConfig {
    lobby_world: String,
    stats_file: String,
    arenas_dir: String,
    countdown_seconds: u64,
    fast_countdown_seconds: u64,
    respawn_seconds: u64,
    reconnect_grace_seconds: u64,
}

fn floor_block(x: f64, y: f64, z: f64) -> BlockPos {
    BlockPos::new(x.floor() as i32, y.floor() as i32, z.floor() as i32)
}

fn assert_standable(world: &World, label: &str, x: f64, y: f64, z: f64) {
    let feet = floor_block(x, y, z);
    let below = BlockPos::new(feet.x, feet.y - 1, feet.z);
    let head = BlockPos::new(feet.x, feet.y + 1, feet.z);

    let below_state = world.get_block(below);
    let feet_state = world.get_block(feet);
    let head_state = world.get_block(head);

    assert!(
        block::is_solid(below_state.block_id()),
        "{label} at ({x}, {y}, {z}) must stand on solid block at {below:?}, found {below_state:?}"
    );
    assert!(
        feet_state.is_air(),
        "{label} feet at {feet:?} must be air, found {feet_state:?}"
    );
    assert!(
        head_state.is_air(),
        "{label} head at {head:?} must be air, found {head_state:?}"
    );
}

fn assert_no_forbidden_player_text(context: &str, text: &str) {
    let lower = text.to_ascii_lowercase();
    for term in ["elo", "mmr", "ranked", "matchmaking"] {
        assert!(
            !lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|word| word == term),
            "{context} must never expose forbidden term '{term}': {text:?}"
        );
    }
    assert!(
        !text.contains("匹配机制"),
        "{context} must never expose forbidden term '匹配机制': {text:?}"
    );
}

#[test]
fn verify_bw_lobby_world_and_config() {
    let root = repo_root();

    let expected_main_ids: HashSet<&str> = ["goto_bedwars", "goto_duels"].into_iter().collect();
    let expected_bw_ids: HashSet<&str> = [
        "bw_solo",
        "bw_doubles",
        "bw_quads",
        "bw_quick_join",
        "bw_stats",
        "bw_shop",
        "bw_rush",
        "goto_main",
    ]
    .into_iter()
    .collect();
    let expected_duels_ids: HashSet<&str> = [
        "duels_classic",
        "duels_nodebuff",
        "duels_builduhc",
        "duels_boxing",
        "duels_bow",
        "duels_op",
        "duels_combo",
        "duels_kit_editor",
        "duels_replays",
        "goto_main",
    ]
    .into_iter()
    .collect();

    // Load all 3 real on-disk lobby .mca maps once and verify chunk/block richness.
    let mut loaded_worlds: HashMap<&str, Arc<World>> = HashMap::new();
    for (world_name, rel_dir) in [
        ("bw_lobby", "maps/bw_lobby"),
        ("bedwars_lobby", "maps/bedwars_lobby"),
        ("duels_lobby", "maps/duels_lobby"),
    ] {
        let world_path = root.join(rel_dir);
        let (chunk_count, unique_ids) = inspect_world_stats(&world_path)
            .unwrap_or_else(|e| panic!("inspect_world_stats failed for {rel_dir}: {e}"));
        assert!(
            chunk_count >= 16,
            "{world_name} should have >=16 chunks, got {chunk_count}"
        );
        assert!(
            unique_ids.len() >= 15,
            "{world_name} should have rich block variety (>=15 IDs), got {}",
            unique_ids.len()
        );

        let manager = WorldManager::new();
        let world = manager
            .load_anvil_world(
                world_name,
                &world_path,
                Arc::new(EmptyGenerator::new()),
                Difficulty::Peaceful,
                Dimension::Overworld,
            )
            .unwrap_or_else(|e| panic!("load_anvil_world failed for {world_name}: {e}"));
        world.prewarm_existing_chunks().unwrap();
        loaded_worlds.insert(world_name, world);
    }

    for (rel_path, exp_main_title, exp_bw_title, exp_duels_title) in [
        (
            "config/lobby.toml",
            "§6§l主大厅",
            "§e§l起床战争大厅",
            "§c§l决斗竞技大厅",
        ),
        (
            "config/lobby.en.toml",
            "§6§lMain Lobby",
            "§e§lBedWars Lobby",
            "§c§lDuels Lobby",
        ),
    ] {
        let cfg_str = fs::read_to_string(root.join(rel_path)).unwrap();
        let cfg: LobbyConfig = toml::from_str(&cfg_str)
            .unwrap_or_else(|e| panic!("failed to parse {rel_path}: {e}"));

        // 1. Main Lobby (`bw_lobby`, 2 Gateway NPCs)
        assert_eq!(cfg.world_name, "bw_lobby", "{rel_path} main world_name");
        assert_eq!(cfg.world_dir, "maps/bw_lobby", "{rel_path} main world_dir");
        assert_eq!(
            cfg.scoreboard_title, exp_main_title,
            "{rel_path} main scoreboard_title"
        );
        assert_no_forbidden_player_text(&format!("{rel_path} main title"), &cfg.scoreboard_title);
        assert!(cfg.protect_blocks);
        assert!(cfg.disable_pvp);
        assert!(cfg.void_y < cfg.spawn.y);
        assert_eq!(
            cfg.npcs.len(),
            2,
            "{rel_path} Main Lobby must define exactly 2 gateway NPCs"
        );

        let main_world = loaded_worlds.get("bw_lobby").unwrap();
        assert_standable(
            main_world,
            &format!("{rel_path} bw_lobby spawn"),
            cfg.spawn.x,
            cfg.spawn.y,
            cfg.spawn.z,
        );
        let mut seen_main = HashSet::new();
        for npc in &cfg.npcs {
            assert!(!npc.name.is_empty());
            assert!(!npc.hologram_lines.is_empty());
            assert!(!npc.action.is_empty());
            assert_no_forbidden_player_text(&format!("{rel_path} {}", npc.id), &npc.name);
            for line in &npc.hologram_lines {
                assert_no_forbidden_player_text(&format!("{rel_path} {} holo", npc.id), line);
            }
            seen_main.insert(npc.id.as_str());
            assert_standable(
                main_world,
                &format!("{rel_path} bw_lobby NPC {}", npc.id),
                npc.x,
                npc.y,
                npc.z,
            );
        }
        assert_eq!(seen_main, expected_main_ids, "{rel_path} Main NPC IDs");

        // 2. BedWars Exclusive Lobby (`bedwars_lobby`, 8 NPCs)
        let bw = cfg
            .bedwars_lobby
            .as_ref()
            .unwrap_or_else(|| panic!("{rel_path} missing [bedwars_lobby] section"));
        assert!(bw.enabled, "{rel_path} bedwars_lobby must be enabled");
        assert_eq!(bw.world_name, "bedwars_lobby");
        assert_eq!(bw.world_dir, "maps/bedwars_lobby");
        assert_eq!(bw.scoreboard_title, exp_bw_title);
        assert_no_forbidden_player_text(&format!("{rel_path} bw title"), &bw.scoreboard_title);
        assert!(bw.void_y < bw.spawn.y);
        assert_eq!(
            bw.npcs.len(),
            8,
            "{rel_path} BedWars Lobby must define exactly 8 NPCs"
        );

        let bw_world = loaded_worlds.get("bedwars_lobby").unwrap();
        assert_standable(
            bw_world,
            &format!("{rel_path} bedwars_lobby spawn"),
            bw.spawn.x,
            bw.spawn.y,
            bw.spawn.z,
        );
        let mut seen_bw = HashSet::new();
        for npc in &bw.npcs {
            assert!(!npc.name.is_empty());
            assert!(!npc.hologram_lines.is_empty());
            assert!(!npc.action.is_empty());
            assert_no_forbidden_player_text(&format!("{rel_path} bw {}", npc.id), &npc.name);
            for line in &npc.hologram_lines {
                assert_no_forbidden_player_text(&format!("{rel_path} bw {} holo", npc.id), line);
            }
            seen_bw.insert(npc.id.as_str());
            assert_standable(
                bw_world,
                &format!("{rel_path} bedwars_lobby NPC {}", npc.id),
                npc.x,
                npc.y,
                npc.z,
            );
        }
        assert_eq!(seen_bw, expected_bw_ids, "{rel_path} BedWars NPC IDs");

        // 3. Duels Exclusive Lobby (`duels_lobby`, 10 NPCs)
        let duels = cfg
            .duels_lobby
            .as_ref()
            .unwrap_or_else(|| panic!("{rel_path} missing [duels_lobby] section"));
        assert!(duels.enabled, "{rel_path} duels_lobby must be enabled");
        assert_eq!(duels.world_name, "duels_lobby");
        assert_eq!(duels.world_dir, "maps/duels_lobby");
        assert_eq!(duels.scoreboard_title, exp_duels_title);
        assert_no_forbidden_player_text(
            &format!("{rel_path} duels title"),
            &duels.scoreboard_title,
        );
        assert!(duels.void_y < duels.spawn.y);
        assert_eq!(
            duels.npcs.len(),
            10,
            "{rel_path} Duels Lobby must define exactly 10 NPCs"
        );

        let duels_world = loaded_worlds.get("duels_lobby").unwrap();
        assert_standable(
            duels_world,
            &format!("{rel_path} duels_lobby spawn"),
            duels.spawn.x,
            duels.spawn.y,
            duels.spawn.z,
        );
        let mut seen_duels = HashSet::new();
        for npc in &duels.npcs {
            assert!(!npc.name.is_empty());
            assert!(!npc.hologram_lines.is_empty());
            assert!(!npc.action.is_empty());
            assert_no_forbidden_player_text(&format!("{rel_path} duels {}", npc.id), &npc.name);
            for line in &npc.hologram_lines {
                assert_no_forbidden_player_text(
                    &format!("{rel_path} duels {} holo", npc.id),
                    line,
                );
            }
            seen_duels.insert(npc.id.as_str());
            assert_standable(
                duels_world,
                &format!("{rel_path} duels_lobby NPC {}", npc.id),
                npc.x,
                npc.y,
                npc.z,
            );
        }
        assert_eq!(seen_duels, expected_duels_ids, "{rel_path} Duels NPC IDs");
    }
}

#[test]
fn verify_all_bedwars_arenas_and_configs() {
    let root = repo_root();

    let global_str = fs::read_to_string(root.join("config/bedwars/bedwars.toml")).unwrap();
    let global: BedwarsGlobalConfig = toml::from_str(&global_str).unwrap();
    assert_eq!(global.lobby_world, "bw_lobby");
    assert!(!global.stats_file.is_empty());
    assert!(global.countdown_seconds >= global.fast_countdown_seconds);
    assert!(global.respawn_seconds > 0);
    assert!(global.reconnect_grace_seconds > 0);

    let arenas_dir = root.join(&global.arenas_dir);
    let mut arena_files: Vec<PathBuf> = fs::read_dir(&arenas_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
        .collect();
    arena_files.sort();
    assert_eq!(
        arena_files.len(),
        36,
        "expected exactly 36 original arena TOML configs across 18 worlds (all 6 modes), got {}",
        arena_files.len()
    );

    let mut arenas = Vec::with_capacity(arena_files.len());
    let mut unique_world_dirs: Vec<String> = Vec::new();
    let mut seen_dirs = HashSet::new();

    for arena_path in &arena_files {
        let toml_str = fs::read_to_string(arena_path).unwrap();
        let arena: ArenaConfig = toml::from_str(&toml_str)
            .unwrap_or_else(|e| panic!("failed to parse {:?}: {e}", arena_path));
        if seen_dirs.insert(arena.world_dir.clone()) {
            unique_world_dirs.push(arena.world_dir.clone());
        }
        arenas.push(arena);
    }

    type CachedWorld = (Arc<World>, usize, usize);
    // Load & inspect each unique .mca world directory ONCE in parallel across threads.
    let cache: Mutex<HashMap<String, CachedWorld>> = Mutex::new(HashMap::new());
    let queue: Mutex<Vec<String>> = Mutex::new(unique_world_dirs);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let next = queue.lock().unwrap().pop();
                let Some(rel_dir) = next else { break };
                let world_dir = root.join(&rel_dir);
                assert!(world_dir.exists(), "world_dir missing: {world_dir:?}");

                let (chunk_count, unique_ids) = inspect_world_stats(&world_dir)
                    .unwrap_or_else(|e| panic!("inspect_world_stats failed for {rel_dir}: {e}"));
                let manager = WorldManager::new();
                let world = manager
                    .load_anvil_world(
                        &rel_dir,
                        &world_dir,
                        Arc::new(EmptyGenerator::new()),
                        Difficulty::Normal,
                        Dimension::Overworld,
                    )
                    .unwrap();
                cache
                    .lock()
                    .unwrap()
                    .insert(rel_dir, (world, chunk_count, unique_ids.len()));
            });
        }
    });

    let loaded_worlds = cache.into_inner().unwrap();
    assert_eq!(
        loaded_worlds.len(),
        18,
        "expected exactly 18 unique original arena worlds, got {}",
        loaded_worlds.len()
    );

    for arena in &arenas {
        assert!(!arena.id.is_empty());
        assert!(!arena.display_name.is_empty());
        assert!(!arena.mode.is_empty());
        assert!(arena.min_players <= arena.max_players);
        assert_eq!(
            arena.teams.len() * arena.team_size,
            arena.max_players,
            "arena {} teams*size != max_players",
            arena.id
        );
        assert!(arena.bounds_min.x < arena.bounds_max.x);
        assert!(arena.bounds_min.y < arena.bounds_max.y);
        assert!(arena.bounds_min.z < arena.bounds_max.z);
        assert!(
            arena.bounds_max.x - arena.bounds_min.x <= 450
                && arena.bounds_max.z - arena.bounds_min.z <= 450,
            "arena {} has abnormal bounds span: {:?}..{:?}",
            arena.id,
            arena.bounds_min,
            arena.bounds_max
        );
        assert!(
            arena.waiting_lobby.y > arena.bounds_max.y as f64,
            "arena {} waiting_lobby.y ({}) must sit above bounds_max.y ({})",
            arena.id,
            arena.waiting_lobby.y,
            arena.bounds_max.y
        );
        assert!(!arena.world_name.is_empty());

        let (world, chunk_count, unique_id_count) = loaded_worlds
            .get(&arena.world_dir)
            .unwrap_or_else(|| panic!("missing cached world for {}", arena.world_dir));

        assert!(
            *chunk_count >= 30,
            "arena {} must have >=30 non-empty .mca chunks, got {chunk_count}",
            arena.id
        );
        assert!(
            *unique_id_count >= 18,
            "arena {} must have >=18 unique block IDs, got {unique_id_count}",
            arena.id
        );

        // Verify waiting lobby stands on solid with 2 air blocks above
        assert_standable(
            world,
            &format!("{} waiting_lobby", arena.id),
            arena.waiting_lobby.x,
            arena.waiting_lobby.y,
            arena.waiting_lobby.z,
        );

        // Verify distinct team colors & every team spawn, bed, forge, and NPC
        let mut seen_colors = HashSet::new();
        for team in &arena.teams {
            assert!(
                seen_colors.insert(team.color.as_str()),
                "arena {} has duplicate team color {}",
                arena.id,
                team.color
            );
            assert_standable(
                world,
                &format!("{} team {} spawn", arena.id, team.color),
                team.spawn.x,
                team.spawn.y,
                team.spawn.z,
            );
            assert_standable(
                world,
                &format!("{} team {} forge", arena.id, team.color),
                team.forge.x,
                team.forge.y,
                team.forge.z,
            );
            assert_standable(
                world,
                &format!("{} team {} shop_npc", arena.id, team.color),
                team.shop_npc.x,
                team.shop_npc.y,
                team.shop_npc.z,
            );
            assert_standable(
                world,
                &format!("{} team {} upgrade_npc", arena.id, team.color),
                team.upgrade_npc.x,
                team.upgrade_npc.y,
                team.upgrade_npc.z,
            );

            let foot_pos = BlockPos::new(team.bed_foot.x, team.bed_foot.y, team.bed_foot.z);
            let head_pos = BlockPos::new(team.bed_head.x, team.bed_head.y, team.bed_head.z);
            let foot_state = world.get_block(foot_pos);
            let head_state = world.get_block(head_pos);

            assert_eq!(
                foot_state.block_id(),
                block::BED,
                "arena {} team {} bed_foot {foot_pos:?} is not BED (26), found {foot_state:?}",
                arena.id,
                team.color
            );
            assert_eq!(
                head_state.block_id(),
                block::BED,
                "arena {} team {} bed_head {head_pos:?} is not BED (26), found {head_state:?}",
                arena.id,
                team.color
            );
            assert_eq!(
                foot_state.metadata() & 0x08,
                0,
                "arena {} team {} bed_foot meta bit 3 must be 0, found {}",
                arena.id,
                team.color,
                foot_state.metadata()
            );
            assert_eq!(
                head_state.metadata() & 0x08,
                0x08,
                "arena {} team {} bed_head meta bit 3 must be 1, found {}",
                arena.id,
                team.color,
                head_state.metadata()
            );
            let manhattan = (foot_pos.x - head_pos.x).abs()
                + (foot_pos.y - head_pos.y).abs()
                + (foot_pos.z - head_pos.z).abs();
            assert_eq!(
                manhattan, 1,
                "arena {} team {} bed foot & head must be adjacent",
                arena.id, team.color
            );
            assert!(
                arena.void_y < (team.bed_foot.y as f64) - 8.0,
                "arena {} void_y ({}) must be well below team {} bed y ({})",
                arena.id,
                arena.void_y,
                team.color,
                team.bed_foot.y
            );
            let spawn_forge_dist = (team.spawn.x - team.forge.x).hypot(team.spawn.z - team.forge.z);
            assert!(
                spawn_forge_dist >= 2.5,
                "arena {} team {} spawn and forge too close ({spawn_forge_dist:.2})",
                arena.id,
                team.color
            );
            let npc_sep = (team.shop_npc.x - team.upgrade_npc.x)
                .hypot(team.shop_npc.z - team.upgrade_npc.z);
            assert!(
                npc_sep >= 3.0,
                "arena {} team {} shop and upgrade NPCs too close ({npc_sep:.2})",
                arena.id,
                team.color
            );
        }

        // Verify all diamond & emerald generators sit above solid blocks
        // Balanced symmetrical generator counts across all 18 original worlds:
        // - Diamonds: 4 for 8-team & 4-team maps, 2 for 2-team 4v4 maps
        // - Emeralds: 4 for 8-team & 4-team maps, 2 for 2-team 4v4 maps
        let expected_diamonds = if arena.teams.len() <= 2 { 2 } else { 4 };
        let expected_emeralds = if arena.teams.len() <= 2 { 2 } else { 4 };
        assert_eq!(
            arena.diamond_generators.len(),
            expected_diamonds,
            "arena {} diamond generator count mismatch",
            arena.id
        );
        assert_eq!(
            arena.emerald_generators.len(),
            expected_emeralds,
            "arena {} emerald generator count mismatch",
            arena.id
        );
        for (i, g) in arena.diamond_generators.iter().enumerate() {
            assert_standable(
                world,
                &format!("{} diamond_gen[{i}]", arena.id),
                g.x,
                g.y,
                g.z,
            );
        }
        for (i, g) in arena.emerald_generators.iter().enumerate() {
            assert_standable(
                world,
                &format!("{} emerald_gen[{i}]", arena.id),
                g.x,
                g.y,
                g.z,
            );
        }

        // Verify chunk encoding works on waiting lobby chunk in every arena
        let wl_chunk = floor_block(
            arena.waiting_lobby.x,
            arena.waiting_lobby.y,
            arena.waiting_lobby.z,
        )
        .chunk_pos();
        let (mask, payload) = world.get_or_load_chunk_payload_1_8_9(wl_chunk, true);
        assert_ne!(mask, 0);
        assert!(!payload.is_empty());
    }

    let arena_modes: HashMap<&str, &str> = arenas
        .iter()
        .map(|a| (a.id.as_str(), a.mode.as_str()))
        .collect();
    for (id, expected_mode) in [
        ("rush_sunspire", "rush"),
        ("rush_clockwork", "rush"),
        ("rush_amber", "rush"),
        ("rush_oasis_4v4", "rush"),
    ] {
        assert_eq!(
            arena_modes.get(id).copied(),
            Some(expected_mode),
            "missing or wrong mode for Rush arena {id}"
        );
    }
}

#[derive(Debug, Deserialize)]
struct BwAddonsTomlCheck {
    quick_deposit_enabled: bool,
    rush: Vec<String>,
    fast_bridge_max_blocks: usize,
    fast_bridge_period_ticks: u64,
}

#[derive(Debug, Deserialize)]
struct OwnerAnnouncerTomlCheck {
    announcements: HashMap<String, Vec<String>>,
}

#[test]
fn verify_special_plugin_configs_integrity() {
    let root = repo_root();
    let addons_str = fs::read_to_string(root.join("config/bwaddons.toml")).unwrap();
    let addons: BwAddonsTomlCheck = toml::from_str(&addons_str).unwrap();
    assert!(addons.quick_deposit_enabled);
    assert_eq!(
        addons.rush,
        vec![
            "rush_sunspire",
            "rush_clockwork",
            "rush_amber",
            "rush_oasis_4v4"
        ]
    );
    assert_eq!(addons.fast_bridge_max_blocks, 5);
    assert_eq!(addons.fast_bridge_period_ticks, 2);

    // Every arena referenced by bwaddons.toml must have a valid TOML file on disk.
    for arena_id in &addons.rush {
        assert!(
            root.join(format!("config/bedwars/arenas/{arena_id}.toml"))
                .is_file(),
            "bwaddons.toml references missing arena {arena_id}.toml"
        );
    }

    let owner_str = fs::read_to_string(root.join("config/owner_announcer.toml")).unwrap();
    let owner: OwnerAnnouncerTomlCheck = toml::from_str(&owner_str).unwrap();
    assert_eq!(owner.announcements.len(), 4);
    for key in ["a05777", "a057", "ikev2", "kk9x"] {
        let lines = owner
            .announcements
            .get(key)
            .unwrap_or_else(|| panic!("missing owner announcer entry '{key}'"));
        assert!(!lines.is_empty());
    }
}
