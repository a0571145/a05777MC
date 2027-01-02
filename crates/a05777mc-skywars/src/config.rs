//! TOML configuration models and deterministic 12-island arena templates for `a05777mc-skywars`.

use crate::perks::SkywarsPerk;
use a05777mc_types::{BlockPos, Location, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Default Chinese configuration file path.
pub const DEFAULT_CONFIG_PATH: &str = "config/skywars.toml";
/// Default English configuration file path.
pub const DEFAULT_CONFIG_EN_PATH: &str = "config/skywars.en.toml";
/// Default persistent player statistics, kit, and perk JSON path.
pub const DEFAULT_DATA_PATH: &str = "data/skywars.json";

/// Standardized SkyWars playable bounding box minimum `(-68, 32, -68)`.
pub const SKYWARS_BOUNDS_MIN: (i32, i32, i32) = (-68, 32, -68);
/// Standardized SkyWars playable bounding box maximum `(68, 112, 68)`.
pub const SKYWARS_BOUNDS_MAX: (i32, i32, i32) = (68, 112, 68);
/// Standardized SkyWars void elimination altitude (`y = 32.0`).
pub const SKYWARS_VOID_Y: f64 = 32.0;
/// Standardized SkyWars minimum build Y coordinate (`y = 32`).
pub const SKYWARS_MIN_BUILD_Y: i32 = 32;
/// Standardized SkyWars maximum build Y coordinate (`y = 112`).
pub const SKYWARS_MAX_BUILD_Y: i32 = 112;
/// Standardized glass-cage spawn altitude (`y = 76.0`).
pub const SKYWARS_CAGE_SPAWN_Y: f64 = 76.0;
/// Standardized spawn island walkable top deck Y coordinate (`y = 65`).
pub const SKYWARS_ISLAND_DECK_Y: i32 = 65;
/// Standardized radial ring distance (`r = 36.0`) for all 12 symmetric spawn islands.
pub const SKYWARS_RING_RADIUS: f64 = 36.0;

/// Spawn coordinates and orientation inside an arena or lobby world.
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
}

/// Playable bounding box and build altitude limits for a SkyWars arena.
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
}

const fn default_min_x() -> i32 {
    SKYWARS_BOUNDS_MIN.0
}
const fn default_min_y() -> i32 {
    SKYWARS_MIN_BUILD_Y
}
const fn default_min_z() -> i32 {
    SKYWARS_BOUNDS_MIN.2
}
const fn default_max_x() -> i32 {
    SKYWARS_BOUNDS_MAX.0
}
const fn default_max_y() -> i32 {
    SKYWARS_MAX_BUILD_Y
}
const fn default_max_z() -> i32 {
    SKYWARS_BOUNDS_MAX.2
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
        }
    }
}

impl ArenaBoundsConfig {
    /// Returns `true` if `pos` is inside the playable build & combat volume.
    pub const fn contains_block(&self, pos: BlockPos) -> bool {
        pos.x >= self.min_x
            && pos.x <= self.max_x
            && pos.y >= self.min_y
            && pos.y <= self.max_y
            && pos.z >= self.min_z
            && pos.z <= self.max_z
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

    /// Returns `true` if `(x, y, z)` has exited the horizontal playable envelope or fallen below `min_y`.
    pub fn is_outside_pearl_wall(&self, x: f64, y: f64, z: f64) -> bool {
        let lo_x = f64::from(self.min_x);
        let hi_x = f64::from(self.max_x) + 1.0;
        let lo_z = f64::from(self.min_z);
        let hi_z = f64::from(self.max_z) + 1.0;
        let lo_y = f64::from(self.min_y);
        x < lo_x || x > hi_x || z < lo_z || z > hi_z || y < lo_y
    }
}

/// Configuration for a single 12-island SkyWars arena map template.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkywarsArenaTemplate {
    pub slug: String,
    pub display_name: String,
    pub template_dir: String,
    #[serde(default = "default_spawns")]
    pub spawns: Vec<SpawnPoint>,
    #[serde(default = "default_island_chests")]
    pub island_chests: Vec<[i32; 3]>,
    #[serde(default)]
    pub mid_chests: Vec<[i32; 3]>,
    #[serde(default = "default_spectator_spawn")]
    pub spectator_spawn: SpawnPoint,
    #[serde(default = "default_void_y")]
    pub void_y: f64,
    #[serde(default = "default_min_y")]
    pub min_build_y: i32,
    #[serde(default = "default_max_y")]
    pub max_build_y: i32,
    #[serde(default)]
    pub bounds: ArenaBoundsConfig,
}

