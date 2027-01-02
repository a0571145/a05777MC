//! Comprehensive Minecraft 1.8.9 (Protocol 47) chunk-loading and player/entity visibility
//! end-to-end test suite featuring a faithful Vanilla 1.8.9 client state simulator
//! (`ChunkProviderClient`, `Chunk.entityLists`, `playerInfoMap`, and `RenderGlobal.renderEntities`).

use anyhow::{bail, Result};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, BedwarsApi};
use a05777mc_integration_tests::MockMcClient;
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_plugin::{AnticheatViolationEvent, DamageCause, EventPriority};
use a05777mc_protocol::{
    ClientStatusAction, PlayClientbound, PlayerListAction, ScoreboardObjectiveMode, TeamMode,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    AnticheatConfig, BlockPos, ChunkPos, Dimension, EntityId, GameMode, HologramSpec, Location,
    ServerConfig,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn base_189_config(view_distance: u8) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.gamemode = GameMode::Survival;
    cfg.world.view_distance = view_distance;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = false;
    cfg.anticheat.enabled = false;
    // These visibility tests assert immediate full-radius chunk delivery (up to 441 chunks
    // at vd=10) within fixed 150-430ms drains; `max_chunks_per_tick` pacing is tested separately.
    cfg.performance.max_chunks_per_tick = 0;
    cfg
}

#[derive(Clone, Debug)]
struct SimChunk189 {
    primary_bit_mask: u16,
    data_len: usize,
    non_air_blocks: usize,
    entity_ids: HashSet<EntityId>,
}

#[derive(Clone, Debug)]
struct SimEntity189 {
    is_player: bool,
    player_uuid: Option<Uuid>,
    x_fp: i32,
    y_fp: i32,
    z_fp: i32,
    added_to_chunk: bool,
    chunk_x: i32,
    chunk_z: i32,
    dead_animation: bool,
}

impl SimEntity189 {
    fn current_chunk(&self) -> (i32, i32) {
        let bx = (self.x_fp as f64 / 32.0).floor() as i32;
        let bz = (self.z_fp as f64 / 32.0).floor() as i32;
        (bx >> 4, bz >> 4)
    }
}

/// Simulates Vanilla Minecraft 1.8.9 `NetHandlerPlayClient`, `ChunkProviderClient`,
/// `Chunk.entityLists`, `playerInfoMap`, and `RenderGlobal.renderEntities` visibility rules.
#[derive(Default, Debug)]
struct Vanilla189ClientSim {
    self_entity_id: Option<EntityId>,
    current_dimension: Dimension,
    player_pos: Location,
    loaded_chunks: HashMap<(i32, i32), SimChunk189>,
    /// Loaded TileEntities (`UpdateBlockEntity` action by position) cleared ONLY on dimension-changing `Respawn`/`JoinGame`.
    tile_entities: HashMap<BlockPos, u8>,
    /// Vanilla 1.8.9 `WorldClient.worldScoreboard` teams (preserved across `handleRespawn` via `setWorldScoreboard`).
    scoreboard_teams: HashMap<String, HashSet<String>>,
    /// Vanilla 1.8.9 `WorldClient.worldScoreboard` objectives (preserved across `handleRespawn`).
    scoreboard_objectives: HashSet<String>,
    /// Duplicate `TeamMode::Create` packets that would throw `IllegalArgumentException` in Vanilla 1.8.9!
    duplicate_team_creates: Vec<String>,
    /// Duplicate `ScoreboardObjectiveMode::Create` packets that would throw `IllegalArgumentException` in Vanilla 1.8.9!
    duplicate_objective_creates: Vec<String>,
    /// `TeamMode::AddPlayers` for a non-existent team.
    missing_team_updates: Vec<String>,
    player_info_map: HashSet<Uuid>,
    entities: HashMap<EntityId, SimEntity189>,
    /// Incremented whenever `ChunkData(ground_up=true, mask!=0)` overwrites an already-loaded
    /// chunk without prior unload / dimension-changing `Respawn` (the Vanilla 1.8.9 leak & orphan bug).
    in_place_overwrites: usize,
    /// `SpawnPlayer` UUIDs received when `playerInfoMap` did not yet contain them.
    spawn_without_tablist_errors: Vec<Uuid>,
    /// Entity updates (movement/metadata/equipment/animation) received for unknown entity IDs.
    unknown_entity_updates: Vec<EntityId>,
    /// Count of non-player spawns discarded because their chunk was not loaded (`EmptyChunk`).
    discarded_non_player_spawns: usize,
    /// Count of player spawns landing in an unloaded chunk (`EmptyChunk.addEntity` no-op).
    unloaded_chunk_player_spawns: usize,
    /// Count of entities unloaded by `Chunk.onChunkUnload` without prior `DestroyEntities`.
    entities_unloaded_by_chunk: usize,
}

impl Vanilla189ClientSim {
    fn new() -> Self {
        Self {
            current_dimension: Dimension::Overworld,
            ..Default::default()
        }
    }

