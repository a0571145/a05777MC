//! Real asset & TOML configuration integrity verification tests for a05777MC's BedWars
//! main lobby and ALL 70+ configured Hypixel & custom arenas.

use a05777mc_types::{BlockPos, ChunkPos, Difficulty, Dimension};
use a05777mc_world::anvil::AnvilStorage;
use a05777mc_world::block;
use a05777mc_world::map_builder::inspect_world_stats;
use a05777mc_world::original_maps::primitives::{is_full_standable_solid, MapCanvas};
use a05777mc_world::skywars_lobby_builder::{
    find_unguarded_interior_1x1_void_holes, SKYWARS_LOBBY_DECK_Y, SKYWARS_LOBBY_NPC_SPOTS,
    SKYWARS_LOBBY_SPAWN,
};
use a05777mc_world::skywars_maps::{
    skywars_map_metadata, SKYWARS_ISLAND_DECK_Y, SKYWARS_MAP_IDS, SKYWARS_TOTAL_ISLAND_CHESTS,
    SKYWARS_TOTAL_MID_CHESTS,
};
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
    skywars_lobby: Option<SubLobbyConfig>,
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

    let expected_main_ids: HashSet<&str> = ["goto_bedwars", "goto_duels", "goto_skywars"]
        .into_iter()
        .collect();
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
    let expected_skywars_ids: HashSet<&str> = [
        "sw_normal",
        "sw_insane",
        "sw_kits",
        "sw_perks",
        "sw_replays",
        "goto_main",
    ]
    .into_iter()
    .collect();

    // Load all 4 real on-disk lobby .mca maps once and verify chunk/block richness.
    let mut loaded_worlds: HashMap<&str, Arc<World>> = HashMap::new();
    for (world_name, rel_dir) in [
        ("bw_lobby", "maps/bw_lobby"),
        ("bedwars_lobby", "maps/bedwars_lobby"),
        ("duels_lobby", "maps/duels_lobby"),
        ("skywars_lobby", "maps/skywars_lobby"),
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

    for (rel_path, exp_main_title, exp_bw_title, exp_duels_title, exp_sw_title) in [
        (
            "config/lobby.toml",
            "§6§l主大厅",
            "§e§l起床战争大厅",
            "§c§l决斗竞技大厅",
            "§b§l空岛战争大厅",
        ),
        (
            "config/lobby.en.toml",
            "§6§lMain Lobby",
            "§e§lBedWars Lobby",
            "§c§lDuels Lobby",
            "§b§lSkyWars Lobby",
        ),
    ] {
        let cfg_str = fs::read_to_string(root.join(rel_path)).unwrap();
        let cfg: LobbyConfig = toml::from_str(&cfg_str)
            .unwrap_or_else(|e| panic!("failed to parse {rel_path}: {e}"));

        // 1. Main Lobby (`bw_lobby`, 3 Gateway NPCs)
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
            3,
            "{rel_path} Main Lobby must define exactly 3 gateway NPCs"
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

        // 4. SkyWars Exclusive Lobby (`skywars_lobby`, 6 NPCs)
        let sw = cfg
            .skywars_lobby
            .as_ref()
            .unwrap_or_else(|| panic!("{rel_path} missing [skywars_lobby] section"));
        assert!(sw.enabled, "{rel_path} skywars_lobby must be enabled");
        assert_eq!(sw.world_name, "skywars_lobby");
        assert_eq!(sw.world_dir, "maps/skywars_lobby");
        assert_eq!(sw.scoreboard_title, exp_sw_title);
        assert_no_forbidden_player_text(&format!("{rel_path} sw title"), &sw.scoreboard_title);
        assert!(sw.void_y < sw.spawn.y);
        assert_eq!(
            sw.npcs.len(),
            6,
            "{rel_path} SkyWars Lobby must define exactly 6 NPCs"
        );

        let sw_world = loaded_worlds.get("skywars_lobby").unwrap();
        assert_standable(
            sw_world,
            &format!("{rel_path} skywars_lobby spawn"),
            sw.spawn.x,
            sw.spawn.y,
            sw.spawn.z,
        );
        let mut seen_sw = HashSet::new();
        for npc in &sw.npcs {
            assert!(!npc.name.is_empty());
            assert!(!npc.hologram_lines.is_empty());
            assert!(!npc.action.is_empty());
            assert_no_forbidden_player_text(&format!("{rel_path} sw {}", npc.id), &npc.name);
            for line in &npc.hologram_lines {
                assert_no_forbidden_player_text(&format!("{rel_path} sw {} holo", npc.id), line);
            }
            seen_sw.insert(npc.id.as_str());
            assert_standable(
                sw_world,
                &format!("{rel_path} skywars_lobby NPC {}", npc.id),
                npc.x,
                npc.y,
                npc.z,
            );
        }
        assert_eq!(seen_sw, expected_skywars_ids, "{rel_path} SkyWars NPC IDs");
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

/// Loads all non-air blocks from an on-disk Anvil `.mca` directory into a [`MapCanvas`] for
/// exhaustive whole-world void-hole, block-ID, and chest audits.
fn load_anvil_dir_into_canvas(world_dir: &std::path::Path) -> (usize, MapCanvas) {
    let storage = AnvilStorage::new(world_dir);
    let chunk_positions = storage
        .list_existing_chunks()
        .unwrap_or_else(|e| panic!("list_existing_chunks failed for {world_dir:?}: {e}"));
    let mut canvas = MapCanvas::new(1);
    for cpos in &chunk_positions {
        let chunk = storage
            .load_chunk(*cpos)
            .unwrap_or_else(|e| panic!("load_chunk({cpos:?}) failed: {e}"))
            .unwrap_or_else(|| panic!("expected chunk {cpos:?} on disk"));
        for (sy, maybe_sec) in chunk.sections.iter().enumerate() {
            let Some(sec) = maybe_sec else { continue };
            for ly in 0..16usize {
                let wy = (sy * 16 + ly) as i32;
                for lz in 0..16usize {
                    let wz = cpos.z * 16 + lz as i32;
                    for lx in 0..16usize {
                        let raw = sec.blocks[(ly << 8) | (lz << 4) | lx];
                        if raw != 0 {
                            let wx = cpos.x * 16 + lx as i32;
                            canvas.set(wx, wy, wz, a05777mc_types::BlockState(raw));
                        }
                    }
                }
            }
        }
    }
    (chunk_positions.len(), canvas)
}

#[test]
fn verify_skywars_lobby_on_disk_assets() {
    let root = repo_root();
    let world_dir = root.join("maps/skywars_lobby");
    assert!(
        world_dir.join("region").is_dir(),
        "missing generated maps/skywars_lobby/region directory"
    );

    const EXPECTED_SKYWARS_LOBBY_CHUNKS: usize = 34;

    let (chunk_count, unique_ids) = inspect_world_stats(&world_dir)
        .unwrap_or_else(|e| panic!("inspect_world_stats failed for maps/skywars_lobby: {e}"));
    assert_eq!(
        chunk_count, EXPECTED_SKYWARS_LOBBY_CHUNKS,
        "maps/skywars_lobby exact expected chunk count mismatch"
    );
    assert!(
        unique_ids.len() >= 50,
        "maps/skywars_lobby block variety too low: {}",
        unique_ids.len()
    );
    for &id in &unique_ids {
        assert!(
            id <= 197 && block::block_name(id).is_some(),
            "maps/skywars_lobby contains unmapped non-1.8.9 block id={id}"
        );
    }

    let ro_world = World::new_readonly(
        "disk_skywars_lobby",
        Arc::new(EmptyGenerator::new()),
        Some(AnvilStorage::new(&world_dir)),
        Difficulty::Peaceful,
        Dimension::Overworld,
    );
    let prewarmed = ro_world.prewarm_existing_chunks().unwrap();
    assert_eq!(prewarmed, EXPECTED_SKYWARS_LOBBY_CHUNKS);

    // Verify spawn + all 6 SkyWars Lobby NPCs stand cleanly on solid blocks with >= 4 open air above.
    let (sx, sy, sz, _, _) = SKYWARS_LOBBY_SPAWN;
    assert_standable(&ro_world, "skywars_lobby spawn", sx, sy, sz);
    for dy in 0..4 {
        let pos = BlockPos::new(sx.floor() as i32, sy.floor() as i32 + dy, sz.floor() as i32);
        assert!(
            ro_world.get_block(pos).is_air(),
            "skywars_lobby spawn headroom obstructed at {pos:?}"
        );
    }
    for &(npc_id, nx, ny, nz, _) in SKYWARS_LOBBY_NPC_SPOTS {
        assert_standable(&ro_world, &format!("skywars_lobby NPC {npc_id}"), nx, ny, nz);
        for dy in 0..4 {
            let pos = BlockPos::new(nx.floor() as i32, ny.floor() as i32 + dy, nz.floor() as i32);
            assert!(
                ro_world.get_block(pos).is_air(),
                "skywars_lobby NPC {npc_id} headroom obstructed at {pos:?}"
            );
        }
    }

    // Load exact on-disk blocks for whole-world chest, leaf, architecture, and void-hole checks.
    let (loaded_chunks, canvas) = load_anvil_dir_into_canvas(&world_dir);
    assert_eq!(loaded_chunks, EXPECTED_SKYWARS_LOBBY_CHUNKS);

    let mut chest_count = 0usize;
    for (&pos, &st) in &canvas.blocks {
        let id = st.block_id();
        let meta = st.metadata();
        assert!(id <= 197 && meta <= 15);
        if matches!(id, block::LEAVES | block::LEAVES2) {
            assert_ne!(
                meta & 4,
                0,
                "maps/skywars_lobby decayable leaf at {pos:?} (meta={meta})"
            );
        }
        if id == block::CHEST {
            chest_count += 1;
            assert!(
                (2..=5).contains(&meta),
                "maps/skywars_lobby chest invalid facing meta={meta} at {pos:?}"
            );
            assert!(
                is_full_standable_solid(canvas.get(pos.x, pos.y - 1, pos.z).block_id()),
                "maps/skywars_lobby chest missing solid floor at {pos:?}"
            );
            assert!(
                canvas.get(pos.x, pos.y + 1, pos.z).is_air(),
                "maps/skywars_lobby chest obstructed above at {pos:?}"
            );
        }
    }
    assert!(
        chest_count >= 7,
        "maps/skywars_lobby expected >= 7 Relic/Islet chests (54), found {chest_count}"
    );

    // Confirm Spawn Gazebo dome symmetry, Observatory dome seating & North Arch springers on disk.
    assert!(!ro_world.get_block(BlockPos::new(0, 73, 16)).is_air());
    assert!(!ro_world.get_block(BlockPos::new(0, 74, 17)).is_air());
    assert!(!ro_world.get_block(BlockPos::new(-21, 72, 5)).is_air());
    assert!(!ro_world.get_block(BlockPos::new(-8, 82, -15)).is_air());
    assert!(!ro_world.get_block(BlockPos::new(8, 82, -15)).is_air());

    // Zero unguarded interior 1×1 void holes on disk!
    let void_holes = find_unguarded_interior_1x1_void_holes(&canvas);
    assert!(
        void_holes.is_empty(),
        "maps/skywars_lobby on-disk unguarded 1×1 void holes: {void_holes:?}"
    );

    // Zero dark walkable plaza tiles on disk!
    for x in -24i32..=24 {
        for z in -24i32..=23 {
            let floor = ro_world
                .get_block(BlockPos::new(x, SKYWARS_LOBBY_DECK_Y, z))
                .block_id();
            let above = ro_world.get_block(BlockPos::new(x, SKYWARS_LOBBY_DECK_Y + 1, z));
            if is_full_standable_solid(floor) && above.is_air() {
                let (sky, blk) =
                    ro_world.get_light_levels(BlockPos::new(x, SKYWARS_LOBBY_DECK_Y + 1, z));
                assert!(
                    sky.max(blk) >= 10,
                    "maps/skywars_lobby dark plaza tile at ({x}, {}, {z}): sky={sky}, blk={blk}",
                    SKYWARS_LOBBY_DECK_Y + 1
                );
            }
        }
    }

    let (mask, payload) = ro_world.get_or_load_chunk_payload_1_8_9(ChunkPos::new(0, 0), true);
    assert_ne!(mask, 0);
    assert!(!payload.is_empty());
}

#[test]
fn verify_all_skywars_arenas_on_disk_assets() {
    let root = repo_root();
    const EXPECTED_SKYWARS_ARENA_CHUNKS: usize = 32;

    for map_id in SKYWARS_MAP_IDS {
        let world_dir = root.join(format!("maps/skywars/{map_id}"));
        assert!(
            world_dir.join("region").is_dir(),
            "missing generated SkyWars arena directory: {}",
            world_dir.display()
        );

        let meta = skywars_map_metadata(map_id)
            .unwrap_or_else(|| panic!("missing deterministic metadata for {map_id}"));
        assert_eq!(meta.spawns.len(), 12);
        assert_eq!(meta.island_chests.len(), SKYWARS_TOTAL_ISLAND_CHESTS);
        assert_eq!(meta.mid_chests.len(), SKYWARS_TOTAL_MID_CHESTS);

        let (chunk_count, unique_ids) = inspect_world_stats(&world_dir)
            .unwrap_or_else(|e| panic!("inspect_world_stats failed for skywars/{map_id}: {e}"));
        assert_eq!(
            chunk_count, EXPECTED_SKYWARS_ARENA_CHUNKS,
            "maps/skywars/{map_id} exact expected chunk count mismatch"
        );
        assert!(
            unique_ids.len() >= 20,
            "maps/skywars/{map_id} block variety too low: {}",
            unique_ids.len()
        );
        for &id in &unique_ids {
            assert!(
                id <= 197 && block::block_name(id).is_some(),
                "maps/skywars/{map_id} contains unmapped non-1.8.9 block id={id}"
            );
        }

        let ro_world = World::new_readonly(
            format!("disk_skywars_{map_id}"),
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(&world_dir)),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let prewarmed = ro_world.prewarm_existing_chunks().unwrap();
        assert_eq!(prewarmed, EXPECTED_SKYWARS_ARENA_CHUNKS);

        // 1. Verify all 12 spawns: non-slippery solid 3×3 landing pad, clear 3×11×3 drop shaft,
        //    clear 5×8×5 cage envelope, and bright spawn landing light (>= 14).
        for (i, &(sx, _, sz, _)) in meta.spawns.iter().enumerate() {
            let ix = sx.floor() as i32;
            let iz = sz.floor() as i32;
            for dx in -1i32..=1 {
                for dz in -1i32..=1 {
                    let ground = ro_world
                        .get_block(BlockPos::new(ix + dx, SKYWARS_ISLAND_DECK_Y, iz + dz))
                        .block_id();
                    assert!(
                        is_full_standable_solid(ground)
                            && !matches!(
                                ground,
                                block::ICE
                                    | block::PACKED_ICE
                                    | block::SLIME_BLOCK
                                    | block::BARRIER
                            ),
                        "skywars/{map_id} spawn[{i}] invalid/slippery landing block id={ground} at ({}, {SKYWARS_ISLAND_DECK_Y}, {})",
                        ix + dx,
                        iz + dz
                    );
                    for y in (SKYWARS_ISLAND_DECK_Y + 1)..=76 {
                        assert!(
                            ro_world
                                .get_block(BlockPos::new(ix + dx, y, iz + dz))
                                .is_air(),
                            "skywars/{map_id} spawn[{i}] drop shaft obstructed at ({}, {y}, {})",
                            ix + dx,
                            iz + dz
                        );
                    }
                }
            }
            for dx in -2i32..=2 {
                for dy in 74i32..=81 {
                    for dz in -2i32..=2 {
                        assert!(
                            ro_world
                                .get_block(BlockPos::new(ix + dx, dy, iz + dz))
                                .is_air(),
                            "skywars/{map_id} spawn[{i}] cage envelope obstructed at ({}, {dy}, {})",
                            ix + dx,
                            iz + dz
                        );
                    }
                }
            }
            let (sky, blk) =
                ro_world.get_light_levels(BlockPos::new(ix, SKYWARS_ISLAND_DECK_Y + 1, iz));
            assert!(
                sky.max(blk) >= 14,
                "skywars/{map_id} spawn[{i}] dim landing pad light: sky={sky}, blk={blk}"
            );
        }

        // 2. Verify all 42 indexed chests (36 island + 6 mid) are exact CHEST (54) with AIR above,
        //    valid facing 2..=5, solid floor below, passable front face, and bright light (>= 10).
        let mut expected_chests: HashSet<BlockPos> = HashSet::with_capacity(42);
        for &cpos in meta.island_chests.iter().chain(meta.mid_chests.iter()) {
            assert!(expected_chests.insert(cpos));
            let st = ro_world.get_block(cpos);
            assert_eq!(
                st.block_id(),
                block::CHEST,
                "skywars/{map_id} chest at {cpos:?} is not CHEST (54), found {st:?}"
            );
            assert!(
                (2..=5).contains(&st.metadata()),
                "skywars/{map_id} chest at {cpos:?} invalid facing meta={}",
                st.metadata()
            );
            assert!(
                is_full_standable_solid(
                    ro_world
                        .get_block(BlockPos::new(cpos.x, cpos.y - 1, cpos.z))
                        .block_id()
                ),
                "skywars/{map_id} chest at {cpos:?} missing solid floor below"
            );
            assert!(
                ro_world
                    .get_block(BlockPos::new(cpos.x, cpos.y + 1, cpos.z))
                    .is_air(),
                "skywars/{map_id} chest at {cpos:?} obstructed directly above"
            );
            let (fdx, fdz) = match st.metadata() {
                2 => (0, -1),
                3 => (0, 1),
                4 => (-1, 0),
                _ => (1, 0),
            };
            assert!(
                !block::is_solid(
                    ro_world
                        .get_block(BlockPos::new(cpos.x + fdx, cpos.y, cpos.z + fdz))
                        .block_id()
                ),
                "skywars/{map_id} chest at {cpos:?} front face obstructed"
            );
            let (sky, blk) = ro_world.get_light_levels(BlockPos::new(cpos.x, cpos.y + 1, cpos.z));
            assert!(
                sky.max(blk) >= 10,
                "skywars/{map_id} chest at {cpos:?} dim light: sky={sky}, blk={blk}"
            );
        }

        // 3. Whole-world on-disk scan: exact chest set (42), non-decayable leaves, zero dark
        //    walkable tiles, and ZERO unguarded interior 1×1 void holes!
        let (loaded_chunks, canvas) = load_anvil_dir_into_canvas(&world_dir);
        assert_eq!(loaded_chunks, EXPECTED_SKYWARS_ARENA_CHUNKS);

        let mut disk_chests = HashSet::new();
        for (&pos, &st) in &canvas.blocks {
            let id = st.block_id();
            let bmeta = st.metadata();
            assert!(id <= 197 && bmeta <= 15);
            if matches!(id, block::LEAVES | block::LEAVES2) {
                assert_ne!(
                    bmeta & 4,
                    0,
                    "skywars/{map_id} decayable leaf at {pos:?} (meta={bmeta})"
                );
            }
            if id == block::CHEST {
                disk_chests.insert(pos);
            }
            if pos.y >= 58 && is_full_standable_solid(id) {
                let a1 = canvas.get(pos.x, pos.y + 1, pos.z).block_id();
                let a2 = canvas.get(pos.x, pos.y + 2, pos.z).block_id();
                if !block::is_solid(a1) && !block::is_solid(a2) {
                    let (sky, blk) =
                        ro_world.get_light_levels(BlockPos::new(pos.x, pos.y + 1, pos.z));
                    assert!(
                        sky.max(blk) >= 10,
                        "skywars/{map_id} dark walkable tile at ({}, {}, {}): sky={sky}, blk={blk}",
                        pos.x,
                        pos.y + 1,
                        pos.z
                    );
                }
            }
        }
        assert_eq!(
            disk_chests, expected_chests,
            "skywars/{map_id} on-disk CHEST (54) set diverged from deterministic 42-chest metadata"
        );

        let void_holes = find_unguarded_interior_1x1_void_holes(&canvas);
        assert!(
            void_holes.is_empty(),
            "skywars/{map_id} on-disk unguarded 1×1 void holes: {void_holes:?}"
        );

        // 4. Verify overhead spectator airspace & 1.8.9 chunk wire encoding on Mid chunk (0, 0).
        for x in -3i32..=3 {
            for y in 89i32..=95 {
                for z in -3i32..=3 {
                    assert!(
                        ro_world.get_block(BlockPos::new(x, y, z)).is_air(),
                        "skywars/{map_id} spectator airspace obstructed at ({x},{y},{z})"
                    );
                }
            }
        }
        let (mask, payload) = ro_world.get_or_load_chunk_payload_1_8_9(ChunkPos::new(0, 0), true);
        assert_ne!(mask, 0);
        assert!(!payload.is_empty());
    }
}