impl SkywarsArenaTemplate {
    /// Returns all island chest coordinates as [`BlockPos`] (36 total, 3 per island in spawn order).
    pub fn island_chest_positions(&self) -> Vec<BlockPos> {
        self.island_chests
            .iter()
            .map(|&[x, y, z]| BlockPos::new(x, y, z))
            .collect()
    }

    /// Returns all central mid chest coordinates as [`BlockPos`] (6 total).
    pub fn mid_chest_positions(&self) -> Vec<BlockPos> {
        self.mid_chests
            .iter()
            .map(|&[x, y, z]| BlockPos::new(x, y, z))
            .collect()
    }

    /// Returns `true` if `pos` is inside both horizontal bounds and `[min_build_y..=max_build_y]`.
    pub const fn can_build_at(&self, pos: BlockPos) -> bool {
        pos.x >= self.bounds.min_x
            && pos.x <= self.bounds.max_x
            && pos.z >= self.bounds.min_z
            && pos.z <= self.bounds.max_z
            && pos.y >= self.min_build_y
            && pos.y <= self.max_build_y
    }
}

fn yaw_towards_mid(sx: f64, sz: f64) -> f32 {
    let dx = 0.5 - sx;
    let dz = 0.5 - sz;
    if dx.abs() < 1e-9 && dz.abs() < 1e-9 {
        return 0.0;
    }
    let mut deg = (-dx).atan2(dz).to_degrees();
    deg = (deg * 10.0).round() / 10.0;
    if deg == -0.0 {
        deg = 0.0;
    }
    if (deg + 180.0).abs() < 0.05 {
        deg = 180.0;
    }
    deg as f32
}

/// Computes the exact 12 symmetric glass-cage spawn points matching `a05777mc-world::skywars_maps`.
pub fn default_spawns() -> Vec<SpawnPoint> {
    (0..12)
        .map(|i| {
            let angle = (i as f64) * std::f64::consts::PI / 6.0;
            let ix = (SKYWARS_RING_RADIUS * angle.cos()).round() as i32;
            let iz = (SKYWARS_RING_RADIUS * angle.sin()).round() as i32;
            let sx = f64::from(ix) + 0.5;
            let sz = f64::from(iz) + 0.5;
            SpawnPoint::new(sx, SKYWARS_CAGE_SPAWN_Y, sz, yaw_towards_mid(sx, sz), 0.0)
        })
        .collect()
}

/// Computes the exact 36 island chest coordinates (3 per spawn island) matching
/// `a05777mc-world::skywars_maps`.
pub fn default_island_chests() -> Vec<[i32; 3]> {
    let mut out = Vec::with_capacity(36);
    for i in 0..12 {
        let angle = (i as f64) * std::f64::consts::PI / 6.0;
        let ix = (SKYWARS_RING_RADIUS * angle.cos()).round() as i32;
        let iz = (SKYWARS_RING_RADIUS * angle.sin()).round() as i32;
        // Exact 4-fold rotationally symmetric inward axis toward Mid (0, 0).
        let (fx, fz): (i32, i32) = match i {
            11 | 0 | 1 => (-1, 0), // West
            2..=4 => (0, -1),      // North
            5..=7 => (1, 0),       // East
            _ => (0, 1),           // South
        };
        let (sx, sz) = (-fz, fx);
        // Chest 0: (f=1, dy=1, s=-3), Chest 1: (f=1, dy=1, s=+3), Chest 2: (f=1, dy=-3, s=0)
        for (f, dy, s) in [(1, 1, -3), (1, 1, 3), (1, -3, 0)] {
            out.push([
                ix + fx * f + sx * s,
                SKYWARS_ISLAND_DECK_Y + dy,
                iz + fz * f + sz * s,
            ]);
        }
    }
    out
}

fn default_spectator_spawn() -> SpawnPoint {
    SpawnPoint::new(0.5, 92.0, 0.5, 0.0, 35.0)
}

const fn default_void_y() -> f64 {
    SKYWARS_VOID_Y
}

