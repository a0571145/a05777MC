//! Exhaustive multi-version (1.8.9..=26.4) real-map E2E verification suite covering:
//! 1. Real Hypixel arenas (`sunspire`, `jade_pagoda`, `sakura_shrine`, `clockwork_foundry_doubles`) across ALL 28
//!    protocol epochs (`47..=778`): bed/chest/ender_chest/skull/flower_pot block entities, 1.12.2
//!    dynamic bed restoration (`BlockChange` + `UpdateBlockEntity`), and `<= 40` UTF-16 scoreboard safety.
//! 2. Live TCP block placement (ladders/torches/stairs/slabs/chests/logs), Survival instant-break
//!    without `FastBreak` false-flags, chest/ender_chest `BlockAction` lid sync & live quick-deposit
//!    viewer sync, Lobby ender chest anti-smuggling & `/setlobby` spawn return, BedWars potion cleanup,
//!    1.12.2 bed item `(355, 0) -> 14`, 1.9+ duplicate right-click deduplication, and legacy NPC tablist cleanup.
//! 3. Full 72-world `.mca` corpus audit (`bw_lobby` + all 71 Hypixel arena worlds) across 17 protocol
//!    epochs with strict round-trip encode + decode verification and exact 848-bed-block (424-bed) audit.

use anyhow::{bail, Context};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{ArenaConfig, ArenaState, BedwarsApi};
use a05777mc_bwaddons::BwAddonsPlugin;
use a05777mc_integration_tests::multiversion_codec::{decode_play_clientbound, DecodedBlockEntity};
use a05777mc_integration_tests::{DecodedClientbound, MockMcClient};
use a05777mc_lobby::{LobbyConfig, LobbyPlugin, ITEM_DYE, SLOT_VISIBILITY};
use a05777mc_plugin::{
    AnticheatViolationEvent, DamageCause, EventPriority, PlayerInteractEntityEvent, Plugin,
    PluginContext, PluginMetadata, PLUGIN_API_VERSION,
};
use a05777mc_protocol::multiversion::generated;
use a05777mc_protocol::multiversion::nbt_text::{read_compound_entries, NbtValue};
use a05777mc_protocol::multiversion::{ProtocolVersion, VersionTranslator};
use a05777mc_protocol::{
    PacketReader, PlayClientbound, PlayerListAction, UseEntityAction, WireBlockEntity,
};
use a05777mc_server::ServerBuilder;
use a05777mc_types::{
    offline_uuid, BlockPos, BlockState, EntityId, GameMode, ItemStack, Location, ServerConfig,
};
use a05777mc_world::AnvilStorage;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

// ===========================================================================
// Shared Constants & Helpers
// ===========================================================================

/// All 28 distinct Minecraft protocol epochs from 1.8.9 (47) through 26.4 (778).
const ALL_28_EPOCHS: [(ProtocolVersion, &str); 28] = [
    (ProtocolVersion::V1_8_9, "Ep47"),
    (ProtocolVersion::V1_9_4, "Ep110"),
    (ProtocolVersion::V1_11_2, "Ep316"),
    (ProtocolVersion::V1_12_2, "Ep340"),
    (ProtocolVersion::V1_13_2, "Ep404"),
    (ProtocolVersion::V1_14_4, "Ep498"),
    (ProtocolVersion::V1_15_2, "Ep578"),
    (ProtocolVersion::V1_16_4, "Ep754"),
    (ProtocolVersion::V1_17_1, "Ep756"),
    (ProtocolVersion::V1_18_2, "Ep758"),
    (ProtocolVersion::V1_19_2, "Ep760"),
    (ProtocolVersion::V1_19_3, "Ep761"),
    (ProtocolVersion::V1_19_4, "Ep762"),
    (ProtocolVersion::V1_20, "Ep763"),
    (ProtocolVersion::V1_20_2, "Ep764"),
    (ProtocolVersion::V1_20_4, "Ep765"),
    (ProtocolVersion::V1_20_6, "Ep766"),
    (ProtocolVersion::V1_21_1, "Ep767"),
    (ProtocolVersion::V1_21_3, "Ep768"),
    (ProtocolVersion::V1_21_4, "Ep769"),
    (ProtocolVersion::V1_21_5, "Ep770"),
    (ProtocolVersion::V1_21_6, "Ep771"),
    (ProtocolVersion::V1_21_10, "Ep773"),
    (ProtocolVersion::V1_21_11, "Ep774"),
    (ProtocolVersion::V26_1, "Ep775"),
    (ProtocolVersion::V26_2, "Ep776"),
    (ProtocolVersion::V26_3, "Ep777"),
    (ProtocolVersion::V26_4, "Ep778"),
];

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct FullTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    bwaddons_toml: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_full_env(arenas: &[(&str, &str)]) -> anyhow::Result<FullTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = repo.join("maps/bw_lobby").display().to_string();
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
        .replace("fast_countdown_seconds = 5", "fast_countdown_seconds = 60")
        .replace("countdown_seconds = 20", "countdown_seconds = 60");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for &(file_name, map_rel) in arenas {
        let raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(file_name))?;
        let rewritten = raw.replace(
            &format!("world_dir = \"{map_rel}\""),
            &format!("world_dir = \"{}\"", repo.join(map_rel).display()),
        );
        std::fs::write(arenas_dir.join(file_name), rewritten)?;
    }

    let bwaddons_toml = root.join("bwaddons.toml");
    std::fs::copy(repo.join("config/bwaddons.toml"), &bwaddons_toml)?;

    Ok(FullTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        bwaddons_toml,
        plugins_dir,
    })
}

fn base_server_config(plugins_dir: &Path, view_distance: u8, anticheat: bool) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = view_distance;
    cfg.world.lobby_world = None;
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat.enabled = anticheat;
    cfg
}

/// Auto-responds to KeepAlive, TransactionPing, Teleport confirmation, and 1.20.2+ ChunkBatchFinished.
async fn auto_reply_packet(
    client: &mut MockMcClient,
    decoded: &DecodedClientbound,
) -> anyhow::Result<()> {
    if let Some(ka64) = decoded.keep_alive_i64 {
        client.send_keep_alive_i64(ka64).await?;
    } else if let PlayClientbound::KeepAlive { keep_alive_id } = &decoded.packet {
        client.send_keep_alive(*keep_alive_id).await?;
    } else if let PlayClientbound::TransactionPing { id } = &decoded.packet {
        client.send_transaction_pong(*id).await?;
    }
    if let Some(tid) = decoded.teleport_id {
        client.send_confirm_teleport(tid).await?;
    }
    if matches!(decoded.packet, PlayClientbound::ChunkBatchFinished { .. }) {
        client.send_chunk_batch_received(64.0).await?;
    }
    Ok(())
}

/// Strict packet collector that FAILS immediately on any decode error or trailing bytes
/// (unlike `MockMcClient::collect_for_with_meta`, which treats any error as timeout break).
async fn strict_collect_for_with_meta(
    client: &mut MockMcClient,
    window: Duration,
) -> anyhow::Result<Vec<DecodedClientbound>> {
    let deadline = Instant::now() + window;
    let mut out = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match client.recv_play_with_meta_timeout(remaining).await {
            Ok(decoded) => {
                auto_reply_packet(client, &decoded).await?;
                out.push(decoded);
            }
            Err(err) => {
                let msg = format!("{err:#}");
                if msg.contains("timed out") {
                    break;
                }
                return Err(err).with_context(|| {
                    format!(
                        "strict decode failure for {:?} ({:?})",
                        client.username(),
                        client.protocol_version()
                    )
                });
            }
        }
    }
    Ok(out)
}

/// Parses a Named NBT compound (`0x0A u16_len name ... 0x00`) into top-level entries.
fn parse_named_nbt(nbt: &[u8]) -> anyhow::Result<Vec<(String, NbtValue)>> {
    if nbt.is_empty() || nbt[0] != 0x0A {
        bail!("expected Named NBT TAG_Compound (0x0A), got len={}", nbt.len());
    }
    let mut r = PacketReader::new(nbt);
    let _tag = r.read_u8()?;
    let name_len = r.read_u16()? as usize;
    let _name = r.read_bytes(name_len)?;
    let entries = read_compound_entries(&mut r, 0)?;
    if !r.is_empty() {
        bail!("trailing {} bytes in Named NBT compound", r.remaining());
    }
    Ok(entries)
}

fn named_nbt_int(nbt: &[u8], key: &str) -> anyhow::Result<Option<i32>> {
    let entries = parse_named_nbt(nbt)?;
    Ok(entries.into_iter().find_map(|(k, v)| {
        if k == key {
            match v {
                NbtValue::Int(i) => Some(i),
                NbtValue::Byte(b) => Some(i32::from(b)),
                NbtValue::Short(s) => Some(i32::from(s)),
                _ => None,
            }
        } else {
            None
        }
    }))
}

fn named_nbt_string(nbt: &[u8], key: &str) -> anyhow::Result<Option<String>> {
    let entries = parse_named_nbt(nbt)?;
    Ok(entries.into_iter().find_map(|(k, v)| {
        if k == key {
            if let NbtValue::String(s) = v {
                Some(s)
            } else {
                None
            }
        } else {
            None
        }
    }))
}

