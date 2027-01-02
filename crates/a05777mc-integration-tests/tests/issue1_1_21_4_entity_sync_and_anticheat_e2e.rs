//! Real-TCP End-to-End regression suite for GitHub Issue #1:
//! 1. Minecraft `1.21.4 (769)` remote entity position desync / `-1` block Y sink /
//!    post-teleport snap-back to `Y=116` sky waiting lobby (`0x20 EntityPositionSync` vs
//!    `0x77 TeleportEntity` under Mojang's `VecDeltaCodec`), plus spectator/invisibility
//!    gamemode leakage on return to `bw_lobby`.
//! 2. `1.21.4 (769)` Anticheat false-positive regressions:
//!    - Chunk-grace window walking/jumping across `x=0`/`z=0` chunk borders (`Fly`/`Speed`)
//!    - Hong Kong TCP L4 relay stalls + coalesced bursts at `1.0x` rate + post-teleport bursts
//!      (`Timer`/`Blink`)
//!    - Server knockback (`EntityVelocity`) with delayed `TransactionPong` (`~300ms`) and
//!      early render-frame `TransactionPong` (3 ticks before KB move) (`Velocity`)
//!    - `1.21.2+` `ClientTickEnd` stationary ticks and post-movement latch reset (`PostPacket`/`Timer`).

use anyhow::{bail, Context};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{
    ArenaConfig, BedwarsApi, BedwarsArenaResetEvent, BedwarsBedBreakEvent, BedwarsGameEndEvent,
    BedwarsGameStartEvent,
};
use a05777mc_integration_tests::{DecodedClientbound, MockMcClient};
use a05777mc_lobby::{LobbyConfig, LobbyPlugin};
use a05777mc_plugin::{AnticheatViolationEvent, EventPriority, ServerHandle};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{
    MetadataValue, PlayClientbound, PlayerListAction, UseEntityAction,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_types::{
    offline_uuid, AnticheatConfig, BlockPos, BlockState, EntityId, GameMode, ItemStack, Location,
    PlayerAbilities, ServerConfig,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;
use tokio::time::Instant;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Exact Vanilla 1.21.4 (Protocol 769) Wire IDs & Physics Constants
// ---------------------------------------------------------------------------

const WIRE_1_21_4_ADD_ENTITY: i32 = 0x01;
const WIRE_1_21_4_ENTITY_POSITION_SYNC: i32 = 0x20;
const WIRE_1_21_4_ENTITY_RELATIVE_MOVE: i32 = 0x2F;
const WIRE_1_21_4_ENTITY_LOOK_AND_RELATIVE_MOVE: i32 = 0x30;
const WIRE_1_21_4_DESTROY_ENTITIES: i32 = 0x47;
const WIRE_1_21_4_TELEPORT_ENTITY: i32 = 0x77;

const MC_GRAVITY: f64 = 0.08;
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
const MC_AIR_SLIP: f64 = 0.91;
const MC_STONE_SLIP: f64 = 0.6 * MC_AIR_SLIP;
const MC_GROUND_FRICTION_NUM: f64 = 0.162_771_36;
const MC_BASE_MOVE_SPEED: f64 = 0.10;
const MC_AIR_FRICTION: f64 = 0.02;
const MC_INPUT_SCALE: f64 = 0.98;
const MC_JUMP_VY: f64 = 0.42;
const MC_ZERO_EPS_1_21_4: f64 = 0.003;

const DIG_START: u8 = 0;
const DIG_FINISH: u8 = 2;

#[inline]
fn zero_clamp_modern(v: f64) -> f64 {
    if v.abs() < MC_ZERO_EPS_1_21_4 {
        0.0
    } else {
        v
    }
}

#[inline]
fn ground_walk_friction() -> f64 {
    MC_BASE_MOVE_SPEED * (MC_GROUND_FRICTION_NUM / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP))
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

/// Exact Vanilla 1.21.4 single-player walking/jumping kinematic state.
struct VanillaMover {
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    yaw: f32,
    on_ground: bool,
    ground_y: f64,
}

impl VanillaMover {
    fn new(x: f64, ground_y: f64, z: f64, yaw: f32) -> Self {
        Self {
            x,
            y: ground_y,
            z,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            yaw,
            on_ground: true,
            ground_y,
        }
    }

    fn reset_ground(&mut self, x: f64, ground_y: f64, z: f64, yaw: f32) {
        self.x = x;
        self.y = ground_y;
        self.z = z;
        self.vx = 0.0;
        self.vy = 0.0;
        self.vz = 0.0;
        self.yaw = yaw;
        self.on_ground = true;
        self.ground_y = ground_y;
    }

    /// Advances 1 Vanilla 1.21.4 tick (`walk_forward = true` presses W; `jump = true` jumps on ground).
    fn step(&mut self, yaw: f32, walk_forward: bool, jump: bool) -> (f64, f64, f64, f32, bool) {
        self.yaw = yaw;
        self.vx = zero_clamp_modern(self.vx);
        self.vz = zero_clamp_modern(self.vz);
        let forward = if walk_forward { MC_INPUT_SCALE } else { 0.0 };

        if self.on_ground {
            let fric = ground_walk_friction();
            let (nvx, nvz) = vanilla_move_flying(self.vx, self.vz, 0.0, forward, fric, yaw);
            self.vx = nvx;
            self.vz = nvz;
            if jump {
                self.vy = MC_JUMP_VY;
                self.on_ground = false;
                self.y += self.vy;
            }
            self.x += self.vx;
            self.z += self.vz;

            let out = (self.x, self.y, self.z, self.yaw, self.on_ground);
            self.vx *= MC_STONE_SLIP;
            self.vz *= MC_STONE_SLIP;
            if !self.on_ground {
                self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            } else {
                self.vy = 0.0;
            }
            out
        } else {
            self.vy = zero_clamp_modern(self.vy);
            let (nvx, nvz) =
                vanilla_move_flying(self.vx, self.vz, 0.0, forward, MC_AIR_FRICTION, yaw);
            self.vx = nvx;
            self.vz = nvz;
            self.x += self.vx;
            self.z += self.vz;
            let next_y = self.y + self.vy;
            if next_y <= self.ground_y && self.vy < 0.0 {
                self.y = self.ground_y;
                self.on_ground = true;
                self.vy = 0.0;
                let out = (self.x, self.y, self.z, self.yaw, true);
                self.vx *= MC_AIR_SLIP;
                self.vz *= MC_AIR_SLIP;
                out
            } else {
                self.y = next_y;
                let out = (self.x, self.y, self.z, self.yaw, false);
                self.vx *= MC_AIR_SLIP;
                self.vz *= MC_AIR_SLIP;
                self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
                out
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Faithful Vanilla 1.21.4 VecDeltaCodec Client-Side Entity Tracker
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct TrackedRemoteEntity {
    uuid: Uuid,
    /// Mojang `VecDeltaCodec.base` — updated ONLY by `AddEntity (0x01)`,
    /// `EntityPositionSync (0x20)`, and `MoveEntity (0x2F / 0x30)`.
    /// Deliberately NOT updated by `TeleportEntity (0x77)`!
    base: (f64, f64, f64),
    /// Current client-rendered entity coordinates.
    pos: (f64, f64, f64),
    /// Entity metadata byte 0 bit `0x20` (invisibility).
    invisible: bool,
    /// Tablist `PlayerInfoUpdate` gamemode active at the exact moment `AddEntity (0x01)` arrived.
    gamemode_at_spawn: Option<GameMode>,
    entity_position_sync_count: usize,
    legacy_teleport_entity_count: usize,
    relative_move_count: usize,
}

#[derive(Default, Debug)]
struct Vanilla1214ClientTracker {
    entities: HashMap<EntityId, TrackedRemoteEntity>,
    entity_position_sync_count: usize,
    legacy_teleport_entity_count: usize,
    relative_move_count: usize,
    player_gamemodes: HashMap<Uuid, GameMode>,
    gamemode_events: Vec<(Uuid, GameMode)>,
    self_gamemode: Option<GameMode>,
    self_abilities: Option<PlayerAbilities>,
    respawn_gamemodes: Vec<GameMode>,
    block_changes: HashMap<BlockPos, BlockState>,
    teleport_packets: Vec<(f64, f64, f64)>,
}

impl Vanilla1214ClientTracker {
    #[inline]
    fn vec_delta_decode(base: f64, delta_4096: i16) -> f64 {
        if delta_4096 == 0 {
            base
        } else {
            let encoded = (base * 4096.0).floor() as i64;
            (encoded + i64::from(delta_4096)) as f64 / 4096.0
        }
    }

    fn ingest_one(&mut self, decoded: &DecodedClientbound) {
        let raw_id = decoded.raw_packet_id;

        if raw_id == WIRE_1_21_4_ADD_ENTITY {
            if let PlayClientbound::SpawnPlayer {
                entity_id,
                player_uuid,
                x,
                y,
                z,
                ..
            } = &decoded.packet
            {
                let pos = decoded.entity_wire_pos.unwrap_or((
                    f64::from(*x) / 32.0,
                    f64::from(*y) / 32.0,
                    f64::from(*z) / 32.0,
                ));
                let gamemode_at_spawn = self.player_gamemodes.get(player_uuid).copied();
                self.entities.insert(
                    *entity_id,
                    TrackedRemoteEntity {
                        uuid: *player_uuid,
                        base: pos,
                        pos,
                        invisible: false,
                        gamemode_at_spawn,
                        entity_position_sync_count: 0,
                        legacy_teleport_entity_count: 0,
                        relative_move_count: 0,
                    },
                );
            }
            return;
        }

        if raw_id == WIRE_1_21_4_ENTITY_POSITION_SYNC {
            if let PlayClientbound::EntityTeleport {
                entity_id,
                x,
                y,
                z,
                ..
            } = &decoded.packet
            {
                let pos = decoded.entity_wire_pos.unwrap_or((
                    f64::from(*x) / 32.0,
                    f64::from(*y) / 32.0,
                    f64::from(*z) / 32.0,
                ));
                self.entity_position_sync_count += 1;
                if let Some(ent) = self.entities.get_mut(entity_id) {
                    // Vanilla ClientPacketListener.handleEntityPositionSync:
                    // updates BOTH VecDeltaCodec base and entity position.
                    ent.base = pos;
                    ent.pos = pos;
                    ent.entity_position_sync_count += 1;
                }
            }
            return;
        }

        if raw_id == WIRE_1_21_4_TELEPORT_ENTITY {
            if let PlayClientbound::EntityTeleport {
                entity_id,
                x,
                y,
                z,
                ..
            } = &decoded.packet
            {
                let pos = decoded.entity_wire_pos.unwrap_or((
                    f64::from(*x) / 32.0,
                    f64::from(*y) / 32.0,
                    f64::from(*z) / 32.0,
                ));
                self.legacy_teleport_entity_count += 1;
                if let Some(ent) = self.entities.get_mut(entity_id) {
                    // Vanilla ClientPacketListener.handleTeleportEntity:
                    // updates rendered position ONLY; deliberately DOES NOT update VecDeltaCodec base!
                    ent.pos = pos;
                    ent.legacy_teleport_entity_count += 1;
                }
            }
            return;
        }

        if raw_id == WIRE_1_21_4_ENTITY_RELATIVE_MOVE
            || raw_id == WIRE_1_21_4_ENTITY_LOOK_AND_RELATIVE_MOVE
        {
            let entity_id = match &decoded.packet {
                PlayClientbound::EntityRelativeMove { entity_id, .. }
                | PlayClientbound::EntityLookAndRelativeMove { entity_id, .. } => *entity_id,
                _ => return,
            };
            let (dx, dy, dz) = decoded.entity_wire_delta_4096.unwrap_or_else(|| match &decoded.packet {
                PlayClientbound::EntityRelativeMove {
                    delta_x,
                    delta_y,
                    delta_z,
                    ..
                }
                | PlayClientbound::EntityLookAndRelativeMove {
                    delta_x,
                    delta_y,
                    delta_z,
                    ..
                } => (
                    i16::from(*delta_x) * 128,
                    i16::from(*delta_y) * 128,
                    i16::from(*delta_z) * 128,
                ),
                _ => (0, 0, 0),
            });
            self.relative_move_count += 1;
            if let Some(ent) = self.entities.get_mut(&entity_id) {
                let next = (
                    Self::vec_delta_decode(ent.base.0, dx),
                    Self::vec_delta_decode(ent.base.1, dy),
                    Self::vec_delta_decode(ent.base.2, dz),
                );
                ent.base = next;
                ent.pos = next;
                ent.relative_move_count += 1;
            }
            return;
        }

        if raw_id == WIRE_1_21_4_DESTROY_ENTITIES {
            if let PlayClientbound::DestroyEntities { entity_ids } = &decoded.packet {
                for eid in entity_ids {
                    self.entities.remove(eid);
                }
            }
            return;
        }

        match &decoded.packet {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } => {
                if let Some(ent) = self.entities.get_mut(entity_id) {
                    for (&index, value) in metadata.entries() {
                        if index == 0 {
                            if let MetadataValue::Byte(flags) = *value {
                                ent.invisible = ((flags as u8) & 0x20) != 0;
                            }
                        }
                    }
                }
            }
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                if decoded.player_list_actions.is_some_and(|a| (a & 0x04) != 0) {
                    for entry in entries {
                        self.player_gamemodes
                            .insert(entry.profile.uuid, entry.gamemode);
                        self.gamemode_events
                            .push((entry.profile.uuid, entry.gamemode));
                    }
                }
            }
            PlayClientbound::Respawn { gamemode, .. } => {
                self.self_gamemode = Some(*gamemode);
                self.respawn_gamemodes.push(*gamemode);
            }
            PlayClientbound::ChangeGameState { reason: 3, value } => {
                if let Some(gm) = GameMode::from_u8(value.round() as u8) {
                    self.self_gamemode = Some(gm);
                }
            }
            PlayClientbound::PlayerAbilities(abilities) => {
                self.self_abilities = Some(*abilities);
            }
            PlayClientbound::BlockChange {
                location,
                block_state,
            } => {
                self.block_changes.insert(*location, *block_state);
            }
            PlayClientbound::MultiBlockChange {
                chunk_x,
                chunk_z,
                records,
            } => {
                for rec in records {
                    let wx = chunk_x * 16 + i32::from(rec.local_x());
                    let wz = chunk_z * 16 + i32::from(rec.local_z());
                    self.block_changes
                        .insert(BlockPos::new(wx, i32::from(rec.y), wz), rec.block_state);
                }
            }
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. } => {
                self.teleport_packets.push((*x, *y, *z));
            }
            _ => {}
        }
    }

    fn tracked_player_by_uuid(&self, uuid: Uuid) -> Option<&TrackedRemoteEntity> {
        self.entities.values().find(|e| e.uuid == uuid)
    }
}

async fn recv_until_tracking<T, F>(
    client: &mut MockMcClient,
    tracker: &mut Vanilla1214ClientTracker,
    wait: Duration,
    auto_keepalive: bool,
    mut predicate: F,
) -> anyhow::Result<T>
where
    F: FnMut(&DecodedClientbound) -> Option<T>,
{
    let (matched, _) = client
        .recv_until_with_meta(wait, auto_keepalive, |d| {
            tracker.ingest_one(d);
            predicate(d)
        })
        .await?;
    Ok(matched)
}

async fn collect_for_tracking(
    client: &mut MockMcClient,
    tracker: &mut Vanilla1214ClientTracker,
    window: Duration,
    auto_keepalive: bool,
) -> anyhow::Result<Vec<DecodedClientbound>> {
    let pkts = client.collect_for_with_meta(window, auto_keepalive).await?;
    for d in &pkts {
        tracker.ingest_one(d);
    }
    Ok(pkts)
}

// ---------------------------------------------------------------------------
// Config & Violation Recording Helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct ViolationRecord {
    uuid: Uuid,
    check_name: String,
    vl: f64,
    detail: String,
}

type ViolationLog = Arc<Mutex<Vec<ViolationRecord>>>;

fn violations_for(log: &ViolationLog, uuid: Uuid) -> Vec<ViolationRecord> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|r| r.uuid == uuid)
        .cloned()
        .collect()
}

