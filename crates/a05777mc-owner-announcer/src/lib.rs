//! Config-driven VIP and owner join broadcast plugin (`OwnerAnnouncerPlugin`),
//! ported from `OwnerJoinAnnouncer.jar` and usable both statically and as a `cdylib` (`.so`).

use parking_lot::{Mutex, RwLock};
use a05777mc_plugin::{
    declare_plugin, AuthApi, EventPriority, PlayerAuthSuccessEvent, PlayerJoinEvent,
    PlayerQuitEvent, Plugin, PluginContext, PluginMetadata, PLUGIN_API_VERSION,
};
use a05777mc_types::ChatComponent;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

/// Default relative configuration path used when [`OwnerAnnouncerPlugin::default()`] is enabled.
pub const DEFAULT_CONFIG_PATH: &str = "config/owner_announcer.toml";

fn default_allow_offline_username_match() -> bool {
    false
}

/// Configuration mapping player UUIDs and lowercase usernames to broadcast lines on join.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnerAnnouncerConfig {
    /// Map of player UUID -> chat lines broadcast on join (checked first; safe in offline mode).
    #[serde(default)]
    pub announcements_by_uuid: HashMap<Uuid, Vec<String>>,
    /// Map of username (matched case-insensitively) -> chat lines broadcast on join.
    #[serde(default)]
    pub announcements: HashMap<String, Vec<String>>,
    /// Whether username-based fallback matching is permitted when the server runs with
    /// `online_mode = false`.
    ///
    /// Defaults to `false` for security (both on [`OwnerAnnouncerConfig::default()`] and when
    /// omitted in TOML): in offline mode only `announcements_by_uuid` matches unless explicitly
    /// opted in via `allow_offline_username_match = true`.
    #[serde(default = "default_allow_offline_username_match")]
    pub allow_offline_username_match: bool,
}

impl Default for OwnerAnnouncerConfig {
    /// Returns an empty configuration with no hardcoded player banners.
    fn default() -> Self {
        Self {
            announcements_by_uuid: HashMap::new(),
            announcements: HashMap::new(),
            allow_offline_username_match: false,
        }
    }
}

impl OwnerAnnouncerConfig {
    /// Returns an explicit sample configuration matching the repository's example
    /// `config/owner_announcer.toml` file (not used implicitly when config is missing).
    pub fn sample_default() -> Self {
        let mut announcements = HashMap::new();
        announcements.insert(
            "a05777".to_string(),
            vec![
                "§6§l========================================".to_string(),
                "§c§l★ 腐竹降临 ★ §e服主 §b§l\"a05777\" §6§l已进入服务器！".to_string(),
                "§6§l========================================".to_string(),
            ],
        );
        announcements.insert("a057".to_string(), vec!["§c§la057来开外纪了".to_string()]);
        announcements.insert(
            "ikev2".to_string(),
            vec!["§c§l★ 腐竹的小号来了 ★".to_string()],
        );
        announcements.insert(
            "kk9x".to_string(),
            vec![
                "§b§l========================================".to_string(),
                "§c§l★ 天才程序员：kk9x 带着他的IDEA缓缓走来了 ★".to_string(),
                "§b§l========================================".to_string(),
            ],
        );
        Self {
            announcements_by_uuid: HashMap::new(),
            announcements,
            allow_offline_username_match: false,
        }
    }

    /// Parses a TOML configuration string and normalizes all username keys deterministically.
    pub fn from_toml_str(s: &str) -> Result<Self, toml::de::Error> {
        let parsed: Self = toml::from_str(s)?;
        Ok(parsed.normalized())
    }

    /// Loads configuration from `path`, falling back to an empty [`Self::default()`] if the file
    /// does not exist or fails to parse.
    pub fn load_or_default(path: &Path) -> Self {
        if !path.is_file() {
            return Self::default();
        }
        match std::fs::read_to_string(path) {
            Ok(raw) => match Self::from_toml_str(&raw) {
                Ok(cfg) => cfg,
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        error = %err,
                        "解析 owner_announcer.toml 失败，使用空播报配置"
                    );
                    Self::default()
                }
            },
            Err(err) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %err,
                    "读取 owner_announcer.toml 失败，使用空播报配置"
                );
                Self::default()
            }
        }
    }

    /// Returns the broadcast lines configured for `username` (trimmed, case-insensitive).
    pub fn lookup(&self, username: &str) -> Option<&[String]> {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if let Some(lines) = self.announcements.get(&lower) {
            return Some(lines.as_slice());
        }
        self.announcements
            .iter()
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(trimmed))
            .map(|(_, v)| v.as_slice())
    }

    /// Resolves broadcast lines for `(uuid, username)`:
    /// 1. Matches `announcements_by_uuid` first (authoritative in both online and offline mode).
    /// 2. Falls back to username matching only when `online_mode` is `true` OR
    ///    `self.allow_offline_username_match` is explicitly set to `true` (defaults to `false`).
    pub fn lookup_player(
        &self,
        uuid: Uuid,
        username: &str,
        online_mode: bool,
    ) -> Option<&[String]> {
        if let Some(lines) = self.announcements_by_uuid.get(&uuid) {
            return Some(lines.as_slice());
        }
        if online_mode || self.allow_offline_username_match {
            return self.lookup(username);
        }
        None
    }

    fn normalized(self) -> Self {
        let mut entries: Vec<(String, Vec<String>)> = self.announcements.into_iter().collect();
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));

        let mut normalized = HashMap::with_capacity(entries.len());
        let mut seen_raw: HashMap<String, String> = HashMap::with_capacity(entries.len());
        for (raw_key, lines) in entries {
            let key = raw_key.trim().to_ascii_lowercase();
            if key.is_empty() {
                tracing::warn!(
                    raw_key = %raw_key,
                    "忽略 owner_announcer 配置中的空白用户名键"
                );
                continue;
            }
            if let Some(prev_raw) = seen_raw.insert(key.clone(), raw_key.clone()) {
                tracing::warn!(
                    normalized_key = %key,
                    previous_key = %prev_raw,
                    overwriting_key = %raw_key,
                    "owner_announcer 配置存在大小写/空白折叠后冲突的重复用户名键，已按字典序确定性覆盖"
                );
            }
            normalized.insert(key, lines);
        }
        Self {
            announcements_by_uuid: self.announcements_by_uuid,
            announcements: normalized,
            allow_offline_username_match: self.allow_offline_username_match,
        }
    }
}