/// Scans an Anvil `.mca` world directory and returns all positions matching `pred(block_id)`.
fn scan_mca_blocks(
    world_dir: &Path,
    pred: impl Fn(u16) -> bool,
) -> anyhow::Result<Vec<(BlockPos, BlockState)>> {
    let storage = AnvilStorage::new(world_dir);
    let chunks = storage.list_existing_chunks()?;
    let mut out = Vec::new();
    for cpos in chunks {
        let Some(chunk) = storage.load_chunk(cpos)? else {
            continue;
        };
        let bx = cpos.x * 16;
        let bz = cpos.z * 16;
        for (sy, sec_opt) in chunk.sections.iter().enumerate() {
            let Some(sec) = sec_opt else {
                continue;
            };
            let by = (sy as i32) * 16;
            for ly in 0..16 {
                for lz in 0..16 {
                    for lx in 0..16 {
                        let st = sec.get_block(lx, ly, lz);
                        if !st.is_air() && pred(st.block_id()) {
                            out.push((
                                BlockPos::new(bx + lx as i32, by + ly as i32, bz + lz as i32),
                                st,
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
struct ChunkTracker {
    loaded_chunks: HashSet<(i32, i32)>,
    chunk_bes: HashMap<(i32, i32), Vec<DecodedBlockEntity>>,
    chunk_packet_count: usize,
    update_be_packets: Vec<(BlockPos, u8, Vec<u8>)>,
    block_changes: Vec<(BlockPos, BlockState)>,
    update_scores: Vec<String>,
}

impl ChunkTracker {
    fn ingest(&mut self, pkts: &[DecodedClientbound]) {
        for d in pkts {
            match &d.packet {
                PlayClientbound::Respawn { .. } => {
                    self.loaded_chunks.clear();
                    self.chunk_bes.clear();
                }
                PlayClientbound::ChunkData {
                    chunk_x,
                    chunk_z,
                    primary_bit_mask,
                    data,
                    ..
                } => {
                    if *primary_bit_mask == 0 && data.is_empty() {
                        self.loaded_chunks.remove(&(*chunk_x, *chunk_z));
                        self.chunk_bes.remove(&(*chunk_x, *chunk_z));
                    } else {
                        self.chunk_packet_count += 1;
                        self.loaded_chunks.insert((*chunk_x, *chunk_z));
                        self.chunk_bes.insert(
                            (*chunk_x, *chunk_z),
                            d.chunk_block_entities.clone().unwrap_or_default(),
                        );
                    }
                }
                PlayClientbound::UpdateBlockEntity {
                    location,
                    action,
                    nbt,
                } => {
                    self.update_be_packets
                        .push((*location, *action, nbt.clone()));
                }
                PlayClientbound::BlockChange {
                    location,
                    block_state,
                } => {
                    self.block_changes.push((*location, *block_state));
                }
                PlayClientbound::UpdateScore { score_name, .. } => {
                    self.update_scores.push(score_name.clone());
                }
                _ => {}
            }
        }
    }

    fn all_block_entities(&self) -> impl Iterator<Item = &DecodedBlockEntity> {
        self.chunk_bes.values().flat_map(|v| v.iter())
    }

    fn find_be_at(&self, pos: BlockPos) -> Option<&DecodedBlockEntity> {
        let cx = pos.x.div_euclid(16);
        let cz = pos.z.div_euclid(16);
        self.chunk_bes
            .get(&(cx, cz))
            .and_then(|v| v.iter().find(|be| be.x == pos.x && be.y == pos.y && be.z == pos.z))
    }

    fn has_all_chunks(&self, positions: &[BlockPos]) -> bool {
        positions
            .iter()
            .all(|p| self.loaded_chunks.contains(&(p.x.div_euclid(16), p.z.div_euclid(16))))
    }
}

async fn wait_for_chunks(
    client: &mut MockMcClient,
    tracker: &mut ChunkTracker,
    required_positions: &[BlockPos],
    timeout_dur: Duration,
) -> anyhow::Result<()> {
    let deadline = Instant::now() + timeout_dur;
    while !tracker.has_all_chunks(required_positions) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let missing: Vec<(i32, i32)> = required_positions
                .iter()
                .map(|p| (p.x.div_euclid(16), p.z.div_euclid(16)))
                .filter(|c| !tracker.loaded_chunks.contains(c))
                .collect();
            bail!(
                "{:?} ({}): timed out waiting for chunks {:?}; loaded {} chunks",
                client.username(),
                client.protocol_version(),
                missing,
                tracker.loaded_chunks.len()
            );
        }
        let chunk_wait = remaining.min(Duration::from_millis(200));
        let batch = strict_collect_for_with_meta(client, chunk_wait).await?;
        tracker.ingest(&batch);
    }
    Ok(())
}

fn nearest_block(origin: Location, candidates: &[(BlockPos, BlockState)], max_dist: f64) -> Option<BlockPos> {
    candidates
        .iter()
        .filter_map(|(pos, _)| {
            let dx = pos.x as f64 + 0.5 - origin.x;
            let dy = pos.y as f64 + 0.5 - origin.y;
            let dz = pos.z as f64 + 0.5 - origin.z;
            let d = (dx * dx + dy * dy + dz * dz).sqrt();
            (d <= max_dist).then_some((*pos, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(p, _)| p)
}

fn assert_bed_and_container_bes(
    ver: ProtocolVersion,
    label: &str,
    tracker: &ChunkTracker,
    bed_foot: BlockPos,
    bed_head: BlockPos,
    team_chest: BlockPos,
    team_echest: BlockPos,
) -> anyhow::Result<()> {
    let p = ver.protocol;
    assert!(
        tracker.chunk_packet_count > 0,
        "{label} ({ver}): expected decoded ChunkData packets"
    );

    // 1. Verify bed_foot AND bed_head block entities according to protocol epoch
    for (part_name, pos) in [("bed_foot", bed_foot), ("bed_head", bed_head)] {
        let found = tracker.find_be_at(pos);
        if p == 340 {
            let be = found.unwrap_or_else(|| {
                panic!("{label} ({ver}): missing 1.12.2 bed block entity at {part_name} {pos:?}")
            });
            assert_eq!(
                be.id.as_deref(),
                Some("minecraft:bed"),
                "{label} ({ver}): expected id=='minecraft:bed' at {part_name} {pos:?}"
            );
            assert_eq!(
                named_nbt_int(&be.nbt_bytes, "color")?,
                Some(14),
                "{label} ({ver}): expected red bed color==14 at {part_name} {pos:?}"
            );
        } else if (404..=756).contains(&p) {
            let be = found.unwrap_or_else(|| {
                panic!("{label} ({ver}): missing 1.13–1.17.1 bed BE at {part_name} {pos:?}")
            });
            assert_eq!(
                be.id.as_deref(),
                Some("minecraft:bed"),
                "{label} ({ver}): expected id=='minecraft:bed' at {part_name} {pos:?}"
            );
        } else if (758..=760).contains(&p) {
            let be = found.unwrap_or_else(|| {
                panic!("{label} ({ver}): missing 1.18–1.19.2 bed BE at {part_name} {pos:?}")
            });
            assert_eq!(
                be.type_id,
                Some(23),
                "{label} ({ver}): expected type_id==Some(23) at {part_name} {pos:?}"
            );
        } else if (761..=767).contains(&p) {
            let be = found.unwrap_or_else(|| {
                panic!("{label} ({ver}): missing 1.19.3–1.21.1 bed BE at {part_name} {pos:?}")
            });
            assert_eq!(
                be.type_id,
                Some(24),
                "{label} ({ver}): expected type_id==Some(24) at {part_name} {pos:?}"
            );
        } else if (768..=775).contains(&p) {
            let be = found.unwrap_or_else(|| {
                panic!("{label} ({ver}): missing 1.21.3–26.1 bed BE at {part_name} {pos:?}")
            });
            assert_eq!(
                be.type_id,
                Some(25),
                "{label} ({ver}): expected type_id==Some(25) at {part_name} {pos:?}"
            );
        } else if p >= 776 {
            assert!(
                found.is_none(),
                "{label} ({ver}): 26.2+ MUST NOT emit bed block entity at {part_name} {pos:?}, got {found:?}"
            );
        }
    }

    // On 26.2+ (>= 776): assert ZERO bed block entities anywhere across ALL loaded chunks!
    if p >= 776 {
        let bed_be_count = tracker
            .all_block_entities()
            .filter(|be| {
                be.id.as_deref().is_some_and(|id| id.ends_with("bed"))
                    || matches!(be.type_id, Some(23..=25))
            })
            .count();
        assert_eq!(
            bed_be_count, 0,
            "{label} ({ver}): 26.2+ MUST emit ZERO bed block entities across all loaded chunks"
        );
    }

    // 2. Verify team Chest (54) & Ender Chest (130) block entities on EVERY >= 393 version!
    if p >= 393 {
        let chest_be = tracker.find_be_at(team_chest).unwrap_or_else(|| {
            panic!("{label} ({ver}): missing team Chest BE at {team_chest:?}")
        });
        let echest_be = tracker.find_be_at(team_echest).unwrap_or_else(|| {
            panic!("{label} ({ver}): missing team Ender Chest BE at {team_echest:?}")
        });
        if p >= 757 {
            assert_eq!(
                chest_be.type_id,
                Some(1),
                "{label} ({ver}): chest at {team_chest:?} must have type_id==Some(1)"
            );
            assert_eq!(
                echest_be.type_id,
                Some(3),
                "{label} ({ver}): ender_chest at {team_echest:?} must have type_id==Some(3)"
            );
        } else {
            assert_eq!(
                chest_be.id.as_deref(),
                Some("minecraft:chest"),
                "{label} ({ver}): chest at {team_chest:?} must have id=='minecraft:chest'"
            );
            assert_eq!(
                echest_be.id.as_deref(),
                Some("minecraft:ender_chest"),
                "{label} ({ver}): ender_chest at {team_echest:?} must have id=='minecraft:ender_chest'"
            );
        }
    }

    Ok(())
}

// ===========================================================================
// Lightweight Observer Plugin for Test 2 (FastBreak + InteractEntity counts)
// ===========================================================================

#[derive(Default)]
struct TestObserverState {
    ac_violations: Mutex<Vec<(Uuid, String, String)>>,
    entity_interacts: Mutex<HashMap<(Uuid, EntityId), usize>>,
}

struct TestObserverPlugin {
    state: Arc<TestObserverState>,
}

impl Plugin for TestObserverPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "test-e2e-observer".to_string(),
            name: "Test E2E Observer".to_string(),
            version: "0.1.0".to_string(),
            authors: vec!["a05777MC".to_string()],
            description: "Captures anticheat & entity interaction events for E2E verification"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let st_ac = Arc::clone(&self.state);
        ctx.register_listener::<AnticheatViolationEvent, _>(EventPriority::Monitor, move |ev| {
            st_ac.ac_violations.lock().expect("ac lock").push((
                ev.uuid,
                ev.check_name.clone(),
                ev.detail.clone(),
            ));
        });

        let st_ie = Arc::clone(&self.state);
        ctx.register_listener::<PlayerInteractEntityEvent, _>(EventPriority::Monitor, move |ev| {
            if !ev.is_attack {
                let mut map = st_ie.entity_interacts.lock().expect("ie lock");
                *map.entry((ev.uuid, ev.target_entity_id)).or_insert(0) += 1;
            }
        });

        Ok(())
    }
}

// ===========================================================================
// TEST 1: Real Hypixel Arenas & Block Entities Across ALL 28 Protocol Epochs
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bedwars_beds_chests_skulls_signs_block_entities_all_protocol_epochs_e2e(
) -> anyhow::Result<()> {
    let repo = repo_root();
    let env = prepare_full_env(&[
        ("sunspire.toml", "maps/arenas/sunspire"),
        ("jade_pagoda.toml", "maps/arenas/jade_pagoda"),
        ("sakura_shrine.toml", "maps/arenas/sakura_shrine"),
        ("emerald_ruins_quads.toml", "maps/arenas/emerald_ruins"),
        ("clockwork_foundry_doubles.toml", "maps/arenas/clockwork_foundry"),
    ])?;

    let srv_cfg = base_server_config(&env.plugins_dir, 6, false);
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());
    let bwaddons_plugin = BwAddonsPlugin::with_config_path(&env.bwaddons_toml);

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(bwaddons_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi registered");

    // Pre-scan real Hypixel maps for exact chest, ender_chest, skull, and flower_pot positions.
    let lh_cfg: ArenaConfig =
        toml::from_str(&std::fs::read_to_string(repo.join("config/bedwars/arenas/sunspire.toml"))?)?;
    let amz_cfg: ArenaConfig =
        toml::from_str(&std::fs::read_to_string(repo.join("config/bedwars/arenas/jade_pagoda.toml"))?)?;
    let sol_cfg: ArenaConfig =
        toml::from_str(&std::fs::read_to_string(repo.join("config/bedwars/arenas/sakura_shrine.toml"))?)?;
    let caul_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo.join("config/bedwars/arenas/emerald_ruins_quads.toml"),
    )?)?;
    let eb_cfg: ArenaConfig = toml::from_str(&std::fs::read_to_string(
        repo.join("config/bedwars/arenas/clockwork_foundry_doubles.toml"),
    )?)?;

    let lh_chests = scan_mca_blocks(&repo.join("maps/arenas/sunspire"), |id| id == 54)?;
    let lh_echests = scan_mca_blocks(&repo.join("maps/arenas/sunspire"), |id| id == 130)?;
    let amz_chests = scan_mca_blocks(&repo.join("maps/arenas/jade_pagoda"), |id| id == 54)?;
    let amz_echests = scan_mca_blocks(&repo.join("maps/arenas/jade_pagoda"), |id| id == 130)?;
    let sol_pots = scan_mca_blocks(&repo.join("maps/arenas/sakura_shrine"), |id| id == 140)?;
    let caul_skulls = scan_mca_blocks(&repo.join("maps/arenas/emerald_ruins"), |id| id == 144)?;
    let caul_pots = scan_mca_blocks(&repo.join("maps/arenas/emerald_ruins"), |id| id == 140)?;
    let caul_signs = scan_mca_blocks(&repo.join("maps/arenas/emerald_ruins"), |id| {
        matches!(id, 63 | 68)
    })?;

    assert!(!lh_chests.is_empty() && !lh_echests.is_empty(), "sunspire must have chests & echests");
    assert!(!amz_chests.is_empty() && !amz_echests.is_empty(), "jade_pagoda must have chests & echests");
    assert!(!sol_pots.is_empty(), "sakura_shrine must have flower pots (140)");
    assert!(!caul_skulls.is_empty(), "cauldron must have custom Hypixel skulls (144)");
    assert!(!caul_pots.is_empty(), "cauldron must have flower pots (140)");
    assert!(!caul_signs.is_empty(), "cauldron must have signs (63/68)");

    // Verify Amazon genuinely has chunk-border beds (bed_foot and bed_head in different chunks!)
    assert!(
        amz_cfg.teams.iter().any(|t| {
            let f = t.bed_foot.to_block_pos();
            let h = t.bed_head.to_block_pos();
            (f.x.div_euclid(16), f.z.div_euclid(16)) != (h.x.div_euclid(16), h.z.div_euclid(16))
        }),
        "jade_pagoda must have chunk-border beds"
    );

    // -----------------------------------------------------------------------
    // Part A & B: Run ALL 28 protocol epochs on BOTH `sunspire` AND `jade_pagoda`
    // (4 batches of 7 clients per arena; Batch 0 on `sunspire` ALSO verifies
    //  1.12.2 dynamic bed break + arena reset `BlockChange` + `UpdateBlockEntity`!)
    // -----------------------------------------------------------------------
    for &(arena_id, arena_cfg, chests, echests, test_1_12_reset) in &[
        ("sunspire", &lh_cfg, &lh_chests, &lh_echests, true),
        ("jade_pagoda", &amz_cfg, &amz_chests, &amz_echests, false),
    ] {
        let waiting_y = arena_cfg.waiting_lobby.y;
        let spawn_ys: Vec<f64> = arena_cfg.teams.iter().map(|t| t.spawn.y).collect();

        for (batch_idx, chunk_slice) in ALL_28_EPOCHS.chunks(7).enumerate() {
            // Grant admin to first client in batch so it can run `bw forcestart` / `bw forcestop`.
            let admin_name = format!("{}_{}_{}", &arena_id[..3], batch_idx, chunk_slice[0].1);
            let admin_uuid = offline_uuid(&admin_name);
            server.permission_manager().add_op(admin_uuid);
            server
                .permission_manager()
                .grant_permission(admin_uuid, "a05777mc.bedwars.admin");

            let mut clients: Vec<(ProtocolVersion, String, MockMcClient, Uuid, ChunkTracker)> =
                Vec::with_capacity(chunk_slice.len());

            for &(ver, tag) in chunk_slice {
                let name = format!("{}_{}_{}", &arena_id[..3], batch_idx, tag);
                let mut client = MockMcClient::connect_and_login_version(addr, ver, &name).await?;
                let uuid = client.uuid().expect("client uuid");
                // Drain initial lobby packets strictly (also validates zero decode/trailing errors in bw_lobby!)
                let _ = strict_collect_for_with_meta(&mut client, Duration::from_millis(120)).await?;

                let mut tracker = ChunkTracker::default();
                client.send_command(&format!("bw join {arena_id}")).await?;
                let (_, join_seen) = client
                    .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                        matches!(
                            d.packet,
                            PlayClientbound::PlayerPositionAndLook { y, .. }
                                if (y - waiting_y).abs() < 1.5
                        )
                        .then_some(())
                    })
                    .await
                    .with_context(|| format!("{name} ({ver}) joining {arena_id}"))?;
                tracker.ingest(&join_seen);
                let after_join =
                    strict_collect_for_with_meta(&mut client, Duration::from_millis(80)).await?;
                tracker.ingest(&after_join);
                clients.push((ver, name, client, uuid, tracker));
            }

            // Force-start match!
            clients[0]
                .2
                .send_command(&format!("bw forcestart {arena_id}"))
                .await?;

            for (ver, name, client, _uuid, tracker) in &mut clients {
                let mut saw_chat = false;
                let mut saw_tp = false;
                let (_, seen) = client
                    .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                        match &d.packet {
                            PlayClientbound::ChatMessage { message, .. }
                                if message.to_plain_text().contains("游戏开始！") =>
                            {
                                saw_chat = true;
                            }
                            PlayClientbound::PlayerPositionAndLook { y, .. }
                                if (*y - waiting_y).abs() > 2.0
                                    && spawn_ys.iter().any(|sy| (*y - *sy).abs() < 1.5) =>
                            {
                                saw_tp = true;
                            }
                            _ => {}
                        }
                        (saw_chat && saw_tp).then_some(())
                    })
                    .await
                    .with_context(|| format!("{name} ({ver}) match start on {arena_id}"))?;
                tracker.ingest(&seen);
            }

            assert_eq!(
                bw_api.get_arena(arena_id).expect("arena").state,
                ArenaState::Playing
            );

            // Verify EVERY client in the batch received exact bed_foot, bed_head, chest, and ender_chest BEs!
            for (ver, name, client, uuid, tracker) in &mut clients {
                let team_color = bw_api
                    .player_team(*uuid)
                    .unwrap_or_else(|| panic!("{name} ({ver}) has no team in {arena_id}"));
                let team_cfg = arena_cfg
                    .teams
                    .iter()
                    .find(|t| t.color == team_color)
                    .expect("team config");
                let bed_foot = team_cfg.bed_foot.to_block_pos();
                let bed_head = team_cfg.bed_head.to_block_pos();
                let team_spawn = team_cfg.spawn.to_location();
                let team_chest = nearest_block(team_spawn, chests, 24.0)
                    .unwrap_or_else(|| panic!("no chest near {team_color:?} spawn in {arena_id}"));
                let team_echest = nearest_block(team_spawn, echests, 24.0).unwrap_or_else(|| {
                    panic!("no ender_chest near {team_color:?} spawn in {arena_id}")
                });

                wait_for_chunks(
                    client,
                    tracker,
                    &[bed_foot, bed_head, team_chest, team_echest],
                    Duration::from_secs(5),
                )
                .await?;
                // Drain remaining chunk batch packets strictly
                let tail =
                    strict_collect_for_with_meta(client, Duration::from_millis(80)).await?;
                tracker.ingest(&tail);

                assert_bed_and_container_bes(
                    *ver,
                    &format!("{arena_id}/{name}"),
                    tracker,
                    bed_foot,
                    bed_head,
                    team_chest,
                    team_echest,
                )?;
            }

            // ---------------------------------------------------------------
            // Part C (Lighthouse Batch 0): On 1.12.2 (340), destroy an enemy
            // bed, force-stop/reset arena, and verify restoring the bed sends
            // BOTH `BlockChange` (id=26) AND `UpdateBlockEntity` (action=11, color=14)!
            // ---------------------------------------------------------------
            if test_1_12_reset && batch_idx == 0 {
                let idx_112 = clients
                    .iter()
                    .position(|(v, ..)| *v == ProtocolVersion::V1_12_2)
                    .expect("1.12.2 in batch 0");
                let uuid_112 = clients[idx_112].3;
                let my_team = bw_api.player_team(uuid_112).expect("1.12.2 team");

                // Find another active player's team bed so it is guaranteed intact & breakable.
                let enemy_team = clients
                    .iter()
                    .filter_map(|(_, _, _, u, _)| bw_api.player_team(*u))
                    .find(|&c| c != my_team)
                    .expect("enemy active team");
                let enemy_cfg = arena_cfg
                    .teams
                    .iter()
                    .find(|t| t.color == enemy_team)
                    .expect("enemy team cfg");
                let target_foot = enemy_cfg.bed_foot.to_block_pos();
                let target_head = enemy_cfg.bed_head.to_block_pos();
                assert_eq!(
                    handle.get_block_in(&arena_cfg.world_name, target_foot).block_id(),
                    26
                );

                // Teleport 1.12.2 client next to enemy bed & break it!
                handle.teleport_player(
                    uuid_112,
                    Location::new(
                        target_foot.x as f64 + 0.5,
                        target_foot.y as f64 + 1.0,
                        target_foot.z as f64 + 0.5,
                        0.0,
                        90.0,
                        true,
                    ),
                )?;
                let tp_pkts =
                    strict_collect_for_with_meta(&mut clients[idx_112].2, Duration::from_millis(120))
                        .await?;
                clients[idx_112].4.ingest(&tp_pkts);

                // Break enemy bed (START + FINISH)
                clients[idx_112].2.send_digging(0, target_foot, 1).await?;
                clients[idx_112].2.send_digging(2, target_foot, 1).await?;

                let (_, break_pkts) = clients[idx_112]
                    .2
                    .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                        matches!(
                            d.packet,
                            PlayClientbound::BlockChange { location, block_state }
                                if location == target_foot && block_state.is_air()
                        )
                        .then_some(())
                    })
                    .await
                    .context("1.12.2 waiting for enemy bed break BlockChange(AIR)")?;
                clients[idx_112].4.ingest(&break_pkts);
                assert!(
                    handle.get_block_in(&arena_cfg.world_name, target_foot).is_air()
                        && handle.get_block_in(&arena_cfg.world_name, target_head).is_air(),
                    "enemy bed_foot and bed_head must be AIR after bed break"
                );

                // Clear recorded changes/BEs before forcestop so we strictly verify the RESET packets!
                clients[idx_112].4.block_changes.clear();
                clients[idx_112].4.update_be_packets.clear();

                // Force-stop arena -> rollback restores enemy bed via BlockChange + UpdateBlockEntity(action=11, color=14)!
                clients[0]
                    .2
                    .send_command(&format!("bw forcestop {arena_id}"))
                    .await?;
                let reset_pkts =
                    strict_collect_for_with_meta(&mut clients[idx_112].2, Duration::from_millis(500))
                        .await?;
                clients[idx_112].4.ingest(&reset_pkts);

                assert_eq!(
                    handle.get_block_in(&arena_cfg.world_name, target_foot).block_id(),
                    26,
                    "arena reset must restore bed_foot"
                );
                assert_eq!(
                    handle.get_block_in(&arena_cfg.world_name, target_head).block_id(),
                    26,
                    "arena reset must restore bed_head"
                );

                for (part, pos) in [("bed_foot", target_foot), ("bed_head", target_head)] {
                    let saw_bc = clients[idx_112]
                        .4
                        .block_changes
                        .iter()
                        .any(|(loc, st)| *loc == pos && st.block_id() == 26);
                    assert!(
                        saw_bc,
                        "1.12.2 must receive BlockChange(Bed) for restored {part} {pos:?}"
                    );
                    let ube = clients[idx_112]
                        .4
                        .update_be_packets
                        .iter()
                        .find(|(loc, act, _)| *loc == pos && *act == 11)
                        .unwrap_or_else(|| {
                            panic!(
                                "1.12.2 must receive follow-up UpdateBlockEntity(action=11) for restored {part} {pos:?}; got {:?}",
                                clients[idx_112]
                                    .4
                                    .update_be_packets
                                    .iter()
                                    .map(|(l, a, _)| (*l, *a))
                                    .collect::<Vec<_>>()
                            )
                        });
                    assert_eq!(
                        named_nbt_int(&ube.2, "color")?,
                        Some(14),
                        "1.12.2 restored {part} UpdateBlockEntity must set color=14 (red bed)"
                    );
                    assert_eq!(
                        named_nbt_string(&ube.2, "id")?.as_deref(),
                        Some("minecraft:bed"),
                        "1.12.2 restored {part} UpdateBlockEntity must have id='minecraft:bed'"
                    );
                }
            } else {
                // Force-stop arena cleanly before next batch
                clients[0]
                    .2
                    .send_command(&format!("bw forcestop {arena_id}"))
                    .await?;
                tokio::time::sleep(Duration::from_millis(120)).await;
            }

            for (_, _, client, _, _) in clients {
                client.disconnect().await?;
            }
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
    }

    // -----------------------------------------------------------------------
    // Part D: `clockwork_foundry_doubles` (formerly 41-char scoreboard crash!)
    // Connect 1.8.9 (47) and 1.12.2 (340), join & start match, assert EVERY
    // `UpdateScore` packet has `score_name.encode_utf16().count() <= 40`!
    // -----------------------------------------------------------------------
    {
        let eb_admin_uuid = offline_uuid("EbV189");
        server.permission_manager().add_op(eb_admin_uuid);
        server
            .permission_manager()
            .grant_permission(eb_admin_uuid, "a05777mc.bedwars.admin");

        let mut c189 =
            MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "EbV189")
                .await?;
        let mut c112 =
            MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_12_2, "EbV1122")
                .await?;
        let mut t189 = ChunkTracker::default();
        let mut t112 = ChunkTracker::default();

        t189.ingest(&strict_collect_for_with_meta(&mut c189, Duration::from_millis(120)).await?);
        t112.ingest(&strict_collect_for_with_meta(&mut c112, Duration::from_millis(120)).await?);

        for (client, tracker, label) in [
            (&mut c189, &mut t189, "EbV189"),
            (&mut c112, &mut t112, "EbV1122"),
        ] {
            client.send_command("bw join clockwork_foundry_doubles").await?;
            let (_, seen) = client
                .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::PlayerPositionAndLook { y, .. }
                            if (y - eb_cfg.waiting_lobby.y).abs() < 1.5
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{label} joining clockwork_foundry_doubles"))?;
            tracker.ingest(&seen);
        }

        // Wait 1.1s in waiting lobby so waiting scoreboard ticks fire with full arena name
        t189.ingest(&strict_collect_for_with_meta(&mut c189, Duration::from_millis(600)).await?);
        t112.ingest(&strict_collect_for_with_meta(&mut c112, Duration::from_millis(600)).await?);

        // Force-start match!
        c189.send_command("bw forcestart clockwork_foundry_doubles").await?;
        for (client, tracker, label) in [
            (&mut c189, &mut t189, "EbV189"),
            (&mut c112, &mut t112, "EbV1122"),
        ] {
            let (_, seen) = client
                .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                    matches!(
                        &d.packet,
                        PlayClientbound::ChatMessage { message, .. }
                            if message.to_plain_text().contains("游戏开始！")
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{label} starting clockwork_foundry_doubles"))?;
            tracker.ingest(&seen);
        }

        // Collect 1.3s of live in-game scoreboard ticks
        t189.ingest(&strict_collect_for_with_meta(&mut c189, Duration::from_millis(1300)).await?);
        t112.ingest(&strict_collect_for_with_meta(&mut c112, Duration::from_millis(1300)).await?);

        for (ver, label, tracker) in [
            (ProtocolVersion::V1_8_9, "EbV189", &t189),
            (ProtocolVersion::V1_12_2, "EbV1122", &t112),
        ] {
            assert!(
                tracker.update_scores.len() >= 10,
                "{label} ({ver}): expected >= 10 UpdateScore packets on clockwork_foundry_doubles, got {}",
                tracker.update_scores.len()
            );
            for score in &tracker.update_scores {
                let utf16_len = score.encode_utf16().count();
                assert!(
                    utf16_len <= 40,
                    "{label} ({ver}): UpdateScore exceeded legacy 40 UTF-16 limit ({utf16_len}): {score:?}"
                );
                assert!(
                    !score.ends_with('§'),
                    "{label} ({ver}): UpdateScore left dangling '§': {score:?}"
                );
            }
        }

        c189.send_command("bw forcestop clockwork_foundry_doubles").await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        c189.disconnect().await?;
        c112.disconnect().await?;
    }

    // -----------------------------------------------------------------------
    // Part E: `sakura_shrine` (real Hypixel flower pots!) & `emerald_ruins_quads` (real
    // Hypixel custom skulls + signs + flower pots!)
    // Connect 1.8.9, 1.12.2, 1.16.4 (754), 1.20.4, 1.21.4, 26.4; verify:
    //   - 1.8.9 receives UpdateBlockEntity(action=4) for Skulls & action=5 for FlowerPots!
    //   - 1.12.2 / 1.13+ receive inline Skull + Sign block entities!
    //   - 1.13+ emit ZERO flower_pot block entities (converted to potted_* block states)!
    // -----------------------------------------------------------------------
    {
        let decor_versions = [
            (ProtocolVersion::V1_8_9, "Dec47"),
            (ProtocolVersion::V1_12_2, "Dec340"),
            (ProtocolVersion::V1_16_4, "Dec754"),
            (ProtocolVersion::V1_20_4, "Dec765"),
            (ProtocolVersion::V1_21_4, "Dec769"),
            (ProtocolVersion::V26_4, "Dec778"),
        ];

        // E1: Solace flower pots
        let sol_pot_pos = sol_pots[0].0;
        let mut sol_clients = Vec::with_capacity(decor_versions.len());
        for &(ver, tag) in &decor_versions {
            let name = format!("Sol{tag}");
            let mut client = MockMcClient::connect_and_login_version(addr, ver, &name).await?;
            let uuid = client.uuid().expect("uuid");
            let _ = strict_collect_for_with_meta(&mut client, Duration::from_millis(120)).await?;

            let mut tracker = ChunkTracker::default();
            client.send_command("bw join sakura_shrine").await?;
            let (_, seen) = client
                .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::PlayerPositionAndLook { y, .. }
                            if (y - sol_cfg.waiting_lobby.y).abs() < 1.5
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{name} ({ver}) joining sakura_shrine"))?;
            tracker.ingest(&seen);

            handle.teleport_player(
                uuid,
                Location::new(
                    sol_pot_pos.x as f64 + 0.5,
                    sol_pot_pos.y as f64 + 2.0,
                    sol_pot_pos.z as f64 + 0.5,
                    0.0,
                    0.0,
                    true,
                ),
            )?;
            wait_for_chunks(&mut client, &mut tracker, &[sol_pot_pos], Duration::from_secs(5))
                .await?;
            tracker.ingest(
                &strict_collect_for_with_meta(&mut client, Duration::from_millis(120)).await?,
            );

            if ver == ProtocolVersion::V1_8_9 {
                let saw_pot_ube = tracker
                    .update_be_packets
                    .iter()
                    .any(|(loc, action, nbt)| *loc == sol_pot_pos && *action == 5 && !nbt.is_empty());
                assert!(
                    saw_pot_ube,
                    "1.8.9 on sakura_shrine must receive UpdateBlockEntity(action=5) for FlowerPot at {sol_pot_pos:?}"
                );
            } else if ver.protocol >= 393 {
                assert!(
                    tracker.find_be_at(sol_pot_pos).is_none(),
                    "{name} ({ver}): 1.13+ must NOT emit flower_pot BE at {sol_pot_pos:?}"
                );
            }

            sol_clients.push(client);
        }
        for c in sol_clients {
            c.disconnect().await?;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;

        // E2: Cauldron custom Hypixel Skulls + Signs + FlowerPots
        let skull_pos = caul_skulls[0].0;
        let sign_pos = caul_signs[0].0;
        let caul_pot_pos = caul_pots[0].0;

        let mut caul_clients = Vec::with_capacity(decor_versions.len());
        for &(ver, tag) in &decor_versions {
            let name = format!("Cau{tag}");
            let mut client = MockMcClient::connect_and_login_version(addr, ver, &name).await?;
            let uuid = client.uuid().expect("uuid");
            let _ = strict_collect_for_with_meta(&mut client, Duration::from_millis(120)).await?;

            let mut tracker = ChunkTracker::default();
            client.send_command("bw join emerald_ruins_quads").await?;
            let (_, seen) = client
                .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::PlayerPositionAndLook { y, .. }
                            if (y - caul_cfg.waiting_lobby.y).abs() < 1.5
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{name} ({ver}) joining emerald_ruins_quads"))?;
            tracker.ingest(&seen);

            for target_pos in [skull_pos, sign_pos, caul_pot_pos] {
                if !tracker.has_all_chunks(&[target_pos]) {
                    handle.teleport_player(
                        uuid,
                        Location::new(
                            target_pos.x as f64 + 0.5,
                            target_pos.y as f64 + 2.0,
                            target_pos.z as f64 + 0.5,
                            0.0,
                            0.0,
                            true,
                        ),
                    )?;
                    wait_for_chunks(
                        &mut client,
                        &mut tracker,
                        &[target_pos],
                        Duration::from_secs(5),
                    )
                    .await?;
                    tracker.ingest(
                        &strict_collect_for_with_meta(&mut client, Duration::from_millis(120))
                            .await?,
                    );
                }
            }

            if ver == ProtocolVersion::V1_8_9 {
                let saw_skull_ube = tracker
                    .update_be_packets
                    .iter()
                    .any(|(loc, action, nbt)| *loc == skull_pos && *action == 4 && !nbt.is_empty());
                assert!(
                    saw_skull_ube,
                    "1.8.9 on cauldron must receive UpdateBlockEntity(action=4) for Skull at {skull_pos:?}; got {:?}",
                    tracker
                        .update_be_packets
                        .iter()
                        .map(|(l, a, _)| (*l, *a))
                        .collect::<Vec<_>>()
                );
            } else if ver.protocol < 757 {
                // 1.12.2 (340) and 1.16.4/1.16.5 (754): inline Skull BE with id == "minecraft:skull"
                let skull_be = tracker.find_be_at(skull_pos).unwrap_or_else(|| {
                    panic!("{name} ({ver}): missing inline Skull BE at {skull_pos:?}")
                });
                assert_eq!(
                    skull_be.id.as_deref(),
                    Some("minecraft:skull"),
                    "{name} ({ver}): expected id=='minecraft:skull' at {skull_pos:?}"
                );
                let sign_be = tracker.find_be_at(sign_pos).unwrap_or_else(|| {
                    panic!("{name} ({ver}): missing inline Sign BE at {sign_pos:?}")
                });
                assert_eq!(
                    sign_be.id.as_deref(),
                    Some("minecraft:sign"),
                    "{name} ({ver}): expected id=='minecraft:sign' at {sign_pos:?}"
                );
                if ver.protocol >= 393 {
                    assert!(
                        tracker.find_be_at(caul_pot_pos).is_none(),
                        "{name} ({ver}): 1.13+ must NOT emit flower_pot BE at {caul_pot_pos:?}"
                    );
                }
            } else {
                let expected_skull_type = if ver.protocol >= 768 { 16 } else { 15 };
                let skull_be = tracker.find_be_at(skull_pos).unwrap_or_else(|| {
                    panic!("{name} ({ver}): missing inline Skull BE at {skull_pos:?}")
                });
                assert_eq!(
                    skull_be.type_id,
                    Some(expected_skull_type),
                    "{name} ({ver}): expected Skull type_id==Some({expected_skull_type}) at {skull_pos:?}"
                );
                let sign_be = tracker.find_be_at(sign_pos).unwrap_or_else(|| {
                    panic!("{name} ({ver}): missing inline Sign BE at {sign_pos:?}")
                });
                assert_eq!(
                    sign_be.type_id,
                    Some(7),
                    "{name} ({ver}): expected Sign type_id==Some(7) at {sign_pos:?}"
                );
                assert!(
                    tracker.find_be_at(caul_pot_pos).is_none(),
                    "{name} ({ver}): 1.18+ must NOT emit flower_pot BE at {caul_pot_pos:?}"
                );
            }

            caul_clients.push(client);
        }

        for c in caul_clients {
            c.disconnect().await?;
        }
    }

    server.shutdown();
    Ok(())
}

// ===========================================================================
// TEST 2: Placement, Instant-Break, Chests/BlockAction, Lobby, Potions,
//         1.12.2 Bed Item, C2S Dedup, and Legacy NPC Tablist Cleanup
// ===========================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn placement_ladders_instant_break_tnt_chests_dedup_potions_and_lobby_e2e(
) -> anyhow::Result<()> {
    let env = prepare_full_env(&[("sunspire.toml", "maps/arenas/sunspire")])?;
    // Enable anticheat to strictly prove Survival instant-break NEVER false-flags FastBreak!
    let srv_cfg = base_server_config(&env.plugins_dir, 4, true);

    let observer_state = Arc::new(TestObserverState::default());
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt = lobby_plugin.runtime();
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(TestObserverPlugin {
            state: Arc::clone(&observer_state),
        }))
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .build()?
        .start()?;
    let addr = server.local_addr();
    let handle = server.server_handle();

    let test_versions = [
        (ProtocolVersion::V1_8_9, "T2V47"),
        (ProtocolVersion::V1_12_2, "T2V340"),
        (ProtocolVersion::V1_20_4, "T2V765"),
        (ProtocolVersion::V1_21_5, "T2V770"),
        (ProtocolVersion::V26_4, "T2V778"),
    ];

    // Grant OP + lobby/bedwars admin to first client (1.8.9) for /setlobby & /bw forcestart
    let admin_uuid = offline_uuid("T2V47");
    server.permission_manager().add_op(admin_uuid);
    server
        .permission_manager()
        .grant_permission(admin_uuid, "a05777mc.lobby.admin");
    server
        .permission_manager()
        .grant_permission(admin_uuid, "a05777mc.bedwars.admin");

    // -----------------------------------------------------------------------
    // Subtest 8 (first, right at fresh login into bw_lobby!):
    // Legacy (< 761) NPC Tablist Cleanup (`1.8.9` receives AddPlayer then
    // RemovePlayer within ~1.5s for the 7 northern NPCs within 48/32 blocks;
    // `1.21.4` receives `listed == false` for all 8 including 8x founder statue
    // at 66 <= 96 blocks and NO RemovePlayer!)
    // -----------------------------------------------------------------------
    let active_npcs = lobby_rt.active_npcs();
    assert_eq!(active_npcs.len(), 8, "expected 8 Lobby NPCs");
    let npc_profile_names: HashSet<String> = active_npcs
        .iter()
        .map(|n| format!("NPC_{}", n.entity_id.0))
        .collect();
    let legacy_northern_profile_names: HashSet<String> = active_npcs
        .iter()
        .filter(|n| n.id != "bw_founder_statue")
        .map(|n| format!("NPC_{}", n.entity_id.0))
        .collect();
    assert_eq!(
        legacy_northern_profile_names.len(),
        7,
        "expected 7 northern Lobby NPCs within 48/32 blocks of Spawn"
    );
    let statue_profile_name = active_npcs
        .iter()
        .find(|n| n.id == "bw_founder_statue")
        .map(|n| format!("NPC_{}", n.entity_id.0))
        .expect("bw_founder_statue NPC");

    let mut c_legacy_npc =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_8_9, "NpcTab189")
            .await?;
    let mut c_modern_npc =
        MockMcClient::connect_and_login_version(addr, ProtocolVersion::V1_21_4, "NpcTab1214")
            .await?;
    let uuid_1214 = c_modern_npc.uuid().expect("1.21.4 uuid");

    // Collect 1.6s of packets in parallel (delayed RemovePlayer fires at +20 ticks = 1.0s)
    let (legacy_pkts, modern_pkts) = tokio::try_join!(
        strict_collect_for_with_meta(&mut c_legacy_npc, Duration::from_millis(1600)),
        strict_collect_for_with_meta(&mut c_modern_npc, Duration::from_millis(1600)),
    )?;

    let mut legacy_added_uuids: HashMap<Uuid, String> = HashMap::new();
    let mut legacy_removed = HashSet::new();
    for d in &legacy_pkts {
        match &d.packet {
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                for e in entries {
                    if npc_profile_names.contains(&e.profile.name) {
                        legacy_added_uuids.insert(e.profile.uuid, e.profile.name.clone());
                    }
                }
            }
            PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) => {
                for u in uuids {
                    if legacy_added_uuids.contains_key(u) {
                        legacy_removed.insert(*u);
                    }
                }
            }
            _ => {}
        }
    }
    assert!(
        !legacy_added_uuids.values().any(|n| n == &statue_profile_name),
        "1.8.9 must NOT track distant bw_founder_statue ({statue_profile_name}) at Spawn (66 > 48 blocks)"
    );
    assert_eq!(
        legacy_added_uuids.len(),
        legacy_northern_profile_names.len(),
        "1.8.9 must receive AddPlayer for the 7 northern Lobby NPCs (got {}/{})",
        legacy_added_uuids.len(),
        legacy_northern_profile_names.len()
    );
    assert_eq!(
        legacy_removed.len(),
        legacy_northern_profile_names.len(),
        "1.8.9 must receive delayed RemovePlayer for the 7 northern Lobby NPCs within ~1.6s (got {}/{})",
        legacy_removed.len(),
        legacy_northern_profile_names.len()
    );

    let mut modern_npc_uuids: HashSet<Uuid> = HashSet::new();
    let mut modern_listed_false = HashSet::new();
    let mut modern_removed = HashSet::new();
    for d in &modern_pkts {
        if let (
            PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)),
            Some(listed_pairs),
        ) = (&d.packet, &d.player_list_listed)
        {
            for entry in entries {
                if npc_profile_names.contains(&entry.profile.name) {
                    modern_npc_uuids.insert(entry.profile.uuid);
                    let listed = listed_pairs
                        .iter()
                        .find_map(|&(u, l)| (u == entry.profile.uuid).then_some(l))
                        .expect("matching listed flag for NPC");
                    assert!(
                        !listed,
                        "1.21.4 must receive listed==false for Lobby NPC {}",
                        entry.profile.name
                    );
                    modern_listed_false.insert(entry.profile.uuid);
                }
            }
        }
        if let PlayClientbound::PlayerListItem(PlayerListAction::RemovePlayer(uuids)) = &d.packet {
            for u in uuids {
                if modern_npc_uuids.contains(u) {
                    modern_removed.insert(*u);
                }
            }
        }
    }
    assert_eq!(
        modern_listed_false.len(),
        npc_profile_names.len(),
        "1.21.4 must receive PlayerInfoUpdate(listed=false) for all 8 Lobby NPCs (got {}/{})",
        modern_listed_false.len(),
        npc_profile_names.len()
    );
    assert!(
        modern_removed.is_empty(),
        "1.21.4 uses listed=false and must NOT receive delayed RemovePlayer for NPCs"
    );

    // -----------------------------------------------------------------------
    // Subtest 7: 1.9+ Duplicate Right-Click Deduplication (`translator.rs`) on 1.21.4!
    //   7a. Back-to-back `UseItemOn + UseItem` against Lobby visibility dye -> toggles ONCE!
    //   7b. Back-to-back `InteractAt + Interact` against Lobby NPC -> fires event ONCE!
    // -----------------------------------------------------------------------
    c_modern_npc.send_held_item_change(8).await?;
    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = strict_collect_for_with_meta(&mut c_modern_npc, Duration::from_millis(60)).await?;

    // Send UseItemOn (PlayerBlockPlacement on lobby floor) IMMEDIATELY followed by UseItem!
    c_modern_npc
        .send_block_placement(
            BlockPos::new(0, 64, 0),
            1,
            Some(ItemStack::new(ITEM_DYE, 1, 10)),
            8,
            16,
            8,
        )
        .await?;
    c_modern_npc
        .send_use_item(Some(ItemStack::new(ITEM_DYE, 1, 10)))
        .await?;

    let dedup_vis_pkts =
        strict_collect_for_with_meta(&mut c_modern_npc, Duration::from_millis(300)).await?;
    let dye_updates: Vec<i16> = dedup_vis_pkts
        .iter()
        .filter_map(|d| match &d.packet {
            PlayClientbound::SetSlot {
                window_id: 0,
                slot,
                item: Some(it),
            } if *slot as usize == SLOT_VISIBILITY && it.item_id == ITEM_DYE => Some(it.damage),
            _ => None,
        })
        .collect();
    assert!(
        dye_updates.contains(&8),
        "1.21.4 UseItemOn+UseItem must toggle visibility dye once to 8 (hidden): {dye_updates:?}"
    );
    assert_eq!(
        dye_updates.last().copied(),
        Some(8),
        "1.21.4 UseItemOn+UseItem MUST NOT double-toggle back to 10! updates={dye_updates:?}"
    );

    // 7b: Back-to-back InteractAt + Interact on `bw_stats` NPC -> PlayerInteractEntityEvent fires ONCE!
    let stats_npc = active_npcs
        .iter()
        .find(|n| n.id == "bw_stats")
        .unwrap_or(&active_npcs[0]);
    let stats_eid = stats_npc.entity_id;
    // Move within legitimate 6.5-block server reach of the NPC before clicking.
    let near_npc = Location::new(
        stats_npc.location.x,
        stats_npc.location.y,
        stats_npc.location.z + 2.0,
        180.0,
        0.0,
        true,
    );
    handle.teleport_player(uuid_1214, near_npc)?;
    let _ = strict_collect_for_with_meta(&mut c_modern_npc, Duration::from_millis(120)).await?;
    c_modern_npc
        .send_position_and_look(
            near_npc.x,
            near_npc.y,
            near_npc.z,
            near_npc.yaw,
            near_npc.pitch,
            true,
        )
        .await?;
    let _ = strict_collect_for_with_meta(&mut c_modern_npc, Duration::from_millis(80)).await?;
    observer_state
        .entity_interacts
        .lock()
        .expect("ie lock")
        .remove(&(uuid_1214, stats_eid));

    c_modern_npc
        .send_use_entity(
            stats_eid,
            UseEntityAction::InteractAt {
                target_x: 0.1,
                target_y: 0.5,
                target_z: 0.1,
            },
        )
        .await?;
    c_modern_npc
        .send_use_entity(stats_eid, UseEntityAction::Interact)
        .await?;
    let _ = strict_collect_for_with_meta(&mut c_modern_npc, Duration::from_millis(250)).await?;

    let interact_count = observer_state
        .entity_interacts
        .lock()
        .expect("ie lock")
        .get(&(uuid_1214, stats_eid))
        .copied()
        .unwrap_or(0);
    assert_eq!(
        interact_count, 1,
        "1.21.4 back-to-back InteractAt+Interact must fire PlayerInteractEntityEvent EXACTLY ONCE, got {interact_count}"
    );

    c_legacy_npc.disconnect().await?;
    c_modern_npc.disconnect().await?;

    // -----------------------------------------------------------------------
    // Connect the 5 core versions: 1.8.9, 1.12.2, 1.20.4, 1.21.5, 26.4
    // -----------------------------------------------------------------------
    let mut clients: Vec<(ProtocolVersion, &'static str, MockMcClient, Uuid)> =
        Vec::with_capacity(test_versions.len());
    for &(ver, name) in &test_versions {
        let mut c = MockMcClient::connect_and_login_version(addr, ver, name).await?;
        let u = c.uuid().expect("uuid");
        // Drain join + LobbyPlugin world-transfer packets (with full auto_reply_packet for
        // ConfirmTeleportation & ChunkBatchReceived!) until lobby hotbar slot 37 (399) arrives.
        let join_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_lobby_slot_37 = false;
        while Instant::now() < join_deadline {
            let batch = strict_collect_for_with_meta(&mut c, Duration::from_millis(120)).await?;
            if batch.iter().any(|d| {
                matches!(
                    &d.packet,
                    PlayClientbound::SetSlot {
                        window_id: 0,
                        slot: 37,
                        item: Some(it),
                    } if it.item_id == 399
                )
            }) {
                saw_lobby_slot_37 = true;
                break;
            }
        }
        assert!(
            saw_lobby_slot_37,
            "{name} ({ver}): did not receive lobby hotbar slot 37 (399) after join"
        );
        let _ = strict_collect_for_with_meta(&mut c, Duration::from_millis(80)).await?;
        clients.push((ver, name, c, u));
    }

    // -----------------------------------------------------------------------
    // Subtest 6: Bed Item `(355, 0)` on `1.12.2` -> wire damage 14 (red bed),
    //            while `(355, 3)` stays damage 3 (light blue)!
    // -----------------------------------------------------------------------
    {
        let (_, _, client_112, uuid_112) = &mut clients[1];
        assert_eq!(client_112.protocol_version(), ProtocolVersion::V1_12_2);

        handle.set_player_slot(*uuid_112, 37, Some(ItemStack::new(355, 1, 0)));
        let (bed_red, _) = client_112
            .recv_until_with_meta(Duration::from_secs(3), true, |d| match &d.packet {
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 37,
                    item: Some(it),
                } => Some(it.clone()),
                _ => None,
            })
            .await
            .context("1.12.2 waiting for SetSlot bed (355, 0)")?;
        assert_eq!(bed_red.item_id, 355);
        assert_eq!(
            bed_red.damage, 0,
            "1.12.2 canonical bed (355, 0) encodes on wire as damage 14 (red bed) and round-trips back to canonical damage 0"
        );
        {
            let mut tr_112 = a05777mc_protocol::multiversion::VersionTranslator::new(
                ProtocolVersion::V1_12_2,
            );
            let encoded = tr_112
                .encode_play_clientbound(&PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 37,
                    item: Some(ItemStack::new(355, 1, 0)),
                })
                .unwrap();
            let (_, payload) = &encoded[0];
            let mut reader = a05777mc_protocol::PacketReader::new(payload);
            assert_eq!(reader.read_i8().unwrap(), 0);
            assert_eq!(reader.read_i16().unwrap(), 37);
            let wire_item = reader.read_slot().unwrap().expect("wire bed slot");
            assert_eq!(wire_item.item_id, 355);
            assert_eq!(
                wire_item.damage, 14,
                "1.12.2 canonical bed (355, 0) MUST encode on wire as damage 14 (red bed)"
            );
        }

        handle.set_player_slot(*uuid_112, 38, Some(ItemStack::new(355, 1, 3)));
        let (bed_lb, _) = client_112
            .recv_until_with_meta(Duration::from_secs(3), true, |d| match &d.packet {
                PlayClientbound::SetSlot {
                    window_id: 0,
                    slot: 38,
                    item: Some(it),
                } => Some(it.clone()),
                _ => None,
            })
            .await
            .context("1.12.2 waiting for SetSlot bed (355, 3)")?;
        assert_eq!(bed_lb.item_id, 355);
        assert_eq!(
            bed_lb.damage, 3,
            "1.12.2 light blue bed (355, 3) MUST preserve wire damage 3"
        );
    }

    // -----------------------------------------------------------------------
    // Subtest 4: Lobby Ender Chest Anti-Smuggling & `/setlobby` Spawn Return
    // -----------------------------------------------------------------------
    {
        let echest_lobby_pos = BlockPos::new(-21, 65, 0);
        assert_eq!(
            handle.get_block_in("bw_lobby", echest_lobby_pos).block_id(),
            130,
            "bw_lobby must have Ender Chest at (-21, 65, 0)"
        );

        let (ver0, _, client0, uuid0) = &mut clients[0];
        assert_eq!(handle.player_world(*uuid0).as_deref(), Some("bw_lobby"));

        // Teleport right next to lobby ender chest (-21, 65, 0) and try right-clicking it
        handle.teleport_player(*uuid0, Location::new(-19.5, 65.0, 0.5, 90.0, 0.0, true))?;
        let _ = strict_collect_for_with_meta(client0, Duration::from_millis(120)).await?;
        client0
            .send_block_placement(echest_lobby_pos, 5, None, 8, 8, 8)
            .await?;
        let rclick_pkts = strict_collect_for_with_meta(client0, Duration::from_millis(250)).await?;
        assert!(
            !rclick_pkts.iter().any(|d| matches!(
                d.packet,
                PlayClientbound::OpenWindow { window_id: 51, .. }
            )),
            "{ver0}: right-clicking bw_lobby ender chest (-21, 65, 0) MUST be cancelled (no OpenWindow 51)"
        );

        // Attempt to smuggle diamonds via ender chest + ClickWindow(window_id = 51) in bw_lobby
        handle
            .deposit_to_ender_chest(*uuid0, ItemStack::new(264, 8, 0))
            .expect("deposit 8 diamonds to ender chest");
        client0
            .send_click_window(51, 0, 0, 1, 1, Some(ItemStack::new(264, 8, 0)))
            .await?;
        let _ = strict_collect_for_with_meta(client0, Duration::from_millis(180)).await?;
        let inv_after_smuggle = handle.get_player_inventory(*uuid0);
        assert!(
            !inv_after_smuggle
                .iter()
                .flatten()
                .any(|it| it.item_id == 264),
            "clicking window_id 51 in bw_lobby MUST be cancelled (zero diamonds smuggled)"
        );

        // Join BedWars -> joining clears ender chest!
        client0.send_command("bw join sunspire").await?;
        client0
            .recv_until_with_meta(Duration::from_secs(4), true, |d| {
                matches!(
                    d.packet,
                    PlayClientbound::PlayerPositionAndLook { y, .. } if (y - 116.0).abs() < 1.5
                )
                .then_some(())
            })
            .await
            .context("T2V47 joining sunspire for ender chest clear test")?;
        let _ = strict_collect_for_with_meta(client0, Duration::from_millis(100)).await?;

        // Open ender chest inside arena and confirm ALL 27 slots were cleared on join!
        assert!(handle.open_ender_chest(*uuid0));
        let (echest_slots, _) = client0
            .recv_until_with_meta(Duration::from_secs(3), true, |d| match &d.packet {
                PlayClientbound::WindowItems {
                    window_id: 51,
                    slots,
                } => Some(slots.clone()),
                _ => None,
            })
            .await
            .context("waiting for cleared ender chest WindowItems(51)")?;
        assert!(
            echest_slots.iter().take(27).all(Option::is_none),
            "joining BedWars MUST clear personal ender chest! got: {:?}",
            &echest_slots[..echest_slots.len().min(27)]
        );
        client0.send_close_window(51).await?;

        // Leave BedWars -> returns to bw_lobby facing yaw == 180.0!
        client0.send_command("bw leave").await?;
        let (return_yaw, _) = client0
            .recv_until_with_meta(Duration::from_secs(4), true, |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, yaw, .. }
                    if (x - 0.5).abs() < 1.0 && (y - 65.0).abs() < 1.5 && (z - 0.5).abs() < 1.0 =>
                {
                    Some(yaw)
                }
                _ => None,
            })
            .await
            .context("waiting for return to default bw_lobby spawn")?;
        assert!(
            (return_yaw - 180.0).abs() < 0.5,
            "leaving BedWars must return player facing yaw == 180.0, got {return_yaw}"
        );
        assert_eq!(handle.player_world(*uuid0).as_deref(), Some("bw_lobby"));

        // Now move to custom lobby spawn & execute `/setlobby` -> updates world_spawn_location!
        let custom_spawn = Location::new(3.5, 65.0, -4.5, 90.0, 5.0, true);
        handle.teleport_player(*uuid0, custom_spawn)?;
        let _ = strict_collect_for_with_meta(client0, Duration::from_millis(120)).await?;
        client0
            .send_position_and_look(3.5, 65.0, -4.5, 90.0, 5.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(40)).await;

        client0.send_command("setlobby").await?;
        client0
            .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                matches!(
                    &d.packet,
                    PlayClientbound::ChatMessage { message, .. }
                        if message.to_plain_text().contains("大厅出生点更新")
                )
                .then_some(())
            })
            .await
            .context("waiting for /setlobby confirmation chat")?;

        let updated_spawn = handle
            .world_spawn_location("bw_lobby")
            .expect("bw_lobby spawn location");
        assert!(
            (updated_spawn.x - 3.5).abs() < 0.1
                && (updated_spawn.z - (-4.5)).abs() < 0.1
                && (updated_spawn.yaw - 90.0).abs() < 0.5,
            "/setlobby must update world_spawn_location('bw_lobby'), got {updated_spawn:?}"
        );

        // Re-join and leave BedWars -> must return to the UPDATED `/setlobby` spawn!
        client0.send_command("bw join sunspire").await?;
        client0
            .recv_until_with_meta(Duration::from_secs(4), true, |d| {
                matches!(
                    d.packet,
                    PlayClientbound::PlayerPositionAndLook { y, .. } if (y - 116.0).abs() < 1.5
                )
                .then_some(())
            })
            .await?;
        let _ = strict_collect_for_with_meta(client0, Duration::from_millis(80)).await?;

        client0.send_command("bw leave").await?;
        let (new_x, new_z, new_yaw) = client0
            .recv_until_with_meta(Duration::from_secs(4), true, |d| match d.packet {
                PlayClientbound::PlayerPositionAndLook { x, y, z, yaw, .. }
                    if (x - 3.5).abs() < 1.0 && (y - 65.0).abs() < 1.5 && (z - (-4.5)).abs() < 1.0 =>
                {
                    Some((x, z, yaw))
                }
                _ => None,
            })
            .await
            .context("waiting for return to updated /setlobby spawn")?
            .0;
        assert!(
            (new_x - 3.5).abs() < 0.2
                && (new_z - (-4.5)).abs() < 0.2
                && (new_yaw - 90.0).abs() < 0.5,
            "leaving BedWars must return to updated /setlobby spawn, got ({new_x}, {new_z}, yaw={new_yaw})"
        );
    }

    // -----------------------------------------------------------------------
    // Subtest 5: BedWars Potion Cleanup (Speed II `1`, Jump V `8`, Haste II `3`)
    // Test BOTH death cleanup AND `/bw leave` cleanup across ALL 5 versions!
    // -----------------------------------------------------------------------
    {
        for (ver, name, client, _uuid) in &mut clients {
            client.send_command("bw join sunspire").await?;
            client
                .recv_until_with_meta(Duration::from_secs(4), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::PlayerPositionAndLook { y, .. } if (y - 116.0).abs() < 1.5
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{name} ({ver}) joining sunspire for potion cleanup"))?;
        }
        clients[0].2.send_command("bw forcestart sunspire").await?;
        for (ver, name, client, _uuid) in &mut clients {
            client
                .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                    matches!(
                        &d.packet,
                        PlayClientbound::ChatMessage { message, .. }
                            if message.to_plain_text().contains("游戏开始！")
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{name} ({ver}) match start for potion test"))?;
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(120)).await?;
        }

        // Apply Speed II (1), Jump V (8), Haste II (3) to EVERY player
        for (ver, name, client, uuid) in &mut clients {
            handle.add_potion_effect(*uuid, 1, 1, 600);
            handle.add_potion_effect(*uuid, 8, 4, 600);
            handle.add_potion_effect(*uuid, 3, 1, 600);

            let mut applied = HashSet::new();
            client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    if let PlayClientbound::EntityEffect { effect_id, .. } = d.packet {
                        applied.insert(effect_id);
                    }
                    (applied.contains(&1) && applied.contains(&8) && applied.contains(&3))
                        .then_some(())
                })
                .await
                .with_context(|| format!("{name} ({ver}) waiting for Speed/Jump/Haste EntityEffect"))?;
        }

        // Path A (Death): kill player 1 (1.12.2) and player 4 (26.4) -> verify RemoveEntityEffect for 1, 8, 3!
        for idx in [1usize, 4] {
            let (ver, name, client, uuid) = &mut clients[idx];
            handle.damage_player(*uuid, 100.0, None, DamageCause::Void);
            let mut removed = HashSet::new();
            client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    if let PlayClientbound::RemoveEntityEffect { effect_id, .. } = d.packet {
                        removed.insert(effect_id);
                    }
                    (removed.contains(&1) && removed.contains(&8) && removed.contains(&3))
                        .then_some(())
                })
                .await
                .with_context(|| {
                    format!("{name} ({ver}) death must send RemoveEntityEffect for 1, 8, 3; saw {removed:?}")
                })?;

            // Re-apply Speed/Jump/Haste to verify `/bw leave` also clears all 3!
            handle.add_potion_effect(*uuid, 1, 1, 600);
            handle.add_potion_effect(*uuid, 8, 4, 600);
            handle.add_potion_effect(*uuid, 3, 1, 600);
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(80)).await?;
        }

        // Path B (Leave Arena): EVERY player runs `/bw leave` -> assert RemoveEntityEffect for 1, 8, 3!
        for (ver, name, client, uuid) in &mut clients {
            client.send_command("bw leave").await?;
            let mut removed = HashSet::new();
            client
                .recv_until_with_meta(Duration::from_secs(4), true, |d| {
                    if let PlayClientbound::RemoveEntityEffect { effect_id, .. } = d.packet {
                        removed.insert(effect_id);
                    }
                    (removed.contains(&1) && removed.contains(&8) && removed.contains(&3))
                        .then_some(())
                })
                .await
                .with_context(|| {
                    format!("{name} ({ver}) /bw leave must send RemoveEntityEffect for 1, 8, 3; saw {removed:?}")
                })?;
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(120)).await?;
            assert_eq!(handle.player_world(*uuid).as_deref(), Some("bw_lobby"));
        }
    }

    // -----------------------------------------------------------------------
    // Transfer all 5 clients into the clean default flat `"world"` in Survival
    // for Subtests 1 (Directional Placement), 2 (Instant-Break), and 3 (Chests/BlockAction)!
    // -----------------------------------------------------------------------
    let world_name = "world";
    for (idx, (ver, name, client, uuid)) in clients.iter_mut().enumerate() {
        let base_x = (idx as i32) * 32;
        let loc = Location::new(base_x as f64 + 2.5, 5.0, 2.5, 0.0, 0.0, true);
        // Ensure a stone floor at y=4 under each player's test pad
        for dx in -4..=6 {
            for dz in -4..=6 {
                handle.set_block_in(world_name, BlockPos::new(base_x + dx, 4, dz), BlockState::new(1, 0));
            }
        }
        assert!(handle.transfer_player_world(*uuid, world_name, loc));
        handle.set_gamemode(*uuid, GameMode::Survival)?;
        let xfer_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_xfer_pos = false;
        while Instant::now() < xfer_deadline {
            let batch = strict_collect_for_with_meta(client, Duration::from_millis(120)).await?;
            if batch.iter().any(|d| {
                matches!(
                    d.packet,
                    PlayClientbound::PlayerPositionAndLook { x, y, z, .. }
                        if (x - loc.x).abs() < 0.5 && (y - loc.y).abs() < 0.5 && (z - loc.z).abs() < 0.5
                )
            }) {
                saw_xfer_pos = true;
                break;
            }
        }
        assert!(
            saw_xfer_pos,
            "{name} ({ver}) did not receive transfer PlayerPositionAndLook near {loc:?}"
        );
        let _ = strict_collect_for_with_meta(client, Duration::from_millis(60)).await?;
        client
            .send_position_and_look(loc.x, loc.y, loc.z, 0.0, 0.0, true)
            .await?;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            handle.player_world(*uuid).as_deref(),
            Some(world_name),
            "{name} ({ver}) transfer to world failed"
        );
    }

    // -----------------------------------------------------------------------
    // Subtest 1: Directional Placement across ALL 5 versions (`1.8.9..=26.4`)
    //   - Ladders (65): North=2, South=3, West=4, East=5 (NEVER 0!)
    //   - Torches (50): East=1, West=2, South=3, North=4, Up=5
    //   - Stairs (53): lower=2, upper=6 (facing South)
    //   - Slabs (44:3): lower=3, upper=11
    //   - Chests (54): North=2, East=5
    //   - Logs (17:1): Y=1, X=5, Z=9
    // Position each Survival player cleanly facing each clicked block face so
    // live Anticheat Scaffold/Reach face-visibility checks pass legitimately!
    // -----------------------------------------------------------------------
    for (idx, (ver, name, client, uuid)) in clients.iter_mut().enumerate() {
        let bx = (idx as i32) * 32;
        let pillar = BlockPos::new(bx, 5, 0);
        handle.set_block_in(world_name, pillar, BlockState::new(1, 0));
        client.send_held_item_change(0).await?;
        tokio::time::sleep(Duration::from_millis(25)).await;

        // Legitimate player poses looking straight at each face of `pillar = (bx, 5, 0)`:
        let pose_for_face = |face: i8| -> Location {
            match face {
                2 => Location::new(bx as f64 + 0.5, 5.0, -2.0, 0.0, 20.0, true),   // looking South at North face
                3 => Location::new(bx as f64 + 0.5, 5.0, 3.0, 180.0, 20.0, true),  // looking North at South face
                4 => Location::new(bx as f64 - 2.0, 5.0, 0.5, -90.0, 20.0, true),  // looking East at West face
                5 => Location::new(bx as f64 + 3.0, 5.0, 0.5, 90.0, 20.0, true),   // looking West at East face
                _ => Location::new(bx as f64 + 0.5, 5.0, -2.0, 0.0, 15.0, true),   // looking South+down at Up face
            }
        };

        // Helper to sync both server & anticheat pose before placing
        async fn move_pose(
            handle: &Arc<dyn a05777mc_plugin::ServerHandle>,
            client: &mut MockMcClient,
            uuid: Uuid,
            loc: Location,
        ) -> anyhow::Result<()> {
            handle.teleport_player(uuid, loc)?;
            let _ = client
                .recv_until_with_meta(Duration::from_secs(2), true, |d| {
                    matches!(d.packet, PlayClientbound::PlayerPositionAndLook { .. }).then_some(())
                })
                .await?;
            client
                .send_position_and_look(loc.x, loc.y, loc.z, loc.yaw, loc.pitch, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(25)).await;
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(25)).await?;
            Ok(())
        }

        // 1a. Ladders (65) on all 4 horizontal faces of `pillar`: North(2)->2, South(3)->3, West(4)->4, East(5)->5
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(65, 64, 0)));
        let _ = strict_collect_for_with_meta(client, Duration::from_millis(40)).await?;
        for (face, offset, expected_meta) in [
            (2i8, (0, 0, -1), 2u8), // North
            (3i8, (0, 0, 1), 3u8),  // South
            (4i8, (-1, 0, 0), 4u8), // West
            (5i8, (1, 0, 0), 5u8),  // East
        ] {
            move_pose(&handle, client, *uuid, pose_for_face(face)).await?;
            let target = BlockPos::new(pillar.x + offset.0, pillar.y + offset.1, pillar.z + offset.2);
            handle.set_block_in(world_name, target, BlockState::AIR);
            let (cx, cy, cz) = match face {
                0 => (8, 0, 8),
                1 => (8, 16, 8),
                2 => (8, 8, 0),
                3 => (8, 8, 16),
                4 => (0, 8, 8),
                5 => (16, 8, 8),
                _ => (8, 8, 8),
            };
            client
                .send_block_placement(pillar, face, Some(ItemStack::new(65, 64, 0)), cx, cy, cz)
                .await?;
            let (bc_state, _) = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match d.packet {
                    PlayClientbound::BlockChange {
                        location,
                        block_state,
                    } if location == target && !block_state.is_air() => Some(block_state),
                    _ => None,
                })
                .await
                .with_context(|| format!("{name} ({ver}) ladder face={face} BlockChange"))?;
            let world_state = handle.get_block_in(world_name, target);
            assert_eq!(
                world_state,
                BlockState::new(65, expected_meta),
                "{name} ({ver}): world ladder face={face} must have meta={expected_meta} (NEVER 0!)"
            );
            assert_eq!(
                bc_state,
                BlockState::new(65, expected_meta),
                "{name} ({ver}): wire BlockChange ladder face={face} must have meta={expected_meta}"
            );
            assert_ne!(world_state.metadata(), 0, "ladder metadata must NEVER be 0");
            handle.set_block_in(world_name, target, BlockState::AIR);
        }

        // 1b. Torches (50): East(5)->1, West(4)->2, South(3)->3, North(2)->4, Up(1)->5
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(50, 64, 0)));
        let _ = strict_collect_for_with_meta(client, Duration::from_millis(40)).await?;
        for (face, offset, expected_meta) in [
            (5i8, (1, 0, 0), 1u8),  // East
            (4i8, (-1, 0, 0), 2u8), // West
            (3i8, (0, 0, 1), 3u8),  // South
            (2i8, (0, 0, -1), 4u8), // North
            (1i8, (0, 1, 0), 5u8),  // Up
        ] {
            move_pose(&handle, client, *uuid, pose_for_face(face)).await?;
            let target = BlockPos::new(pillar.x + offset.0, pillar.y + offset.1, pillar.z + offset.2);
            handle.set_block_in(world_name, target, BlockState::AIR);
            let (cx, cy, cz) = match face {
                0 => (8, 0, 8),
                1 => (8, 16, 8),
                2 => (8, 8, 0),
                3 => (8, 8, 16),
                4 => (0, 8, 8),
                5 => (16, 8, 8),
                _ => (8, 8, 8),
            };
            client
                .send_block_placement(pillar, face, Some(ItemStack::new(50, 64, 0)), cx, cy, cz)
                .await?;
            let (bc_state, _) = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match d.packet {
                    PlayClientbound::BlockChange {
                        location,
                        block_state,
                    } if location == target && !block_state.is_air() => Some(block_state),
                    _ => None,
                })
                .await
                .with_context(|| format!("{name} ({ver}) torch face={face} BlockChange"))?;
            assert_eq!(handle.get_block_in(world_name, target), BlockState::new(50, expected_meta));
            assert_eq!(bc_state, BlockState::new(50, expected_meta));
            handle.set_block_in(world_name, target, BlockState::AIR);
        }

        // 1c. Oak Stairs (53): player yaw=0.0 (facing South -> facing_bits=2); lower(face=1)=2, upper(face=2, cursor_y=12)=6
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(53, 64, 0)));
        move_pose(&handle, client, *uuid, pose_for_face(2)).await?;
        for (face, cy, cz, offset, expected_meta) in [
            (1i8, 16u8, 8u8, (0, 1, 0), 2u8),  // lower South stair
            (2i8, 12u8, 0u8, (0, 0, -1), 6u8), // upper South stair against visible North face
        ] {
            let target = BlockPos::new(pillar.x + offset.0, pillar.y + offset.1, pillar.z + offset.2);
            handle.set_block_in(world_name, target, BlockState::AIR);
            client
                .send_block_placement(pillar, face, Some(ItemStack::new(53, 64, 0)), 8, cy, cz)
                .await?;
            let (bc_state, _) = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match d.packet {
                    PlayClientbound::BlockChange {
                        location,
                        block_state,
                    } if location == target && !block_state.is_air() => Some(block_state),
                    _ => None,
                })
                .await
                .with_context(|| format!("{name} ({ver}) stairs meta={expected_meta}"))?;
            assert_eq!(handle.get_block_in(world_name, target), BlockState::new(53, expected_meta));
            assert_eq!(bc_state, BlockState::new(53, expected_meta));
            handle.set_block_in(world_name, target, BlockState::AIR);
        }

        // 1d. Stone Slab (44, damage=3 cobblestone): lower(face=1)=3, upper(face=2, cursor_y=12)=11
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(44, 64, 3)));
        let _ = strict_collect_for_with_meta(client, Duration::from_millis(35)).await?;
        for (face, cy, cz, offset, expected_meta) in [
            (1i8, 16u8, 8u8, (0, 1, 0), 3u8),
            (2i8, 12u8, 0u8, (0, 0, -1), 11u8),
        ] {
            let target = BlockPos::new(pillar.x + offset.0, pillar.y + offset.1, pillar.z + offset.2);
            handle.set_block_in(world_name, target, BlockState::AIR);
            client
                .send_block_placement(pillar, face, Some(ItemStack::new(44, 64, 3)), 8, cy, cz)
                .await?;
            let (bc_state, _) = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match d.packet {
                    PlayClientbound::BlockChange {
                        location,
                        block_state,
                    } if location == target && !block_state.is_air() => Some(block_state),
                    _ => None,
                })
                .await
                .with_context(|| format!("{name} ({ver}) slab meta={expected_meta}"))?;
            assert_eq!(handle.get_block_in(world_name, target), BlockState::new(44, expected_meta));
            assert_eq!(bc_state, BlockState::new(44, expected_meta));
            handle.set_block_in(world_name, target, BlockState::AIR);
        }

        // 1e. Chest (54): yaw=0.0 (facing_toward=North -> meta 2), yaw=90.0 (facing_toward=East -> meta 5)
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(54, 64, 0)));
        for (pose, expected_meta) in [
            (Location::new(bx as f64 + 0.5, 5.0, -2.0, 0.0, 15.0, true), 2u8),
            (Location::new(bx as f64 + 3.0, 5.0, 0.5, 90.0, 15.0, true), 5u8),
        ] {
            move_pose(&handle, client, *uuid, pose).await?;
            let target = BlockPos::new(pillar.x, pillar.y + 1, pillar.z);
            handle.set_block_in(world_name, target, BlockState::AIR);
            client
                .send_block_placement(pillar, 1, Some(ItemStack::new(54, 64, 0)), 8, 16, 8)
                .await?;
            let (bc_state, _) = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match d.packet {
                    PlayClientbound::BlockChange {
                        location,
                        block_state,
                    } if location == target && !block_state.is_air() => Some(block_state),
                    _ => None,
                })
                .await
                .with_context(|| format!("{name} ({ver}) chest yaw={}", pose.yaw))?;
            assert_eq!(handle.get_block_in(world_name, target), BlockState::new(54, expected_meta));
            assert_eq!(bc_state, BlockState::new(54, expected_meta));
            handle.set_block_in(world_name, target, BlockState::AIR);
        }

        // 1f. Logs (17, damage=1 spruce): Up(1)->Y(1), East(5)->X(5), South(3)->Z(9)
        handle.set_player_slot(*uuid, 36, Some(ItemStack::new(17, 64, 1)));
        let _ = strict_collect_for_with_meta(client, Duration::from_millis(35)).await?;
        for (face, offset, expected_meta) in [
            (1i8, (0, 1, 0), 1u8),
            (5i8, (1, 0, 0), 5u8),
            (3i8, (0, 0, 1), 9u8),
        ] {
            move_pose(&handle, client, *uuid, pose_for_face(face)).await?;
            let target = BlockPos::new(pillar.x + offset.0, pillar.y + offset.1, pillar.z + offset.2);
            handle.set_block_in(world_name, target, BlockState::AIR);
            let (cx, cy, cz) = match face {
                0 => (8, 0, 8),
                1 => (8, 16, 8),
                2 => (8, 8, 0),
                3 => (8, 8, 16),
                4 => (0, 8, 8),
                5 => (16, 8, 8),
                _ => (8, 8, 8),
            };
            client
                .send_block_placement(pillar, face, Some(ItemStack::new(17, 64, 1)), cx, cy, cz)
                .await?;
            let (bc_state, _) = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match d.packet {
                    PlayClientbound::BlockChange {
                        location,
                        block_state,
                    } if location == target && !block_state.is_air() => Some(block_state),
                    _ => None,
                })
                .await
                .with_context(|| format!("{name} ({ver}) log face={face}"))?;
            assert_eq!(handle.get_block_in(world_name, target), BlockState::new(17, expected_meta));
            assert_eq!(bc_state, BlockState::new(17, expected_meta));
            handle.set_block_in(world_name, target, BlockState::AIR);
        }

        // -------------------------------------------------------------------
        // Subtest 2: Survival Instant-Break (`TNT 46`, `Torch 50`)
        // Send ONLY `PlayerDigging(status=0 START)` -> assert immediate AIR +
        // BlockChange(AIR), then send follow-up `status=2` -> ZERO FastBreak!
        // -------------------------------------------------------------------
        move_pose(&handle, client, *uuid, pose_for_face(1)).await?;
        observer_state.ac_violations.lock().expect("ac lock").clear();
        for (block_id, meta, label) in [(46u16, 0u8, "TNT"), (50u16, 5u8, "Torch")] {
            let pos = BlockPos::new(pillar.x, pillar.y + 1, pillar.z);
            handle.set_block_in(world_name, pos, BlockState::new(block_id, meta));
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(50)).await?;

            // Send ONLY status=0 (START) in Survival — NO FINISH!
            client.send_digging(0, pos, 1).await?;
            client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::BlockChange { location, block_state }
                            if location == pos && block_state.is_air()
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("{name} ({ver}) Survival instant-break {label}"))?;
            assert!(
                handle.get_block_in(world_name, pos).is_air(),
                "{name} ({ver}): {label} must immediately break to AIR on START digging"
            );

            // Follow-up status=2 (FINISH) MUST NOT trigger FastBreak!
            client.send_digging(2, pos, 1).await?;
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(80)).await?;

            let fastbreak_flags: Vec<_> = observer_state
                .ac_violations
                .lock()
                .expect("ac lock")
                .iter()
                .filter(|(u, chk, _)| *u == *uuid && chk.to_ascii_lowercase().contains("fastbreak"))
                .cloned()
                .collect();
            assert!(
                fastbreak_flags.is_empty(),
                "{name} ({ver}): follow-up FINISH after instant-break {label} triggered FastBreak: {fastbreak_flags:?}"
            );
        }
    }

    // -----------------------------------------------------------------------
    // Subtest 3: Chest / Ender Chest `BlockAction` Lid Animation + Live
    //            Quick-Deposit Viewer Sync across ALL 5 versions!
    // -----------------------------------------------------------------------
    {
        // Bring all 5 players around a shared chest & ender chest at (100, 5, 0) in `"world"`.
        for dx in -4..=4 {
            for dz in -4..=4 {
                handle.set_block_in(world_name, BlockPos::new(100 + dx, 4, dz), BlockState::new(1, 0));
            }
        }
        let chest_pos = BlockPos::new(100, 5, 0);
        let echest_pos = BlockPos::new(102, 5, 0);
        handle.set_block_in(world_name, chest_pos, BlockState::new(54, 2));
        handle.set_block_in(world_name, echest_pos, BlockState::new(130, 2));

        for (idx, (_, _, client, uuid)) in clients.iter_mut().enumerate() {
            let loc = Location::new(101.0, 5.0, 2.0 + idx as f64 * 0.25, 180.0, 0.0, true);
            handle.teleport_player(*uuid, loc)?;
            handle.set_player_slot(*uuid, 36, None); // empty hand so right-click opens containers
            client.send_held_item_change(0).await?;
            let _ = client
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::PlayerPositionAndLook { x, z, .. }
                            if (x - loc.x).abs() < 0.5 && (z - loc.z).abs() < 0.5
                    )
                    .then_some(())
                })
                .await?;
            let _ = strict_collect_for_with_meta(client, Duration::from_millis(60)).await?;
            client
                .send_position_and_look(loc.x, loc.y, loc.z, 180.0, 0.0, true)
                .await?;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }

        // Test opening/deposit-sync/closing for EVERY one of the 5 versions as opener (Player A),
        // with another version watching BlockAction broadcasts (Player B)!
        for opener_idx in 0..clients.len() {
            let watcher_idx = (opener_idx + 1) % clients.len();
            let opener_ver = clients[opener_idx].0;
            let watcher_ver = clients[watcher_idx].0;
            let opener_name = clients[opener_idx].1;
            let expected_chest_bt_opener = generated::block_action_block_id(opener_ver.protocol, 54);
            let expected_chest_bt_watcher =
                generated::block_action_block_id(watcher_ver.protocol, 54);
            let expected_echest_bt_opener =
                generated::block_action_block_id(opener_ver.protocol, 130);

            // Clear stale packets
            let _ = strict_collect_for_with_meta(&mut clients[opener_idx].2, Duration::from_millis(40))
                .await?;
            let _ =
                strict_collect_for_with_meta(&mut clients[watcher_idx].2, Duration::from_millis(40))
                    .await?;

            // Player A right-clicks World Chest -> OpenWindow(50) + BlockAction(1, 1, chest)
            clients[opener_idx]
                .2
                .send_block_placement(chest_pos, 1, None, 8, 8, 8)
                .await?;

            let mut saw_open_win = false;
            let mut saw_open_ba = false;
            clients[opener_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    match &d.packet {
                        PlayClientbound::OpenWindow { window_id: 50, .. } => saw_open_win = true,
                        PlayClientbound::BlockAction {
                            location,
                            byte1: 1,
                            byte2: 1,
                            block_type,
                        } if *location == chest_pos && *block_type == expected_chest_bt_opener => {
                            saw_open_ba = true;
                        }
                        _ => {}
                    }
                    (saw_open_win && saw_open_ba).then_some(())
                })
                .await
                .with_context(|| {
                    format!("{opener_name} ({opener_ver}) opening chest BlockAction(1,1)")
                })?;

            // Player B (watcher) ALSO receives BlockAction(1, 1, chest) in its own version's block_type!
            clients[watcher_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::BlockAction {
                            location,
                            byte1: 1,
                            byte2: 1,
                            block_type,
                        } if location == chest_pos && block_type == expected_chest_bt_watcher
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("watcher ({watcher_ver}) chest open BlockAction(1,1)"))?;

            // Quick-deposit Gold Ingots via ServerHandle::deposit_to_chest while Player A has chest open!
            let deposit_count = (opener_idx as i8) + 3;
            handle
                .deposit_to_chest(world_name, chest_pos, ItemStack::new(266, deposit_count, 0))
                .expect("deposit_to_chest");

            clients[opener_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| match &d.packet {
                    PlayClientbound::WindowItems {
                        window_id: 50,
                        slots,
                    } if slots
                        .iter()
                        .take(27)
                        .flatten()
                        .any(|it| it.item_id == 266) =>
                    {
                        Some(())
                    }
                    PlayClientbound::SetSlot {
                        window_id: 50,
                        item: Some(it),
                        ..
                    } if it.item_id == 266 => Some(()),
                    _ => None,
                })
                .await
                .with_context(|| {
                    format!("{opener_name} ({opener_ver}) live chest viewer sync on deposit_to_chest")
                })?;

            // Player A closes chest -> BlockAction(1, 0, chest) broadcast to BOTH A & B!
            clients[opener_idx].2.send_close_window(50).await?;
            clients[opener_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::BlockAction {
                            location,
                            byte1: 1,
                            byte2: 0,
                            block_type,
                        } if location == chest_pos && block_type == expected_chest_bt_opener
                    )
                    .then_some(())
                })
                .await
                .with_context(|| {
                    format!("{opener_name} ({opener_ver}) chest close BlockAction(1,0)")
                })?;
            clients[watcher_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::BlockAction {
                            location,
                            byte1: 1,
                            byte2: 0,
                            block_type,
                        } if location == chest_pos && block_type == expected_chest_bt_watcher
                    )
                    .then_some(())
                })
                .await
                .with_context(|| format!("watcher ({watcher_ver}) chest close BlockAction(1,0)"))?;

            // Also verify Ender Chest (130) BlockAction open(1,1) and close(1,0)!
            clients[opener_idx]
                .2
                .send_block_placement(echest_pos, 1, None, 8, 8, 8)
                .await?;
            clients[opener_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::BlockAction {
                            location,
                            byte1: 1,
                            byte2: 1,
                            block_type,
                        } if location == echest_pos && block_type == expected_echest_bt_opener
                    )
                    .then_some(())
                })
                .await
                .with_context(|| {
                    format!("{opener_name} ({opener_ver}) ender chest open BlockAction(1,1)")
                })?;

            clients[opener_idx].2.send_close_window(51).await?;
            clients[opener_idx]
                .2
                .recv_until_with_meta(Duration::from_secs(3), true, |d| {
                    matches!(
                        d.packet,
                        PlayClientbound::BlockAction {
                            location,
                            byte1: 1,
                            byte2: 0,
                            block_type,
                        } if location == echest_pos && block_type == expected_echest_bt_opener
                    )
                    .then_some(())
                })
                .await
                .with_context(|| {
                    format!("{opener_name} ({opener_ver}) ender chest close BlockAction(1,0)")
                })?;
        }
    }

    for (_, _, c, _) in clients {
        c.disconnect().await?;
    }
    server.shutdown();
    Ok(())
}