fn assert_zero_violations(log: &ViolationLog, uuid: Uuid, label: &str) {
    let vs = violations_for(log, uuid);
    assert!(
        vs.is_empty(),
        "[{label}] expected ZERO anticheat violations, got {}: {vs:#?}",
        vs.len()
    );
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct TestConfigs {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_test_configs(countdown_secs: u64) -> anyhow::Result<TestConfigs> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let maps_lobby = repo.join("maps/bw_lobby");
    let maps_bw_lobby = repo.join("maps/bedwars_lobby");
    let maps_duels_lobby = repo.join("maps/duels_lobby");
    let maps_skywars_lobby = repo.join("maps/skywars_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");
    let maps_invasion = repo.join("maps/arenas/invasion");

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = maps_lobby.display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = maps_bw_lobby.display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = maps_duels_lobby.display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = maps_skywars_lobby.display().to_string();
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    let stats_file = data_dir.join("bedwars_stats.json");

    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", stats_file.display()),
        )
        .replace(
            "fast_countdown_seconds = 5",
            &format!("fast_countdown_seconds = {countdown_secs}"),
        )
        .replace(
            "countdown_seconds = 20",
            &format!("countdown_seconds = {countdown_secs}"),
        )
        .replace("respawn_seconds = 5", "respawn_seconds = 1");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for (name, target_map) in [
        ("sunspire.toml", &maps_sunspire),
        ("sunspire_doubles.toml", &maps_sunspire),
        ("invasion.toml", &maps_invasion),
    ] {
        let arena_raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(name))?;
        let arena_rewritten = arena_raw
            .replace(
                "world_dir = \"maps/arenas/sunspire\"",
                &format!("world_dir = \"{}\"", target_map.display()),
            )
            .replace(
                "world_dir = \"maps/arenas/invasion\"",
                &format!("world_dir = \"{}\"", target_map.display()),
            );
        std::fs::write(arenas_dir.join(name), arena_rewritten)?;
    }

    Ok(TestConfigs {
        _temp: temp,
        root,
        lobby_toml,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path, view_distance: u8) -> ServerConfig {
    let mut cfg = ServerConfig {
        anticheat: AnticheatConfig::default(),
        ..Default::default()
    };
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.multiversion.enabled = true;
    cfg.anticheat.enabled = true;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = view_distance;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg
}

fn attach_violation_monitor(server: &RunningServer) -> ViolationLog {
    let v_log: ViolationLog = Arc::new(Mutex::new(Vec::new()));
    let log_clone = Arc::clone(&v_log);
    server
        .plugin_events()
        .register::<AnticheatViolationEvent, _>(
            "issue1-e2e-ac-monitor",
            EventPriority::Monitor,
            move |ev| {
                log_clone.lock().unwrap().push(ViolationRecord {
                    uuid: ev.uuid,
                    check_name: ev.check_name.clone(),
                    vl: ev.vl,
                    detail: ev.detail.clone(),
                });
            },
        );
    v_log
}

/// Connects a `1.21.4 (769)` client and stops immediately upon arriving at `bw_lobby` spawn
/// `(0.5, 65.0, 0.5)` so the player is STILL inside the freshly-streamed chunk-grace window!
async fn login_1_21_4_into_bw_lobby(
    addr: SocketAddr,
    name: &str,
) -> anyhow::Result<(MockMcClient, Vanilla1214ClientTracker, (f64, f64, f64))> {
    let mut client =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_4, name).await?;
    let mut tracker = Vanilla1214ClientTracker::default();
    let spawn_pos = recv_until_tracking(
        &mut client,
        &mut tracker,
        Duration::from_secs(5),
        true,
        |d| match d.packet {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (y - 65.0).abs() < 1.5 && x.abs() < 4.0 && z.abs() < 4.0 =>
            {
                Some((x, y, z))
            }
            _ => None,
        },
    )
    .await
    .with_context(|| format!("login_1_21_4_into_bw_lobby({name}) waiting for bw_lobby spawn"))?;
    Ok((client, tracker, spawn_pos))
}

