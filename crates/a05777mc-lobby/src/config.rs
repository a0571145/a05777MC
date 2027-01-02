//! Declarative configuration structs and TOML loader for `a05777mc-lobby`.
//!
//! Supports both the full 4-Tier Lobby Architecture (`bw_lobby` Main Hub + `bedwars_lobby`
//! BedWars Exclusive Lobby + `duels_lobby` Duels Exclusive Lobby + `skywars_lobby` SkyWars
//! Exclusive Lobby) and backwards-compatible single-lobby configurations where `bedwars_lobby`,
//! `duels_lobby`, and `skywars_lobby` are omitted (`None`).

use a05777mc_plugin::LobbyKind;
use a05777mc_types::{Location, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static LOBBY_CONFIG_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_true() -> bool {
    true
}

fn default_world_name() -> String {
    "bw_lobby".to_string()
}

fn default_world_dir() -> String {
    "maps/bw_lobby".to_string()
}

/// Default void rescue Y threshold for `skywars_lobby`.
pub const DEFAULT_SKYWARS_LOBBY_VOID_Y: f64 = 60.5;

fn default_void_y() -> f64 {
    40.0
}

fn default_title() -> String {
    "§6§l主大厅".to_string()
}

fn default_footer() -> String {
    "§etest.rustmc.dev".to_string()
}

/// Spawn location entry in `config/lobby.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LobbySpawnConfig {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
}

impl Default for LobbySpawnConfig {
    fn default() -> Self {
        Self {
            x: 0.5,
            y: 65.0,
            z: 0.5,
            yaw: 180.0,
            pitch: 0.0,
        }
    }
}

impl LobbySpawnConfig {
    /// Converts this config entry into a [`Location`].
    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }

    /// Updates this spawn config from a [`Location`].
    pub fn from_location(loc: Location) -> Self {
        Self {
            x: loc.x,
            y: loc.y,
            z: loc.z,
            yaw: loc.yaw,
            pitch: loc.pitch,
        }
    }
}

/// Single interactive Lobby NPC entry in `config/lobby.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LobbyNpcConfig {
    pub id: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
    #[serde(default)]
    pub action: String,
    #[serde(default = "default_true")]
    pub look_at_players: bool,
    #[serde(default)]
    pub hologram_lines: Vec<String>,
    #[serde(default)]
    pub skin_name: Option<String>,
    #[serde(default)]
    pub skin_value: Option<String>,
    #[serde(default)]
    pub skin_signature: Option<String>,
}

impl LobbyNpcConfig {
    /// Converts this NPC entry into a [`Location`].
    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }
}

/// Configuration section for a dedicated game sub-lobby (e.g., `bedwars_lobby`, `duels_lobby`,
/// `skywars_lobby`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubLobbyConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub world_name: String,
    #[serde(default)]
    pub world_dir: String,
    #[serde(default = "default_void_y")]
    pub void_y: f64,
    #[serde(default)]
    pub scoreboard_title: String,
    #[serde(default)]
    pub spawn: LobbySpawnConfig,
    #[serde(default)]
    pub npcs: Vec<LobbyNpcConfig>,
}

/// Complete configuration loaded from `config/lobby.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LobbyConfig {
    #[serde(default = "default_world_name")]
    pub world_name: String,
    #[serde(default = "default_world_dir")]
    pub world_dir: String,
    #[serde(default = "default_void_y")]
    pub void_y: f64,
    #[serde(default = "default_true")]
    pub protect_blocks: bool,
    #[serde(default = "default_true")]
    pub disable_pvp: bool,
    #[serde(default = "default_title")]
    pub scoreboard_title: String,
    #[serde(default = "default_footer")]
    pub scoreboard_footer: String,
    pub spawn: LobbySpawnConfig,
    pub npcs: Vec<LobbyNpcConfig>,
    #[serde(default)]
    pub bedwars_lobby: Option<SubLobbyConfig>,
    #[serde(default)]
    pub duels_lobby: Option<SubLobbyConfig>,
    #[serde(default)]
    pub skywars_lobby: Option<SubLobbyConfig>,
}

impl Default for LobbyConfig {
    fn default() -> Self {
        Self {
            world_name: default_world_name(),
            world_dir: default_world_dir(),
            void_y: default_void_y(),
            protect_blocks: true,
            disable_pvp: true,
            scoreboard_title: default_title(),
            scoreboard_footer: default_footer(),
            spawn: LobbySpawnConfig::default(),
            npcs: default_main_lobby_npcs_zh(),
            bedwars_lobby: Some(default_bedwars_lobby_config(ServerLanguage::Zh)),
            duels_lobby: Some(default_duels_lobby_config(ServerLanguage::Zh)),
            skywars_lobby: Some(default_skywars_lobby_config(ServerLanguage::Zh)),
        }
    }
}