#[derive(Clone, Debug)]
struct PendingBroadcast {
    lines: Vec<String>,
    requires_auth: bool,
}

/// Plugin broadcasting custom join banners for configured owners and VIPs.
pub struct OwnerAnnouncerPlugin {
    config_path: Option<PathBuf>,
    allow_data_dir_fallback: bool,
    config: Arc<RwLock<OwnerAnnouncerConfig>>,
    pending_broadcasts: Arc<Mutex<HashMap<Uuid, PendingBroadcast>>>,
}

impl Default for OwnerAnnouncerPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl OwnerAnnouncerPlugin {
    /// Creates an [`OwnerAnnouncerPlugin`] configured to load `config/owner_announcer.toml`
    /// (or `<data_dir>/owner_announcer.toml`), staying empty if no config file exists.
    pub fn new() -> Self {
        Self {
            config_path: Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
            allow_data_dir_fallback: true,
            config: Arc::new(RwLock::new(OwnerAnnouncerConfig::default())),
            pending_broadcasts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates an [`OwnerAnnouncerPlugin`] reading from an explicit TOML path.
    pub fn with_config_path(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let cfg = OwnerAnnouncerConfig::load_or_default(&path);
        Self {
            config_path: Some(path),
            allow_data_dir_fallback: false,
            config: Arc::new(RwLock::new(cfg)),
            pending_broadcasts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Creates an [`OwnerAnnouncerPlugin`] using an in-memory [`OwnerAnnouncerConfig`].
    pub fn with_config(config: OwnerAnnouncerConfig) -> Self {
        Self {
            config_path: None,
            allow_data_dir_fallback: false,
            config: Arc::new(RwLock::new(config.normalized())),
            pending_broadcasts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns a snapshot of the active [`OwnerAnnouncerConfig`].
    pub fn config(&self) -> OwnerAnnouncerConfig {
        self.config.read().clone()
    }
}

impl Plugin for OwnerAnnouncerPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-owner-announcer".to_string(),
            name: "OwnerAnnouncer".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Configurable server-wide join announcements for server owners and VIPs"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        if let Some(ref path) = self.config_path {
            if path.is_file() {
                *self.config.write() = OwnerAnnouncerConfig::load_or_default(path);
            } else if self.allow_data_dir_fallback {
                let fallback = ctx.data_dir.join("owner_announcer.toml");
                if fallback.is_file() {
                    *self.config.write() = OwnerAnnouncerConfig::load_or_default(&fallback);
                }
            }
        }

        let online_mode = ctx.server.config().network.online_mode;
        let lang = ctx.server.language();
        {
            let cfg = self.config.read();
            if !online_mode && cfg.allow_offline_username_match && !cfg.announcements.is_empty() {
                tracing::warn!(
                    entries = cfg.announcements.len(),
                    "{}",
                    lang.tr(
                        "服务器处于离线模式且开启了 allow_offline_username_match，建议使用 announcements_by_uuid 防止用户名冒充",
                        "Server is in offline mode with allow_offline_username_match enabled; consider using announcements_by_uuid to prevent username spoofing",
                    )
                );
            }
        }

        // Phase 1 (High): suppress default join message & queue pending banner unless already vanished.
        {
            let config = Arc::clone(&self.config);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let pending = Arc::clone(&self.pending_broadcasts);
            ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::High, move |ev| {
                if server.get_player(ev.uuid).is_some_and(|p| p.invisible) {
                    return;
                }
                let entry = {
                    let guard = config.read();
                    if let Some(lines) = guard.lookup_player(ev.uuid, &ev.username, online_mode) {
                        Some(PendingBroadcast {
                            lines: lines.to_vec(),
                            requires_auth: false,
                        })
                    } else if !online_mode
                        && !guard.allow_offline_username_match
                        && services.get::<Arc<dyn AuthApi>>().is_some()
                    {
                        guard.lookup(&ev.username).map(|lines| PendingBroadcast {
                            lines: lines.to_vec(),
                            requires_auth: true,
                        })
                    } else {
                        None
                    }
                };
                if let Some(entry) = entry {
                    ev.join_message = None;
                    pending.lock().insert(ev.uuid, entry);
                } else {
                    pending.lock().remove(&ev.uuid);
                }
            });
        }

        // Phase 2 (Monitor): broadcast after Highest-priority vanish/override/auth plugins have decided.
        {
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let pending = Arc::clone(&self.pending_broadcasts);
            ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Monitor, move |ev| {
                if !pending.lock().contains_key(&ev.uuid) {
                    return;
                }
                if ev.join_message.is_some()
                    || server.get_player(ev.uuid).is_some_and(|p| p.invisible)
                {
                    pending.lock().remove(&ev.uuid);
                    return;
                }
                let auth = services.get::<Arc<dyn AuthApi>>();
                if auth.as_ref().is_some_and(|a| a.is_locked(ev.uuid)) {
                    // Defer banner until `PlayerAuthSuccessEvent` fires.
                    return;
                }
                let Some(entry) = pending.lock().remove(&ev.uuid) else {
                    return;
                };
                if entry.requires_auth
                    && !auth.as_ref().is_some_and(|a| a.is_authenticated(ev.uuid))
                {
                    return;
                }
                for line in entry.lines {
                    server.broadcast(ChatComponent::from_legacy_str(&line));
                }
            });
        }

        // Phase 3 (Normal): broadcast deferred owner banner right after authentication succeeds.
        {
            let server = Arc::clone(&ctx.server);
            let pending = Arc::clone(&self.pending_broadcasts);
            ctx.register_listener::<PlayerAuthSuccessEvent, _>(EventPriority::Normal, move |ev| {
                let Some(entry) = pending.lock().remove(&ev.uuid) else {
                    return;
                };
                if !server.get_player(ev.uuid).is_some_and(|p| !p.invisible) {
                    return;
                }
                for line in entry.lines {
                    server.broadcast(ChatComponent::from_legacy_str(&line));
                }
            });
        }

        // Phase 4 (Normal): drop any deferred banner if the player disconnects before logging in.
        {
            let pending = Arc::clone(&self.pending_broadcasts);
            ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Normal, move |ev| {
                pending.lock().remove(&ev.uuid);
            });
        }

        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        self.pending_broadcasts.lock().clear();
        Ok(())
    }
}