/// Drives two `1.21.4` clients simultaneously through a flat walk + jump + land sequence
/// (20 ticks total at ~52ms spacing) with `ClientTickEnd` every tick while continuously draining
/// both incoming streams into their `Vanilla1214ClientTracker`s.
#[allow(clippy::too_many_arguments)]
async fn run_dual_walk_and_jump(
    alice: &mut MockMcClient,
    alice_tr: &mut Vanilla1214ClientTracker,
    alice_mover: &mut VanillaMover,
    alice_yaw: f32,
    bob: &mut MockMcClient,
    bob_tr: &mut Vanilla1214ClientTracker,
    bob_mover: &mut VanillaMover,
    bob_yaw: f32,
) -> anyhow::Result<()> {
    // 4 ground walk ticks (crosses x=0 / z=0 from (0.5, Y, 0.5)) -> 1 jump + full air arc (~12 ticks) -> 4 ground walk ticks
    let mut alice_jumped = false;
    let mut bob_jumped = false;
    let mut alice_post_land = 0usize;
    let mut bob_post_land = 0usize;

    for tick in 0..24 {
        let tick_start = Instant::now();

        let a_want_jump = tick == 4 && alice_mover.on_ground && !alice_jumped;
        if a_want_jump {
            alice_jumped = true;
        }
        let a_walk = !alice_jumped || !alice_mover.on_ground || alice_post_land < 3;
        let (ax, ay, az, ayaw, aog) = alice_mover.step(alice_yaw, a_walk, a_want_jump);
        if alice_jumped && aog {
            alice_post_land += 1;
        }

        let b_want_jump = tick == 4 && bob_mover.on_ground && !bob_jumped;
        if b_want_jump {
            bob_jumped = true;
        }
        let b_walk = !bob_jumped || !bob_mover.on_ground || bob_post_land < 3;
        let (bx, by, bz, byaw, bog) = bob_mover.step(bob_yaw, b_walk, b_want_jump);
        if bob_jumped && bog {
            bob_post_land += 1;
        }

        alice
            .send_position_and_look(ax, ay, az, ayaw, 0.0, aog)
            .await?;
        alice.send_client_tick_end().await?;
        bob.send_position_and_look(bx, by, bz, byaw, 0.0, bog)
            .await?;
        bob.send_client_tick_end().await?;

        let remaining = Duration::from_millis(52).saturating_sub(tick_start.elapsed());
        let drain_dur = remaining.max(Duration::from_millis(20));
        let _ = tokio::try_join!(
            collect_for_tracking(alice, alice_tr, drain_dur, true),
            collect_for_tracking(bob, bob_tr, drain_dur, true),
        )?;

        if alice_post_land >= 4 && bob_post_land >= 4 {
            break;
        }
    }

    // Allow the final 20Hz movement broadcast tick to flush and reach both viewers.
    let _ = tokio::try_join!(
        collect_for_tracking(alice, alice_tr, Duration::from_millis(120), true),
        collect_for_tracking(bob, bob_tr, Duration::from_millis(120), true),
    )?;
    Ok(())
}

fn assert_vec_delta_matches_truth(
    viewer_label: &str,
    target_label: &str,
    phase: &str,
    tracker: &Vanilla1214ClientTracker,
    handle: &Arc<dyn ServerHandle>,
    target_uuid: Uuid,
) {
    let truth = handle
        .get_player(target_uuid)
        .unwrap_or_else(|| panic!("[{phase}] server missing snapshot for {target_label}"))
        .location;
    let tracked = tracker.tracked_player_by_uuid(target_uuid).unwrap_or_else(|| {
        panic!(
            "[{phase}] {viewer_label} tracker missing remote entity for {target_label} ({target_uuid}); tracked={:?}",
            tracker.entities
        )
    });
    let dx = (tracked.pos.0 - truth.x).abs();
    let dy = (tracked.pos.1 - truth.y).abs();
    let dz = (tracked.pos.2 - truth.z).abs();
    assert!(
        dx < 0.08 && dy < 0.08 && dz < 0.08,
        "[{phase}] {viewer_label} VecDeltaCodec drift tracking {target_label}: tracked={:?} (base={:?}) vs server_truth=({:.4}, {:.4}, {:.4}) | err=({dx:.4}, {dy:.4}, {dz:.4}) | sync_0x20={} legacy_0x77={} rel={}",
        tracked.pos,
        tracked.base,
        truth.x,
        truth.y,
        truth.z,
        tracked.entity_position_sync_count,
        tracked.legacy_teleport_entity_count,
        tracked.relative_move_count,
    );
    assert!(
        !tracked.invisible,
        "[{phase}] {viewer_label} observed {target_label} as invisible (EntityMetadata flag 0x20 set!)"
    );
}

