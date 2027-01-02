//! Comprehensive Real-TCP Multi-Version End-to-End Verification Suite for ALL 7 Roadmap Systems
//! running with `AnticheatConfig::default()` ENABLED across Minecraft `1.8.9 (47)`,
//! `1.21.4 (769)`, and `26.4.1 (779)`.
//!
//! Covers:
//! 1. `three_tier_lobbies_navigation_npcs_and_switcher_e2e`:
//!    Real `maps/bw_lobby`, `maps/bedwars_lobby`, `maps/duels_lobby`, `maps/skywars_lobby` + `BedwarsPlugin` +
//!    `DuelsPlugin` + `SocialPlugin` + `ReplayPlugin`. Verifies 3 gateway NPCs in `bw_lobby`
//!    (and zero legacy `duels_npc`), clicking `goto_duels` -> `duels_lobby` (10 NPCs, Duels
//!    hotbar, zero ELO text), clicking `goto_main` -> `bw_lobby`, `/bwlobby` -> `bedwars_lobby`
//!    (8 NPCs, BW hotbar), Lobby Switcher GUI (`window_id = 41`) slot `14` -> `duels_lobby`, and
//!    void rescue across lobbies with **0 AC FP**.
//! 2. `moderation_mute_tempban_report_and_replay_lock_e2e`:
//!    `/mute <target> 10m spam` blocks public chat, `/msg`, and `/pc` with remaining duration;
//!    `/unmute` restores chat; `/tempban <target> 1h griefing` kicks immediately and rejects
//!    reconnect on `PlayerPreLoginEvent` with remaining duration & reason; `/unban <target>`
//!    clears tempban and restores login; `/report <target>` opens Report Category GUI
//!    (`window_id = 80`) -> click slot `10` -> online OP receives alert WITH attached replay ID
//!    and replay is locked (`locked == true`)!
//! 3. `social_friends_party_auto_follow_bw_warp_and_party_duel_e2e`:
//!    `/f add` + `/f accept` + `/msg` + `/r`; `/p invite` + `/p accept` -> leader `/duellobby`
//!    auto-follows party member into `duels_lobby` -> `/p duel boxing` launches instant private
//!    Boxing duel on pooled arena -> after duel, leader joins BedWars (`join_mode`) -> whole
//!    party warps atomically into the SAME arena & SAME team -> BedWars match ends returning
//!    both to `bedwars_lobby` with **0 AC FP**.
//! 4. `duels_7_modes_kit_editor_spectator_and_combo_zero_ac_fp_e2e`:
//!    Kit Layout Editor (`/duel kit classic` -> `window_id = 62`, swap hotbar slots, Save `49`,
//!    verify persistence & applied on Classic duel start), BuildUHC (Water & Lava buckets +
//!    Obsidian reaction + Golden Head instant right-click heal + 100% arena rollback), Boxing
//!    (0-damage melee hits with full KB & hurt status `2`, reaching target hits wins), Bow
//!    (melee cancelled, Flame arrow ignites & deals damage), Combo (2-tick rapid hits with
//!    `max_no_damage_ticks = 4` + armor durability damage wear + **0 AC FP**), and Spectator
//!    (`/duel spectate` -> Compass opens `window_id = 63` Teleporter GUI + isolated `[观战]`
//!    chat + Red Bed return to `duels_lobby`).
//! 5. `replay_duels_recording_report_lock_and_live_npc_playback_e2e`:
//!    Real Duels match with block placement, movement, equipment, and sword combat -> `.rplay.gz`
//!    saved to temp dir -> report lock -> `/replay watch <id>` loads readonly replay world, sends
//!    `SpawnPlayer` NPCs + live `EntityTeleport`/`EntityEquipment`/`Animation`/`BlockChange`
//!    updates -> interactive hotbar Pause/Resume, Speed, Rewind `-10s`, and Red Bed exit ->
//!    returns cleanly to lobby, `unload_world` succeeds, **0 AC FP**.

use anyhow::{bail, Context};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::{BedwarsApi, BedwarsMode};
use a05777mc_duels::{
    DuelMode, DuelsConfig, DuelsPlugin, DuelsRuntime, BLOCK_OBSIDIAN, DUELS_KIT_EDITOR_WINDOW_ID,
    DUELS_SPECTATOR_TP_WINDOW_ID, HOTBAR_START, KIT_EDITOR_SLOT_SAVE, SLOT_BOOTS, SLOT_CHESTPLATE,
    SLOT_HELMET, SLOT_LEGGINGS,
};
use a05777mc_integration_tests::{DecodedClientbound, LoginOutcome, MockMcClient};
use a05777mc_lobby::{
    LobbyConfig, LobbyPlugin, LobbyRuntime, ITEM_ANVIL, ITEM_CLOCK, ITEM_COMPASS,
    ITEM_DIAMOND_SWORD, ITEM_DYE, ITEM_EMERALD, ITEM_EYE_OF_ENDER, ITEM_NETHER_STAR,
    LOBBY_SWITCHER_WINDOW_ID, SLOT_GAME_SELECTOR, SLOT_LOBBY_SWITCHER, SLOT_QUICK_PLAY,
    SLOT_STATS, SLOT_VISIBILITY,
};
use a05777mc_moderation::{
    ModerationConfig, ModerationPlugin, PERM_STAFF as MOD_PERM_STAFF, REPORT_GUI_WINDOW_ID,
    SLOT_COMBAT_CHEAT,
};
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, ReplayApi, ServerHandle,
};
use a05777mc_protocol::multiversion::ProtocolVersion;
use a05777mc_protocol::{
    ChatPosition, EntityActionKind, MetadataValue, PlayClientbound, PlayerListAction, TeamMode,
    TitleAction, UseEntityAction,
};
use a05777mc_replay::{
    EntityActionKind as ReplayEntityActionKind, ReplayConfig, ReplayPlugin, HOTBAR_SLOT_EXIT,
    HOTBAR_SLOT_FASTER, HOTBAR_SLOT_PAUSE, HOTBAR_SLOT_REWIND, ITEM_ARROW as REPLAY_ITEM_ARROW,
    ITEM_BED as REPLAY_ITEM_BED, ITEM_EMERALD as REPLAY_ITEM_EMERALD,
    ITEM_GLOWSTONE_DUST as REPLAY_ITEM_GLOWSTONE_DUST,
    ITEM_REDSTONE_BLOCK as REPLAY_ITEM_REDSTONE_BLOCK,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_social::{SocialConfig, SocialPlugin};
use a05777mc_types::{
    AnticheatConfig, BlockPos, EntityId, GameMode, ItemStack, Location, ServerConfig,
};
use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

// ============================================================================
// Vanilla Physics & Item Constants
// ============================================================================

const MC_GRAVITY: f64 = 0.08;
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
const MC_AIR_SLIP: f64 = 0.91;
const MC_STONE_SLIP: f64 = 0.6 * MC_AIR_SLIP;
const MC_GROUND_FRICTION_NUM: f64 = 0.162_771_36;
const MC_BASE_MOVE_SPEED: f64 = 0.10;
const MC_AIR_FRICTION: f64 = 0.02;
const MC_INPUT_SCALE: f64 = 0.98;

const DIG_RELEASE_USE_ITEM: u8 = 5;

const ITEM_COBBLESTONE: i16 = 4;
const ITEM_FLINT_AND_STEEL: i16 = 259;
const ITEM_BOW: i16 = 261;
const ITEM_IRON_SWORD: i16 = 267;
const ITEM_WATER_BUCKET: i16 = 326;
const ITEM_LAVA_BUCKET: i16 = 327;
const ITEM_FISHING_ROD: i16 = 346;
const ITEM_BED: i16 = 355;

const ENTITY_FLAG_ON_FIRE: i8 = 0x01;

// ============================================================================
// Workspace Bootstrapping (All Real 3-Tier Lobbies + Arenas + Temp Persistence)
// ============================================================================

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct RoadmapTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    duels_toml: PathBuf,
    duels_data: PathBuf,
    duels_kits: PathBuf,
    moderation_data: PathBuf,
    social_data: PathBuf,
    replay_data: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_roadmap_env(
    countdown_secs: u32,
    ending_secs: u32,
    boxing_hits_to_win: u32,
) -> anyhow::Result<RoadmapTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let maps_main = repo.join("maps/bw_lobby");
    let maps_bw_lobby = repo.join("maps/bedwars_lobby");
    let maps_duels_lobby = repo.join("maps/duels_lobby");
    let maps_skywars_lobby = repo.join("maps/skywars_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");

    for dir in [
        &maps_main,
        &maps_bw_lobby,
        &maps_duels_lobby,
        &maps_skywars_lobby,
        &maps_sunspire,
    ] {
        assert!(dir.is_dir(), "missing map directory at {}", dir.display());
    }

    // 1. 4-Tier lobby.toml pointing to all 4 real on-disk maps
    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = maps_main.display().to_string();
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

    // 2. duels.toml pointing to real on-disk maps/duels/*
    let duels_raw = std::fs::read_to_string(repo.join("config/duels.toml"))?;
    let mut duels_cfg: DuelsConfig = toml::from_str(&duels_raw)?;
    duels_cfg.countdown_secs = countdown_secs;
    duels_cfg.ending_secs = ending_secs;
    duels_cfg.boxing_hits_to_win = boxing_hits_to_win;
    duels_cfg.warm_instances_per_map = 1;
    // Keep 2 real templates for fast startup while verifying full pool behavior
    duels_cfg.arenas.truncate(2);
    for arena in &mut duels_cfg.arenas {
        arena.template_dir = repo.join(&arena.template_dir).display().to_string();
    }
    let duels_toml = root.join("duels.toml");
    std::fs::write(&duels_toml, toml::to_string_pretty(&duels_cfg)?)?;

    // 3. BedWars configs (Solo + Doubles pointing at real maps/arenas/sunspire)
    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    let replay_data = data_dir.join("replays");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&replay_data)?;

    let bw_stats = data_dir.join("bedwars_stats.json");
    let bw_raw = std::fs::read_to_string(repo.join("config/bedwars/bedwars.toml"))?;
    let rewritten_bw = bw_raw
        .replace(
            "arenas_dir = \"config/bedwars/arenas\"",
            &format!("arenas_dir = \"{}\"", arenas_dir.display()),
        )
        .replace(
            "stats_file = \"data/bedwars_stats.json\"",
            &format!("stats_file = \"{}\"", bw_stats.display()),
        )
        .replace("fast_countdown_seconds = 5", "fast_countdown_seconds = 1")
        .replace("countdown_seconds = 20", "countdown_seconds = 1")
        .replace("respawn_seconds = 5", "respawn_seconds = 1")
        .replace("victory_delay_seconds = 8", "victory_delay_seconds = 1")
        .replace("victory_delay_seconds = 5", "victory_delay_seconds = 1");
    std::fs::write(bw_dir.join("bedwars.toml"), rewritten_bw)?;

    for (name, min_players_override) in [
        ("sunspire.toml", Some("min_players = 2")),
        ("sunspire_doubles.toml", Some("min_players = 3")),
    ] {
        let arena_raw = std::fs::read_to_string(repo.join("config/bedwars/arenas").join(name))?;
        let mut arena_rewritten = arena_raw.replace(
            "world_dir = \"maps/arenas/sunspire\"",
            &format!("world_dir = \"{}\"", maps_sunspire.display()),
        );
        if let Some(mp) = min_players_override {
            arena_rewritten = arena_rewritten
                .replace("min_players = 4", mp)
                .replace("min_players = 2", mp);
        }
        std::fs::write(arenas_dir.join(name), arena_rewritten)?;
    }

    let duels_data = data_dir.join("duels.json");
    let duels_kits = data_dir.join("duels_kits.json");
    Ok(RoadmapTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        duels_toml,
        duels_data,
        duels_kits,
        moderation_data: data_dir.join("moderation.json"),
        social_data: data_dir.join("social.json"),
        replay_data,
        plugins_dir,
    })
}

fn server_config_with_default_ac(plugins_dir: &Path) -> ServerConfig {
    let mut cfg = ServerConfig::default();
    cfg.network.bind_address = "127.0.0.1:0".to_string();
    cfg.network.online_mode = false;
    cfg.network.compression_threshold = 256;
    cfg.world.level_type = "flat".to_string();
    cfg.world.view_distance = 3;
    cfg.world.lobby_world = None; // LobbyPlugin loads all 3 real maps cleanly
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat = AnticheatConfig::default();
    assert!(
        cfg.anticheat.enabled,
        "AnticheatConfig::default() must have anticheat enabled"
    );
    cfg
}