fn build_template(
    slug: &str,
    display_name: &str,
    template_dir: &str,
    mid_chests: [[i32; 3]; 6],
) -> SkywarsArenaTemplate {
    SkywarsArenaTemplate {
        slug: slug.to_string(),
        display_name: display_name.to_string(),
        template_dir: template_dir.to_string(),
        spawns: default_spawns(),
        island_chests: default_island_chests(),
        mid_chests: mid_chests.to_vec(),
        spectator_spawn: default_spectator_spawn(),
        void_y: SKYWARS_VOID_Y,
        min_build_y: SKYWARS_MIN_BUILD_Y,
        max_build_y: SKYWARS_MAX_BUILD_Y,
        bounds: ArenaBoundsConfig::default(),
    }
}

/// Builds the 4 canonical 12-island SkyWars arena templates (`aether`, `frostpeak`, `sakura`, `oasis`)
/// localized for `lang`.
pub fn default_arenas_for_language(lang: ServerLanguage) -> Vec<SkywarsArenaTemplate> {
    vec![
        build_template(
            "aether",
            lang.tr("浮空圣域", "Aether Spire"),
            "maps/skywars/aether",
            [
                [8, 66, 8],
                [-8, 66, 8],
                [8, 66, -8],
                [-8, 66, -8],
                [-3, 72, 0],
                [3, 72, 0],
            ],
        ),
        build_template(
            "frostpeak",
            lang.tr("霜峰裂谷", "Frostpeak"),
            "maps/skywars/frostpeak",
            [
                [8, 66, 8],
                [-8, 66, 8],
                [8, 66, -8],
                [-8, 66, -8],
                [0, 72, -3],
                [0, 72, 3],
            ],
        ),
        build_template(
            "sakura",
            lang.tr("樱岚浮岛", "Sakura Isles"),
            "maps/skywars/sakura",
            [
                [8, 66, 8],
                [-8, 66, 8],
                [8, 66, -8],
                [-8, 66, -8],
                [0, 67, -3],
                [0, 67, 3],
            ],
        ),
        build_template(
            "oasis",
            lang.tr("赤沙天洲", "Sky Oasis"),
            "maps/skywars/oasis",
            [
                [8, 66, 8],
                [-8, 66, 8],
                [8, 66, -8],
                [-8, 66, -8],
                [-3, 65, 0],
                [3, 65, 0],
            ],
        ),
    ]
}

/// Completed SkyWars match count required to unlock each classic perk.
///
/// Newly unlocked perks start OFF by default and must be manually enabled in `/sw perks`
/// or the Perk Manager GUI (`window_id = 92`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerkUnlockGamesConfig {
    #[serde(default = "default_perk_unlock_nourishment")]
    pub nourishment: u32,
    #[serde(default = "default_perk_unlock_arrow_recovery")]
    pub arrow_recovery: u32,
    #[serde(default = "default_perk_unlock_juggernaut")]
    pub juggernaut: u32,
    #[serde(default = "default_perk_unlock_blazing_arrows")]
    pub blazing_arrows: u32,
    #[serde(default = "default_perk_unlock_ender_mastery")]
    pub ender_mastery: u32,
    #[serde(default = "default_perk_unlock_bulldozer")]
    pub bulldozer: u32,
}

const fn default_perk_unlock_nourishment() -> u32 {
    3
}
const fn default_perk_unlock_arrow_recovery() -> u32 {
    5
}
const fn default_perk_unlock_juggernaut() -> u32 {
    10
}
const fn default_perk_unlock_blazing_arrows() -> u32 {
    20
}
const fn default_perk_unlock_ender_mastery() -> u32 {
    30
}
const fn default_perk_unlock_bulldozer() -> u32 {
    50
}

impl Default for PerkUnlockGamesConfig {
    fn default() -> Self {
        Self {
            nourishment: default_perk_unlock_nourishment(),
            arrow_recovery: default_perk_unlock_arrow_recovery(),
            juggernaut: default_perk_unlock_juggernaut(),
            blazing_arrows: default_perk_unlock_blazing_arrows(),
            ender_mastery: default_perk_unlock_ender_mastery(),
            bulldozer: default_perk_unlock_bulldozer(),
        }
    }
}

