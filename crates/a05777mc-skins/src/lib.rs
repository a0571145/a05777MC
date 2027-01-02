//! Commercial-grade SkinsRestorer-style skin restoration & live skin-switching plugin
//! (`SkinsPlugin`) for a05777MC, usable both statically and as a `cdylib` (`.so`/`.dylib`/`.dll`).

pub mod command;
pub mod config;
pub mod provider;
pub mod storage;
pub mod worker;

pub use config::{
    is_valid_mc_username, SkinsConfig, DEFAULT_CONFIG_PATH, DEFAULT_DATA_PATH, PERM_SKINS_ADMIN,
};
pub use provider::{MojangSkinProvider, SkinProvider, SkinTexture, MAX_SKIN_HTTP_BODY_BYTES};
pub use storage::{
    CachedSkinEntry, SkinStorage, SkinStorageFile, MAX_CACHE_ENTRIES, MAX_OVERRIDE_ENTRIES,
};
pub use worker::{FetchWaiter, SkinFetchWorker, SubmitStatus};

use crate::command::SkinCommand;
use dashmap::DashMap;
use parking_lot::RwLock;
use a05777mc_plugin::{
    declare_plugin, AuthApi, EventPriority, PlayerAuthSuccessEvent, PlayerJoinEvent,
    PlayerPreLoginEvent, PlayerQuitEvent, Plugin, PluginContext, PluginMetadata,
    PLUGIN_API_VERSION,
};
use a05777mc_types::ProfileProperty;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Global monotonic sequence counter so removing a player's `player_seq` on quit is ABA-proof.
static GLOBAL_SKIN_SEQ: AtomicU64 = AtomicU64::new(1);

/// Periodic cleanup cadence (60 seconds at 20 Hz) for expired cooldowns & stale pre-login decisions.
const CLEANUP_INTERVAL_TICKS: u64 = 1_200;

/// Maximum retained pre-login decision entries to prevent leaks if connections drop before join.
const MAX_PRE_LOGIN_DECISIONS: usize = 4096;

#[derive(Clone, Debug)]
enum PreLoginDecision {
    KeepExisting,
    AppliedFromCache,
    Skip,
    NeedsFetch {
        skin_name: String,
        fallback_to_default: bool,
        preapplied_default: bool,
    },
}

/// SkinsRestorer-style automatic skin restoration and live `/skin` switching plugin.
pub struct SkinsPlugin {
    config_path: Arc<RwLock<Option<PathBuf>>>,
    allow_data_dir_fallback: bool,
    config: Arc<RwLock<SkinsConfig>>,
    storage: Arc<SkinStorage>,
    custom_provider: Option<Arc<dyn SkinProvider>>,
    worker: Arc<RwLock<Option<Arc<SkinFetchWorker>>>>,
    pre_login_decisions: Arc<DashMap<Uuid, (PreLoginDecision, Instant)>>,
    player_seq: Arc<DashMap<Uuid, u64>>,
    deferred_applies: Arc<DashMap<Uuid, (u64, SkinTexture)>>,
    cooldowns: Arc<DashMap<Uuid, Instant>>,
}

impl Default for SkinsPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl SkinsPlugin {
    /// Creates a [`SkinsPlugin`] using default paths (`config/skins.toml` and
    /// `data/skins_cache.json`) with dynamic `<data_dir>` fallback support.
    pub fn new() -> Self {
        Self {
            config_path: Arc::new(RwLock::new(Some(PathBuf::from(DEFAULT_CONFIG_PATH)))),
            allow_data_dir_fallback: true,
            config: Arc::new(RwLock::new(SkinsConfig::default())),
            storage: Arc::new(SkinStorage::new(PathBuf::from(DEFAULT_DATA_PATH))),
            custom_provider: None,
            worker: Arc::new(RwLock::new(None)),
            pre_login_decisions: Arc::new(DashMap::new()),
            player_seq: Arc::new(DashMap::new()),
            deferred_applies: Arc::new(DashMap::new()),
            cooldowns: Arc::new(DashMap::new()),
        }
    }

    /// Creates a [`SkinsPlugin`] bound to explicit `config_path` and `data_path`.
    pub fn with_paths(config_path: impl Into<PathBuf>, data_path: impl Into<PathBuf>) -> Self {
        let cfg_path = config_path.into();
        let cfg = SkinsConfig::load_or_default(&cfg_path);
        Self {
            config_path: Arc::new(RwLock::new(Some(cfg_path))),
            allow_data_dir_fallback: false,
            config: Arc::new(RwLock::new(cfg)),
            storage: Arc::new(SkinStorage::new(data_path.into())),
            custom_provider: None,
            worker: Arc::new(RwLock::new(None)),
            pre_login_decisions: Arc::new(DashMap::new()),
            player_seq: Arc::new(DashMap::new()),
            deferred_applies: Arc::new(DashMap::new()),
            cooldowns: Arc::new(DashMap::new()),
        }
    }

    /// Creates a [`SkinsPlugin`] using explicit paths and a custom [`SkinProvider`]
    /// (for offline unit/E2E tests or custom skin backends).
    pub fn with_paths_and_provider(
        config_path: impl Into<PathBuf>,
        data_path: impl Into<PathBuf>,
        provider: Arc<dyn SkinProvider>,
    ) -> Self {
        let cfg_path = config_path.into();
        let cfg = SkinsConfig::load_or_default(&cfg_path);
        Self {
            config_path: Arc::new(RwLock::new(Some(cfg_path))),
            allow_data_dir_fallback: false,
            config: Arc::new(RwLock::new(cfg)),
            storage: Arc::new(SkinStorage::new(data_path.into())),
            custom_provider: Some(provider),
            worker: Arc::new(RwLock::new(None)),
            pre_login_decisions: Arc::new(DashMap::new()),
            player_seq: Arc::new(DashMap::new()),
            deferred_applies: Arc::new(DashMap::new()),
            cooldowns: Arc::new(DashMap::new()),
        }
    }

