//! Comprehensive Real-TCP Multi-Version End-to-End integration tests for `a05777mc-duels`
//! with `AnticheatConfig::default()` ENABLED across Minecraft `1.8.9 (47)`, `1.21.4 (769)`,
//! and `26.4.1 (779)`.
//!
//! Covers:
//! 1. Classic 1v1 cross-version (`1.8.9` vs `26.4.1`): `duels_npc` spawn & Chest GUI (`window_id=60`),
//!    `/duel queue`, countdown freeze snap-back, Classic kit verification, Fishing Rod 0-damage rod
//!    trick (`SpawnObject(90)` + `EntityStatus(2)` + `EntityVelocity`), Bow draw/release hit,
//!    Flint & Steel (`259`) fire placement + `ON_FIRE` burn damage + arena block-break protection,
//!    melee kill, ELO JSON persistence, instant fire rollback & pooled arena reuse, and 0 AC FP.
//! 2. NoDebuff 1v1 cross-version (`1.21.4` vs `1.8.9`): `/duel` direct challenge + `/duel accept`,
//!    NoDebuff kit verification, drinkable Speed II & Fire Resistance -> empty Glass Bottle (`374`),
//!    Fire Aspect II burn immunity with Fire Res vs burn damage without Fire Res, Splash Healing II
//!    (`373:16421`) multi-version wire (`SpawnObject(73)` + synthesized `EntityMetadata` +
//!    `Effect(2007, 0xF82423)` on `1.21.4` / `Effect(2002, 16421)` on `1.8.9`) + heal with 0 NoSlow,
//!    Ender Pearl (`368`) ballistic flight + 16s XP cooldown + spam block + teleport + pearl damage,
//!    Steak (`364`) consumption, independent NoDebuff ELO persistence, and 0 AC FP.
//! 3. Auth lockdown + BedWars mutual exclusion + mid-duel disconnect forfeit + dynamic `cdylib`
//!    (`liba05777mc_duels.so`) load/enable/disable verification.

