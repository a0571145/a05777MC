//! Server configuration structs, TOML loading/creation, `server.properties` import,
//! and BungeeCord CIDR trusted proxy matching.

use crate::game::{Difficulty, GameMode};
use crate::i18n::ServerLanguage;
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::net::IpAddr;
use std::path::Path;

/// Default Simplified Chinese server MOTD.
pub const DEFAULT_MOTD_ZH: &str = "§a§la05777MC §7| §f全版本起床战争服务器 §e(1.8.9 - 26.4.1+)";

/// Default English server MOTD.
pub const DEFAULT_MOTD_EN: &str =
    "§a§la05777MC §7| §fMulti-Version BedWars Server §e(1.8.9 - 26.4.1+)";

/// Errors returned while loading or saving [`ServerConfig`].
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to parse TOML config: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("failed to serialize TOML config: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

/// Top-level a05777MC server configuration.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    /// Active server localization language (`"zh"` or `"en"`).
    #[serde(default)]
    pub language: ServerLanguage,
    pub network: NetworkConfig,
    pub bungeecord: BungeeCordConfig,
    pub world: WorldConfig,
    pub plugins: PluginConfig,
    pub performance: PerformanceConfig,
    #[serde(default)]
    pub multiversion: MultiVersionConfig,
    #[serde(default)]
    pub anticheat: AnticheatConfig,
}