impl PerkUnlockGamesConfig {
    /// Returns the number of completed SkyWars games required to unlock `perk`.
    pub const fn required_games(&self, perk: SkywarsPerk) -> u32 {
        match perk {
            SkywarsPerk::Nourishment => self.nourishment,
            SkywarsPerk::ArrowRecovery => self.arrow_recovery,
            SkywarsPerk::Juggernaut => self.juggernaut,
            SkywarsPerk::BlazingArrows => self.blazing_arrows,
            SkywarsPerk::EnderMastery => self.ender_mastery,
            SkywarsPerk::Bulldozer => self.bulldozer,
        }
    }

    /// Returns `true` if `games_played` meets or exceeds the unlock threshold for `perk`.
    pub const fn is_unlocked(&self, perk: SkywarsPerk, games_played: u32) -> bool {
        games_played >= self.required_games(perk)
    }

    /// Returns how many of the 6 classic perks are unlocked at `games_played`.
    pub fn unlocked_count(&self, games_played: u32) -> usize {
        SkywarsPerk::PROGRESSION_ORDER
            .into_iter()
            .filter(|&perk| self.is_unlocked(perk, games_played))
            .count()
    }

    /// Returns every perk whose threshold was crossed when advancing from `prev_games` to
    /// `new_games` (`prev_games < req && new_games >= req`), in progression order.
    pub fn newly_unlocked(&self, prev_games: u32, new_games: u32) -> Vec<SkywarsPerk> {
        SkywarsPerk::PROGRESSION_ORDER
            .into_iter()
            .filter(|&perk| {
                let req = self.required_games(perk);
                prev_games < req && new_games >= req
            })
            .collect()
    }
}

/// Top-level configuration for `a05777mc-skywars`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SkywarsConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_fallback_lobby_world")]
    pub fallback_lobby_world: String,
    #[serde(default = "default_fallback_lobby_spawn")]
    pub fallback_lobby_spawn: SpawnPoint,
    #[serde(default = "default_min_players")]
    pub min_players: usize,
    #[serde(default = "default_max_players")]
    pub max_players: usize,
    #[serde(default = "default_countdown_seconds")]
    pub countdown_seconds: u32,
    #[serde(default = "default_fast_countdown_seconds")]
    pub fast_countdown_seconds: u32,
    #[serde(default = "default_fast_countdown_threshold")]
    pub fast_countdown_threshold: usize,
    #[serde(default = "default_refill_1_seconds")]
    pub refill_1_seconds: u32,
    #[serde(default = "default_refill_2_seconds")]
    pub refill_2_seconds: u32,
    #[serde(default = "default_doom_seconds")]
    pub doom_seconds: u32,
    #[serde(default = "default_max_match_seconds")]
    pub max_match_seconds: u32,
    #[serde(default = "default_ending_seconds")]
    pub ending_seconds: u32,
    #[serde(default = "default_warm_instances")]
    pub warm_instances_per_map: usize,
    #[serde(default = "default_max_instances")]
    pub max_instances_per_map: usize,
    #[serde(default = "default_idle_reap_seconds")]
    pub idle_reap_seconds: u64,
    #[serde(default = "default_scoreboard_footer")]
    pub scoreboard_footer: String,
    #[serde(default)]
    pub perk_unlock_games: PerkUnlockGamesConfig,
    #[serde(default = "default_arenas_zh")]
    pub arenas: Vec<SkywarsArenaTemplate>,
}

const fn default_true() -> bool {
    true
}
fn default_fallback_lobby_world() -> String {
    "bw_lobby".to_string()
}
fn default_fallback_lobby_spawn() -> SpawnPoint {
    SpawnPoint::new(0.5, 65.0, 0.5, 180.0, 0.0)
}
const fn default_min_players() -> usize {
    2
}
const fn default_max_players() -> usize {
    12
}
const fn default_countdown_seconds() -> u32 {
    10
}
const fn default_fast_countdown_seconds() -> u32 {
    5
}
const fn default_fast_countdown_threshold() -> usize {
    8
}
const fn default_refill_1_seconds() -> u32 {
    180
}
const fn default_refill_2_seconds() -> u32 {
    300
}
const fn default_doom_seconds() -> u32 {
    420
}
const fn default_max_match_seconds() -> u32 {
    600
}
const fn default_ending_seconds() -> u32 {
    6
}
const fn default_warm_instances() -> usize {
    1
}
const fn default_max_instances() -> usize {
    4
}
const fn default_idle_reap_seconds() -> u64 {
    120
}
fn default_scoreboard_footer() -> String {
    "§etest.rustmc.dev".to_string()
}
fn default_arenas_zh() -> Vec<SkywarsArenaTemplate> {
    default_arenas_for_language(ServerLanguage::Zh)
}

