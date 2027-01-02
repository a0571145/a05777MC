//! TOML configuration models for `a05777mc-duels`.

use a05777mc_types::{BlockPos, Location, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default Chinese configuration file path.
pub const DEFAULT_CONFIG_PATH: &str = "config/duels.toml";
/// Default English configuration file path.
pub const DEFAULT_CONFIG_EN_PATH: &str = "config/duels.en.toml";
/// Default persistent stats JSON file path.
pub const DEFAULT_DATA_PATH: &str = "data/duels.json";
/// Default persistent custom kit layout JSON file path.
pub const DEFAULT_KITS_PATH: &str = "data/duels_kits.json";

/// Spawn coordinates and orientation inside a world.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpawnPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
}

impl SpawnPoint {
    pub const fn new(x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch,
        }
    }

    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }

    pub fn with_x_offset(&self, dx: f64) -> Location {
        Location::new(self.x + dx, self.y, self.z, self.yaw, self.pitch, true)
    }
}

/// Playable bounding box and fire/build altitude limits for a duel arena (`y = 85` ceiling).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArenaBoundsConfig {
    #[serde(default = "default_min_x")]
    pub min_x: i32,
    #[serde(default = "default_min_y")]
    pub min_y: i32,
    #[serde(default = "default_min_z")]
    pub min_z: i32,
    #[serde(default = "default_max_x")]
    pub max_x: i32,
    #[serde(default = "default_max_y")]
    pub max_y: i32,
    #[serde(default = "default_max_z")]
    pub max_z: i32,
    #[serde(default = "default_fire_min_y")]
    pub fire_min_y: i32,
    #[serde(default = "default_fire_max_y")]
    pub fire_max_y: i32,
}

const fn default_min_x() -> i32 {
    -21
}
const fn default_min_y() -> i32 {
    64
}
const fn default_min_z() -> i32 {
    -21
}
const fn default_max_x() -> i32 {
    21
}
const fn default_max_y() -> i32 {
    82
}
const fn default_max_z() -> i32 {
    21
}
const fn default_fire_min_y() -> i32 {
    65
}
const fn default_fire_max_y() -> i32 {
    70
}

impl Default for ArenaBoundsConfig {
    fn default() -> Self {
        Self {
            min_x: default_min_x(),
            min_y: default_min_y(),
            min_z: default_min_z(),
            max_x: default_max_x(),
            max_y: default_max_y(),
            max_z: default_max_z(),
            fire_min_y: default_fire_min_y(),
            fire_max_y: default_fire_max_y(),
        }
    }
}

impl ArenaBoundsConfig {
    /// Returns `true` if `pos` is inside the full arena playable bounding box.
    pub const fn contains_block(&self, pos: BlockPos) -> bool {
        pos.x >= self.min_x
            && pos.x <= self.max_x
            && pos.y >= self.min_y
            && pos.y <= self.max_y
            && pos.z >= self.min_z
            && pos.z <= self.max_z
    }

    /// Returns `true` if `pos` is inside the BuildUHC playable build volume
    /// (`x,z in min..=max`, `y in (min_y + 1)..=max_y`, strictly above the permanent floor `y=64`).
    pub const fn contains_build(&self, pos: BlockPos) -> bool {
        pos.x >= self.min_x
            && pos.x <= self.max_x
            && pos.z >= self.min_z
            && pos.z <= self.max_z
            && pos.y > self.min_y
            && pos.y <= self.max_y
    }

    /// Returns `true` if `pos` is inside the allowed Classic flint-and-steel fire placement bounds.
    pub const fn contains_fire(&self, pos: BlockPos) -> bool {
        pos.x >= self.min_x
            && pos.x <= self.max_x
            && pos.z >= self.min_z
            && pos.z <= self.max_z
            && pos.y >= self.fire_min_y
            && pos.y <= self.fire_max_y
    }

    /// Clamps an Ender Pearl landing point strictly inside the arena playable volume.
    pub fn clamp_pearl_landing(&self, x: f64, y: f64, z: f64) -> (f64, f64, f64) {
        let lo_x = f64::from(self.min_x) + 0.5;
        let hi_x = f64::from(self.max_x) - 0.5;
        let lo_z = f64::from(self.min_z) + 0.5;
        let hi_z = f64::from(self.max_z) - 0.5;
        let lo_y = f64::from(self.min_y + 1);
        let hi_y = f64::from(self.max_y - 1).max(lo_y);
        (
            x.clamp(lo_x.min(hi_x), lo_x.max(hi_x)),
            y.clamp(lo_y, hi_y),
            z.clamp(lo_z.min(hi_z), lo_z.max(hi_z)),
        )
    }

