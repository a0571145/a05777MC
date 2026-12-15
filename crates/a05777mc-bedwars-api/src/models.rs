//! Core BedWars data models, enums, and TOML configuration schemas.

use a05777mc_types::{BlockPos, ChatColor, Location, ServerLanguage};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Unique identifier for a configured BedWars arena (e.g., `"lighthouse"`).
pub type ArenaId = String;

/// Lifecycle state of a BedWars arena instance.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArenaState {
    Disabled,
    #[default]
    Waiting,
    Starting,
    Playing,
    Ending,
    Restarting,
}

/// Supported BedWars game modes.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
pub enum BedwarsMode {
    #[default]
    Solo,
    Doubles,
    Trios,
    Quads,
    Custom(String),
}

impl BedwarsMode {
    /// Default players per team for this mode.
    pub fn team_size(&self) -> usize {
        match self {
            Self::Solo => 1,
            Self::Doubles => 2,
            Self::Trios => 3,
            Self::Quads => 4,
            Self::Custom(name) if name.eq_ignore_ascii_case("4v4") => 4,
            Self::Custom(_) => 1,
        }
    }

    /// Canonical lowercase mode identifier string.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Solo => "solo",
            Self::Doubles => "doubles",
            Self::Trios => "trios",
            Self::Quads => "quads",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// Human-readable display label (Simplified Chinese).
    pub fn display_name(&self) -> &str {
        match self {
            Self::Solo => "单人模式",
            Self::Doubles => "双人模式",
            Self::Trios => "三人模式",
            Self::Quads => "四人模式",
            Self::Custom(name) if name.eq_ignore_ascii_case("4v4") => "4v4 对决",
            Self::Custom(name) if name.eq_ignore_ascii_case("rush") => "极速起床",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// Localized display label (`Zh` or `En`).
    pub fn localized_display_name(&self, lang: ServerLanguage) -> &str {
        match lang {
            ServerLanguage::Zh => self.display_name(),
            ServerLanguage::En => match self {
                Self::Solo => "Solo",
                Self::Doubles => "Doubles",
                Self::Trios => "Trios",
                Self::Quads => "Quads",
                Self::Custom(name) if name.eq_ignore_ascii_case("4v4") => "4v4",
                Self::Custom(name) if name.eq_ignore_ascii_case("rush") => "Rush",
                Self::Custom(name) => name.as_str(),
            },
        }
    }

    /// Parses a mode string case-insensitively (`"solo"`, `"doubles"`, `"trios"`, `"quads"`, `"4v4"`, `"rush"`, etc.).
    pub fn from_str_name(raw: &str) -> Self {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "solo" | "1v1" | "8x1" | "单人" | "单人模式" => Self::Solo,
            "doubles" | "double" | "2v2" | "8x2" | "双人" | "双人模式" => Self::Doubles,
            "trios" | "trio" | "3v3v3v3" | "4x3" | "三人" | "三人模式" => Self::Trios,
            "quads" | "quad" | "4v4v4v4" | "4x4" | "四人" | "四人模式" => Self::Quads,
            "4v4" | "4v4 对决" => Self::Custom("4v4".to_string()),
            "rush" | "极速" | "极速起床" => Self::Custom("rush".to_string()),
            other => Self::Custom(other.to_string()),
        }
    }
}

impl Serialize for BedwarsMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for BedwarsMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_str_name(&s))
    }
}

/// The 8 canonical Hypixel-style BedWars team colors.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamColor {
    Red,
    Blue,
    Green,
    Yellow,
    Aqua,
    White,
    Pink,
    Gray,
}

impl TeamColor {
    /// Ordered list of all 8 standard BedWars team colors.
    pub const ALL: [Self; 8] = [
        Self::Red,
        Self::Blue,
        Self::Green,
        Self::Yellow,
        Self::Aqua,
        Self::White,
        Self::Pink,
        Self::Gray,
    ];