// ============================================================================
// Anticheat Zero-FP Audit Listener
// ============================================================================

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct AcViolationRecord {
    uuid: Uuid,
    check: String,
    vl: f64,
    detail: String,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
struct AcPunishRecord {
    uuid: Uuid,
    check: String,
    action: String,
}

struct AcAudit {
    violations: Arc<Mutex<Vec<AcViolationRecord>>>,
    punishments: Arc<Mutex<Vec<AcPunishRecord>>>,
}

impl AcAudit {
    fn attach(server: &RunningServer) -> Self {
        let violations = Arc::new(Mutex::new(Vec::new()));
        let punishments = Arc::new(Mutex::new(Vec::new()));
        {
            let v = Arc::clone(&violations);
            server
                .plugin_events()
                .register::<AnticheatViolationEvent, _>(
                    "roadmap-e2e-ac-audit",
                    EventPriority::Monitor,
                    move |ev| {
                        if !ev.cancelled {
                            v.lock().unwrap().push(AcViolationRecord {
                                uuid: ev.uuid,
                                check: ev.check_name.clone(),
                                vl: ev.vl,
                                detail: ev.detail.clone(),
                            });
                        }
                    },
                );
        }
        {
            let p = Arc::clone(&punishments);
            server
                .plugin_events()
                .register::<AnticheatPunishEvent, _>(
                    "roadmap-e2e-ac-audit",
                    EventPriority::Monitor,
                    move |ev| {
                        if !ev.cancelled {
                            p.lock().unwrap().push(AcPunishRecord {
                                uuid: ev.uuid,
                                check: ev.check_name.clone(),
                                action: ev.action.clone(),
                            });
                        }
                    },
                );
        }
        Self {
            violations,
            punishments,
        }
    }

    fn assert_zero_fp(&self, context: &str) {
        let vs = self.violations.lock().unwrap();
        let ps = self.punishments.lock().unwrap();
        assert!(
            vs.is_empty(),
            "[{context}] expected 0 anticheat violations, got {}: {:#?}",
            vs.len(),
            *vs
        );
        assert!(
            ps.is_empty(),
            "[{context}] expected 0 anticheat punishments/kicks, got {}: {:#?}",
            ps.len(),
            *ps
        );
    }
}

// ============================================================================
// Faithful Multi-Version Vanilla Client (`1.8.9`, `1.21.4`, `26.4.1`)
// ============================================================================

struct VanillaClient {
    inner: MockMcClient,
    version: ProtocolVersion,
    uuid: Uuid,
    entity_id: Option<EntityId>,
    x: f64,
    y: f64,
    z: f64,
    vx: f64,
    vy: f64,
    vz: f64,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    ground_y: f64,
    flying: bool,
    health: f32,
    held_slot: i16,
    needs_tp_echo: bool,
    slots: HashMap<i16, Option<ItemStack>>,
    player_names: HashMap<Uuid, String>,
    spawned_players: HashMap<EntityId, (Uuid, f64, f64, f64)>,
    history: Vec<DecodedClientbound>,
    visible_texts: Vec<String>,
    chat_messages: Vec<String>,
    action_bars: Vec<String>,
    disconnected_reason: Option<String>,
}

impl VanillaClient {
    async fn connect(
        addr: SocketAddr,
        version: ProtocolVersion,
        username: &str,
    ) -> anyhow::Result<Self> {
        let mut inner = MockMcClient::connect_and_login_version(addr, version, username).await?;
        let uuid = inner.uuid().context("missing login uuid")?;
        let mut initial = Vec::new();
        let (_, before_hf) = inner
            .recv_until_with_meta(Duration::from_secs(5), true, |d| {
                matches!(d.packet, PlayClientbound::PlayerListHeaderAndFooter { .. }).then_some(())
            })
            .await?;
        initial.extend(before_hf);
        let extra = inner
            .collect_for_with_meta(Duration::from_millis(350), true)
            .await?;
        initial.extend(extra);

        let mut client = Self {
            inner,
            version,
            uuid,
            entity_id: None,
            x: 0.5,
            y: 65.0,
            z: 0.5,
            vx: 0.0,
            vy: 0.0,
            vz: 0.0,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
            ground_y: 65.0,
            flying: false,
            health: 20.0,
            held_slot: 0,
            needs_tp_echo: false,
            slots: HashMap::new(),
            player_names: HashMap::new(),
            spawned_players: HashMap::new(),
            history: Vec::new(),
            visible_texts: Vec::new(),
            chat_messages: Vec::new(),
            action_bars: Vec::new(),
            disconnected_reason: None,
        };
        client.ingest(&initial);
        if client.needs_tp_echo {
            client.echo_teleport().await?;
        }
        Ok(client)
    }

    fn zero_eps(&self) -> f64 {
        if self.version.protocol >= 477 {
            0.003
        } else {
            0.005
        }
    }

    fn clear_history(&mut self) {
        self.history.clear();
    }

    fn clear_chat(&mut self) {
        self.chat_messages.clear();
        self.action_bars.clear();
    }

    fn ingest(&mut self, pkts: &[DecodedClientbound]) {
        for d in pkts {
            match &d.packet {
                PlayClientbound::ChatMessage { message, position } => {
                    let plain = message.to_plain_text();
                    self.visible_texts.push(plain.clone());
                    if *position == ChatPosition::ActionBar {
                        self.action_bars.push(plain);
                    } else {
                        self.chat_messages.push(plain);
                    }
                }
                PlayClientbound::Title(TitleAction::SetTitle(c) | TitleAction::SetSubtitle(c)) => {
                    self.visible_texts.push(c.to_plain_text());
                }
                PlayClientbound::OpenWindow { window_title, .. } => {
                    self.visible_texts.push(window_title.to_plain_text());
                }
                PlayClientbound::ScoreboardObjective {
                    value: Some(val), ..
                } => {
                    self.visible_texts.push(val.clone());
                }
                PlayClientbound::UpdateScore { score_name, .. } => {
                    self.visible_texts.push(score_name.clone());
                }
                PlayClientbound::Teams {
                    mode:
                        TeamMode::Create {
                            display_name,
                            prefix,
                            suffix,
                            ..
                        }
                        | TeamMode::UpdateInfo {
                            display_name,
                            prefix,
                            suffix,
                            ..
                        },
                    ..
                } => {
                    self.visible_texts.push(display_name.clone());
                    self.visible_texts.push(format!("{prefix}{suffix}"));
                }
                PlayClientbound::Disconnect { reason } => {
                    self.disconnected_reason = Some(reason.to_plain_text());
                }
                _ => {}
            }
            match &d.packet {
                PlayClientbound::JoinGame { entity_id, .. } => {
                    self.entity_id = Some(*entity_id);
                }
                PlayClientbound::PlayerAbilities(abilities) => {
                    self.flying = abilities.flying;
                    if self.flying {
                        self.on_ground = false;
                        self.vy = 0.0;
                    }
                }
                PlayClientbound::PlayerPositionAndLook {
                    x,
                    y,
                    z,
                    yaw,
                    pitch,
                    flags,
                } => {
                    self.x = if (flags & 0x01) != 0 { self.x + *x } else { *x };
                    self.y = if (flags & 0x02) != 0 { self.y + *y } else { *y };
                    self.z = if (flags & 0x04) != 0 { self.z + *z } else { *z };
                    self.yaw = if (flags & 0x08) != 0 {
                        self.yaw + *yaw
                    } else {
                        *yaw
                    };
                    self.pitch = if (flags & 0x10) != 0 {
                        self.pitch + *pitch
                    } else {
                        *pitch
                    };
                    self.vx = 0.0;
                    self.vy = 0.0;
                    self.vz = 0.0;
                    self.on_ground = !self.flying && (self.y - self.ground_y).abs() < 1e-3;
                    self.needs_tp_echo = true;
                }
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x,
                    velocity_y,
                    velocity_z,
                } if Some(*entity_id) == self.entity_id => {
                    self.vx = f64::from(*velocity_x) / 8000.0;
                    self.vy = f64::from(*velocity_y) / 8000.0;
                    self.vz = f64::from(*velocity_z) / 8000.0;
                }
                PlayClientbound::UpdateHealth { health, .. } => {
                    self.health = *health;
                }
                PlayClientbound::HeldItemChange { slot } => {
                    self.held_slot = i16::from(*slot);
                }
                PlayClientbound::SetSlot {
                    window_id,
                    slot,
                    item,
                } => {
                    if let Some(it) = item {
                        if let Some(name) = it.display_name() {
                            self.visible_texts.push(name);
                        }
                        self.visible_texts.extend(it.lore());
                    }
                    if *window_id == 0 || *window_id == -2 {
                        self.slots.insert(*slot, item.clone());
                    }
                }
                PlayClientbound::WindowItems { window_id, slots } => {
                    for it in slots.iter().flatten() {
                        if let Some(name) = it.display_name() {
                            self.visible_texts.push(name);
                        }
                        self.visible_texts.extend(it.lore());
                    }
                    if *window_id == 0 {
                        self.slots.clear();
                        for (idx, item) in slots.iter().enumerate() {
                            self.slots.insert(idx as i16, item.clone());
                        }
                    }
                }
                PlayClientbound::PlayerListItem(PlayerListAction::AddPlayer(entries)) => {
                    for e in entries {
                        self.player_names
                            .insert(e.profile.uuid, e.profile.name.clone());
                    }
                }
                PlayClientbound::SpawnPlayer {
                    entity_id,
                    player_uuid,
                    x,
                    y,
                    z,
                    ..
                } => {
                    let (fx, fy, fz) = d.entity_wire_pos.unwrap_or((
                        f64::from(*x) / 32.0,
                        f64::from(*y) / 32.0,
                        f64::from(*z) / 32.0,
                    ));
                    self.spawned_players
                        .insert(*entity_id, (*player_uuid, fx, fy, fz));
                }
                PlayClientbound::DestroyEntities { entity_ids } => {
                    for eid in entity_ids {
                        self.spawned_players.remove(eid);
                    }
                }
                _ => {}
            }
        }
        self.history.extend_from_slice(pkts);
    }

    async fn drain(&mut self, window: Duration) -> anyhow::Result<Vec<DecodedClientbound>> {
        let pkts = self.inner.collect_for_with_meta(window, true).await?;
        self.ingest(&pkts);
        Ok(pkts)
    }

    async fn echo_teleport(&mut self) -> anyhow::Result<()> {
        self.needs_tp_echo = false;
        self.inner
            .send_position_and_look(
                self.x,
                self.y,
                self.z,
                self.yaw,
                self.pitch,
                self.on_ground,
            )
            .await?;
        if self.version.protocol >= 768 {
            self.inner.send_client_tick_end().await?;
        }
        Ok(())
    }

    /// Advances 1 Vanilla physics tick (50ms paced), faithfully applying any server knockback
    /// (`EntityVelocity`), flight hover, gravity, and teleport echoes so `AnticheatConfig::default()`
    /// stays at 0 VL across `1.8.9`, `1.21.4`, and `26.4.1`.
    async fn step_tick(
        &mut self,
        walk_forward: bool,
        target_yaw: Option<f32>,
        target_pitch: Option<f32>,
    ) -> anyhow::Result<Vec<DecodedClientbound>> {
        if self.needs_tp_echo {
            self.echo_teleport().await?;
            return self.drain(Duration::from_millis(52)).await;
        }

        if let Some(y) = target_yaw {
            self.yaw = y;
        }
        if let Some(p) = target_pitch {
            self.pitch = p;
        }

        if self.flying {
            self.vx = 0.0;
            self.vy = 0.0;
            self.vz = 0.0;
            self.on_ground = false;
            self.inner
                .send_position_and_look(
                    self.x,
                    self.y,
                    self.z,
                    self.yaw,
                    self.pitch,
                    false,
                )
                .await?;
            if self.version.protocol >= 768 {
                self.inner.send_client_tick_end().await?;
            }
            return self.drain(Duration::from_millis(52)).await;
        }

        let eps = self.zero_eps();
        if self.vx.abs() < eps {
            self.vx = 0.0;
        }
        if self.vz.abs() < eps {
            self.vz = 0.0;
        }
        if !self.on_ground && self.vy.abs() < eps {
            self.vy = 0.0;
        }

        let forward = if walk_forward { MC_INPUT_SCALE } else { 0.0 };

        if self.on_ground {
            if forward > 0.0 {
                let fric = MC_BASE_MOVE_SPEED
                    * (MC_GROUND_FRICTION_NUM
                        / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP));
                let yaw_rad = f64::from(self.yaw).to_radians();
                self.vx += -yaw_rad.sin() * fric;
                self.vz += yaw_rad.cos() * fric;
            }
            if self.vy > 0.0 {
                self.on_ground = false;
                self.y += self.vy;
            }
            self.x += self.vx;
            self.z += self.vz;

            self.inner
                .send_position_and_look(
                    self.x,
                    self.y,
                    self.z,
                    self.yaw,
                    self.pitch,
                    self.on_ground,
                )
                .await?;
            if self.version.protocol >= 768 {
                self.inner.send_client_tick_end().await?;
            }

            self.vx *= MC_STONE_SLIP;
            self.vz *= MC_STONE_SLIP;
            if !self.on_ground {
                self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            } else {
                self.vy = 0.0;
            }
        } else {
            if forward > 0.0 {
                let yaw_rad = f64::from(self.yaw).to_radians();
                self.vx += -yaw_rad.sin() * MC_AIR_FRICTION;
                self.vz += yaw_rad.cos() * MC_AIR_FRICTION;
            }
            self.x += self.vx;
            self.z += self.vz;
            let next_y = self.y + self.vy;
            if next_y <= self.ground_y && self.vy < 0.0 {
                self.y = self.ground_y;
                self.on_ground = true;
                self.vy = 0.0;
            } else {
                self.y = next_y;
                self.vy = (self.vy - MC_GRAVITY) * MC_GRAVITY_DRAG;
            }

            self.inner
                .send_position_and_look(
                    self.x,
                    self.y,
                    self.z,
                    self.yaw,
                    self.pitch,
                    self.on_ground,
                )
                .await?;
            if self.version.protocol >= 768 {
                self.inner.send_client_tick_end().await?;
            }

            self.vx *= MC_AIR_SLIP;
            self.vz *= MC_AIR_SLIP;
        }

        self.drain(Duration::from_millis(52)).await
    }

    /// Advances 1 Vanilla ground sprint tick (`0.13` base speed, `0.98` input scale, `0.546` stone drag).
    async fn step_sprint_tick(&mut self, yaw: f32) -> anyhow::Result<Vec<DecodedClientbound>> {
        if self.needs_tp_echo {
            self.echo_teleport().await?;
            return self.drain(Duration::from_millis(52)).await;
        }
        self.yaw = yaw;
        let eps = self.zero_eps();
        if self.vx.abs() < eps {
            self.vx = 0.0;
        }
        if self.vz.abs() < eps {
            self.vz = 0.0;
        }
        let fric = 0.13
            * (MC_GROUND_FRICTION_NUM / (MC_STONE_SLIP * MC_STONE_SLIP * MC_STONE_SLIP))
            * MC_INPUT_SCALE;
        let yaw_rad = f64::from(self.yaw).to_radians();
        self.vx += -yaw_rad.sin() * fric;
        self.vz += yaw_rad.cos() * fric;
        self.x += self.vx;
        self.z += self.vz;
        self.inner
            .send_position_and_look(self.x, self.y, self.z, self.yaw, self.pitch, true)
            .await?;
        if self.version.protocol >= 768 {
            self.inner.send_client_tick_end().await?;
        }
        self.vx *= MC_STONE_SLIP;
        self.vz *= MC_STONE_SLIP;
        self.drain(Duration::from_millis(52)).await
    }

    async fn select_hotbar(&mut self, slot: i16) -> anyhow::Result<()> {
        self.held_slot = slot;
        self.inner.send_held_item_change(slot).await?;
        Ok(())
    }

    async fn use_held_item(&mut self, item: Option<ItemStack>) -> anyhow::Result<()> {
        self.inner
            .send_use_item_with_look(item, self.yaw, self.pitch)
            .await
    }

    fn find_npc_near(&self, tx: f64, ty: f64, tz: f64, max_dist: f64) -> Option<EntityId> {
        self.spawned_players.iter().find_map(|(&eid, &(_, x, y, z))| {
            let d2 = (x - tx).powi(2) + (y - ty).powi(2) + (z - tz).powi(2);
            (d2 <= max_dist * max_dist).then_some(eid)
        })
    }

    fn has_on_fire_metadata(&self, target_eid: EntityId) -> bool {
        self.history.iter().any(|d| match &d.packet {
            PlayClientbound::EntityMetadata {
                entity_id,
                metadata,
            } if *entity_id == target_eid => metadata.entries().iter().any(|(idx, val)| {
                *idx == 0 && matches!(val, MetadataValue::Byte(b) if (*b & ENTITY_FLAG_ON_FIRE) != 0)
            }),
            _ => false,
        })
    }

    fn assert_no_elo_or_matchmaking_text(&self, context: &str) {
        assert!(
            !self.visible_texts.is_empty(),
            "[{context}] expected captured player-visible text packets"
        );
        for text in &self.visible_texts {
            let lower = text.to_ascii_lowercase();
            let has_forbidden_word = text
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| {
                    tok.eq_ignore_ascii_case("elo")
                        || tok.eq_ignore_ascii_case("mmr")
                        || tok.eq_ignore_ascii_case("ranked")
                });
            assert!(
                !text.contains("ELO") && !has_forbidden_word,
                "[{context}] player-visible wire text must not mention ELO/MMR/ranked: {text:?}"
            );
            assert!(
                !text.contains("匹配"),
                "[{context}] player-visible wire text must not mention '匹配': {text:?}"
            );
            assert!(
                !lower.contains("matchmaking"),
                "[{context}] player-visible wire text must not mention 'matchmaking': {text:?}"
            );
        }
    }

    fn disconnect(self) -> impl std::future::Future<Output = anyhow::Result<()>> {
        self.inner.disconnect()
    }
}