use anyhow::{bail, Context};
use a05777mc_auth::{AuthApi, AuthConfig, AuthPlugin};
use a05777mc_bedwars::BedwarsPlugin;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_duels::kit::{ITEM_BARRIER, ITEM_BED};
use a05777mc_duels::stats::DuelsStatsFile;
use a05777mc_duels::{
    is_queue_leave_item, DuelMode, DuelsConfig, DuelsPlugin, DuelsRuntime, QueueKey, TeamSize,
    BLOCK_FIRE, CLASSIC_FLINT_AND_STEEL_DAMAGE, DUELS_SELECTOR_WINDOW_ID, HOTBAR_START,
    POTION_FIRE_RESISTANCE, POTION_SPLASH_HEALING_II, POTION_SWIFTNESS_II,
    QUEUE_LEAVE_HOTBAR_SLOT, QUEUE_LEAVE_WINDOW_SLOT, SLOT_BOOTS, SLOT_BOTTOM_CENTER,
    SLOT_CHESTPLATE, SLOT_CLASSIC_1V1, SLOT_HELMET, SLOT_LEGGINGS,
};
use a05777mc_integration_tests::{DecodedClientbound, MockMcClient};
use a05777mc_lobby::{
    LobbyConfig, LobbyPlugin, ITEM_BOOK, ITEM_CLOCK, ITEM_COMPASS, ITEM_DYE, ITEM_PAPER,
    NPC_CLICK_COOLDOWN, SLOT_MAIN_FRIENDS, SLOT_MAIN_PARTY, SLOT_MAIN_SWITCHER, SLOT_REPLAYS,
    SLOT_VISIBILITY,
};
use a05777mc_plugin::testing::MockServerHandle;
use a05777mc_plugin::{
    AnticheatPunishEvent, AnticheatViolationEvent, EventPriority, PluginManager, ServerHandle,
    PLUGIN_API_VERSION,
};
use a05777mc_protocol::multiversion::{generated, ProtocolVersion};
use a05777mc_protocol::{
    ChatPosition, ClientStatusAction, MetadataValue, PlayClientbound, PlayerListAction, TeamMode,
    TitleAction, UseEntityAction,
};
use a05777mc_server::{RunningServer, ServerBuilder};
use a05777mc_social::{SocialConfig, SocialPlugin};
use a05777mc_types::{
    AnticheatConfig, BlockPos, ChatComponent, ClickEvent, EntityId, ItemStack, ServerConfig,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use uuid::Uuid;

// ============================================================================
// Physics Constants (Vanilla 1.8.9 & 1.14+ / 1.21.4 / 26.4.1)
// ============================================================================

const MC_GRAVITY: f64 = 0.08;
const MC_GRAVITY_DRAG: f64 = 0.980_000_019_073_486_3;
const MC_AIR_SLIP: f64 = 0.91;
const MC_STONE_SLIP: f64 = 0.6 * MC_AIR_SLIP;
const MC_GROUND_FRICTION_NUM: f64 = 0.162_771_36;
const MC_BASE_MOVE_SPEED: f64 = 0.10;
const MC_AIR_FRICTION: f64 = 0.02;
const MC_INPUT_SCALE: f64 = 0.98;

const DIG_START: u8 = 0;
const DIG_FINISH: u8 = 2;
const DIG_RELEASE_USE_ITEM: u8 = 5;

const ITEM_GLASS_BOTTLE: i16 = 374;
const ITEM_FLINT_AND_STEEL: i16 = 259;
const ITEM_BOW: i16 = 261;
const ITEM_ARROW: i16 = 262;
const ITEM_IRON_SWORD: i16 = 267;
const ITEM_DIAMOND_SWORD: i16 = 276;
const ITEM_IRON_HELMET: i16 = 306;
const ITEM_IRON_CHESTPLATE: i16 = 307;
const ITEM_IRON_LEGGINGS: i16 = 308;
const ITEM_IRON_BOOTS: i16 = 309;
const ITEM_DIAMOND_HELMET: i16 = 310;
const ITEM_DIAMOND_CHESTPLATE: i16 = 311;
const ITEM_DIAMOND_LEGGINGS: i16 = 312;
const ITEM_DIAMOND_BOOTS: i16 = 313;
const ITEM_FISHING_ROD: i16 = 346;
const ITEM_STEAK: i16 = 364;
const ITEM_ENDER_PEARL: i16 = 368;
const ITEM_POTION: i16 = 373;

const ENTITY_FLAG_ON_FIRE: i8 = 0x01;

// ============================================================================
// Workspace & Temporary Config Bootstrapping
// ============================================================================

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

struct DuelsTestEnv {
    _temp: TempDir,
    root: PathBuf,
    lobby_toml: PathBuf,
    duels_toml: PathBuf,
    duels_data: PathBuf,
    auth_data: PathBuf,
    plugins_dir: PathBuf,
}

fn prepare_duels_test_env(countdown_secs: u32, ending_secs: u32) -> anyhow::Result<DuelsTestEnv> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().to_path_buf();
    let repo = repo_root();

    let maps_lobby = repo.join("maps/bw_lobby");
    let maps_sunspire = repo.join("maps/arenas/sunspire");
    let maps_invasion = repo.join("maps/arenas/invasion");
    assert!(
        maps_lobby.is_dir(),
        "missing maps/bw_lobby at {}",
        maps_lobby.display()
    );
    for slug in ["colosseum", "courtyard", "temple"] {
        let dir = repo.join("maps/duels").join(slug);
        assert!(dir.is_dir(), "missing duels map at {}", dir.display());
    }

    // 1. Rewritten 4-tier lobby.toml pointing at real on-disk maps/bw_lobby, maps/bedwars_lobby, maps/duels_lobby, maps/skywars_lobby
    let lobby_raw = std::fs::read_to_string(repo.join("config/lobby.toml"))?;
    let mut lobby_cfg: LobbyConfig = toml::from_str(&lobby_raw)?;
    lobby_cfg.world_dir = maps_lobby.display().to_string();
    if let Some(ref mut bw) = lobby_cfg.bedwars_lobby {
        bw.world_dir = repo.join("maps/bedwars_lobby").display().to_string();
    }
    if let Some(ref mut dl) = lobby_cfg.duels_lobby {
        dl.world_dir = repo.join("maps/duels_lobby").display().to_string();
    }
    if let Some(ref mut sw) = lobby_cfg.skywars_lobby {
        sw.world_dir = repo.join("maps/skywars_lobby").display().to_string();
    }
    let lobby_toml = root.join("lobby.toml");
    std::fs::write(&lobby_toml, toml::to_string_pretty(&lobby_cfg)?)?;

    // 2. Rewritten duels.toml pointing at real on-disk maps/duels/{colosseum,courtyard,temple}
    let duels_raw = std::fs::read_to_string(repo.join("config/duels.toml"))?;
    let mut duels_cfg: DuelsConfig = toml::from_str(&duels_raw)?;
    duels_cfg.countdown_secs = countdown_secs;
    duels_cfg.ending_secs = ending_secs;
    duels_cfg.warm_instances_per_map = 1;
    for arena in &mut duels_cfg.arenas {
        arena.template_dir = repo.join(&arena.template_dir).display().to_string();
    }
    let duels_toml = root.join("duels.toml");
    std::fs::write(&duels_toml, toml::to_string_pretty(&duels_cfg)?)?;

    // 3. Rewritten BedWars configs (for mutual exclusion test)
    let bw_dir = root.join("config/bedwars");
    let arenas_dir = bw_dir.join("arenas");
    let plugins_dir = root.join("plugins");
    let data_dir = root.join("data");
    std::fs::create_dir_all(&arenas_dir)?;
    std::fs::create_dir_all(&plugins_dir)?;
    std::fs::create_dir_all(&data_dir)?;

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
        );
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

    Ok(DuelsTestEnv {
        _temp: temp,
        root,
        lobby_toml,
        duels_toml,
        duels_data: data_dir.join("duels.json"),
        auth_data: data_dir.join("auth.json"),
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
    cfg.world.lobby_world = None; // LobbyPlugin loads real maps/bw_lobby cleanly
    cfg.plugins.enabled = true;
    cfg.plugins.directory = plugins_dir.display().to_string();
    cfg.anticheat = AnticheatConfig::default();
    assert!(
        cfg.anticheat.enabled,
        "AnticheatConfig::default() must have anticheat enabled"
    );
    cfg
}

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
                    "duels-e2e-ac-audit",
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
                    "duels-e2e-ac-audit",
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
// Faithful Multi-Version Vanilla Client Wrapper (`1.8.9`, `1.21.4`, `26.4.1`)
// ============================================================================

struct DuelClient {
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
    health: f32,
    food: i32,
    saturation: f32,
    held_slot: i16,
    needs_tp_echo: bool,
    slots: HashMap<i16, Option<ItemStack>>,
    player_names: HashMap<Uuid, String>,
    spawned_players: HashMap<EntityId, (Uuid, f64, f64, f64)>,
    history: Vec<DecodedClientbound>,
    /// Cumulative player-visible text captured across chat, titles, GUI items, and scoreboards.
    visible_texts: Vec<String>,
}

impl DuelClient {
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
            health: 20.0,
            food: 20,
            saturation: 5.0,
            held_slot: 0,
            needs_tp_echo: false,
            slots: HashMap::new(),
            player_names: HashMap::new(),
            spawned_players: HashMap::new(),
            history: Vec::new(),
            visible_texts: Vec::new(),
        };
        client.ingest(&initial);
        // Complete any pending teleport handshake cleanly like a real Vanilla client.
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

    fn ingest(&mut self, pkts: &[DecodedClientbound]) {
        for d in pkts {
            match &d.packet {
                PlayClientbound::ChatMessage { message, .. } => {
                    self.visible_texts.push(message.to_plain_text());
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
                _ => {}
            }
            match &d.packet {
                PlayClientbound::JoinGame { entity_id, .. } => {
                    self.entity_id = Some(*entity_id);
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
                    self.on_ground = (self.y - self.ground_y).abs() < 1e-3;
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
                PlayClientbound::UpdateHealth {
                    health,
                    food,
                    food_saturation,
                } => {
                    self.health = *health;
                    self.food = *food;
                    self.saturation = *food_saturation;
                }
                PlayClientbound::HeldItemChange { slot } => {
                    self.held_slot = i16::from(*slot);
                }
                PlayClientbound::SetSlot {
                    window_id,
                    slot,
                    item,
                } => {
                    if *window_id == DUELS_SELECTOR_WINDOW_ID as i8 {
                        if let Some(it) = item {
                            if let Some(name) = it.display_name() {
                                self.visible_texts.push(name);
                            }
                            self.visible_texts.extend(it.lore());
                        }
                    }
                    if *window_id == 0 || *window_id == -2 {
                        self.slots.insert(*slot, item.clone());
                    }
                }
                PlayClientbound::WindowItems { window_id, slots } => {
                    if *window_id == DUELS_SELECTOR_WINDOW_ID {
                        for it in slots.iter().flatten() {
                            if let Some(name) = it.display_name() {
                                self.visible_texts.push(name);
                            }
                            self.visible_texts.extend(it.lore());
                        }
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
    /// (`EntityVelocity`) and teleport echoes so `AnticheatConfig::default()` stays at 0 VL.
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

/// Steps both clients simultaneously for 1 Vanilla tick (50ms), keeping both TCP streams drained,
/// both anticheat timers in sync, and both knockback vectors faithfully applied.
async fn step_pair(
    a: &mut DuelClient,
    b: &mut DuelClient,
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

/// Walks client `a` toward `(ax, az)` and client `b` toward `(bx, bz)` concurrently using exact
/// Vanilla walking physics until both arrive within `tol` blocks and settle on the ground.
async fn walk_pair_to(
    a: &mut DuelClient,
    a_target: (f64, f64),
    b: &mut DuelClient,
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

async fn wait_for_world_pair(
    handle: &Arc<dyn ServerHandle>,
    a: &mut DuelClient,
    b: &mut DuelClient,
    predicate: impl Fn(Option<&str>, Option<&str>) -> bool,
    max_ticks: usize,
) -> anyhow::Result<()> {
    for _ in 0..max_ticks {
        let wa = handle.player_world(a.uuid);
        let wb = handle.player_world(b.uuid);
        if predicate(wa.as_deref(), wb.as_deref()) {
            // Drain 2 extra ticks so post-transfer kit & teleport packets settle.
            for _ in 0..3 {
                step_pair(a, b, false, None, false, None).await?;
            }
            return Ok(());
        }
        step_pair(a, b, false, None, false, None).await?;
    }
    bail!(
        "timed out waiting for world condition: A={:?}, B={:?}",
        handle.player_world(a.uuid),
        handle.player_world(b.uuid)
    );
}

async fn wait_for_match_active(
    a: &mut DuelClient,
    b: &mut DuelClient,
    duels_rt: &Arc<DuelsRuntime>,
    max_ticks: usize,
) -> anyhow::Result<()> {
    // Wait until countdown completes (Active phase: `FIGHT!` / `开始！` title received).
    for _ in 0..max_ticks {
        let saw_fight = a.history.iter().chain(b.history.iter()).any(|d| {
            matches!(
                &d.packet,
                PlayClientbound::Title(a05777mc_protocol::TitleAction::SetTitle(c))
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

fn read_duels_stats_file(path: &Path) -> anyhow::Result<DuelsStatsFile> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read duels stats JSON at {}", path.display()))?;
    Ok(serde_json::from_str(&raw)?)
}

// ============================================================================
// TEST 1: Classic 1v1 Cross-Version (1.8.9 vs 26.4.1) Full PvP + 0 AC FP
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn classic_1v1_cross_version_1_8_9_vs_26_4_1_full_pvp_and_zero_ac_fp() -> anyhow::Result<()> {
    let env = prepare_duels_test_env(1, 1)?;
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
    let ac_audit = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    // 1. PlayerA connects on 1.8.9 (47), PlayerB connects on 26.4.1 (779)
    let mut player_a = DuelClient::connect(addr, ProtocolVersion::V1_8_9, "ClassicLeg").await?;
    let mut player_b = DuelClient::connect(addr, ProtocolVersion::V26_4_1, "ClassicNew").await?;
    // Drain 3 ticks so both observe each other and all lobby NPCs
    for _ in 0..3 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }

    assert_eq!(handle.player_world(player_a.uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(player_b.uuid).as_deref(), Some("bw_lobby"));

    // 2. In 4-tier lobby mode, legacy `duels_npc` is skipped in `bw_lobby` while BOTH 1.8.9 and
    //    26.4.1 clients observe the `goto_duels` gateway NPC near (6.5, 66.0, -12.5).
    assert!(
        duels_rt.lobby_npc.read().is_none(),
        "legacy standalone duels_npc must be skipped in bw_lobby when 4-tier duels_lobby is enabled"
    );
    let goto_duels_a = player_a
        .find_npc_near(6.5, 66.0, -12.5, 1.0)
        .expect("1.8.9 PlayerA must observe goto_duels gateway NPC near (6.5, 66.0, -12.5)");
    let goto_duels_b = player_b
        .find_npc_near(6.5, 66.0, -12.5, 1.0)
        .expect("26.4.1 PlayerB must observe goto_duels gateway NPC near (6.5, 66.0, -12.5)");
    assert_eq!(goto_duels_a, goto_duels_b);

    // 3. PlayerA walks legitimately toward `goto_duels` (within 6.5 block reach), clicks it to
    //    enter `duels_lobby`, then right-clicks the Duels Mode Selector hotbar sword (slot 0) ->
    //    receives OpenWindow(window_id = 60) -> clicks slot 10 (Classic 1v1) -> queued.
    walk_pair_to(
        &mut player_a,
        (5.5, -8.5),
        &mut player_b,
        (0.5, 0.5),
        0.6,
        90,
    )
    .await?;
    let (npc_yaw, npc_pitch) = yaw_pitch_to((player_a.x, player_a.y, player_a.z), (6.5, 66.0, -12.5));
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((npc_yaw, npc_pitch)),
        false,
        None,
    )
    .await?;

    player_a
        .inner
        .send_use_entity(goto_duels_a, UseEntityAction::Interact)
        .await?;
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("bw_lobby"),
        40,
    )
    .await?;

    player_a.clear_history();
    player_a.select_hotbar(0).await?;
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    player_a
        .use_held_item(Some(ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)))
        .await?;
    let mut opened_selector = false;
    for _ in 0..10 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        if player_a.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::OpenWindow {
                    window_id: DUELS_SELECTOR_WINDOW_ID,
                    ..
                }
            )
        }) {
            opened_selector = true;
            break;
        }
    }
    assert!(
        opened_selector,
        "right-clicking Duels Mode Selector sword in duels_lobby must send OpenWindow(window_id = 60)"
    );

    // Click slot 10 (Classic 1v1) in window 60
    player_a
        .inner
        .send_click_window(
            DUELS_SELECTOR_WINDOW_ID,
            SLOT_CLASSIC_1V1 as i16,
            0,
            1,
            0,
            None,
        )
        .await?;
    for _ in 0..5 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(
        duels_rt.player_queue(player_a.uuid),
        Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne)),
        "PlayerA must be queued in Classic 1v1 after clicking GUI slot 10"
    );

    // 4. PlayerB sends `/duel queue classic 1v1` -> match launches on a pooled `duels_*` arena!
    player_a.clear_history();
    player_b.clear_history();
    player_b.inner.send_command("duel queue classic 1v1").await?;

    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| {
            wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb
        },
        40,
    )
    .await?;
    let arena_world_1 = handle
        .player_world(player_a.uuid)
        .expect("PlayerA must be inside duels_* world");
    assert!(arena_world_1.starts_with("duels_"));
    assert_eq!(handle.player_world(player_b.uuid).as_deref(), Some(arena_world_1.as_str()));

    // 5. Countdown freeze verification: horizontal move attempt (> 0.2 blocks) snaps back cleanly
    //    with 0 anticheat violations!
    let spawn_a = (player_a.x, player_a.z);
    let mut saw_snapback = false;
    for _ in 0..6 {
        let start_len = player_a.history.len();
        step_pair(&mut player_a, &mut player_b, true, Some((0.0, 0.0)), false, None).await?;
        if player_a.history[start_len..].iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::PlayerPositionAndLook { x, z, .. }
                    if (x - spawn_a.0).abs() < 0.25 && (z - spawn_a.1).abs() < 0.25
            )
        }) {
            saw_snapback = true;
            break;
        }
    }
    assert!(
        saw_snapback,
        "Countdown phase must snap back horizontal movement attempts to spawn"
    );
    ac_audit.assert_zero_fp("classic countdown freeze snapback");

    // Wait for Active phase (`FIGHT!` / `开始！`)
    wait_for_match_active(&mut player_a, &mut player_b, &duels_rt, 60).await?;

    // 6. Verify Classic kit received on BOTH 1.8.9 and 26.4.1 clients & server authoritative slots
    for (label, uuid, held_slot) in [
        ("PlayerA 1.8.9", player_a.uuid, player_a.held_slot),
        ("PlayerB 26.4.1", player_b.uuid, player_b.held_slot),
    ] {
        assert_eq!(held_slot, 0, "{label} must start with held_slot = 0");
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_HELMET).map(|s| s.item_id),
            Some(ITEM_IRON_HELMET),
            "{label} missing Iron Helmet"
        );
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_CHESTPLATE).map(|s| s.item_id),
            Some(ITEM_IRON_CHESTPLATE),
            "{label} missing Iron Chestplate"
        );
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_LEGGINGS).map(|s| s.item_id),
            Some(ITEM_IRON_LEGGINGS),
            "{label} missing Iron Leggings"
        );
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_BOOTS).map(|s| s.item_id),
            Some(ITEM_IRON_BOOTS),
            "{label} missing Iron Boots"
        );
        assert_eq!(
            handle.get_player_slot(uuid, HOTBAR_START).map(|s| s.item_id),
            Some(ITEM_IRON_SWORD),
            "{label} missing Iron Sword"
        );
        assert_eq!(
            handle.get_player_slot(uuid, HOTBAR_START + 1).map(|s| s.item_id),
            Some(ITEM_FISHING_ROD),
            "{label} missing Fishing Rod"
        );
        assert_eq!(
            handle.get_player_slot(uuid, HOTBAR_START + 2).map(|s| s.item_id),
            Some(ITEM_BOW),
            "{label} missing Bow"
        );
        let fns = handle
            .get_player_slot(uuid, HOTBAR_START + 3)
            .expect("missing Flint & Steel");
        assert_eq!(fns.item_id, ITEM_FLINT_AND_STEEL);
        assert_eq!(fns.damage, CLASSIC_FLINT_AND_STEEL_DAMAGE);
        let arrows = handle
            .get_player_slot(uuid, HOTBAR_START + 8)
            .expect("missing Arrows");
        assert_eq!(arrows.item_id, ITEM_ARROW);
        assert_eq!(arrows.count, 5);
    }

    // Walk both players legitimately to mid-arena (PlayerA at z ≈ -3.0, PlayerB at z ≈ 3.0)
    walk_pair_to(
        &mut player_a,
        (0.5, -3.0),
        &mut player_b,
        (0.5, 3.0),
        0.5,
        120,
    )
    .await?;
    ac_audit.assert_zero_fp("classic walk to center");

    // 7. Fishing Rod 0-Damage Rod Trick:
    //    PlayerA selects slot 1 (346), faces PlayerB, casts rod -> SpawnObject(kind=90, data=PlayerA_eid)
    //    -> bobber hits PlayerB -> EntityStatus(2) + EntityVelocity knockback with 0 HP lost & 0 AC FP!
    let a_eid = player_a.entity_id.expect("PlayerA entity_id");
    let b_eid = player_b.entity_id.expect("PlayerB entity_id");
    let (rod_yaw, rod_pitch) =
        yaw_pitch_to((player_a.x, player_a.y, player_a.z), (player_b.x, player_b.y, player_b.z));
    // Slight upward pitch (-3°) compensates for bobber gravity over ~6 blocks
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((rod_yaw, rod_pitch - 3.0)),
        false,
        None,
    )
    .await?;

    let hp_b_before_rod = handle.get_player(player_b.uuid).unwrap().health;
    player_a.clear_history();
    player_b.clear_history();
    player_a.select_hotbar(1).await?;
    player_a
        .use_held_item(Some(ItemStack::new(ITEM_FISHING_ROD, 1, 0)))
        .await?;

    let mut saw_bobber_spawn_a = false;
    let mut saw_bobber_spawn_b = false;
    let mut saw_rod_hurt_status_b = false;
    let mut saw_rod_velocity_b = false;
    let expected_wire_bobber_26_4_1 = generated::object_type_to_wire(ProtocolVersion::V26_4_1.protocol, 90);

    for _ in 0..25 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        if player_a.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::SpawnObject { kind: 90, data, .. } if data == a_eid.0
            )
        }) {
            saw_bobber_spawn_a = true;
        }
        if player_b.history.iter().any(|d| {
            matches!(d.packet, PlayClientbound::SpawnObject { data, .. } if data == a_eid.0)
                && d.spawned_player_entity_type == Some(expected_wire_bobber_26_4_1)
        }) {
            saw_bobber_spawn_b = true;
        }
        if player_b.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityStatus { entity_id, status: 2 } if entity_id == b_eid
            )
        }) {
            saw_rod_hurt_status_b = true;
        }
        if player_b.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityVelocity { entity_id, velocity_y, .. }
                    if entity_id == b_eid && velocity_y > 0
            )
        }) {
            saw_rod_velocity_b = true;
        }
        if saw_bobber_spawn_a && saw_bobber_spawn_b && saw_rod_hurt_status_b && saw_rod_velocity_b
            && player_b.on_ground
        {
            break;
        }
    }
    // Settle any remaining knockback landing ticks on PlayerB
    for _ in 0..12 {
        if player_b.on_ground && player_b.vx.abs() < 0.01 && player_b.vz.abs() < 0.01 {
            break;
        }
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }

    assert!(
        saw_bobber_spawn_a,
        "1.8.9 PlayerA must receive SpawnObject(kind=90, data=PlayerA_eid)"
    );
    assert!(
        saw_bobber_spawn_b,
        "26.4.1 PlayerB must receive fishing bobber SpawnObject with owner entity_id"
    );
    assert!(
        saw_rod_hurt_status_b,
        "Fishing rod hit must send EntityStatus(2) to victim"
    );
    assert!(
        saw_rod_velocity_b,
        "Fishing rod hit must send upward EntityVelocity knockback to victim"
    );
    let hp_b_after_rod = handle.get_player(player_b.uuid).unwrap().health;
    assert!(
        (hp_b_after_rod - hp_b_before_rod).abs() < 1e-4,
        "Fishing rod trick must deal 0 HP damage (before={hp_b_before_rod}, after={hp_b_after_rod})"
    );
    ac_audit.assert_zero_fp("classic fishing rod trick");

    // 8. Bow Hit: PlayerA switches to slot 2 (261), draws 14 ticks & releases arrow hitting PlayerB!
    let (bow_yaw, bow_pitch) =
        yaw_pitch_to((player_a.x, player_a.y, player_a.z), (player_b.x, player_b.y, player_b.z));
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((bow_yaw, bow_pitch - 2.0)),
        false,
        None,
    )
    .await?;
    let hp_b_before_bow = handle.get_player(player_b.uuid).unwrap().health;
    player_a.select_hotbar(2).await?;
    player_a
        .use_held_item(Some(ItemStack::new(ITEM_BOW, 1, 0)))
        .await?;
    for _ in 0..14 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    player_a
        .inner
        .send_digging(DIG_RELEASE_USE_ITEM, BlockPos::new(0, 0, 0), 0)
        .await?;
    for _ in 0..25 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        let cur_hp = handle.get_player(player_b.uuid).unwrap().health;
        if cur_hp < hp_b_before_bow && player_b.on_ground {
            break;
        }
    }
    let hp_b_after_bow = handle.get_player(player_b.uuid).unwrap().health;
    assert!(
        hp_b_after_bow < hp_b_before_bow,
        "Bow arrow hit must reduce PlayerB HP (before={hp_b_before_bow}, after={hp_b_after_bow})"
    );
    ac_audit.assert_zero_fp("classic bow draw and hit");

    // 9. Flint & Steel (259): PlayerA walks within reach of PlayerB, ignites floor block under
    //    PlayerB -> BlockChange(FIRE = 51) + PlayerB gets ON_FIRE(0x01) metadata & takes burn dmg!
    //    Also verify breaking arena floor block is denied.
    let b_pos = (player_b.x, player_b.z);
    walk_pair_to(
        &mut player_a,
        (b_pos.0, b_pos.1 - 2.2),
        &mut player_b,
        b_pos,
        0.4,
        60,
    )
    .await?;

    let floor_under_b = BlockPos::new(player_b.x.floor() as i32, 64, player_b.z.floor() as i32);
    let fire_pos = BlockPos::new(floor_under_b.x, 65, floor_under_b.z);
    let (fn_yaw, fn_pitch) = yaw_pitch_to(
        (player_a.x, player_a.y, player_a.z),
        (
            f64::from(floor_under_b.x) + 0.5,
            63.8,
            f64::from(floor_under_b.z) + 0.5,
        ),
    );
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((fn_yaw, fn_pitch)),
        false,
        None,
    )
    .await?;

    player_a.clear_history();
    player_b.clear_history();
    player_a.select_hotbar(3).await?;
    player_a
        .inner
        .send_block_placement(
            floor_under_b,
            1, // Top face -> places fire at y=65
            Some(ItemStack::new(
                ITEM_FLINT_AND_STEEL,
                1,
                CLASSIC_FLINT_AND_STEEL_DAMAGE,
            )),
            8,
            16,
            8,
        )
        .await?;

    let mut saw_fire_block_change = false;
    let hp_b_before_fire = handle.get_player(player_b.uuid).unwrap().health;
    for _ in 0..30 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        if player_a
            .history
            .iter()
            .chain(player_b.history.iter())
            .any(|d| {
                matches!(
                    d.packet,
                    PlayClientbound::BlockChange { location, block_state }
                        if location == fire_pos && block_state.block_id() == BLOCK_FIRE
                )
            })
        {
            saw_fire_block_change = true;
        }
        let hp_now = handle.get_player(player_b.uuid).unwrap().health;
        if saw_fire_block_change && hp_now < hp_b_before_fire {
            break;
        }
    }
    assert!(
        saw_fire_block_change,
        "Flint & Steel must emit BlockChange to FIRE (51) at {fire_pos:?}"
    );
    assert_eq!(
        handle.get_block_in(&arena_world_1, fire_pos).block_id(),
        BLOCK_FIRE,
        "arena world must contain FIRE (51) at {fire_pos:?}"
    );
    assert!(
        player_b.has_on_fire_metadata(b_eid) || player_a.has_on_fire_metadata(b_eid),
        "PlayerB standing in fire must receive ON_FIRE (0x01) EntityMetadata"
    );
    let hp_b_after_fire = handle.get_player(player_b.uuid).unwrap().health;
    assert!(
        hp_b_after_fire < hp_b_before_fire,
        "PlayerB standing in fire must take burn damage (before={hp_b_before_fire}, after={hp_b_after_fire})"
    );

    // Verify breaking an arena floor block is denied (respecting authentic Vanilla mine duration
    // so FastBreak does not flag)!
    let base_bx = player_a.x.floor() as i32;
    let base_bz = player_a.z.floor() as i32;
    let mut protected_floor = BlockPos::new(base_bx, 64, base_bz);
    let mut best_hardness = f64::INFINITY;
    for dx in -2..=2 {
        for dz in -2..=2 {
            let cand = BlockPos::new(base_bx + dx, 64, base_bz + dz);
            let st = handle.get_block_in(&arena_world_1, cand);
            if !st.is_air() {
                let h = a05777mc_anticheat::blocks::block_hardness(st.block_id());
                if h > 0.0 && h < best_hardness {
                    best_hardness = h;
                    protected_floor = cand;
                }
            }
        }
    }
    let original_floor_state = handle.get_block_in(&arena_world_1, protected_floor);
    assert!(
        !original_floor_state.is_air(),
        "expected solid arena floor at {protected_floor:?}"
    );
    let hardness = a05777mc_anticheat::blocks::block_hardness(original_floor_state.block_id());
    let legit_mine_ticks = ((hardness * 5.0 * 20.0).ceil() as usize).clamp(4, 220) + 4;
    let (dig_yaw, dig_pitch) = yaw_pitch_to(
        (player_a.x, player_a.y, player_a.z),
        (
            f64::from(protected_floor.x) + 0.5,
            63.8,
            f64::from(protected_floor.z) + 0.5,
        ),
    );
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((dig_yaw, dig_pitch)),
        false,
        None,
    )
    .await?;
    player_a.select_hotbar(0).await?;
    player_a
        .inner
        .send_digging(DIG_START, protected_floor, 1)
        .await?;
    for _ in 0..legit_mine_ticks {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    player_a
        .inner
        .send_digging(DIG_FINISH, protected_floor, 1)
        .await?;
    for _ in 0..3 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(
        handle.get_block_in(&arena_world_1, protected_floor),
        original_floor_state,
        "breaking an arena floor block in Classic Duels must be denied"
    );
    ac_audit.assert_zero_fp("classic flint & steel + block break protection");

    // 10. Kill PlayerB with Iron Sword -> verify victory, ELO persistence, lobby return, and
    //     instant fire rollback + pooled arena reuse!
    player_a.select_hotbar(0).await?;
    for swing_idx in 0..25 {
        if !duels_rt.is_in_active_or_countdown_duel(player_a.uuid) {
            break;
        }
        // Keep PlayerA within melee range (~2.1 blocks) after PlayerB's knockback
        let dist = ((player_a.x - player_b.x).powi(2) + (player_a.z - player_b.z).powi(2)).sqrt();
        if dist > 2.6 {
            let dir_x = (player_b.x - player_a.x) / dist;
            let dir_z = (player_b.z - player_a.z) / dist;
            let b_cur = (player_b.x, player_b.z);
            let goal = (b_cur.0 - dir_x * 2.0, b_cur.1 - dir_z * 2.0);
            walk_pair_to(
                &mut player_a,
                goal,
                &mut player_b,
                b_cur,
                0.45,
                40,
            )
            .await?;
        }
        if !duels_rt.is_in_active_or_countdown_duel(player_a.uuid) {
            break;
        }
        let (aim_yaw, aim_pitch) = yaw_pitch_to(
            (player_a.x, player_a.y, player_a.z),
            (player_b.x, player_b.y, player_b.z),
        );
        // Subtle Vanilla mouse GCD rotation variance between swings
        let jitter = if swing_idx % 2 == 0 { 0.3 } else { -0.3 };
        step_pair(
            &mut player_a,
            &mut player_b,
            false,
            Some((aim_yaw + jitter, aim_pitch)),
            false,
            None,
        )
        .await?;
        player_a.inner.send_animation().await?;
        player_a
            .inner
            .send_use_entity(b_eid, UseEntityAction::Attack)
            .await?;

        // Wait 11 ticks (~570ms) for 1.8.9 i-frames + knockback landing
        for _ in 0..11 {
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
            if player_b.health <= 0.0 {
                player_b
                    .inner
                    .send_client_status(ClientStatusAction::PerformRespawn)
                    .await?;
                break;
            }
            if !duels_rt.is_in_active_or_countdown_duel(player_a.uuid) {
                break;
            }
        }
    }

    // Ensure PlayerB clicks respawn if killed by fire tick
    if player_b.health <= 0.0 {
        player_b
            .inner
            .send_client_status(ClientStatusAction::PerformRespawn)
            .await?;
    }

    // Wait for Ending phase (1s) to finalize and return both players to duels_lobby!
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    // Verify both returned cleanly to duels_lobby (health=20.0, fire_ticks=0)
    for (label, uuid) in [("PlayerA", player_a.uuid), ("PlayerB", player_b.uuid)] {
        let snap = handle.get_player(uuid).expect("player online");
        assert!(
            (snap.health - 20.0).abs() < 1e-4,
            "{label} must have health=20.0 in duels_lobby, got {}",
            snap.health
        );
        assert_eq!(
            handle.get_fire_ticks(uuid),
            0,
            "{label} must have fire_ticks=0 in duels_lobby"
        );
    }

    // Verify ELO persisted to duels.json (winner > 1000, loser < 1000)
    let stats_file = read_duels_stats_file(&env.duels_data)?;
    let stats_a = stats_file
        .players
        .get(&player_a.uuid)
        .expect("winner stats must be persisted in duels.json");
    let stats_b = stats_file
        .players
        .get(&player_b.uuid)
        .expect("loser stats must be persisted in duels.json");
    assert!(
        stats_a.classic.elo > 1000 && stats_a.classic.wins == 1,
        "PlayerA Classic ELO must increase above 1000: {:?}",
        stats_a.classic
    );
    assert!(
        stats_b.classic.elo < 1000 && stats_b.classic.losses == 1,
        "PlayerB Classic ELO must decrease below 1000: {:?}",
        stats_b.classic
    );

    // Verify placed fire was rolled back to AIR (0) in the pooled arena world!
    assert!(
        handle.get_block_in(&arena_world_1, fire_pos).is_air(),
        "placed fire at {fire_pos:?} in {arena_world_1} must be rolled back to AIR (0)"
    );

    // Verify `/duel stats`, `/duel top classic`, `/duel help` over real TCP and assert ZERO
    // player-visible chat/GUI/scoreboard/title text mentions ELO, 匹配, or matchmaking!
    player_a.inner.send_command("duel stats").await?;
    player_a.inner.send_command("duel top classic").await?;
    player_a.inner.send_command("duel help").await?;
    for _ in 0..5 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert!(
        player_a
            .visible_texts
            .iter()
            .any(|t| t.contains("个人决斗战绩") || t.contains("Your Duels Stats")),
        "player_a must have captured Duels selector GUI items"
    );
    assert!(
        player_a
            .visible_texts
            .iter()
            .any(|t| t.contains("胜场：") || t.contains("Wins:")),
        "player_a must have captured Duels sidebar scoreboard wins line"
    );
    assert!(
        player_a
            .visible_texts
            .iter()
            .any(|t| t.contains("决斗排行榜") || t.contains("Duels Top")),
        "player_a must have captured /duel top output"
    );
    assert!(
        player_a
            .visible_texts
            .iter()
            .any(|t| t.contains("决斗指令帮助") || t.contains("Duels Commands")),
        "player_a must have captured /duel help output"
    );
    player_a.assert_no_elo_or_matchmaking_text("classic 1.8.9 player_a wire chat/GUI/scoreboard");
    player_b.assert_no_elo_or_matchmaking_text("classic 26.4.1 player_b wire chat/GUI/scoreboard");

    // Verify a 2nd match immediately reuses the pooled arena cleanly without creating surplus worlds!
    let pool_before_match2 = duels_rt.pool_world_names();
    player_a.inner.send_command("duel queue classic 1v1").await?;
    player_b.inner.send_command("duel queue classic 1v1").await?;
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    let arena_world_2 = handle.player_world(player_a.uuid).unwrap();
    assert!(
        pool_before_match2.contains(&arena_world_2),
        "2nd match must reuse a pooled arena ({arena_world_2} not in {pool_before_match2:?})"
    );
    assert_eq!(
        duels_rt.pool_world_names().len(),
        pool_before_match2.len(),
        "reusing pooled arena must not spawn extra worlds"
    );

    // Final 0 AC violations / 0 kicks assertion for BOTH 1.8.9 and 26.4.1!
    ac_audit.assert_zero_fp("classic 1.8.9 vs 26.4.1 end-to-end");

    player_a.disconnect().await?;
    player_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 2: NoDebuff 1v1 Cross-Version (1.21.4 vs 1.8.9) Potions, Fire, Pearls,
//         Steak & 0 AC FP
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nodebuff_1v1_cross_version_1_21_4_vs_1_8_9_potions_fire_pearls_and_zero_ac_fp(
) -> anyhow::Result<()> {
    let env = prepare_duels_test_env(1, 1)?;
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
    let ac_audit = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    // 1. PlayerA connects on 1.21.4 (769), PlayerB connects on 1.8.9 (47)
    let mut player_a = DuelClient::connect(addr, ProtocolVersion::V1_21_4, "NdbModern").await?;
    let mut player_b = DuelClient::connect(addr, ProtocolVersion::V1_8_9, "NdbLegacy").await?;
    for _ in 0..3 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }

    // 2. Direct challenge flow: `/duel NdbLegacy nodebuff` + `/duel accept`
    player_a.clear_history();
    player_b.clear_history();
    player_a.inner.send_command("duel NdbLegacy nodebuff").await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    player_b.inner.send_command("duel accept").await?;

    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
        40,
    )
    .await?;
    wait_for_match_active(&mut player_a, &mut player_b, &duels_rt, 60).await?;

    // 3. Verify NoDebuff kit received on BOTH 1.21.4 and 1.8.9
    for (label, uuid) in [("PlayerA 1.21.4", player_a.uuid), ("PlayerB 1.8.9", player_b.uuid)] {
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_HELMET).map(|s| s.item_id),
            Some(ITEM_DIAMOND_HELMET),
            "{label} missing Diamond Helmet"
        );
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_CHESTPLATE).map(|s| s.item_id),
            Some(ITEM_DIAMOND_CHESTPLATE),
            "{label} missing Diamond Chestplate"
        );
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_LEGGINGS).map(|s| s.item_id),
            Some(ITEM_DIAMOND_LEGGINGS),
            "{label} missing Diamond Leggings"
        );
        assert_eq!(
            handle.get_player_slot(uuid, SLOT_BOOTS).map(|s| s.item_id),
            Some(ITEM_DIAMOND_BOOTS),
            "{label} missing Diamond Boots"
        );
        assert_eq!(
            handle.get_player_slot(uuid, HOTBAR_START).map(|s| s.item_id),
            Some(ITEM_DIAMOND_SWORD),
            "{label} missing Diamond Sword"
        );
        let pearls = handle
            .get_player_slot(uuid, HOTBAR_START + 1)
            .expect("missing Ender Pearls");
        assert_eq!(pearls.item_id, ITEM_ENDER_PEARL);
        assert_eq!(pearls.count, 16);
        let speed = handle
            .get_player_slot(uuid, HOTBAR_START + 2)
            .expect("missing Speed II potion");
        assert_eq!((speed.item_id, speed.damage), (ITEM_POTION, POTION_SWIFTNESS_II));
        let fres = handle
            .get_player_slot(uuid, HOTBAR_START + 3)
            .expect("missing Fire Resistance potion");
        assert_eq!((fres.item_id, fres.damage), (ITEM_POTION, POTION_FIRE_RESISTANCE));
        let steak = handle
            .get_player_slot(uuid, HOTBAR_START + 8)
            .expect("missing Steak");
        assert_eq!((steak.item_id, steak.count), (ITEM_STEAK, 64));
        assert_eq!(
            a05777mc_duels::count_remaining_splash_heals(handle.as_ref(), uuid),
            30,
            "{label} must receive 30 Splash Healing II potions"
        );
    }

    // 4. Drinkable Potions -> Empty Glass Bottle (374):
    //    PlayerB drinks Speed II (373:8226, slot 2) and Fire Resistance (373:8259, slot 3).
    player_b.clear_history();
    player_b.select_hotbar(2).await?;
    player_b
        .use_held_item(Some(ItemStack::new(ITEM_POTION, 1, POTION_SWIFTNESS_II)))
        .await?;
    for _ in 0..45 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        let has_bottle = handle
            .get_player_slot(player_b.uuid, HOTBAR_START + 2)
            .is_some_and(|s| s.item_id == ITEM_GLASS_BOTTLE);
        let has_effect = player_b.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityEffect {
                    effect_id: 1,
                    amplifier: 1,
                    ..
                }
            )
        });
        if has_bottle && has_effect {
            break;
        }
    }
    assert!(
        player_b.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::EntityEffect {
                effect_id: 1,
                amplifier: 1,
                ..
            }
        )),
        "Drinking Speed II must send EntityEffect(1, amp=1)"
    );
    assert_eq!(
        handle
            .get_player_slot(player_b.uuid, HOTBAR_START + 2)
            .map(|s| s.item_id),
        Some(ITEM_GLASS_BOTTLE),
        "Drinking Speed II must convert slot to empty Glass Bottle (374)"
    );

    player_b.clear_history();
    player_b.select_hotbar(3).await?;
    player_b
        .use_held_item(Some(ItemStack::new(ITEM_POTION, 1, POTION_FIRE_RESISTANCE)))
        .await?;
    for _ in 0..45 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        let has_bottle = handle
            .get_player_slot(player_b.uuid, HOTBAR_START + 3)
            .is_some_and(|s| s.item_id == ITEM_GLASS_BOTTLE);
        let has_effect = player_b.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::EntityEffect {
                    effect_id: 12,
                    amplifier: 0,
                    ..
                }
            )
        });
        if has_bottle && has_effect {
            break;
        }
    }
    assert!(
        player_b.history.iter().any(|d| matches!(
            d.packet,
            PlayClientbound::EntityEffect {
                effect_id: 12,
                amplifier: 0,
                ..
            }
        )),
        "Drinking Fire Resistance must send EntityEffect(12, amp=0)"
    );
    assert_eq!(
        handle
            .get_player_slot(player_b.uuid, HOTBAR_START + 3)
            .map(|s| s.item_id),
        Some(ITEM_GLASS_BOTTLE),
        "Drinking Fire Resistance must convert slot to empty Glass Bottle (374)"
    );
    ac_audit.assert_zero_fp("nodebuff drink Speed II & Fire Resistance");

    // 5. Walk into melee reach (~2.0 blocks) and test Fire Aspect II vs Fire Resistance!
    walk_pair_to(
        &mut player_a,
        (0.5, -1.0),
        &mut player_b,
        (0.5, 1.0),
        0.35,
        120,
    )
    .await?;

    let a_eid = player_a.entity_id.expect("PlayerA entity_id");
    let b_eid = player_b.entity_id.expect("PlayerB entity_id");

    // 5a. PlayerA hits PlayerB (WHO HAS FIRE RESISTANCE) with Fire Aspect II sword:
    //     PlayerB catches ON_FIRE (0x01) metadata, but takes ZERO burn damage over 30 ticks!
    player_a.select_hotbar(0).await?;
    player_b.select_hotbar(0).await?;
    let (a_yaw, a_pitch) =
        yaw_pitch_to((player_a.x, player_a.y, player_a.z), (player_b.x, player_b.y, player_b.z));
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((a_yaw, a_pitch)),
        false,
        None,
    )
    .await?;

    player_a.clear_history();
    player_b.clear_history();
    player_a.inner.send_animation().await?;
    player_a
        .inner
        .send_use_entity(b_eid, UseEntityAction::Attack)
        .await?;
    // Let melee hit register & settle knockback
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    let hp_b_post_hit = handle.get_player(player_b.uuid).unwrap().health;
    assert!(
        hp_b_post_hit < 20.0,
        "PlayerA Fire Aspect II sword melee hit must damage PlayerB"
    );
    assert!(
        player_b.has_on_fire_metadata(b_eid) || player_a.has_on_fire_metadata(b_eid),
        "Fire Aspect II must set ON_FIRE (0x01) metadata on PlayerB"
    );
    // Tick 30 ticks (> 1.5s, > 1 fire burn cycle) and assert PlayerB takes 0 burn damage!
    for _ in 0..30 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    let hp_b_after_burn_wait = handle.get_player(player_b.uuid).unwrap().health;
    assert!(
        hp_b_after_burn_wait >= hp_b_post_hit - 1e-4,
        "PlayerB with Fire Resistance must take 0 burn damage (post_hit={hp_b_post_hit}, after_30t={hp_b_after_burn_wait})"
    );

    // 5b. Walk back within melee reach; PlayerB hits PlayerA (NO FIRE RESISTANCE) with Fire Aspect II:
    //     PlayerA catches ON_FIRE (0x01) AND takes burn damage over the next 30 ticks!
    walk_pair_to(
        &mut player_a,
        (0.5, -1.0),
        &mut player_b,
        (0.5, 1.0),
        0.35,
        40,
    )
    .await?;
    let (b_yaw, b_pitch) =
        yaw_pitch_to((player_b.x, player_b.y, player_b.z), (player_a.x, player_a.y, player_a.z));
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        None,
        false,
        Some((b_yaw, b_pitch)),
    )
    .await?;

    player_a.clear_history();
    player_b.clear_history();
    player_b.inner.send_animation().await?;
    player_b
        .inner
        .send_use_entity(a_eid, UseEntityAction::Attack)
        .await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    let hp_a_post_hit = handle.get_player(player_a.uuid).unwrap().health;
    assert!(
        hp_a_post_hit < 20.0,
        "PlayerB sword hit must wound PlayerA (hp={hp_a_post_hit})"
    );
    assert!(
        player_a.has_on_fire_metadata(a_eid) || player_b.has_on_fire_metadata(a_eid),
        "Fire Aspect II must set ON_FIRE (0x01) metadata on PlayerA"
    );
    // Hit PlayerA a second time so PlayerA is clearly below 14 HP for Splash Healing verification
    let mut hp_a_dropped_from_burn = false;
    for _ in 0..32 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        let cur = handle.get_player(player_a.uuid).unwrap().health;
        if cur < hp_a_post_hit - 1e-3 {
            hp_a_dropped_from_burn = true;
            break;
        }
    }
    assert!(
        hp_a_dropped_from_burn,
        "PlayerA without Fire Resistance must take burn damage from Fire Aspect II (post_hit={hp_a_post_hit}, now={})",
        handle.get_player(player_a.uuid).unwrap().health
    );
    // Settle PlayerA on ground and extinguish remaining fire before measuring clean heal delta
    for _ in 0..10 {
        if player_a.on_ground && player_a.vx.abs() < 0.01 && player_a.vz.abs() < 0.01 {
            break;
        }
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    handle.set_fire_ticks(player_a.uuid, 0);
    // Let the 10-tick post-burn invulnerability window expire cleanly so the upcoming Ender Pearl
    // landing always applies full pearl fall damage rather than differential hurt-frame math.
    for _ in 0..12 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    // Ensure PlayerA is well below max HP so Splash Healing II heal (+up to 8 HP) is unambiguous
    let hp_a_pre_pot = handle.get_player(player_a.uuid).unwrap().health.min(11.0);
    handle.set_health(player_a.uuid, hp_a_pre_pot, 20);
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    ac_audit.assert_zero_fp("nodebuff fire aspect vs fire resistance");

    // 6. Splash Healing II (373:16421) Multi-Version Wire & Heal:
    //    Wounded PlayerA (1.21.4) looks down (pitch=85°), throws Splash Healing II (slot 4) ->
    //    - 1.21.4 receives SpawnObject(kind=73 wire type) + synthesized EntityMetadata + Effect(2007, 0xF82423)
    //    - 1.8.9 receives Effect(2002, data=16421)
    //    - PlayerA heals (up to +8 HP) with 0 NoSlow / 0 AC violations!
    let cur_yaw_a = player_a.yaw;
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((cur_yaw_a, 85.0)),
        false,
        None,
    )
    .await?;
    player_a.clear_history();
    player_b.clear_history();
    player_a.select_hotbar(4).await?;
    player_a
        .use_held_item(Some(ItemStack::new(
            ITEM_POTION,
            1,
            POTION_SPLASH_HEALING_II,
        )))
        .await?;

    let expected_wire_potion_1_21_4 =
        generated::object_type_to_wire(ProtocolVersion::V1_21_4.protocol, 73);
    let mut splash_eid_1_21_4: Option<EntityId> = None;
    let mut saw_splash_meta_1_21_4 = false;
    let mut saw_effect_2007_1_21_4 = false;
    let mut saw_effect_2002_1_8_9 = false;

    for _ in 0..20 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        for d in &player_a.history {
            if let PlayClientbound::SpawnObject { entity_id, .. } = d.packet {
                if d.spawned_player_entity_type == Some(expected_wire_potion_1_21_4) {
                    splash_eid_1_21_4 = Some(entity_id);
                }
            }
            if let Some(seid) = splash_eid_1_21_4 {
                if matches!(d.packet, PlayClientbound::EntityMetadata { entity_id, .. } if entity_id == seid) {
                    saw_splash_meta_1_21_4 = true;
                }
            }
            if matches!(
                d.packet,
                PlayClientbound::Effect {
                    effect_id: 2007,
                    data: 0xF82423,
                    ..
                }
            ) {
                saw_effect_2007_1_21_4 = true;
            }
        }
        if player_b.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::Effect {
                    effect_id: 2002,
                    data: 16421,
                    ..
                }
            )
        }) {
            saw_effect_2002_1_8_9 = true;
        }
        if splash_eid_1_21_4.is_some()
            && saw_splash_meta_1_21_4
            && saw_effect_2007_1_21_4
            && saw_effect_2002_1_8_9
        {
            break;
        }
    }
    assert!(
        splash_eid_1_21_4.is_some(),
        "1.21.4 PlayerA must receive SpawnObject(kind=73 / ThrownPotion)"
    );
    assert!(
        saw_splash_meta_1_21_4,
        "1.21.4 PlayerA must receive synthesized EntityMetadata for ThrownPotion"
    );
    assert!(
        saw_effect_2007_1_21_4,
        "1.21.4 PlayerA must receive Effect(2007, color=0xF82423)"
    );
    assert!(
        saw_effect_2002_1_8_9,
        "1.8.9 PlayerB must receive Effect(2002, data=16421)"
    );
    let hp_a_after_pot = handle.get_player(player_a.uuid).unwrap().health;
    assert!(
        hp_a_after_pot > hp_a_pre_pot + 4.0 && hp_a_after_pot <= (hp_a_pre_pot + 8.01).min(20.0),
        "Splash Healing II must heal PlayerA cleanly (before={hp_a_pre_pot}, after={hp_a_after_pot})"
    );
    ac_audit.assert_zero_fp("nodebuff splash healing II multi-version throw & heal");

    // 7. Ender Pearl (368) Flight + 16s Cooldown + Spam Block + Teleport + Pearl Damage:
    //    Look along -Z (yaw=180°, pitch=25°) toward open arena floor so pearl lands in ~4 ticks!
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((180.0, 25.0)),
        false,
        None,
    )
    .await?;
    let pos_a_before_pearl = (player_a.x, player_a.z);
    let hp_a_before_pearl = handle.get_player(player_a.uuid).unwrap().health;
    player_a.clear_history();
    player_a.select_hotbar(1).await?;
    player_a
        .use_held_item(Some(ItemStack::new(ITEM_ENDER_PEARL, 16, 0)))
        .await?;
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;

    // Verify pearl count decremented 16 -> 15 and SetExperience cooldown bar activated!
    assert_eq!(
        handle
            .get_player_slot(player_a.uuid, HOTBAR_START + 1)
            .map(|s| s.count),
        Some(15),
        "Throwing Ender Pearl must decrement stack 16 -> 15"
    );
    let saw_xp_cooldown = player_a.history.iter().any(|d| {
        matches!(
            d.packet,
            PlayClientbound::SetExperience {
                experience_bar,
                level,
                ..
            } if experience_bar > 0.5 && level >= 15
        )
    });
    assert!(
        saw_xp_cooldown,
        "Throwing Ender Pearl must activate 16s SetExperience cooldown bar"
    );

    // Immediate 2nd pearl throw must be blocked on cooldown (pearl stack stays 15!)
    player_a
        .use_held_item(Some(ItemStack::new(ITEM_ENDER_PEARL, 15, 0)))
        .await?;
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    assert_eq!(
        handle
            .get_player_slot(player_a.uuid, HOTBAR_START + 1)
            .map(|s| s.count),
        Some(15),
        "2nd pearl throw during 16s cooldown must be blocked (count stays 15)"
    );

    // Wait for pearl landing: PlayerPositionAndLook teleport + pearl damage + 0 AC violations!
    let mut saw_pearl_tp = false;
    for _ in 0..25 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        if player_a.history.iter().any(|d| {
            matches!(
                d.packet,
                PlayClientbound::PlayerPositionAndLook { x, z, .. }
                    if ((x - pos_a_before_pearl.0).powi(2) + (z - pos_a_before_pearl.1).powi(2)) > 1.0
            )
        }) {
            saw_pearl_tp = true;
            // Echo teleport cleanly on next tick
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
            break;
        }
    }
    assert!(
        saw_pearl_tp,
        "Ender Pearl landing must teleport PlayerA via PlayerPositionAndLook"
    );
    let hp_a_after_pearl = handle.get_player(player_a.uuid).unwrap().health;
    // Raw pearl damage is 5.0 HP; Diamond Protection II (EPF=8) reduces Fall damage by 24% -> 3.8 HP
    let pearl_dmg = hp_a_before_pearl - hp_a_after_pearl;
    assert!(
        (3.5..=5.1).contains(&pearl_dmg),
        "Ender Pearl landing must deal 5.0 raw pearl damage (~3.8 HP with Prot II); got delta={pearl_dmg:.2} (before={hp_a_before_pearl}, after={hp_a_after_pearl})"
    );
    ac_audit.assert_zero_fp("nodebuff ender pearl cooldown, flight & landing teleport");

    // 8. Steak (364) Eating: lower food slightly, eat Steak -> food & saturation restore cleanly!
    handle.set_health(player_a.uuid, hp_a_after_pearl, 14);
    handle.set_food_saturation(player_a.uuid, 0.0);
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    assert_eq!(player_a.food, 14);

    player_a.clear_history();
    player_a.select_hotbar(8).await?;
    player_a
        .use_held_item(Some(ItemStack::new(ITEM_STEAK, 64, 0)))
        .await?;
    for _ in 0..38 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        if player_a.food == 20 {
            break;
        }
    }
    assert_eq!(
        player_a.food, 20,
        "Eating Steak (364) must restore food to 20"
    );
    assert!(
        player_a.saturation > 0.0,
        "Eating Steak (364) must restore saturation > 0.0 (got {})",
        player_a.saturation
    );
    assert_eq!(
        handle
            .get_player_slot(player_a.uuid, HOTBAR_START + 8)
            .map(|s| s.count),
        Some(63),
        "Eating Steak must consume 1 item (64 -> 63)"
    );
    ac_audit.assert_zero_fp("nodebuff steak eating");

    // 9. Conclude NoDebuff match (PlayerB forfeits cleanly via `/duel leave`) -> verify NoDebuff
    //    ELO updates independently from Classic ELO and both return to duels_lobby with 0 AC FP!
    player_b.inner.send_command("duel leave").await?;
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        80,
    )
    .await?;

    let stats_file = read_duels_stats_file(&env.duels_data)?;
    let stats_a = stats_file
        .players
        .get(&player_a.uuid)
        .expect("PlayerA stats persisted");
    let stats_b = stats_file
        .players
        .get(&player_b.uuid)
        .expect("PlayerB stats persisted");
    assert!(
        stats_a.nodebuff.elo > 1000 && stats_a.nodebuff.wins == 1,
        "PlayerA NoDebuff ELO must increase: {:?}",
        stats_a.nodebuff
    );
    assert!(
        stats_b.nodebuff.elo < 1000 && stats_b.nodebuff.losses == 1,
        "PlayerB NoDebuff ELO must decrease: {:?}",
        stats_b.nodebuff
    );
    // Classic ELO MUST remain completely independent (1000 / 0W / 0L)!
    assert_eq!(
        (stats_a.classic.elo, stats_a.classic.wins, stats_a.classic.losses),
        (1000, 0, 0),
        "NoDebuff match must not touch PlayerA Classic ELO"
    );
    assert_eq!(
        (stats_b.classic.elo, stats_b.classic.wins, stats_b.classic.losses),
        (1000, 0, 0),
        "NoDebuff match must not touch PlayerB Classic ELO"
    );

    player_a.assert_no_elo_or_matchmaking_text("nodebuff 1.21.4 player_a wire chat/GUI/scoreboard");
    player_b.assert_no_elo_or_matchmaking_text("nodebuff 1.8.9 player_b wire chat/GUI/scoreboard");

    ac_audit.assert_zero_fp("nodebuff 1.21.4 vs 1.8.9 end-to-end");

    player_a.disconnect().await?;
    player_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}