    /// Minecraft 1.8.9 wool / stained clay / stained glass metadata (`0..=15`) for this team.
    pub const fn wool_meta(self) -> u8 {
        match self {
            Self::Red => 14,
            Self::Blue => 11,
            Self::Green => 5,
            Self::Yellow => 4,
            Self::Aqua => 3,
            Self::White => 0,
            Self::Pink => 6,
            Self::Gray => 7,
        }
    }

    /// Corresponding [`ChatColor`].
    pub const fn chat_color(self) -> ChatColor {
        match self {
            Self::Red => ChatColor::Red,
            Self::Blue => ChatColor::Blue,
            Self::Green => ChatColor::Green,
            Self::Yellow => ChatColor::Yellow,
            Self::Aqua => ChatColor::Aqua,
            Self::White => ChatColor::White,
            Self::Pink => ChatColor::LightPurple,
            Self::Gray => ChatColor::Gray,
        }
    }

    /// Legacy `§` color prefix code for this team.
    pub const fn color_code(self) -> &'static str {
        match self {
            Self::Red => "§c",
            Self::Blue => "§9",
            Self::Green => "§a",
            Self::Yellow => "§e",
            Self::Aqua => "§b",
            Self::White => "§f",
            Self::Pink => "§d",
            Self::Gray => "§7",
        }
    }

    /// Scoreboard prefix badge (`"红"`, `"蓝"`, ...).
    pub const fn short_code(self) -> &'static str {
        match self {
            Self::Red => "红",
            Self::Blue => "蓝",
            Self::Green => "绿",
            Self::Yellow => "黄",
            Self::Aqua => "青",
            Self::White => "白",
            Self::Pink => "粉",
            Self::Gray => "灰",
        }
    }

    /// Localized scoreboard/tablist short prefix badge (`"红"`/`"R"`, `"灰"`/`"S"`, ...).
    pub const fn localized_short_code(self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.short_code(),
            ServerLanguage::En => match self {
                Self::Red => "R",
                Self::Blue => "B",
                Self::Green => "G",
                Self::Yellow => "Y",
                Self::Aqua => "A",
                Self::White => "W",
                Self::Pink => "P",
                Self::Gray => "S",
            },
        }
    }

    /// Display name of the team (Simplified Chinese).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Red => "红队",
            Self::Blue => "蓝队",
            Self::Green => "绿队",
            Self::Yellow => "黄队",
            Self::Aqua => "青队",
            Self::White => "白队",
            Self::Pink => "粉队",
            Self::Gray => "灰队",
        }
    }

    /// Localized display name of the team (`Zh` or `En`).
    pub const fn localized_display_name(self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.display_name(),
            ServerLanguage::En => match self {
                Self::Red => "Red",
                Self::Blue => "Blue",
                Self::Green => "Green",
                Self::Yellow => "Yellow",
                Self::Aqua => "Aqua",
                Self::White => "White",
                Self::Pink => "Pink",
                Self::Gray => "Gray",
            },
        }
    }

    /// Protocol team color byte (`0..=15`) for scoreboard Teams packet.
    pub const fn scoreboard_color_id(self) -> i8 {
        match self {
            Self::Red => 12,
            Self::Blue => 9,
            Self::Green => 10,
            Self::Yellow => 14,
            Self::Aqua => 11,
            Self::White => 15,
            Self::Pink => 13,
            Self::Gray => 7,
        }
    }

    /// 24-bit RGB color used to dye leather team armor (`display.color` / `dyed_color`).
    pub const fn leather_rgb(self) -> i32 {
        match self {
            Self::Red => 0xE53935,
            Self::Blue => 0x2962FF,
            Self::Green => 0x43A047,
            Self::Yellow => 0xFDD835,
            Self::Aqua => 0x00BCD4,
            Self::White => 0xF5F5F5,
            Self::Pink => 0xF06292,
            Self::Gray => 0x757575,
        }
    }

    /// Parses a team color case-insensitively (supports both English and Chinese names).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "red" | "红" | "红队" => Some(Self::Red),
            "blue" | "蓝" | "蓝队" => Some(Self::Blue),
            "green" | "绿" | "绿队" => Some(Self::Green),
            "yellow" | "黄" | "黄队" => Some(Self::Yellow),
            "aqua" | "cyan" | "青" | "青队" => Some(Self::Aqua),
            "white" | "白" | "白队" => Some(Self::White),
            "pink" | "magenta" | "light_purple" | "粉" | "粉队" => Some(Self::Pink),
            "gray" | "grey" | "silver" | "灰" | "灰队" => Some(Self::Gray),
            _ => None,
        }
    }
}