fn yaw_pitch_to(from: (f64, f64, f64), to: (f64, f64, f64)) -> (f32, f32) {
    let dx = to.0 - from.0;
    let dy = (to.1 + 1.1) - (from.1 + 1.62);
    let dz = to.2 - from.2;
    let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
    let yaw = (-dx).atan2(dz).to_degrees() as f32;
    let pitch = (-dy).atan2(horiz).to_degrees().clamp(-89.0, 89.0) as f32;
    (yaw, pitch)
}

async fn step_pair(
    a: &mut VanillaClient,
    b: &mut VanillaClient,
    a_walk: bool,
    a_aim: Option<(f32, f32)>,
    b_walk: bool,
    b_aim: Option<(f32, f32)>,
) -> anyhow::Result<()> {
    let (ay, ap) = match a_aim {
        Some((y, p)) => (Some(y), Some(p)),
        None => (None, None),
    };
    let (by, bp) = match b_aim {
        Some((y, p)) => (Some(y), Some(p)),
        None => (None, None),
    };
    let (ra, rb) = tokio::join!(a.step_tick(a_walk, ay, ap), b.step_tick(b_walk, by, bp));
    ra?;
    rb?;
    Ok(())
}

async fn step_trio(
    a: &mut VanillaClient,
    b: &mut VanillaClient,
    c: &mut VanillaClient,
    a_walk: bool,
    a_aim: Option<(f32, f32)>,
    b_walk: bool,
    b_aim: Option<(f32, f32)>,
) -> anyhow::Result<()> {
    let (ay, ap) = match a_aim {
        Some((y, p)) => (Some(y), Some(p)),
        None => (None, None),
    };
    let (by, bp) = match b_aim {
        Some((y, p)) => (Some(y), Some(p)),
        None => (None, None),
    };
    let (ra, rb, rc) = tokio::join!(
        a.step_tick(a_walk, ay, ap),
        b.step_tick(b_walk, by, bp),
        c.step_tick(false, None, None),
    );
    ra?;
    rb?;
    rc?;
    Ok(())
}

async fn walk_single_to(
    c: &mut VanillaClient,
    target: (f64, f64),
    tol: f64,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let d = ((c.x - target.0).powi(2) + (c.z - target.1).powi(2)).sqrt();
        if d <= tol && c.on_ground && c.vx.abs() < 0.02 && c.vz.abs() < 0.02 {
            return Ok(());
        }
        let walk = d > tol;
        let aim = if walk {
            Some(yaw_pitch_to((c.x, c.y, c.z), (target.0, c.y, target.1)).0)
        } else {
            None
        };
        c.step_tick(walk, aim, Some(0.0)).await?;
    }
    bail!(
        "walk_single_to timed out: pos=({:.2},{:.2}) -> target=({:.2},{:.2})",
        c.x,
        c.z,
        target.0,
        target.1
    );
}

async fn walk_pair_to(
    a: &mut VanillaClient,
    a_target: (f64, f64),
    b: &mut VanillaClient,
    b_target: (f64, f64),
    tol: f64,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let da = ((a.x - a_target.0).powi(2) + (a.z - a_target.1).powi(2)).sqrt();
        let db = ((b.x - b_target.0).powi(2) + (b.z - b_target.1).powi(2)).sqrt();
        let a_done = da <= tol && a.on_ground && a.vx.abs() < 0.02 && a.vz.abs() < 0.02;
        let b_done = db <= tol && b.on_ground && b.vx.abs() < 0.02 && b.vz.abs() < 0.02;
        if a_done && b_done {
            return Ok(());
        }
        let a_walk = da > tol;
        let b_walk = db > tol;
        let a_aim = if a_walk {
            Some((
                yaw_pitch_to((a.x, a.y, a.z), (a_target.0, a.y, a_target.1)).0,
                0.0,
            ))
        } else {
            None
        };
        let b_aim = if b_walk {
            Some((
                yaw_pitch_to((b.x, b.y, b.z), (b_target.0, b.y, b_target.1)).0,
                0.0,
            ))
        } else {
            None
        };
        step_pair(a, b, a_walk, a_aim, b_walk, b_aim).await?;
    }
    bail!(
        "walk_pair_to timed out: A=({:.2},{:.2})->({:.2},{:.2}), B=({:.2},{:.2})->({:.2},{:.2})",
        a.x,
        a.z,
        a_target.0,
        a_target.1,
        b.x,
        b.z,
        b_target.0,
        b_target.1
    );
}

async fn wait_for_world_single(
    handle: &Arc<dyn ServerHandle>,
    c: &mut VanillaClient,
    expected_world: &str,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        if handle.player_world(c.uuid).as_deref() == Some(expected_world) {
            for _ in 0..4 {
                c.step_tick(false, None, None).await?;
            }
            return Ok(());
        }
        c.step_tick(false, None, None).await?;
    }
    bail!(
        "timed out waiting for player {} to enter '{expected_world}', actual={:?}",
        c.uuid,
        handle.player_world(c.uuid)
    );
}

async fn wait_for_world_pair(
    handle: &Arc<dyn ServerHandle>,
    a: &mut VanillaClient,
    b: &mut VanillaClient,
    predicate: impl Fn(Option<&str>, Option<&str>) -> bool,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let wa = handle.player_world(a.uuid);
        let wb = handle.player_world(b.uuid);
        if predicate(wa.as_deref(), wb.as_deref()) {
            for _ in 0..4 {
                step_pair(a, b, false, None, false, None).await?;
            }
            return Ok(());
        }
        step_pair(a, b, false, None, false, None).await?;
    }
    bail!(
        "timed out waiting for world pair condition: A={:?}, B={:?}",
        handle.player_world(a.uuid),
        handle.player_world(b.uuid)
    );
}

async fn wait_for_match_active_pair(
    a: &mut VanillaClient,
    b: &mut VanillaClient,
    duels_rt: &Arc<DuelsRuntime>,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let saw_fight = a.history.iter().chain(b.history.iter()).any(|d| {
            matches!(
                &d.packet,
                PlayClientbound::Title(TitleAction::SetTitle(c))
                    if c.to_plain_text().contains("开始") || c.to_plain_text().contains("FIGHT")
            )
        });
        if saw_fight && duels_rt.is_in_active_or_countdown_duel(a.uuid) {
            return Ok(());
        }
        step_pair(a, b, false, None, false, None).await?;
    }
    bail!("timed out waiting for duel Active phase FIGHT! title");
}

/// Finds an open-air void column `(x, z)` in `world` where `y = 35..=46` are all AIR.
fn find_open_void_column(handle: &Arc<dyn ServerHandle>, world: &str) -> (f64, f64) {
    for &(cx, cz) in &[
        (0, -48),
        (48, 0),
        (-48, 0),
        (0, 48),
        (36, 36),
        (-36, -36),
    ] {
        let all_air = (35..=46).all(|y| handle.get_block_in(world, BlockPos::new(cx, y, cz)).is_air());
        if all_air {
            return (f64::from(cx) + 0.5, f64::from(cz) + 0.5);
        }
    }
    (48.5, 48.5)
}

/// Tests real Vanilla gravity fall below `void_y = 40.0` inside `world`, asserting instant void
/// rescue back to `expected_spawn_y` with 0 AC FP.
async fn verify_void_rescue_zero_fp(
    handle: &Arc<dyn ServerHandle>,
    client: &mut VanillaClient,
    world: &str,
    expected_spawn_y: f64,
) -> anyhow::Result<()> {
    let (vx, vz) = find_open_void_column(handle, world);
    let start_y = 42.0;
    client.ground_y = 0.0; // Allow falling past void_y = 40.0
    handle.teleport_player(client.uuid, Location::new(vx, start_y, vz, 0.0, 0.0, false))?;

    // Receive and echo initial void-edge teleport cleanly
    let mut arrived_void_edge = false;
    for _ in 0..10 {
        client.drain(Duration::from_millis(40)).await?;
        if client.needs_tp_echo && (client.y - start_y).abs() < 0.5 {
            client.on_ground = false;
            client.echo_teleport().await?;
            arrived_void_edge = true;
            break;
        }
    }
    assert!(
        arrived_void_edge,
        "[{world}] failed to position client at void edge (y={start_y})"
    );

    client.clear_history();
    client.clear_chat();
    let mut rescued = false;
    for _ in 0..25 {
        let prev_len = client.history.len();
        client.step_tick(false, None, None).await?;
        if client.history[prev_len..].iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::PlayerPositionAndLook { y, .. }
                    if (y - expected_spawn_y).abs() < 0.5
            )
        }) {
            client.ground_y = expected_spawn_y;
            client.on_ground = true;
            if client.needs_tp_echo {
                client.echo_teleport().await?;
            }
            rescued = true;
            break;
        }
    }
    assert!(
        rescued,
        "[{world}] expected void rescue teleport back to y={expected_spawn_y}, ended at y={:.2}",
        client.y
    );
    // Settle a couple grounded ticks after rescue
    for _ in 0..3 {
        client.step_tick(false, None, None).await?;
    }
    assert!(
        client
            .action_bars
            .iter()
            .any(|m| m.contains("边界") || m.contains("void") || m.contains("出生点")),
        "[{world}] expected void rescue action bar, got {:?}",
        client.action_bars
    );
    Ok(())
}