// ============================================================================
// TEST 3: Auth Lockdown, BedWars Mutual Exclusion, Disconnect Forfeit &
//         Dynamic `cdylib` (`liba05777mc_duels.so`) Loading
// ============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duels_auth_bedwars_isolation_disconnect_forfeit_and_cdylib_load() -> anyhow::Result<()> {
    // ------------------------------------------------------------------------
    // Part A: Auth Lockdown + Mid-Duel Disconnect Forfeit
    // ------------------------------------------------------------------------
    {
        let env = prepare_duels_test_env(1, 1)?;
        let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

        let auth_cfg = AuthConfig {
            pbkdf2_iterations: 10_000,
            auth_timeout_seconds: 60,
            reminder_interval_seconds: 5,
            ..AuthConfig::default()
        }
        .normalized();
        let auth_plugin = AuthPlugin::with_config(auth_cfg, &env.auth_data);
        let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
        let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
        let duels_rt = duels_plugin.runtime();

        let server = ServerBuilder::new(srv_cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .with_plugin(Box::new(auth_plugin))
            .with_plugin(Box::new(lobby_plugin))
            .with_plugin(Box::new(duels_plugin))
            .build()?
            .start()?;
        let ac_audit = AcAudit::attach(&server);
        let addr = server.local_addr();
        let handle = server.server_handle();
        let auth_api = server
            .services()
            .get::<Arc<dyn AuthApi>>()
            .expect("AuthApi must be registered");

        let mut user_a = DuelClient::connect(addr, ProtocolVersion::V1_8_9, "AuthDuelA").await?;
        let mut user_b = DuelClient::connect(addr, ProtocolVersion::V1_21_4, "AuthDuelB").await?;
        for _ in 0..3 {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
        }
        assert!(auth_api.is_locked(user_a.uuid));
        assert!(auth_api.is_locked(user_b.uuid));

        // 1. Unauthenticated user_a is blocked from `/duel` and `goto_duels` gateway NPC
        user_a.clear_history();
        user_a.inner.send_command("duel queue classic 1v1").await?;
        let goto_duels_eid = user_a
            .find_npc_near(6.5, 66.0, -12.5, 1.0)
            .expect("goto_duels gateway NPC spawned in bw_lobby");
        user_a
            .inner
            .send_use_entity(goto_duels_eid, UseEntityAction::Interact)
            .await?;
        for _ in 0..5 {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(user_a.uuid),
            None,
            "unauthenticated player must not be allowed to queue for Duels"
        );
        assert_eq!(
            handle.player_world(user_a.uuid).as_deref(),
            Some("bw_lobby"),
            "unauthenticated player must remain locked in bw_lobby"
        );
        assert!(
            !user_a.history.iter().any(|d| matches!(
                d.packet,
                PlayClientbound::OpenWindow {
                    window_id: DUELS_SELECTOR_WINDOW_ID,
                    ..
                }
            )),
            "unauthenticated player must not open Duels Selector GUI"
        );

        // 2. Register + login both users (test explicit `/logout` + `/login` too!)
        user_a.inner.send_command("register Pass1234 Pass1234").await?;
        user_b.inner.send_command("register Pass1234 Pass1234").await?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && (auth_api.is_locked(user_a.uuid) || auth_api.is_locked(user_b.uuid))
        {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
        }
        assert!(!auth_api.is_locked(user_a.uuid));
        assert!(!auth_api.is_locked(user_b.uuid));

        // Verify `/logout` works in lobby, then `/login` unlocks again
        user_a.inner.send_command("logout").await?;
        for _ in 0..5 {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
            if auth_api.is_locked(user_a.uuid) {
                break;
            }
        }
        assert!(
            auth_api.is_locked(user_a.uuid),
            "/logout must work normally outside a duel"
        );
        user_a.inner.send_command("login Pass1234").await?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && auth_api.is_locked(user_a.uuid) {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
        }
        assert!(!auth_api.is_locked(user_a.uuid));

        // 3. Authenticated `/duel queue` starts active duel!
        user_a.clear_history();
        user_b.clear_history();
        user_a.inner.send_command("duel queue classic 1v1").await?;
        for _ in 0..3 {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(user_a.uuid),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
        );
        user_b.inner.send_command("duel queue classic 1v1").await?;
        wait_for_world_pair(
            &handle,
            &mut user_a,
            &mut user_b,
            |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
            40,
        )
        .await?;
        wait_for_match_active(&mut user_a, &mut user_b, &duels_rt, 60).await?;

        // 4. During active duel, `/logout` and `/unregister` MUST be blocked!
        user_a.inner.send_command("logout").await?;
        user_a.inner.send_command("unregister Pass1234").await?;
        for _ in 0..6 {
            step_pair(&mut user_a, &mut user_b, false, None, false, None).await?;
        }
        assert!(
            !auth_api.is_locked(user_a.uuid),
            "/logout and /unregister must be blocked during an active duel"
        );
        assert!(duels_rt.is_in_active_or_countdown_duel(user_a.uuid));

        // 5. Disconnect Forfeit: user_b disconnects mid-duel -> user_a immediately wins,
        //    ELO updates in duels.json, arena resets cleanly, and user_a returns to duels_lobby!
        let user_b_uuid = user_b.uuid;
        user_b.disconnect().await?;

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            user_a.step_tick(false, None, None).await?;
            if handle.player_world(user_a.uuid).as_deref() == Some("duels_lobby")
                && !duels_rt.is_in_any_duel(user_a.uuid)
            {
                break;
            }
        }
        assert_eq!(
            handle.player_world(user_a.uuid).as_deref(),
            Some("duels_lobby"),
            "winner must return to duels_lobby after opponent disconnect forfeit"
        );
        assert!(!duels_rt.is_in_any_duel(user_a.uuid));

        let stats = read_duels_stats_file(&env.duels_data)?;
        let sa = stats.players.get(&user_a.uuid).expect("winner stats");
        let sb = stats.players.get(&user_b_uuid).expect("forfeiter stats");
        assert!(
            sa.classic.elo > 1000 && sa.classic.wins == 1,
            "disconnect forfeit must award win & ELO to remaining player: {:?}",
            sa.classic
        );
        assert!(
            sb.classic.elo < 1000 && sb.classic.losses == 1,
            "disconnect forfeit must record loss & ELO drop for disconnected player: {:?}",
            sb.classic
        );

        ac_audit.assert_zero_fp("auth lockdown + disconnect forfeit");
        user_a.disconnect().await?;
        server.shutdown();
        server.wait_stopped().await;
    }

    // ------------------------------------------------------------------------
    // Part B: BedWars Mutual Exclusion
    // ------------------------------------------------------------------------
    {
        let env = prepare_duels_test_env(1, 1)?;
        let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

        let bw_plugin = BedwarsPlugin::with_config_root(env.root.clone());
        let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
        let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
        let duels_rt = duels_plugin.runtime();

        let server = ServerBuilder::new(srv_cfg)
            .without_disk_persistence()
            .without_dynamic_plugins()
            .with_plugin(Box::new(bw_plugin))
            .with_plugin(Box::new(lobby_plugin))
            .with_plugin(Box::new(duels_plugin))
            .build()?
            .start()?;
        let ac_audit = AcAudit::attach(&server);
        let addr = server.local_addr();
        let handle = server.server_handle();
        let bw_api = server
            .services()
            .get::<Arc<dyn BedwarsApi>>()
            .expect("BedwarsApi must be registered");

        let mut p1 = DuelClient::connect(addr, ProtocolVersion::V1_8_9, "IsoPlayer1").await?;
        let mut p2 = DuelClient::connect(addr, ProtocolVersion::V26_4_1, "IsoPlayer2").await?;
        for _ in 0..3 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
        }

        // 1. Queue in Duels -> joining BedWars is blocked while queued (preserving Duels queue);
        //    leaving Duels queue first then allows `/bw join solo` cleanly!
        p1.inner.send_command("duel queue classic 1v1").await?;
        for _ in 0..4 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(p1.uuid),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne))
        );

        p1.inner.send_command("bw join solo").await?;
        for _ in 0..6 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
        }
        assert!(
            bw_api.player_arena(p1.uuid).is_none(),
            "player queued in Duels must be blocked from joining BedWars directly"
        );
        assert_eq!(
            duels_rt.player_queue(p1.uuid),
            Some(QueueKey::new(DuelMode::Classic, TeamSize::OneVOne)),
            "blocked /bw join must preserve player's Duels queue"
        );

        p1.inner.send_command("duel leave").await?;
        for _ in 0..4 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
        }
        assert_eq!(duels_rt.player_queue(p1.uuid), None);

        p1.inner.send_command("bw join solo").await?;
        for _ in 0..10 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
            if bw_api.player_arena(p1.uuid).is_some() {
                break;
            }
        }
        assert!(
            bw_api.player_arena(p1.uuid).is_some(),
            "p1 must join BedWars arena after leaving Duels queue"
        );

        // 2. While inside BedWars, queueing `/duel` MUST be blocked!
        p1.inner.send_command("duel queue classic 1v1").await?;
        for _ in 0..4 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(p1.uuid),
            None,
            "player inside BedWars must be blocked from queueing Duels"
        );

        // 3. Leave BedWars (returns to `bedwars_lobby`), start an active 1v1 Duel -> joining BedWars during active Duel is cancelled!
        p1.inner.send_command("bw leave").await?;
        wait_for_world_pair(
            &handle,
            &mut p1,
            &mut p2,
            |wa, wb| wa == Some("bedwars_lobby") && wb == Some("bw_lobby"),
            40,
        )
        .await?;
        assert!(bw_api.player_arena(p1.uuid).is_none());

        p1.clear_history();
        p2.clear_history();
        p1.inner.send_command("duel queue classic 1v1").await?;
        p2.inner.send_command("duel queue classic 1v1").await?;
        wait_for_world_pair(
            &handle,
            &mut p1,
            &mut p2,
            |wa, wb| wa.is_some_and(|w| w.starts_with("duels_")) && wa == wb,
            40,
        )
        .await?;
        wait_for_match_active(&mut p1, &mut p2, &duels_rt, 60).await?;

        p1.inner.send_command("bw join solo").await?;
        for _ in 0..6 {
            step_pair(&mut p1, &mut p2, false, None, false, None).await?;
        }
        assert!(
            bw_api.player_arena(p1.uuid).is_none(),
            "joining BedWars during an active Duel must be cancelled"
        );
        assert!(
            duels_rt.is_in_active_or_countdown_duel(p1.uuid),
            "p1 must remain inside active Duel after cancelled BedWars join"
        );

        ac_audit.assert_zero_fp("bedwars mutual exclusion");
        p1.disconnect().await?;
        p2.disconnect().await?;
        server.shutdown();
        server.wait_stopped().await;
    }

    // ------------------------------------------------------------------------
    // Part C: Dynamic `cdylib` (`liba05777mc_duels.so`) Load, Enable & Disable
    // ------------------------------------------------------------------------
    {
        let lib_name = if cfg!(target_os = "macos") {
            "liba05777mc_duels.dylib"
        } else if cfg!(target_os = "windows") {
            "a05777mc_duels.dll"
        } else {
            "liba05777mc_duels.so"
        };
        let so_path = repo_root().join("target/debug").join(lib_name);
        assert!(
            so_path.is_file(),
            "missing compiled cdylib {} (run `cargo build --workspace --lib` first)",
            so_path.display()
        );

        let dyn_temp = tempfile::tempdir()?;
        let dyn_plugins_dir = dyn_temp.path().join("plugins");
        let duels_data_dir = dyn_plugins_dir.join("a05777mc-duels");
        std::fs::create_dir_all(&duels_data_dir)?;
        // Isolated config inside plugin data_dir so dynamic on_enable writes only inside tempdir
        let mut cfg = DuelsConfig::default();
        cfg.arenas.clear(); // No disk map load required for MockServerHandle lifecycle check
        std::fs::write(
            duels_data_dir.join("duels.toml"),
            toml::to_string_pretty(&cfg)?,
        )?;

        let mock_srv = Arc::new(MockServerHandle::new());
        let mut pm = PluginManager::new();
        let meta = pm.load_dynamic_file(&so_path)?;
        assert_eq!(meta.id, "a05777mc-duels");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        pm.enable_all(
            &dyn_plugins_dir,
            Arc::clone(&mock_srv) as Arc<dyn ServerHandle>,
        )?;
        assert!(
            pm.commands()
                .list_commands()
                .iter()
                .any(|c| c.name == "duel"),
            "dynamically loaded liba05777mc_duels must register /duel command"
        );
        pm.disable_all();
    }

    Ok(())
}