/// Shop purchase currency resources.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Currency {
    Iron,
    Gold,
    Diamond,
    Emerald,
}

impl Currency {
    /// Minecraft 1.8.9 item ID for this currency ingot/gem.
    pub const fn item_id(self) -> i16 {
        match self {
            Self::Iron => 265,
            Self::Gold => 266,
            Self::Diamond => 264,
            Self::Emerald => 388,
        }
    }

    /// Human-readable display name (Simplified Chinese).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Iron => "铁锭",
            Self::Gold => "金锭",
            Self::Diamond => "钻石",
            Self::Emerald => "绿宝石",
        }
    }

    /// Localized display name (`Zh` or `En`).
    pub const fn localized_display_name(self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.display_name(),
            ServerLanguage::En => match self {
                Self::Iron => "Iron",
                Self::Gold => "Gold",
                Self::Diamond => "Diamond",
                Self::Emerald => "Emerald",
            },
        }
    }

    /// Corresponding [`ChatColor`].
    pub const fn chat_color(self) -> ChatColor {
        match self {
            Self::Iron => ChatColor::White,
            Self::Gold => ChatColor::Gold,
            Self::Diamond => ChatColor::Aqua,
            Self::Emerald => ChatColor::DarkGreen,
        }
    }

    /// Legacy `§` color prefix code for this currency.
    pub const fn color_code(self) -> &'static str {
        match self {
            Self::Iron => "§f",
            Self::Gold => "§6",
            Self::Diamond => "§b",
            Self::Emerald => "§2",
        }
    }
}

/// Resource generator categories in a BedWars arena.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeneratorType {
    TeamIron,
    TeamGold,
    TeamEmerald,
    Diamond,
    Emerald,
}

/// Base intrusion trap types queued in FIFO order by a team.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrapType {
    ItsATrap,
    CounterOffensive,
    Alarm,
    MinerFatigue,
    Custom(String),
}

impl TrapType {
    /// Human-readable trap title (Simplified Chinese).
    pub fn display_name(&self) -> &str {
        match self {
            Self::ItsATrap => "这是个陷阱！",
            Self::CounterOffensive => "反攻陷阱",
            Self::Alarm => "警报陷阱",
            Self::MinerFatigue => "挖掘疲劳陷阱",
            Self::Custom(name) => name.as_str(),
        }
    }

    /// Localized trap title (`Zh` or `En`).
    pub fn localized_display_name(&self, lang: ServerLanguage) -> &str {
        match lang {
            ServerLanguage::Zh => self.display_name(),
            ServerLanguage::En => match self {
                Self::ItsATrap => "It's a trap!",
                Self::CounterOffensive => "Counter-Offensive Trap",
                Self::Alarm => "Alarm Trap",
                Self::MinerFatigue => "Miner Fatigue Trap",
                Self::Custom(name) => name.as_str(),
            },
        }
    }
}

/// Built-in special tactical items supported by the BedWars engine.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecialItemKind {
    Fireball,
    AutoTnt,
    BridgeEgg,
    PopupTower,
    Bedbug,
    DreamDefender,
    InvisibilityPotion,
    SpeedPotion,
    JumpPotion,
    MagicMilk,
    Sponge,
    GoldenApple,
    EnderPearl,
    WaterBucket,
    Custom,
}

/// Timed arena progression phases.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GamePhase {
    #[default]
    Initial,
    DiamondII,
    EmeraldII,
    DiamondIII,
    EmeraldIII,
    BedDestruction,
    SuddenDeath,
    GameEnd,
}