    /// Returns `true` if `(x, y, z)` has exited the horizontal arena wall or fallen below the floor.
    pub fn is_outside_pearl_wall(&self, x: f64, y: f64, z: f64) -> bool {
        let lo_x = f64::from(self.min_x);
        let hi_x = f64::from(self.max_x) + 1.0;
        let lo_z = f64::from(self.min_z);
        let hi_z = f64::from(self.max_z) + 1.0;
        let lo_y = f64::from(self.min_y);
        x < lo_x || x > hi_x || z < lo_z || z > hi_z || y < lo_y
    }
}

/// Configuration for a single duel arena map template.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArenaTemplateConfig {
    pub slug: String,
    pub display_name: String,
    pub template_dir: String,
    #[serde(default = "default_spawn_a")]
    pub spawn_a: SpawnPoint,
    #[serde(default = "default_spawn_b")]
    pub spawn_b: SpawnPoint,
    #[serde(default = "default_spectator_spawn")]
    pub spectator_spawn: SpawnPoint,
    #[serde(default)]
    pub bounds: ArenaBoundsConfig,
    #[serde(default = "default_void_y")]
    pub void_y: f64,
}

fn default_spawn_a() -> SpawnPoint {
    SpawnPoint::new(0.5, 65.0, -16.5, 0.0, 0.0)
}

fn default_spawn_b() -> SpawnPoint {
    SpawnPoint::new(0.5, 65.0, 17.5, 180.0, 0.0)
}

fn default_spectator_spawn() -> SpawnPoint {
    SpawnPoint::new(0.5, 78.0, 0.5, 0.0, 45.0)
}

const fn default_void_y() -> f64 {
    50.0
}

impl ArenaTemplateConfig {
    /// Standard template builder using unified coordinates across built-in duel maps.
    pub fn standard(
        slug: impl Into<String>,
        display_name: impl Into<String>,
        template_dir: impl Into<String>,
    ) -> Self {
        Self {
            slug: slug.into(),
            display_name: display_name.into(),
            template_dir: template_dir.into(),
            spawn_a: default_spawn_a(),
            spawn_b: default_spawn_b(),
            spectator_spawn: default_spectator_spawn(),
            bounds: ArenaBoundsConfig::default(),
            void_y: default_void_y(),
        }
    }

    /// Computes spawn location for a player on Team A or Team B, cleanly offsetting 2v2 teammates
    /// (`-2.0` / `+2.0` along X -> `-1.5` and `+2.5` around `0.5`) and spreading larger party teams.
    pub fn team_spawn_location(
        &self,
        is_team_a: bool,
        index_in_team: usize,
        team_size: usize,
    ) -> Location {
        let base = if is_team_a {
            &self.spawn_a
        } else {
            &self.spawn_b
        };
        if team_size <= 1 {
            base.to_location()
        } else if team_size == 2 {
            if index_in_team == 0 {
                base.with_x_offset(-2.0)
            } else {
                base.with_x_offset(2.0)
            }
        } else {
            let center = (team_size as f64 - 1.0) * 0.5;
            let dx = ((index_in_team as f64) - center) * 2.0;
            base.with_x_offset(dx.clamp(-16.0, 16.0))
        }
    }
}

/// Configuration for the Duels NPC spawned in the lobby.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LobbyNpcConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_lobby_world")]
    pub world: String,
    #[serde(default = "default_npc_id")]
    pub id: String,
    #[serde(default = "default_npc_name_zh")]
    pub name: String,
    #[serde(default = "default_npc_x")]
    pub x: f64,
    #[serde(default = "default_npc_y")]
    pub y: f64,
    #[serde(default = "default_npc_z")]
    pub z: f64,
    #[serde(default = "default_npc_yaw")]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
    #[serde(default = "default_npc_skin_username")]
    pub skin_username: String,
    #[serde(default)]
    pub skin_value: Option<String>,
    #[serde(default)]
    pub skin_signature: Option<String>,
    #[serde(default = "default_true")]
    pub look_at_players: bool,
    #[serde(default = "default_npc_holo_title_zh")]
    pub hologram_title: String,
    #[serde(default = "default_npc_holo_subtitle_zh")]
    pub hologram_subtitle: String,
}