impl ServerConfig {
    /// Creates a default [`ServerConfig`] pre-configured for the given [`ServerLanguage`].
    pub fn default_for_language(lang: ServerLanguage) -> Self {
        let mut cfg = Self {
            language: lang,
            ..Self::default()
        };
        if lang.is_en() {
            cfg.network.motd = DEFAULT_MOTD_EN.to_string();
        }
        cfg
    }
    /// Loads configuration from `path`, or writes and returns `ServerConfig::default()` if the file
    /// does not yet exist.
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        if path.exists() {
            let contents = fs::read_to_string(path)?;
            Self::from_toml_str(&contents)
        } else {
            let default = Self::default();
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    fs::create_dir_all(parent)?;
                }
            }
            let rendered = default.to_toml_string()?;
            fs::write(path, rendered)?;
            Ok(default)
        }
    }

    /// Parses a [`ServerConfig`] from a TOML string, filling omitted fields with defaults.
    pub fn from_toml_str(s: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(s)?)
    }

    /// Serializes this [`ServerConfig`] into a pretty-printed TOML string.
    pub fn to_toml_string(&self) -> Result<String, ConfigError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Imports settings from a vanilla Minecraft `server.properties` string, falling back to
    /// [`ServerConfig::default()`] for any unrecognized or unparseable keys.
    pub fn from_server_properties_str(s: &str) -> Self {
        let mut cfg = Self::default();
        let mut server_ip = String::from("0.0.0.0");
        let mut server_port: u16 = 25565;
        let mut motd_overridden = false;

        for raw_line in s.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('!') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();

            match key {
                "language" => {
                    if let Some(lang) = ServerLanguage::parse_str(val) {
                        cfg.language = lang;
                    }
                }
                "server-ip" => {
                    if !val.is_empty() {
                        server_ip = val.to_string();
                    }
                }
                "server-port" => {
                    if let Ok(port) = val.parse::<u16>() {
                        server_port = port;
                    }
                }
                "max-players" => {
                    if let Ok(n) = val.parse::<u32>() {
                        cfg.network.max_players = n;
                    }
                }
                "motd" => {
                    cfg.network.motd = val.to_string();
                    motd_overridden = true;
                }
                "online-mode" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.network.online_mode = b;
                    }
                }
                "prevent-proxy-connections" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.network.prevent_proxy_connections = b;
                    }
                }
                "network-compression-threshold" => {
                    if let Ok(t) = val.parse::<i32>() {
                        cfg.network.compression_threshold = t;
                    }
                }
                "level-name" => {
                    if !val.is_empty() {
                        cfg.world.level_name = val.to_string();
                    }
                }
                "level-type" => {
                    if !val.is_empty() {
                        cfg.world.level_type = val.to_ascii_lowercase();
                    }
                }
                "level-seed" => {
                    if let Ok(seed) = val.parse::<i64>() {
                        cfg.world.seed = seed;
                    }
                }
                "gamemode" => {
                    if let Some(gm) = GameMode::from_str_name(val) {
                        cfg.world.gamemode = gm;
                    }
                }
                "difficulty" => {
                    if let Some(diff) = Difficulty::from_str_name(val) {
                        cfg.world.difficulty = diff;
                    }
                }
                "view-distance" => {
                    if let Ok(vd) = val.parse::<u8>() {
                        cfg.world.view_distance = vd;
                    }
                }
                "pvp" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.world.pvp = b;
                    }
                }
                "hardcore" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.world.hardcore = b;
                    }
                }
                "generate-structures" => {
                    if let Ok(b) = val.parse::<bool>() {
                        cfg.world.generate_structures = b;
                    }
                }
                _ => {}
            }
        }

        cfg.network.bind_address = if server_ip.contains(':') && !server_ip.starts_with('[') {
            format!("[{server_ip}]:{server_port}")
        } else {
            format!("{server_ip}:{server_port}")
        };

        if cfg.language.is_en() && !motd_overridden {
            cfg.network.motd = DEFAULT_MOTD_EN.to_string();
        }

        cfg
    }

    /// Validates configuration invariants (trusted proxy CIDR/IP syntax, tick rate,
    /// protocol version range, world view distance, and anticheat thresholds).
    pub fn validate(&self) -> Result<(), String> {
        if self.network.bind_address.trim().is_empty() {
            return Err("network.bind_address must not be empty".to_string());
        }
        if self.network.handshake_timeout_secs == 0 {
            return Err("network.handshake_timeout_secs must be greater than 0".to_string());
        }
        if let Some(url) = &self.network.session_server_url {
            let trimmed = url.trim();
            if trimmed.is_empty()
                || (!trimmed.starts_with("https://") && !trimmed.starts_with("http://"))
            {
                return Err(format!(
                    "network.session_server_url must start with http:// or https://: '{url}'"
                ));
            }
        }
        for entry in &self.bungeecord.trusted_proxies {
            let trimmed = entry.trim();
            if trimmed.is_empty()
                || (trimmed.parse::<IpNet>().is_err() && trimmed.parse::<IpAddr>().is_err())
            {
                return Err(format!(
                    "invalid bungeecord.trusted_proxies entry (expected IP or CIDR): '{entry}'"
                ));
            }
        }
        if self.world.level_name.trim().is_empty() {
            return Err("world.level_name must not be empty".to_string());
        }
        if self.world.view_distance == 0 || self.world.view_distance > 32 {
            return Err(format!(
                "world.view_distance ({}) must be in 1..=32",
                self.world.view_distance
            ));
        }
        if self.performance.tps == 0 {
            return Err("performance.tps must be greater than 0".to_string());
        }
        if self.performance.chunk_load_threads > 64 {
            return Err(format!(
                "performance.chunk_load_threads ({}) must be in 0..=64",
                self.performance.chunk_load_threads
            ));
        }
        if !self.performance.entity_activation_range.is_finite()
            || self.performance.entity_activation_range <= 0.0
        {
            return Err(format!(
                "performance.entity_activation_range ({}) must be finite and > 0",
                self.performance.entity_activation_range
            ));
        }
        if self.multiversion.min_protocol <= 0 {
            return Err(format!(
                "multiversion.min_protocol ({}) must be > 0",
                self.multiversion.min_protocol
            ));
        }
        if self.multiversion.min_protocol > self.multiversion.max_protocol {
            return Err(format!(
                "multiversion.min_protocol ({}) must be <= max_protocol ({})",
                self.multiversion.min_protocol, self.multiversion.max_protocol
            ));
        }
        if !self.anticheat.vl_decay_amount.is_finite() || self.anticheat.vl_decay_amount < 0.0 {
            return Err(format!(
                "anticheat.vl_decay_amount ({}) must be finite and >= 0",
                self.anticheat.vl_decay_amount
            ));
        }
        for (name, check) in &self.anticheat.checks {
            if !check.max_vl.is_finite() || check.max_vl <= 0.0 {
                return Err(format!(
                    "anticheat.checks.{name}.max_vl ({}) must be finite and > 0",
                    check.max_vl
                ));
            }
            if !check.setback_vl.is_finite() || check.setback_vl < 0.0 {
                return Err(format!(
                    "anticheat.checks.{name}.setback_vl ({}) must be finite and >= 0",
                    check.setback_vl
                ));
            }
        }
        Ok(())
    }
}