declare_plugin!(OwnerAnnouncerPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{PlayerSnapshot, PluginManager, ServerHandle};
    use a05777mc_types::{EntityId, Location, ServerConfig};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn sock() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565)
    }

    fn workspace_owner_toml_path() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("config/owner_announcer.toml")
    }

    fn assert_owner_join_behavior(manager: &mut PluginManager, server: &Arc<MockServerHandle>) {
        // Pre-seed a Normal-priority listener to verify High priority clears join_message
        manager.events().register::<PlayerJoinEvent, _>(
            "test-harness",
            EventPriority::Normal,
            |ev| {
                ev.join_message = Some(ChatComponent::text(format!("{} joined", ev.username)));
            },
        );

        // 1. Regular player keeps join_message and triggers 0 broadcasts
        let mut steve = PlayerJoinEvent {
            uuid: Uuid::new_v4(),
            username: "Steve".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut steve);
        assert!(steve.join_message.is_some());
        assert!(server.broadcasts().is_empty());

        // 2. All 4 configured players (case-insensitive) clear join_message & broadcast exact lines
        let expected: [(&str, &[&str]); 4] = [
            (
                "A05777",
                &[
                    "========================================",
                    "★ 腐竹降临 ★ 服主 \"a05777\" 已进入服务器！",
                    "========================================",
                ],
            ),
            ("a057", &["a057来开外纪了"]),
            ("IkEv2", &["★ 腐竹的小号来了 ★"]),
            (
                "KK9X",
                &[
                    "========================================",
                    "★ 天才程序员：kk9x 带着他的IDEA缓缓走来了 ★",
                    "========================================",
                ],
            ),
        ];

        let mut prev_count = 0usize;
        for (username, lines) in expected {
            let mut ev = PlayerJoinEvent {
                uuid: Uuid::new_v4(),
                username: username.to_string(),
                join_message: None,
            };
            manager.events().fire(&mut ev);
            assert!(
                ev.join_message.is_none(),
                "{username} join_message should be cleared"
            );

            let broadcasts = server.broadcasts();
            let added: Vec<String> = broadcasts[prev_count..]
                .iter()
                .map(ChatComponent::to_plain_text)
                .collect();
            let expected_vec: Vec<String> = lines.iter().map(|s| (*s).to_string()).collect();
            assert_eq!(added, expected_vec);
            prev_count = broadcasts.len();
        }

        manager.events().unregister_plugin("test-harness");
    }

    #[test]
    fn default_config_is_empty_without_hardcoded_developer_banners() {
        let cfg = OwnerAnnouncerConfig::default();
        assert!(cfg.announcements.is_empty());
        assert!(cfg.announcements_by_uuid.is_empty());
        assert!(!cfg.allow_offline_username_match);
        assert!(cfg.lookup("a05777").is_none());
        assert!(cfg.lookup("kk9x").is_none());
        assert!(cfg.lookup_player(Uuid::new_v4(), "a05777", true).is_none());

        // Missing config file also falls back to empty config
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does_not_exist.toml");
        let loaded = OwnerAnnouncerConfig::load_or_default(&missing);
        assert_eq!(loaded, OwnerAnnouncerConfig::default());

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config_path(&missing)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let mut ev = PlayerJoinEvent {
            uuid: Uuid::new_v4(),
            username: "a05777".to_string(),
            join_message: Some(ChatComponent::text("a05777 joined")),
        };
        manager.events().fire(&mut ev);
        assert!(
            ev.join_message.is_some(),
            "missing config must not suppress join_message for hardcoded developer names"
        );
        assert!(server.broadcasts().is_empty());
        manager.disable_all();
    }

    #[test]
    fn real_workspace_config_parses_to_sample_default() {
        let workspace_toml = include_str!("../../../config/owner_announcer.toml");
        let parsed = OwnerAnnouncerConfig::from_toml_str(workspace_toml).unwrap();
        assert!(
            !parsed.allow_offline_username_match,
            "omitting allow_offline_username_match in TOML must default to false"
        );
        assert_eq!(parsed, OwnerAnnouncerConfig::sample_default());
    }

    #[test]
    fn static_plugin_and_custom_toml_path() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;

        let mut manager = PluginManager::new();
        let meta = manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config_path(
                workspace_owner_toml_path(),
            )))
            .unwrap();
        assert_eq!(meta.id, "a05777mc-owner-announcer");
        manager.enable_all(dir.path(), Arc::clone(&server_dyn)).unwrap();
        assert_owner_join_behavior(&mut manager, &server);
        manager.disable_all();

        // Custom config override
        let custom_path = dir.path().join("custom_owner.toml");
        std::fs::write(
            &custom_path,
            "[announcements]\nCustomVip = [\"§e欢迎贵宾 §bCustomVip！\"]\n",
        )
        .unwrap();
        let server2 = Arc::new(MockServerHandle::new());
        let server2_dyn: Arc<dyn ServerHandle> = Arc::clone(&server2) as Arc<dyn ServerHandle>;
        let mut manager2 = PluginManager::new();
        manager2
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config_path(&custom_path)))
            .unwrap();
        manager2.enable_all(dir.path(), server2_dyn).unwrap();

        let mut vip = PlayerJoinEvent {
            uuid: Uuid::new_v4(),
            username: "  customvip  ".to_string(),
            join_message: None,
        };
        manager2.events().fire(&mut vip);
        assert!(vip.join_message.is_none());
        assert_eq!(server2.broadcasts().len(), 1);
        assert_eq!(
            server2.broadcasts()[0].to_plain_text(),
            "欢迎贵宾 CustomVip！"
        );
        manager2.disable_all();
    }

    #[test]
    fn uuid_first_matching_and_offline_impersonation_guard() {
        let owner_uuid = Uuid::new_v4();
        let imposter_uuid = Uuid::new_v4();
        let toml_src = format!(
            r#"
allow_offline_username_match = false

[announcements_by_uuid]
"{owner_uuid}" = ["§6UUID 认证服主进服！"]

[announcements]
Admin = ["§c用户名匹配播报"]
"#
        );
        let cfg = OwnerAnnouncerConfig::from_toml_str(&toml_src).unwrap();
        assert!(!cfg.allow_offline_username_match);

        // 1. UUID match wins even if username also matches `[announcements]` (and works in offline mode!)
        assert_eq!(
            cfg.lookup_player(owner_uuid, "Admin", false),
            Some(&["§6UUID 认证服主进服！".to_string()][..])
        );
        assert_eq!(
            cfg.lookup_player(owner_uuid, "RenamedOwner", false),
            Some(&["§6UUID 认证服主进服！".to_string()][..])
        );

        // 2. Offline mode with allow_offline_username_match = false blocks username impersonator
        assert!(cfg.lookup_player(imposter_uuid, "Admin", false).is_none());

        // 3. Online mode allows username fallback cleanly
        assert_eq!(
            cfg.lookup_player(imposter_uuid, "Admin", true),
            Some(&["§c用户名匹配播报".to_string()][..])
        );

        // 4. End-to-end plugin test on offline-mode server
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = false;
        server.set_config(srv_cfg);

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config(cfg)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Imposter joins with username "Admin" in offline mode -> NOT announced, join_message kept
        let mut imposter_ev = PlayerJoinEvent {
            uuid: imposter_uuid,
            username: "Admin".to_string(),
            join_message: Some(ChatComponent::text("Admin joined")),
        };
        manager.events().fire(&mut imposter_ev);
        assert!(imposter_ev.join_message.is_some());
        assert!(server.broadcasts().is_empty());

        // Real UUID-authenticated owner joins in offline mode -> announced!
        let mut owner_ev = PlayerJoinEvent {
            uuid: owner_uuid,
            username: "Anything".to_string(),
            join_message: Some(ChatComponent::text("Anything joined")),
        };
        manager.events().fire(&mut owner_ev);
        assert!(owner_ev.join_message.is_none());
        assert_eq!(server.broadcasts().len(), 1);
        assert_eq!(server.broadcasts()[0].to_plain_text(), "UUID 认证服主进服！");

        manager.disable_all();
    }

    struct WarnCounterSubscriber {
        warn_count: Arc<AtomicUsize>,
    }

    impl tracing::Subscriber for WarnCounterSubscriber {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() <= tracing::Level::WARN
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            if *event.metadata().level() == tracing::Level::WARN {
                self.warn_count.fetch_add(1, Ordering::Relaxed);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[test]
    fn duplicate_case_keys_resolve_deterministically_and_emit_warning() {
        let warn_count = Arc::new(AtomicUsize::new(0));
        let sub = WarnCounterSubscriber {
            warn_count: Arc::clone(&warn_count),
        };
        let toml_src = r#"
[announcements]
Admin = ["uppercase-key"]
admin = ["lowercase-key"]
"  ADMIN  " = ["padded-key"]
"#;
        // Run repeatedly to verify 100% deterministic lexicographic resolution regardless of HashMap seed
        let mut results = Vec::new();
        tracing::subscriber::with_default(sub, || {
            for _ in 0..5 {
                let cfg = OwnerAnnouncerConfig::from_toml_str(toml_src).unwrap();
                results.push(cfg.lookup("  aDmIn ").unwrap().to_vec());
            }
        });
        assert!(
            warn_count.load(Ordering::Relaxed) >= 10,
            "expected tracing::warn! on every duplicate case/whitespace key collision"
        );
        // Lexicographic order: "  ADMIN  " < "Admin" < "admin", so "admin" deterministically wins last
        for res in results {
            assert_eq!(res, vec!["lowercase-key".to_string()]);
        }
    }

    #[test]
    fn offline_mode_default_config_blocks_username_spoofing() {
        let workspace_toml = include_str!("../../../config/owner_announcer.toml");
        let cfg = OwnerAnnouncerConfig::from_toml_str(workspace_toml).unwrap();
        assert!(
            !cfg.allow_offline_username_match,
            "workspace config omitting allow_offline_username_match must default to false"
        );

        // Under online_mode = false without explicit opt-in, username lookups must not match.
        for spoofed in ["a05777", "A05777", "kk9x", "KK9X"] {
            assert!(
                cfg.lookup_player(Uuid::new_v4(), spoofed, false).is_none(),
                "offline lookup_player must return None for {spoofed} without opt-in"
            );
        }

        // End-to-end plugin test on an offline-mode server using the workspace config file.
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = false;
        server.set_config(srv_cfg);

        let warn_count = Arc::new(AtomicUsize::new(0));
        let sub = WarnCounterSubscriber {
            warn_count: Arc::clone(&warn_count),
        };

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config_path(
                workspace_owner_toml_path(),
            )))
            .unwrap();
        tracing::subscriber::with_default(sub, || {
            manager
                .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
                .unwrap();
        });
        assert_eq!(
            warn_count.load(Ordering::Relaxed),
            0,
            "default allow_offline_username_match = false should not emit offline-spoofing warning"
        );

        for spoofed in ["a05777", "kk9x"] {
            let mut ev = PlayerJoinEvent {
                uuid: Uuid::new_v4(),
                username: spoofed.to_string(),
                join_message: Some(ChatComponent::text(format!("{spoofed} joined"))),
            };
            manager.events().fire(&mut ev);
            assert!(
                ev.join_message.is_some(),
                "offline mode without opt-in must NOT suppress join_message for {spoofed}"
            );
            assert!(
                server.broadcasts().is_empty(),
                "offline mode without opt-in must NOT broadcast owner banner for {spoofed}"
            );
        }

        manager.disable_all();
    }

    #[test]
    fn offline_mode_uuid_match_succeeds_without_username_opt_in() {
        let owner_uuid = Uuid::new_v4();
        let other_uuid = Uuid::new_v4();
        let toml_src = format!(
            r#"
[announcements_by_uuid]
"{owner_uuid}" = ["§6UUID 认证服主进服！"]

[announcements]
a05777 = ["§c不应在离线模式按用户名触发"]
"#
        );
        let cfg = OwnerAnnouncerConfig::from_toml_str(&toml_src).unwrap();
        assert!(!cfg.allow_offline_username_match);
        assert_eq!(
            cfg.lookup_player(owner_uuid, "AnyOfflineName", false),
            Some(&["§6UUID 认证服主进服！".to_string()][..])
        );
        assert!(cfg.lookup_player(other_uuid, "a05777", false).is_none());

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = false;
        server.set_config(srv_cfg);

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config(cfg)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let mut spoofed_ev = PlayerJoinEvent {
            uuid: other_uuid,
            username: "a05777".to_string(),
            join_message: Some(ChatComponent::text("a05777 joined")),
        };
        manager.events().fire(&mut spoofed_ev);
        assert!(spoofed_ev.join_message.is_some());
        assert!(server.broadcasts().is_empty());

        let mut uuid_ev = PlayerJoinEvent {
            uuid: owner_uuid,
            username: "DifferentName".to_string(),
            join_message: Some(ChatComponent::text("DifferentName joined")),
        };
        manager.events().fire(&mut uuid_ev);
        assert!(uuid_ev.join_message.is_none());
        assert_eq!(server.broadcasts().len(), 1);
        assert_eq!(server.broadcasts()[0].to_plain_text(), "UUID 认证服主进服！");

        manager.disable_all();
    }

    #[test]
    fn offline_mode_explicit_opt_in_matches_usernames_and_logs_warning() {
        let workspace_toml = include_str!("../../../config/owner_announcer.toml");
        let opt_in_toml = format!("allow_offline_username_match = true\n{workspace_toml}");
        let cfg = OwnerAnnouncerConfig::from_toml_str(&opt_in_toml).unwrap();
        assert!(cfg.allow_offline_username_match);
        assert!(cfg.lookup_player(Uuid::new_v4(), "a05777", false).is_some());
        assert!(cfg.lookup_player(Uuid::new_v4(), "kk9x", false).is_some());

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = false;
        server.set_config(srv_cfg);

        let warn_count = Arc::new(AtomicUsize::new(0));
        let sub = WarnCounterSubscriber {
            warn_count: Arc::clone(&warn_count),
        };

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config(cfg)))
            .unwrap();
        tracing::subscriber::with_default(sub, || {
            manager
                .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
                .unwrap();
        });
        assert!(
            warn_count.load(Ordering::Relaxed) >= 1,
            "explicit allow_offline_username_match = true in offline mode must log startup warning"
        );

        assert_owner_join_behavior(&mut manager, &server);
        manager.disable_all();
    }

    #[test]
    fn online_mode_username_matching_works_with_default_config() {
        let workspace_toml = include_str!("../../../config/owner_announcer.toml");
        let cfg = OwnerAnnouncerConfig::from_toml_str(workspace_toml).unwrap();
        assert!(!cfg.allow_offline_username_match);
        assert!(cfg.lookup_player(Uuid::new_v4(), "a05777", true).is_some());
        assert!(cfg.lookup_player(Uuid::new_v4(), "kk9x", true).is_some());

        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = true;
        server.set_config(srv_cfg);

        let warn_count = Arc::new(AtomicUsize::new(0));
        let sub = WarnCounterSubscriber {
            warn_count: Arc::clone(&warn_count),
        };

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config(cfg)))
            .unwrap();
        tracing::subscriber::with_default(sub, || {
            manager
                .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
                .unwrap();
        });
        assert_eq!(
            warn_count.load(Ordering::Relaxed),
            0,
            "online_mode = true must not emit offline-spoofing warning"
        );

        assert_owner_join_behavior(&mut manager, &server);
        manager.disable_all();
    }

    #[test]
    fn monitor_broadcast_respects_highest_vanish_and_override_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let vanished_owner = Uuid::new_v4();
        let overridden_owner = Uuid::new_v4();
        let normal_owner = Uuid::new_v4();

        for (eid, uuid, name) in [
            (1, vanished_owner, "VanishAdmin"),
            (2, overridden_owner, "OverrideAdmin"),
            (3, normal_owner, "NormalAdmin"),
        ] {
            server.add_player(PlayerSnapshot::new(
                EntityId(eid),
                uuid,
                name,
                Location::default(),
                sock(),
            ));
        }

        let mut cfg = OwnerAnnouncerConfig::default();
        cfg.announcements_by_uuid
            .insert(vanished_owner, vec!["§c不应该在隐身时播报".to_string()]);
        cfg.announcements_by_uuid
            .insert(overridden_owner, vec!["§c被 Highest 覆盖".to_string()]);
        cfg.announcements_by_uuid
            .insert(normal_owner, vec!["§a正常服主播报".to_string()]);

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config(cfg)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Simulate a Highest-priority vanish plugin + Highest-priority join-message override plugin
        let srv_vanish = Arc::clone(&server);
        manager.events().register::<PlayerJoinEvent, _>(
            "vanish-sim",
            EventPriority::Highest,
            move |ev| {
                if ev.uuid == vanished_owner {
                    srv_vanish.set_invisible(ev.uuid, true);
                    ev.join_message = None;
                } else if ev.uuid == overridden_owner {
                    ev.join_message = Some(ChatComponent::text("Custom Highest Join"));
                }
            },
        );

        // 1. Vanished owner at Highest -> 0 broadcasts!
        let mut ev1 = PlayerJoinEvent {
            uuid: vanished_owner,
            username: "VanishAdmin".to_string(),
            join_message: Some(ChatComponent::text("VanishAdmin joined")),
        };
        manager.events().fire(&mut ev1);
        assert!(ev1.join_message.is_none());
        assert!(
            server.broadcasts().is_empty(),
            "Highest vanish plugin must prevent OwnerAnnouncer Monitor broadcast"
        );

        // 2. Highest override sets custom join_message -> OwnerAnnouncer respects it (0 duplicate banner)
        let mut ev2 = PlayerJoinEvent {
            uuid: overridden_owner,
            username: "OverrideAdmin".to_string(),
            join_message: Some(ChatComponent::text("OverrideAdmin joined")),
        };
        manager.events().fire(&mut ev2);
        assert_eq!(
            ev2.join_message.as_ref().unwrap().to_plain_text(),
            "Custom Highest Join"
        );
        assert!(server.broadcasts().is_empty());

        // 3. Normal non-vanished owner -> join_message cleared at High & banner broadcast at Monitor
        let mut ev3 = PlayerJoinEvent {
            uuid: normal_owner,
            username: "NormalAdmin".to_string(),
            join_message: Some(ChatComponent::text("NormalAdmin joined")),
        };
        manager.events().fire(&mut ev3);
        assert!(ev3.join_message.is_none());
        assert_eq!(server.broadcasts().len(), 1);
        assert_eq!(server.broadcasts()[0].to_plain_text(), "正常服主播报");

        manager.events().unregister_plugin("vanish-sim");
        manager.disable_all();
    }

    fn find_cdylib_path() -> PathBuf {
        let lib_name = format!(
            "{}a05777mc_owner_announcer.{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_EXTENSION
        );

        let locate = || -> Option<PathBuf> {
            let exe = std::env::current_exe().ok()?;
            for ancestor in exe.ancestors() {
                let candidate = ancestor.join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let workspace_root = manifest_dir.parent()?.parent()?;
            for profile in ["debug", "release"] {
                let candidate = workspace_root.join("target").join(profile).join(&lib_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            None
        };

        if let Some(found) = locate() {
            return found;
        }

        let status = std::process::Command::new("cargo")
            .args(["build", "--lib", "-p", "a05777mc-owner-announcer"])
            .status()
            .expect("failed to build cdylib");
        assert!(status.success(), "cargo build --lib failed");

        locate().unwrap_or_else(|| panic!("could not locate compiled cdylib {lib_name}"))
    }

    #[test]
    fn dynamic_cdylib_loading_and_execution() {
        let cdylib_path = find_cdylib_path();
        let dir = tempfile::tempdir().unwrap();
        let plugin_data_dir = dir.path().join("a05777mc-owner-announcer");
        std::fs::create_dir_all(&plugin_data_dir).unwrap();
        std::fs::copy(
            workspace_owner_toml_path(),
            plugin_data_dir.join("owner_announcer.toml"),
        )
        .unwrap();

        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;

        let mut manager = PluginManager::new();
        let meta = manager.load_dynamic_file(&cdylib_path).unwrap();
        assert_eq!(meta.id, "a05777mc-owner-announcer");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager.enable_all(dir.path(), server_dyn).unwrap();
        assert_owner_join_behavior(&mut manager, &server);
        manager.disable_all();
        assert_eq!(manager.events().total_listeners(), 0);
    }

    struct MockAuthApi {
        locked: Mutex<std::collections::HashSet<Uuid>>,
        authed: Mutex<std::collections::HashSet<Uuid>>,
    }

    impl MockAuthApi {
        fn new() -> Self {
            Self {
                locked: Mutex::new(std::collections::HashSet::new()),
                authed: Mutex::new(std::collections::HashSet::new()),
            }
        }

        fn set_locked(&self, uuid: Uuid) {
            self.authed.lock().remove(&uuid);
            self.locked.lock().insert(uuid);
        }

        fn set_authenticated(&self, uuid: Uuid) {
            self.locked.lock().remove(&uuid);
            self.authed.lock().insert(uuid);
        }
    }

    impl AuthApi for MockAuthApi {
        fn is_authenticated(&self, uuid: Uuid) -> bool {
            self.authed.lock().contains(&uuid)
        }

        fn is_locked(&self, uuid: Uuid) -> bool {
            self.locked.lock().contains(&uuid)
        }

        fn is_registered(&self, _username: &str) -> bool {
            true
        }
    }

    #[test]
    fn offline_spoofer_does_not_broadcast_while_locked_and_quit_drops_pending() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = false;
        server.set_config(srv_cfg);

        let uuid_owner = Uuid::new_v4();
        let name_spoofer = Uuid::new_v4();
        let unauthed_unlocked = Uuid::new_v4();

        for (eid, uuid, name) in [
            (1, uuid_owner, "UuidSpoofer"),
            (2, name_spoofer, "a05777"),
            (3, unauthed_unlocked, "kk9x"),
        ] {
            server.add_player(PlayerSnapshot::new(
                EntityId(eid),
                uuid,
                name,
                Location::default(),
                sock(),
            ));
        }

        let mut cfg = OwnerAnnouncerConfig::sample_default();
        cfg.announcements_by_uuid
            .insert(uuid_owner, vec!["§6UUID 服主进服".to_string()]);
        assert!(!cfg.allow_offline_username_match);

        let plugin = OwnerAnnouncerPlugin::with_config(cfg);
        let pending_ref = Arc::clone(&plugin.pending_broadcasts);

        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let auth = Arc::new(MockAuthApi::new());
        auth.set_locked(uuid_owner);
        auth.set_locked(name_spoofer);
        // `unauthed_unlocked` is neither locked nor authenticated (edge case).
        manager
            .services()
            .register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        // 1. Offline spoofer matching announcements_by_uuid stays silent while locked.
        let mut ev_uuid = PlayerJoinEvent {
            uuid: uuid_owner,
            username: "UuidSpoofer".to_string(),
            join_message: Some(ChatComponent::text("UuidSpoofer joined")),
        };
        manager.events().fire(&mut ev_uuid);
        assert!(ev_uuid.join_message.is_none());
        assert!(server.broadcasts().is_empty());
        assert!(pending_ref.lock().contains_key(&uuid_owner));

        // 2. Offline spoofer matching username announcements stays silent while locked.
        let mut ev_name = PlayerJoinEvent {
            uuid: name_spoofer,
            username: "a05777".to_string(),
            join_message: Some(ChatComponent::text("a05777 joined")),
        };
        manager.events().fire(&mut ev_name);
        assert!(ev_name.join_message.is_none());
        assert!(server.broadcasts().is_empty());
        assert!(pending_ref.lock().contains_key(&name_spoofer));

        // 3. Offline username match with requires_auth=true when !is_locked && !is_authenticated drops silently.
        let mut ev_unauthed = PlayerJoinEvent {
            uuid: unauthed_unlocked,
            username: "kk9x".to_string(),
            join_message: Some(ChatComponent::text("kk9x joined")),
        };
        manager.events().fire(&mut ev_unauthed);
        assert!(ev_unauthed.join_message.is_none());
        assert!(server.broadcasts().is_empty());
        assert!(!pending_ref.lock().contains_key(&unauthed_unlocked));

        // 4. Disconnecting locked spoofers cleans up pending_broadcasts so they never broadcast.
        for (uuid, name) in [(uuid_owner, "UuidSpoofer"), (name_spoofer, "a05777")] {
            manager.events().fire(&mut PlayerQuitEvent {
                uuid,
                username: name.to_string(),
                quit_message: None,
            });
            assert!(!pending_ref.lock().contains_key(&uuid));
            // Even a stray auth success event afterwards must not broadcast anything.
            manager.events().fire(&mut PlayerAuthSuccessEvent {
                uuid,
                username: name.to_string(),
                resumed_session: false,
            });
        }
        assert!(pending_ref.lock().is_empty());
        assert!(server.broadcasts().is_empty());

        manager.disable_all();
    }

    #[test]
    fn authenticated_owner_broadcasts_upon_auth_success_for_uuid_and_offline_username() {
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let mut srv_cfg = ServerConfig::default();
        srv_cfg.network.online_mode = false;
        server.set_config(srv_cfg);

        let uuid_owner = Uuid::new_v4();
        let offline_owner = Uuid::new_v4();
        let resumed_owner = Uuid::new_v4();
        let vanished_owner = Uuid::new_v4();

        for (eid, uuid, name) in [
            (1, uuid_owner, "RealUuidOwner"),
            (2, offline_owner, "a05777"),
            (3, resumed_owner, "a057"),
            (4, vanished_owner, "ikev2"),
        ] {
            server.add_player(PlayerSnapshot::new(
                EntityId(eid),
                uuid,
                name,
                Location::default(),
                sock(),
            ));
        }

        let mut cfg = OwnerAnnouncerConfig::sample_default();
        cfg.announcements_by_uuid
            .insert(uuid_owner, vec!["§6UUID 真服主已验证登录！".to_string()]);
        assert!(!cfg.allow_offline_username_match);

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(OwnerAnnouncerPlugin::with_config(cfg)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let auth = Arc::new(MockAuthApi::new());
        auth.set_locked(uuid_owner);
        auth.set_locked(offline_owner);
        auth.set_authenticated(resumed_owner);
        auth.set_locked(vanished_owner);
        manager
            .services()
            .register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        // 1. UUID-matched owner joins locked -> deferred -> broadcasts on PlayerAuthSuccessEvent.
        let mut ev1 = PlayerJoinEvent {
            uuid: uuid_owner,
            username: "RealUuidOwner".to_string(),
            join_message: Some(ChatComponent::text("RealUuidOwner joined")),
        };
        manager.events().fire(&mut ev1);
        assert!(ev1.join_message.is_none());
        assert!(server.broadcasts().is_empty());

        auth.set_authenticated(uuid_owner);
        manager.events().fire(&mut PlayerAuthSuccessEvent {
            uuid: uuid_owner,
            username: "RealUuidOwner".to_string(),
            resumed_session: false,
        });
        assert_eq!(server.broadcasts().len(), 1);
        assert_eq!(
            server.broadcasts()[0].to_plain_text(),
            "UUID 真服主已验证登录！"
        );

        // 2. Offline username-matched owner ("a05777") joins locked -> broadcasts after /login!
        let mut ev2 = PlayerJoinEvent {
            uuid: offline_owner,
            username: "a05777".to_string(),
            join_message: Some(ChatComponent::text("a05777 joined")),
        };
        manager.events().fire(&mut ev2);
        assert!(ev2.join_message.is_none());
        assert_eq!(server.broadcasts().len(), 1);

        auth.set_authenticated(offline_owner);
        manager.events().fire(&mut PlayerAuthSuccessEvent {
            uuid: offline_owner,
            username: "a05777".to_string(),
            resumed_session: false,
        });
        assert_eq!(server.broadcasts().len(), 4);
        assert_eq!(
            server.broadcasts()[2].to_plain_text(),
            "★ 腐竹降临 ★ 服主 \"a05777\" 已进入服务器！"
        );

        // 3. Auto-resumed session (`!is_locked && is_authenticated`) broadcasts directly at Monitor.
        let mut ev3 = PlayerJoinEvent {
            uuid: resumed_owner,
            username: "a057".to_string(),
            join_message: Some(ChatComponent::text("a057 joined")),
        };
        manager.events().fire(&mut ev3);
        assert!(ev3.join_message.is_none());
        assert_eq!(server.broadcasts().len(), 5);
        assert_eq!(server.broadcasts()[4].to_plain_text(), "a057来开外纪了");
        // Subsequent PlayerAuthSuccessEvent does not duplicate the broadcast.
        manager.events().fire(&mut PlayerAuthSuccessEvent {
            uuid: resumed_owner,
            username: "a057".to_string(),
            resumed_session: true,
        });
        assert_eq!(server.broadcasts().len(), 5);

        // 4. Owner who became vanished before auth completion does NOT broadcast.
        let mut ev4 = PlayerJoinEvent {
            uuid: vanished_owner,
            username: "ikev2".to_string(),
            join_message: Some(ChatComponent::text("ikev2 joined")),
        };
        manager.events().fire(&mut ev4);
        server.set_invisible(vanished_owner, true);
        auth.set_authenticated(vanished_owner);
        manager.events().fire(&mut PlayerAuthSuccessEvent {
            uuid: vanished_owner,
            username: "ikev2".to_string(),
            resumed_session: false,
        });
        assert_eq!(server.broadcasts().len(), 5);

        manager.disable_all();
    }
}