const fn default_true() -> bool {
    true
}
fn default_lobby_world() -> String {
    "bw_lobby".to_string()
}
fn default_npc_id() -> String {
    "duels_npc".to_string()
}
fn default_npc_name_zh() -> String {
    "§6§l决斗竞技场".to_string()
}
const fn default_npc_x() -> f64 {
    6.5
}
const fn default_npc_y() -> f64 {
    65.0
}
const fn default_npc_z() -> f64 {
    -5.5
}
const fn default_npc_yaw() -> f32 {
    45.0
}
fn default_npc_skin_username() -> String {
    "IKEv2".to_string()
}
fn default_npc_holo_title_zh() -> String {
    "§6§l决斗竞技场".to_string()
}
fn default_npc_holo_subtitle_zh() -> String {
    "§77 种竞技模式 • 1v1 / 2v2".to_string()
}

impl Default for LobbyNpcConfig {
    fn default() -> Self {
        Self::default_for_language(ServerLanguage::Zh)
    }
}

impl LobbyNpcConfig {
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        Self {
            enabled: true,
            world: default_lobby_world(),
            id: default_npc_id(),
            name: lang.tr("§6§l决斗竞技场", "§6§lDuels").to_string(),
            x: default_npc_x(),
            y: default_npc_y(),
            z: default_npc_z(),
            yaw: default_npc_yaw(),
            pitch: 0.0,
            skin_username: default_npc_skin_username(),
            skin_value: None,
            skin_signature: None,
            look_at_players: true,
            hologram_title: lang.tr("§6§l决斗竞技场", "§6§lDUELS").to_string(),
            hologram_subtitle: lang
                .tr("§77 种竞技模式 • 1v1 / 2v2", "§77 PvP Modes • 1v1 / 2v2")
                .to_string(),
        }
    }

    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }
}

/// Top-level configuration for `a05777mc-duels`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DuelsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_lobby_world")]
    pub lobby_world: String,
    #[serde(default = "default_lobby_spawn")]
    pub lobby_spawn: SpawnPoint,
    #[serde(default = "default_countdown_secs")]
    pub countdown_secs: u32,
    #[serde(default = "default_max_match_secs")]
    pub max_match_secs: u32,
    #[serde(default = "default_ending_secs")]
    pub ending_secs: u32,
    #[serde(default = "default_fire_duration_secs")]
    pub classic_fire_duration_secs: u32,
    #[serde(default = "default_pearl_cooldown_secs")]
    pub pearl_cooldown_secs: u32,
    #[serde(default = "default_challenge_timeout_secs")]
    pub challenge_timeout_secs: u64,
    #[serde(default = "default_boxing_hits_to_win")]
    pub boxing_hits_to_win: u32,
    #[serde(default = "default_warm_instances")]
    pub warm_instances_per_map: usize,
    #[serde(default = "default_max_instances")]
    pub max_instances_per_map: usize,
    #[serde(default = "default_idle_reap_secs")]
    pub idle_reap_secs: u64,
    #[serde(default = "default_elo_k")]
    pub elo_k_factor: f64,
    #[serde(default = "default_elo_initial")]
    pub elo_initial: i32,
    #[serde(default = "default_elo_floor")]
    pub elo_floor: i32,
    #[serde(default = "default_scoreboard_footer")]
    pub scoreboard_footer: String,
    #[serde(default)]
    pub lobby_npc: LobbyNpcConfig,
    #[serde(default = "default_arenas_zh")]
    pub arenas: Vec<ArenaTemplateConfig>,
}

fn default_lobby_spawn() -> SpawnPoint {
    SpawnPoint::new(0.5, 65.0, 0.5, 180.0, 0.0)
}
const fn default_countdown_secs() -> u32 {
    5
}
const fn default_max_match_secs() -> u32 {
    600
}
const fn default_ending_secs() -> u32 {
    4
}
const fn default_fire_duration_secs() -> u32 {
    8
}
const fn default_pearl_cooldown_secs() -> u32 {
    16
}
const fn default_challenge_timeout_secs() -> u64 {
    60
}
const fn default_boxing_hits_to_win() -> u32 {
    100
}
const fn default_warm_instances() -> usize {
    1
}
const fn default_max_instances() -> usize {
    8
}
const fn default_idle_reap_secs() -> u64 {
    120
}
const fn default_elo_k() -> f64 {
    32.0
}
const fn default_elo_initial() -> i32 {
    1000
}
const fn default_elo_floor() -> i32 {
    100
}
fn default_scoreboard_footer() -> String {
    "§etest.rustmc.dev".to_string()
}

fn default_arenas_zh() -> Vec<ArenaTemplateConfig> {
    default_arenas_for_language(ServerLanguage::Zh)
}