fn default_handshake_timeout_secs() -> u64 {
    5
}

fn default_max_unauthenticated_conns_per_ip() -> usize {
    8
}

fn default_max_play_packets_per_sec() -> u32 {
    300
}

/// Network listener and protocol settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkConfig {
    pub bind_address: String,
    pub max_players: u32,
    pub motd: String,
    pub online_mode: bool,
    pub prevent_proxy_connections: bool,
    pub session_server_url: Option<String>,
    pub compression_threshold: i32,
    pub favicon_path: Option<String>,
    pub read_timeout_secs: u64,
    #[serde(default = "default_handshake_timeout_secs")]
    pub handshake_timeout_secs: u64,
    #[serde(default = "default_max_unauthenticated_conns_per_ip")]
    pub max_unauthenticated_conns_per_ip: usize,
    #[serde(default = "default_max_play_packets_per_sec")]
    pub max_play_packets_per_sec: u32,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            bind_address: "0.0.0.0:25565".to_string(),
            max_players: 100,
            motd: DEFAULT_MOTD_ZH.to_string(),
            online_mode: true,
            prevent_proxy_connections: false,
            session_server_url: None,
            compression_threshold: 256,
            favicon_path: None,
            read_timeout_secs: 30,
            handshake_timeout_secs: default_handshake_timeout_secs(),
            max_unauthenticated_conns_per_ip: default_max_unauthenticated_conns_per_ip(),
            max_play_packets_per_sec: default_max_play_packets_per_sec(),
        }
    }
}

/// BungeeCord / Waterfall IP forwarding settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BungeeCordConfig {
    pub enabled: bool,
    pub trusted_proxies: Vec<String>,
    pub forward_forge_fml: bool,
}

impl Default for BungeeCordConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            trusted_proxies: vec!["127.0.0.1/32".to_string(), "::1/128".to_string()],
            forward_forge_fml: false,
        }
    }
}

fn canonicalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_canonical(),
        v4 => v4,
    }
}

impl BungeeCordConfig {
    /// Returns `true` if `ip` matches any CIDR range (or bare IP) listed in `trusted_proxies`.
    ///
    /// Handles IPv4/IPv6 dual-stack symmetry in both directions:
    /// - IPv4-mapped IPv6 peer (`::ffff:x.x.x.x`) matches IPv4 CIDRs and bare IPv4 entries.
    /// - IPv4 peer (`x.x.x.x`) matches IPv4-mapped IPv6 CIDRs (e.g. `::ffff:127.0.0.1/128`).
    pub fn is_trusted_proxy(&self, ip: IpAddr) -> bool {
        let canonical_ip = canonicalize_ip(ip);
        let mapped_v6 = match canonical_ip {
            IpAddr::V4(v4) => Some(IpAddr::V6(v4.to_ipv6_mapped())),
            IpAddr::V6(_) => None,
        };
        self.trusted_proxies.iter().any(|entry| {
            let trimmed = entry.trim();
            if let Ok(net) = trimmed.parse::<IpNet>() {
                net.contains(&ip)
                    || net.contains(&canonical_ip)
                    || mapped_v6.is_some_and(|m| net.contains(&m))
            } else if let Ok(addr) = trimmed.parse::<IpAddr>() {
                let canonical_addr = canonicalize_ip(addr);
                IpNet::from(addr).contains(&ip)
                    || IpNet::from(canonical_addr).contains(&canonical_ip)
                    || mapped_v6.is_some_and(|m| IpNet::from(addr).contains(&m))
            } else {
                false
            }
        })
    }
}