    /// Creates a [`SkinsPlugin`] with an in-memory [`SkinsConfig`], explicit `data_path`, and
    /// custom [`SkinProvider`].
    pub fn with_config_and_provider(
        config: SkinsConfig,
        data_path: impl Into<PathBuf>,
        provider: Arc<dyn SkinProvider>,
    ) -> Self {
        Self {
            config_path: Arc::new(RwLock::new(None)),
            allow_data_dir_fallback: false,
            config: Arc::new(RwLock::new(config.normalized())),
            storage: Arc::new(SkinStorage::new(data_path.into())),
            custom_provider: Some(provider),
            worker: Arc::new(RwLock::new(None)),
            pre_login_decisions: Arc::new(DashMap::new()),
            player_seq: Arc::new(DashMap::new()),
            deferred_applies: Arc::new(DashMap::new()),
            cooldowns: Arc::new(DashMap::new()),
        }
    }

    /// Returns a snapshot of the active [`SkinsConfig`].
    pub fn config(&self) -> SkinsConfig {
        self.config.read().clone()
    }

    /// Returns a reference to the backing [`SkinStorage`].
    pub fn storage(&self) -> &Arc<SkinStorage> {
        &self.storage
    }
}

fn inject_textures_property(properties: &mut Vec<ProfileProperty>, tex: &SkinTexture) {
    properties.retain(|p| p.name != "textures");
    properties.push(ProfileProperty {
        name: "textures".to_string(),
        value: tex.value.clone(),
        signature: (!tex.signature.is_empty()).then(|| tex.signature.clone()),
    });
}

pub(crate) fn bump_seq(player_seq: &DashMap<Uuid, u64>, uuid: Uuid) -> u64 {
    let seq = GLOBAL_SKIN_SEQ.fetch_add(1, Ordering::Relaxed);
    player_seq.insert(uuid, seq);
    seq
}

fn record_pre_login_decision(
    map: &DashMap<Uuid, (PreLoginDecision, Instant)>,
    uuid: Uuid,
    decision: PreLoginDecision,
) {
    if map.len() >= MAX_PRE_LOGIN_DECISIONS {
        let now = Instant::now();
        map.retain(|_, (_, ts)| now.saturating_duration_since(*ts).as_secs() < 60);
    }
    map.insert(uuid, (decision, Instant::now()));
}