impl GamePhase {
    /// Human-readable scoreboard label for the current active phase (Simplified Chinese).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Initial => "初始阶段",
            Self::DiamondII => "钻石生成点 II 级",
            Self::EmeraldII => "绿宝石生成点 II 级",
            Self::DiamondIII => "钻石生成点 III 级",
            Self::EmeraldIII => "绿宝石生成点 III 级",
            Self::BedDestruction => "全图床自毁",
            Self::SuddenDeath => "绝杀时刻",
            Self::GameEnd => "游戏结束",
        }
    }

    /// Localized label for the current active phase (`Zh` or `En`).
    pub const fn localized_display_name(self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.display_name(),
            ServerLanguage::En => match self {
                Self::Initial => "Initial",
                Self::DiamondII => "Diamond II",
                Self::EmeraldII => "Emerald II",
                Self::DiamondIII => "Diamond III",
                Self::EmeraldIII => "Emerald III",
                Self::BedDestruction => "Bed Destruction",
                Self::SuddenDeath => "Sudden Death",
                Self::GameEnd => "Game Over",
            },
        }
    }

    /// Human-readable scoreboard label for the upcoming timed phase event (Simplified Chinese).
    pub const fn next_event_name(&self) -> &'static str {
        match self {
            Self::Initial => "钻石生成点 II 级",
            Self::DiamondII => "绿宝石生成点 II 级",
            Self::EmeraldII => "钻石生成点 III 级",
            Self::DiamondIII => "绿宝石生成点 III 级",
            Self::EmeraldIII => "全图床自毁",
            Self::BedDestruction => "绝杀时刻",
            Self::SuddenDeath | Self::GameEnd => "游戏结束",
        }
    }

    /// Localized scoreboard label for the upcoming timed phase event (`Zh` or `En`).
    pub const fn localized_next_event_name(&self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.next_event_name(),
            ServerLanguage::En => match self {
                Self::Initial => "Diamond II",
                Self::DiamondII => "Emerald II",
                Self::EmeraldII => "Diamond III",
                Self::DiamondIII => "Emerald III",
                Self::EmeraldIII => "Bed Destruction",
                Self::BedDestruction => "Sudden Death",
                Self::SuddenDeath | Self::GameEnd => "Game Over",
            },
        }
    }
}

/// Cause of player death within a BedWars match.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KillCause {
    Melee,
    Void,
    Projectile,
    Explosion,
    Fire,
    Fall,
    Mob,
    Disconnect,
    Custom,
}

impl KillCause {
    /// Human-readable display label for this kill cause (Simplified Chinese).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Melee => "近战击杀",
            Self::Void => "坠入虚空",
            Self::Projectile => "箭矢射杀",
            Self::Explosion => "TNT 炸死",
            Self::Fire => "火球炸死",
            Self::Fall => "摔落致死",
            Self::Mob => "生物击杀",
            Self::Disconnect | Self::Custom => "其他",
        }
    }

    /// Localized display label for this kill cause (`Zh` or `En`).
    pub const fn localized_display_name(self, lang: ServerLanguage) -> &'static str {
        match lang {
            ServerLanguage::Zh => self.display_name(),
            ServerLanguage::En => match self {
                Self::Melee => "Melee",
                Self::Void => "Void",
                Self::Projectile => "Bow",
                Self::Explosion => "TNT",
                Self::Fire => "Fireball",
                Self::Fall => "Fall",
                Self::Mob => "Mob",
                Self::Disconnect | Self::Custom => "Other",
            },
        }
    }
}

/// Integer block coordinate block in arena TOML configs.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Vec3Config {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Vec3Config {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    pub const fn to_block_pos(self) -> BlockPos {
        BlockPos::new(self.x, self.y, self.z)
    }

    pub const fn from_block_pos(pos: BlockPos) -> Self {
        Self {
            x: pos.x,
            y: pos.y,
            z: pos.z,
        }
    }
}