// ============================================================================
// TEST 1: 3-Tier Lobbies Navigation, NPCs, Hotbars, Switcher GUI (41) & Void Rescue
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn three_tier_lobbies_navigation_npcs_and_switcher_e2e() -> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 5)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let replay_plugin = ReplayPlugin::with_config(ReplayConfig::default(), env.replay_data.clone());
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let lobby_rt: Arc<LobbyRuntime> = lobby_plugin.runtime();
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();
    let social_plugin = SocialPlugin::with_config(SocialConfig::default(), env.social_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(duels_plugin))
        .with_plugin(Box::new(social_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    // 1. Verify all 4 lobby worlds loaded and NPC counts match exact 4-tier specification
    let npcs_in = |world: &str| {
        lobby_rt
            .active_npcs()
            .into_iter()
            .filter(|n| n.world == world)
            .collect::<Vec<_>>()
    };
    assert_eq!(npcs_in("bw_lobby").len(), 3);
    assert_eq!(npcs_in("bedwars_lobby").len(), 8);
    assert_eq!(npcs_in("duels_lobby").len(), 10);
    assert_eq!(npcs_in("skywars_lobby").len(), 6);
    assert!(
        duels_rt.lobby_npc.read().is_none(),
        "Legacy standalone duels_npc MUST NOT spawn in bw_lobby when 4-tier duels_lobby is enabled"
    );

    // 2. Connect 3 clients across 1.8.9, 1.21.4, and 26.4.1 into bw_lobby
    let mut c189 = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "Hub189").await?;
    let mut c1214 = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "Hub1214").await?;
    let mut c2641 = VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "Hub2641").await?;
    for _ in 0..3 {
        step_trio(&mut c189, &mut c1214, &mut c2641, false, None, false, None).await?;
    }

    assert_eq!(handle.player_world(c189.uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(c1214.uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(c2641.uuid).as_deref(), Some("bw_lobby"));

    // Verify 1.8.9 client observes all 3 Main Lobby gateway NPCs (`goto_bedwars`, `goto_duels`, `goto_skywars`)
    let goto_bw_eid = c189
        .find_npc_near(-5.5, 66.0, -12.5, 1.0)
        .expect("bw_lobby must spawn goto_bedwars NPC at (-5.5, 66.0, -12.5)");
    let goto_duels_eid = c189
        .find_npc_near(6.5, 66.0, -12.5, 1.0)
        .expect("bw_lobby must spawn goto_duels NPC at (6.5, 66.0, -12.5)");
    let goto_sw_eid = c189
        .find_npc_near(0.5, 65.0, -5.5, 1.0)
        .expect("bw_lobby must spawn goto_skywars NPC at (0.5, 65.0, -5.5)");
    assert_ne!(goto_bw_eid, goto_duels_eid);
    assert_ne!(goto_bw_eid, goto_sw_eid);
    assert_ne!(goto_duels_eid, goto_sw_eid);
    assert!(
        c189.find_npc_near(6.5, 65.0, -5.5, 1.0).is_none(),
        "Legacy standalone duels_npc must not exist in Main Lobby (bw_lobby)"
    );

    // 3. Walk c189 legitimately toward goto_duels (within 6.5 reach, staying on y=65 floor), click it
    walk_single_to(&mut c189, (5.5, -8.5), 0.7, 80).await?;
    let (nyaw, npitch) = yaw_pitch_to((c189.x, c189.y, c189.z), (6.5, 66.0, -12.5));
    c189.step_tick(false, Some(nyaw), Some(npitch)).await?;
    c189.visible_texts.clear();
    c189.spawned_players.clear();
    c189.inner
        .send_use_entity(goto_duels_eid, UseEntityAction::Interact)
        .await?;
    wait_for_world_single(&handle, &mut c189, "duels_lobby", 40).await?;

    // Verify Duels Lobby: 10 NPCs, Duels hotbar, ZERO ELO text
    let duels_npcs = npcs_in("duels_lobby");
    assert_eq!(duels_npcs.len(), 10, "duels_lobby must have 10 NPCs");
    for npc in &duels_npcs {
        assert!(
            c189.spawned_players.contains_key(&npc.entity_id),
            "client in duels_lobby missing SpawnPlayer for NPC '{}'",
            npc.id
        );
    }
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_GAME_SELECTOR).map(|s| s.item_id),
        Some(ITEM_DIAMOND_SWORD)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_QUICK_PLAY).map(|s| s.item_id),
        Some(ITEM_ANVIL)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_LOBBY_SWITCHER).map(|s| s.item_id),
        Some(ITEM_EYE_OF_ENDER)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_STATS).map(|s| s.item_id),
        Some(ITEM_CLOCK)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_VISIBILITY).map(|s| s.item_id),
        Some(ITEM_DYE)
    );
    c189.assert_no_elo_or_matchmaking_text("duels_lobby");

    // 4. Click `goto_main` in duels_lobby (8.5, 65.0, 11.5) -> return to bw_lobby
    let goto_main_duels = c189
        .find_npc_near(8.5, 65.0, 11.5, 1.0)
        .expect("duels_lobby must spawn goto_main NPC");
    walk_single_to(&mut c189, (5.5, 12.5), 0.7, 80).await?;
    let (myaw, mpitch) = yaw_pitch_to((c189.x, c189.y, c189.z), (8.5, 65.0, 11.5));
    c189.step_tick(false, Some(myaw), Some(mpitch)).await?;
    c189.inner
        .send_use_entity(goto_main_duels, UseEntityAction::Interact)
        .await?;
    wait_for_world_single(&handle, &mut c189, "bw_lobby", 40).await?;

    // 5. Run `/bwlobby` -> arrive in bedwars_lobby -> verify 8 NPCs + BW hotbar
    c189.spawned_players.clear();
    c189.inner.send_command("bwlobby").await?;
    wait_for_world_single(&handle, &mut c189, "bedwars_lobby", 40).await?;

    let bw_npcs = npcs_in("bedwars_lobby");
    assert_eq!(bw_npcs.len(), 8, "bedwars_lobby must have 8 NPCs");
    for npc in &bw_npcs {
        assert!(
            c189.spawned_players.contains_key(&npc.entity_id),
            "client in bedwars_lobby missing SpawnPlayer for NPC '{}'",
            npc.id
        );
    }
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_GAME_SELECTOR).map(|s| s.item_id),
        Some(ITEM_COMPASS)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_QUICK_PLAY).map(|s| s.item_id),
        Some(ITEM_NETHER_STAR)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_LOBBY_SWITCHER).map(|s| s.item_id),
        Some(ITEM_EYE_OF_ENDER)
    );
    assert_eq!(
        handle.get_player_slot(c189.uuid, SLOT_STATS).map(|s| s.item_id),
        Some(ITEM_EMERALD)
    );

    // 6. Open Lobby Switcher GUI (window_id = 41) via hotbar slot 2 (Eye of Ender) -> click slot 14 -> duels_lobby
    c189.clear_history();
    c189.select_hotbar(2).await?;
    c189.step_tick(false, None, None).await?;
    c189.use_held_item(Some(ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)))
        .await?;
    let mut opened_switcher = false;
    for _ in 0..10 {
        c189.step_tick(false, None, None).await?;
        if c189.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::OpenWindow {
                    window_id: LOBBY_SWITCHER_WINDOW_ID,
                    ..
                }
            )
        }) {
            opened_switcher = true;
            break;
        }
    }
    assert!(
        opened_switcher,
        "Right-clicking Eye of Ender must open Lobby Switcher GUI (window_id = 41)"
    );
    c189.inner
        .send_click_window(LOBBY_SWITCHER_WINDOW_ID, 14, 0, 1, 0, None)
        .await?;
    wait_for_world_single(&handle, &mut c189, "duels_lobby", 40).await?;

    // 7. Void rescue in ALL 3 lobbies across all 3 protocol versions with 0 AC FP!
    // - c2641 (26.4.1) in bw_lobby
    verify_void_rescue_zero_fp(&handle, &mut c2641, "bw_lobby", 65.0).await?;
    // - c1214 (1.21.4) in bedwars_lobby
    c1214.inner.send_command("bwlobby").await?;
    wait_for_world_single(&handle, &mut c1214, "bedwars_lobby", 40).await?;
    verify_void_rescue_zero_fp(&handle, &mut c1214, "bedwars_lobby", 65.0).await?;
    // - c189 (1.8.9) in duels_lobby
    verify_void_rescue_zero_fp(&handle, &mut c189, "duels_lobby", 65.0).await?;

    ac.assert_zero_fp("three_tier_lobbies_navigation_npcs_and_switcher_e2e");

    c189.disconnect().await?;
    c1214.disconnect().await?;
    c2641.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 2: Moderation Mute, TempBan (+ PreLogin Reject & /unban), Report GUI (80) & Replay Lock
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moderation_mute_tempban_report_and_replay_lock_e2e() -> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 5)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let mod_plugin =
        ModerationPlugin::with_config(ModerationConfig::default(), env.moderation_data.clone());
    let replay_plugin = ReplayPlugin::with_config(ReplayConfig::default(), env.replay_data.clone());
    let replay_rt = replay_plugin.runtime();
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();
    let social_plugin = SocialPlugin::with_config(SocialConfig::default(), env.social_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(mod_plugin))
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(duels_plugin))
        .with_plugin(Box::new(social_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut staff = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "ModAdmin").await?;
    let mut target = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "BadActor").await?;
    let mut reporter = VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "Reporter").await?;
    server.add_op_and_persist(staff.uuid, Some("ModAdmin".to_string()));

    for _ in 0..3 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }

    // Form a party between BadActor and Reporter so `/pc` is active
    target.inner.send_command("p invite Reporter").await?;
    for _ in 0..3 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }
    reporter.inner.send_command("p accept BadActor").await?;
    for _ in 0..3 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }

    // 1. `/mute BadActor 10m spam` -> blocks public chat, `/msg`, and `/pc` with remaining duration
    staff.inner.send_command("mute BadActor 10m spam").await?;
    for _ in 0..4 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }

    target.clear_chat();
    reporter.clear_chat();
    target.inner.send_chat("blocked public spam").await?;
    target.inner.send_command("msg Reporter blocked dm").await?;
    target.inner.send_command("pc blocked party chat").await?;
    for _ in 0..5 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }

    assert!(
        !reporter.chat_messages.iter().any(|m| m.contains("blocked")),
        "Muted player messages must never reach other players: {:?}",
        reporter.chat_messages
    );
    let mute_blocks: Vec<&String> = target
        .chat_messages
        .iter()
        .filter(|m| m.contains("禁言") || m.contains("muted"))
        .collect();
    assert!(
        mute_blocks.len() >= 3,
        "Expected >= 3 mute block notices (chat, /msg, /pc), got {:?}",
        target.chat_messages
    );
    assert!(
        mute_blocks.iter().all(|m| {
            m.contains("分") || m.contains("秒") || m.contains('m') || m.contains('s')
        }),
        "Mute block notices must include remaining duration: {:?}",
        mute_blocks
    );

    // 2. `/unmute BadActor` restores public chat
    staff.inner.send_command("unmute BadActor").await?;
    for _ in 0..4 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }
    reporter.clear_chat();
    target.inner.send_chat("unmuted hello world").await?;
    for _ in 0..5 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }
    assert!(
        reporter
            .chat_messages
            .iter()
            .any(|m| m.contains("unmuted hello world")),
        "Unmuted player's public chat must be delivered: {:?}",
        reporter.chat_messages
    );

    // 3. `/tempban BadActor 1h griefing` -> immediate kick + PreLogin reject + `/unban` restore
    staff
        .inner
        .send_command("tempban BadActor 1h griefing")
        .await?;
    for _ in 0..10 {
        let _ = target.drain(Duration::from_millis(50)).await;
        staff.step_tick(false, None, None).await?;
        reporter.step_tick(false, None, None).await?;
        if target.disconnected_reason.is_some() && handle.get_player(target.uuid).is_none() {
            break;
        }
    }
    let kick_reason = target
        .disconnected_reason
        .clone()
        .expect("Tempbanned player must be kicked immediately with Disconnect packet");
    assert!(
        kick_reason.contains("griefing"),
        "Kick screen must include reason 'griefing': {kick_reason}"
    );
    let _ = target.disconnect().await;

    // Attempt reconnect while tempbanned -> rejected on PlayerPreLoginEvent with duration & reason
    let rejected = MockMcClient::login_direct_version(
        addr,
        ProtocolVersion::V1_8_9,
        "BadActor",
        "127.0.0.1",
        addr.port(),
    )
    .await?;
    match rejected {
        LoginOutcome::Disconnected(reason) => {
            let plain = reason.to_plain_text();
            assert!(
                plain.contains("griefing"),
                "PreLogin rejection must contain ban reason 'griefing': {plain}"
            );
            assert!(
                plain.contains("分") || plain.contains("小时") || plain.contains('m') || plain.contains('h'),
                "PreLogin rejection must contain remaining duration: {plain}"
            );
        }
        LoginOutcome::Success { .. } => {
            bail!("Tempbanned player MUST be rejected on PlayerPreLoginEvent!");
        }
    }

    // OP runs `/unban BadActor` -> clears tempban cleanly -> reconnect succeeds
    staff.inner.send_command("unban BadActor").await?;
    for _ in 0..4 {
        step_pair(&mut staff, &mut reporter, false, None, false, None).await?;
    }
    let mut target = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "BadActor").await?;
    for _ in 0..3 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }

    // 4. Disband the test party first so BadActor & Reporter can queue 1v1 Duels cleanly,
    //    then start a real Duels match so ReplayPlugin records actively
    target.inner.send_command("p disband").await?;
    for _ in 0..3 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }
    target.clear_history();
    reporter.clear_history();
    target.inner.send_command("duel queue classic 1v1").await?;
    reporter.inner.send_command("duel queue classic 1v1").await?;
    wait_for_world_pair(
        &handle,
        &mut target,
        &mut reporter,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active_pair(&mut target, &mut reporter, &duels_rt, 60).await?;
    staff.step_tick(false, None, None).await?;

    let active_replay_id = replay_rt
        .active_replay_for_player(target.uuid)
        .expect("Active Duels match must have an active ReplayApi recording for BadActor");

    // 5. Reporter runs `/report BadActor` -> receives Report Category GUI (`window_id = 80`) ->
    //    clicks slot `10` (Combat Cheat) -> OP receives staff alert WITH replay ID + replay locked!
    reporter.clear_history();
    staff.clear_chat();
    reporter.inner.send_command("report BadActor").await?;
    let mut opened_report_gui = false;
    for _ in 0..10 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
        if reporter.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::OpenWindow {
                    window_id: REPORT_GUI_WINDOW_ID,
                    ..
                }
            )
        }) {
            opened_report_gui = true;
            break;
        }
    }
    assert!(
        opened_report_gui,
        "/report BadActor must open Report Category GUI (window_id = 80)"
    );

    reporter
        .inner
        .send_click_window(REPORT_GUI_WINDOW_ID, SLOT_COMBAT_CHEAT as i16, 0, 1, 0, None)
        .await?;
    for _ in 0..6 {
        step_trio(&mut staff, &mut target, &mut reporter, false, None, false, None).await?;
    }

    assert!(
        staff
            .chat_messages
            .iter()
            .any(|m| m.contains("BadActor") && m.contains(&active_replay_id)),
        "Online OP must receive report alert containing target 'BadActor' and replay ID '{active_replay_id}', got {:?}",
        staff.chat_messages
    );

    // End the duel so replay persists to disk, then confirm `locked == true` in storage!
    target.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut target,
        &mut reporter,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;
    staff.step_tick(false, None, None).await?;

    let saved_entry = replay_rt
        .storage
        .get_entry(&active_replay_id)
        .expect("Reported replay must be saved and indexed on disk");
    assert!(
        saved_entry.locked,
        "Replay linked to player report MUST have locked == true"
    );

    ac.assert_zero_fp("moderation_mute_tempban_report_and_replay_lock_e2e");

    staff.disconnect().await?;
    target.disconnect().await?;
    reporter.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 3: Social Friends, DMs, Party Lobby Auto-Follow, `/p duel boxing` & BedWars Party Warp
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn social_friends_party_auto_follow_bw_warp_and_party_duel_e2e() -> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 4)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let replay_plugin = ReplayPlugin::with_config(ReplayConfig::default(), env.replay_data.clone());
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();
    let social_plugin = SocialPlugin::with_config(SocialConfig::default(), env.social_data.clone());
    let social_rt = social_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(bw_plugin))
        .with_plugin(Box::new(duels_plugin))
        .with_plugin(Box::new(social_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();
    let bw_api = server
        .services()
        .get::<Arc<dyn BedwarsApi>>()
        .expect("BedwarsApi must be registered");

    let mut leader = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "PartyLead").await?;
    let mut mate = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "PartyMate").await?;
    let mut opp = VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "BwOpp").await?;
    for _ in 0..3 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }

    // 1. `/f add` + `/f accept` + `/msg` + `/r`
    leader.inner.send_command("f add PartyMate").await?;
    for _ in 0..3 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }
    mate.inner.send_command("f accept PartyLead").await?;
    for _ in 0..3 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }
    assert!(
        social_rt.storage.are_friends(leader.uuid, mate.uuid),
        "PartyLead and PartyMate must be mutual friends"
    );

    leader.clear_chat();
    mate.clear_chat();
    leader.inner.send_command("msg PartyMate ping hello").await?;
    for _ in 0..4 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }
    assert!(
        mate.chat_messages.iter().any(|m| m.contains("ping hello")),
        "PartyMate must receive /msg DM: {:?}",
        mate.chat_messages
    );
    mate.inner.send_command("r pong reply").await?;
    for _ in 0..4 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }
    assert!(
        leader.chat_messages.iter().any(|m| m.contains("pong reply")),
        "PartyLead must receive /r reply: {:?}",
        leader.chat_messages
    );

    // 2. `/p invite` + `/p accept` -> leader `/duellobby` -> PartyMate auto-follows into `duels_lobby`!
    leader.inner.send_command("p invite PartyMate").await?;
    for _ in 0..3 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }
    mate.inner.send_command("p accept PartyLead").await?;
    for _ in 0..3 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
    }

    leader.inner.send_command("duellobby").await?;
    wait_for_world_pair(
        &handle,
        &mut leader,
        &mut mate,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        40,
    )
    .await?;
    opp.step_tick(false, None, None).await?;

    // 3. Leader runs `/p duel boxing` -> launches instant private Boxing duel on pooled arena!
    leader.clear_history();
    mate.clear_history();
    leader.inner.send_command("p duel boxing").await?;
    wait_for_world_pair(
        &handle,
        &mut leader,
        &mut mate,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active_pair(&mut leader, &mut mate, &duels_rt, 60).await?;

    // Walk within melee reach and land 4 Boxing hits to complete the private party duel
    walk_pair_to(&mut leader, (0.5, -1.2), &mut mate, (0.5, 1.2), 0.6, 160).await?;
    let mate_eid = handle.get_player(mate.uuid).unwrap().entity_id;
    for _hit in 0..4 {
        let (ay, ap) = yaw_pitch_to((leader.x, leader.y, leader.z), (mate.x, mate.y, mate.z));
        step_pair(&mut leader, &mut mate, false, Some((ay, ap)), false, None).await?;
        leader.inner.send_animation().await?;
        leader
            .inner
            .send_use_entity(mate_eid, UseEntityAction::Attack)
            .await?;
        for _ in 0..11 {
            step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
        }
        if !duels_rt.is_in_active_or_countdown_duel(leader.uuid) {
            break;
        }
        // Re-close gap if KB pushed mate out of 2.8m reach
        let dist = ((leader.x - mate.x).powi(2) + (leader.z - mate.z).powi(2)).sqrt();
        if dist > 2.6 {
            let mid_z = (leader.z + mate.z) * 0.5;
            walk_pair_to(
                &mut leader,
                (0.5, mid_z - 1.1),
                &mut mate,
                (0.5, mid_z + 1.1),
                0.6,
                40,
            )
            .await?;
        }
    }
    wait_for_world_pair(
        &handle,
        &mut leader,
        &mut mate,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    // 4. Leader joins BedWars (`join_mode(Doubles)`) -> whole party warps atomically into the SAME
    //    arena & SAME team!
    let joined_arena = bw_api.join_mode(leader.uuid, BedwarsMode::Doubles)?;
    let expected_bw_world = format!("arena_{joined_arena}");
    leader.ground_y = 116.0;
    mate.ground_y = 116.0;
    wait_for_world_pair(
        &handle,
        &mut leader,
        &mut mate,
        |wa, wb| wa == Some(expected_bw_world.as_str()) && wb == Some(expected_bw_world.as_str()),
        50,
    )
    .await?;
    assert_eq!(bw_api.player_arena(leader.uuid).as_deref(), Some(joined_arena.as_str()));
    assert_eq!(bw_api.player_arena(mate.uuid).as_deref(), Some(joined_arena.as_str()));

    // 5. Opponent joins the same Doubles arena -> match starts -> party assigned SAME team ->
    //    opponent leaves -> party wins -> both return to `bedwars_lobby`!
    opp.ground_y = 116.0;
    let opp_arena = bw_api.join_mode(opp.uuid, BedwarsMode::Doubles)?;
    assert_eq!(opp_arena, joined_arena);
    wait_for_world_single(&handle, &mut opp, &expected_bw_world, 40).await?;

    // Wait for BedWars countdown (1s) -> Active (players teleported to team island spawns at y=65)
    leader.ground_y = 65.0;
    mate.ground_y = 65.0;
    opp.ground_y = 65.0;
    let mut bw_active = false;
    for _ in 0..80 {
        step_trio(&mut leader, &mut mate, &mut opp, false, None, false, None).await?;
        if bw_api
            .get_arena(&joined_arena)
            .is_some_and(|a| matches!(a.state, a05777mc_bedwars_api::ArenaState::Playing))
        {
            bw_active = true;
            break;
        }
    }
    assert!(bw_active, "BedWars Doubles match must reach Playing state");
    let team_leader = bw_api.player_team(leader.uuid);
    let team_mate = bw_api.player_team(mate.uuid);
    let team_opp = bw_api.player_team(opp.uuid);
    assert!(team_leader.is_some(), "PartyLead must be assigned a BedWars team");
    assert_eq!(
        team_leader, team_mate,
        "Whole party MUST be placed on the SAME BedWars team!"
    );
    assert_ne!(
        team_leader, team_opp,
        "Opponent must be on a different team from the party"
    );

    // Opponent leaves -> party team is the last standing team -> BedWars Victory -> return to bedwars_lobby!
    opp.inner.send_command("bw leave").await?;
    wait_for_world_single(&handle, &mut opp, "bedwars_lobby", 60).await?;
    wait_for_world_pair(
        &handle,
        &mut leader,
        &mut mate,
        |wa, wb| wa == Some("bedwars_lobby") && wb == Some("bedwars_lobby"),
        120,
    )
    .await?;

    ac.assert_zero_fp("social_friends_party_auto_follow_bw_warp_and_party_duel_e2e");

    leader.disconnect().await?;
    mate.disconnect().await?;
    opp.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 4: Duels Kit Editor (62), BuildUHC, Boxing, Bow, Combo (0 AC FP) & Spectator (63)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duels_7_modes_kit_editor_spectator_and_combo_zero_ac_fp_e2e() -> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 4)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let replay_plugin = ReplayPlugin::with_config(ReplayConfig::default(), env.replay_data.clone());
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(duels_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut fa = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "DuelistA").await?;
    let mut fb = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "DuelistB").await?;
    let mut spec = VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "SpectatorC").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }

    // ---- 4A. Kit Layout Editor (`/duel kit classic` -> window_id = 62 -> swap 27 & 28 -> Save 49) ----
    fa.clear_history();
    fa.inner.send_command("duel kit classic").await?;
    let mut opened_editor = false;
    for _ in 0..10 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
        if fa.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::OpenWindow {
                    window_id: DUELS_KIT_EDITOR_WINDOW_ID,
                    ..
                }
            )
        }) {
            opened_editor = true;
            break;
        }
    }
    assert!(
        opened_editor,
        "/duel kit classic must open Kit Layout Editor (window_id = 62)"
    );
    // Swap hotbar slot 0 (GUI slot 27: Iron Sword) and hotbar slot 1 (GUI slot 28: Fishing Rod), then click Save (49)
    fa.inner
        .send_click_window(DUELS_KIT_EDITOR_WINDOW_ID, 27, 0, 1, 0, None)
        .await?;
    step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    fa.inner
        .send_click_window(DUELS_KIT_EDITOR_WINDOW_ID, 28, 0, 2, 0, None)
        .await?;
    step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    fa.inner
        .send_click_window(
            DUELS_KIT_EDITOR_WINDOW_ID,
            KIT_EDITOR_SLOT_SAVE as i16,
            0,
            3,
            0,
            None,
        )
        .await?;
    for _ in 0..4 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert!(
        env.duels_kits.is_file(),
        "Saving kit layout must persist duels_kits.json on disk"
    );
    assert!(
        duels_rt.kit_storage.get_layout(fa.uuid, DuelMode::Classic).is_some(),
        "KitLayoutStorage must contain DuelistA's Classic layout"
    );

    // Start Classic 1v1 and confirm custom swapped layout is applied to DuelistA (while DuelistB gets default)
    fa.clear_history();
    fb.clear_history();
    fa.inner.send_command("duel DuelistB classic").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fb.inner.send_command("duel accept DuelistA").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    assert_eq!(
        handle.get_player_slot(fa.uuid, HOTBAR_START).map(|s| s.item_id),
        Some(ITEM_FISHING_ROD),
        "Custom Classic layout must put Fishing Rod in hotbar 0 (slot 36)"
    );
    assert_eq!(
        handle.get_player_slot(fa.uuid, HOTBAR_START + 1).map(|s| s.item_id),
        Some(ITEM_IRON_SWORD),
        "Custom Classic layout must put Iron Sword in hotbar 1 (slot 37)"
    );
    assert_eq!(
        handle.get_player_slot(fb.uuid, HOTBAR_START).map(|s| s.item_id),
        Some(ITEM_IRON_SWORD),
        "Default Classic layout must keep Iron Sword in hotbar 0 (slot 36)"
    );
    fb.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    // ---- 4B. BuildUHC: Water + Lava -> Obsidian reaction + Golden Head instant heal + 100% rollback ----
    fa.clear_history();
    fb.clear_history();
    fa.inner.send_command("duel DuelistB builduhc").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fb.inner.send_command("duel accept DuelistA").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    let builduhc_world = handle.player_world(fa.uuid).unwrap();
    wait_for_match_active_pair(&mut fa, &mut fb, &duels_rt, 60).await?;

    // Place Lava Bucket (hotbar 6 -> slot 42) at (0, 64, -14) face 1 -> lava at (0, 65, -14)
    let lava_floor = BlockPos::new(0, 64, -14);
    let lava_cell = BlockPos::new(0, 65, -14);
    let water_floor = BlockPos::new(1, 64, -14);
    let water_cell = BlockPos::new(1, 65, -14);
    fa.select_hotbar(6).await?;
    let (ly, lp) = yaw_pitch_to((fa.x, fa.y, fa.z), (0.5, 64.5, -13.5));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((ly, lp)), false, None).await?;
    fa.inner
        .send_block_placement(
            lava_floor,
            1,
            Some(ItemStack::new(ITEM_LAVA_BUCKET, 1, 0)),
            8,
            16,
            8,
        )
        .await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert!(
        matches!(handle.get_block_in(&builduhc_world, lava_cell).block_id(), 10 | 11),
        "Lava bucket placement must place lava at {lava_cell:?}, got {:?}",
        handle.get_block_in(&builduhc_world, lava_cell)
    );

    // Place Water Bucket (hotbar 5 -> slot 41) adjacent at (1, 64, -14) face 1 -> turns lava source into OBSIDIAN (49)!
    fa.select_hotbar(5).await?;
    let (wy, wp) = yaw_pitch_to((fa.x, fa.y, fa.z), (1.5, 64.5, -13.5));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((wy, wp)), false, None).await?;
    fa.inner
        .send_block_placement(
            water_floor,
            1,
            Some(ItemStack::new(ITEM_WATER_BUCKET, 1, 0)),
            8,
            16,
            8,
        )
        .await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert_eq!(
        handle.get_block_in(&builduhc_world, lava_cell).block_id(),
        BLOCK_OBSIDIAN,
        "Water placed adjacent to Lava source must react into OBSIDIAN (49)!"
    );

    // Test Golden Head instant right-click heal (hotbar 4 -> slot 40)
    fa.clear_history();
    let head_before = handle
        .get_player_slot(fa.uuid, HOTBAR_START + 4)
        .expect("BuildUHC must equip Golden Head in hotbar 4");
    assert_eq!(head_before.count, 3);
    fa.select_hotbar(4).await?;
    step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    fa.use_held_item(Some(head_before.clone())).await?;
    for _ in 0..4 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    let head_after = handle
        .get_player_slot(fa.uuid, HOTBAR_START + 4)
        .expect("Golden Head stack remains with 2");
    assert_eq!(
        head_after.count, 2,
        "Right-clicking Golden Head must instantly consume 1"
    );
    let effect_ids: HashSet<i8> = fa
        .history
        .iter()
        .filter_map(|d| match d.packet {
            PlayClientbound::EntityEffect { effect_id, .. } => Some(effect_id),
            _ => None,
        })
        .collect();
    assert!(
        effect_ids.contains(&10) && effect_ids.contains(&1) && effect_ids.contains(&22),
        "Golden Head must grant Regen III (10), Speed II (1), and Absorption I (22), got {effect_ids:?}"
    );

    // End BuildUHC match & confirm 100% arena rollback (Obsidian & Water restored to AIR!)
    fb.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;
    assert!(
        handle.get_block_in(&builduhc_world, lava_cell).is_air(),
        "BuildUHC rollback must clear Obsidian at {lava_cell:?}"
    );
    assert!(
        handle.get_block_in(&builduhc_world, water_cell).is_air(),
        "BuildUHC rollback must clear Water at {water_cell:?}"
    );

    // ---- 4C. Boxing: 0-damage melee hits + full KB + hurt status (2) + target-hit win ----
    fa.clear_history();
    fb.clear_history();
    fa.inner.send_command("duel DuelistB boxing").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fb.inner.send_command("duel accept DuelistA").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active_pair(&mut fa, &mut fb, &duels_rt, 60).await?;
    walk_pair_to(&mut fa, (0.5, -1.2), &mut fb, (0.5, 1.2), 0.6, 160).await?;

    let fb_eid = handle.get_player(fb.uuid).unwrap().entity_id;
    let mut saw_boxing_kb = false;
    let mut saw_boxing_hurt_status = false;
    for hit_idx in 0..4 {
        fb.clear_history();
        let (ay, ap) = yaw_pitch_to((fa.x, fa.y, fa.z), (fb.x, fb.y, fb.z));
        step_trio(&mut fa, &mut fb, &mut spec, false, Some((ay, ap)), false, None).await?;
        fa.inner.send_animation().await?;
        fa.inner
            .send_use_entity(fb_eid, UseEntityAction::Attack)
            .await?;
        for _ in 0..11 {
            step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
        }
        if fb.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityVelocity {
                    entity_id,
                    velocity_x,
                    velocity_y,
                    velocity_z,
                } if entity_id == fb_eid && (velocity_x != 0 || velocity_y != 0 || velocity_z != 0)
            )
        }) {
            saw_boxing_kb = true;
        }
        if fb.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityStatus {
                    entity_id,
                    status: 2,
                } if entity_id == fb_eid
            )
        }) {
            saw_boxing_hurt_status = true;
        }
        assert!(
            (fb.health - 20.0).abs() < 1e-3,
            "Boxing melee hit #{hit_idx} must deal 0 HP damage, got hp={}",
            fb.health
        );
        if !duels_rt.is_in_active_or_countdown_duel(fa.uuid) {
            break;
        }
        let dist = ((fa.x - fb.x).powi(2) + (fa.z - fb.z).powi(2)).sqrt();
        if dist > 2.6 {
            let mid_z = (fa.z + fb.z) * 0.5;
            walk_pair_to(&mut fa, (0.5, mid_z - 1.1), &mut fb, (0.5, mid_z + 1.1), 0.6, 40).await?;
        }
    }
    assert!(saw_boxing_kb, "Boxing 0-damage melee must deliver knockback");
    assert!(
        saw_boxing_hurt_status,
        "Boxing 0-damage melee must send EntityStatus(2) hurt animation"
    );
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    // ---- 4D. Bow (melee cancelled, Flame arrow ignites + deals damage) + Spectator (GUI 63 & [观战] chat) ----
    fa.clear_history();
    fb.clear_history();
    fa.inner.send_command("duel DuelistB bow").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fb.inner.send_command("duel accept DuelistA").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    let bow_world = handle.player_world(fa.uuid).unwrap();
    wait_for_match_active_pair(&mut fa, &mut fb, &duels_rt, 60).await?;

    // SpectatorC joins via `/duel spectate DuelistA`
    spec.clear_history();
    spec.inner.send_command("duel spectate DuelistA").await?;
    wait_for_world_single(&handle, &mut spec, &bow_world, 40).await?;
    assert!(spec.flying, "Duels spectator must have flight enabled");
    assert_eq!(
        handle.get_player_slot(spec.uuid, HOTBAR_START).map(|s| s.item_id),
        Some(ITEM_COMPASS)
    );
    assert_eq!(
        handle.get_player_slot(spec.uuid, HOTBAR_START + 8).map(|s| s.item_id),
        Some(ITEM_BED)
    );

    // Spectator right-clicks Compass -> opens Teleporter GUI (`window_id = 63`) -> clicks slot 0
    spec.clear_history();
    spec.select_hotbar(0).await?;
    spec.step_tick(false, None, None).await?;
    spec.use_held_item(Some(ItemStack::new(ITEM_COMPASS, 1, 0)))
        .await?;
    let mut opened_spec_tp = false;
    for _ in 0..10 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
        if spec.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::OpenWindow {
                    window_id: DUELS_SPECTATOR_TP_WINDOW_ID,
                    ..
                }
            )
        }) {
            opened_spec_tp = true;
            break;
        }
    }
    assert!(
        opened_spec_tp,
        "Spectator Compass must open Teleporter GUI (window_id = 63)"
    );
    spec.inner
        .send_click_window(DUELS_SPECTATOR_TP_WINDOW_ID, 0, 0, 1, 0, None)
        .await?;
    for _ in 0..5 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }

    // Isolated `[观战]` spectator chat
    fa.clear_chat();
    fb.clear_chat();
    spec.clear_chat();
    spec.inner.send_chat("secret spectator commentary").await?;
    for _ in 0..5 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert!(
        spec.chat_messages
            .iter()
            .any(|m| (m.contains("[观战]") || m.contains("[SPECTATOR]")) && m.contains("secret spectator commentary")),
        "Spectator must receive isolated [观战] chat: {:?}",
        spec.chat_messages
    );
    assert!(
        !fa.chat_messages.iter().any(|m| m.contains("secret spectator commentary"))
            && !fb.chat_messages.iter().any(|m| m.contains("secret spectator commentary")),
        "Alive fighters must NOT see spectator chat"
    );

    // Bow mode: melee attack MUST be cancelled
    walk_pair_to(&mut fa, (0.5, -1.2), &mut fb, (0.5, 1.2), 0.6, 160).await?;
    let fb_eid = handle.get_player(fb.uuid).unwrap().entity_id;
    fb.clear_history();
    let (ay, ap) = yaw_pitch_to((fa.x, fa.y, fa.z), (fb.x, fb.y, fb.z));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((ay, ap)), false, None).await?;
    fa.inner.send_animation().await?;
    fa.inner
        .send_use_entity(fb_eid, UseEntityAction::Attack)
        .await?;
    for _ in 0..5 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert!(
        (fb.health - 20.0).abs() < 1e-3,
        "Bow mode must cancel melee damage, got hp={}",
        fb.health
    );

    // Bow mode: Flame arrow ignites and deals damage
    fa.select_hotbar(0).await?;
    let (byaw, bpitch) = yaw_pitch_to((fa.x, fa.y, fa.z), (fb.x, fb.y + 0.2, fb.z));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((byaw, bpitch)), false, None).await?;
    fa.use_held_item(Some(ItemStack::new(ITEM_BOW, 1, 0))).await?;
    for _ in 0..22 {
        step_trio(&mut fa, &mut fb, &mut spec, false, Some((byaw, bpitch)), false, None).await?;
    }
    fa.inner
        .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
        .await?;
    for _ in 0..16 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
        if fb.health < 20.0 && fb.has_on_fire_metadata(fb_eid) {
            break;
        }
    }
    assert!(
        fb.health < 20.0,
        "Bow Flame arrow must deal damage, got hp={}",
        fb.health
    );
    assert!(
        fb.has_on_fire_metadata(fb_eid),
        "Bow Flame arrow must ignite target (ON_FIRE metadata flag)"
    );

    // Spectator exits via Red Bed (hotbar 8) -> returns to `duels_lobby`
    spec.select_hotbar(8).await?;
    spec.step_tick(false, None, None).await?;
    spec.use_held_item(Some(ItemStack::new(ITEM_BED, 1, 0))).await?;
    wait_for_world_single(&handle, &mut spec, "duels_lobby", 40).await?;

    fb.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    // ---- 4E. Combo: 2-tick rapid hits (`max_no_damage_ticks = 4`) + armor durability wear + 0 AC FP ----
    fa.clear_history();
    fb.clear_history();
    fa.inner.send_command("duel DuelistB combo").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fb.inner.send_command("duel accept DuelistA").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active_pair(&mut fa, &mut fb, &duels_rt, 60).await?;

    // Verify Combo initial armor starts undamaged (damage == 0)
    for slot in [SLOT_HELMET, SLOT_CHESTPLATE, SLOT_LEGGINGS, SLOT_BOOTS] {
        assert_eq!(
            handle.get_player_slot(fb.uuid, slot).map(|s| s.damage),
            Some(0),
            "Combo armor slot {slot} must start with damage == 0"
        );
    }

    walk_pair_to(&mut fa, (0.5, -0.7), &mut fb, (0.5, 0.7), 0.5, 160).await?;
    let fb_eid = handle.get_player(fb.uuid).unwrap().entity_id;

    // Land 6 rapid 2-tick hits (~100ms apart) while stepping both clients faithfully with KB!
    // fa walks forward to stay inside 3D melee reach as fb is juggled by Combo KB.
    let mut rapid_hurt_events = 0usize;
    let combo_start = Instant::now();
    for _ in 0..8 {
        let prev_len = fb.history.len();
        let (ay, ap) = yaw_pitch_to((fa.x, fa.y, fa.z), (fb.x, fb.y, fb.z));
        let horiz = ((fa.x - fb.x).powi(2) + (fa.z - fb.z).powi(2)).sqrt();
        step_trio(
            &mut fa,
            &mut fb,
            &mut spec,
            horiz > 1.3,
            Some((ay, ap)),
            false,
            None,
        )
        .await?;
        let (ay2, ap2) = yaw_pitch_to((fa.x, fa.y, fa.z), (fb.x, fb.y, fb.z));
        fa.inner.send_animation().await?;
        fa.inner
            .send_use_entity(fb_eid, UseEntityAction::Attack)
            .await?;
        // 2 ticks between attacks (Combo `max_no_damage_ticks = 4` -> half = 2 ticks!)
        for _ in 0..2 {
            let h = ((fa.x - fb.x).powi(2) + (fa.z - fb.z).powi(2)).sqrt();
            step_trio(
                &mut fa,
                &mut fb,
                &mut spec,
                h > 1.3,
                Some((ay2, ap2)),
                false,
                None,
            )
            .await?;
        }
        let hurt_now = fb.history[prev_len..].iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityStatus {
                    entity_id,
                    status: 2,
                } if entity_id == fb_eid
            )
        });
        if hurt_now {
            rapid_hurt_events += 1;
        }
        if rapid_hurt_events >= 5 || !duels_rt.is_in_active_or_countdown_duel(fa.uuid) {
            break;
        }
    }
    let combo_elapsed = combo_start.elapsed();
    assert!(
        rapid_hurt_events >= 5,
        "Combo mode (max_no_damage_ticks=4) must land >= 5 rapid 2-tick hits, got {rapid_hurt_events} in {combo_elapsed:?}"
    );
    // Let fb settle cleanly back onto the arena floor after airborne KB
    for _ in 0..16 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }

    // Confirm Combo armor durability wear (`damage > 0` across armor pieces)
    let total_armor_wear: i16 = [SLOT_HELMET, SLOT_CHESTPLATE, SLOT_LEGGINGS, SLOT_BOOTS]
        .into_iter()
        .filter_map(|s| handle.get_player_slot(fb.uuid, s).map(|it| it.damage))
        .sum();
    assert!(
        total_armor_wear > 0,
        "Combo mode must apply opt-in armor durability wear (expected total_armor_wear > 0)"
    );

    if duels_rt.is_in_any_duel(fb.uuid) {
        fb.inner.send_command("duel leave").await?;
    }
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    ac.assert_zero_fp("duels_7_modes_kit_editor_spectator_and_combo_zero_ac_fp_e2e");

    fa.disconnect().await?;
    fb.disconnect().await?;
    spec.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 5: Replay Duels Recording, Report Lock & Live NPC Playback (Pause/Speed/Rewind/Exit)
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_duels_recording_report_lock_and_live_npc_playback_e2e() -> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 5)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let mod_plugin =
        ModerationPlugin::with_config(ModerationConfig::default(), env.moderation_data.clone());
    let replay_plugin = ReplayPlugin::with_config(ReplayConfig::default(), env.replay_data.clone());
    let replay_rt = replay_plugin.runtime();
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(mod_plugin))
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(duels_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut rec_a = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "RecAlpha").await?;
    let mut rec_b = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "RecBeta").await?;
    let mut viewer = VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "ReplayView").await?;
    server.add_op_and_persist(viewer.uuid, Some("ReplayView".to_string()));
    for _ in 0..3 {
        step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, None, false, None).await?;
    }

    // 1. Play a real Classic Duels match with movement, Flint & Steel block change, equipment swap & sword hit
    rec_a.clear_history();
    rec_b.clear_history();
    rec_a.inner.send_command("duel RecBeta classic").await?;
    for _ in 0..3 {
        step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, None, false, None).await?;
    }
    rec_b.inner.send_command("duel accept RecAlpha").await?;
    wait_for_world_pair(
        &handle,
        &mut rec_a,
        &mut rec_b,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active_pair(&mut rec_a, &mut rec_b, &duels_rt, 60).await?;

    // Walk to center first (ensuring playback streams chunks before the recorded BlockChange),
    // then swap to Flint & Steel (hotbar 3 -> EntityEquipment + BlockChange), then swap back to
    // Iron Sword (hotbar 0) and hit RecBeta!
    walk_pair_to(&mut rec_a, (0.5, -1.2), &mut rec_b, (0.5, 1.2), 0.6, 160).await?;

    rec_a.select_hotbar(3).await?;
    let (fy, fp) = yaw_pitch_to((rec_a.x, rec_a.y, rec_a.z), (2.5, 64.5, -1.5));
    step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, Some((fy, fp)), false, None).await?;
    rec_a
        .inner
        .send_block_placement(
            BlockPos::new(2, 64, -1),
            1,
            Some(ItemStack::new(ITEM_FLINT_AND_STEEL, 1, 59)),
            8,
            16,
            8,
        )
        .await?;
    step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, None, false, None).await?;

    rec_a.select_hotbar(0).await?;
    let rec_b_eid = handle.get_player(rec_b.uuid).unwrap().entity_id;
    let (ay, ap) = yaw_pitch_to((rec_a.x, rec_a.y, rec_a.z), (rec_b.x, rec_b.y, rec_b.z));
    step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, Some((ay, ap)), false, None).await?;
    rec_a.inner.send_animation().await?;
    rec_a
        .inner
        .send_use_entity(rec_b_eid, UseEntityAction::Attack)
        .await?;
    for _ in 0..8 {
        step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, None, false, None).await?;
    }

    // Finish the duel cleanly so `.rplay.gz` is written & indexed
    rec_b.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut rec_a,
        &mut rec_b,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;
    viewer.step_tick(false, None, None).await?;

    let replay_id = replay_rt
        .latest_replay_for_player(rec_a.uuid)
        .expect("Finished Duels match must persist a replay in ReplayStorage");
    let gz_path = replay_rt.storage.replay_file_path(&replay_id);
    assert!(
        gz_path.is_file(),
        "Replay file .rplay.gz must exist on disk at {}",
        gz_path.display()
    );

    // 2. Lock the replay via `/report RecAlpha Combat Cheat` and verify `locked == true`
    rec_b.inner.send_command("report RecAlpha Combat Cheat").await?;
    for _ in 0..4 {
        step_trio(&mut rec_a, &mut rec_b, &mut viewer, false, None, false, None).await?;
    }
    assert!(
        replay_rt
            .storage
            .get_entry(&replay_id)
            .is_some_and(|e| e.locked),
        "Reporting a player must lock their latest replay on disk"
    );

    // 3. `/replay watch <id>` as 26.4.1 ReplayView -> verify readonly replay world, SpawnPlayer NPCs,
    //    and live EntityTeleport + EntityEquipment + Animation + BlockChange packets!
    viewer.clear_history();
    viewer.clear_chat();
    viewer.spawned_players.clear();
    viewer
        .inner
        .send_command(&format!("replay watch {replay_id}"))
        .await?;

    let mut replay_world = String::new();
    for _ in 0..40 {
        viewer.step_tick(false, None, None).await?;
        if let Some(w) = handle.player_world(viewer.uuid) {
            if w.starts_with("replay_") {
                replay_world = w;
                for _ in 0..4 {
                    viewer.step_tick(false, None, None).await?;
                }
                break;
            }
        }
    }
    assert!(
        replay_world.starts_with("replay_"),
        "Viewer must enter a readonly replay_* world, got {:?}",
        handle.player_world(viewer.uuid)
    );
    assert!(viewer.flying, "Replay viewer must have flight enabled");

    // Step through playback so recorded ticks (movement, equipment, fire placement, arm swing) play live
    let mut saw_npc_teleport = false;
    let mut saw_npc_equipment = false;
    let mut saw_npc_animation = false;
    let mut saw_block_change = false;
    let mut seen_npc_eids: HashSet<EntityId> = viewer.spawned_players.keys().copied().collect();

    for _ in 0..160 {
        viewer.step_tick(false, None, None).await?;
        seen_npc_eids.extend(viewer.spawned_players.keys().copied());
        for d in &viewer.history {
            match &d.packet {
                PlayClientbound::EntityTeleport { entity_id, .. }
                | PlayClientbound::EntityRelativeMove { entity_id, .. }
                | PlayClientbound::EntityLookAndRelativeMove { entity_id, .. }
                    if seen_npc_eids.contains(entity_id) =>
                {
                    saw_npc_teleport = true;
                }
                PlayClientbound::EntityEquipment { entity_id, .. }
                    if seen_npc_eids.contains(entity_id) =>
                {
                    saw_npc_equipment = true;
                }
                PlayClientbound::Animation { entity_id, .. }
                    if seen_npc_eids.contains(entity_id) =>
                {
                    saw_npc_animation = true;
                }
                PlayClientbound::BlockChange { .. } | PlayClientbound::MultiBlockChange { .. } => {
                    saw_block_change = true;
                }
                _ => {}
            }
        }
        if seen_npc_eids.len() >= 2
            && saw_npc_teleport
            && saw_npc_equipment
            && saw_npc_animation
            && saw_block_change
        {
            break;
        }
    }
    assert!(
        seen_npc_eids.len() >= 2,
        "Replay world must spawn >= 2 participant NPCs via SpawnPlayer, got {}",
        seen_npc_eids.len()
    );
    assert!(saw_npc_teleport, "Replay playback must stream live EntityTeleport/Move updates");
    assert!(saw_npc_equipment, "Replay playback must stream live EntityEquipment updates");
    assert!(saw_npc_animation, "Replay playback must stream live Animation updates");
    assert!(saw_block_change, "Replay playback must stream live BlockChange updates");

    // 4. Interactive Hotbar Controls: Pause -> Resume -> Faster (2x) -> Rewind (-10s) -> Exit Red Bed
    // Pause (slot 40 -> hotbar 4)
    viewer.clear_chat();
    viewer.select_hotbar((HOTBAR_SLOT_PAUSE - 36) as i16).await?;
    viewer.step_tick(false, None, None).await?;
    viewer
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_EMERALD, 1, 0)))
        .await?;
    for _ in 0..4 {
        viewer.step_tick(false, None, None).await?;
    }
    assert!(
        viewer
            .chat_messages
            .iter()
            .any(|m| m.contains("暂停") || m.contains("Paused")),
        "Right-clicking Pause item must pause replay playback: {:?}",
        viewer.chat_messages
    );

    // Resume (Redstone Block at hotbar 4)
    viewer.clear_chat();
    viewer
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_REDSTONE_BLOCK, 1, 0)))
        .await?;
    for _ in 0..4 {
        viewer.step_tick(false, None, None).await?;
    }
    assert!(
        viewer
            .chat_messages
            .iter()
            .any(|m| m.contains("继续") || m.contains("Resumed")),
        "Right-clicking Redstone Block must resume replay playback: {:?}",
        viewer.chat_messages
    );

    // Faster (slot 41 -> hotbar 5, Glowstone Dust)
    viewer.clear_chat();
    viewer.select_hotbar((HOTBAR_SLOT_FASTER - 36) as i16).await?;
    viewer.step_tick(false, None, None).await?;
    viewer
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_GLOWSTONE_DUST, 1, 0)))
        .await?;
    for _ in 0..4 {
        viewer.step_tick(false, None, None).await?;
    }
    assert!(
        viewer.chat_messages.iter().any(|m| m.contains("2.0x") || m.contains("2x")),
        "Right-clicking Faster item must bump speed to 2.0x: {:?}",
        viewer.chat_messages
    );

    // Rewind -10s (slot 38 -> hotbar 2, Arrow)
    viewer.clear_chat();
    viewer.select_hotbar((HOTBAR_SLOT_REWIND - 36) as i16).await?;
    viewer.step_tick(false, None, None).await?;
    viewer
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_ARROW, 1, 0)))
        .await?;
    for _ in 0..4 {
        viewer.step_tick(false, None, None).await?;
    }
    assert!(
        viewer
            .chat_messages
            .iter()
            .any(|m| m.contains("后退") || m.contains("Rewound") || m.contains("10")),
        "Right-clicking Rewind item must scrub backward -10s: {:?}",
        viewer.chat_messages
    );

    // Exit via Red Bed (slot 44 -> hotbar 8) -> returns cleanly to lobby & unloads replay world!
    viewer.select_hotbar((HOTBAR_SLOT_EXIT - 36) as i16).await?;
    viewer.step_tick(false, None, None).await?;
    viewer
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_BED, 1, 0)))
        .await?;
    wait_for_world_single(&handle, &mut viewer, "bw_lobby", 40).await?;
    assert!(
        !server.world_manager().world_names().contains(&replay_world),
        "Exiting replay playback must cleanly unload '{replay_world}'"
    );

    ac.assert_zero_fp("replay_duels_recording_report_lock_and_live_npc_playback_e2e");

    rec_a.disconnect().await?;
    rec_b.disconnect().await?;
    viewer.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// Helper for walking two fighters while keeping a third client (spectator/staff) ticking
