//! Declarative configuration structs and TOML loader for `a05777mc-lobby`.

use a05777mc_types::{Location, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static LOBBY_CONFIG_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn default_true() -> bool {
    true
}

fn default_npc_scale() -> f32 {
    1.0
}

fn is_default_npc_scale(v: &f32) -> bool {
    (*v - 1.0).abs() <= 1e-4
}

fn default_world_name() -> String {
    "bw_lobby".to_string()
}

fn default_world_dir() -> String {
    "maps/bw_lobby".to_string()
}

fn default_void_y() -> f64 {
    40.0
}

fn default_title() -> String {
    "§e§l起床战争大厅".to_string()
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

/// Single interactive Main Lobby NPC entry in `config/lobby.toml`.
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
    /// Visual entity scale (`0.0625..=16.0`), applied via `minecraft:scale` on 1.20.5+.
    #[serde(
        default = "default_npc_scale",
        skip_serializing_if = "is_default_npc_scale"
    )]
    pub scale: f32,
}

impl LobbyNpcConfig {
    /// Converts this NPC entry into a [`Location`].
    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }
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
            npcs: default_lobby_npcs(),
        }
    }
}

impl LobbyConfig {
    /// Creates a default [`LobbyConfig`] tailored for `lang` (`Zh` or `En`).
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        match lang {
            ServerLanguage::Zh => Self::default(),
            ServerLanguage::En => Self {
                scoreboard_title: "§e§lBED WARS LOBBY".to_string(),
                npcs: default_lobby_npcs_en(),
                ..Self::default()
            },
        }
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

fn default_lobby_npcs() -> Vec<LobbyNpcConfig> {
    vec![
        LobbyNpcConfig {
            id: "bw_solo".to_string(),
            name: "§a§l起床战争 · 单人".to_string(),
            x: -9.5,
            y: 66.0,
            z: -10.5,
            yaw: -42.0,
            pitch: 0.0,
            action: "join_solo".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§a§l起床战争 单人模式".to_string(),
                "§78 支队伍 • 每队 1 人".to_string(),
                "§e▸ 点击开始匹配！".to_string(),
            ],
            skin_name: Some("IKEv2".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_doubles".to_string(),
            name: "§b§l起床战争 · 双人".to_string(),
            x: -5.5,
            y: 66.0,
            z: -12.5,
            yaw: -23.0,
            pitch: 0.0,
            action: "join_doubles".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§b§l起床战争 双人模式".to_string(),
                "§78 支队伍 • 每队 2 人".to_string(),
                "§e▸ 点击开始匹配！".to_string(),
            ],
            skin_name: Some("Kulomi_".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_quads".to_string(),
            name: "§e§l起床战争 · 四人".to_string(),
            x: -1.5,
            y: 66.0,
            z: -13.5,
            yaw: -8.0,
            pitch: 0.0,
            action: "join_quads".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§e§l起床战争 4v4v4v4".to_string(),
                "§74 支队伍 • 每队 4 人".to_string(),
                "§e▸ 点击开始匹配！".to_string(),
            ],
            skin_name: Some("a057".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_quick_join".to_string(),
            name: "§6§l快速加入对局".to_string(),
            x: 2.5,
            y: 66.0,
            z: -13.5,
            yaw: 8.0,
            pitch: 0.0,
            action: "quick_join".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§6§l快速开始游戏".to_string(),
                "§7自动匹配最佳房间".to_string(),
                "§e▸ 点击立即加入！".to_string(),
            ],
            skin_name: Some("IKEv2".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_stats".to_string(),
            name: "§d§l战绩与排行榜".to_string(),
            x: 6.5,
            y: 66.0,
            z: -12.5,
            yaw: 23.0,
            pitch: 0.0,
            action: "stats".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§d§l个人战绩与排行".to_string(),
                "§7胜场 • 最终击杀 • 拆床".to_string(),
                "§e▸ 点击查看详情！".to_string(),
            ],
            skin_name: Some("Kulomi_".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_shop".to_string(),
            name: "§c§l快捷购买与装饰".to_string(),
            x: 10.5,
            y: 66.0,
            z: -10.5,
            yaw: 42.0,
            pitch: 0.0,
            action: "quick_buy".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§c§l快捷购买配置".to_string(),
                "§7自定义商店快捷栏".to_string(),
                "§e▸ 点击打开配置！".to_string(),
            ],
            skin_name: Some("a057".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_rush".to_string(),
            name: "§c§l极速起床".to_string(),
            x: 0.5,
            y: 65.0,
            z: -5.5,
            yaw: 0.0,
            pitch: 0.0,
            action: "join_rush".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§c§l极速起床模式".to_string(),
                "§7自动三层包床 • 满级熔炉 • 极速搭桥".to_string(),
                "§e▸ 点击开始匹配！".to_string(),
            ],
            skin_name: Some("a05777".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_founder_statue".to_string(),
            name: "§d§la05777".to_string(),
            x: 0.5,
            y: 68.0,
            z: 66.5,
            yaw: 180.0,
            pitch: 0.0,
            action: "statue".to_string(),
            look_at_players: true,
            hologram_lines: Vec::new(),
            skin_name: Some("a05777".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 8.0,
        },
    ]
}

fn default_lobby_npcs_en() -> Vec<LobbyNpcConfig> {
    vec![
        LobbyNpcConfig {
            id: "bw_solo".to_string(),
            name: "§a§lBedWars • Solo".to_string(),
            x: -9.5,
            y: 66.0,
            z: -10.5,
            yaw: -42.0,
            pitch: 0.0,
            action: "join_solo".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§a§lBED WARS SOLO".to_string(),
                "§78 Teams • 1 Player Each".to_string(),
                "§e▸ CLICK TO PLAY!".to_string(),
            ],
            skin_name: Some("IKEv2".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_doubles".to_string(),
            name: "§b§lBedWars • Doubles".to_string(),
            x: -5.5,
            y: 66.0,
            z: -12.5,
            yaw: -23.0,
            pitch: 0.0,
            action: "join_doubles".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§b§lBED WARS DOUBLES".to_string(),
                "§78 Teams • 2 Players Each".to_string(),
                "§e▸ CLICK TO PLAY!".to_string(),
            ],
            skin_name: Some("Kulomi_".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_quads".to_string(),
            name: "§e§lBedWars • Quads".to_string(),
            x: -1.5,
            y: 66.0,
            z: -13.5,
            yaw: -8.0,
            pitch: 0.0,
            action: "join_quads".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§e§lBED WARS 4v4v4v4".to_string(),
                "§74 Teams • 4 Players Each".to_string(),
                "§e▸ CLICK TO PLAY!".to_string(),
            ],
            skin_name: Some("a057".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_quick_join".to_string(),
            name: "§6§lQuick Join".to_string(),
            x: 2.5,
            y: 66.0,
            z: -13.5,
            yaw: 8.0,
            pitch: 0.0,
            action: "quick_join".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§6§lQUICK JOIN".to_string(),
                "§7Join Best Available Arena".to_string(),
                "§e▸ CLICK TO JOIN!".to_string(),
            ],
            skin_name: Some("IKEv2".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_stats".to_string(),
            name: "§d§lStats & Leaderboard".to_string(),
            x: 6.5,
            y: 66.0,
            z: -12.5,
            yaw: 23.0,
            pitch: 0.0,
            action: "stats".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§d§lSTATS & LEADERBOARD".to_string(),
                "§7Wins • Final Kills • Beds".to_string(),
                "§e▸ CLICK TO VIEW!".to_string(),
            ],
            skin_name: Some("Kulomi_".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_shop".to_string(),
            name: "§c§lQuick Buy & Shop".to_string(),
            x: 10.5,
            y: 66.0,
            z: -10.5,
            yaw: 42.0,
            pitch: 0.0,
            action: "quick_buy".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§c§lQUICK BUY & SHOP".to_string(),
                "§7Customize Your Hotbar Shop".to_string(),
                "§e▸ CLICK TO CONFIGURE!".to_string(),
            ],
            skin_name: Some("a057".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_rush".to_string(),
            name: "§c§lRush Mode".to_string(),
            x: 0.5,
            y: 65.0,
            z: -5.5,
            yaw: 0.0,
            pitch: 0.0,
            action: "join_rush".to_string(),
            look_at_players: true,
            hologram_lines: vec![
                "§c§lBED WARS RUSH MODE".to_string(),
                "§7Auto Bed-Wrap • Max Forge • Fast Bridge".to_string(),
                "§e▸ CLICK TO PLAY!".to_string(),
            ],
            skin_name: Some("a05777".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 1.0,
        },
        LobbyNpcConfig {
            id: "bw_founder_statue".to_string(),
            name: "§d§la05777".to_string(),
            x: 0.5,
            y: 68.0,
            z: 66.5,
            yaw: 180.0,
            pitch: 0.0,
            action: "statue".to_string(),
            look_at_players: true,
            hologram_lines: Vec::new(),
            skin_name: Some("a05777".to_string()),
            skin_value: None,
            skin_signature: None,
            scale: 8.0,
        },
    ]
}