fn default_maps_dir() -> String {
    "maps".to_string()
}

/// World generation, spawn, and gameplay settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorldConfig {
    pub level_name: String,
    pub level_type: String,
    pub seed: i64,
    pub gamemode: GameMode,
    pub difficulty: Difficulty,
    pub view_distance: u8,
    pub spawn_x: i32,
    pub spawn_y: i32,
    pub spawn_z: i32,
    pub pvp: bool,
    pub hardcore: bool,
    pub generate_structures: bool,
    pub auto_save_interval_secs: u64,
    #[serde(default)]
    pub lobby_world: Option<String>,
    #[serde(default = "default_maps_dir")]
    pub maps_dir: String,
}

impl Default for WorldConfig {
    fn default() -> Self {
        Self {
            level_name: "world".to_string(),
            level_type: "flat".to_string(),
            seed: 0,
            gamemode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            view_distance: 10,
            spawn_x: 0,
            spawn_y: 64,
            spawn_z: 0,
            pvp: true,
            hardcore: false,
            generate_structures: false,
            auto_save_interval_secs: 300,
            lobby_world: None,
            maps_dir: default_maps_dir(),
        }
    }
}

/// Dynamic plugin loader settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginConfig {
    pub enabled: bool,
    pub directory: String,
    pub load_order: Vec<String>,
    #[serde(default)]
    pub example_plugin: bool,
}

impl Default for PluginConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: "plugins".to_string(),
            load_order: Vec::new(),
            example_plugin: false,
        }
    }
}

/// Tick loop, threading, and chunk streaming performance tuning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PerformanceConfig {
    pub tps: u32,
    pub worker_threads: usize,
    pub chunk_load_threads: usize,
    pub max_chunks_per_tick: usize,
    pub entity_activation_range: f64,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            tps: 20,
            worker_threads: 0,
            chunk_load_threads: 2,
            max_chunks_per_tick: 8,
            entity_activation_range: 32.0,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_min_protocol() -> i32 {
    47
}

fn default_max_protocol() -> i32 {
    779
}

/// Multi-version protocol translation settings (1.8.9 through 26.4.1+).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MultiVersionConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_min_protocol")]
    pub min_protocol: i32,
    #[serde(default = "default_max_protocol")]
    pub max_protocol: i32,
    #[serde(default = "default_true")]
    pub allow_future_protocols: bool,
    #[serde(default = "default_true")]
    pub legacy_pvp_1_8: bool,
}

impl Default for MultiVersionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_protocol: 47,
            max_protocol: 779,
            allow_future_protocols: true,
            legacy_pvp_1_8: true,
        }
    }
}

/// Per-check configuration for the core anticheat engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnticheatCheckConfig {
    pub enabled: bool,
    pub max_vl: f64,
    pub setback_vl: f64,
    pub punish_action: String,
}

impl Default for AnticheatCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_vl: 15.0,
            setback_vl: 3.0,
            punish_action: "setback".to_string(),
        }
    }
}

impl AnticheatCheckConfig {
    /// Creates a new [`AnticheatCheckConfig`].
    pub fn new(
        enabled: bool,
        max_vl: f64,
        setback_vl: f64,
        punish_action: impl Into<String>,
    ) -> Self {
        Self {
            enabled,
            max_vl,
            setback_vl,
            punish_action: punish_action.into(),
        }
    }
}