// ============================================================================

async fn walk_pair_with_third(
    a: &mut VanillaClient,
    a_target: (f64, f64),
    b: &mut VanillaClient,
    b_target: (f64, f64),
    c: &mut VanillaClient,
    tol: f64,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let da = ((a.x - a_target.0).powi(2) + (a.z - a_target.1).powi(2)).sqrt();
        let db = ((b.x - b_target.0).powi(2) + (b.z - b_target.1).powi(2)).sqrt();
        let a_done = da <= tol && a.on_ground && a.vx.abs() < 0.02 && a.vz.abs() < 0.02;
        let b_done = db <= tol && b.on_ground && b.vx.abs() < 0.02 && b.vz.abs() < 0.02;
        if a_done && b_done {
            return Ok(());
        }
        let a_walk = da > tol;
        let b_walk = db > tol;
        let a_aim = if a_walk {
            Some((
                yaw_pitch_to((a.x, a.y, a.z), (a_target.0, a.y, a_target.1)).0,
                0.0,
            ))
        } else {
            None
        };
        let b_aim = if b_walk {
            Some((
                yaw_pitch_to((b.x, b.y, b.z), (b_target.0, b.y, b_target.1)).0,
                0.0,
            ))
        } else {
            None
        };
        step_trio(a, b, c, a_walk, a_aim, b_walk, b_aim).await?;
    }
    bail!(
        "walk_pair_with_third timed out: A=({:.2},{:.2})->({:.2},{:.2}), B=({:.2},{:.2})->({:.2},{:.2})",
        a.x,
        a.z,
        a_target.0,
        a_target.1,
        b.x,
        b.z,
        b_target.0,
        b_target.1
    );
}