impl Plugin for SkinsPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-skins".to_string(),
            name: "Skins".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Non-blocking Mojang skin restoration and live skin switching plugin"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        // Resolve config and storage paths cleanly (supporting both static CLI paths and
        // isolated dynamic `.so` data directories).
        if self.allow_data_dir_fallback {
            let data_dir_cfg = ctx.data_dir.join("skins.toml");
            let data_dir_cache = ctx.data_dir.join("skins_cache.json");
            if data_dir_cfg.is_file() {
                *self.config_path.write() = Some(data_dir_cfg.clone());
                *self.config.write() = SkinsConfig::load_or_default(&data_dir_cfg);
                self.storage.set_data_path(data_dir_cache);
            } else {
                let default_cfg = PathBuf::from(DEFAULT_CONFIG_PATH);
                if default_cfg.is_file() {
                    *self.config_path.write() = Some(default_cfg.clone());
                    *self.config.write() = SkinsConfig::load_or_default(&default_cfg);
                }
                if data_dir_cache.is_file() {
                    self.storage.set_data_path(data_dir_cache);
                }
            }
        } else if let Some(path) = self.config_path.read().clone() {
            if path.is_file() {
                *self.config.write() = SkinsConfig::load_or_default(&path);
            }
        }

        self.storage
            .set_cache_ttl_secs(self.config.read().cache_ttl_secs);
        self.storage.load_from_disk();
        self.storage.start_background_flusher();

        let provider: Arc<dyn SkinProvider> = self
            .custom_provider
            .clone()
            .unwrap_or_else(|| Arc::new(MojangSkinProvider::new(Arc::clone(&self.config))));

        let worker = SkinFetchWorker::start(
            Arc::clone(&self.config),
            Arc::clone(&self.storage),
            provider,
            Arc::clone(&ctx.server),
            Arc::clone(&ctx.services),
            Arc::clone(&self.player_seq),
            Arc::clone(&self.deferred_applies),
        );
        *self.worker.write() = Some(Arc::clone(&worker));

        // 1. PlayerPreLoginEvent (Normal): zero-blocking cache-hit texture injection!
        {
            let config = Arc::clone(&self.config);
            let storage = Arc::clone(&self.storage);
            let decisions = Arc::clone(&self.pre_login_decisions);
            ctx.register_listener::<PlayerPreLoginEvent, _>(EventPriority::Normal, move |ev| {
                if ev.cancelled {
                    return;
                }
                let cfg = config.read().clone();
                if !cfg.enabled {
                    return;
                }

                let uuid = ev.profile.uuid;
                let has_existing = ev
                    .profile
                    .properties
                    .iter()
                    .any(|p| p.name == "textures" && !p.value.is_empty());
                let custom_override = storage.get_override(uuid);

                if has_existing && !cfg.overwrite_existing_textures && custom_override.is_none() {
                    record_pre_login_decision(&decisions, uuid, PreLoginDecision::KeepExisting);
                    return;
                }

                if let Some(override_name) = custom_override {
                    if let Some(tex) = storage.get_valid_cached(&override_name, cfg.cache_ttl_secs) {
                        inject_textures_property(&mut ev.profile.properties, &tex);
                        record_pre_login_decision(
                            &decisions,
                            uuid,
                            PreLoginDecision::AppliedFromCache,
                        );
                    } else if is_valid_mc_username(&override_name) {
                        record_pre_login_decision(
                            &decisions,
                            uuid,
                            PreLoginDecision::NeedsFetch {
                                skin_name: override_name,
                                fallback_to_default: false,
                                preapplied_default: false,
                            },
                        );
                    } else {
                        record_pre_login_decision(&decisions, uuid, PreLoginDecision::Skip);
                    }
                    return;
                }

                if !cfg.restore_on_join {
                    record_pre_login_decision(&decisions, uuid, PreLoginDecision::Skip);
                    return;
                }

                if let Some(tex) = storage.get_valid_cached(&ev.profile.name, cfg.cache_ttl_secs) {
                    inject_textures_property(&mut ev.profile.properties, &tex);
                    record_pre_login_decision(&decisions, uuid, PreLoginDecision::AppliedFromCache);
                    return;
                }

                // If player's own skin is not cached yet, pre-apply cached default_skin on frame 1
                // if available, while still scheduling a background lookup for the player's own skin.
                let mut preapplied_default = false;
                if let Some(def_skin) = cfg.valid_default_skin() {
                    if let Some(def_tex) = storage.get_valid_cached(def_skin, cfg.cache_ttl_secs) {
                        inject_textures_property(&mut ev.profile.properties, &def_tex);
                        preapplied_default = true;
                    }
                }

                if is_valid_mc_username(&ev.profile.name) {
                    record_pre_login_decision(
                        &decisions,
                        uuid,
                        PreLoginDecision::NeedsFetch {
                            skin_name: ev.profile.name.clone(),
                            fallback_to_default: true,
                            preapplied_default,
                        },
                    );
                } else if !preapplied_default {
                    if let Some(def_skin) = cfg.valid_default_skin() {
                        record_pre_login_decision(
                            &decisions,
                            uuid,
                            PreLoginDecision::NeedsFetch {
                                skin_name: def_skin.to_string(),
                                fallback_to_default: false,
                                preapplied_default: false,
                            },
                        );
                    } else {
                        record_pre_login_decision(&decisions, uuid, PreLoginDecision::Skip);
                    }
                } else {
                    record_pre_login_decision(&decisions, uuid, PreLoginDecision::AppliedFromCache);
                }
            });
        }

        // 2. PlayerJoinEvent (Normal): schedule async fetch if cache missed during PreLogin.
        {
            let config = Arc::clone(&self.config);
            let storage = Arc::clone(&self.storage);
            let decisions = Arc::clone(&self.pre_login_decisions);
            let worker_ref = Arc::clone(&self.worker);
            let player_seq = Arc::clone(&self.player_seq);
            let deferred_applies = Arc::clone(&self.deferred_applies);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);

            ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Normal, move |ev| {
                let decision = decisions.remove(&ev.uuid).map(|(_, (d, _))| d);
                let cfg = config.read().clone();
                if !cfg.enabled {
                    return;
                }

                let task = match decision {
                    Some(
                        PreLoginDecision::KeepExisting
                        | PreLoginDecision::AppliedFromCache
                        | PreLoginDecision::Skip,
                    ) => None,
                    Some(PreLoginDecision::NeedsFetch {
                        skin_name,
                        fallback_to_default,
                        preapplied_default,
                    }) => Some((skin_name, fallback_to_default, preapplied_default)),
                    None => {
                        // Direct PlayerJoinEvent without prior PreLogin (e.g. unit test harness).
                        let has_existing = server.get_player_skin(ev.uuid).is_some();
                        let custom_override = storage.get_override(ev.uuid);
                        let is_locked = services
                            .get::<Arc<dyn AuthApi>>()
                            .is_some_and(|a| a.is_locked(ev.uuid));
                        if has_existing
                            && !cfg.overwrite_existing_textures
                            && custom_override.is_none()
                        {
                            None
                        } else if let Some(ov) = custom_override {
                            if let Some(tex) = storage.get_valid_cached(&ov, cfg.cache_ttl_secs) {
                                if is_locked {
                                    let seq = bump_seq(&player_seq, ev.uuid);
                                    deferred_applies.insert(ev.uuid, (seq, tex));
                                } else {
                                    let _ = server.set_player_skin(ev.uuid, tex.value, tex.signature);
                                }
                                None
                            } else if is_valid_mc_username(&ov) {
                                Some((ov, false, false))
                            } else {
                                None
                            }
                        } else if cfg.restore_on_join && is_valid_mc_username(&ev.username) {
                            if let Some(tex) =
                                storage.get_valid_cached(&ev.username, cfg.cache_ttl_secs)
                            {
                                if is_locked {
                                    let seq = bump_seq(&player_seq, ev.uuid);
                                    deferred_applies.insert(ev.uuid, (seq, tex));
                                } else {
                                    let _ = server.set_player_skin(ev.uuid, tex.value, tex.signature);
                                }
                                None
                            } else {
                                Some((ev.username.clone(), true, false))
                            }
                        } else {
                            None
                        }
                    }
                };

                if let Some((skin_name, fallback_to_default, preapplied_default)) = task {
                    let seq = bump_seq(&player_seq, ev.uuid);
                    if let Some(w) = worker_ref.read().clone() {
                        let _ = w.submit(
                            &skin_name,
                            false,
                            FetchWaiter {
                                target_uuid: ev.uuid,
                                target_name: ev.username.clone(),
                                requested_skin: skin_name.clone(),
                                expected_seq: seq,
                                notify_sender: None,
                                persist_override: false,
                                fallback_to_default,
                                preapplied_default,
                                clear_if_not_found: false,
                                is_admin_set: false,
                            },
                        );
                    }
                }
            });
        }

        // 2b. PlayerAuthSuccessEvent (Normal): apply any skin deferred while the player was locked.
        {
            let deferred_applies = Arc::clone(&self.deferred_applies);
            let player_seq = Arc::clone(&self.player_seq);
            let server = Arc::clone(&ctx.server);
            ctx.register_listener::<PlayerAuthSuccessEvent, _>(EventPriority::Normal, move |ev| {
                if let Some((_, (seq, tex))) = deferred_applies.remove(&ev.uuid) {
                    if player_seq.get(&ev.uuid).is_some_and(|s| *s == seq)
                        && server.get_player(ev.uuid).is_some()
                    {
                        let _ = server.set_player_skin(ev.uuid, tex.value, tex.signature);
                    }
                }
            });
        }

        // 3. PlayerQuitEvent (Normal): invalidate in-flight fetch sequence and free per-player entries.
        {
            let decisions = Arc::clone(&self.pre_login_decisions);
            let player_seq = Arc::clone(&self.player_seq);
            let deferred_applies = Arc::clone(&self.deferred_applies);
            let cooldowns = Arc::clone(&self.cooldowns);
            let config = Arc::clone(&self.config);
            ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Normal, move |ev| {
                decisions.remove(&ev.uuid);
                player_seq.remove(&ev.uuid);
                deferred_applies.remove(&ev.uuid);
                let cooldown_secs = config.read().command_cooldown_secs;
                let now = Instant::now();
                cooldowns.remove_if(&ev.uuid, |_, ts| {
                    cooldown_secs == 0
                        || now.saturating_duration_since(*ts).as_secs() >= cooldown_secs
                });
            });
        }

        // 3b. Periodic sweep of expired cooldowns, stale pre-login decisions, and expired cached skins.
        {
            let decisions = Arc::clone(&self.pre_login_decisions);
            let cooldowns = Arc::clone(&self.cooldowns);
            let config = Arc::clone(&self.config);
            let storage = Arc::clone(&self.storage);
            ctx.schedule_timer(CLEANUP_INTERVAL_TICKS, CLEANUP_INTERVAL_TICKS, move |_srv| {
                let now = Instant::now();
                decisions.retain(|_, (_, ts)| now.saturating_duration_since(*ts).as_secs() < 60);
                let cooldown_secs = config.read().command_cooldown_secs;
                if cooldown_secs == 0 {
                    cooldowns.clear();
                } else {
                    cooldowns.retain(|_, ts| {
                        now.saturating_duration_since(*ts).as_secs() < cooldown_secs
                    });
                }
                let _ = storage.prune_expired();
            });
        }

        // 4. Register `/skin` (aliases `sr`, `skins`).
        ctx.register_command(Arc::new(SkinCommand {
            config: Arc::clone(&self.config),
            config_path: Arc::clone(&self.config_path),
            storage: Arc::clone(&self.storage),
            worker: Arc::clone(&self.worker),
            player_seq: Arc::clone(&self.player_seq),
            cooldowns: Arc::clone(&self.cooldowns),
            language: ctx.server.language(),
        }));

        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        if let Some(worker) = self.worker.write().take() {
            worker.shutdown();
        }
        self.storage.stop_and_flush();
        self.pre_login_decisions.clear();
        self.player_seq.clear();
        self.deferred_applies.clear();
        self.cooldowns.clear();
        Ok(())
    }
}