/// Returns the default per-check configuration map for all 14 built-in checks.
pub fn default_anticheat_checks() -> BTreeMap<String, AnticheatCheckConfig> {
    let mut map = BTreeMap::new();
    map.insert("fly".to_string(), AnticheatCheckConfig::new(true, 25.0, 5.0, "kick"));
    map.insert("speed".to_string(), AnticheatCheckConfig::new(true, 24.0, 6.0, "setback"));
    map.insert("nofall".to_string(), AnticheatCheckConfig::new(true, 20.0, 5.0, "setback"));
    map.insert("phase".to_string(), AnticheatCheckConfig::new(true, 12.0, 2.0, "setback"));
    map.insert("timer".to_string(), AnticheatCheckConfig::new(true, 18.0, 6.0, "setback"));
    map.insert("step".to_string(), AnticheatCheckConfig::new(true, 15.0, 2.0, "setback"));
    map.insert("velocity".to_string(), AnticheatCheckConfig::new(true, 15.0, 5.0, "kick"));
    map.insert("reach".to_string(), AnticheatCheckConfig::new(true, 12.0, 3.0, "cancel"));
    map.insert("killaura".to_string(), AnticheatCheckConfig::new(true, 15.0, 3.0, "kick"));
    map.insert("autoclicker".to_string(), AnticheatCheckConfig::new(true, 20.0, 6.0, "cancel"));
    map.insert("scaffold".to_string(), AnticheatCheckConfig::new(true, 15.0, 4.0, "cancel"));
    map.insert("fastbreak".to_string(), AnticheatCheckConfig::new(true, 12.0, 2.0, "cancel"));
    map.insert("bedfucker".to_string(), AnticheatCheckConfig::new(true, 10.0, 1.0, "kick"));
    map.insert("badpackets".to_string(), AnticheatCheckConfig::new(true, 5.0, 1.0, "kick"));
    map
}

fn default_alert_permission() -> String {
    "a05777mc.anticheat.alerts".to_string()
}

fn default_bypass_permission() -> String {
    "a05777mc.anticheat.bypass".to_string()
}

fn default_vl_decay_interval_secs() -> u64 {
    15
}

fn default_vl_decay_amount() -> f64 {
    1.5
}

fn default_lag_compensation_ms() -> u64 {
    500
}

fn default_max_ping_for_strict_checks_ms() -> u32 {
    250
}

/// Core-layer anticheat engine configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnticheatConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_alert_permission")]
    pub alert_permission: String,
    #[serde(default = "default_bypass_permission")]
    pub bypass_permission: String,
    #[serde(default = "default_vl_decay_interval_secs")]
    pub vl_decay_interval_secs: u64,
    #[serde(default = "default_vl_decay_amount")]
    pub vl_decay_amount: f64,
    #[serde(default = "default_lag_compensation_ms")]
    pub lag_compensation_ms: u64,
    #[serde(default = "default_max_ping_for_strict_checks_ms")]
    pub max_ping_for_strict_checks_ms: u32,
    #[serde(default = "default_true")]
    pub auto_kick_enabled: bool,
    /// When enabled, spoofs enemy players' entity metadata (health -> 20.0 while alive,
    /// absorption -> 0.0) and equipment (durability -> 0, stack count -> 1, exact enchant
    /// levels replaced by a dummy glint) while preserving self, teammates, mobs, and
    /// dyed team leather armor colors. Defaults to `false`.
    #[serde(default)]
    pub hide_enemy_health_and_enchants: bool,
    #[serde(default)]
    pub disabled_worlds: Vec<String>,
    #[serde(default = "default_anticheat_checks")]
    pub checks: BTreeMap<String, AnticheatCheckConfig>,
}

impl Default for AnticheatConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            alert_permission: default_alert_permission(),
            bypass_permission: default_bypass_permission(),
            vl_decay_interval_secs: default_vl_decay_interval_secs(),
            vl_decay_amount: default_vl_decay_amount(),
            lag_compensation_ms: default_lag_compensation_ms(),
            max_ping_for_strict_checks_ms: default_max_ping_for_strict_checks_ms(),
            auto_kick_enabled: true,
            hide_enemy_health_and_enchants: false,
            disabled_worlds: Vec::new(),
            checks: default_anticheat_checks(),
        }
    }
}