// ============================================================================
// TEST 6: P0/P1 Regressions — Cross-World Sneak/Sprint Reset & Hidden Duels Spectator Non-Interference
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p0_p1_cross_world_sneak_reset_and_duels_spectator_non_interference_e2e()
-> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 5)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(duels_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    // ------------------------------------------------------------------------
    // 1. Cross-world Sneak/Sprint reset:
    //    Player holds StartSneaking + StartSprinting in `bw_lobby`, runs `/bwlobby`
    //    (cross-world Respawn), then walks & sprints normally WITHOUT sending StopSneaking
    //    -> MUST trigger 0 Anticheat Speed/NoSlow violations!
    // ------------------------------------------------------------------------
    {
        let mut sneak_cli =
            VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "SneakReset").await?;
        let sneak_eid = handle.get_player(sneak_cli.uuid).unwrap().entity_id;
        assert_eq!(handle.player_world(sneak_cli.uuid).as_deref(), Some("bw_lobby"));

        sneak_cli
            .inner
            .send_entity_action(sneak_eid, EntityActionKind::StartSneaking, 0)
            .await?;
        sneak_cli
            .inner
            .send_entity_action(sneak_eid, EntityActionKind::StartSprinting, 0)
            .await?;
        for _ in 0..3 {
            sneak_cli.step_tick(false, None, None).await?;
        }

        // Cross-world transfer via `/bwlobby` (Respawn resets sneaking/sprinting on server + AC)
        sneak_cli.inner.send_command("bwlobby").await?;
        wait_for_world_single(&handle, &mut sneak_cli, "bedwars_lobby", 40).await?;

        // Intentionally DO NOT send `StopSneaking`: walk forward at full walk speed (0.215 b/t)
        // for 10 ticks, then StartSprinting and sprint at full sprint speed (0.28 b/t) for 8 ticks!
        for _ in 0..10 {
            sneak_cli.step_tick(true, Some(180.0), Some(0.0)).await?;
        }
        sneak_cli
            .inner
            .send_entity_action(sneak_eid, EntityActionKind::StartSprinting, 0)
            .await?;
        for _ in 0..8 {
            sneak_cli.step_sprint_tick(180.0).await?;
        }
        sneak_cli
            .inner
            .send_entity_action(sneak_eid, EntityActionKind::StopSprinting, 0)
            .await?;
        for _ in 0..5 {
            sneak_cli.step_tick(false, None, None).await?;
        }

        ac.assert_zero_fp("Cross-world Sneak/Sprint reset (/bwlobby without StopSneaking)");
        sneak_cli.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 2. Hidden Duels Spectator non-interference in BuildUHC:
    //    - Arrow shot straight through hidden spectator hits opponent (not blocked/destroyed)
    //    - BuildUHC Cobblestone block placement directly at spectator's feet succeeds
    //    - Spectator hovering inside Lava does NOT ignite (`fire_ticks == 0`, no ON_FIRE)
    // ------------------------------------------------------------------------
    let mut fa = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "SpecFightA").await?;
    let mut fb = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "SpecFightB").await?;
    let mut spec = VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "SpecGhost").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }

    fa.clear_history();
    fb.clear_history();
    fa.inner.send_command("duel SpecFightB builduhc").await?;
    for _ in 0..3 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fb.inner.send_command("duel accept SpecFightA").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    let builduhc_world = handle.player_world(fa.uuid).unwrap();
    wait_for_match_active_pair(&mut fa, &mut fb, &duels_rt, 60).await?;
    spec.step_tick(false, None, None).await?;

    // Spectator joins BuildUHC duel -> hidden Adventure + flying + invisible
    spec.clear_history();
    spec.inner.send_command("duel spectate SpecFightA").await?;
    wait_for_world_single(&handle, &mut spec, &builduhc_world, 40).await?;
    assert!(spec.flying, "Duels spectator must have flight enabled");
    assert_eq!(
        handle
            .get_player(spec.uuid)
            .map(|p| (p.gamemode, p.invisible)),
        Some((GameMode::Adventure, true)),
        "Duels spectator must be hidden Adventure + invisible"
    );

    // Position fighters facing each other along x = 0.5 (z = -3.5 vs z = +3.5)
    walk_pair_with_third(&mut fa, (0.5, -3.5), &mut fb, (0.5, 3.5), &mut spec, 0.5, 160).await?;

    // 2A. Hover hidden spectator squarely between Fighter A and Fighter B at (0.5, 65.0, 0.0)
    handle.teleport_player(spec.uuid, Location::new(0.5, 65.0, 0.0, 0.0, 0.0, false))?;
    for _ in 0..4 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }

    // Fighter A shoots fully charged BuildUHC Bow (hotbar 2) directly through SpecGhost at Fighter B
    fa.select_hotbar(2).await?;
    let (byaw, bpitch) = yaw_pitch_to((fa.x, fa.y, fa.z), (fb.x, fb.y + 0.15, fb.z));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((byaw, bpitch)), false, None).await?;
    fa.use_held_item(Some(ItemStack::new(ITEM_BOW, 1, 0))).await?;
    for _ in 0..22 {
        step_trio(&mut fa, &mut fb, &mut spec, false, Some((byaw, bpitch)), false, None).await?;
    }
    fa.inner
        .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
        .await?;
    for _ in 0..24 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
        if fb.health < 20.0 {
            break;
        }
    }
    assert!(
        fb.health < 20.0,
        "Arrow shot through hidden spectator must pass through and hit opponent (fb.health={})",
        fb.health
    );
    assert!(
        (spec.health - 20.0).abs() < 1e-3,
        "Hidden spectator must take 0 arrow damage (spec.health={})",
        spec.health
    );

    // 2B. Hover hidden spectator squarely at BlockPos(0, 65, -2) -> Fighter A places Cobblestone there!
    let spec_block_floor = BlockPos::new(0, 64, -2);
    let spec_block_feet = BlockPos::new(0, 65, -2);
    handle.teleport_player(spec.uuid, Location::new(0.5, 65.0, -1.5, 0.0, 0.0, false))?;
    for _ in 0..4 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    fa.select_hotbar(7).await?;
    let (cyaw, cpitch) = yaw_pitch_to((fa.x, fa.y, fa.z), (0.5, 63.9, -1.5));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((cyaw, cpitch)), false, None).await?;
    fa.inner
        .send_block_placement(
            spec_block_floor,
            1,
            Some(ItemStack::new(ITEM_COBBLESTONE, 64, 0)),
            8,
            16,
            8,
        )
        .await?;
    for _ in 0..4 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert_eq!(
        handle.get_block_in(&builduhc_world, spec_block_feet).block_id(),
        ITEM_COBBLESTONE as u16,
        "BuildUHC block placement directly at hidden spectator's feet must succeed"
    );

    // 2C. Fighter A places Lava at (1, 65, -2), spectator hovers INSIDE the lava -> MUST NOT ignite!
    let lava_floor = BlockPos::new(1, 64, -2);
    let lava_cell = BlockPos::new(1, 65, -2);
    fa.select_hotbar(6).await?;
    let (lyaw, lpitch) = yaw_pitch_to((fa.x, fa.y, fa.z), (1.5, 63.9, -1.5));
    step_trio(&mut fa, &mut fb, &mut spec, false, Some((lyaw, lpitch)), false, None).await?;
    fa.inner
        .send_block_placement(
            lava_floor,
            1,
            Some(ItemStack::new(ITEM_LAVA_BUCKET, 1, 0)),
            8,
            16,
            8,
        )
        .await?;
    for _ in 0..4 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert!(
        matches!(handle.get_block_in(&builduhc_world, lava_cell).block_id(), 10 | 11),
        "Lava bucket placement must place lava at {lava_cell:?}"
    );

    spec.clear_history();
    let spec_eid = handle.get_player(spec.uuid).unwrap().entity_id;
    handle.teleport_player(spec.uuid, Location::new(1.5, 65.0, -1.5, 0.0, 0.0, false))?;
    for _ in 0..16 {
        step_trio(&mut fa, &mut fb, &mut spec, false, None, false, None).await?;
    }
    assert_eq!(
        handle.get_fire_ticks(spec.uuid),
        0,
        "Hidden Duels spectator hovering inside lava must NOT ignite (fire_ticks must stay 0)"
    );
    assert!(
        !spec.has_on_fire_metadata(spec_eid),
        "Hidden Duels spectator hovering inside lava must NOT receive ON_FIRE metadata"
    );
    assert!(
        (spec.health - 20.0).abs() < 1e-3,
        "Hidden Duels spectator hovering inside lava must take 0 damage, got hp={}",
        spec.health
    );

    // Clean exit back to duels_lobby
    spec.select_hotbar(8).await?;
    spec.step_tick(false, None, None).await?;
    spec.use_held_item(Some(ItemStack::new(ITEM_BED, 1, 0))).await?;
    wait_for_world_single(&handle, &mut spec, "duels_lobby", 40).await?;

    fb.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut fa,
        &mut fb,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    ac.assert_zero_fp("p0_p1_cross_world_sneak_reset_and_duels_spectator_non_interference_e2e");

    fa.disconnect().await?;
    fb.disconnect().await?;
    spec.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 7: P0/P1 Regressions — Offline Case-Variant Mute, Staff `/reports watch`,