pub fn default_arenas_for_language(lang: ServerLanguage) -> Vec<ArenaTemplateConfig> {
    vec![
        ArenaTemplateConfig::standard(
            "colosseum",
            lang.tr("角斗场", "Colosseum"),
            "maps/duels/colosseum",
        ),
        ArenaTemplateConfig::standard(
            "courtyard",
            lang.tr("石砌庭院", "Courtyard"),
            "maps/duels/courtyard",
        ),
        ArenaTemplateConfig::standard(
            "temple",
            lang.tr("沙石神殿", "Temple"),
            "maps/duels/temple",
        ),
        ArenaTemplateConfig::standard(
            "oasis",
            lang.tr("沙漠绿洲", "Oasis"),
            "maps/duels/oasis",
        ),
        ArenaTemplateConfig::standard(
            "glacier",
            lang.tr("冰川遗迹", "Glacier"),
            "maps/duels/glacier",
        ),
    ]
}

impl Default for DuelsConfig {
    fn default() -> Self {
        Self::default_for_language(ServerLanguage::Zh)
    }
}

impl DuelsConfig {
    /// Builds the default configuration localized for `lang`.
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        Self {
            enabled: true,
            lobby_world: default_lobby_world(),
            lobby_spawn: default_lobby_spawn(),
            countdown_secs: default_countdown_secs(),
            max_match_secs: default_max_match_secs(),
            ending_secs: default_ending_secs(),
            classic_fire_duration_secs: default_fire_duration_secs(),
            pearl_cooldown_secs: default_pearl_cooldown_secs(),
            challenge_timeout_secs: default_challenge_timeout_secs(),
            boxing_hits_to_win: default_boxing_hits_to_win(),
            warm_instances_per_map: default_warm_instances(),
            max_instances_per_map: default_max_instances(),
            idle_reap_secs: default_idle_reap_secs(),
            elo_k_factor: default_elo_k(),
            elo_initial: default_elo_initial(),
            elo_floor: default_elo_floor(),
            scoreboard_footer: default_scoreboard_footer(),
            lobby_npc: LobbyNpcConfig::default_for_language(lang),
            arenas: default_arenas_for_language(lang),
        }
    }

    /// Loads TOML config from `path` if present, otherwise returns `default_for_language(lang)`.
    pub fn load_or_default(path: &Path, lang: ServerLanguage) -> anyhow::Result<Self> {
        if !path.is_file() {
            return Ok(Self::default_for_language(lang));
        }
        let raw = std::fs::read_to_string(path)?;
        let parsed: Self = toml::from_str(&raw)?;
        Ok(parsed.normalized(lang))
    }

    /// Clamps numeric settings to safe operating ranges and ensures at least one arena exists.
    pub fn normalized(mut self, lang: ServerLanguage) -> Self {
        if self.lobby_world.trim().is_empty() {
            self.lobby_world = default_lobby_world();
        }
        self.countdown_secs = self.countdown_secs.clamp(1, 30);
        self.max_match_secs = self.max_match_secs.clamp(30, 3600);
        self.ending_secs = self.ending_secs.clamp(1, 30);
        self.classic_fire_duration_secs = self.classic_fire_duration_secs.clamp(1, 60);
        self.pearl_cooldown_secs = self.pearl_cooldown_secs.clamp(1, 120);
        self.challenge_timeout_secs = self.challenge_timeout_secs.clamp(10, 300);
        self.boxing_hits_to_win = self.boxing_hits_to_win.clamp(1, 1000);
        self.max_instances_per_map = self.max_instances_per_map.clamp(1, 64);
        self.warm_instances_per_map = self.warm_instances_per_map.min(self.max_instances_per_map);
        self.idle_reap_secs = self.idle_reap_secs.clamp(5, 3600);
        if !self.elo_k_factor.is_finite() || self.elo_k_factor <= 0.0 {
            self.elo_k_factor = default_elo_k();
        }
        self.elo_floor = self.elo_floor.clamp(0, 1000);
        self.elo_initial = self.elo_initial.max(self.elo_floor);
        if self.arenas.is_empty() {
            self.arenas = default_arenas_for_language(lang);
        }
        self
    }

    pub const fn countdown_ticks(&self) -> u32 {
        self.countdown_secs * 20
    }

    pub const fn max_match_ticks(&self) -> u32 {
        self.max_match_secs * 20
    }

    pub const fn ending_ticks(&self) -> u32 {
        self.ending_secs * 20
    }

    pub const fn classic_fire_duration_ticks(&self) -> u64 {
        (self.classic_fire_duration_secs as u64) * 20
    }

    pub const fn pearl_cooldown_ticks(&self) -> u32 {
        self.pearl_cooldown_secs * 20
    }

    pub const fn idle_reap_ticks(&self) -> u64 {
        self.idle_reap_secs * 20
    }
}