impl AnticheatConfig {
    /// Looks up a check configuration by canonical name (case-insensitive), falling back
    /// to the built-in default for that check if omitted in TOML.
    pub fn check_config(&self, name: &str) -> AnticheatCheckConfig {
        let lower = name.to_ascii_lowercase();
        if let Some(cfg) = self.checks.get(&lower) {
            return cfg.clone();
        }
        for (k, v) in &self.checks {
            if k.eq_ignore_ascii_case(&lower) {
                return v.clone();
            }
        }
        default_anticheat_checks()
            .get(&lower)
            .cloned()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn toml_round_trip_and_partial_defaults() {
        let partial = r#"
[network]
bind_address = "127.0.0.1:25577"
online_mode = false

[world]
gamemode = "creative"
"#;
        let cfg = ServerConfig::from_toml_str(partial).unwrap();
        assert_eq!(cfg.network.bind_address, "127.0.0.1:25577");
        assert!(!cfg.network.online_mode);
        assert_eq!(cfg.network.max_players, 100);
        assert_eq!(cfg.world.gamemode, GameMode::Creative);
        assert_eq!(cfg.performance.tps, 20);

        let serialized = cfg.to_toml_string().unwrap();
        let reparsed = ServerConfig::from_toml_str(&serialized).unwrap();
        assert_eq!(reparsed, cfg);
    }

    #[test]
    fn load_or_create_creates_file_then_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("server.toml");
        assert!(!path.exists());

        let created = ServerConfig::load_or_create(&path).unwrap();
        assert!(path.exists());
        assert_eq!(created, ServerConfig::default());

        let loaded = ServerConfig::load_or_create(&path).unwrap();
        assert_eq!(loaded, created);
    }

    #[test]
    fn server_properties_import() {
        let props = r#"
# Minecraft server properties
server-ip=127.0.0.1
server-port=25566
max-players=42
motd=Imported World
online-mode=false
network-compression-threshold=512
level-name=survival_world
level-type=DEFAULT
level-seed=123456789
gamemode=1
difficulty=3
view-distance=12
pvp=false
hardcore=true
generate-structures=true
"#;
        let cfg = ServerConfig::from_server_properties_str(props);
        assert_eq!(cfg.network.bind_address, "127.0.0.1:25566");
        assert_eq!(cfg.network.max_players, 42);
        assert_eq!(cfg.network.motd, "Imported World");
        assert!(!cfg.network.online_mode);
        assert_eq!(cfg.network.compression_threshold, 512);
        assert_eq!(cfg.world.level_name, "survival_world");
        assert_eq!(cfg.world.level_type, "default");
        assert_eq!(cfg.world.seed, 123456789);
        assert_eq!(cfg.world.gamemode, GameMode::Creative);
        assert_eq!(cfg.world.difficulty, Difficulty::Hard);
        assert_eq!(cfg.world.view_distance, 12);
        assert!(!cfg.world.pvp);
        assert!(cfg.world.hardcore);
        assert!(cfg.world.generate_structures);
    }