    fn apply(&mut self, pkt: &PlayClientbound) {
        match pkt {
            PlayClientbound::JoinGame {
                entity_id,
                dimension,
                ..
            } => {
                self.self_entity_id = Some(*entity_id);
                self.current_dimension = *dimension;
                self.loaded_chunks.clear();
                self.tile_entities.clear();
                self.entities.clear();
            }
            PlayClientbound::Respawn { dimension, .. } => {
                // Vanilla 1.8.9 `NetHandlerPlayClient.handleRespawn` ONLY recreates `WorldClient`
                // + `RenderGlobal` (clearing loaded chunks, entities, and TileEntities while
                // preserving `worldScoreboard`) when `dimension != current_dimension`!
                if *dimension != self.current_dimension {
                    self.current_dimension = *dimension;
                    self.loaded_chunks.clear();
                    self.tile_entities.clear();
                    self.entities.clear();
                }
            }
            PlayClientbound::UpdateBlockEntity {
                location, action, ..
            } => {
                self.tile_entities.insert(*location, *action);
            }
            PlayClientbound::Teams { team_name, mode } => match mode {
                TeamMode::Create { players, .. } => {
                    if self.scoreboard_teams.contains_key(team_name) {
                        self.duplicate_team_creates.push(team_name.clone());
                    } else {
                        self.scoreboard_teams
                            .insert(team_name.clone(), players.iter().cloned().collect());
                    }
                }
                TeamMode::Remove => {
                    self.scoreboard_teams.remove(team_name);
                }
                TeamMode::AddPlayers(players) => {
                    if let Some(members) = self.scoreboard_teams.get_mut(team_name) {
                        members.extend(players.iter().cloned());
                    } else {
                        self.missing_team_updates.push(team_name.clone());
                    }
                }
                TeamMode::RemovePlayers(players) => {
                    if let Some(members) = self.scoreboard_teams.get_mut(team_name) {
                        for p in players {
                            members.remove(p);
                        }
                    }
                }
                TeamMode::UpdateInfo { .. } => {}
            },
            PlayClientbound::ScoreboardObjective { name, mode, .. } => match mode {
                ScoreboardObjectiveMode::Create => {
                    if !self.scoreboard_objectives.insert(name.clone()) {
                        self.duplicate_objective_creates.push(name.clone());
                    }
                }
                ScoreboardObjectiveMode::Remove => {
                    self.scoreboard_objectives.remove(name);
                }
                ScoreboardObjectiveMode::Update => {}
            },
            PlayClientbound::PlayerPositionAndLook {
                x,
                y,
                z,
                yaw,
                pitch,
                ..
            } => {
                self.player_pos = Location::new(*x, *y, *z, *yaw, *pitch, false);
            }
            PlayClientbound::ChunkData {
                chunk_x,
                chunk_z,
                ground_up_continuous,
                primary_bit_mask,
                data,
            } => {
                let key = (*chunk_x, *chunk_z);
                if *ground_up_continuous && *primary_bit_mask == 0 {
                    // Vanilla 1.8.9 `doPreChunk(x, z, false)` -> `Chunk.onChunkUnload()`
                    if let Some(old_chunk) = self.loaded_chunks.remove(&key) {
                        for eid in old_chunk.entity_ids {
                            self.entities.remove(&eid);
                            self.entities_unloaded_by_chunk += 1;
                        }
                    }
                    return;
                }

                let sec_count = primary_bit_mask.count_ones() as usize;
                let block_bytes = sec_count * 8192;
                let mut non_air_blocks = 0usize;
                if data.len() >= block_bytes {
                    for pair in data[..block_bytes].as_chunks::<2>().0 {
                        let raw = u16::from_le_bytes(*pair);
                        if (raw >> 4) != 0 {
                            non_air_blocks += 1;
                        }
                    }
                }

                if *ground_up_continuous && self.loaded_chunks.contains_key(&key) {
                    // Vanilla 1.8.9 `ChunkProviderClient.loadChunk` replaces `chunkMapping[key]`
                    // with a brand-new `Chunk` with EMPTY `entityLists` WITHOUT calling
                    // `oldChunk.onChunkUnload()`, orphaning any entities already in that chunk!
                    self.in_place_overwrites += 1;
                }

                self.loaded_chunks.insert(
                    key,
                    SimChunk189 {
                        primary_bit_mask: *primary_bit_mask,
                        data_len: data.len(),
                        non_air_blocks,
                        entity_ids: HashSet::new(),
                    },
                );
            }
            PlayClientbound::PlayerListItem(action) => match action {
                PlayerListAction::AddPlayer(entries) => {
                    for e in entries {
                        self.player_info_map.insert(e.profile.uuid);
                    }
                }
                PlayerListAction::RemovePlayer(uuids) => {
                    for u in uuids {
                        self.player_info_map.remove(u);
                    }
                }
                _ => {}
            },
            PlayClientbound::SpawnPlayer {
                entity_id,
                player_uuid,
                x,
                y,
                z,
                ..
            } => {
                if !self.player_info_map.contains(player_uuid) {
                    self.spawn_without_tablist_errors.push(*player_uuid);
                }
                let bx = (*x as f64 / 32.0).floor() as i32;
                let bz = (*z as f64 / 32.0).floor() as i32;
                let (cx, cz) = (bx >> 4, bz >> 4);
                let added = if let Some(chunk) = self.loaded_chunks.get_mut(&(cx, cz)) {
                    chunk.entity_ids.insert(*entity_id);
                    true
                } else {
                    self.unloaded_chunk_player_spawns += 1;
                    false
                };
                self.entities.insert(
                    *entity_id,
                    SimEntity189 {
                        is_player: true,
                        player_uuid: Some(*player_uuid),
                        x_fp: *x,
                        y_fp: *y,
                        z_fp: *z,
                        added_to_chunk: added,
                        chunk_x: cx,
                        chunk_z: cz,
                        dead_animation: false,
                    },
                );
            }
            PlayClientbound::SpawnMob {
                entity_id, x, y, z, ..
            }
            | PlayClientbound::SpawnObject {
                entity_id, x, y, z, ..
            } => {
                let bx = (*x as f64 / 32.0).floor() as i32;
                let bz = (*z as f64 / 32.0).floor() as i32;
                let (cx, cz) = (bx >> 4, bz >> 4);
                if let Some(chunk) = self.loaded_chunks.get_mut(&(cx, cz)) {
                    chunk.entity_ids.insert(*entity_id);
                    self.entities.insert(
                        *entity_id,
                        SimEntity189 {
                            is_player: false,
                            player_uuid: None,
                            x_fp: *x,
                            y_fp: *y,
                            z_fp: *z,
                            added_to_chunk: true,
                            chunk_x: cx,
                            chunk_z: cz,
                            dead_animation: false,
                        },
                    );
                } else {
                    // Vanilla 1.8.9 `WorldClient.tick()` removes non-players from `entitySpawnQueue`
                    // before calling `spawnEntityInWorld`, which returns `false` if `!isChunkLoaded`!
                    self.discarded_non_player_spawns += 1;
                }
            }
            PlayClientbound::DestroyEntities { entity_ids } => {
                for eid in entity_ids {
                    if let Some(ent) = self.entities.remove(eid) {
                        if let Some(chunk) =
                            self.loaded_chunks.get_mut(&(ent.chunk_x, ent.chunk_z))
                        {
                            chunk.entity_ids.remove(eid);
                        }
                    }
                }
            }
            PlayClientbound::EntityRelativeMove {
                entity_id,
                delta_x,
                delta_y,
                delta_z,
                ..
            }
            | PlayClientbound::EntityLookAndRelativeMove {
                entity_id,
                delta_x,
                delta_y,
                delta_z,
                ..
            } => {
                self.update_entity_pos(*entity_id, |e| {
                    e.x_fp += i32::from(*delta_x);
                    e.y_fp += i32::from(*delta_y);
                    e.z_fp += i32::from(*delta_z);
                });
            }
            PlayClientbound::EntityTeleport {
                entity_id, x, y, z, ..
            } => {
                self.update_entity_pos(*entity_id, |e| {
                    e.x_fp = *x;
                    e.y_fp = *y;
                    e.z_fp = *z;
                });
            }
            PlayClientbound::EntityLook { entity_id, .. }
            | PlayClientbound::EntityHeadLook { entity_id, .. }
            | PlayClientbound::EntityEquipment { entity_id, .. }
            | PlayClientbound::Animation { entity_id, .. }
            | PlayClientbound::EntityMetadata { entity_id, .. } => {
                if self.self_entity_id != Some(*entity_id)
                    && !self.entities.contains_key(entity_id)
                {
                    self.unknown_entity_updates.push(*entity_id);
                }
            }
            PlayClientbound::EntityStatus { entity_id, status } if *status == 3 => {
                if let Some(ent) = self.entities.get_mut(entity_id) {
                    ent.dead_animation = true;
                }
            }
            _ => {}
        }
    }