impl LobbyConfig {
    /// Creates a default 4-tier [`LobbyConfig`] tailored for `lang` (`Zh` or `En`).
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        match lang {
            ServerLanguage::Zh => Self::default(),
            ServerLanguage::En => Self {
                scoreboard_title: "§6§lMain Lobby".to_string(),
                npcs: default_main_lobby_npcs_en(),
                bedwars_lobby: Some(default_bedwars_lobby_config(ServerLanguage::En)),
                duels_lobby: Some(default_duels_lobby_config(ServerLanguage::En)),
                skywars_lobby: Some(default_skywars_lobby_config(ServerLanguage::En)),
                ..Self::default()
            },
        }
    }

    /// Creates a legacy single-lobby BedWars [`LobbyConfig`] (`bedwars_lobby: None`,
    /// `duels_lobby: None`, `skywars_lobby: None`) for backwards-compatible single-hub setups and
    /// tests.
    pub fn single_lobby_for_language(lang: ServerLanguage) -> Self {
        match lang {
            ServerLanguage::Zh => Self {
                scoreboard_title: "§e§l起床战争大厅".to_string(),
                npcs: legacy_single_lobby_npcs_zh(),
                bedwars_lobby: None,
                duels_lobby: None,
                skywars_lobby: None,
                ..Self::default()
            },
            ServerLanguage::En => Self {
                scoreboard_title: "§e§lBedWars Lobby".to_string(),
                npcs: legacy_single_lobby_npcs_en(),
                bedwars_lobby: None,
                duels_lobby: None,
                skywars_lobby: None,
                ..Self::default()
            },
        }
    }

    /// Returns the active BedWars sub-lobby configuration, if present and enabled.
    pub fn active_bedwars_lobby(&self) -> Option<&SubLobbyConfig> {
        self.bedwars_lobby
            .as_ref()
            .filter(|sub| sub.enabled && !sub.world_name.trim().is_empty())
    }

    /// Returns the active Duels sub-lobby configuration, if present and enabled.
    pub fn active_duels_lobby(&self) -> Option<&SubLobbyConfig> {
        self.duels_lobby
            .as_ref()
            .filter(|sub| sub.enabled && !sub.world_name.trim().is_empty())
    }

    /// Returns the active SkyWars sub-lobby configuration, if present and enabled.
    pub fn active_skywars_lobby(&self) -> Option<&SubLobbyConfig> {
        self.skywars_lobby
            .as_ref()
            .filter(|sub| sub.enabled && !sub.world_name.trim().is_empty())
    }

    /// Returns `true` when at least one dedicated game sub-lobby is active (multi-tier mode).
    pub fn has_sub_lobbies(&self) -> bool {
        self.active_bedwars_lobby().is_some()
            || self.active_duels_lobby().is_some()
            || self.active_skywars_lobby().is_some()
    }

    /// Returns the [`LobbyKind`] associated with `world`, if `world` is any active lobby world.
    pub fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
        if world == self.world_name {
            return Some(LobbyKind::Main);
        }
        if self
            .active_bedwars_lobby()
            .is_some_and(|sub| sub.world_name == world)
        {
            return Some(LobbyKind::BedWars);
        }
        if self
            .active_duels_lobby()
            .is_some_and(|sub| sub.world_name == world)
        {
            return Some(LobbyKind::Duels);
        }
        if self
            .active_skywars_lobby()
            .is_some_and(|sub| sub.world_name == world)
        {
            return Some(LobbyKind::SkyWars);
        }
        None
    }

    /// Returns `true` if `world` is any active lobby world (Main, BedWars, Duels, or SkyWars).
    pub fn is_lobby_world(&self, world: &str) -> bool {
        self.lobby_kind_of(world).is_some()
    }

    /// Returns `(world_name, world_dir, spawn, void_y, scoreboard_title)` for `kind` if active.
    pub fn lobby_world_info(
        &self,
        kind: LobbyKind,
    ) -> Option<(&str, &str, LobbySpawnConfig, f64, &str)> {
        match kind {
            LobbyKind::Main => Some((
                self.world_name.as_str(),
                self.world_dir.as_str(),
                self.spawn.clone(),
                self.void_y,
                self.scoreboard_title.as_str(),
            )),
            LobbyKind::BedWars => self.active_bedwars_lobby().map(|sub| {
                (
                    sub.world_name.as_str(),
                    sub.world_dir.as_str(),
                    sub.spawn.clone(),
                    sub.void_y,
                    sub.scoreboard_title.as_str(),
                )
            }),
            LobbyKind::Duels => self.active_duels_lobby().map(|sub| {
                (
                    sub.world_name.as_str(),
                    sub.world_dir.as_str(),
                    sub.spawn.clone(),
                    sub.void_y,
                    sub.scoreboard_title.as_str(),
                )
            }),
            LobbyKind::SkyWars => self.active_skywars_lobby().map(|sub| {
                (
                    sub.world_name.as_str(),
                    sub.world_dir.as_str(),
                    sub.spawn.clone(),
                    sub.void_y,
                    sub.scoreboard_title.as_str(),
                )
            }),
        }
    }

    /// Returns `(void_y, spawn_location)` for `world` if `world` is an active lobby world.
    pub fn void_y_and_spawn_for_world(&self, world: &str) -> Option<(f64, Location)> {
        let kind = self.lobby_kind_of(world)?;
        let (_, _, spawn, void_y, _) = self.lobby_world_info(kind)?;
        Some((void_y, spawn.to_location()))
    }

    /// Returns all active `(LobbyKind, world_name)` pairs in deterministic tier order.
    pub fn active_lobby_worlds(&self) -> Vec<(LobbyKind, String)> {
        let mut worlds = Vec::with_capacity(4);
        if !self.world_name.trim().is_empty() {
            worlds.push((LobbyKind::Main, self.world_name.clone()));
        }
        if let Some(bw) = self.active_bedwars_lobby() {
            if !worlds.iter().any(|(_, w)| w == &bw.world_name) {
                worlds.push((LobbyKind::BedWars, bw.world_name.clone()));
            }
        }
        if let Some(duels) = self.active_duels_lobby() {
            if !worlds.iter().any(|(_, w)| w == &duels.world_name) {
                worlds.push((LobbyKind::Duels, duels.world_name.clone()));
            }
        }
        if let Some(skywars) = self.active_skywars_lobby() {
            if !worlds.iter().any(|(_, w)| w == &skywars.world_name) {
                worlds.push((LobbyKind::SkyWars, skywars.world_name.clone()));
            }
        }
        worlds
    }

    /// Returns all active lobby world names in deterministic tier order.
    pub fn all_lobby_world_names(&self) -> Vec<String> {
        self.active_lobby_worlds()
            .into_iter()
            .map(|(_, world)| world)
            .collect()
    }

    /// Loads [`LobbyConfig`] from `path` if it exists; otherwise returns [`LobbyConfig::default()`].
    pub fn load_or_default(path: &Path) -> anyhow::Result<Self> {
        Self::load_or_default_for_language(path, ServerLanguage::Zh)
    }

    /// Loads [`LobbyConfig`] from `path` if it exists; otherwise returns
    /// [`LobbyConfig::default_for_language(lang)`].
    pub fn load_or_default_for_language(path: &Path, lang: ServerLanguage) -> anyhow::Result<Self> {
        if !path.exists() {
            return Ok(Self::default_for_language(lang));
        }
        let raw = fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    /// Saves this [`LobbyConfig`] back to `path` as pretty TOML atomically
    /// (write temp file -> `sync_all` -> `rename`).
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        use std::io::Write;

        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let serialized = toml::to_string_pretty(self)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("lobby.toml");
        let seq = LOBBY_CONFIG_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = path.with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn make_npc(
    id: &str,
    name: &str,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    action: &str,
    skin_name: &str,
    hologram_lines: &[&str],
) -> LobbyNpcConfig {
    LobbyNpcConfig {
        id: id.to_string(),
        name: name.to_string(),
        x,
        y,
        z,
        yaw,
        pitch: 0.0,
        action: action.to_string(),
        look_at_players: true,
        hologram_lines: hologram_lines.iter().map(|s| (*s).to_string()).collect(),
        skin_name: Some(skin_name.to_string()),
        skin_value: None,
        skin_signature: None,
    }
}

fn default_main_lobby_npcs_zh() -> Vec<LobbyNpcConfig> {
    vec![
        make_npc(
            "goto_bedwars",
            "§e§l起床战争大厅",
            -5.5,
            66.0,
            -12.5,
            -23.0,
            "goto_bedwars",
            "a05777",
            &[
                "§e§l起床战争",
                "§7经典单人 • 双人 • 四人 • 极速起床",
                "§e▸ 点击进入起床大厅",
            ],
        ),
        make_npc(
            "goto_duels",
            "§c§l决斗竞技大厅",
            6.5,
            66.0,
            -12.5,
            23.0,
            "goto_duels",
            "IKEv2",
            &[
                "§c§l决斗竞技场",
                "§77 大经典 1v1 / 2v2 PvP 玩法",
                "§e▸ 点击进入决斗大厅",
            ],
        ),
        make_npc(
            "goto_skywars",
            "§b§l空岛战争大厅",
            0.5,
            65.0,
            -5.5,
            0.0,
            "lobby_skywars",
            "Kulomi_",
            &[
                "§b§l空岛战争",
                "§7普通单人 • 疯狂单人 • 职业与天赋",
                "§e▸ 点击进入空岛大厅",
            ],
        ),
    ]
}

fn default_main_lobby_npcs_en() -> Vec<LobbyNpcConfig> {
    vec![
        make_npc(
            "goto_bedwars",
            "§e§lBedWars Lobby",
            -5.5,
            66.0,
            -12.5,
            -23.0,
            "goto_bedwars",
            "a05777",
            &[
                "§e§lBED WARS",
                "§7Solo • Doubles • Quads • Rush Mode",
                "§e▸ Click to enter BedWars Lobby",
            ],
        ),
        make_npc(
            "goto_duels",
            "§c§lDuels Lobby",
            6.5,
            66.0,
            -12.5,
            23.0,
            "goto_duels",
            "IKEv2",
            &[
                "§c§lPVP DUELS",
                "§77 Classic 1v1 / 2v2 PvP Modes",
                "§e▸ Click to enter Duels Lobby",
            ],
        ),
        make_npc(
            "goto_skywars",
            "§b§lSkyWars Lobby",
            0.5,
            65.0,
            -5.5,
            0.0,
            "lobby_skywars",
            "Kulomi_",
            &[
                "§b§lSKYWARS",
                "§7Normal Solo • Insane Solo • Kits & Perks",
                "§e▸ Click to enter SkyWars Lobby",
            ],
        ),
    ]
}

fn default_bedwars_lobby_config(lang: ServerLanguage) -> SubLobbyConfig {
    let (title, npcs) = match lang {
        ServerLanguage::Zh => (
            "§e§l起床战争大厅".to_string(),
            vec![
                make_npc(
                    "bw_solo",
                    "§a§l起床战争 · 单人",
                    -10.5,
                    66.0,
                    -7.5,
                    -32.0,
                    "join_solo",
                    "IKEv2",
                    &[
                        "§a§l起床战争 单人模式",
                        "§78 支队伍 • 每队 1 人",
                        "§e▸ 点击加入游戏！",
                    ],
                ),
                make_npc(
                    "bw_doubles",
                    "§b§l起床战争 · 双人",
                    -6.5,
                    66.0,
                    -9.5,
                    -20.0,
                    "join_doubles",
                    "Kulomi_",
                    &[
                        "§b§l起床战争 双人模式",
                        "§78 支队伍 • 每队 2 人",
                        "§e▸ 点击加入游戏！",
                    ],
                ),
                make_npc(
                    "bw_quads",
                    "§e§l起床战争 · 四人",
                    -2.5,
                    66.0,
                    -10.5,
                    -8.0,
                    "join_quads",
                    "a057",
                    &[
                        "§e§l起床战争 4v4v4v4",
                        "§74 支队伍 • 每队 4 人",
                        "§e▸ 点击加入游戏！",
                    ],
                ),
                make_npc(
                    "bw_quick_join",
                    "§6§l快速加入对局",
                    1.5,
                    66.0,
                    -10.5,
                    8.0,
                    "quick_join",
                    "IKEv2",
                    &[
                        "§6§l快速开始游戏",
                        "§7自动加入最佳房间",
                        "§e▸ 点击立即加入！",
                    ],
                ),
                make_npc(
                    "bw_stats",
                    "§d§l战绩与排行榜",
                    5.5,
                    66.0,
                    -9.5,
                    20.0,
                    "stats",
                    "Kulomi_",
                    &[
                        "§d§l个人战绩与排行",
                        "§7胜场 • 最终击杀 • 拆床",
                        "§e▸ 点击查看详情！",
                    ],
                ),
                make_npc(
                    "bw_shop",
                    "§c§l快捷购买与装饰",
                    9.5,
                    66.0,
                    -7.5,
                    32.0,
                    "quick_buy",
                    "a057",
                    &[
                        "§c§l快捷购买配置",
                        "§7自定义商店快捷栏",
                        "§e▸ 点击打开配置！",
                    ],
                ),
                make_npc(
                    "bw_rush",
                    "§c§l极速起床",
                    0.5,
                    65.0,
                    -3.5,
                    0.0,
                    "join_rush",
                    "a05777",
                    &[
                        "§c§l极速起床模式",
                        "§7自动三层包床 • 满级熔炉 • 极速搭桥",
                        "§e▸ 点击加入游戏！",
                    ],
                ),
                make_npc(
                    "goto_main",
                    "§6§l返回主大厅",
                    8.5,
                    65.0,
                    7.5,
                    135.0,
                    "goto_main",
                    "a05777",
                    &[
                        "§6§l返回主大厅",
                        "§7切换至其他游戏大厅",
                        "§e▸ 点击返回主大厅",
                    ],
                ),
            ],
        ),
        ServerLanguage::En => (
            "§e§lBedWars Lobby".to_string(),
            vec![
                make_npc(
                    "bw_solo",
                    "§a§lBedWars • Solo",
                    -10.5,
                    66.0,
                    -7.5,
                    -32.0,
                    "join_solo",
                    "IKEv2",
                    &[
                        "§a§lBED WARS SOLO",
                        "§78 Teams • 1 Player Each",
                        "§e▸ CLICK TO PLAY!",
                    ],
                ),
                make_npc(
                    "bw_doubles",
                    "§b§lBedWars • Doubles",
                    -6.5,
                    66.0,
                    -9.5,
                    -20.0,
                    "join_doubles",
                    "Kulomi_",
                    &[
                        "§b§lBED WARS DOUBLES",
                        "§78 Teams • 2 Players Each",
                        "§e▸ CLICK TO PLAY!",
                    ],
                ),
                make_npc(
                    "bw_quads",
                    "§e§lBedWars • Quads",
                    -2.5,
                    66.0,
                    -10.5,
                    -8.0,
                    "join_quads",
                    "a057",
                    &[
                        "§e§lBED WARS 4v4v4v4",
                        "§74 Teams • 4 Players Each",
                        "§e▸ CLICK TO PLAY!",
                    ],
                ),
                make_npc(
                    "bw_quick_join",
                    "§6§lQuick Join",
                    1.5,
                    66.0,
                    -10.5,
                    8.0,
                    "quick_join",
                    "IKEv2",
                    &[
                        "§6§lQUICK JOIN",
                        "§7Join Best Available Arena",
                        "§e▸ CLICK TO JOIN!",
                    ],
                ),
                make_npc(
                    "bw_stats",
                    "§d§lStats & Leaderboard",
                    5.5,
                    66.0,
                    -9.5,
                    20.0,
                    "stats",
                    "Kulomi_",
                    &[
                        "§d§lSTATS & LEADERBOARD",
                        "§7Wins • Final Kills • Beds",
                        "§e▸ CLICK TO VIEW!",
                    ],
                ),
                make_npc(
                    "bw_shop",
                    "§c§lQuick Buy & Shop",
                    9.5,
                    66.0,
                    -7.5,
                    32.0,
                    "quick_buy",
                    "a057",
                    &[
                        "§c§lQUICK BUY & SHOP",
                        "§7Customize Your Hotbar Shop",
                        "§e▸ CLICK TO CONFIGURE!",
                    ],
                ),
                make_npc(
                    "bw_rush",
                    "§c§lRush Mode",
                    0.5,
                    65.0,
                    -3.5,
                    0.0,
                    "join_rush",
                    "a05777",
                    &[
                        "§c§lBED WARS RUSH MODE",
                        "§7Auto Bed-Wrap • Max Forge • Fast Bridge",
                        "§e▸ CLICK TO PLAY!",
                    ],
                ),
                make_npc(
                    "goto_main",
                    "§6§lMain Lobby",
                    8.5,
                    65.0,
                    7.5,
                    135.0,
                    "goto_main",
                    "a05777",
                    &[
                        "§6§lRETURN TO MAIN LOBBY",
                        "§7Switch to another game lobby",
                        "§e▸ Click to return",
                    ],
                ),
            ],
        ),
    };

    SubLobbyConfig {
        enabled: true,
        world_name: "bedwars_lobby".to_string(),
        world_dir: "maps/bedwars_lobby".to_string(),
        void_y: default_void_y(),
        scoreboard_title: title,
        spawn: LobbySpawnConfig {
            x: 0.5,
            y: 65.0,
            z: 12.5,
            yaw: 180.0,
            pitch: 0.0,
        },
        npcs,
    }
}

fn default_duels_lobby_config(lang: ServerLanguage) -> SubLobbyConfig {
    let (title, npcs) = match lang {
        ServerLanguage::Zh => (
            "§c§l决斗竞技大厅".to_string(),
            vec![
                make_npc(
                    "duels_classic",
                    "§e§l经典决斗 · Classic",
                    -12.5,
                    66.0,
                    -6.5,
                    -38.0,
                    "duels_classic",
                    "IKEv2",
                    &[
                        "§e§l经典决斗 Classic",
                        "§7铁套 • 弓箭 • 鱼竿 • 打火石",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_nodebuff",
                    "§d§l药水决斗 · NoDebuff",
                    -8.5,
                    66.0,
                    -9.5,
                    -26.0,
                    "duels_nodebuff",
                    "a05777",
                    &[
                        "§d§l药水决斗 NoDebuff",
                        "§7钻套 • 喷溅治疗 • 末影珍珠",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_builduhc",
                    "§6§l建筑极限 · BuildUHC",
                    -4.5,
                    66.0,
                    -11.5,
                    -14.0,
                    "duels_builduhc",
                    "a057",
                    &[
                        "§6§l建筑极限 BuildUHC",
                        "§7金头 • 岩浆水桶 • 方块搭架",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_boxing",
                    "§c§l拳击决斗 · Boxing",
                    0.5,
                    66.0,
                    -12.5,
                    0.0,
                    "duels_boxing",
                    "Kulomi_",
                    &[
                        "§c§l拳击决斗 Boxing",
                        "§7先命中 100 次即可获胜",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_bow",
                    "§a§l弓箭决斗 · Bow",
                    5.5,
                    66.0,
                    -11.5,
                    14.0,
                    "duels_bow",
                    "IKEv2",
                    &[
                        "§a§l弓箭决斗 Bow",
                        "§7精准远程射术对决",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_op",
                    "§b§l神装决斗 · OP",
                    9.5,
                    66.0,
                    -9.5,
                    26.0,
                    "duels_op",
                    "a05777",
                    &[
                        "§b§l神装决斗 OP",
                        "§7附魔钻套 • 附魔金苹果 • 药水",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_combo",
                    "§5§l连击决斗 · Combo",
                    13.5,
                    66.0,
                    -6.5,
                    38.0,
                    "duels_combo",
                    "a057",
                    &[
                        "§5§l连击决斗 Combo",
                        "§7极速连击 • 附魔金苹果",
                        "§e▸ 点击加入队列",
                    ],
                ),
                make_npc(
                    "duels_kit_editor",
                    "§e§l装备布局编辑器",
                    -9.5,
                    65.0,
                    5.5,
                    -125.0,
                    "duels_kit_editor",
                    "Kulomi_",
                    &[
                        "§e§l装备布局编辑器",
                        "§7自定义各模式背包排布",
                        "§e▸ 点击编辑布局",
                    ],
                ),
                make_npc(
                    "duels_replays",
                    "§b§l对局录像回放",
                    10.5,
                    65.0,
                    5.5,
                    125.0,
                    "duels_replays",
                    "a057",
                    &[
                        "§b§l对局录像回放",
                        "§7重温近期精彩决斗录像",
                        "§e▸ 点击浏览录像",
                    ],
                ),
                make_npc(
                    "goto_main",
                    "§6§l返回主大厅",
                    8.5,
                    65.0,
                    11.5,
                    145.0,
                    "goto_main",
                    "a05777",
                    &[
                        "§6§l返回主大厅",
                        "§7切换至其他游戏大厅",
                        "§e▸ 点击返回主大厅",
                    ],
                ),
            ],
        ),
        ServerLanguage::En => (
            "§c§lDuels Lobby".to_string(),
            vec![
                make_npc(
                    "duels_classic",
                    "§e§lClassic Duels",
                    -12.5,
                    66.0,
                    -6.5,
                    -38.0,
                    "duels_classic",
                    "IKEv2",
                    &[
                        "§e§lCLASSIC DUELS",
                        "§7Iron Armor • Bow • Rod • F&S",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_nodebuff",
                    "§d§lNoDebuff Duels",
                    -8.5,
                    66.0,
                    -9.5,
                    -26.0,
                    "duels_nodebuff",
                    "a05777",
                    &[
                        "§d§lNODEBUFF DUELS",
                        "§7Diamond • Splash Heals • Pearls",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_builduhc",
                    "§6§lBuildUHC Duels",
                    -4.5,
                    66.0,
                    -11.5,
                    -14.0,
                    "duels_builduhc",
                    "a057",
                    &[
                        "§6§lBUILDUHC DUELS",
                        "§7Golden Heads • Lava • Building",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_boxing",
                    "§c§lBoxing Duels",
                    0.5,
                    66.0,
                    -12.5,
                    0.0,
                    "duels_boxing",
                    "Kulomi_",
                    &[
                        "§c§lBOXING DUELS",
                        "§7First to 100 Hits Wins",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_bow",
                    "§a§lBow Duels",
                    5.5,
                    66.0,
                    -11.5,
                    14.0,
                    "duels_bow",
                    "IKEv2",
                    &[
                        "§a§lBOW DUELS",
                        "§7Pure Ranged Archery Combat",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_op",
                    "§b§lOP Duels",
                    9.5,
                    66.0,
                    -9.5,
                    26.0,
                    "duels_op",
                    "a05777",
                    &[
                        "§b§lOP DUELS",
                        "§7Enchanted Diamond • Gapples",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_combo",
                    "§5§lCombo Duels",
                    13.5,
                    66.0,
                    -6.5,
                    38.0,
                    "duels_combo",
                    "a057",
                    &[
                        "§5§lCOMBO DUELS",
                        "§7Rapid Hit Combos • Gapples",
                        "§e▸ Click to Queue",
                    ],
                ),
                make_npc(
                    "duels_kit_editor",
                    "§e§lKit Layout Editor",
                    -9.5,
                    65.0,
                    5.5,
                    -125.0,
                    "duels_kit_editor",
                    "Kulomi_",
                    &[
                        "§e§lKIT LAYOUT EDITOR",
                        "§7Customize Per-Mode Hotbars",
                        "§e▸ Click to Edit Kits",
                    ],
                ),
                make_npc(
                    "duels_replays",
                    "§b§lMatch Replays",
                    10.5,
                    65.0,
                    5.5,
                    125.0,
                    "duels_replays",
                    "a057",
                    &[
                        "§b§lMATCH REPLAYS",
                        "§7Watch Recent Duel Replays",
                        "§e▸ Click to Browse",
                    ],
                ),
                make_npc(
                    "goto_main",
                    "§6§lMain Lobby",
                    8.5,
                    65.0,
                    11.5,
                    145.0,
                    "goto_main",
                    "a05777",
                    &[
                        "§6§lRETURN TO MAIN LOBBY",
                        "§7Switch to another game lobby",
                        "§e▸ Click to return",
                    ],
                ),
            ],
        ),
    };

    SubLobbyConfig {
        enabled: true,
        world_name: "duels_lobby".to_string(),
        world_dir: "maps/duels_lobby".to_string(),
        void_y: default_void_y(),
        scoreboard_title: title,
        spawn: LobbySpawnConfig {
            x: 0.5,
            y: 65.0,
            z: 14.5,
            yaw: 180.0,
            pitch: 0.0,
        },
        npcs,
    }
}

fn default_skywars_lobby_config(lang: ServerLanguage) -> SubLobbyConfig {
    let (title, npcs) = match lang {
        ServerLanguage::Zh => (
            "§b§l空岛战争大厅".to_string(),
            vec![
                make_npc(
                    "sw_normal",
                    "§a§l空岛战争 · 普通单人",
                    -5.5,
                    66.0,
                    -9.5,
                    -20.0,
                    "skywars_normal",
                    "IKEv2",
                    &[
                        "§a§l空岛战争 普通单人",
                        "§712 人孤岛混战 • 经典宝箱装备",
                        "§e▸ 点击加入游戏！",
                    ],
                ),
                make_npc(
                    "sw_insane",
                    "§c§l空岛战争 · 疯狂单人",
                    6.5,
                    66.0,
                    -9.5,
                    20.0,
                    "skywars_insane",
                    "a05777",
                    &[
                        "§c§l空岛战争 疯狂单人",
                        "§712 人高能对决 • 附魔神装与珍珠",
                        "§e▸ 点击加入游戏！",
                    ],
                ),
                make_npc(
                    "sw_kits",
                    "§e§l职业选择与配置",
                    -11.5,
                    66.0,
                    -4.5,
                    -55.0,
                    "skywars_kits",
                    "a057",
                    &[
                        "§e§l空岛职业选择",
                        "§7挑选开局武器、护甲与实用道具",
                        "§e▸ 点击选择职业！",
                    ],
                ),
                make_npc(
                    "sw_perks",
                    "§d§l天赋技能管理",
                    12.5,
                    66.0,
                    -4.5,
                    55.0,
                    "skywars_perks",
                    "Kulomi_",
                    &[
                        "§d§l空岛天赋技能",
                        "§7累计对局解锁 6 项经典天赋",
                        "§e▸ 点击查看进度与开关",
                    ],
                ),
                make_npc(
                    "sw_replays",
                    "§b§l对局录像回放",
                    -11.5,
                    66.0,
                    4.5,
                    -70.0,
                    "replays",
                    "IKEv2",
                    &[
                        "§b§l对局录像回放",
                        "§7重温近期精彩空岛战争录像",
                        "§e▸ 点击浏览录像",
                    ],
                ),
                make_npc(
                    "goto_main",
                    "§6§l返回主大厅",
                    0.5,
                    65.0,
                    20.5,
                    180.0,
                    "lobby_main",
                    "a05777",
                    &[
                        "§6§l返回主大厅",
                        "§7切换至其他游戏大厅",
                        "§e▸ 点击返回主大厅",
                    ],
                ),
            ],
        ),
        ServerLanguage::En => (
            "§b§lSkyWars Lobby".to_string(),
            vec![
                make_npc(
                    "sw_normal",
                    "§a§lSkyWars • Normal Solo",
                    -5.5,
                    66.0,
                    -9.5,
                    -20.0,
                    "skywars_normal",
                    "IKEv2",
                    &[
                        "§a§lSKYWARS NORMAL SOLO",
                        "§712-Player Islands • Classic Loot",
                        "§e▸ CLICK TO PLAY!",
                    ],
                ),
                make_npc(
                    "sw_insane",
                    "§c§lSkyWars • Insane Solo",
                    6.5,
                    66.0,
                    -9.5,
                    20.0,
                    "skywars_insane",
                    "a05777",
                    &[
                        "§c§lSKYWARS INSANE SOLO",
                        "§712-Player Chaos • Enchanted Loot",
                        "§e▸ CLICK TO PLAY!",
                    ],
                ),
                make_npc(
                    "sw_kits",
                    "§e§lSkyWars Kits",
                    -11.5,
                    66.0,
                    -4.5,
                    -55.0,
                    "skywars_kits",
                    "a057",
                    &[
                        "§e§lSKYWARS KITS",
                        "§7Choose Starting Gear & Utility",
                        "§e▸ Click to Select Kit",
                    ],
                ),
                make_npc(
                    "sw_perks",
                    "§d§lPerk Manager",
                    12.5,
                    66.0,
                    -4.5,
                    55.0,
                    "skywars_perks",
                    "Kulomi_",
                    &[
                        "§d§lSKYWARS PERKS",
                        "§7Unlock 6 Perks by Playing",
                        "§e▸ Click to View & Toggle",
                    ],
                ),
                make_npc(
                    "sw_replays",
                    "§b§lMatch Replays",
                    -11.5,
                    66.0,
                    4.5,
                    -70.0,
                    "replays",
                    "IKEv2",
                    &[
                        "§b§lMATCH REPLAYS",
                        "§7Watch Recent SkyWars Replays",
                        "§e▸ Click to Browse",
                    ],
                ),
                make_npc(
                    "goto_main",
                    "§6§lMain Lobby",
                    0.5,
                    65.0,
                    20.5,
                    180.0,
                    "lobby_main",
                    "a05777",
                    &[
                        "§6§lRETURN TO MAIN LOBBY",
                        "§7Switch to another game lobby",
                        "§e▸ Click to return",
                    ],
                ),
            ],
        ),
    };

    SubLobbyConfig {
        enabled: true,
        world_name: "skywars_lobby".to_string(),
        world_dir: "maps/skywars_lobby".to_string(),
        void_y: DEFAULT_SKYWARS_LOBBY_VOID_Y,
        scoreboard_title: title,
        spawn: LobbySpawnConfig {
            x: 0.5,
            y: 65.0,
            z: 12.5,
            yaw: 180.0,
            pitch: 0.0,
        },
        npcs,
    }
}

fn legacy_single_lobby_npcs_zh() -> Vec<LobbyNpcConfig> {
    vec![
        make_npc(
            "bw_solo",
            "§a§l起床战争 · 单人",
            -9.5,
            66.0,
            -10.5,
            -42.0,
            "join_solo",
            "IKEv2",
            &[
                "§a§l起床战争 单人模式",
                "§78 支队伍 • 每队 1 人",
                "§e▸ 点击加入游戏！",
            ],
        ),
        make_npc(
            "bw_doubles",
            "§b§l起床战争 · 双人",
            -5.5,
            66.0,
            -12.5,
            -23.0,
            "join_doubles",
            "Kulomi_",
            &[
                "§b§l起床战争 双人模式",
                "§78 支队伍 • 每队 2 人",
                "§e▸ 点击加入游戏！",
            ],
        ),
        make_npc(
            "bw_quads",
            "§e§l起床战争 · 四人",
            -1.5,
            66.0,
            -13.5,
            -8.0,
            "join_quads",
            "a057",
            &[
                "§e§l起床战争 4v4v4v4",
                "§74 支队伍 • 每队 4 人",
                "§e▸ 点击加入游戏！",
            ],
        ),
        make_npc(
            "bw_quick_join",
            "§6§l快速加入对局",
            2.5,
            66.0,
            -13.5,
            8.0,
            "quick_join",
            "IKEv2",
            &[
                "§6§l快速开始游戏",
                "§7自动加入最佳房间",
                "§e▸ 点击立即加入！",
            ],
        ),
        make_npc(
            "bw_stats",
            "§d§l战绩与排行榜",
            6.5,
            66.0,
            -12.5,
            23.0,
            "stats",
            "Kulomi_",
            &[
                "§d§l个人战绩与排行",
                "§7胜场 • 最终击杀 • 拆床",
                "§e▸ 点击查看详情！",
            ],
        ),
        make_npc(
            "bw_shop",
            "§c§l快捷购买与装饰",
            10.5,
            66.0,
            -10.5,
            42.0,
            "quick_buy",
            "a057",
            &[
                "§c§l快捷购买配置",
                "§7自定义商店快捷栏",
                "§e▸ 点击打开配置！",
            ],
        ),
        make_npc(
            "bw_rush",
            "§c§l极速起床",
            0.5,
            65.0,
            -5.5,
            0.0,
            "join_rush",
            "a05777",
            &[
                "§c§l极速起床模式",
                "§7自动三层包床 • 满级熔炉 • 极速搭桥",
                "§e▸ 点击加入游戏！",
            ],
        ),
    ]
}

fn legacy_single_lobby_npcs_en() -> Vec<LobbyNpcConfig> {
    vec![
        make_npc(
            "bw_solo",
            "§a§lBedWars • Solo",
            -9.5,
            66.0,
            -10.5,
            -42.0,
            "join_solo",
            "IKEv2",
            &[
                "§a§lBED WARS SOLO",
                "§78 Teams • 1 Player Each",
                "§e▸ CLICK TO PLAY!",
            ],
        ),
        make_npc(
            "bw_doubles",
            "§b§lBedWars • Doubles",
            -5.5,
            66.0,
            -12.5,
            -23.0,
            "join_doubles",
            "Kulomi_",
            &[
                "§b§lBED WARS DOUBLES",
                "§78 Teams • 2 Players Each",
                "§e▸ CLICK TO PLAY!",
            ],
        ),
        make_npc(
            "bw_quads",
            "§e§lBedWars • Quads",
            -1.5,
            66.0,
            -13.5,
            -8.0,
            "join_quads",
            "a057",
            &[
                "§e§lBED WARS 4v4v4v4",
                "§74 Teams • 4 Players Each",
                "§e▸ CLICK TO PLAY!",
            ],
        ),
        make_npc(
            "bw_quick_join",
            "§6§lQuick Join",
            2.5,
            66.0,
            -13.5,
            8.0,
            "quick_join",
            "IKEv2",
            &[
                "§6§lQUICK JOIN",
                "§7Join Best Available Arena",
                "§e▸ CLICK TO JOIN!",
            ],
        ),
        make_npc(
            "bw_stats",
            "§d§lStats & Leaderboard",
            6.5,
            66.0,
            -12.5,
            23.0,
            "stats",
            "Kulomi_",
            &[
                "§d§lSTATS & LEADERBOARD",
                "§7Wins • Final Kills • Beds",
                "§e▸ CLICK TO VIEW!",
            ],
        ),
        make_npc(
            "bw_shop",
            "§c§lQuick Buy & Shop",
            10.5,
            66.0,
            -10.5,
            42.0,
            "quick_buy",
            "a057",
            &[
                "§c§lQUICK BUY & SHOP",
                "§7Customize Your Hotbar Shop",
                "§e▸ CLICK TO CONFIGURE!",
            ],
        ),
        make_npc(
            "bw_rush",
            "§c§lRush Mode",
            0.5,
            65.0,
            -5.5,
            0.0,
            "join_rush",
            "a05777",
            &[
                "§c§lBED WARS RUSH MODE",
                "§7Auto Bed-Wrap • Max Forge • Fast Bridge",
                "§e▸ CLICK TO PLAY!",
            ],
        ),
    ]
}