    #[test]
    fn bungeecord_cidr_matching() {
        let cfg = BungeeCordConfig {
            enabled: true,
            trusted_proxies: vec![
                "127.0.0.1/32".to_string(),
                "10.0.0.0/8".to_string(),
                "192.168.1.50".to_string(),
                "fd00::/8".to_string(),
            ],
            forward_forge_fml: false,
        };

        assert!(cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(10, 42, 0, 7))));
        assert!(cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50))));
        assert!(!cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 51))));
        assert!(!cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
        assert!(cfg.is_trusted_proxy(IpAddr::V6("fd12:3456::1".parse::<Ipv6Addr>().unwrap())));
        assert!(!cfg.is_trusted_proxy(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert!(cfg.is_trusted_proxy(IpAddr::V6("::ffff:127.0.0.1".parse::<Ipv6Addr>().unwrap())));
        assert!(cfg.is_trusted_proxy(IpAddr::V6("::ffff:10.42.0.7".parse::<Ipv6Addr>().unwrap())));
        assert!(cfg.is_trusted_proxy(IpAddr::V6("::ffff:192.168.1.50".parse::<Ipv6Addr>().unwrap())));
        assert!(!cfg.is_trusted_proxy(IpAddr::V6("::ffff:8.8.8.8".parse::<Ipv6Addr>().unwrap())));
    }

    #[test]
    fn example_toml_parses_to_default() {
        let example = include_str!("../../../server.toml.example");
        let parsed = ServerConfig::from_toml_str(example).unwrap();
        assert_eq!(parsed, ServerConfig::default());
    }

    #[test]
    fn default_for_language_and_server_en_toml() {
        let zh_cfg = ServerConfig::default_for_language(ServerLanguage::Zh);
        assert_eq!(zh_cfg.language, ServerLanguage::Zh);
        assert_eq!(zh_cfg.network.motd, DEFAULT_MOTD_ZH);

        let en_cfg = ServerConfig::default_for_language(ServerLanguage::En);
        assert_eq!(en_cfg.language, ServerLanguage::En);
        assert_eq!(en_cfg.network.motd, DEFAULT_MOTD_EN);

        let en_toml = include_str!("../../../server.en.toml");
        let parsed = ServerConfig::from_toml_str(en_toml).unwrap();
        assert_eq!(parsed.language, ServerLanguage::En);
        assert_eq!(parsed.network.motd, DEFAULT_MOTD_EN);
        assert!(!parsed.network.online_mode);
        assert_eq!(parsed.world.lobby_world.as_deref(), Some("bw_lobby"));
        assert!(parsed.validate().is_ok());

        let props_en = ServerConfig::from_server_properties_str("language=en\nmax-players=50\n");
        assert_eq!(props_en.language, ServerLanguage::En);
        assert_eq!(props_en.network.motd, DEFAULT_MOTD_EN);
        assert_eq!(props_en.network.max_players, 50);
    }

    #[test]
    fn multiversion_and_anticheat_defaults() {
        let cfg = ServerConfig::default();
        assert!(cfg.multiversion.enabled);
        assert_eq!(cfg.multiversion.min_protocol, 47);
        assert_eq!(cfg.multiversion.max_protocol, 779);
        assert!(cfg.multiversion.allow_future_protocols);
        assert!(cfg.multiversion.legacy_pvp_1_8);

        assert!(cfg.anticheat.enabled);
        assert_eq!(cfg.anticheat.alert_permission, "a05777mc.anticheat.alerts");
        assert_eq!(cfg.anticheat.bypass_permission, "a05777mc.anticheat.bypass");
        assert_eq!(cfg.anticheat.vl_decay_interval_secs, 15);
        assert!((cfg.anticheat.vl_decay_amount - 1.5).abs() < 1e-9);
        assert_eq!(cfg.anticheat.lag_compensation_ms, 500);
        assert_eq!(cfg.anticheat.max_ping_for_strict_checks_ms, 250);
        assert!(cfg.anticheat.auto_kick_enabled);
        assert!(!cfg.anticheat.hide_enemy_health_and_enchants);
        assert_eq!(cfg.anticheat.checks.len(), 14);
        let velocity = cfg.anticheat.check_config("velocity");
        assert!(velocity.enabled);
        assert!((velocity.max_vl - 15.0).abs() < 1e-9);
        assert!((velocity.setback_vl - 5.0).abs() < 1e-9);
        assert_eq!(velocity.punish_action, "kick");
        assert_eq!(cfg.world.maps_dir, "maps");
        assert_eq!(cfg.world.lobby_world, None);
    }

    #[test]
    fn anticheat_hide_enemy_health_and_enchants_and_velocity_config() {
        // Omitting the field keeps full backward compatibility and defaults to false.
        let legacy_toml = r#"
[anticheat]
enabled = true
"#;
        let legacy_cfg = ServerConfig::from_toml_str(legacy_toml).unwrap();
        assert!(!legacy_cfg.anticheat.hide_enemy_health_and_enchants);
        assert_eq!(
            legacy_cfg.anticheat.check_config("velocity"),
            AnticheatCheckConfig::new(true, 15.0, 5.0, "kick")
        );

        // Explicit `true` parses cleanly and survives TOML round-trip.
        let enabled_toml = r#"
[anticheat]
hide_enemy_health_and_enchants = true
"#;
        let enabled_cfg = ServerConfig::from_toml_str(enabled_toml).unwrap();
        assert!(enabled_cfg.anticheat.hide_enemy_health_and_enchants);
        let serialized = enabled_cfg.to_toml_string().unwrap();
        let reparsed = ServerConfig::from_toml_str(&serialized).unwrap();
        assert!(reparsed.anticheat.hide_enemy_health_and_enchants);

        // Bundled English config also mirrors both updates.
        let en_cfg = ServerConfig::from_toml_str(include_str!("../../../server.en.toml")).unwrap();
        assert!(!en_cfg.anticheat.hide_enemy_health_and_enchants);
        assert_eq!(
            en_cfg.anticheat.check_config("velocity"),
            AnticheatCheckConfig::new(true, 15.0, 5.0, "kick")
        );
    }

    #[test]
    fn bungeecord_ipv4_peer_matches_ipv4_mapped_ipv6_cidr() {
        let cfg = BungeeCordConfig {
            enabled: true,
            trusted_proxies: vec![
                "::ffff:127.0.0.1/128".to_string(),
                "::ffff:10.0.0.0/104".to_string(),
                "::ffff:192.168.1.50".to_string(),
            ],
            forward_forge_fml: false,
        };
        assert!(cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))));
        assert!(cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(10, 99, 1, 2))));
        assert!(cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 50))));
        assert!(!cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 51))));
        assert!(!cfg.is_trusted_proxy(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    }

    #[test]
    fn server_properties_supports_textual_and_numeric_difficulty() {
        for (raw, expected) in [
            ("peaceful", Difficulty::Peaceful),
            ("Easy", Difficulty::Easy),
            ("normal", Difficulty::Normal),
            ("HARD", Difficulty::Hard),
            ("0", Difficulty::Peaceful),
            ("1", Difficulty::Easy),
            ("2", Difficulty::Normal),
            ("3", Difficulty::Hard),
        ] {
            let props = format!("difficulty={raw}\n");
            let cfg = ServerConfig::from_server_properties_str(&props);
            assert_eq!(cfg.world.difficulty, expected, "difficulty={raw}");
        }
    }

    #[test]
    fn server_config_validate_checks_invariants() {
        assert!(ServerConfig::default().validate().is_ok());

        let mut bad_proxy = ServerConfig::default();
        bad_proxy.bungeecord.trusted_proxies.push("not-a-cidr".to_string());
        assert!(bad_proxy.validate().is_err());

        let mut bad_mask = ServerConfig::default();
        bad_mask.bungeecord.trusted_proxies = vec!["127.0.0.1/99".to_string()];
        assert!(bad_mask.validate().is_err());

        let mut zero_tps = ServerConfig::default();
        zero_tps.performance.tps = 0;
        assert!(zero_tps.validate().is_err());

        let mut bad_proto_range = ServerConfig::default();
        bad_proto_range.multiversion.min_protocol = 770;
        bad_proto_range.multiversion.max_protocol = 769;
        assert!(bad_proto_range.validate().is_err());

        let mut non_positive_proto = ServerConfig::default();
        non_positive_proto.multiversion.min_protocol = 0;
        assert!(non_positive_proto.validate().is_err());

        let mut bad_vd = ServerConfig::default();
        bad_vd.world.view_distance = 0;
        assert!(bad_vd.validate().is_err());
        bad_vd.world.view_distance = 33;
        assert!(bad_vd.validate().is_err());

        let mut bad_range = ServerConfig::default();
        bad_range.performance.entity_activation_range = f64::NAN;
        assert!(bad_range.validate().is_err());

        let mut bad_check = ServerConfig::default();
        bad_check.anticheat.checks.get_mut("fly").unwrap().max_vl = 0.0;
        assert!(bad_check.validate().is_err());
    }
}