// ============================================================================
// TEST 4: Queue Exit UX Real-TCP E2E (1.8.9 & 26.4.1)
//   - Join queue via `duels_classic` NPC: Red Bed (slot 43 / item 355),
//     clickable `[取消排队]` (`/duel leave`), ActionBar (`position = 2`),
//     zero forbidden ELO/匹配/matchmaking/MMR text
//   - Lobby switch (`/hub` -> `bw_lobby`) while queued: MainHub hotbar
//     (`36/37/38/40/44`) intact + Monitor re-equips Red Bed in slot 43
//   - Right-click Red Bed in hotbar slot 7 -> clears queue & slot 43
//   - NPC toggle-cancel after `NPC_CLICK_COOLDOWN` (> 350ms)
//   - Mode Selector GUI (`window_id = 60`) slot 10 glint NBT + toggle-cancel
//   - `/duel cancel` after `/duel queue nodebuff 1v1`
//   - 0 Anticheat violations across the entire flow
// ============================================================================

fn chat_component_has_click_event(comp: &ChatComponent, expected: &ClickEvent) -> bool {
    if comp.click_event.as_ref() == Some(expected) {
        return true;
    }
    comp.extra
        .iter()
        .any(|child| chat_component_has_click_event(child, expected))
}

fn latest_selector_slot_item(client: &DuelClient, target_slot: usize) -> Option<ItemStack> {
    for d in client.history.iter().rev() {
        match &d.packet {
            PlayClientbound::SetSlot {
                window_id,
                slot,
                item,
            } if *window_id == DUELS_SELECTOR_WINDOW_ID as i8 && *slot == target_slot as i16 => {
                return item.clone();
            }
            PlayClientbound::WindowItems { window_id, slots }
                if *window_id == DUELS_SELECTOR_WINDOW_ID =>
            {
                return slots.get(target_slot).cloned().flatten();
            }
            _ => {}
        }
    }
    None
}