/// Verifies a flat ground path around `(x0, ground_y, z0)` along `yaw` has solid blocks below
/// and air at head/feet so our Vanilla mover stays on solid terrain without snagging walls.
fn find_clear_flat_yaw(
    handle: &Arc<dyn ServerHandle>,
    world: &str,
    x0: f64,
    ground_y: i32,
    z0: f64,
    candidates: &[f32],
    max_dist: f64,
) -> f32 {
    for &yaw in candidates {
        let rad = f64::from(yaw).to_radians();
        let dx = -rad.sin();
        let dz = rad.cos();
        let mut ok = true;
        for step in 0..=16 {
            let d = (step as f64 / 16.0) * max_dist;
            let px = x0 + dx * d;
            let pz = z0 + dz * d;
            // Check player AABB (+/- 0.32) corners for solid floor and clear headroom.
            for ox in [-0.32, 0.32] {
                for oz in [-0.32, 0.32] {
                    let bx = (px + ox).floor() as i32;
                    let bz = (pz + oz).floor() as i32;
                    let floor = handle.get_block_in(world, BlockPos::new(bx, ground_y - 1, bz));
                    let feet = handle.get_block_in(world, BlockPos::new(bx, ground_y, bz));
                    let head = handle.get_block_in(world, BlockPos::new(bx, ground_y + 1, bz));
                    let jump_top = handle.get_block_in(world, BlockPos::new(bx, ground_y + 2, bz));
                    let jump_ceil = handle.get_block_in(world, BlockPos::new(bx, ground_y + 3, bz));
                    if floor == BlockState::AIR
                        || feet != BlockState::AIR
                        || head != BlockState::AIR
                        || jump_top != BlockState::AIR
                        || jump_ceil != BlockState::AIR
                    {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    break;
                }
            }
            if !ok {
                break;
            }
        }
        if ok {
            return yaw;
        }
    }
    candidates[0]
}

// ============================================================================
// TEST 1: Full 1.21.4 Two-Player BedWars Lifecycle + VecDeltaCodec + 0 FP
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue1_1_21_4_two_players_bedwars_lifecycle_vec_delta_codec_and_zero_fp(
) -> anyhow::Result<()> {
    // Sanity-check our wire ID constants match ProtocolVersion::V1_21_4's authoritative table.
    let ids = ProtocolVersion::V1_21_4.clientbound_ids();
    assert_eq!(ids.spawn_player, WIRE_1_21_4_ADD_ENTITY);
    assert_eq!(ids.entity_position_sync, WIRE_1_21_4_ENTITY_POSITION_SYNC);
    assert_eq!(ids.entity_relative_move, WIRE_1_21_4_ENTITY_RELATIVE_MOVE);
    assert_eq!(
        ids.entity_look_and_relative_move,
        WIRE_1_21_4_ENTITY_LOOK_AND_RELATIVE_MOVE
    );
    assert_eq!(ids.destroy_entities, WIRE_1_21_4_DESTROY_ENTITIES);
    assert_eq!(ids.entity_teleport, WIRE_1_21_4_TELEPORT_ENTITY);

    // Use a 20s countdown so Phase B waiting-lobby walk/jump never races auto-start; we trigger
    // match start deterministically with `/bw forcestart sunspire` using ONLY `bedwars.admin`
    // (NOT OP, so neither Alice nor Bob gets `a05777mc.anticheat.bypass`!).
    let cfgs = prepare_test_configs(20)?;
    let srv_cfg = base_server_config(&cfgs.plugins_dir, 6);

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(cfgs.root.clone());

    let started = Arc::new(AtomicBool::new(false));
    let bed_broken = Arc::new(AtomicBool::new(false));
    let game_ended = Arc::new(AtomicBool::new(false));
    let arena_reset = Arc::new(AtomicBool::new(false));

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let v_log = attach_violation_monitor(&server);
    let events = server.plugin_events();

    {
        let s = Arc::clone(&started);
        events.register::<BedwarsGameStartEvent, _>("issue1-e2e", EventPriority::Monitor, move |_| {
            s.store(true, Ordering::SeqCst);
        });
    }
    {
        let b = Arc::clone(&bed_broken);
        events.register::<BedwarsBedBreakEvent, _>("issue1-e2e", EventPriority::Monitor, move |_| {
            b.store(true, Ordering::SeqCst);
        });
    }
    {
        let e = Arc::clone(&game_ended);
        events.register::<BedwarsGameEndEvent, _>("issue1-e2e", EventPriority::Monitor, move |_| {
            e.store(true, Ordering::SeqCst);
        });
    }
    {
        let r = Arc::clone(&arena_reset);
        events.register::<BedwarsArenaResetEvent, _>("issue1-e2e", EventPriority::Monitor, move |_| {
            r.store(true, Ordering::SeqCst);
        });
    }

    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    // Grant ONLY `a05777mc.bedwars.admin` (NEVER OP!) so anticheat checks BOTH Alice and Bob!
    let alice_uuid = offline_uuid("Alice1214");
    server
        .permission_manager()
        .grant_permission(alice_uuid, "a05777mc.bedwars.admin");

    // -----------------------------------------------------------------------
    // Phase A: Join `bw_lobby` & immediately walk+jump across x=0/z=0 inside chunk-grace window
    // -----------------------------------------------------------------------
    let ((mut alice, mut alice_tr, a_spawn), (mut bob, mut bob_tr, b_spawn)) = tokio::try_join!(
        login_1_21_4_into_bw_lobby(addr, "Alice1214"),
        login_1_21_4_into_bw_lobby(addr, "Bob1214"),
    )?;
    let bob_uuid = bob.uuid().expect("Bob UUID");
    assert_eq!(alice.uuid(), Some(alice_uuid));
    assert_eq!(handle.player_world(alice_uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(bob_uuid).as_deref(), Some("bw_lobby"));
    assert!(
        !server.anticheat().is_player_exempt(alice_uuid),
        "Alice must NOT be exempt from anticheat"
    );
    assert!(
        !server.anticheat().is_player_exempt(bob_uuid),
        "Bob must NOT be exempt from anticheat"
    );

    // Immediately confirm spawn positions (STILL inside the >= 250ms chunk-grace window!)
    // and walk + jump diagonally across BOTH x=0 and z=0 chunk boundaries.
    let lobby_yaw_a = find_clear_flat_yaw(
        &handle,
        "bw_lobby",
        a_spawn.0,
        a_spawn.1.round() as i32,
        a_spawn.2,
        &[135.0, 125.0, 90.0, 180.0],
        3.6,
    );
    let lobby_yaw_b = find_clear_flat_yaw(
        &handle,
        "bw_lobby",
        b_spawn.0,
        b_spawn.1.round() as i32,
        b_spawn.2,
        &[120.0, 135.0, 150.0, 90.0],
        3.6,
    );
    let mut a_mover = VanillaMover::new(a_spawn.0, a_spawn.1, a_spawn.2, lobby_yaw_a);
    let mut b_mover = VanillaMover::new(b_spawn.0, b_spawn.1, b_spawn.2, lobby_yaw_b);

    alice
        .send_position_and_look(a_spawn.0, a_spawn.1, a_spawn.2, lobby_yaw_a, 0.0, true)
        .await?;
    alice.send_client_tick_end().await?;
    bob.send_position_and_look(b_spawn.0, b_spawn.1, b_spawn.2, lobby_yaw_b, 0.0, true)
        .await?;
    bob.send_client_tick_end().await?;

    // Brief 40ms drain to pick up SpawnPlayer & initial TransactionPing (still well inside 250ms chunk grace!)
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(45), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(45), true),
    )?;

    run_dual_walk_and_jump(
        &mut alice,
        &mut alice_tr,
        &mut a_mover,
        lobby_yaw_a,
        &mut bob,
        &mut bob_tr,
        &mut b_mover,
        lobby_yaw_b,
    )
    .await?;

    // Confirm both players actually crossed into negative X and/or Z chunk across the border!
    assert!(
        a_mover.x < 0.0 || a_mover.z < 0.0,
        "Phase A: Alice should have crossed x=0 or z=0 chunk border, ended at ({}, {})",
        a_mover.x,
        a_mover.z
    );
    assert!(
        b_mover.x < 0.0 || b_mover.z < 0.0,
        "Phase A: Bob should have crossed x=0 or z=0 chunk border, ended at ({}, {})",
        b_mover.x,
        b_mover.z
    );
    assert_eq!(
        alice_tr.legacy_teleport_entity_count, 0,
        "Phase A: Alice must receive 0 legacy TeleportEntity (0x77) packets"
    );
    assert_eq!(
        bob_tr.legacy_teleport_entity_count, 0,
        "Phase A: Bob must receive 0 legacy TeleportEntity (0x77) packets"
    );
    assert_vec_delta_matches_truth("Alice", "Bob", "Phase A (bw_lobby)", &alice_tr, &handle, bob_uuid);
    assert_vec_delta_matches_truth("Bob", "Alice", "Phase A (bw_lobby)", &bob_tr, &handle, alice_uuid);
    assert_zero_violations(&v_log, alice_uuid, "Phase A Alice bw_lobby");
    assert_zero_violations(&v_log, bob_uuid, "Phase A Bob bw_lobby");

    // -----------------------------------------------------------------------
    // Phase B: Enter BedWars Waiting Lobby (Y=116) & walk+jump across x=0/z=0
    // -----------------------------------------------------------------------
    let sunspire_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo_root().join("config/bedwars/arenas/sunspire.toml"),
    )?)?;
    let wl = &sunspire_cfg.waiting_lobby;

    alice.send_command("bw join sunspire").await?;
    bob.send_command("bw join sunspire").await?;

    let (a_wl_pos, b_wl_pos) = tokio::try_join!(
        recv_until_tracking(
            &mut alice,
            &mut alice_tr,
            Duration::from_secs(5),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (y - wl.y).abs() < 1.5 =>
                {
                    Some((x, y, z))
                }
                _ => None,
            },
        ),
        recv_until_tracking(
            &mut bob,
            &mut bob_tr,
            Duration::from_secs(5),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (y - wl.y).abs() < 1.5 =>
                {
                    Some((x, y, z))
                }
                _ => None,
            },
        ),
    )?;
    assert_eq!(
        handle.player_world(alice_uuid).as_deref(),
        Some("arena_sunspire")
    );
    assert_eq!(
        handle.player_world(bob_uuid).as_deref(),
        Some("arena_sunspire")
    );

    let wl_yaw_a = find_clear_flat_yaw(
        &handle,
        "arena_sunspire",
        a_wl_pos.0,
        a_wl_pos.1.round() as i32,
        a_wl_pos.2,
        &[135.0, 90.0, 180.0, 120.0],
        3.4,
    );
    let wl_yaw_b = find_clear_flat_yaw(
        &handle,
        "arena_sunspire",
        b_wl_pos.0,
        b_wl_pos.1.round() as i32,
        b_wl_pos.2,
        &[120.0, 135.0, 90.0, 180.0],
        3.4,
    );
    a_mover.reset_ground(a_wl_pos.0, a_wl_pos.1, a_wl_pos.2, wl_yaw_a);
    b_mover.reset_ground(b_wl_pos.0, b_wl_pos.1, b_wl_pos.2, wl_yaw_b);

    alice
        .send_position_and_look(a_wl_pos.0, a_wl_pos.1, a_wl_pos.2, wl_yaw_a, 0.0, true)
        .await?;
    alice.send_client_tick_end().await?;
    bob.send_position_and_look(b_wl_pos.0, b_wl_pos.1, b_wl_pos.2, wl_yaw_b, 0.0, true)
        .await?;
    bob.send_client_tick_end().await?;

    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(55), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(55), true),
    )?;

    run_dual_walk_and_jump(
        &mut alice,
        &mut alice_tr,
        &mut a_mover,
        wl_yaw_a,
        &mut bob,
        &mut bob_tr,
        &mut b_mover,
        wl_yaw_b,
    )
    .await?;

    assert!(
        a_mover.x < 0.0 || a_mover.z < 0.0,
        "Phase B: Alice should have crossed x=0 or z=0 in waiting lobby, ended at ({}, {})",
        a_mover.x,
        a_mover.z
    );
    assert_eq!(
        alice_tr.legacy_teleport_entity_count, 0,
        "Phase B: Alice must receive 0 legacy TeleportEntity (0x77) packets"
    );
    assert_eq!(
        bob_tr.legacy_teleport_entity_count, 0,
        "Phase B: Bob must receive 0 legacy TeleportEntity (0x77) packets"
    );
    assert_vec_delta_matches_truth(
        "Alice",
        "Bob",
        "Phase B (waiting lobby Y=116)",
        &alice_tr,
        &handle,
        bob_uuid,
    );
    assert_vec_delta_matches_truth(
        "Bob",
        "Alice",
        "Phase B (waiting lobby Y=116)",
        &bob_tr,
        &handle,
        alice_uuid,
    );
    assert_zero_violations(&v_log, alice_uuid, "Phase B Alice waiting lobby");
    assert_zero_violations(&v_log, bob_uuid, "Phase B Bob waiting lobby");

    // -----------------------------------------------------------------------
    // Phase C: Match Start (Sky Waiting Lobby Y=116 -> Arena Islands Y=65)
    // -----------------------------------------------------------------------
    let alice_sync_before = alice_tr.entity_position_sync_count;
    let bob_sync_before = bob_tr.entity_position_sync_count;

    alice.send_command("bw forcestart sunspire").await?;

    let (a_isl_pos, b_isl_pos) = tokio::try_join!(
        recv_until_tracking(
            &mut alice,
            &mut alice_tr,
            Duration::from_secs(5),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (y - 65.0).abs() < 2.0 =>
                {
                    Some((x, y, z))
                }
                _ => None,
            },
        ),
        recv_until_tracking(
            &mut bob,
            &mut bob_tr,
            Duration::from_secs(5),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (y - 65.0).abs() < 2.0 =>
                {
                    Some((x, y, z))
                }
                _ => None,
            },
        ),
    )?;
    assert!(started.load(Ordering::SeqCst), "Phase C: match must have started");

    // Drain match-start EntityPositionSync (0x20) + equipment/metadata packets on both viewers.
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(120), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(120), true),
    )?;

    let alice_sync_delta = alice_tr.entity_position_sync_count - alice_sync_before;
    let bob_sync_delta = bob_tr.entity_position_sync_count - bob_sync_before;
    assert!(
        alice_sync_delta >= 1,
        "Phase C: Alice must receive >= 1 EntityPositionSync (0x20) on match start teleport (got {alice_sync_delta}, legacy_0x77={})",
        alice_tr.legacy_teleport_entity_count
    );
    assert!(
        bob_sync_delta >= 1,
        "Phase C: Bob must receive >= 1 EntityPositionSync (0x20) on match start teleport (got {bob_sync_delta}, legacy_0x77={})",
        bob_tr.legacy_teleport_entity_count
    );
    assert_eq!(
        alice_tr.legacy_teleport_entity_count, 0,
        "Phase C: Alice must NEVER receive legacy TeleportEntity (0x77)"
    );
    assert_eq!(
        bob_tr.legacy_teleport_entity_count, 0,
        "Phase C: Bob must NEVER receive legacy TeleportEntity (0x77)"
    );

    let alice_rel_before = alice_tr
        .tracked_player_by_uuid(bob_uuid)
        .expect("Alice tracks Bob on island")
        .relative_move_count;
    let bob_rel_before = bob_tr
        .tracked_player_by_uuid(alice_uuid)
        .expect("Bob tracks Alice on island")
        .relative_move_count;

    // Pick safe flat island walk/jump yaws (heading toward each team's bed / bridge front)
    let isl_yaw_a = find_clear_flat_yaw(
        &handle,
        "arena_sunspire",
        a_isl_pos.0,
        a_isl_pos.1.round() as i32,
        a_isl_pos.2,
        &[0.0, 20.0, -20.0, 180.0, 90.0, -90.0],
        3.2,
    );
    let isl_yaw_b = find_clear_flat_yaw(
        &handle,
        "arena_sunspire",
        b_isl_pos.0,
        b_isl_pos.1.round() as i32,
        b_isl_pos.2,
        &[0.0, 20.0, -20.0, 180.0, 90.0, -90.0],
        3.2,
    );
    a_mover.reset_ground(a_isl_pos.0, a_isl_pos.1, a_isl_pos.2, isl_yaw_a);
    b_mover.reset_ground(b_isl_pos.0, b_isl_pos.1, b_isl_pos.2, isl_yaw_b);

    alice
        .send_position_and_look(a_isl_pos.0, a_isl_pos.1, a_isl_pos.2, isl_yaw_a, 0.0, true)
        .await?;
    alice.send_client_tick_end().await?;
    bob.send_position_and_look(b_isl_pos.0, b_isl_pos.1, b_isl_pos.2, isl_yaw_b, 0.0, true)
        .await?;
    bob.send_client_tick_end().await?;

    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(55), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(55), true),
    )?;

    // Both walk & jump on their islands -> triggers EntityRelativeMove (0x2F/0x30) AFTER the
    // Y=116 -> Y=65 teleport! If 0x77 had been sent instead of 0x20, VecDeltaCodec would snap
    // the remote player right back up to Y≈116 in the sky!
    run_dual_walk_and_jump(
        &mut alice,
        &mut alice_tr,
        &mut a_mover,
        isl_yaw_a,
        &mut bob,
        &mut bob_tr,
        &mut b_mover,
        isl_yaw_b,
    )
    .await?;

    let alice_rel_after = alice_tr
        .tracked_player_by_uuid(bob_uuid)
        .expect("Alice tracks Bob after island walk")
        .relative_move_count;
    let bob_rel_after = bob_tr
        .tracked_player_by_uuid(alice_uuid)
        .expect("Bob tracks Alice after island walk")
        .relative_move_count;
    assert!(
        alice_rel_after > alice_rel_before,
        "Phase C: Alice must receive post-teleport EntityRelativeMove packets for Bob"
    );
    assert!(
        bob_rel_after > bob_rel_before,
        "Phase C: Bob must receive post-teleport EntityRelativeMove packets for Alice"
    );

    assert_vec_delta_matches_truth(
        "Alice",
        "Bob",
        "Phase C (island post-teleport walk/jump)",
        &alice_tr,
        &handle,
        bob_uuid,
    );
    assert_vec_delta_matches_truth(
        "Bob",
        "Alice",
        "Phase C (island post-teleport walk/jump)",
        &bob_tr,
        &handle,
        alice_uuid,
    );
    // Explicit Y-check confirming neither remote player snapped back up to Y=116!
    let bob_tracked_y = alice_tr.tracked_player_by_uuid(bob_uuid).unwrap().pos.1;
    let alice_tracked_y = bob_tr.tracked_player_by_uuid(alice_uuid).unwrap().pos.1;
    assert!(
        (bob_tracked_y - 65.0).abs() < 1.5,
        "Phase C: Bob's VecDeltaCodec Y must stay on island (~65.0), NOT snap back to sky (got {bob_tracked_y})"
    );
    assert!(
        (alice_tracked_y - 65.0).abs() < 1.5,
        "Phase C: Alice's VecDeltaCodec Y must stay on island (~65.0), NOT snap back to sky (got {alice_tracked_y})"
    );

    // Place a wool block on Alice's island and verify BlockChange reaches BOTH Alice and Bob at exact island coords!
    let alice_team = bw_api.player_team(alice_uuid).expect("Alice team");
    let bob_team = bw_api.player_team(bob_uuid).expect("Bob team");
    assert_ne!(alice_team, bob_team);

    let a_now = handle.get_player(alice_uuid).unwrap().location;
    let a_gy = a_now.y.round() as i32;
    let (place_base, place_target) = [
        (a_now.x.floor() as i32 + 2, a_gy, a_now.z.floor() as i32),
        (a_now.x.floor() as i32 - 2, a_gy, a_now.z.floor() as i32),
        (a_now.x.floor() as i32, a_gy, a_now.z.floor() as i32 + 2),
        (a_now.x.floor() as i32, a_gy, a_now.z.floor() as i32 - 2),
        (a_now.x.floor() as i32 + 2, a_gy, a_now.z.floor() as i32 + 1),
        (a_now.x.floor() as i32 - 2, a_gy, a_now.z.floor() as i32 + 1),
    ]
    .into_iter()
    .map(|(x, y, z)| (BlockPos::new(x, y - 1, z), BlockPos::new(x, y, z)))
    .find(|(base, top)| {
        handle.get_block_in("arena_sunspire", *base) != BlockState::AIR
            && handle.get_block_in("arena_sunspire", *top) == BlockState::AIR
    })
    .expect("expected open solid island spot near Alice for wool placement");

    assert!(handle.set_player_slot(
        alice_uuid,
        44,
        Some(ItemStack::new(35, 16, alice_team.wool_meta() as i16))
    ));
    alice.send_held_item_change(8).await?;
    alice.send_client_tick_end().await?;
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(60), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(60), true),
    )?;

    // Look directly at the target block top face before placing (passes Scaffold/Interact checks cleanly).
    let look_dx = (f64::from(place_base.x) + 0.5) - a_now.x;
    let look_dy = (f64::from(place_base.y) + 1.0) - (a_now.y + 1.62);
    let look_dz = (f64::from(place_base.z) + 0.5) - a_now.z;
    let look_yaw = (-look_dx.atan2(look_dz)).to_degrees() as f32;
    let look_pitch = (-look_dy.atan2((look_dx * look_dx + look_dz * look_dz).sqrt())).to_degrees() as f32;
    alice
        .send_position_and_look(a_now.x, a_now.y, a_now.z, look_yaw, look_pitch, true)
        .await?;
    alice
        .place_block_at(place_base, 1, 35, alice_team.wool_meta() as i16)
        .await?;
    alice.send_client_tick_end().await?;

    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(160), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(160), true),
    )?;

    assert_eq!(
        handle.get_block_in("arena_sunspire", place_target).block_id(),
        35,
        "Phase C: server must record Alice's wool placement at {place_target:?}"
    );
    assert_eq!(
        alice_tr.block_changes.get(&place_target).map(|b| b.block_id()),
        Some(35),
        "Phase C: Alice must receive BlockChange at exact island coordinates {place_target:?}"
    );
    assert_eq!(
        bob_tr.block_changes.get(&place_target).map(|b| b.block_id()),
        Some(35),
        "Phase C: Bob must receive BlockChange at exact island coordinates {place_target:?}"
    );
    assert_eq!(alice_tr.legacy_teleport_entity_count, 0);
    assert_eq!(bob_tr.legacy_teleport_entity_count, 0);
    assert_zero_violations(&v_log, alice_uuid, "Phase C Alice island gameplay");
    assert_zero_violations(&v_log, bob_uuid, "Phase C Bob island gameplay");

    // -----------------------------------------------------------------------
    // Phase D: Eliminate Bob -> Spectator -> Match End -> Return to `bw_lobby`
    // -----------------------------------------------------------------------
    let bob_team_cfg = sunspire_cfg
        .teams
        .iter()
        .find(|t| t.color == bob_team)
        .expect("Bob team config");
    let target_bed = bob_team_cfg.bed_foot.to_block_pos();

    // Move Alice beside Bob's bed, confirm teleport, wait out grace, and legitimately break Bob's bed.
    let near_bed = Location::new(
        f64::from(target_bed.x) + 0.5,
        f64::from(target_bed.y),
        f64::from(target_bed.z) - 2.5,
        0.0,
        25.0,
        true,
    );
    handle.teleport_player(alice_uuid, near_bed)?;
    recv_until_tracking(
        &mut alice,
        &mut alice_tr,
        Duration::from_secs(3),
        true,
        |d| match d.packet {
            PlayClientbound::PlayerPositionAndLook { x, z, .. }
                if (x - near_bed.x).abs() < 0.5 && (z - near_bed.z).abs() < 0.5 =>
            {
                Some(())
            }
            _ => None,
        },
    )
    .await?;
    alice
        .send_position_and_look(near_bed.x, near_bed.y, near_bed.z, 0.0, 25.0, true)
        .await?;
    alice.send_client_tick_end().await?;
    alice.send_held_item_change(0).await?;
    alice.send_client_tick_end().await?;
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(550), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(550), true),
    )?;

    // Legitimate bed break timing (START + 260ms + FINISH)
    alice.send_digging(DIG_START, target_bed, 1).await?;
    alice.send_client_tick_end().await?;
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(260), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(260), true),
    )?;
    alice.send_digging(DIG_FINISH, target_bed, 1).await?;
    alice.send_client_tick_end().await?;

    recv_until_tracking(
        &mut alice,
        &mut alice_tr,
        Duration::from_secs(3),
        true,
        |d| match &d.packet {
            PlayClientbound::ChatMessage { message, .. }
                if message.to_plain_text().contains("床已被摧毁") =>
            {
                Some(())
            }
            _ => None,
        },
    )
    .await?;
    assert!(bed_broken.load(Ordering::SeqCst), "Phase D: Bob's bed must be broken");

    // Position Bob over void & Alice nearby, hit Bob, let Bob fall cleanly into void -> Final Kill -> Spectator!
    let start_void_y = sunspire_cfg.void_y + 2.0;
    let over_void = Location::new(
        bob_team_cfg.spawn.x,
        start_void_y,
        bob_team_cfg.spawn.z - 25.0,
        0.0,
        0.0,
        false,
    );
    let near_over_void = Location::new(
        over_void.x,
        start_void_y,
        over_void.z + 2.0,
        180.0,
        0.0,
        false,
    );
    let bob_eid = handle.get_player(bob_uuid).unwrap().entity_id;
    handle.teleport_player(bob_uuid, over_void)?;
    handle.teleport_player(alice_uuid, near_over_void)?;
    let _ = tokio::try_join!(
        recv_until_tracking(
            &mut bob,
            &mut bob_tr,
            Duration::from_secs(3),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { y, .. }
                    if (y - start_void_y).abs() < 1.0 =>
                {
                    Some(())
                }
                _ => None,
            },
        ),
        recv_until_tracking(
            &mut alice,
            &mut alice_tr,
            Duration::from_secs(3),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { z, .. }
                    if (z - near_over_void.z).abs() < 1.0 =>
                {
                    Some(())
                }
                _ => None,
            },
        ),
    )?;
    alice
        .send_position_and_look(
            near_over_void.x,
            near_over_void.y,
            near_over_void.z,
            180.0,
            0.0,
            false,
        )
        .await?;
    alice.send_client_tick_end().await?;
    bob.send_position_and_look(over_void.x, over_void.y, over_void.z, 0.0, 0.0, false)
        .await?;
    bob.send_client_tick_end().await?;
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(550), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(550), true),
    )?;

    // Alice hits Bob; capture the real melee EntityVelocity so Bob obeys knockback physics cleanly
    // while falling into the void (`void_y = 37.0`).
    alice
        .send_use_entity(bob_eid, UseEntityAction::Attack)
        .await?;
    alice.send_client_tick_end().await?;
    let mut saw_hurt = false;
    let mut melee_kb: Option<(f64, f64, f64)> = None;
    recv_until_tracking(
        &mut bob,
        &mut bob_tr,
        Duration::from_secs(3),
        true,
        |d| {
            match d.packet {
                PlayClientbound::UpdateHealth { health, .. } if health < 20.0 => {
                    saw_hurt = true;
                }
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x,
                    velocity_y,
                    velocity_z,
                } if entity_id == bob_eid => {
                    melee_kb = Some((
                        f64::from(velocity_x) / 8000.0,
                        f64::from(velocity_y) / 8000.0,
                        f64::from(velocity_z) / 8000.0,
                    ));
                }
                _ => {}
            }
            (saw_hurt && melee_kb.is_some()).then_some(())
        },
    )
    .await?;

    // Exact Vanilla airborne knockback + gravity trajectory into the void (`void_y = 37.0`).
    let (mut fall_x, mut fall_y, mut fall_z) = (over_void.x, start_void_y, over_void.z);
    let (mut fall_vx, mut fall_vy, mut fall_vz) = melee_kb.unwrap();
    for _ in 0..28 {
        let t0 = Instant::now();
        fall_vx = zero_clamp_modern(fall_vx);
        fall_vy = zero_clamp_modern(fall_vy);
        fall_vz = zero_clamp_modern(fall_vz);
        fall_x += fall_vx;
        fall_y += fall_vy;
        fall_z += fall_vz;
        bob.send_position(fall_x, fall_y, fall_z, false).await?;
        bob.send_client_tick_end().await?;
        fall_vx *= MC_AIR_SLIP;
        fall_vz *= MC_AIR_SLIP;
        fall_vy = (fall_vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = tokio::try_join!(
            collect_for_tracking(&mut alice, &mut alice_tr, rem.max(Duration::from_millis(15)), true),
            collect_for_tracking(&mut bob, &mut bob_tr, rem.max(Duration::from_millis(15)), true),
        )?;
        if game_ended.load(Ordering::SeqCst) {
            break;
        }
    }

    // Confirm Final Kill + Match End + Bob entered Hypixel-style permanent Adventure spectator inside arena!
    if !game_ended.load(Ordering::SeqCst) {
        recv_until_tracking(
            &mut alice,
            &mut alice_tr,
            Duration::from_secs(4),
            true,
            |d| match &d.packet {
                PlayClientbound::ChatMessage { message, .. }
                    if message.to_plain_text().contains("胜利！") =>
                {
                    Some(())
                }
                _ => None,
            },
        )
        .await?;
    }
    assert!(game_ended.load(Ordering::SeqCst), "Phase D: game must end on Final Kill");

    // Drain Bob's & Alice's packets so `bob_tr.self_abilities` captures the permanent Adventure
    // spectator flight abilities BEFORE match Ending finishes and returns players to `bedwars_lobby`.
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(120), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(120), true),
    )?;
    assert_eq!(
        handle.get_player(bob_uuid).map(|p| p.gamemode),
        Some(GameMode::Adventure),
        "Phase D: final-killed Bob must enter Hypixel-style Adventure spectator before returning to bedwars_lobby"
    );
    assert_eq!(
        handle.get_player(bob_uuid).map(|p| p.invisible),
        Some(true),
        "Phase D: final-killed Bob must be invisible while spectating"
    );
    assert_eq!(
        bob_tr.self_abilities.map(|a| a.allow_flying),
        Some(true),
        "Phase D: final-killed Bob must have allow_flying == true while spectating (abilities={:?})",
        bob_tr.self_abilities
    );
    let bob_respawns_before_return = bob_tr.respawn_gamemodes.len();
    let alice_gm_events_before_return = alice_tr.gamemode_events.len();

    // Wait for 5s Ending countdown -> arena reset -> both Alice and Bob transferred back to `bedwars_lobby` (0.5, 65.0, 12.5)!
    let (a_ret_pos, b_ret_pos) = tokio::try_join!(
        recv_until_tracking(
            &mut alice,
            &mut alice_tr,
            Duration::from_secs(12),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (y - 65.0).abs() < 1.5 && x.abs() < 4.0 && (z - 12.5).abs() < 4.0 =>
                {
                    Some((x, y, z))
                }
                _ => None,
            },
        ),
        recv_until_tracking(
            &mut bob,
            &mut bob_tr,
            Duration::from_secs(12),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (y - 65.0).abs() < 1.5 && x.abs() < 4.0 && (z - 12.5).abs() < 4.0 =>
                {
                    Some((x, y, z))
                }
                _ => None,
            },
        ),
    )?;

    // Drain any trailing packets from the return transfer (including SpawnPlayer + EntityMetadata + PlayerInfoUpdate).
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(100), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(100), true),
    )?;

    assert!(arena_reset.load(Ordering::SeqCst), "Phase D: arena must reset");
    assert_eq!(handle.player_world(alice_uuid).as_deref(), Some("bedwars_lobby"));
    assert_eq!(handle.player_world(bob_uuid).as_deref(), Some("bedwars_lobby"));

    // Verify Bob arrived in `bw_lobby` strictly in Adventure mode (NEVER Spectator!) and visible (`invisible == false`)!
    assert_eq!(
        handle.get_player(bob_uuid).map(|p| p.gamemode),
        Some(GameMode::Adventure),
        "Phase D: Bob must be Adventure in bw_lobby"
    );
    assert_eq!(
        bob_tr.self_gamemode,
        Some(GameMode::Adventure),
        "Phase D: Bob's client gamemode in bw_lobby must be Adventure (received via ChangeGameState/Respawn)"
    );
    assert_eq!(
        handle.get_player(bob_uuid).map(|p| p.invisible),
        Some(false),
        "Phase D: Bob must not be invisible in bedwars_lobby"
    );
    assert_eq!(
        bob_tr.self_abilities.map(|a| (a.allow_flying, a.flying)),
        Some((false, false)),
        "Phase D: Bob must have allow_flying==false and flying==false in bedwars_lobby (abilities={:?})",
        bob_tr.self_abilities
    );
    let bob_return_respawns = &bob_tr.respawn_gamemodes[bob_respawns_before_return..];
    assert!(
        bob_return_respawns.iter().all(|gm| *gm == GameMode::Adventure),
        "Phase D: any return Respawn packet(s) into bw_lobby must carry Adventure (NEVER Spectator), got {bob_return_respawns:?}"
    );
    let bob_gm_updates_seen_by_alice: Vec<GameMode> = alice_tr.gamemode_events
        [alice_gm_events_before_return..]
        .iter()
        .filter(|(u, _)| *u == bob_uuid)
        .map(|(_, gm)| *gm)
        .collect();
    assert!(
        !bob_gm_updates_seen_by_alice.contains(&GameMode::Spectator),
        "Phase D: Alice must NEVER receive PlayerInfoUpdate(Spectator) for Bob during return to bw_lobby: {bob_gm_updates_seen_by_alice:?}"
    );
    assert_eq!(
        alice_tr.player_gamemodes.get(&bob_uuid).copied(),
        Some(GameMode::Adventure),
        "Phase D: Alice's latest PlayerInfoUpdate gamemode for Bob must be Adventure"
    );
    let bob_in_lobby = alice_tr
        .tracked_player_by_uuid(bob_uuid)
        .expect("Phase D: Alice must track Bob after both return to bw_lobby");
    assert_eq!(
        bob_in_lobby.gamemode_at_spawn,
        Some(GameMode::Adventure),
        "Phase D: Bob must NEVER spawn in bw_lobby while Alice's tablist still has Spectator (got {:?})",
        bob_in_lobby.gamemode_at_spawn
    );
    assert!(
        !bob_in_lobby.invisible,
        "Phase D: Bob must NOT have EntityMetadata invisibility bit 0x20 set in bw_lobby"
    );

    // Immediately walk & jump across x=0/z=0 in `bw_lobby` again after returning!
    a_mover.reset_ground(a_ret_pos.0, a_ret_pos.1, a_ret_pos.2, lobby_yaw_a);
    b_mover.reset_ground(b_ret_pos.0, b_ret_pos.1, b_ret_pos.2, lobby_yaw_b);

    alice
        .send_position_and_look(a_ret_pos.0, a_ret_pos.1, a_ret_pos.2, lobby_yaw_a, 0.0, true)
        .await?;
    alice.send_client_tick_end().await?;
    bob.send_position_and_look(b_ret_pos.0, b_ret_pos.1, b_ret_pos.2, lobby_yaw_b, 0.0, true)
        .await?;
    bob.send_client_tick_end().await?;
    let _ = tokio::try_join!(
        collect_for_tracking(&mut alice, &mut alice_tr, Duration::from_millis(55), true),
        collect_for_tracking(&mut bob, &mut bob_tr, Duration::from_millis(55), true),
    )?;

    run_dual_walk_and_jump(
        &mut alice,
        &mut alice_tr,
        &mut a_mover,
        lobby_yaw_a,
        &mut bob,
        &mut bob_tr,
        &mut b_mover,
        lobby_yaw_b,
    )
    .await?;

    assert_vec_delta_matches_truth(
        "Alice",
        "Bob",
        "Phase D (return to bw_lobby)",
        &alice_tr,
        &handle,
        bob_uuid,
    );
    assert_vec_delta_matches_truth(
        "Bob",
        "Alice",
        "Phase D (return to bw_lobby)",
        &bob_tr,
        &handle,
        alice_uuid,
    );
    assert_eq!(
        alice_tr.legacy_teleport_entity_count, 0,
        "Full lifecycle: Alice must have 0 legacy TeleportEntity (0x77) packets"
    );
    assert_eq!(
        bob_tr.legacy_teleport_entity_count, 0,
        "Full lifecycle: Bob must have 0 legacy TeleportEntity (0x77) packets"
    );
    assert_zero_violations(&v_log, alice_uuid, "Full lifecycle Alice");
    assert_zero_violations(&v_log, bob_uuid, "Full lifecycle Bob");

    alice.disconnect().await?;
    bob.disconnect().await?;
    server.shutdown();
    Ok(())
}