impl Default for SkywarsConfig {
    fn default() -> Self {
        Self::default_for_language(ServerLanguage::Zh)
    }
}

impl SkywarsConfig {
    /// Builds the default configuration localized for `lang`.
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        Self {
            enabled: true,
            fallback_lobby_world: default_fallback_lobby_world(),
            fallback_lobby_spawn: default_fallback_lobby_spawn(),
            min_players: default_min_players(),
            max_players: default_max_players(),
            countdown_seconds: default_countdown_seconds(),
            fast_countdown_seconds: default_fast_countdown_seconds(),
            fast_countdown_threshold: default_fast_countdown_threshold(),
            refill_1_seconds: default_refill_1_seconds(),
            refill_2_seconds: default_refill_2_seconds(),
            doom_seconds: default_doom_seconds(),
            max_match_seconds: default_max_match_seconds(),
            ending_seconds: default_ending_seconds(),
            warm_instances_per_map: default_warm_instances(),
            max_instances_per_map: default_max_instances(),
            idle_reap_seconds: default_idle_reap_seconds(),
            scoreboard_footer: default_scoreboard_footer(),
            perk_unlock_games: PerkUnlockGamesConfig::default(),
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

    /// Clamps numeric settings to safe operating ranges and ensures valid arena templates exist.
    pub fn normalized(mut self, lang: ServerLanguage) -> Self {
        if self.fallback_lobby_world.trim().is_empty() {
            self.fallback_lobby_world = default_fallback_lobby_world();
        }
        self.max_players = self.max_players.clamp(2, 12);
        self.min_players = self.min_players.clamp(2, self.max_players);
        self.countdown_seconds = self.countdown_seconds.clamp(1, 60);
        self.fast_countdown_seconds = self
            .fast_countdown_seconds
            .clamp(1, self.countdown_seconds);
        self.fast_countdown_threshold = self
            .fast_countdown_threshold
            .clamp(self.min_players, self.max_players);
        self.refill_1_seconds = self.refill_1_seconds.clamp(10, 1800);
        self.refill_2_seconds = self.refill_2_seconds.max(self.refill_1_seconds + 10);
        self.doom_seconds = self.doom_seconds.max(self.refill_2_seconds + 10);
        self.max_match_seconds = self.max_match_seconds.max(self.doom_seconds + 10);
        self.ending_seconds = self.ending_seconds.clamp(1, 30);
        self.max_instances_per_map = self.max_instances_per_map.clamp(1, 32);
        self.warm_instances_per_map = self.warm_instances_per_map.min(self.max_instances_per_map);
        self.idle_reap_seconds = self.idle_reap_seconds.clamp(5, 3600);
        if self.arenas.is_empty() {
            self.arenas = default_arenas_for_language(lang);
        }
        for arena in &mut self.arenas {
            if arena.spawns.is_empty() {
                arena.spawns = default_spawns();
            }
            if arena.island_chests.is_empty() {
                arena.island_chests = default_island_chests();
            }
            arena.bounds.min_y = arena.min_build_y;
            arena.bounds.max_y = arena.max_build_y;
        }
        self
    }

    pub const fn countdown_ticks(&self) -> u32 {
        self.countdown_seconds * 20
    }

    pub const fn fast_countdown_ticks(&self) -> u32 {
        self.fast_countdown_seconds * 20
    }

    pub const fn refill_1_ticks(&self) -> u32 {
        self.refill_1_seconds * 20
    }

    pub const fn refill_2_ticks(&self) -> u32 {
        self.refill_2_seconds * 20
    }

    pub const fn doom_ticks(&self) -> u32 {
        self.doom_seconds * 20
    }

    pub const fn max_match_ticks(&self) -> u32 {
        self.max_match_seconds * 20
    }

    pub const fn ending_ticks(&self) -> u32 {
        self.ending_seconds * 20
    }

    pub const fn idle_reap_ticks(&self) -> u64 {
        self.idle_reap_seconds * 20
    }
}