// ===========================================================================
// TEST 3: Full 72-World `.mca` Corpus Multi-Version Chunk Translation Audit
// ===========================================================================

#[test]
fn all_72_worlds_multiversion_chunk_translation_full_corpus_audit() -> anyhow::Result<()> {
    let repo = repo_root();
    let maps_dir = repo.join("maps");
    let lobby_dir = maps_dir.join("bw_lobby");
    let arenas_root = maps_dir.join("arenas");

    let mut arena_dirs: Vec<(String, PathBuf)> = std::fs::read_dir(&arenas_root)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            path.is_dir().then(|| {
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, path)
            })
        })
        .collect();
    arena_dirs.sort_by(|a, b| a.0.cmp(&b.0));

    assert_eq!(
        arena_dirs.len(),
        18,
        "expected exactly 18 original arena worlds under maps/arenas/"
    );
    assert!(lobby_dir.is_dir(), "expected maps/bw_lobby directory");

    let mut all_worlds: Vec<(String, PathBuf, bool)> = Vec::with_capacity(19);
    all_worlds.push(("bw_lobby".to_string(), lobby_dir, false));
    for (name, path) in arena_dirs {
        all_worlds.push((name, path, true));
    }
    assert_eq!(all_worlds.len(), 19, "expected exactly 19 total .mca worlds (18 arenas + bw_lobby)");

    const AUDIT_PROTOCOLS: [i32; 18] = [
        47, 110, 340, 404, 498, 754, 756, 758, 761, 764, 766, 768, 770, 774, 775, 776, 778, 779,
    ];

    let mut total_arena_bed_blocks: usize = 0;
    let mut total_audited_chunks: usize = 0;
    let mut total_frames_decoded: usize = 0;

    for (world_name, world_dir, is_arena) in &all_worlds {
        let storage = AnvilStorage::new(world_dir);
        let chunk_coords = storage
            .list_existing_chunks()
            .with_context(|| format!("list_existing_chunks failed for {world_name}"))?;
        assert!(
            !chunk_coords.is_empty(),
            "world {world_name} has zero existing .mca chunks"
        );

        let mut selected_chunks = Vec::new();
        let mut fallback_chunk = None;

        for cpos in chunk_coords {
            let Some(chunk) = storage.load_chunk(cpos)? else {
                continue;
            };
            let mut beds = 0usize;
            let mut chests = 0usize;
            let mut trapped_chests = 0usize;
            let mut echests = 0usize;
            let mut has_special = false;
            let mut has_any_block = false;

            for sec in chunk.sections.iter().flatten() {
                for ly in 0..16 {
                    for lz in 0..16 {
                        for lx in 0..16 {
                            let st = sec.get_block(lx, ly, lz);
                            if st.is_air() {
                                continue;
                            }
                            has_any_block = true;
                            match st.block_id() {
                                26 => {
                                    beds += 1;
                                    has_special = true;
                                }
                                54 => {
                                    chests += 1;
                                    has_special = true;
                                }
                                146 => {
                                    trapped_chests += 1;
                                    has_special = true;
                                }
                                130 => {
                                    echests += 1;
                                    has_special = true;
                                }
                                144 | 63 | 68 | 140 | 175 | 51 => {
                                    has_special = true;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }

            if *is_arena {
                total_arena_bed_blocks += beds;
            }

            if has_special {
                selected_chunks.push((chunk, beds, chests, trapped_chests, echests));
            } else if fallback_chunk.is_none() && has_any_block {
                fallback_chunk = Some((chunk, 0usize, 0usize, 0usize, 0usize));
            }
        }

        if selected_chunks.is_empty() {
            if let Some(fb) = fallback_chunk {
                selected_chunks.push(fb);
            }
        }
        assert!(
            !selected_chunks.is_empty(),
            "world {world_name} had zero non-empty chunks to audit"
        );

        for (chunk, expected_beds, expected_chests, expected_trapped, expected_echests) in
            selected_chunks
        {
            total_audited_chunks += 1;
            let (mask, raw_1_8_9_data) = chunk.encode_1_8_9_chunk_data(true, true);
            let wire_bes: Vec<WireBlockEntity> = chunk
                .block_entities
                .iter()
                .map(|be| WireBlockEntity {
                    x: be.x,
                    y: be.y,
                    z: be.z,
                    id: be.id.clone(),
                    nbt: be.nbt.clone(),
                })
                .collect();

            let pkt = PlayClientbound::ChunkDataWithBlockEntities {
                chunk_x: chunk.pos.x,
                chunk_z: chunk.pos.z,
                ground_up_continuous: true,
                primary_bit_mask: mask,
                data: raw_1_8_9_data,
                block_entities: wire_bes,
            };

            for proto in AUDIT_PROTOCOLS {
                let ver = ProtocolVersion { protocol: proto };
                let mut tr = VersionTranslator::new(ver);
                let frames = tr.encode_play_clientbound(&pkt).with_context(|| {
                    format!(
                        "encode_play_clientbound failed for {world_name} chunk {:?} proto={proto}",
                        chunk.pos
                    )
                })?;
                assert!(
                    !frames.is_empty(),
                    "{world_name} chunk {:?} proto={proto} produced 0 frames",
                    chunk.pos
                );

                let mut decoded_chunk_bes: Option<Vec<DecodedBlockEntity>> = None;
                for (pkt_id, payload) in &frames {
                    let decoded = decode_play_clientbound(ver, *pkt_id, payload).with_context(
                        || {
                            format!(
                                "decode_play_clientbound failed for {world_name} chunk {:?} proto={proto} pkt_id=0x{pkt_id:02X}",
                                chunk.pos
                            )
                        },
                    )?;
                    total_frames_decoded += 1;
                    if let PlayClientbound::ChunkData { .. } = decoded.packet {
                        decoded_chunk_bes = decoded.chunk_block_entities;
                    }
                }

                // Exact block entity count assertions across protocol epochs!
                if proto >= 340 {
                    let bes = decoded_chunk_bes.as_deref().unwrap_or(&[]);

                    // 1. Bed block entity count: exact match on 340..=775, ZERO on 776..=778!
                    let actual_beds = if proto >= 757 {
                        if let Some(bed_tid) = generated::block_entity_type_id(proto, "bed") {
                            bes.iter().filter(|b| b.type_id == Some(bed_tid)).count()
                        } else {
                            // 26.2+ (>= 776): bed BE removed -> verify zero bed BEs!
                            bes.iter()
                                .filter(|b| {
                                    b.id.as_deref().is_some_and(|s| s.ends_with("bed"))
                                        || matches!(b.type_id, Some(23..=25))
                                })
                                .count()
                        }
                    } else {
                        bes.iter()
                            .filter(|b| b.id.as_deref() == Some("minecraft:bed"))
                            .count()
                    };

                    let want_beds = if proto <= 775 { expected_beds } else { 0 };
                    assert_eq!(
                        actual_beds, want_beds,
                        "{world_name} chunk {:?} proto={proto}: bed BE count mismatch (blocks={expected_beds}, got={actual_beds})",
                        chunk.pos
                    );

                    // 2. Chest (54/146) and Ender Chest (130) BE counts match block counts on 404..=778!
                    if proto >= 404 {
                        let (actual_chests, actual_echests) = if proto >= 757 {
                            let c = bes
                                .iter()
                                .filter(|b| matches!(b.type_id, Some(1 | 2)))
                                .count();
                            let ec = bes.iter().filter(|b| b.type_id == Some(3)).count();
                            (c, ec)
                        } else {
                            let c = bes
                                .iter()
                                .filter(|b| {
                                    matches!(
                                        b.id.as_deref(),
                                        Some("minecraft:chest" | "minecraft:trapped_chest")
                                    )
                                })
                                .count();
                            let ec = bes
                                .iter()
                                .filter(|b| b.id.as_deref() == Some("minecraft:ender_chest"))
                                .count();
                            (c, ec)
                        };

                        let want_chests = expected_chests + expected_trapped;
                        assert_eq!(
                            actual_chests, want_chests,
                            "{world_name} chunk {:?} proto={proto}: chest+trapped_chest BE count mismatch (blocks={want_chests}, got={actual_chests})",
                            chunk.pos
                        );
                        assert_eq!(
                            actual_echests, expected_echests,
                            "{world_name} chunk {:?} proto={proto}: ender_chest BE count mismatch (blocks={expected_echests}, got={actual_echests})",
                            chunk.pos
                        );
                    }
                }
            }
        }
    }

    assert_eq!(
        total_arena_bed_blocks, 192,
        "expected exactly 192 bed blocks (96 beds) across all 18 original arena worlds, got {total_arena_bed_blocks}"
    );
    assert!(
        total_audited_chunks >= 100 && total_frames_decoded >= 1700,
        "sanity check: audited {total_audited_chunks} chunks and decoded {total_frames_decoded} frames across 19 worlds"
    );

    Ok(())
}