// ============================================================================
// TEST 2: 1.21.4 TCP Relay Jitter, Delayed/Early KB Pong & ClientTickEnd 0 FP
// ============================================================================

/// Helper to manually drain packets while holding any `TransactionPing` IDs (for delayed-pong testing)
/// while still echoing `KeepAlive`, `ConfirmTeleportation`, and `ChunkBatchFinished`.
async fn drain_holding_tx_pings(
    client: &mut MockMcClient,
    tracker: &mut Vanilla1214ClientTracker,
    window: Duration,
    held_tx_pings: &mut Vec<i32>,
) -> anyhow::Result<Vec<DecodedClientbound>> {
    let deadline = Instant::now() + window;
    let mut out = Vec::new();
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match client.recv_play_with_meta_timeout(rem).await {
            Ok(decoded) => {
                tracker.ingest_one(&decoded);
                if let Some(ka64) = decoded.keep_alive_i64 {
                    client.send_keep_alive_i64(ka64).await?;
                } else if let PlayClientbound::KeepAlive { keep_alive_id } = &decoded.packet {
                    client.send_keep_alive(*keep_alive_id).await?;
                } else if let PlayClientbound::TransactionPing { id } = &decoded.packet {
                    held_tx_pings.push(*id);
                }
                if let Some(tid) = decoded.teleport_id {
                    client.send_confirm_teleport(tid).await?;
                }
                if matches!(decoded.packet, PlayClientbound::ChunkBatchFinished { .. }) {
                    client.send_chunk_batch_received(25.0).await?;
                }
                out.push(decoded);
            }
            Err(_) => break,
        }
    }
    Ok(out)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue1_1_21_4_tcp_relay_jitter_and_client_tick_end_zero_fp() -> anyhow::Result<()> {
    let cfgs = prepare_test_configs(20)?;
    let srv_cfg = base_server_config(&cfgs.plugins_dir, 5);

    let lobby_plugin = LobbyPlugin::with_config_path(cfgs.lobby_toml.clone());
    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let v_log = attach_violation_monitor(&server);

    // Connect real TCP 1.21.4 (769) player into `bw_lobby` (NO OP / NO bypass!)
    let (mut client, mut tracker, spawn_pos) =
        login_1_21_4_into_bw_lobby(addr, "HkRelay1214").await?;
    let uuid = client.uuid().expect("client UUID");
    assert_eq!(handle.player_world(uuid).as_deref(), Some("bw_lobby"));
    assert!(
        !server.anticheat().is_player_exempt(uuid),
        "test player must not have anticheat bypass"
    );

    // -----------------------------------------------------------------------
    // 2A: Walk & jump across freshly streamed chunk-grace boundaries in `bw_lobby`
    //     immediately after spawn (inside >= 250ms chunk-grace window) -> 0 Fly/Speed violations
    // -----------------------------------------------------------------------
    let ground_y = spawn_pos.1;
    let border_yaw = find_clear_flat_yaw(
        &handle,
        "bw_lobby",
        spawn_pos.0,
        ground_y.round() as i32,
        spawn_pos.2,
        &[135.0, 125.0, 90.0, 180.0],
        3.6,
    );
    let mut mover = VanillaMover::new(spawn_pos.0, ground_y, spawn_pos.2, border_yaw);

    client
        .send_position_and_look(spawn_pos.0, ground_y, spawn_pos.2, border_yaw, 0.0, true)
        .await?;
    client.send_client_tick_end().await?;
    let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(45), true).await?;

    // Walk across x=0 / z=0 chunk border and jump immediately inside chunk-grace!
    let mut jumped = false;
    let mut post_land = 0usize;
    for tick in 0..22 {
        let t0 = Instant::now();
        let want_jump = tick == 3 && mover.on_ground && !jumped;
        if want_jump {
            jumped = true;
        }
        let walk = !jumped || !mover.on_ground || post_land < 3;
        let (x, y, z, yaw, og) = mover.step(border_yaw, walk, want_jump);
        if jumped && og {
            post_land += 1;
        }
        client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(
            &mut client,
            &mut tracker,
            rem.max(Duration::from_millis(20)),
            true,
        )
        .await?;
        if post_land >= 4 {
            break;
        }
    }
    assert!(
        mover.x < 0.0 || mover.z < 0.0,
        "2A: player should have crossed chunk border in bw_lobby, ended at ({}, {})",
        mover.x,
        mover.z
    );
    assert_zero_violations(&v_log, uuid, "2A chunk-grace walk/jump in bw_lobby");

    // Ensure Grim-style transactions are active before proceeding to 2B/2C/2D.
    let mut tx_active = false;
    for _ in 0..40 {
        if server.anticheat().has_active_transactions(uuid) {
            tx_active = true;
            break;
        }
        let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(25), true)
            .await?;
    }
    assert!(
        tx_active,
        "expected anticheat TransactionPing/Pong sync to be active on 1.21.4 client"
    );

    // -----------------------------------------------------------------------
    // 2B: Hong Kong TCP L4 relay jitter (stalls + coalesced bursts at 1.0x overall rate
    //     + post-teleport coalesced burst) -> 0 Timer/Blink violations
    // -----------------------------------------------------------------------
    // Pick a clean flat corridor from spawn (0.5, 65.0, 0.5) where walking back and forth stays on flat solid floor.
    let corridor_yaw = find_clear_flat_yaw(
        &handle,
        "bw_lobby",
        0.5,
        65,
        0.5,
        &[90.0, -90.0, 0.0, 180.0],
        4.5,
    );
    let reverse_yaw = (corridor_yaw + 180.0) % 360.0;

    // Teleport cleanly back to (0.5, 65.0, 0.5) for 2B relay simulation.
    let origin = Location::new(0.5, 65.0, 0.5, corridor_yaw, 0.0, true);
    handle.teleport_player(uuid, origin)?;
    recv_until_tracking(
        &mut client,
        &mut tracker,
        Duration::from_secs(3),
        true,
        |d| match d.packet {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (x - 0.5).abs() < 0.25 && (y - 65.0).abs() < 0.25 && (z - 0.5).abs() < 0.25 =>
            {
                Some(())
            }
            _ => None,
        },
    )
    .await?;
    mover.reset_ground(0.5, 65.0, 0.5, corridor_yaw);
    client
        .send_position_and_look(0.5, 65.0, 0.5, corridor_yaw, 0.0, true)
        .await?;
    client.send_client_tick_end().await?;
    let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(60), true).await?;

    // Establish 8 steady ticks (exits post-teleport grace so Timer/Blink is fully active!).
    for _ in 0..8 {
        let t0 = Instant::now();
        let (x, y, z, yaw, og) = mover.step(corridor_yaw, true, false);
        client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }

    // Simulate HK TCP L4 relay stalls + coalesced bursts at exact 1.0x overall average rate:
    // Each `(stall_ms, burst_ticks, dir_yaw)` buffers `burst_ticks` over `stall_ms = burst_ticks * 50ms`,
    // then flushes them 3ms apart followed by jittered 1.0x steady ticks (`[36, 66, 40, 62, 46, 56]`).
    let relay_cycles: [(u64, usize, f32); 3] = [
        (310, 6, reverse_yaw),
        (460, 9, corridor_yaw),
        (260, 5, reverse_yaw),
    ];
    let jitter_pattern: [u64; 6] = [36, 66, 40, 62, 46, 56];

    for (stall_ms, burst_ticks, dir_yaw) in relay_cycles {
        // Turn around cleanly (velocity decays over 2 ticks before reversing)
        for _ in 0..2 {
            let (x, y, z, yaw, og) = mover.step(dir_yaw, false, false);
            client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
            client.send_client_tick_end().await?;
            let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(52), true)
                .await?;
        }
        // Stall: relay buffers client TCP segments for `stall_ms`
        let _ = collect_for_tracking(
            &mut client,
            &mut tracker,
            Duration::from_millis(stall_ms),
            true,
        )
        .await?;
        // Coalesced burst arrives rapidly (~3ms spacing)
        for _ in 0..burst_ticks {
            let (x, y, z, yaw, og) = mover.step(dir_yaw, true, false);
            client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
            client.send_client_tick_end().await?;
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
        let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(25), true)
            .await?;
        // Resume jittered 1.0x steady ticks
        for &gap_ms in &jitter_pattern {
            let t0 = Instant::now();
            let (x, y, z, yaw, og) = mover.step(dir_yaw, true, false);
            client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
            client.send_client_tick_end().await?;
            let rem = Duration::from_millis(gap_ms).saturating_sub(t0.elapsed());
            let _ = collect_for_tracking(
                &mut client,
                &mut tracker,
                rem.max(Duration::from_millis(12)),
                true,
            )
            .await?;
        }
    }

    // Post-teleport coalesced burst (relay stalls briefly across a teleport and flushes 6 post-TP ticks together!)
    handle.teleport_player(uuid, origin)?;
    recv_until_tracking(
        &mut client,
        &mut tracker,
        Duration::from_secs(3),
        true,
        |d| match d.packet {
            PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                if (x - 0.5).abs() < 0.25 && (y - 65.0).abs() < 0.25 && (z - 0.5).abs() < 0.25 =>
            {
                Some(())
            }
            _ => None,
        },
    )
    .await?;
    let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(260), true)
        .await?;
    mover.reset_ground(0.5, 65.0, 0.5, corridor_yaw);
    client
        .send_position_and_look(0.5, 65.0, 0.5, corridor_yaw, 0.0, true)
        .await?;
    client.send_client_tick_end().await?;
    for _ in 0..6 {
        let (x, y, z, yaw, og) = mover.step(corridor_yaw, true, false);
        client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
        client.send_client_tick_end().await?;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(55), true)
        .await?;
    for _ in 0..6 {
        let t0 = Instant::now();
        let (x, y, z, yaw, og) = mover.step(corridor_yaw, false, false);
        client.send_position_and_look(x, y, z, yaw, 0.0, og).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }
    assert_zero_violations(&v_log, uuid, "2B HK TCP relay jitter & post-teleport burst");

    // -----------------------------------------------------------------------
    // 2C: Server knockback (`EntityVelocity`) with:
    //     (i)  delayed `TransactionPong` (~300ms) -> 0 Velocity violations
    //     (ii) early render-frame `TransactionPong` (3 ticks before KB move) -> 0 Velocity violations
    // -----------------------------------------------------------------------
    // Find a clear flat direction for +Z or -X knockback (KB travels ~2.2 blocks horizontally).
    let kb_yaw = find_clear_flat_yaw(
        &handle,
        "bw_lobby",
        0.5,
        65,
        0.5,
        &[0.0, 90.0, 180.0, -90.0],
        3.5,
    );
    let kb_rad = f64::from(kb_yaw).to_radians();
    let kb_dir_x = -kb_rad.sin();
    let kb_dir_z = kb_rad.cos();
    let kb_vx = kb_dir_x * 0.40;
    let kb_vy = 0.40_f64;
    let kb_vz = kb_dir_z * 0.40;

    async fn reset_live_at_origin(
        client: &mut MockMcClient,
        tracker: &mut Vanilla1214ClientTracker,
        handle: &Arc<dyn ServerHandle>,
        uuid: Uuid,
        kb_yaw: f32,
    ) -> anyhow::Result<()> {
        handle.teleport_player(uuid, Location::new(0.5, 65.0, 0.5, kb_yaw, 0.0, true))?;
        recv_until_tracking(
            client,
            tracker,
            Duration::from_secs(3),
            true,
            |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                    if (x - 0.5).abs() < 0.25
                        && (y - 65.0).abs() < 0.25
                        && (z - 0.5).abs() < 0.25 =>
                {
                    Some(())
                }
                _ => None,
            },
        )
        .await?;
        client
            .send_position_and_look(0.5, 65.0, 0.5, kb_yaw, 0.0, true)
            .await?;
        client.send_client_tick_end().await?;
        for _ in 0..8 {
            let t0 = Instant::now();
            client.send_player_on_ground(true).await?;
            client.send_client_tick_end().await?;
            let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
            let _ = collect_for_tracking(
                client,
                tracker,
                rem.max(Duration::from_millis(15)),
                true,
            )
            .await?;
        }
        Ok(())
    }

    // --- 2C (i): Delayed TransactionPong (~300ms) ---
    reset_live_at_origin(&mut client, &mut tracker, &handle, uuid, kb_yaw).await?;
    handle.apply_velocity_with_grace(uuid, kb_vx, kb_vy, kb_vz, 0);

    // Wait for EntityVelocity + trailing TransactionPing while HOLDING TransactionPong!
    let mut held_pings: Vec<i32> = Vec::new();
    let mut saw_vel = false;
    let vel_deadline = Instant::now() + Duration::from_secs(3);
    while !(saw_vel && !held_pings.is_empty()) && Instant::now() < vel_deadline {
        let pkts =
            drain_holding_tx_pings(&mut client, &mut tracker, Duration::from_millis(25), &mut held_pings)
                .await?;
        for d in pkts {
            if matches!(d.packet, PlayClientbound::EntityVelocity { .. }) {
                saw_vel = true;
            }
        }
    }
    if !(saw_vel && !held_pings.is_empty()) {
        bail!("2C(i): timed out waiting for EntityVelocity + TransactionPing (saw_vel={saw_vel}, held_pings={held_pings:?})");
    }

    // Hold TransactionPong for ~300ms (6 normal stationary pre-KB client ticks at 52ms each)
    for _ in 0..6 {
        let t0 = Instant::now();
        client.send_player_on_ground(true).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = drain_holding_tx_pings(
            &mut client,
            &mut tracker,
            rem.max(Duration::from_millis(15)),
            &mut held_pings,
        )
        .await?;
    }

    // Release delayed TransactionPong(s) in strict FIFO order, then apply exact Vanilla KB trajectory!
    for ping_id in held_pings.drain(..) {
        client.send_transaction_pong(ping_id).await?;
    }
    let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(25), true).await?;

    let (mut kx, mut ky, mut kz) = (0.5_f64, 65.0_f64, 0.5_f64);
    let (mut kvx, mut kvy, mut kvz) = (kb_vx, kb_vy, kb_vz);
    for step in 0..16 {
        let t0 = Instant::now();
        kvx = zero_clamp_modern(kvx);
        kvy = zero_clamp_modern(kvy);
        kvz = zero_clamp_modern(kvz);
        kx += kvx;
        kz += kvz;
        let next_y = ky + kvy;
        let landed = step > 0 && next_y <= 65.0 && kvy < 0.0;
        ky = if landed { 65.0 } else { next_y };
        client
            .send_position_and_look(kx, ky, kz, kb_yaw, 0.0, landed)
            .await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(
            &mut client,
            &mut tracker,
            rem.max(Duration::from_millis(15)),
            true,
        )
        .await?;
        // On tick 0 (liftoff from ground), horizontal slip is MC_STONE_SLIP; airborne ticks use MC_AIR_SLIP.
        let slip = if step == 0 { MC_STONE_SLIP } else { MC_AIR_SLIP };
        kvx *= slip;
        kvz *= slip;
        kvy = if landed {
            0.0
        } else {
            (kvy - MC_GRAVITY) * MC_GRAVITY_DRAG
        };
        if landed {
            break;
        }
    }
    for _ in 0..4 {
        let t0 = Instant::now();
        client.send_player_on_ground(true).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }
    assert_zero_violations(&v_log, uuid, "2C(i) delayed TransactionPong (~300ms) KB");

    // --- 2C (ii): Early render-frame TransactionPong (3 ticks BEFORE KB move) ---
    reset_live_at_origin(&mut client, &mut tracker, &handle, uuid, kb_yaw).await?;
    handle.apply_velocity_with_grace(uuid, kb_vx, kb_vy, kb_vz, 0);

    // Immediately auto-reply to EntityVelocity's trailing TransactionPing!
    let mut saw_vel_2 = false;
    let mut saw_tx_2 = false;
    let deadline2 = Instant::now() + Duration::from_secs(3);
    while !(saw_vel_2 && saw_tx_2) && Instant::now() < deadline2 {
        let pkts =
            collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(25), true)
                .await?;
        for d in pkts {
            if matches!(d.packet, PlayClientbound::EntityVelocity { .. }) {
                saw_vel_2 = true;
            }
            if saw_vel_2 && matches!(d.packet, PlayClientbound::TransactionPing { .. }) {
                saw_tx_2 = true;
            }
        }
    }
    assert!(
        saw_vel_2 && saw_tx_2,
        "2C(ii): expected EntityVelocity + trailing TransactionPing"
    );
    // Let server process the early TransactionPong and promote KB to `confirmed_kbs` (4-tick window on 1.14+).
    let _ = collect_for_tracking(&mut client, &mut tracker, Duration::from_millis(35), true).await?;

    // Send 3 stationary ticks BEFORE the KB move arrives (simulating early render-frame Pong!).
    for _ in 0..3 {
        let t0 = Instant::now();
        client.send_player_on_ground(true).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }

    // Tick 4: apply the exact Vanilla knockback trajectory!
    let (mut kx, mut ky, mut kz) = (0.5_f64, 65.0_f64, 0.5_f64);
    let (mut kvx, mut kvy, mut kvz) = (kb_vx, kb_vy, kb_vz);
    for step in 0..16 {
        let t0 = Instant::now();
        kvx = zero_clamp_modern(kvx);
        kvy = zero_clamp_modern(kvy);
        kvz = zero_clamp_modern(kvz);
        kx += kvx;
        kz += kvz;
        let next_y = ky + kvy;
        let landed = step > 0 && next_y <= 65.0 && kvy < 0.0;
        ky = if landed { 65.0 } else { next_y };
        client
            .send_position_and_look(kx, ky, kz, kb_yaw, 0.0, landed)
            .await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(
            &mut client,
            &mut tracker,
            rem.max(Duration::from_millis(15)),
            true,
        )
        .await?;
        let slip = if step == 0 { MC_STONE_SLIP } else { MC_AIR_SLIP };
        kvx *= slip;
        kvz *= slip;
        kvy = if landed {
            0.0
        } else {
            (kvy - MC_GRAVITY) * MC_GRAVITY_DRAG
        };
        if landed {
            break;
        }
    }
    for _ in 0..4 {
        let t0 = Instant::now();
        client.send_player_on_ground(true).await?;
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }
    assert_zero_violations(&v_log, uuid, "2C(ii) early render-frame TransactionPong (3 ticks before KB)");

    // -----------------------------------------------------------------------
    // 2D: Stationary ticks sending `ClientTickEnd` + PostPacket latch reset -> 0 violations
    // -----------------------------------------------------------------------
    // 20 stationary ClientTickEnd-only ticks (no movement packet sent!) -> 0 Timer/PostPacket violations.
    for _ in 0..20 {
        let t0 = Instant::now();
        client.send_client_tick_end().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }
    // 10 ticks of Move -> ClientTickEnd -> immediate Animation (1ms later!) verifying that real-TCP
    // `ClientTickEnd` resets the server's `PostPacket` latch (zero BadPackets/PostPacket violations).
    for _ in 0..10 {
        let t0 = Instant::now();
        client.send_player_on_ground(true).await?;
        client.send_client_tick_end().await?;
        tokio::time::sleep(Duration::from_millis(1)).await;
        client.send_animation().await?;
        let rem = Duration::from_millis(52).saturating_sub(t0.elapsed());
        let _ = collect_for_tracking(&mut client, &mut tracker, rem.max(Duration::from_millis(15)), true).await?;
    }
    assert_zero_violations(&v_log, uuid, "2D stationary ClientTickEnd & PostPacket latch reset");

    client.disconnect().await?;
    server.shutdown();
    Ok(())
}