fn assert_red_bed_equipped(
    handle: &Arc<dyn ServerHandle>,
    client: &mut DuelClient,
    label: &str,
) {
    let srv_item = handle
        .get_player_slot(client.uuid, QUEUE_LEAVE_WINDOW_SLOT)
        .unwrap_or_else(|| {
            panic!(
                "[{label}] server slot {QUEUE_LEAVE_WINDOW_SLOT} must contain Leave-Queue Red Bed"
            )
        });
    assert_eq!(
        srv_item.item_id, ITEM_BED,
        "[{label}] server slot {QUEUE_LEAVE_WINDOW_SLOT} must be Red Bed (355)"
    );
    assert!(
        is_queue_leave_item(&srv_item),
        "[{label}] server slot {QUEUE_LEAVE_WINDOW_SLOT} must satisfy is_queue_leave_item: {srv_item:?}"
    );

    let wire_item = client
        .slots
        .get(&(QUEUE_LEAVE_WINDOW_SLOT as i16))
        .and_then(|o| o.as_ref())
        .unwrap_or_else(|| {
            panic!(
                "[{label}] wire slot {QUEUE_LEAVE_WINDOW_SLOT} must contain Leave-Queue Red Bed"
            )
        })
        .clone();
    assert_eq!(
        wire_item.item_id, ITEM_BED,
        "[{label}] wire slot {QUEUE_LEAVE_WINDOW_SLOT} must decode as Red Bed (355)"
    );
    assert!(
        is_queue_leave_item(&wire_item),
        "[{label}] wire slot {QUEUE_LEAVE_WINDOW_SLOT} must decode Leave-Queue Red Bed NBT: {wire_item:?}"
    );
    if let Some(name) = wire_item.display_name() {
        client.visible_texts.push(name);
    }
    client.visible_texts.extend(wire_item.lore());
}