    fn update_entity_pos<F: FnOnce(&mut SimEntity189)>(&mut self, entity_id: EntityId, f: F) {
        let Some(ent) = self.entities.get_mut(&entity_id) else {
            if self.self_entity_id != Some(entity_id) {
                self.unknown_entity_updates.push(entity_id);
            }
            return;
        };
        let old_added = ent.added_to_chunk;
        let old_key = (ent.chunk_x, ent.chunk_z);
        f(ent);
        let new_key = ent.current_chunk();
        // Match Vanilla 1.8.9 `World.updateEntityWithOptionalForce`: ONLY migrates between
        // chunk entityLists if `!addedToChunk || newChunk != oldChunk`!
        if !old_added || new_key != old_key {
            if old_added {
                if let Some(old_chunk) = self.loaded_chunks.get_mut(&old_key) {
                    old_chunk.entity_ids.remove(&entity_id);
                }
            }
            if let Some(new_chunk) = self.loaded_chunks.get_mut(&new_key) {
                new_chunk.entity_ids.insert(entity_id);
                ent.added_to_chunk = true;
                ent.chunk_x = new_key.0;
                ent.chunk_z = new_key.1;
            } else {
                ent.added_to_chunk = false;
            }
        }
    }

    fn apply_all(&mut self, pkts: &[PlayClientbound]) {
        for p in pkts {
            self.apply(p);
        }
    }

    fn is_chunk_loaded(&self, cx: i32, cz: i32) -> bool {
        self.loaded_chunks.contains_key(&(cx, cz))
    }

    /// Exact Vanilla 1.8.9 `RenderGlobal.renderEntities` visibility check for another player.
    fn is_player_rendered_visible(&self, eid: EntityId) -> bool {
        let Some(ent) = self.entities.get(&eid) else {
            return false;
        };
        if !ent.is_player || ent.dead_animation || !ent.added_to_chunk {
            return false;
        }
        let Some(uuid) = ent.player_uuid else {
            return false;
        };
        if !self.player_info_map.contains(&uuid) {
            return false;
        }
        let key = ent.current_chunk();
        self.loaded_chunks
            .get(&key)
            .is_some_and(|chunk| chunk.entity_ids.contains(&eid))
    }

    fn is_entity_rendered_visible(&self, eid: EntityId) -> bool {
        let Some(ent) = self.entities.get(&eid) else {
            return false;
        };
        if !ent.added_to_chunk {
            return false;
        }
        let key = ent.current_chunk();
        self.loaded_chunks
            .get(&key)
            .is_some_and(|chunk| chunk.entity_ids.contains(&eid))
    }

    fn assert_all_chunks_loaded_around(&self, center: ChunkPos, radius: i32, ctx: &str) {
        let mut missing = Vec::new();
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                let cx = center.x + dx;
                let cz = center.z + dz;
                if !self.is_chunk_loaded(cx, cz) {
                    missing.push((cx, cz));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "{ctx}: missing {} chunks around ({}, {}) r={radius}: {:?}",
            missing.len(),
            center.x,
            center.z,
            &missing[..missing.len().min(16)]
        );
    }
}