/// Floating-point entity spawn/NPC location in arena TOML configs.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LocConfig {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
}

impl LocConfig {
    pub const fn new(x: f64, y: f64, z: f64, yaw: f32, pitch: f32) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch,
        }
    }

    pub const fn to_location(self) -> Location {
        Location::new(self.x, self.y, self.z, self.yaw, self.pitch, true)
    }

    pub const fn from_location(loc: Location) -> Self {
        Self {
            x: loc.x,
            y: loc.y,
            z: loc.z,
            yaw: loc.yaw,
            pitch: loc.pitch,
        }
    }
}

/// Per-team coordinates within an [`ArenaConfig`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TeamArenaConfig {
    pub color: TeamColor,
    pub spawn: LocConfig,
    pub bed_foot: Vec3Config,
    pub bed_head: Vec3Config,
    pub forge: LocConfig,
    pub shop_npc: LocConfig,
    pub upgrade_npc: LocConfig,
}

/// Diamond or Emerald generator point coordinate in an [`ArenaConfig`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeneratorPointConfig {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub tier_override: Option<u8>,
}

impl GeneratorPointConfig {
    pub const fn to_location(&self) -> Location {
        Location::new(self.x, self.y, self.z, 0.0, 0.0, true)
    }
}

fn default_min_players() -> usize {
    2
}

fn default_void_y() -> f64 {
    35.0
}

fn default_true() -> bool {
    true
}

/// Complete declarative configuration for a single BedWars arena loaded from TOML.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ArenaConfig {
    pub id: ArenaId,
    #[serde(alias = "name")]
    pub display_name: String,
    pub mode: BedwarsMode,
    #[serde(default = "default_min_players")]
    pub min_players: usize,
    pub max_players: usize,
    pub team_size: usize,
    pub world_name: String,
    pub world_dir: String,
    pub waiting_lobby: LocConfig,
    pub spectator_spawn: Option<LocConfig>,
    pub bounds_min: Vec3Config,
    pub bounds_max: Vec3Config,
    #[serde(default = "default_void_y")]
    pub void_y: f64,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub teams: Vec<TeamArenaConfig>,
    pub diamond_generators: Vec<GeneratorPointConfig>,
    pub emerald_generators: Vec<GeneratorPointConfig>,
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3000..=0x303F | 0xFF00..=0xFFEF
        )
    })
}