fn assert_red_bed_cleared(
    handle: &Arc<dyn ServerHandle>,
    client: &DuelClient,
    label: &str,
) {
    assert!(
        handle
            .get_player_slot(client.uuid, QUEUE_LEAVE_WINDOW_SLOT)
            .is_none(),
        "[{label}] server slot {QUEUE_LEAVE_WINDOW_SLOT} must be cleared to None"
    );
    assert!(
        client
            .slots
            .get(&(QUEUE_LEAVE_WINDOW_SLOT as i16))
            .and_then(|o| o.as_ref())
            .is_none(),
        "[{label}] wire slot {QUEUE_LEAVE_WINDOW_SLOT} must be cleared to None"
    );
}

fn assert_main_hub_hotbar_intact(
    handle: &Arc<dyn ServerHandle>,
    client: &DuelClient,
    label: &str,
) {
    for (slot, expected_id, desc) in [
        (SLOT_MAIN_SWITCHER, ITEM_COMPASS, "MainHub Switcher Compass"),
        (SLOT_MAIN_FRIENDS, ITEM_BOOK, "MainHub Friends Book"),
        (SLOT_MAIN_PARTY, ITEM_PAPER, "MainHub Party Paper"),
        (SLOT_REPLAYS, ITEM_CLOCK, "MainHub Replays Clock"),
        (SLOT_VISIBILITY, ITEM_DYE, "MainHub Visibility Dye"),
    ] {
        assert_eq!(
            handle.get_player_slot(client.uuid, slot).map(|i| i.item_id),
            Some(expected_id),
            "[{label}] server MainHub slot {slot} ({desc}) must remain untouched"
        );
        assert_eq!(
            client
                .slots
                .get(&(slot as i16))
                .and_then(|o| o.as_ref())
                .map(|i| i.item_id),
            Some(expected_id),
            "[{label}] wire MainHub slot {slot} ({desc}) must remain untouched"
        );
    }
}