declare_plugin!(SkinsPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{
        parse_ashcon_response, parse_mojang_profile_response, parse_mojang_uuid_response,
    };
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{
        BungeeApi, CommandDispatchResult, CommandSender, DefaultPermissionManager,
        PermissionProvider, PlayerSnapshot, PluginManager, ServerHandle, ServiceRegistry,
    };
    use a05777mc_types::{EntityId, GameProfile, Location};
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn sock() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565)
    }

    struct MockSkinProvider {
        skins: RwLock<HashMap<String, Option<SkinTexture>>>,
        call_count: AtomicUsize,
        delay: Duration,
    }

    impl MockSkinProvider {
        fn new() -> Self {
            Self {
                skins: RwLock::new(HashMap::new()),
                call_count: AtomicUsize::new(0),
                delay: Duration::ZERO,
            }
        }

        fn with_delay(delay: Duration) -> Self {
            Self {
                skins: RwLock::new(HashMap::new()),
                call_count: AtomicUsize::new(0),
                delay,
            }
        }

        fn insert(&self, name: &str, value: &str, signature: &str) {
            self.skins.write().insert(
                name.to_ascii_lowercase(),
                Some(SkinTexture {
                    value: value.to_string(),
                    signature: signature.to_string(),
                }),
            );
        }

        fn calls(&self) -> usize {
            self.call_count.load(Ordering::SeqCst)
        }
    }

    impl SkinProvider for MockSkinProvider {
        fn fetch_skin(&self, username: &str) -> anyhow::Result<Option<SkinTexture>> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            Ok(self
                .skins
                .read()
                .get(&username.to_ascii_lowercase())
                .cloned()
                .flatten())
        }
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        pred()
    }

    #[test]
    fn config_parsing_defaults_and_workspace_toml() {
        let workspace_toml = include_str!("../../../config/skins.toml");
        let parsed = SkinsConfig::from_toml_str(workspace_toml).unwrap();
        assert_eq!(parsed, SkinsConfig::default());
        assert!(parsed.enabled);
        assert!(parsed.restore_on_join);
        assert!(!parsed.overwrite_existing_textures);
        assert_eq!(parsed.cache_ttl_secs, 21_600);
        assert_eq!(parsed.command_cooldown_secs, 10);
        assert_eq!(parsed.http_timeout_secs, 5);
        assert!(parsed.fallback_api_enabled);
        assert!(parsed.default_skin.is_empty());

        // Timeout clamping & invalid default_skin sanitization
        let custom = SkinsConfig::from_toml_str(
            r#"
            http_timeout_secs = 999
            default_skin = "bad name!"
            "#,
        )
        .unwrap();
        assert_eq!(custom.http_timeout_secs, 30);
        assert!(custom.default_skin.is_empty());

        assert!(is_valid_mc_username("Notch"));
        assert!(is_valid_mc_username("a_12345678901234"));
        assert!(!is_valid_mc_username(""));
        assert!(!is_valid_mc_username("toolongusername17"));
        assert!(!is_valid_mc_username("../etc/passwd"));
        assert!(!is_valid_mc_username("bad name"));
    }

    #[test]
    fn mojang_and_ashcon_json_parsers_and_http_429_fallback_and_size_limit() {
        assert_eq!(
            parse_mojang_uuid_response(br#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}"#)
                .unwrap(),
            "069a79f444e94726a5befca90e38aaf5"
        );
        assert!(parse_mojang_uuid_response(br#"{"id":"short"}"#).is_err());

        let tex = parse_mojang_profile_response(
            br#"{"id":"069a79f444e94726a5befca90e38aaf5","properties":[{"name":"textures","value":"VAL_M","signature":"SIG_M"}]}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            tex,
            SkinTexture {
                value: "VAL_M".to_string(),
                signature: "SIG_M".to_string(),
            }
        );
        // Unsigned textures property must be rejected
        assert_eq!(
            parse_mojang_profile_response(
                br#"{"properties":[{"name":"textures","value":"VAL_ONLY"}]}"#
            )
            .unwrap(),
            None
        );

        let ash = parse_ashcon_response(
            br#"{"textures":{"raw":{"value":"VAL_A","signature":"SIG_A"}}}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            ash,
            SkinTexture {
                value: "VAL_A".to_string(),
                signature: "SIG_A".to_string(),
            }
        );

        // Local mock HTTP server testing Mojang 429 -> Ashcon fallback and 64 KiB body cap
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_thread = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buf = [0u8; 1024];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let resp = if req.starts_with("GET /mojang-profile/RateLimited ") {
                    "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                } else if req.starts_with("GET /ashcon/RateLimited ") {
                    let body = r#"{"textures":{"raw":{"value":"ASH_VAL","signature":"ASH_SIG"}}}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else if req.starts_with("GET /mojang-profile/HugeBody ") {
                    let big = "A".repeat((MAX_SKIN_HTTP_BODY_BYTES as usize) + 256);
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big}",
                        big.len()
                    )
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let cfg = Arc::new(RwLock::new(SkinsConfig::default()));
        let provider = MojangSkinProvider::with_base_urls(
            cfg,
            format!("http://{addr}/mojang-profile"),
            format!("http://{addr}/mojang-session"),
            format!("http://{addr}/ashcon"),
        );

        // 1. Mojang 429 falls back cleanly to Ashcon
        let res = provider.fetch_skin("RateLimited").unwrap().unwrap();
        assert_eq!(res.value, "ASH_VAL");
        assert_eq!(res.signature, "ASH_SIG");

        // 2. Oversized body (> 64 KiB) is rejected
        assert!(provider.fetch_skin("HugeBody").is_err());

        // 3. Invalid username is rejected without hitting network
        assert!(provider.fetch_skin("invalid user!").is_err());

        let _ = server_thread.join();
    }

    #[test]
    fn prelogin_cache_injection_miss_async_refresh_dedup_and_premium_preservation() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("skins_cache.json");
        let provider = Arc::new(MockSkinProvider::with_delay(Duration::from_millis(30)));
        provider.insert("Notch", "NOTCH_VAL", "NOTCH_SIG");
        provider.insert("CacheHitUser", "CACHED_VAL", "CACHED_SIG");

        let plugin = SkinsPlugin::with_config_and_provider(
            SkinsConfig::default(),
            &data_path,
            Arc::clone(&provider) as Arc<dyn SkinProvider>,
        );
        // Seed CacheHitUser in storage before enabling
        plugin.storage().put_cached(
            "CacheHitUser",
            SkinTexture {
                value: "CACHED_VAL".to_string(),
                signature: "CACHED_SIG".to_string(),
            },
        );
        plugin.storage().flush_if_dirty();

        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server_dyn))
            .unwrap();

        // 1. Cache-hit player gets textures injected directly in PlayerPreLoginEvent (zero HTTP!)
        let mut pre_hit = PlayerPreLoginEvent {
            profile: GameProfile::offline("CacheHitUser"),
            remote_addr: sock(),
            bungee_forwarded: false,
            kick_reason: None,
            cancelled: false,
        };
        let hit_uuid = pre_hit.profile.uuid;
        manager.events().fire(&mut pre_hit);
        assert!(pre_hit
            .profile
            .properties
            .iter()
            .any(|p| p.name == "textures"
                && p.value == "CACHED_VAL"
                && p.signature.as_deref() == Some("CACHED_SIG")));
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            hit_uuid,
            "CacheHitUser",
            Location::default(),
            sock(),
        ));
        let mut join_hit = PlayerJoinEvent {
            uuid: hit_uuid,
            username: "CacheHitUser".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut join_hit);
        assert_eq!(provider.calls(), 0, "cache hit must not call SkinProvider");

        // 2. Premium/BungeeCord player with existing textures is NOT overwritten
        let mut premium_profile = GameProfile::offline("Notch");
        premium_profile.uuid = Uuid::new_v4();
        premium_profile.properties.push(ProfileProperty {
            name: "textures".to_string(),
            value: "ORIG_PREMIUM_VAL".to_string(),
            signature: Some("ORIG_PREMIUM_SIG".to_string()),
        });
        let prem_uuid = premium_profile.uuid;
        let mut pre_prem = PlayerPreLoginEvent {
            profile: premium_profile,
            remote_addr: sock(),
            bungee_forwarded: true,
            kick_reason: None,
            cancelled: false,
        };
        manager.events().fire(&mut pre_prem);
        assert_eq!(pre_prem.profile.properties[0].value, "ORIG_PREMIUM_VAL");
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            prem_uuid,
            "Notch",
            Location::default(),
            sock(),
        ));
        server.seed_player_skin(prem_uuid, "ORIG_PREMIUM_VAL", Some("ORIG_PREMIUM_SIG".to_string()));
        let mut join_prem = PlayerJoinEvent {
            uuid: prem_uuid,
            username: "Notch".to_string(),
            join_message: None,
        };
        manager.events().fire(&mut join_prem);
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(
            server.get_player_skin(prem_uuid),
            Some((
                "ORIG_PREMIUM_VAL".to_string(),
                Some("ORIG_PREMIUM_SIG".to_string())
            ))
        );
        assert_eq!(provider.calls(), 0);

        // 3. Cache-miss concurrent logins with same username deduplicate to ONE provider call!
        let u_a = Uuid::new_v4();
        let u_b = Uuid::new_v4();
        for (eid, u) in [(3, u_a), (4, u_b)] {
            let mut pre = PlayerPreLoginEvent {
                profile: GameProfile::new(u, "Notch"),
                remote_addr: sock(),
                bungee_forwarded: false,
                kick_reason: None,
                cancelled: false,
            };
            manager.events().fire(&mut pre);
            assert!(pre.profile.properties.is_empty());
            server.add_player(PlayerSnapshot::new(
                EntityId(eid),
                u,
                "Notch",
                Location::default(),
                sock(),
            ));
            let mut join = PlayerJoinEvent {
                uuid: u,
                username: "Notch".to_string(),
                join_message: None,
            };
            manager.events().fire(&mut join);
        }

        assert!(wait_until(Duration::from_secs(2), || {
            server.get_player_skin(u_a).is_some() && server.get_player_skin(u_b).is_some()
        }));
        assert_eq!(
            server.get_player_skin(u_a),
            Some(("NOTCH_VAL".to_string(), Some("NOTCH_SIG".to_string())))
        );
        assert_eq!(
            server.get_player_skin(u_b),
            Some(("NOTCH_VAL".to_string(), Some("NOTCH_SIG".to_string())))
        );
        assert_eq!(
            provider.calls(),
            1,
            "concurrent cache-miss logins for same skin must deduplicate into 1 provider call"
        );

        manager.disable_all();

        // 4. Verify persistence wrote `skins_cache.json` cleanly
        let persisted_raw = std::fs::read_to_string(&data_path).unwrap();
        let persisted: SkinStorageFile = serde_json::from_str(&persisted_raw).unwrap();
        assert!(persisted.skin_cache.contains_key("notch"));
        assert!(persisted.skin_cache.contains_key("cachehituser"));
    }

    #[test]
    fn skin_commands_cooldown_admin_update_clear_reload_and_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("skins.toml");
        let data_path = dir.path().join("skins_cache.json");
        std::fs::write(
            &cfg_path,
            "enabled = true\nrestore_on_join = true\ncommand_cooldown_secs = 60\ncache_ttl_secs = 3600\n",
        )
        .unwrap();

        let provider = Arc::new(MockSkinProvider::new());
        provider.insert("Notch", "NOTCH_V1", "NOTCH_S1");
        provider.insert("Jeb_", "JEB_V1", "JEB_S1");
        provider.insert("Player1", "P1_OWN_V", "P1_OWN_S");

        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let perms = Arc::new(DefaultPermissionManager::new());
        let perms_dyn: Arc<dyn PermissionProvider> = Arc::clone(&perms) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&server_dyn));
        let services = Arc::new(ServiceRegistry::new());

        let u_player = Uuid::new_v4();
        let u_admin = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(10),
            u_player,
            "Player1",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(11),
            u_admin,
            "Admin1",
            Location::default(),
            sock(),
        ));
        perms.grant_permission(u_admin, PERM_SKINS_ADMIN);

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(SkinsPlugin::with_paths_and_provider(
                &cfg_path,
                &data_path,
                Arc::clone(&provider) as Arc<dyn SkinProvider>,
            )))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server_dyn))
            .unwrap();

        let run_cmd = |sender: CommandSender, line: &str| {
            manager.commands().dispatch_with_services(
                sender,
                line,
                Arc::clone(&server_dyn),
                Arc::clone(&perms_dyn),
                bungee.clone(),
                Arc::clone(&services),
            )
        };

        let p_sender = CommandSender::Player {
            uuid: u_player,
            name: "Player1".to_string(),
        };
        let a_sender = CommandSender::Player {
            uuid: u_admin,
            name: "Admin1".to_string(),
        };

        // 1. Invalid username rejected without consuming cooldown
        assert_eq!(
            run_cmd(p_sender.clone(), "skin invalid!name"),
            CommandDispatchResult::Executed
        );
        assert!(server
            .sent_messages()
            .last()
            .unwrap()
            .1
            .to_plain_text()
            .contains("无效的皮肤名称"));

        // 2. `/skin Notch` fetches and applies skin
        assert_eq!(
            run_cmd(p_sender.clone(), "skin Notch"),
            CommandDispatchResult::Executed
        );
        assert!(wait_until(Duration::from_secs(2), || {
            server.get_player_skin(u_player)
                == Some(("NOTCH_V1".to_string(), Some("NOTCH_S1".to_string())))
        }));

        // 3. Immediate second `/skin Jeb_` blocked by 60s cooldown
        server.clear_recorded();
        assert_eq!(
            run_cmd(p_sender.clone(), "sr Jeb_"),
            CommandDispatchResult::Executed
        );
        assert!(server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == u_player && m.to_plain_text().contains("冷却中")));

        // 4. Non-admin denied `/skin set` and `/skin reload`
        server.clear_recorded();
        assert_eq!(
            run_cmd(p_sender.clone(), "skin reload"),
            CommandDispatchResult::Executed
        );
        assert!(server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == u_player && m.to_plain_text().contains("没有权限")));

        // 5. Admin `/skin set Player1 Jeb_` works immediately (bypasses cooldown)
        assert_eq!(
            run_cmd(a_sender.clone(), "skin set Player1 Jeb_"),
            CommandDispatchResult::Executed
        );
        assert!(wait_until(Duration::from_secs(2), || {
            server.get_player_skin(u_player)
                == Some(("JEB_V1".to_string(), Some("JEB_S1".to_string())))
        }));

        // 6. Hot-reload config with cooldown = 0 via `/skin reload`
        std::fs::write(
            &cfg_path,
            "enabled = true\nrestore_on_join = true\ncommand_cooldown_secs = 0\ncache_ttl_secs = 3600\n",
        )
        .unwrap();
        server.clear_recorded();
        assert_eq!(
            run_cmd(a_sender.clone(), "skin reload"),
            CommandDispatchResult::Executed
        );
        assert!(server
            .sent_messages()
            .iter()
            .any(|(u, m)| *u == u_admin && m.to_plain_text().contains("热重载")));

        // 7. `/skin update` bypasses cache and fetches updated texture for current override (`Jeb_`)
        provider.insert("Jeb_", "JEB_V2", "JEB_S2");
        assert_eq!(
            run_cmd(p_sender.clone(), "skin update"),
            CommandDispatchResult::Executed
        );
        assert!(wait_until(Duration::from_secs(2), || {
            server.get_player_skin(u_player)
                == Some(("JEB_V2".to_string(), Some("JEB_S2".to_string())))
        }));

        // 8. `/skin clear` removes override and restores Player1's own Mojang skin
        assert_eq!(
            run_cmd(p_sender.clone(), "skin clear"),
            CommandDispatchResult::Executed
        );
        assert!(wait_until(Duration::from_secs(2), || {
            server.get_player_skin(u_player)
                == Some(("P1_OWN_V".to_string(), Some("P1_OWN_S".to_string())))
        }));

        // 9. Admin `/skin set` persists override, then disable_all flushes JSON to disk
        assert_eq!(
            run_cmd(a_sender.clone(), "skin set Player1 Notch"),
            CommandDispatchResult::Executed
        );
        assert_eq!(
            server.get_player_skin(u_player),
            Some(("NOTCH_V1".to_string(), Some("NOTCH_S1".to_string())))
        );

        // 10. Tab completion checks
        let p_tab = manager.commands().tab_complete(
            p_sender,
            "skin ",
            Arc::clone(&server_dyn),
            Arc::clone(&perms_dyn),
            bungee.clone(),
        );
        assert!(p_tab.contains(&"update".to_string()));
        assert!(p_tab.contains(&"clear".to_string()));
        assert!(!p_tab.contains(&"reload".to_string()));

        let a_tab = manager.commands().tab_complete(
            a_sender,
            "skin ",
            Arc::clone(&server_dyn),
            Arc::clone(&perms_dyn),
            bungee,
        );
        assert!(a_tab.contains(&"set".to_string()));
        assert!(a_tab.contains(&"reload".to_string()));

        manager.disable_all();

        let disk: SkinStorageFile =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(
            disk.player_overrides.get(&u_player).map(String::as_str),
            Some("Notch")
        );
        assert_eq!(disk.skin_cache["jeb_"].value, "JEB_V2");
    }

    fn find_cdylib_path() -> PathBuf {
        let lib_name = format!(
            "{}a05777mc_skins.{}",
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
            .args(["build", "--lib", "-p", "a05777mc-skins"])
            .status()
            .expect("failed to build a05777mc-skins cdylib");
        assert!(status.success(), "cargo build --lib -p a05777mc-skins failed");

        locate().unwrap_or_else(|| panic!("could not locate compiled cdylib {lib_name}"))
    }

    #[test]
    fn dynamic_cdylib_loading_and_cache_injection() {
        let cdylib_path = find_cdylib_path();
        let dir = tempfile::tempdir().unwrap();
        let plugin_data_dir = dir.path().join("a05777mc-skins");
        std::fs::create_dir_all(&plugin_data_dir).unwrap();
        std::fs::write(
            plugin_data_dir.join("skins.toml"),
            "enabled = true\nrestore_on_join = true\ncache_ttl_secs = 21600\n",
        )
        .unwrap();

        let mut cache_file = SkinStorageFile::default();
        cache_file.skin_cache.insert(
            "dynamictest".to_string(),
            CachedSkinEntry {
                value: "DYN_SKIN_VAL".to_string(),
                signature: "DYN_SKIN_SIG".to_string(),
                fetched_at_unix: storage::unix_now_secs(),
            },
        );
        std::fs::write(
            plugin_data_dir.join("skins_cache.json"),
            serde_json::to_string_pretty(&cache_file).unwrap(),
        )
        .unwrap();

        let server = Arc::new(MockServerHandle::new());
        let server_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let mut manager = PluginManager::new();
        let meta = manager.load_dynamic_file(&cdylib_path).unwrap();
        assert_eq!(meta.id, "a05777mc-skins");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager.enable_all(dir.path(), server_dyn).unwrap();

        let mut pre = PlayerPreLoginEvent {
            profile: GameProfile::offline("DynamicTest"),
            remote_addr: sock(),
            bungee_forwarded: false,
            kick_reason: None,
            cancelled: false,
        };
        manager.events().fire(&mut pre);
        assert!(pre
            .profile
            .properties
            .iter()
            .any(|p| p.name == "textures"
                && p.value == "DYN_SKIN_VAL"
                && p.signature.as_deref() == Some("DYN_SKIN_SIG")));

        manager.disable_all();
        assert_eq!(manager.events().total_listeners(), 0);
    }

    #[test]
    fn english_mode_skin_commands_and_worker_messages_have_zero_cjk() {
        fn has_cjk(s: &str) -> bool {
            s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
        }

        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("skins_en.json");
        let provider = Arc::new(MockSkinProvider::new());
        provider.insert("Dream", "DREAM_VAL", "DREAM_SIG");

        let cfg = SkinsConfig {
            enabled: true,
            restore_on_join: true,
            command_cooldown_secs: 30,
            ..SkinsConfig::default()
        };

        let server = Arc::new(MockServerHandle::with_language(
            a05777mc_types::ServerLanguage::En,
        ));
        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(SkinsPlugin::with_config_and_provider(
                cfg,
                &data_path,
                Arc::clone(&provider) as Arc<dyn SkinProvider>,
            )))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let perms: Arc<dyn PermissionProvider> = Arc::new(DefaultPermissionManager::new());
        let srv_dyn: Arc<dyn ServerHandle> = Arc::clone(&server) as Arc<dyn ServerHandle>;
        let bungee = BungeeApi::new(Arc::clone(&srv_dyn));

        let alice = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::default(),
            sock(),
        ));
        let sender = CommandSender::Player {
            uuid: alice,
            name: "Alice".to_string(),
        };

        // 1. `/skin` help
        server.clear_recorded();
        assert_eq!(
            manager.commands().dispatch_with_services(
                sender.clone(),
                "/skin",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms),
                bungee.clone(),
                Arc::clone(manager.services()),
            ),
            CommandDispatchResult::Executed
        );
        let help_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .map(|(_, m)| m.to_plain_text())
            .collect();
        assert!(help_msgs.iter().any(|m| m.contains("[Skins] Command Usage:")));
        assert!(help_msgs.iter().all(|m| !has_cjk(m)), "help_msgs: {help_msgs:?}");

        // 2. `/skin Dream` (async fetch + applied)
        server.clear_recorded();
        assert_eq!(
            manager.commands().dispatch_with_services(
                sender.clone(),
                "/skin Dream",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms),
                bungee.clone(),
                Arc::clone(manager.services()),
            ),
            CommandDispatchResult::Executed
        );
        for _ in 0..40 {
            if server.get_player_skin(alice).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        assert_eq!(
            server.get_player_skin(alice),
            Some(("DREAM_VAL".to_string(), Some("DREAM_SIG".to_string())))
        );
        let set_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .map(|(_, m)| m.to_plain_text())
            .collect();
        assert!(set_msgs.iter().any(|m| m.contains("[Skins]") && m.contains("Dream")));
        assert!(set_msgs.iter().all(|m| !has_cjk(m)), "set_msgs: {set_msgs:?}");

        // 3. Cooldown reply in English
        server.clear_recorded();
        assert_eq!(
            manager.commands().dispatch_with_services(
                sender,
                "/skin clear",
                Arc::clone(&srv_dyn),
                Arc::clone(&perms),
                bungee,
                Arc::clone(manager.services()),
            ),
            CommandDispatchResult::Executed
        );
        let cd_msgs: Vec<String> = server
            .sent_messages()
            .into_iter()
            .map(|(_, m)| m.to_plain_text())
            .collect();
        assert!(cd_msgs.iter().any(|m| m.contains("[Skins] Please wait")));
        assert!(cd_msgs.iter().all(|m| !has_cjk(m)), "cd_msgs: {cd_msgs:?}");

        manager.disable_all();
    }

    #[test]
    fn cache_pruning_and_quit_cleanup_prevent_unbounded_growth() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("prune_cache.json");
        let storage = Arc::new(SkinStorage::new(data_path.clone()));
        storage.set_cache_ttl_secs(60);
        storage.start_background_flusher();

        let now = storage::unix_now_secs();
        storage.put_cached_with_timestamp(
            "ExpiredSkin",
            SkinTexture {
                value: "OLD_V".to_string(),
                signature: "OLD_S".to_string(),
            },
            now.saturating_sub(3600),
        );
        storage.put_cached_with_timestamp(
            "FreshSkin",
            SkinTexture {
                value: "NEW_V".to_string(),
                signature: "NEW_S".to_string(),
            },
            now,
        );

        let removed = storage.prune_expired();
        assert_eq!(removed, 1);
        let names = storage.cached_skin_names();
        assert_eq!(names, vec!["freshskin".to_string()]);
        storage.stop_and_flush();
        let disk: SkinStorageFile =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(disk.skin_cache.len(), 1);
        assert!(disk.skin_cache.contains_key("freshskin"));

        // Verify PlayerQuitEvent frees `player_seq` entry instead of leaking it
        let provider = Arc::new(MockSkinProvider::new());
        let plugin = SkinsPlugin::with_config_and_provider(
            SkinsConfig::default(),
            dir.path().join("quit_cleanup.json"),
            provider,
        );
        let player_seq = Arc::clone(&plugin.player_seq);
        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let u = Uuid::new_v4();
        let seq1 = bump_seq(&player_seq, u);
        assert!(player_seq.contains_key(&u));
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: u,
            username: "Leaver".to_string(),
            quit_message: None,
        });
        assert!(
            !player_seq.contains_key(&u),
            "PlayerQuitEvent must remove player_seq entry to avoid leaks"
        );
        // Rejoining immediately generates a strictly higher global seq (ABA-safe!)
        let seq2 = bump_seq(&player_seq, u);
        assert!(seq2 > seq1);

        manager.disable_all();
    }

    #[test]
    fn locked_player_async_skin_apply_is_deferred_until_auth_success_and_cleaned_on_quit() {
        struct LockableAuth {
            locked: DashMap<Uuid, bool>,
        }

        impl AuthApi for LockableAuth {
            fn is_authenticated(&self, uuid: Uuid) -> bool {
                !self.is_locked(uuid)
            }

            fn is_locked(&self, uuid: Uuid) -> bool {
                self.locked.get(&uuid).is_some_and(|v| *v)
            }

            fn is_registered(&self, _username: &str) -> bool {
                true
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("deferred_skins.json");
        let provider = Arc::new(MockSkinProvider::with_delay(Duration::from_millis(25)));
        provider.insert("Notch", "NOTCH_VAL", "NOTCH_SIG");
        provider.insert("Dinnerbone", "DB_VAL", "DB_SIG");

        let plugin = SkinsPlugin::with_config_and_provider(
            SkinsConfig::default(),
            &data_path,
            Arc::clone(&provider) as Arc<dyn SkinProvider>,
        );
        let deferred_ref = Arc::clone(&plugin.deferred_applies);
        let storage_ref = Arc::clone(plugin.storage());

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let auth = Arc::new(LockableAuth {
            locked: DashMap::new(),
        });
        manager
            .services()
            .register(Arc::clone(&auth) as Arc<dyn AuthApi>);

        // 1. Locked player joins on cache miss -> fetch caches texture & defers apply until auth!
        let u1 = Uuid::new_v4();
        auth.locked.insert(u1, true);
        let mut pre1 = PlayerPreLoginEvent {
            profile: GameProfile::new(u1, "Notch"),
            remote_addr: sock(),
            bungee_forwarded: false,
            kick_reason: None,
            cancelled: false,
        };
        manager.events().fire(&mut pre1);
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            u1,
            "Notch",
            Location::default(),
            sock(),
        ));
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: u1,
            username: "Notch".to_string(),
            join_message: None,
        });

        assert!(
            wait_until(Duration::from_secs(2), || deferred_ref.contains_key(&u1)),
            "worker must record deferred skin apply while player is locked"
        );
        // Texture is cached in storage, yet server skin is NOT applied while locked!
        assert!(storage_ref.get_valid_cached("Notch", 3600).is_some());
        assert!(
            server.get_player_skin(u1).is_none(),
            "locked player must not receive set_player_skin before authentication"
        );

        // Unlock & fire PlayerAuthSuccessEvent -> deferred skin applies immediately!
        auth.locked.insert(u1, false);
        manager.events().fire(&mut PlayerAuthSuccessEvent {
            uuid: u1,
            username: "Notch".to_string(),
            resumed_session: false,
        });
        assert_eq!(
            server.get_player_skin(u1),
            Some(("NOTCH_VAL".to_string(), Some("NOTCH_SIG".to_string())))
        );
        assert!(!deferred_ref.contains_key(&u1));

        // 2. Locked player who quits before login has deferred entry dropped (zero leaks).
        let u2 = Uuid::new_v4();
        auth.locked.insert(u2, true);
        let mut pre2 = PlayerPreLoginEvent {
            profile: GameProfile::new(u2, "Dinnerbone"),
            remote_addr: sock(),
            bungee_forwarded: false,
            kick_reason: None,
            cancelled: false,
        };
        manager.events().fire(&mut pre2);
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            u2,
            "Dinnerbone",
            Location::default(),
            sock(),
        ));
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: u2,
            username: "Dinnerbone".to_string(),
            join_message: None,
        });
        assert!(wait_until(Duration::from_secs(2), || {
            deferred_ref.contains_key(&u2)
        }));
        assert!(server.get_player_skin(u2).is_none());

        manager.events().fire(&mut PlayerQuitEvent {
            uuid: u2,
            username: "Dinnerbone".to_string(),
            quit_message: None,
        });
        assert!(
            !deferred_ref.contains_key(&u2),
            "PlayerQuitEvent must clear deferred_applies to avoid leaks"
        );
        // Even a stray PlayerAuthSuccessEvent after quit must not apply anything.
        auth.locked.insert(u2, false);
        manager.events().fire(&mut PlayerAuthSuccessEvent {
            uuid: u2,
            username: "Dinnerbone".to_string(),
            resumed_session: false,
        });
        assert!(server.get_player_skin(u2).is_none());

        manager.disable_all();
    }
}