async fn login_and_sim(
    addr: std::net::SocketAddr,
    name: &str,
) -> Result<(MockMcClient, Vanilla189ClientSim)> {
    let mut client = MockMcClient::connect_and_login(addr, name).await?;
    let mut sim = Vanilla189ClientSim::new();
    let (_, initial_pkts) = client
        .recv_until(Duration::from_secs(10), true, |pkt| {
            matches!(pkt, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
        })
        .await?;
    sim.apply_all(&initial_pkts);
    let follow = client.collect_for(Duration::from_millis(180), true).await?;
    sim.apply_all(&follow);
    Ok((client, sim))
}

async fn drain_into_sim(
    client: &mut MockMcClient,
    sim: &mut Vanilla189ClientSim,
    ms: u64,
) -> Result<Vec<PlayClientbound>> {
    let pkts = client.collect_for(Duration::from_millis(ms), true).await?;
    sim.apply_all(&pkts);
    Ok(pkts)
}

fn start_server(cfg: ServerConfig) -> RunningServer {
    ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .build()
        .expect("build server")
        .start()
        .expect("start server")
}

/// 1. Production-style `bw_lobby` (`lobby_world = Some("bw_lobby")`, `level_type = "flat"`,
///    `view_distance = 10`) must load all 441 chunks cleanly on 1.8.9, keep surrounding chunks
///    void (NOT superflat bedrock/dirt/grass!), and render concurrent joining players visibly.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_bw_lobby_production_config_void_surrounding_chunks_and_player_visibility()
-> Result<()> {
    let repo = repo_root();
    let mut cfg = base_189_config(10);
    cfg.world.level_name = "world".to_string();
    cfg.world.level_type = "flat".to_string();
    cfg.world.lobby_world = Some("bw_lobby".to_string());
    cfg.world.maps_dir = repo.join("maps").to_string_lossy().into_owned();

    let mut lobby_cfg = LobbyConfig::load_or_default(&repo.join("config/lobby.toml"))?;
    lobby_cfg.world_dir = repo.join("maps/bw_lobby").to_string_lossy().into_owned();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = repo.join("maps/bedwars_lobby").to_string_lossy().into_owned();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = repo.join("maps/duels_lobby").to_string_lossy().into_owned();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = repo.join("maps/skywars_lobby").to_string_lossy().into_owned();
    }

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(LobbyPlugin::with_config(lobby_cfg)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c_a, mut sim_a) = login_and_sim(addr, "Lobby189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Lobby189B").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 250).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 250).await?;

    let snap_a = handle.get_player_by_name("Lobby189A").expect("A online");
    let snap_b = handle.get_player_by_name("Lobby189B").expect("B online");
    assert_eq!(snap_a.world, "bw_lobby");
    assert_eq!(snap_b.world, "bw_lobby");

    // All 441 chunks (-10..=10, -10..=10) loaded on both 1.8.9 clients!
    sim_a.assert_all_chunks_loaded_around(ChunkPos::new(0, 0), 10, "Lobby189A initial");
    sim_b.assert_all_chunks_loaded_around(ChunkPos::new(0, 0), 10, "Lobby189B initial");
    assert_eq!(sim_a.in_place_overwrites, 0, "no in-place overwrites on join");
    assert_eq!(sim_b.in_place_overwrites, 0, "no in-place overwrites on join");
    assert!(sim_a.spawn_without_tablist_errors.is_empty());
    assert!(sim_b.spawn_without_tablist_errors.is_empty());

    // Center lobby chunk (0, 0) has real lobby blocks; surrounding chunks outside [-3..=2, -3..=2]
    // MUST be void (0 non-air blocks), NOT FlatGenerator superflat terrain!
    assert!(
        sim_a.loaded_chunks[&(0, 0)].non_air_blocks > 0,
        "bw_lobby center chunk (0, 0) must contain lobby terrain blocks"
    );
    for &(cx, cz) in &[(5, 5), (-8, -8), (9, -9), (-10, 0)] {
        let ch = &sim_a.loaded_chunks[&(cx, cz)];
        assert_eq!(
            ch.non_air_blocks, 0,
            "bw_lobby outer chunk ({cx}, {cz}) must be VOID (0 non-air blocks), not FlatGenerator terrain!"
        );
        assert_eq!(
            ch.primary_bit_mask, 0x0001,
            "1.8.9 empty void chunk ({cx}, {cz}) must use synthesized section 0 (0x0001)"
        );
    }

    // Both players stand in chunk (0, 0) and MUST render visibly to each other!
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "Lobby189A must see Lobby189B in bw_lobby chunk (0, 0)"
    );
    assert!(
        sim_b.is_player_rendered_visible(snap_a.entity_id),
        "Lobby189B must see Lobby189A in bw_lobby chunk (0, 0)"
    );

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 2. Same-dimension Overworld -> Overworld world transfers (`bw_lobby` <-> `arena_sunspire`
///    <-> `arena_jade_pagoda`) MUST unload old chunks BEFORE sending new chunks (0 in-place
///    overwrites, 0 orphaned entities) and render players visibly in overlapping chunk (0, 0).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_same_dimension_world_transfers_unload_before_load_and_preserve_visibility()
-> Result<()> {
    let repo = repo_root();
    let cfg = base_189_config(4);
    let server = start_server(cfg);
    let addr = server.local_addr();
    let handle = server.server_handle();

    handle.load_world_readonly("arena_sunspire", &repo.join("maps/arenas/sunspire"), "empty")?;
    handle.load_world_readonly("arena_jade_pagoda", &repo.join("maps/arenas/jade_pagoda"), "empty")?;

    let (mut c_a, mut sim_a) = login_and_sim(addr, "Xfer189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Xfer189B").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    let snap_a = handle.get_player_by_name("Xfer189A").expect("A");
    let snap_b = handle.get_player_by_name("Xfer189B").expect("B");

    let hops = [
        ("arena_sunspire", Location::new(0.5, 140.0, 0.5, 0.0, 0.0, false)),
        ("arena_jade_pagoda", Location::new(0.5, 148.0, 0.5, 0.0, 0.0, false)),
        ("world", Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true)),
        ("arena_sunspire", Location::new(16.5, 70.0, -16.5, 90.0, 0.0, false)),
    ];

    for (world_name, loc) in hops {
        assert!(handle.transfer_player_world(snap_a.uuid, world_name, loc));
        assert!(handle.transfer_player_world(snap_b.uuid, world_name, loc));
        drain_into_sim(&mut c_a, &mut sim_a, 250).await?;
        drain_into_sim(&mut c_b, &mut sim_b, 250).await?;

        let cpos = loc.chunk_pos();
        sim_a.assert_all_chunks_loaded_around(cpos, 4, &format!("A in {world_name}"));
        sim_b.assert_all_chunks_loaded_around(cpos, 4, &format!("B in {world_name}"));
        assert_eq!(
            sim_a.in_place_overwrites, 0,
            "1.8.9 same-dimension transfer to {world_name} must unload old chunks BEFORE loading new chunks (A)"
        );
        assert_eq!(
            sim_b.in_place_overwrites, 0,
            "1.8.9 same-dimension transfer to {world_name} must unload old chunks BEFORE loading new chunks (B)"
        );
        assert!(
            sim_a.is_player_rendered_visible(snap_b.entity_id),
            "A must see B inside chunk ({}, {}) after transferring to {world_name}",
            cpos.x,
            cpos.z
        );
        assert!(
            sim_b.is_player_rendered_visible(snap_a.entity_id),
            "B must see A inside chunk ({}, {}) after transferring to {world_name}",
            cpos.x,
            cpos.z
        );
    }

    assert!(sim_a.spawn_without_tablist_errors.is_empty());
    assert!(sim_b.spawn_without_tablist_errors.is_empty());
    assert_eq!(sim_a.unloaded_chunk_player_spawns, 0);
    assert_eq!(sim_b.unloaded_chunk_player_spawns, 0);

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 3. Walking/teleporting away unloads chunks (with `DestroyEntities` BEFORE `ChunkData(mask=0)`),
///    and returning reloads those chunks AND re-spawns both players and world entities AFTER
///    the chunk loads (including at negative chunk coordinates!).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_chunk_unload_reload_and_cross_chunk_entity_revisibility() -> Result<()> {
    let server = start_server(base_189_config(2));
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c_a, mut sim_a) = login_and_sim(addr, "Track189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Track189B").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    let snap_a = handle.get_player_by_name("Track189A").expect("A");
    let snap_b = handle.get_player_by_name("Track189B").expect("B");

    // Spawn a hologram in negative chunk (-5, -5) (outside A's initial view_distance=2)
    let neg_loc = Location::new(-72.5, 5.0, -72.5, 0.0, 0.0, true); // chunk (-5, -5)
    let holo_ids = handle.spawn_hologram(HologramSpec {
        id: "neg_chunk_holo".to_string(),
        world: "world".to_string(),
        location: neg_loc,
        lines: vec!["§eNegativeChunkHolo".to_string()],
    });
    let holo_eid = holo_ids[0];
    // Teleport B to (-5, -5) while A is still at (0, 0) -> A must NOT get unloaded-chunk spawns!
    handle.teleport_player(snap_b.uuid, neg_loc)?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    assert_eq!(
        sim_a.discarded_non_player_spawns, 0,
        "hologram in unloaded chunk (-5, -5) must NOT be prematurely spawned to A"
    );
    assert!(
        !sim_a.is_player_rendered_visible(snap_b.entity_id),
        "B in unloaded chunk (-5, -5) must be cleanly despawned on A"
    );
    assert_eq!(
        sim_a.entities_unloaded_by_chunk, 0,
        "DestroyEntities must precede ChunkData(mask=0) unloads"
    );

    // Now move A to (-5, -5) right next to B and the hologram -> chunk loads, then BOTH spawn!
    handle.teleport_player(snap_a.uuid, Location::new(-71.5, 5.0, -72.5, 0.0, 0.0, true))?;
    drain_into_sim(&mut c_a, &mut sim_a, 200).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 200).await?;

    sim_a.assert_all_chunks_loaded_around(ChunkPos::new(-5, -5), 2, "A at (-5, -5)");
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "A standing inside chunk (-5, -5) MUST see B!"
    );
    assert!(
        sim_b.is_player_rendered_visible(snap_a.entity_id),
        "B standing inside chunk (-5, -5) MUST see A!"
    );
    assert!(
        sim_a.is_entity_rendered_visible(holo_eid),
        "Hologram in chunk (-5, -5) MUST be visible to A after chunk loads!"
    );

    // Walk A away to chunk (5, 5) (unloads (-5, -5)), then walk back to (-5, -5) again!
    handle.teleport_player(snap_a.uuid, Location::new(88.5, 5.0, 88.5, 0.0, 0.0, true))?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    assert!(!sim_a.is_chunk_loaded(-5, -5));
    assert!(!sim_a.is_player_rendered_visible(snap_b.entity_id));
    assert_eq!(
        sim_a.entities_unloaded_by_chunk, 0,
        "DestroyEntities must always precede ChunkData(mask=0)"
    );

    handle.teleport_player(snap_a.uuid, Location::new(-71.5, 5.0, -72.5, 0.0, 0.0, true))?;
    drain_into_sim(&mut c_a, &mut sim_a, 200).await?;
    assert!(sim_a.is_chunk_loaded(-5, -5));
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "B MUST re-appear to A after chunk (-5, -5) unloads and reloads!"
    );
    assert!(
        sim_a.is_entity_rendered_visible(holo_eid),
        "Hologram MUST re-appear to A after chunk (-5, -5) unloads and reloads!"
    );
    assert_eq!(sim_a.unloaded_chunk_player_spawns, 0);
    assert_eq!(sim_a.discarded_non_player_spawns, 0);

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 4. Rapid `ClientSettings` render-distance changes within 500ms (e.g. 6 -> 2 -> 6) must NOT
///    drop the outer chunk stream; the coalesced tick-loop resync must load outer chunks AND
///    make players inside those outer chunks visible without requiring movement.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_rapid_client_settings_view_distance_burst_never_drops_chunks() -> Result<()> {
    let server = start_server(base_189_config(6));
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c_a, mut sim_a) = login_and_sim(addr, "Vd189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Vd189B").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    let snap_b = handle.get_player_by_name("Vd189B").expect("B");
    // Place B in outer chunk (5, 0) (visible at vd=6, unloaded at vd=2)
    handle.teleport_player(snap_b.uuid, Location::new(84.5, 4.0, 4.5, 0.0, 0.0, true))?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    assert!(sim_a.is_chunk_loaded(5, 0));
    assert!(sim_a.is_player_rendered_visible(snap_b.entity_id));

    // Rapid 1.8.9 Video Settings slider burst: vd=2 immediately followed (< 30ms) by vd=6!
    c_a.send_client_settings("zh_CN", 2, 0, true, 0x7F).await?;
    tokio::time::sleep(Duration::from_millis(25)).await;
    c_a.send_client_settings("zh_CN", 6, 0, true, 0x7F).await?;

    // Wait past the 500ms cooldown WITHOUT moving A at all!
    drain_into_sim(&mut c_a, &mut sim_a, 850).await?;

    sim_a.assert_all_chunks_loaded_around(ChunkPos::new(0, 0), 6, "after rapid 6->2->6 ClientSettings");
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "B in outer chunk (5, 0) must become visible again after coalesced ClientSettings resync"
    );

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 5. Concurrent movement chunk-crossing racing against server `teleport_player` &
///    `transfer_player_world` must NEVER leave destination chunks unloaded or players invisible.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_concurrent_movement_and_world_transfer_race_stress() -> Result<()> {
    let server = start_server(base_189_config(3));
    let addr = server.local_addr();
    let handle = server.server_handle();
    handle.load_world("race_world_2", std::path::Path::new("nonexistent_race_w2"), "flat")?;

    let (mut c_a, mut sim_a) = login_and_sim(addr, "Race189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Race189B").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    let snap_a = handle.get_player_by_name("Race189A").expect("A");
    let snap_b = handle.get_player_by_name("Race189B").expect("B");
    let final_loc = Location::new(40.5, 4.0, -40.5, 0.0, 0.0, true); // chunk (2, -3)
    assert!(handle.transfer_player_world(snap_b.uuid, "race_world_2", final_loc));
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    // Concurrently fire chunk-crossing movement packets from A while another task teleports
    // and transfers A across worlds!
    let h_bg = std::sync::Arc::clone(&handle);
    let ua = snap_a.uuid;
    let bg_task = tokio::spawn(async move {
        for i in 0..8 {
            tokio::time::sleep(Duration::from_millis(12)).await;
            if i % 2 == 0 {
                let _ = h_bg.teleport_player(
                    ua,
                    Location::new((i as f64) * 20.0 + 0.5, 4.0, 0.5, 0.0, 0.0, true),
                );
            } else {
                let target_w = if i == 7 { "race_world_2" } else { "world" };
                let target_loc = if i == 7 {
                    final_loc
                } else {
                    Location::new(-32.5, 4.0, 32.5, 0.0, 0.0, true)
                };
                h_bg.transfer_player_world(ua, target_w, target_loc);
            }
        }
    });

    for step in 0..16 {
        let x = (step as f64) * 16.5;
        c_a.send_position(x, 4.0, 0.5, true).await?;
        tokio::time::sleep(Duration::from_millis(7)).await;
    }
    bg_task.await?;

    // Final deterministic landing at final_loc in race_world_2
    assert!(handle.transfer_player_world(snap_a.uuid, "race_world_2", final_loc));
    drain_into_sim(&mut c_a, &mut sim_a, 400).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 300).await?;

    let expected_center = final_loc.chunk_pos();
    sim_a.assert_all_chunks_loaded_around(expected_center, 3, "A after concurrent stress");
    assert_eq!(
        sim_a.in_place_overwrites, 0,
        "concurrent chunk streaming must never cause in-place chunk overwrites"
    );
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "A must see B inside chunk ({}, {}) after concurrent race stress",
        expected_center.x,
        expected_center.z
    );
    assert!(
        sim_b.is_player_rendered_visible(snap_a.entity_id),
        "B must see A inside chunk ({}, {}) after concurrent race stress",
        expected_center.x,
        expected_center.z
    );

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 6. Same-world death & respawn (both instant damage respawn AND `PerformRespawn`) must
///    re-spawn the player cleanly to 1.8.9 viewers (never stuck in `dead_animation`), and
///    `set_player_hidden` must stop ALL entity movement/metadata/equipment packet leaks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_same_world_death_respawn_and_hidden_player_isolation() -> Result<()> {
    let server = start_server(base_189_config(2));
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c_a, mut sim_a) = login_and_sim(addr, "Life189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Life189B").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    let snap_a = handle.get_player_by_name("Life189A").expect("A");
    let snap_b = handle.get_player_by_name("Life189B").expect("B");
    assert!(sim_a.is_player_rendered_visible(snap_b.entity_id));

    // 6A. Instant server-side lethal damage respawn in same world
    handle.damage_player(snap_b.uuid, 100.0, Some(snap_a.uuid), DamageCause::Melee);
    drain_into_sim(&mut c_a, &mut sim_a, 200).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 200).await?;
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "A must see B alive (dead_animation == false) after instant same-world death/respawn!"
    );

    // 6B. Client death-screen PerformRespawn in same world
    handle.set_health(snap_b.uuid, 0.0, 20);
    drain_into_sim(&mut c_b, &mut sim_b, 100).await?;
    c_b.send_client_status(ClientStatusAction::PerformRespawn).await?;
    drain_into_sim(&mut c_a, &mut sim_a, 250).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 250).await?;

    assert_eq!(
        sim_b.in_place_overwrites, 0,
        "1.8.9 same-world PerformRespawn must unload old chunks before reloading"
    );
    sim_b.assert_all_chunks_loaded_around(ChunkPos::new(0, 0), 2, "B after PerformRespawn");
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "A must see B alive after same-world PerformRespawn!"
    );
    assert!(
        sim_b.is_player_rendered_visible(snap_a.entity_id),
        "B must see A after same-world PerformRespawn!"
    );

    // 6C. Hidden player isolation: ZERO entity update packets leaked to hiding viewer!
    sim_a.unknown_entity_updates.clear();
    assert!(handle.set_player_hidden(snap_a.uuid, snap_b.uuid, true));
    drain_into_sim(&mut c_a, &mut sim_a, 100).await?;
    assert!(!sim_a.is_player_rendered_visible(snap_b.entity_id));

    c_b.send_position_and_look(3.5, 4.0, 2.5, 45.0, 10.0, true).await?;
    c_b.send_animation().await?;
    c_b.send_held_item_change(2).await?;
    handle.set_health(snap_b.uuid, 15.0, 18);
    drain_into_sim(&mut c_a, &mut sim_a, 180).await?;

    assert!(
        sim_a.unknown_entity_updates.is_empty(),
        "hidden player B must leak ZERO movement/animation/equipment/metadata packets to A, got {:?}",
        sim_a.unknown_entity_updates
    );

    // Unhiding B re-spawns B visibly to A!
    assert!(handle.set_player_hidden(snap_a.uuid, snap_b.uuid, false));
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "B must become visible again to A when unhidden"
    );

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 7. Corrupt `.mca` chunk on disk must log & fall back to a valid synthesized 1.8.9 empty chunk
///    (`0x0001`) instead of silently skipping the chunk and leaving an `EmptyChunk` hole that
///    hides players standing inside it!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_corrupt_mca_chunk_falls_back_to_valid_loaded_empty_chunk() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let world_dir = tmp.path().join("corrupt_world");
    let region_dir = world_dir.join("region");
    std::fs::create_dir_all(&region_dir)?;

    // Craft a region file `r.0.0.mca` where chunk (1, 0) (slot index 1) points to a corrupt sector!
    let mut raw = vec![0u8; 4096 * 3];
    // Slot 1 (chunk x=1, z=0) -> sector 2, count 1
    raw[4..8].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
    // Sector 2: claim length = 32 bytes, compression type = 2 (zlib), followed by garbage bytes
    raw[8192..8196].copy_from_slice(&32u32.to_be_bytes());
    raw[8196] = 2;
    for b in &mut raw[8197..8224] {
        *b = 0xDE;
    }
    std::fs::write(region_dir.join("r.0.0.mca"), &raw)?;

    let mut cfg = base_189_config(2);
    cfg.world.level_name = "corrupt_world".to_string();

    let server = ServerBuilder::new(cfg)
        .with_world_dir(&world_dir)
        .without_dynamic_plugins()
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let (mut c_a, mut sim_a) = login_and_sim(addr, "CorruptA").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "CorruptB").await?;
    drain_into_sim(&mut c_a, &mut sim_a, 150).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 150).await?;

    let snap_b = handle.get_player_by_name("CorruptB").expect("B");
    // Move B right into the corrupt chunk (1, 0)
    handle.teleport_player(snap_b.uuid, Location::new(20.5, 5.0, 4.5, 0.0, 0.0, true))?;
    drain_into_sim(&mut c_a, &mut sim_a, 200).await?;
    drain_into_sim(&mut c_b, &mut sim_b, 200).await?;

    // Chunk (1, 0) MUST STILL be loaded as a valid 1.8.9 fallback empty chunk (0x0001),
    // and B standing inside chunk (1, 0) MUST be visible!
    assert!(
        sim_a.is_chunk_loaded(1, 0),
        "corrupt .mca chunk (1, 0) must fall back to a loaded valid empty chunk, not an unloaded hole"
    );
    assert_eq!(sim_a.loaded_chunks[&(1, 0)].primary_bit_mask, 0x0001);
    assert_eq!(sim_a.loaded_chunks[&(1, 0)].data_len, 12_544);
    assert!(
        sim_a.is_player_rendered_visible(snap_b.entity_id),
        "B standing inside fallback chunk (1, 0) MUST still be rendered visibly to A!"
    );

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