fn title_case_id(id: &str) -> String {
    id.split(['_', '-'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(chars.as_str());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Extracts a clean English arena name from a bilingual `display_name` (such as
/// `"空岛遗迹 (Acropolis)"` -> `"Acropolis"` or `"极速起床 · 赛道 (Speedway Rush)"` ->
/// `"Speedway Rush"`), falling back to a title-cased `id` if no ASCII parenthesized name exists.
pub fn extract_english_arena_name(id: &str, display_name: &str) -> String {
    let trimmed = display_name.trim();
    if let Some(end) = trimmed.rfind(')') {
        if let Some(start) = trimmed[..end].rfind('(') {
            let inner = trimmed[start + 1..end].trim();
            if !inner.is_empty() && !contains_cjk(inner) {
                return inner.to_string();
            }
        }
    }
    if !trimmed.is_empty() && !contains_cjk(trimmed) {
        return trimmed.to_string();
    }
    let titled = title_case_id(id);
    if titled.is_empty() {
        id.to_string()
    } else {
        titled
    }
}

impl ArenaConfig {
    /// Returns the arena's display name localized for `lang`.
    ///
    /// In [`ServerLanguage::En`], extracts the English name from bilingual titles such as
    /// `"空岛遗迹 (Acropolis)"` -> `"Acropolis"`, falling back to title-cased `self.id`.
    pub fn localized_display_name(&self, lang: ServerLanguage) -> String {
        match lang {
            ServerLanguage::Zh => self.display_name.clone(),
            ServerLanguage::En => extract_english_arena_name(&self.id, &self.display_name),
        }
    }
}

impl Default for ArenaConfig {
    fn default() -> Self {
        Self {
            id: "default".to_string(),
            display_name: "默认竞技场".to_string(),
            mode: BedwarsMode::Solo,
            min_players: 2,
            max_players: 8,
            team_size: 1,
            world_name: "arena_default".to_string(),
            world_dir: "maps/arenas/default".to_string(),
            waiting_lobby: LocConfig::new(0.5, 115.0, 0.5, 0.0, 0.0),
            spectator_spawn: None,
            bounds_min: Vec3Config::new(-120, 0, -120),
            bounds_max: Vec3Config::new(120, 255, 120),
            void_y: 35.0,
            enabled: true,
            teams: Vec::new(),
            diamond_generators: Vec::new(),
            emerald_generators: Vec::new(),
        }
    }
}

/// Elapsed match timestamps (in seconds) when each phase triggers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PhaseScheduleConfig {
    pub diamond_ii_secs: u64,
    pub emerald_ii_secs: u64,
    pub diamond_iii_secs: u64,
    pub emerald_iii_secs: u64,
    pub bed_destruction_secs: u64,
    pub sudden_death_secs: u64,
    pub game_over_secs: u64,
}

impl Default for PhaseScheduleConfig {
    fn default() -> Self {
        Self {
            diamond_ii_secs: 360,
            emerald_ii_secs: 720,
            diamond_iii_secs: 1080,
            emerald_iii_secs: 1440,
            bed_destruction_secs: 1800,
            sudden_death_secs: 2100,
            game_over_secs: 2400,
        }
    }
}

/// Coin and XP rewards awarded during and at the end of a BedWars match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RewardsConfig {
    pub win_coins: u64,
    pub kill_coins: u64,
    pub final_kill_coins: u64,
    pub bed_break_coins: u64,
    pub win_xp: u64,
    pub kill_xp: u64,
    pub final_kill_xp: u64,
    pub bed_break_xp: u64,
    #[serde(alias = "play_xp")]
    pub participation_xp: u64,
}

impl Default for RewardsConfig {
    fn default() -> Self {
        Self {
            win_coins: 100,
            kill_coins: 10,
            final_kill_coins: 25,
            bed_break_coins: 50,
            win_xp: 250,
            kill_xp: 15,
            final_kill_xp: 40,
            bed_break_xp: 75,
            participation_xp: 25,
        }
    }
}

/// Custom per-team forge spawn intervals, batch amounts, and caps (used by addons such as Rush mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeRatesOverride {
    pub iron_ticks: u64,
    pub iron_amount: i8,
    pub iron_cap: i8,
    pub gold_ticks: u64,
    pub gold_amount: i8,
    pub gold_cap: i8,
    pub emerald_ticks: Option<u64>,
    pub emerald_amount: i8,
    pub emerald_cap: i8,
}

/// Global BedWars plugin configuration loaded from `config/bedwars/bedwars.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BedwarsGlobalConfig {
    pub lobby_world: String,
    pub stats_file: String,
    pub arenas_dir: String,
    pub countdown_seconds: u64,
    pub fast_countdown_seconds: u64,
    pub respawn_seconds: u64,
    pub reconnect_grace_seconds: u64,
    pub kill_credit_seconds: u64,
    pub void_kill_y: f64,
    pub phase_schedule: PhaseScheduleConfig,
    pub rewards: RewardsConfig,
}

impl Default for BedwarsGlobalConfig {
    fn default() -> Self {
        Self {
            lobby_world: "bw_lobby".to_string(),
            stats_file: "data/bedwars_stats.json".to_string(),
            arenas_dir: "config/bedwars/arenas".to_string(),
            countdown_seconds: 20,
            fast_countdown_seconds: 5,
            respawn_seconds: 5,
            reconnect_grace_seconds: 120,
            kill_credit_seconds: 10,
            void_kill_y: 35.0,
            phase_schedule: PhaseScheduleConfig::default(),
            rewards: RewardsConfig::default(),
        }
    }
}