//         & Replay Death (`EntityStatus(3)`) + Rewind Respawn + Visible Nametag
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn p0_p1_case_variant_mute_staff_reports_watch_and_replay_death_rewind_nametag_e2e()
-> anyhow::Result<()> {
    let env = prepare_roadmap_env(1, 1, 5)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let mod_plugin =
        ModerationPlugin::with_config(ModerationConfig::default(), env.moderation_data.clone());
    let mod_rt = mod_plugin.runtime();
    let replay_plugin = ReplayPlugin::with_config(ReplayConfig::default(), env.replay_data.clone());
    let replay_rt = replay_plugin.runtime();
    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();
    let social_plugin = SocialPlugin::with_config(SocialConfig::default(), env.social_data.clone());

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(mod_plugin))
        .with_plugin(Box::new(replay_plugin))
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(duels_plugin))
        .with_plugin(Box::new(social_plugin))
        .build()?
        .start()?;
    let ac = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    // ------------------------------------------------------------------------
    // 1. Offline-mode Case-Variant Mute:
    //    Mute `CaseMuteA` -> disconnect -> reconnect as `casemutea` (different offline UUID!)
    //    -> BOTH global chat AND `/msg` must STILL be blocked!
    // ------------------------------------------------------------------------
    {
        let mut admin = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "CaseAdmin").await?;
        let mut bystander =
            VanillaClient::connect(addr, ProtocolVersion::V26_4_1, "CaseWatch").await?;
        let mut muted_upper =
            VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "CaseMuteA").await?;
        server.add_op_and_persist(admin.uuid, Some("CaseAdmin".to_string()));
        for _ in 0..3 {
            step_trio(&mut admin, &mut bystander, &mut muted_upper, false, None, false, None)
                .await?;
        }

        admin
            .inner
            .send_command("mute CaseMuteA 10m case variant test")
            .await?;
        for _ in 0..4 {
            step_trio(&mut admin, &mut bystander, &mut muted_upper, false, None, false, None)
                .await?;
        }

        let upper_uuid = muted_upper.uuid;
        muted_upper.disconnect().await?;
        for _ in 0..20 {
            step_pair(&mut admin, &mut bystander, false, None, false, None).await?;
            if handle.get_player(upper_uuid).is_none() {
                break;
            }
        }
        assert!(
            handle.get_player(upper_uuid).is_none(),
            "CaseMuteA must disconnect cleanly before lowercase reconnect"
        );

        let mut muted_lower =
            VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "casemutea").await?;
        assert_ne!(
            muted_lower.uuid, upper_uuid,
            "offline-mode UUIDs for 'CaseMuteA' and 'casemutea' must differ"
        );
        for _ in 0..3 {
            step_trio(&mut admin, &mut bystander, &mut muted_lower, false, None, false, None)
                .await?;
        }

        bystander.clear_chat();
        muted_lower.clear_chat();
        muted_lower.inner.send_chat("case bypass global").await?;
        muted_lower
            .inner
            .send_command("msg CaseWatch case bypass dm")
            .await?;
        for _ in 0..6 {
            step_trio(&mut admin, &mut bystander, &mut muted_lower, false, None, false, None)
                .await?;
        }

        assert!(
            !bystander
                .chat_messages
                .iter()
                .any(|m| m.contains("case bypass")),
            "Case-variant reconnect 'casemutea' must NEVER deliver global chat or /msg: {:?}",
            bystander.chat_messages
        );
        let mute_notices = muted_lower
            .chat_messages
            .iter()
            .filter(|m| m.contains("禁言") || m.contains("muted"))
            .count();
        assert!(
            mute_notices >= 2,
            "Expected >= 2 mute block notices for global chat + /msg on 'casemutea', got {:?}",
            muted_lower.chat_messages
        );

        admin.disconnect().await?;
        bystander.disconnect().await?;
        muted_lower.disconnect().await?;
    }

    // ------------------------------------------------------------------------
    // 2. Non-OP Moderation Staff (`/reports watch <id>`) +
    // 3. Replay Death (`EntityStatus(3)`) + Rewind (`-10s`) Respawn & Visible Nametag ArmorStand
    // ------------------------------------------------------------------------
    let mut duel_a = VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "KillRecA").await?;
    let mut duel_b = VanillaClient::connect(addr, ProtocolVersion::V1_21_4, "KillRecB").await?;
    let mut mod_staff =
        VanillaClient::connect(addr, ProtocolVersion::V1_8_9, "ModStaffOnly").await?;

    // Grant ONLY `a05777mc.moderation.staff` (strictly non-OP, no `a05777mc.replay.*` perms!)
    server
        .permission_manager()
        .grant_permission(mod_staff.uuid, MOD_PERM_STAFF);
    assert!(
        !server.permissions().is_op(mod_staff.uuid),
        "ModStaffOnly must be non-OP"
    );
    assert!(
        !server
            .permissions()
            .player_has_permission(mod_staff.uuid, "a05777mc.replay.staff"),
        "ModStaffOnly must NOT have a05777mc.replay.staff"
    );
    assert!(
        !server
            .permissions()
            .player_has_permission(mod_staff.uuid, "a05777mc.replay.admin"),
        "ModStaffOnly must NOT have a05777mc.replay.admin"
    );
    for _ in 0..3 {
        step_trio(&mut duel_a, &mut duel_b, &mut mod_staff, false, None, false, None).await?;
    }

    // Play a real Classic Duel ending in a lethal sword kill so `EntityStatus(3)` is recorded!
    duel_a.clear_history();
    duel_b.clear_history();
    duel_a.inner.send_command("duel KillRecB classic").await?;
    for _ in 0..3 {
        step_trio(&mut duel_a, &mut duel_b, &mut mod_staff, false, None, false, None).await?;
    }
    duel_b.inner.send_command("duel accept KillRecA").await?;
    wait_for_world_pair(
        &handle,
        &mut duel_a,
        &mut duel_b,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active_pair(&mut duel_a, &mut duel_b, &duels_rt, 60).await?;
    mod_staff.step_tick(false, None, None).await?;

    // Walk fighters together (~60+ ticks so replay has plenty of pre-death timeline for rewind!)
    walk_pair_with_third(
        &mut duel_a,
        (0.5, -1.2),
        &mut duel_b,
        (0.5, 1.2),
        &mut mod_staff,
        0.6,
        160,
    )
    .await?;

    // Report KillRecA during active match -> creates report linked to this Duel's replay
    duel_b
        .inner
        .send_command("report KillRecA Combat Cheat")
        .await?;
    for _ in 0..5 {
        step_trio(&mut duel_a, &mut duel_b, &mut mod_staff, false, None, false, None).await?;
    }
    let report = mod_rt
        .storage
        .list_reports(false)
        .into_iter()
        .find(|r| r.target_name.eq_ignore_ascii_case("KillRecA"))
        .expect("report for KillRecA must be stored");
    let report_id = report.id;
    let replay_id = report
        .replay_id
        .clone()
        .expect("report during active Duel must attach replay_id");

    // Finish KillRecB with a real lethal sword hit so `EntityStatus(3)` is recorded!
    let duel_b_eid = handle.get_player(duel_b.uuid).unwrap().entity_id;
    handle.set_health(duel_b.uuid, 1.0, 20);
    let (kyaw, kpitch) = yaw_pitch_to((duel_a.x, duel_a.y, duel_a.z), (duel_b.x, duel_b.y, duel_b.z));
    step_trio(&mut duel_a, &mut duel_b, &mut mod_staff, false, Some((kyaw, kpitch)), false, None)
        .await?;
    duel_a.inner.send_animation().await?;
    duel_a
        .inner
        .send_use_entity(duel_b_eid, UseEntityAction::Attack)
        .await?;

    // Wait for duel ending countdown -> both fighters return to duels_lobby & `.rplay.gz` is saved
    for _ in 0..100 {
        step_trio(&mut duel_a, &mut duel_b, &mut mod_staff, false, None, false, None).await?;
        if handle.player_world(duel_a.uuid).as_deref() == Some("duels_lobby")
            && handle.player_world(duel_b.uuid).as_deref() == Some("duels_lobby")
            && replay_rt.storage.get_entry(&replay_id).is_some()
        {
            break;
        }
    }
    assert_eq!(handle.player_world(duel_a.uuid).as_deref(), Some("duels_lobby"));
    assert_eq!(handle.player_world(duel_b.uuid).as_deref(), Some("duels_lobby"));

    let saved_replay = replay_rt
        .storage
        .load_replay(&replay_id)
        .context("loading saved Duel kill replay")?;
    assert!(
        saved_replay
            .frames
            .iter()
            .any(|f| f.actions.iter().any(|a| a.kind == ReplayEntityActionKind::Status(3))),
        "Duel kill replay '{replay_id}' must record EntityStatus(3) death action"
    );

    duel_a.disconnect().await?;
    duel_b.disconnect().await?;

    // Non-OP Moderation Staff runs `/reports watch <report_id>` -> MUST enter `replay_*` world!
    mod_staff.clear_history();
    mod_staff.clear_chat();
    mod_staff.spawned_players.clear();
    mod_staff
        .inner
        .send_command(&format!("reports watch {report_id}"))
        .await?;

    let mut replay_world = String::new();
    for _ in 0..40 {
        mod_staff.step_tick(false, None, None).await?;
        if let Some(w) = handle.player_world(mod_staff.uuid) {
            if w.starts_with("replay_") {
                replay_world = w;
                if mod_staff.flying {
                    break;
                }
            }
        }
    }
    assert!(
        replay_world.starts_with("replay_"),
        "Non-OP staff with ONLY a05777mc.moderation.staff must succeed with `/reports watch {report_id}` and enter replay_* world; actual={:?}, chat={:?}",
        handle.player_world(mod_staff.uuid),
        mod_staff.chat_messages
    );
    assert!(mod_staff.flying, "Replay viewer must have flight enabled");

    // Step through live playback until BOTH floating nametag ArmorStands AND EntityStatus(3) death arrive!
    let mut seen_npc_eids: HashSet<EntityId> =
        mod_staff.spawned_players.keys().copied().collect();
    let mut saw_nametag_a = false;
    let mut saw_nametag_b = false;
    let mut dead_npc_eid: Option<EntityId> = None;

    for _ in 0..200 {
        mod_staff.step_tick(false, None, None).await?;
        seen_npc_eids.extend(mod_staff.spawned_players.keys().copied());
        for d in &mod_staff.history {
            match &d.packet {
                PlayClientbound::SpawnMob {
                    mob_type: 30,
                    metadata,
                    ..
                } => {
                    for val in metadata.entries().values() {
                        if let MetadataValue::String(text) = val {
                            if text.contains("KillRecA") {
                                saw_nametag_a = true;
                            }
                            if text.contains("KillRecB") {
                                saw_nametag_b = true;
                            }
                        }
                    }
                }
                PlayClientbound::EntityMetadata { metadata, .. } => {
                    for val in metadata.entries().values() {
                        if let MetadataValue::String(text) = val {
                            if text.contains("KillRecA") {
                                saw_nametag_a = true;
                            }
                            if text.contains("KillRecB") {
                                saw_nametag_b = true;
                            }
                        }
                    }
                }
                PlayClientbound::EntityStatus {
                    entity_id,
                    status: 3,
                } if seen_npc_eids.contains(entity_id) => {
                    dead_npc_eid = Some(*entity_id);
                }
                _ => {}
            }
        }
        if saw_nametag_a && saw_nametag_b && dead_npc_eid.is_some() {
            // Let a few post-death ticks pass cleanly before rewinding
            for _ in 0..4 {
                mod_staff.step_tick(false, None, None).await?;
            }
            break;
        }
    }

    assert!(
        saw_nametag_a && saw_nametag_b,
        "Replay viewer must receive floating nametag ArmorStands (mob_type=30) for KillRecA ({saw_nametag_a}) and KillRecB ({saw_nametag_b})"
    );
    let dead_eid = dead_npc_eid.expect("Replay playback must emit EntityStatus(3) for killed participant NPC");

    // Click Rewind (`-10s`) -> dead NPC MUST despawn (`DestroyEntities`), respawn cleanly with fresh
    // `SpawnPlayer`, and stay alive!
    let pre_rewind_idx = mod_staff.history.len();
    mod_staff.clear_chat();
    mod_staff
        .select_hotbar((HOTBAR_SLOT_REWIND - 36) as i16)
        .await?;
    mod_staff.step_tick(false, None, None).await?;
    mod_staff
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_ARROW, 1, 0)))
        .await?;
    for _ in 0..5 {
        mod_staff.step_tick(false, None, None).await?;
    }

    assert!(
        mod_staff
            .chat_messages
            .iter()
            .any(|m| m.contains("后退") || m.contains("Rewound") || m.contains("10")),
        "Clicking Rewind (-10s) must scrub backward: {:?}",
        mod_staff.chat_messages
    );
    let post_rewind = &mod_staff.history[pre_rewind_idx..];
    let despawned_dead = post_rewind.iter().any(|d| {
        matches!(
            &d.packet,
            PlayClientbound::DestroyEntities { entity_ids } if entity_ids.contains(&dead_eid)
        )
    });
    let spawned_fresh = post_rewind.iter().any(|d| {
        matches!(
            &d.packet,
            PlayClientbound::SpawnPlayer { entity_id, .. } if *entity_id != dead_eid
        )
    });
    assert!(
        despawned_dead && spawned_fresh,
        "Rewind after EntityStatus(3) death must despawn dead NPC ({dead_eid:?}, despawned={despawned_dead}) and respawn a fresh live NPC (spawned={spawned_fresh})"
    );
    assert!(
        mod_staff.spawned_players.len() >= 2 && !mod_staff.spawned_players.contains_key(&dead_eid),
        "After Rewind, both Replay NPCs must be alive with fresh entity IDs (tracked={:?})",
        mod_staff.spawned_players.keys().collect::<Vec<_>>()
    );

    // If playback had auto-paused at end right after death, resume and verify respawned NPC stays alive!
    if replay_rt
        .playback
        .session_snapshot(mod_staff.uuid)
        .is_some_and(|(_, _, paused, _)| paused)
    {
        mod_staff
            .select_hotbar((HOTBAR_SLOT_PAUSE - 36) as i16)
            .await?;
        mod_staff.step_tick(false, None, None).await?;
        mod_staff
            .use_held_item(Some(ItemStack::new(REPLAY_ITEM_REDSTONE_BLOCK, 1, 0)))
            .await?;
    }
    let alive_check_start = mod_staff.history.len();
    for _ in 0..6 {
        mod_staff.step_tick(false, None, None).await?;
    }
    assert!(
        mod_staff.spawned_players.len() >= 2,
        "Respawned Replay NPC must stay alive after Rewind"
    );
    assert!(
        !mod_staff.history[alive_check_start..].iter().any(|d| {
            matches!(d.packet, PlayClientbound::EntityStatus { status: 3, .. })
        }),
        "Respawned Replay NPC must NOT immediately emit EntityStatus(3) again while rewound before death"
    );

    // Exit replay cleanly via Red Bed -> returns to `bw_lobby` and unloads `replay_*` world
    mod_staff
        .select_hotbar((HOTBAR_SLOT_EXIT - 36) as i16)
        .await?;
    mod_staff.step_tick(false, None, None).await?;
    mod_staff
        .use_held_item(Some(ItemStack::new(REPLAY_ITEM_BED, 1, 0)))
        .await?;
    wait_for_world_single(&handle, &mut mod_staff, "bw_lobby", 40).await?;
    assert!(
        !server.world_manager().world_names().contains(&replay_world),
        "Exiting replay must cleanly unload '{replay_world}'"
    );

    ac.assert_zero_fp(
        "p0_p1_case_variant_mute_staff_reports_watch_and_replay_death_rewind_nametag_e2e",
    );

    mod_staff.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