/// 8. Regression test for the 1.8.9 mid-air floating banner leak across `bw_lobby` -> BedWars
///    arena (`sunspire`) transfers:
///    - Real rebuilt `maps/bw_lobby/` contains 21 `STANDING_BANNER` TileEntities (`action = 6`),
///      while `maps/arenas/sunspire/` contains 0 banners.
///    - Transferring a 1.8.9 (`protocol 47`) client between distinct same-dimension Overworld
///      worlds MUST emit cross-dimension `Respawn(Nether) -> Respawn(Overworld)` to force
///      `Minecraft.loadWorld(new WorldClient(...))` + `RenderGlobal.setWorldAndLoadRenderers`,
///      eliminating ghost `TileEntityBanner` / TESR leaks, skipping redundant `0x21(mask=0)`
///      unloads, resending ALL wiped `EntityPlayerSP` state packets, preserving `_a05777mc_npcs`
///      and sidebar scoreboard with zero duplicate `Create` crashes, spawning arena NPCs cleanly
///      on match start, and producing **0.0 VL** from Anticheat!
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn legacy_1_8_9_bw_lobby_to_bedwars_arena_no_floating_banner_leak_e2e() -> Result<()> {
    let repo = repo_root();
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let plugins_dir = root.join("plugins");
    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&data_dir)?;

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let abs_lobby = repo.join("maps/bw_lobby").display().to_string();
    let abs_bw_lobby = repo.join("maps/bedwars_lobby").display().to_string();
    let abs_duels_lobby = repo.join("maps/duels_lobby").display().to_string();
    let abs_sw_lobby = repo.join("maps/skywars_lobby").display().to_string();
    let rewritten_lobby = lobby_raw
        .replace(
            "world_dir = \"maps/bw_lobby\"",
            &format!("world_dir = \"{abs_lobby}\""),
        )
        .replace(
            "world_dir = \"maps/bedwars_lobby\"",
            &format!("world_dir = \"{abs_bw_lobby}\""),
        )
        .replace(
            "world_dir = \"maps/duels_lobby\"",
            &format!("world_dir = \"{abs_duels_lobby}\""),
        )
        .replace(
            "world_dir = \"maps/skywars_lobby\"",
            &format!("world_dir = \"{abs_sw_lobby}\""),
        );
    if !rewritten_lobby.contains(&abs_lobby)
        || !rewritten_lobby.contains(&abs_bw_lobby)
        || !rewritten_lobby.contains(&abs_duels_lobby)
        || !rewritten_lobby.contains(&abs_sw_lobby)
    {
        bail!("failed to rewrite 4-tier lobby world_dir paths in config/lobby.toml");
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, rewritten_lobby)?;

    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", data_dir.join("bedwars_stats.json").display()),
        );
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    let sunspire_raw = std::fs::read_to_string(repo.join("config/bedwars/arenas/sunspire.toml"))?;
    let abs_sunspire = repo.join("maps/arenas/sunspire").display().to_string();
    let rewritten_sunspire = sunspire_raw.replace(
        "world_dir = \"maps/arenas/sunspire\"",
        &format!("world_dir = \"{abs_sunspire}\""),
    );
    std::fs::write(arenas_dir.join("sunspire.toml"), &rewritten_sunspire)?;
    let sunspire_cfg: ArenaConfig = toml::from_str(&rewritten_sunspire)?;

    // view_distance = 6 covers bw_lobby banner chunks (-2..=2, -4..=1) completely
    let mut cfg = base_189_config(6);
    cfg.world.level_name = "world".to_string();
    cfg.world.lobby_world = Some("bw_lobby".to_string());
    cfg.world.maps_dir = repo.join("maps").display().to_string();
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat = AnticheatConfig::default();
    assert!(cfg.anticheat.enabled, "anticheat must be active during transfer audit");

    let server = ServerBuilder::new(cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(BedwarsPlugin::with_config_root(root.clone())))
        .with_plugin(Box::new(LobbyPlugin::with_config_path(lobby_toml)))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    type ViolationLog = Arc<Mutex<Vec<(Uuid, String, f64, String)>>>;
    let violations: ViolationLog = Arc::new(Mutex::new(Vec::new()));
    {
        let viols = Arc::clone(&violations);
        server.plugin_events().register::<AnticheatViolationEvent, _>(
            "banner-leak-ac-audit",
            EventPriority::Monitor,
            move |ev| {
                viols
                    .lock()
                    .unwrap()
                    .push((ev.uuid, ev.check_name.clone(), ev.vl, ev.detail.clone()));
            },
        );
    }

    // 1. Connect two non-OP 1.8.9 clients directly into real rebuilt `bw_lobby`
    let (mut c_a, mut sim_a) = login_and_sim(addr, "Banner189A").await?;
    let (mut c_b, mut sim_b) = login_and_sim(addr, "Banner189B").await?;
    let _ = drain_into_sim(&mut c_a, &mut sim_a, 450).await?;
    let _ = drain_into_sim(&mut c_b, &mut sim_b, 350).await?;

    let snap_a = handle.get_player_by_name("Banner189A").expect("A online");
    let snap_b = handle.get_player_by_name("Banner189B").expect("B online");
    assert_eq!(snap_a.world, "bw_lobby");
    assert_eq!(snap_b.world, "bw_lobby");

    // Confirm `bw_lobby` delivered ALL 21 standing Banner TileEntities (`action = 6`)
    let lobby_banner_count = sim_a.tile_entities.values().filter(|&&a| a == 6).count();
    assert_eq!(
        lobby_banner_count, 21,
        "rebuilt bw_lobby must deliver all 21 Banner UpdateBlockEntity (action=6) packets to 1.8.9"
    );
    assert!(
        sim_a.scoreboard_teams.contains_key("_a05777mc_npcs"),
        "_a05777mc_npcs team (TeamMode::Create) must be created in bw_lobby"
    );
    assert!(
        !sim_a.scoreboard_teams["_a05777mc_npcs"].is_empty(),
        "bw_lobby NPCs must be members of _a05777mc_npcs"
    );
    assert!(
        sim_a.scoreboard_objectives.contains("a05777mc_sb"),
        "bw_lobby sidebar scoreboard must be active"
    );

    // Set non-zero held hotbar slot so post-Respawn resync is strictly verified
    c_a.send_held_item_change(2).await?;
    c_a.send_position_and_look(0.5, 65.0, 0.5, 180.0, 0.0, true)
        .await?;
    let _ = drain_into_sim(&mut c_a, &mut sim_a, 150).await?;

    // 2. Transfer both 1.8.9 players from `bw_lobby` (Overworld) -> `arena_sunspire` (Overworld)
    bw_api.join_arena(snap_a.uuid, "sunspire")?;
    bw_api.join_arena(snap_b.uuid, "sunspire")?;

    let (xfer_pos, mut xfer_pkts) = c_a
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { y, .. }
                    if (*y - sunspire_cfg.waiting_lobby.y).abs() < 1.0
            )
            .then(|| pkt.clone())
        })
        .await?;
    xfer_pkts.push(xfer_pos);
    xfer_pkts.extend(c_a.collect_for(Duration::from_millis(350), true).await?);
    sim_a.apply_all(&xfer_pkts);
    let _ = drain_into_sim(&mut c_b, &mut sim_b, 400).await?;

    // 2A. Exact cross-dimension Respawn(Nether) -> Respawn(Overworld) bounce!
    let xfer_respawns: Vec<Dimension> = xfer_pkts
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
            _ => None,
        })
        .collect();
    assert_eq!(
        xfer_respawns,
        vec![Dimension::Nether, Dimension::Overworld],
        "1.8.9 bw_lobby -> arena_sunspire transfer MUST emit cross-dimension Respawn(Nether) -> Respawn(Overworld)"
    );
    assert!(
        !xfer_pkts.iter().any(|p| matches!(
            p,
            PlayClientbound::ChunkData {
                ground_up_continuous: true,
                primary_bit_mask: 0,
                ..
            }
        )),
        "client_clears_world == true must skip redundant 0x21(mask=0) unload flood"
    );

    // 2B. ZERO bw_lobby Banner UpdateBlockEntity (action = 6) packets after Respawn,
    //     and ZERO banners left in `sim_a.tile_entities`!
    let second_respawn_idx = xfer_pkts
        .iter()
        .rposition(|p| matches!(p, PlayClientbound::Respawn { .. }))
        .expect("second respawn index");
    let post_respawn = &xfer_pkts[(second_respawn_idx + 1)..];
    let leaked_banners_after_respawn = post_respawn
        .iter()
        .filter(|p| matches!(p, PlayClientbound::UpdateBlockEntity { action: 6, .. }))
        .count();
    assert_eq!(
        leaked_banners_after_respawn, 0,
        "ZERO Banner UpdateBlockEntity (action=6) packets may arrive after Respawn in sunspire"
    );
    assert_eq!(
        sim_a.tile_entities.values().filter(|&&a| a == 6).count(),
        0,
        "WorldClient reset must leave 0 bw_lobby banners in arena_sunspire"
    );

    // 2C. ALL wiped EntityPlayerSP / WorldClient state packets MUST arrive after the second Respawn!
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::ServerDifficulty { .. })),
        "missing ServerDifficulty after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::SpawnPosition { .. })),
        "missing SpawnPosition after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerAbilities(_))),
        "missing PlayerAbilities after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::UpdateHealth { .. })),
        "missing UpdateHealth after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::SetExperience { .. })),
        "missing SetExperience restoration after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::HeldItemChange { slot: 2 })),
        "missing HeldItemChange(2) restoration after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::TimeUpdate { .. })),
        "missing TimeUpdate after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::WindowItems { window_id: 0, .. })),
        "missing WindowItems(0) full inventory restoration after Respawn"
    );
    assert!(
        post_respawn.iter().any(|p| matches!(
            p,
            PlayClientbound::EntityMetadata { entity_id, .. } if *entity_id == snap_a.entity_id
        )),
        "missing self EntityMetadata restoration after Respawn"
    );
    assert!(
        post_respawn
            .iter()
            .any(|p| matches!(p, PlayClientbound::PlayerPositionAndLook { .. })),
        "missing PlayerPositionAndLook after Respawn"
    );
    sim_a.assert_all_chunks_loaded_around(
        sunspire_cfg.waiting_lobby.to_location().chunk_pos(),
        6,
        "Banner189A in sunspire waiting lobby",
    );
    assert_eq!(sim_a.in_place_overwrites, 0);
    assert!(
        sim_a.scoreboard_teams["_a05777mc_npcs"].is_empty(),
        "old bw_lobby NPCs must be removed from _a05777mc_npcs on transfer"
    );

    // Confirm waiting lobby teleport & stand cleanly for several ticks (anticheat live!)
    let wl = &sunspire_cfg.waiting_lobby;
    c_a.send_position_and_look(wl.x, wl.y, wl.z, wl.yaw, wl.pitch, true)
        .await?;
    for _ in 0..8 {
        let _ = drain_into_sim(&mut c_a, &mut sim_a, 52).await?;
        c_a.send_player_on_ground(true).await?;
    }

    // 3. Force-start BedWars match -> verify arena Shop & Team Upgrades NPCs spawn visibly,
    //    join `_a05777mc_npcs` cleanly, BedWars sidebar is active, and 0 banners leak!
    bw_api.force_start("sunspire")?;
    let (start_pos, mut start_pkts) = c_a
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { y, .. } if (*y - 65.0).abs() < 1.5
            )
            .then(|| pkt.clone())
        })
        .await?;
    start_pkts.push(start_pos);
    start_pkts.extend(c_a.collect_for(Duration::from_millis(450), true).await?);
    sim_a.apply_all(&start_pkts);

    let spawn_loc = sim_a.player_pos;
    c_a.send_position_and_look(
        spawn_loc.x,
        spawn_loc.y,
        spawn_loc.z,
        spawn_loc.yaw,
        spawn_loc.pitch,
        true,
    )
    .await?;
    for _ in 0..10 {
        let _ = drain_into_sim(&mut c_a, &mut sim_a, 52).await?;
        c_a.send_player_on_ground(true).await?;
    }

    assert_eq!(
        sim_a.tile_entities.values().filter(|&&a| a == 6).count(),
        0,
        "arena_sunspire must still have 0 banners after match start"
    );
    let arena_npc_members = &sim_a.scoreboard_teams["_a05777mc_npcs"];
    assert!(
        arena_npc_members.len() >= 2,
        "expected >= 2 arena NPCs (Item Shop + Team Upgrades) in _a05777mc_npcs, got {:?}",
        arena_npc_members
    );
    let visible_arena_npcs = sim_a
        .entities
        .iter()
        .filter(|(&eid, ent)| {
            ent.is_player
                && eid != snap_b.entity_id
                && sim_a.is_player_rendered_visible(eid)
                && arena_npc_members.contains(&format!("NPC_{}", eid.0))
        })
        .count();
    assert!(
        visible_arena_npcs >= 2,
        "expected both Item Shop and Team Upgrades NPCs visibly rendered on 1.8.9, got {visible_arena_npcs}"
    );
    assert!(
        sim_a.scoreboard_objectives.contains("a05777mc_sb"),
        "BedWars sidebar scoreboard must be active after match start"
    );
    assert!(
        sim_a.duplicate_team_creates.is_empty(),
        "must never send duplicate TeamMode::Create (would crash Vanilla 1.8.9): {:?}",
        sim_a.duplicate_team_creates
    );
    assert!(
        sim_a.missing_team_updates.is_empty(),
        "must never add players to a missing scoreboard team: {:?}",
        sim_a.missing_team_updates
    );
    assert!(
        sim_a.duplicate_objective_creates.is_empty(),
        "must never send duplicate ScoreboardObjectiveMode::Create (would crash Vanilla 1.8.9): {:?}",
        sim_a.duplicate_objective_creates
    );

    // 4. Leave arena -> returns cleanly to `bedwars_lobby` (z ≈ 12.5) via double-Respawn bounce
    //    with 0 floating arena leaks; then `/hub` returns to `bw_lobby` (0.5, 65.0, 0.5) and
    //    cleanly reloads all 21 `bw_lobby` banners with 0 in-place overwrites!
    let arena_npc_members_saved = sim_a.scoreboard_teams["_a05777mc_npcs"].clone();
    bw_api.leave_arena(snap_a.uuid)?;
    let (back_pos, mut back_pkts) = c_a
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (*x - 0.5).abs() < 1.0 && (*y - 65.0).abs() < 1.0 && (*z - 12.5).abs() < 1.5
            )
            .then(|| pkt.clone())
        })
        .await?;
    back_pkts.push(back_pos);
    back_pkts.extend(c_a.collect_for(Duration::from_millis(450), true).await?);
    sim_a.apply_all(&back_pkts);

    assert_eq!(
        handle.player_world(snap_a.uuid).as_deref(),
        Some("bedwars_lobby"),
        "leaving BedWars arena must return player to bedwars_lobby"
    );
    let back_respawns: Vec<Dimension> = back_pkts
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
            _ => None,
        })
        .collect();
    assert_eq!(
        back_respawns,
        vec![Dimension::Nether, Dimension::Overworld],
        "returning arena_sunspire -> bedwars_lobby on 1.8.9 must also emit cross-dimension Respawn bounce"
    );
    assert!(
        arena_npc_members_saved
            .iter()
            .all(|m| !sim_a.scoreboard_teams["_a05777mc_npcs"].contains(m)),
        "arena NPCs must not leak into bedwars_lobby _a05777mc_npcs team"
    );
    assert_eq!(sim_a.in_place_overwrites, 0);
    assert!(sim_a.duplicate_team_creates.is_empty());
    assert!(sim_a.missing_team_updates.is_empty());
    assert!(sim_a.duplicate_objective_creates.is_empty());

    // Confirm bedwars_lobby teleport cleanly before running `/hub` back to MainHub (`bw_lobby`)
    c_a.send_position_and_look(0.5, 65.0, 12.5, 180.0, 0.0, true)
        .await?;
    for _ in 0..4 {
        let _ = drain_into_sim(&mut c_a, &mut sim_a, 52).await?;
        c_a.send_player_on_ground(true).await?;
    }

    c_a.send_command("hub").await?;
    let (hub_pos, mut hub_pkts) = c_a
        .recv_until(Duration::from_secs(5), true, |pkt| {
            matches!(
                pkt,
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (*x - 0.5).abs() < 1.0 && (*y - 65.0).abs() < 1.0 && (*z - 0.5).abs() < 1.0
            )
            .then(|| pkt.clone())
        })
        .await?;
    hub_pkts.push(hub_pos);
    hub_pkts.extend(c_a.collect_for(Duration::from_millis(450), true).await?);
    sim_a.apply_all(&hub_pkts);

    assert_eq!(
        handle.player_world(snap_a.uuid).as_deref(),
        Some("bw_lobby"),
        "/hub must return player to bw_lobby"
    );
    let hub_respawns: Vec<Dimension> = hub_pkts
        .iter()
        .filter_map(|p| match p {
            PlayClientbound::Respawn { dimension, .. } => Some(*dimension),
            _ => None,
        })
        .collect();
    assert_eq!(
        hub_respawns,
        vec![Dimension::Nether, Dimension::Overworld],
        "transferring bedwars_lobby -> bw_lobby via /hub on 1.8.9 must emit cross-dimension Respawn bounce"
    );
    assert_eq!(
        sim_a.tile_entities.values().filter(|&&a| a == 6).count(),
        21,
        "returning to bw_lobby via /hub must cleanly reload all 21 bw_lobby Banner TileEntities"
    );
    assert_eq!(sim_a.in_place_overwrites, 0);
    assert!(sim_a.duplicate_team_creates.is_empty());
    assert!(sim_a.missing_team_updates.is_empty());
    assert!(sim_a.duplicate_objective_creates.is_empty());

    // Confirm return teleport & verify ZERO anticheat violations across the entire transfer lifecycle!
    c_a.send_position_and_look(0.5, 65.0, 0.5, 180.0, 0.0, true)
        .await?;
    for _ in 0..8 {
        let _ = drain_into_sim(&mut c_a, &mut sim_a, 52).await?;
        c_a.send_player_on_ground(true).await?;
    }

    let recorded_viols = violations.lock().unwrap().clone();
    assert!(
        recorded_viols.is_empty(),
        "1.8.9 bw_lobby <-> sunspire cross-dimension Respawn transfers must emit 0.0 VL, got {:?}",
        recorded_viols
    );

    c_a.disconnect().await?;
    c_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