fn assert_queue_join_chat_and_action_bar(client: &DuelClient, label: &str) {
    let expected_click = ClickEvent::run_command("/duel leave");
    let saw_clickable_cancel = client.history.iter().any(|d| {
        matches!(
            &d.packet,
            PlayClientbound::ChatMessage { message, position }
                if *position != ChatPosition::ActionBar
                    && message.to_plain_text().contains("[取消排队]")
                    && chat_component_has_click_event(message, &expected_click)
        )
    });
    assert!(
        saw_clickable_cancel,
        "[{label}] queue join chat must include `[取消排队]` with ClickEvent::run_command(\"/duel leave\")"
    );

    let saw_queue_action_bar = client.history.iter().any(|d| {
        matches!(
            &d.packet,
            PlayClientbound::ChatMessage { message, position }
                if position.as_u8() == 2
                    && *position == ChatPosition::ActionBar
                    && message.to_plain_text().contains("正在排队")
                    && message.to_plain_text().contains("Classic")
        )
    });
    assert!(
        saw_queue_action_bar,
        "[{label}] queue join must send ActionBar (position=2) showing live queue status"
    );
}

fn assert_queue_exit_confirmed(client: &DuelClient, label: &str) {
    let saw_exit_chat = client.history.iter().any(|d| {
        matches!(
            &d.packet,
            PlayClientbound::ChatMessage { message, position }
                if *position != ChatPosition::ActionBar
                    && message.to_plain_text().contains("已退出")
                    && message.to_plain_text().contains("排队")
        )
    });
    assert!(
        saw_exit_chat,
        "[{label}] queue exit must send confirmation chat message"
    );
    let saw_cleared_action_bar = client.history.iter().any(|d| {
        matches!(
            &d.packet,
            PlayClientbound::ChatMessage { message, position }
                if *position == ChatPosition::ActionBar && message.to_plain_text().is_empty()
        )
    });
    assert!(
        saw_cleared_action_bar,
        "[{label}] queue exit must clear ActionBar (position=2, empty text)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duels_queue_exit_red_bed_npc_gui_toggle_lobby_switch_and_cancel_e2e() -> anyhow::Result<()>
{
    let env = prepare_duels_test_env(1, 1)?;
    let srv_cfg = server_config_with_default_ac(&env.plugins_dir);

    let lobby_plugin = LobbyPlugin::with_config_path(env.lobby_toml.clone());
    let duels_plugin = DuelsPlugin::with_paths(env.duels_toml.clone(), env.duels_data.clone());
    let duels_rt = duels_plugin.runtime();
    let social_plugin = SocialPlugin::with_config(
        SocialConfig::default(),
        env.root.join("data/social.json"),
    );

    let server = ServerBuilder::new(srv_cfg)
        .without_disk_persistence()
        .without_dynamic_plugins()
        .with_plugin(Box::new(lobby_plugin))
        .with_plugin(Box::new(duels_plugin))
        .with_plugin(Box::new(social_plugin))
        .build()?
        .start()?;
    let ac_audit = AcAudit::attach(&server);
    let addr = server.local_addr();
    let handle = server.server_handle();

    let mut player_a = DuelClient::connect(addr, ProtocolVersion::V1_8_9, "QueueExit189").await?;
    let mut player_b = DuelClient::connect(addr, ProtocolVersion::V26_4_1, "QueueExit264").await?;
    for _ in 0..3 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(handle.player_world(player_a.uuid).as_deref(), Some("bw_lobby"));
    assert_eq!(handle.player_world(player_b.uuid).as_deref(), Some("bw_lobby"));

    // Move both 1.8.9 & 26.4.1 clients into `duels_lobby` and walk legitimately around the west
    // side of the sunken sparring ring (`x ∈ [-6..=6], z ∈ [-4..=6]`) to stand within reach of the
    // `duels_classic` NPC at `(-12.5, 66.0, -6.5)`.
    player_a.spawned_players.clear();
    player_b.spawned_players.clear();
    player_a.inner.send_command("duellobby").await?;
    player_b.inner.send_command("duellobby").await?;
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa == Some("duels_lobby") && wb == Some("duels_lobby"),
        40,
    )
    .await?;

    let classic_npc_a = player_a
        .find_npc_near(-12.5, 66.0, -6.5, 1.0)
        .expect("1.8.9 PlayerA must observe duels_classic NPC near (-12.5, 66.0, -6.5)");
    let classic_npc_b = player_b
        .find_npc_near(-12.5, 66.0, -6.5, 1.0)
        .expect("26.4.1 PlayerB must observe duels_classic NPC near (-12.5, 66.0, -6.5)");
    assert_eq!(classic_npc_a, classic_npc_b);

    walk_pair_to(
        &mut player_a,
        (-8.5, 10.5),
        &mut player_b,
        (-7.5, 10.5),
        0.6,
        90,
    )
    .await?;
    walk_pair_to(
        &mut player_a,
        (-9.5, -3.5),
        &mut player_b,
        (-8.5, -3.5),
        0.6,
        120,
    )
    .await?;
    ac_audit.assert_zero_fp("walk to duels_classic NPC in duels_lobby");

    let classic_key = QueueKey::new(DuelMode::Classic, TeamSize::OneVOne);
    let nodebuff_key = QueueKey::new(DuelMode::NoDebuff, TeamSize::OneVOne);
    let npc_cooldown_wait = NPC_CLICK_COOLDOWN.max(Duration::from_millis(350))
        + Duration::from_millis(30);

    // ------------------------------------------------------------------------
    // 1. 1.8.9 PlayerA joins queue via `duels_classic` NPC:
    //    - Red Bed (355) in slot 43
    //    - Clickable `[取消排队]` with ClickEvent::run_command("/duel leave")
    //    - ActionBar (position = 2) showing live queue status
    // ------------------------------------------------------------------------
    let (yaw_a, pitch_a) = yaw_pitch_to((player_a.x, player_a.y, player_a.z), (-12.5, 66.0, -6.5));
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        Some((yaw_a, pitch_a)),
        false,
        None,
    )
    .await?;
    player_a.clear_history();
    player_a
        .inner
        .send_use_entity(classic_npc_a, UseEntityAction::Interact)
        .await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(duels_rt.player_queue(player_a.uuid), Some(classic_key));
    assert_red_bed_equipped(&handle, &mut player_a, "1.8.9 join via duels_classic NPC");
    assert_queue_join_chat_and_action_bar(&player_a, "1.8.9 join via duels_classic NPC");
    ac_audit.assert_zero_fp("1.8.9 join queue via duels_classic NPC");

    // ------------------------------------------------------------------------
    // 2. Switch lobby (`/hub` -> `bw_lobby`) while queued (1.8.9 PlayerA):
    //    - LobbyPlugin equips MainHub hotbar (`36/37/38/40/44`)
    //    - DuelsPlugin (`EventPriority::Monitor`) immediately re-equips Red Bed in slot 43
    //      without touching MainHub slots (`36/37/38/40/44`)!
    // ------------------------------------------------------------------------
    player_a.clear_history();
    player_a.inner.send_command("hub").await?;
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa == Some("bw_lobby") && wb == Some("duels_lobby"),
        40,
    )
    .await?;
    assert_eq!(
        duels_rt.player_queue(player_a.uuid),
        Some(classic_key),
        "switching to bw_lobby via /hub must keep player queued"
    );
    assert_main_hub_hotbar_intact(&handle, &player_a, "1.8.9 /hub while queued");
    assert_red_bed_equipped(&handle, &mut player_a, "1.8.9 /hub Monitor re-equip");
    assert!(
        player_a.history.iter().any(|d| matches!(
            &d.packet,
            PlayClientbound::ChatMessage { message, position }
                if *position == ChatPosition::ActionBar
                    && message.to_plain_text().contains("正在排队")
        )),
        "1.8.9 /hub world change while queued must refresh queue ActionBar"
    );
    ac_audit.assert_zero_fp("1.8.9 /hub lobby switch while queued");

    // ------------------------------------------------------------------------
    // 3. Right-click Red Bed in hotbar slot 7 (`QUEUE_LEAVE_HOTBAR_SLOT`) on 1.8.9:
    //    - Queue immediately clears (`None`), slot 43 clears to `None`, chat confirms exit,
    //      MainHub slots (`36/37/38/40/44`) remain untouched!
    // ------------------------------------------------------------------------
    player_a.clear_history();
    player_a
        .select_hotbar(i16::from(QUEUE_LEAVE_HOTBAR_SLOT))
        .await?;
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    let held_bed_a = handle.get_player_slot(player_a.uuid, QUEUE_LEAVE_WINDOW_SLOT);
    player_a.use_held_item(held_bed_a).await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(
        duels_rt.player_queue(player_a.uuid),
        None,
        "right-clicking Red Bed in slot 7 must immediately clear queue"
    );
    assert_red_bed_cleared(&handle, &player_a, "1.8.9 right-click Red Bed cancel");
    assert_main_hub_hotbar_intact(&handle, &player_a, "1.8.9 after Red Bed cancel");
    assert_queue_exit_confirmed(&player_a, "1.8.9 right-click Red Bed cancel");
    ac_audit.assert_zero_fp("1.8.9 right-click Red Bed cancel");

    // ------------------------------------------------------------------------
    // 4. 26.4.1 PlayerB joins queue via `duels_classic` NPC + NPC toggle-cancel
    //    after `NPC_CLICK_COOLDOWN` (> 350ms), then re-queues, switches via `/hub`,
    //    and cancels by right-clicking Red Bed in slot 7!
    // ------------------------------------------------------------------------
    let (yaw_b, pitch_b) = yaw_pitch_to((player_b.x, player_b.y, player_b.z), (-12.5, 66.0, -6.5));
    step_pair(
        &mut player_a,
        &mut player_b,
        false,
        None,
        false,
        Some((yaw_b, pitch_b)),
    )
    .await?;
    player_b.clear_history();
    let first_npc_click = Instant::now();
    player_b
        .inner
        .send_use_entity(classic_npc_b, UseEntityAction::Interact)
        .await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(duels_rt.player_queue(player_b.uuid), Some(classic_key));
    assert_red_bed_equipped(&handle, &mut player_b, "26.4.1 join via duels_classic NPC");
    assert_queue_join_chat_and_action_bar(&player_b, "26.4.1 join via duels_classic NPC");

    // Wait past NPC_CLICK_COOLDOWN (> 350ms) with authentic paced ticks -> click same NPC -> cancels!
    while Instant::now().duration_since(first_npc_click) < npc_cooldown_wait {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    player_b.clear_history();
    let second_npc_click = Instant::now();
    player_b
        .inner
        .send_use_entity(classic_npc_b, UseEntityAction::Interact)
        .await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(
        duels_rt.player_queue(player_b.uuid),
        None,
        "clicking the same duels_classic NPC again past cooldown must toggle-cancel queue"
    );
    assert_red_bed_cleared(&handle, &player_b, "26.4.1 NPC toggle-cancel");
    assert_queue_exit_confirmed(&player_b, "26.4.1 NPC toggle-cancel");
    ac_audit.assert_zero_fp("26.4.1 duels_classic NPC toggle-cancel");

    // Re-queue 26.4.1 PlayerB via `duels_classic` NPC past cooldown -> `/hub` -> Red Bed cancel
    while Instant::now().duration_since(second_npc_click) < npc_cooldown_wait {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    player_b.clear_history();
    player_b
        .inner
        .send_use_entity(classic_npc_b, UseEntityAction::Interact)
        .await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(duels_rt.player_queue(player_b.uuid), Some(classic_key));

    player_b.clear_history();
    player_b.inner.send_command("hub").await?;
    wait_for_world_pair(
        &handle,
        &mut player_a,
        &mut player_b,
        |wa, wb| wa == Some("bw_lobby") && wb == Some("bw_lobby"),
        40,
    )
    .await?;
    assert_eq!(duels_rt.player_queue(player_b.uuid), Some(classic_key));
    assert_main_hub_hotbar_intact(&handle, &player_b, "26.4.1 /hub while queued");
    assert_red_bed_equipped(&handle, &mut player_b, "26.4.1 /hub Monitor re-equip");

    player_b.clear_history();
    player_b
        .select_hotbar(i16::from(QUEUE_LEAVE_HOTBAR_SLOT))
        .await?;
    step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    let held_bed_b = handle.get_player_slot(player_b.uuid, QUEUE_LEAVE_WINDOW_SLOT);
    player_b.use_held_item(held_bed_b).await?;
    for _ in 0..4 {
        step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
    }
    assert_eq!(duels_rt.player_queue(player_b.uuid), None);
    assert_red_bed_cleared(&handle, &player_b, "26.4.1 right-click Red Bed cancel");
    assert_main_hub_hotbar_intact(&handle, &player_b, "26.4.1 after Red Bed cancel");
    assert_queue_exit_confirmed(&player_b, "26.4.1 right-click Red Bed cancel");
    ac_audit.assert_zero_fp("26.4.1 /hub switch and right-click Red Bed cancel");

    // ------------------------------------------------------------------------
    // 5. Mode Selector GUI (`window_id = 60`) Glint + Toggle-Cancel (1.8.9 & 26.4.1):
    //    - Queue for Classic 1v1, open `/duel` GUI 60
    //    - Verify slot 10 (Classic 1v1) has enchanted NBT (`nbt_bytes.is_some()` & glint enchants)
    //      and slot 40 shows Leave Queue Barrier (`166`)
    //    - Click slot 10 -> queue immediately cancels!
    // ------------------------------------------------------------------------
    for is_a in [true, false] {
        let label = if is_a {
            "1.8.9 GUI 60 glint & toggle-cancel"
        } else {
            "26.4.1 GUI 60 glint & toggle-cancel"
        };
        let target_uuid = if is_a { player_a.uuid } else { player_b.uuid };

        if is_a {
            player_a.clear_history();
            player_a.inner.send_command("duel queue classic 1v1").await?;
        } else {
            player_b.clear_history();
            player_b.inner.send_command("duel queue classic 1v1").await?;
        }
        for _ in 0..4 {
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(target_uuid),
            Some(classic_key),
            "[{label}] must be queued in Classic 1v1 before opening /duel GUI"
        );

        if is_a {
            player_a.clear_history();
            player_a.inner.send_command("duel").await?;
        } else {
            player_b.clear_history();
            player_b.inner.send_command("duel").await?;
        }

        let mut opened_gui = false;
        for _ in 0..10 {
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
            let client = if is_a { &player_a } else { &player_b };
            let has_open = client.history.iter().any(|d| {
                matches!(
                    d.packet,
                    PlayClientbound::OpenWindow {
                        window_id: DUELS_SELECTOR_WINDOW_ID,
                        ..
                    }
                )
            });
            if has_open && latest_selector_slot_item(client, SLOT_CLASSIC_1V1).is_some() {
                opened_gui = true;
                break;
            }
        }
        assert!(opened_gui, "[{label}] /duel must open window 60 with populated slots");

        {
            let client = if is_a { &player_a } else { &player_b };
            let slot_10 = latest_selector_slot_item(client, SLOT_CLASSIC_1V1)
                .expect("slot 10 (Classic 1v1) must be populated in window 60");
            assert!(
                slot_10.nbt_bytes.is_some(),
                "[{label}] queued slot 10 must carry enchanted NBT bytes: {slot_10:?}"
            );
            assert!(
                !slot_10.enchants().is_empty(),
                "[{label}] queued slot 10 must decode glint enchantments on wire: {slot_10:?}"
            );
            assert!(
                slot_10
                    .display_name()
                    .is_some_and(|n| n.contains('✔')),
                "[{label}] queued slot 10 display name must include ✔ marker: {:?}",
                slot_10.display_name()
            );
            assert!(
                slot_10.lore().iter().any(|l| l.contains("点击取消排队")),
                "[{label}] queued slot 10 lore must prompt toggle-cancel: {:?}",
                slot_10.lore()
            );
            let slot_40 = latest_selector_slot_item(client, SLOT_BOTTOM_CENTER)
                .expect("slot 40 (Bottom Center) must be populated in window 60");
            assert_eq!(
                slot_40.item_id, ITEM_BARRIER,
                "[{label}] slot 40 must switch to Leave Queue Barrier (166) while queued"
            );
        }

        if is_a {
            player_a.clear_history();
            player_a
                .inner
                .send_click_window(
                    DUELS_SELECTOR_WINDOW_ID,
                    SLOT_CLASSIC_1V1 as i16,
                    0,
                    1,
                    0,
                    None,
                )
                .await?;
        } else {
            player_b.clear_history();
            player_b
                .inner
                .send_click_window(
                    DUELS_SELECTOR_WINDOW_ID,
                    SLOT_CLASSIC_1V1 as i16,
                    0,
                    1,
                    0,
                    None,
                )
                .await?;
        }
        for _ in 0..4 {
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(target_uuid),
            None,
            "[{label}] clicking glinted slot 10 must immediately cancel queue"
        );
        if is_a {
            assert_red_bed_cleared(&handle, &player_a, label);
            assert_queue_exit_confirmed(&player_a, label);
        } else {
            assert_red_bed_cleared(&handle, &player_b, label);
            assert_queue_exit_confirmed(&player_b, label);
        }
    }
    ac_audit.assert_zero_fp("GUI window 60 glint & toggle-cancel on 1.8.9 & 26.4.1");

    // ------------------------------------------------------------------------
    // 6. `/duel cancel` after `/duel queue nodebuff 1v1` (1.8.9 & 26.4.1)
    // ------------------------------------------------------------------------
    for is_a in [true, false] {
        let label = if is_a {
            "1.8.9 /duel cancel"
        } else {
            "26.4.1 /duel cancel"
        };
        let target_uuid = if is_a { player_a.uuid } else { player_b.uuid };

        if is_a {
            player_a.clear_history();
            player_a
                .inner
                .send_command("duel queue nodebuff 1v1")
                .await?;
        } else {
            player_b.clear_history();
            player_b
                .inner
                .send_command("duel queue nodebuff 1v1")
                .await?;
        }
        for _ in 0..4 {
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(target_uuid),
            Some(nodebuff_key),
            "[{label}] must be queued in NoDebuff 1v1"
        );
        if is_a {
            assert_red_bed_equipped(&handle, &mut player_a, label);
            player_a.clear_history();
            player_a.inner.send_command("duel cancel").await?;
        } else {
            assert_red_bed_equipped(&handle, &mut player_b, label);
            player_b.clear_history();
            player_b.inner.send_command("duel cancel").await?;
        }
        for _ in 0..4 {
            step_pair(&mut player_a, &mut player_b, false, None, false, None).await?;
        }
        assert_eq!(
            duels_rt.player_queue(target_uuid),
            None,
            "[{label}] /duel cancel must clear queue cleanly"
        );
        if is_a {
            assert_red_bed_cleared(&handle, &player_a, label);
            assert_queue_exit_confirmed(&player_a, label);
        } else {
            assert_red_bed_cleared(&handle, &player_b, label);
            assert_queue_exit_confirmed(&player_b, label);
        }
    }

    // Global wire-text sanitization audit (0 forbidden ELO/匹配/matchmaking/MMR terms) + 0 AC FP!
    player_a.assert_no_elo_or_matchmaking_text("queue-exit 1.8.9 player_a wire chat/ActionBar/GUI/bed");
    player_b.assert_no_elo_or_matchmaking_text("queue-exit 26.4.1 player_b wire chat/ActionBar/GUI/bed");
    ac_audit.assert_zero_fp("duels queue exit full E2E (1.8.9 & 26.4.1)");

    player_a.disconnect().await?;
    player_b.disconnect().await?;
    server.shutdown();
    server.wait_stopped().await;
    Ok(())
}
