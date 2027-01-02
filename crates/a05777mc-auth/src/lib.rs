//! AuthMe-style account registration, password authentication, session resume, and pre-login
//! lockdown plugin (`AuthPlugin`) for a05777MC, usable both statically and as a `cdylib`
//! (`.so`/`.dylib`/`.dll`).

pub mod api;
pub mod command;
pub mod config;
pub mod crypto;
pub mod messages;
pub mod session;
pub mod storage;

pub use api::{AuthApi, AUTH_API_SCHEMA_ID};
pub use config::{
    is_valid_mc_username, AuthConfig, DEFAULT_CONFIG_PATH, DEFAULT_DATA_PATH, PERM_AUTH_ADMIN,
};
pub use crypto::PasswordValidationError;
pub use session::{canonical_ip, EFFECT_BLINDNESS, LOGOUT_COOLDOWN_SECS};
pub use storage::{AuthAccount, AuthStorage, AuthStorageFile, RegisterError};

use crate::session::AuthState;
use crate::storage::unix_now_secs;
use a05777mc_plugin::{
    declare_plugin, AnticheatPunishEvent, AnticheatViolationEvent, BlockBreakEvent,
    BlockPlaceEvent, EntityDismountEvent, EventPriority, InventoryClickEvent, PlayerChatEvent,
    PlayerCommandPreprocessEvent, PlayerDamageEvent, PlayerDropItemEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerItemConsumeEvent, PlayerJoinEvent,
    PlayerMoveEvent, PlayerPickupItemEvent, PlayerPreLoginEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerShootBowEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMessageEvent, PluginMetadata, ServerHandle, PLUGIN_API_VERSION,
};
use parking_lot::RwLock;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Repeating scheduler cadence (20 ticks = 1 second at 20 TPS) for locked-player timeout checks,
/// reminders, and anticheat movement exemption refreshes.
const LOCKED_TICK_PERIOD_TICKS: u64 = 20;

/// Purge expired brute-force failure and cooldown entries once every 60 timer invocations (~60s).
const FAILURE_PURGE_EVERY_CALLS: u64 = 60;

/// AuthMe-style player authentication and pre-login lockdown plugin.
pub struct AuthPlugin {
    allow_data_dir_fallback: bool,
    config_loaded_in_ctor: AtomicBool,
    state: Arc<AuthState>,
    server: RwLock<Option<Arc<dyn ServerHandle>>>,
}

impl Default for AuthPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthPlugin {
    /// Creates an [`AuthPlugin`] targeting default paths (`config/auth.toml` and `data/auth.json`)
    /// with dynamic `<data_dir>` fallback support for `cdylib` loading.
    pub fn new() -> Self {
        Self {
            allow_data_dir_fallback: true,
            config_loaded_in_ctor: AtomicBool::new(false),
            state: Arc::new(AuthState::new(
                Some(PathBuf::from(DEFAULT_CONFIG_PATH)),
                AuthConfig::default(),
                Arc::new(AuthStorage::new(PathBuf::from(DEFAULT_DATA_PATH))),
            )),
            server: RwLock::new(None),
        }
    }

    /// Creates an [`AuthPlugin`] bound to explicit `config_path` and `data_path`.
    pub fn with_paths(config_path: impl Into<PathBuf>, data_path: impl Into<PathBuf>) -> Self {
        let cfg_path = config_path.into();
        let existed = cfg_path.is_file();
        let cfg = AuthConfig::load_or_default(&cfg_path);
        Self {
            allow_data_dir_fallback: false,
            config_loaded_in_ctor: AtomicBool::new(existed),
            state: Arc::new(AuthState::new(
                Some(cfg_path),
                cfg,
                Arc::new(AuthStorage::new(data_path.into())),
            )),
            server: RwLock::new(None),
        }
    }

    /// Creates an [`AuthPlugin`] with an in-memory [`AuthConfig`] and explicit `data_path`.
    pub fn with_config(config: AuthConfig, data_path: impl Into<PathBuf>) -> Self {
        Self {
            allow_data_dir_fallback: false,
            config_loaded_in_ctor: AtomicBool::new(false),
            state: Arc::new(AuthState::new(
                None,
                config.normalized(),
                Arc::new(AuthStorage::new(data_path.into())),
            )),
            server: RwLock::new(None),
        }
    }

    /// Enables or disables synchronous inline PBKDF2 execution (for deterministic unit tests).
    /// Production instances default to asynchronous execution on the bounded OS crypto worker pool.
    pub fn set_sync_crypto(&self, sync: bool) {
        self.state.set_sync_crypto(sync);
    }

    /// Clears per-player `/logout` cooldown entries (unit test helper).
    #[cfg(test)]
    pub fn clear_logout_cooldowns(&self) {
        self.state.clear_logout_cooldowns();
    }

    /// Waits until all queued and active crypto worker jobs finish (unit test helper).
    #[cfg(test)]
    pub(crate) fn wait_crypto_idle(&self) {
        self.state.wait_crypto_idle();
    }

    /// Returns a snapshot of the active [`AuthConfig`].
    pub fn config(&self) -> AuthConfig {
        self.state.config()
    }

    /// Returns a reference to the backing [`AuthStorage`].
    pub fn storage(&self) -> &Arc<AuthStorage> {
        &self.state.storage
    }

    /// Returns `true` if `uuid` is currently online and authenticated.
    pub fn is_authenticated(&self, uuid: Uuid) -> bool {
        self.state.is_authenticated(uuid)
    }

    /// Returns `true` if `uuid` is currently online and locked awaiting authentication.
    pub fn is_locked(&self, uuid: Uuid) -> bool {
        self.state.is_locked(uuid)
    }
}

fn extract_command_label(command_line: &str) -> &str {
    let trimmed = command_line.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
    stripped.split_whitespace().next().unwrap_or("")
}

fn register_lockdown_listeners(ctx: &PluginContext, state: &Arc<AuthState>) {
    // 1. PlayerPreLoginEvent (Lowest): reject invalid usernames, locked-out (IP, account) pairs /
    //    spraying IPs, and exact-case spoofing.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerPreLoginEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_active(&*server) {
                return;
            }
            let lang = server.language();
            let username = ev.profile.name.as_str();
            if !is_valid_mc_username(username) {
                ev.cancelled = true;
                ev.kick_reason = Some(messages::invalid_username(lang));
                return;
            }

            let ip = canonical_ip(ev.remote_addr.ip());

            if let Some(remaining_secs) = state.failures.check_lockout(username, &ip) {
                ev.cancelled = true;
                ev.kick_reason = Some(messages::kick_locked_out(lang, remaining_secs));
                return;
            }

            let cfg = state.config();
            if cfg.enforce_exact_username_case {
                if let Some(existing_name) = state.storage.exact_case_conflict(username) {
                    ev.cancelled = true;
                    ev.kick_reason = Some(messages::kick_exact_case_mismatch(lang, &existing_name));
                }
            }
        });
    }

    // 2. PlayerJoinEvent (Highest): runs AFTER Lobby/hub Normal join listeners so hotbar items
    //    are snapshotted intact and Blindness is applied after Lobby effect clearing.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Highest, move |ev| {
            let live = server.get_player(ev.uuid);
            if !state.is_active(&*server) {
                if let Some(player) = live {
                    state.mark_authenticated_without_lockdown(
                        ev.uuid,
                        player.entity_id,
                        ev.username.clone(),
                        &*server,
                        false,
                    );
                }
                return;
            }

            let cfg = state.config();
            if cfg.enforce_exact_username_case {
                if let Some(existing) = state.storage.exact_case_conflict(&ev.username) {
                    let _ = server.kick_player(
                        ev.uuid,
                        messages::kick_exact_case_mismatch(server.language(), &existing),
                    );
                    return;
                }
            }

            let Some(player) = live else {
                return;
            };
            let ip = canonical_ip(player.remote_addr.ip());

            if cfg.session_enabled
                && cfg.session_timeout_seconds > 0
                && state
                    .storage
                    .can_resume_session(&ev.username, &ip, unix_now_secs())
            {
                let _ = state.storage.record_login(
                    &ev.username,
                    &ip,
                    None,
                    None,
                    cfg.effective_session_ttl_secs(),
                    unix_now_secs(),
                );
                state.mark_authenticated_without_lockdown(
                    ev.uuid,
                    player.entity_id,
                    ev.username.clone(),
                    &*server,
                    true,
                );
                let _ = server.send_message(ev.uuid, messages::session_resumed(server.language()));
                return;
            }

            state.enter_lockdown(ev.uuid, ev.username.clone(), ip, &*server);
        });
    }

    // 3. PlayerQuitEvent (Lowest): restore hidden inventory/gamemode before downstream quit
    //    listeners run (guarded by matching `entity_id` check) and clear session state.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Lowest, move |ev| {
            state.handle_quit(ev.uuid, &*server);
        });
    }

    // 4. PlayerRespawnEvent (Highest): update anchor and re-apply Blindness if restricted.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerRespawnEvent, _>(EventPriority::Highest, move |ev| {
            state.handle_respawn(ev.uuid, ev.respawn_location, &*server);
        });
    }

    // 5. PlayerWorldChangeEvent (Highest): when ALREADY locked, replace saved inventory/gamemode
    //    from the new world, re-hide inventory, downgrade Creative/Spectator, update anchor,
    //    re-apply Blindness, and refresh anticheat exemption.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Highest, move |ev| {
            state.handle_world_change(ev.uuid, &*server);
        });
    }

    // 6. PlayerMoveEvent (Lowest): fail-closed anchor check blocking XYZ displacement (including
    //    cumulative micro-steps and non-finite coords) while allowing smooth pure head rotation.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerMoveEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            if state.move_exceeds_anchor(ev.uuid, &ev.from, &ev.to) {
                ev.cancelled = true;
            }
        });
    }

    // 7. PlayerChatEvent (Lowest): fail-closed chat block while unauthenticated so accidental
    //    password leaks or spam cannot reach other players.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerChatEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 8. PlayerCommandPreprocessEvent (Lowest): fail-closed command filter allowing only
    //    configured pre-auth command labels using identical extraction to `CommandRegistry`.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerCommandPreprocessEvent, _>(
            EventPriority::Lowest,
            move |ev| {
                if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                    return;
                }
                let label = extract_command_label(&ev.command_line);
                let allowed =
                    !label.starts_with('/') && state.config().is_command_allowed_unauth(label);
                if !allowed {
                    ev.cancelled = true;
                    if let Some(is_registered) = state.should_send_command_block_notice(ev.uuid) {
                        let _ = server.send_message(
                            ev.uuid,
                            messages::command_blocked(server.language(), is_registered),
                        );
                    }
                }
            },
        );
    }

    // 9. BlockBreakEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<BlockBreakEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 10. BlockPlaceEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<BlockPlaceEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 11. PlayerInteractEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerInteractEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 12. PlayerInteractEntityEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerInteractEntityEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 13. InventoryClickEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<InventoryClickEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 14. PlayerDropItemEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerDropItemEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 15. PlayerPickupItemEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerPickupItemEvent, _>(EventPriority::Lowest, move |ev| {
            if !ev.cancelled && state.is_restricted(ev.uuid, &*server) {
                ev.cancelled = true;
            }
        });
    }

    // 16. PlayerItemConsumeEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerItemConsumeEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 17. PlayerShootBowEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerShootBowEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            ev.cancelled = true;
            if let Some(is_registered) = state.should_send_block_notice(ev.uuid) {
                let _ = server.send_message(
                    ev.uuid,
                    messages::action_blocked(server.language(), is_registered),
                );
            }
        });
    }

    // 18. PlayerDamageEvent (Lowest): block damage both taken by and dealt by restricted players.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PlayerDamageEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled {
                return;
            }
            if state.config().protect_unauthenticated_damage
                && (state.is_restricted(ev.uuid, &*server)
                    || ev.attacker.is_some_and(|attacker| {
                        state.is_locked(attacker)
                            || (server.get_player(attacker).is_some()
                                && state.is_restricted(attacker, &*server))
                    }))
            {
                ev.cancelled = true;
            }
        });
    }

    // 19. EntityDismountEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<EntityDismountEvent, _>(EventPriority::Lowest, move |ev| {
            if !ev.cancelled
                && (state.is_locked(ev.passenger_uuid)
                    || (server.get_player(ev.passenger_uuid).is_some()
                        && state.is_restricted(ev.passenger_uuid, &*server)))
            {
                ev.cancelled = true;
            }
        });
    }

    // 20. AnticheatViolationEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<AnticheatViolationEvent, _>(EventPriority::Lowest, move |ev| {
            if !ev.cancelled && state.is_restricted(ev.uuid, &*server) {
                ev.cancelled = true;
            }
        });
    }

    // 21. AnticheatPunishEvent (Lowest)
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<AnticheatPunishEvent, _>(EventPriority::Lowest, move |ev| {
            if !ev.cancelled && state.is_restricted(ev.uuid, &*server) {
                ev.cancelled = true;
            }
        });
    }

    // 22. PluginMessageEvent (Lowest): block custom payload channels while restricted except
    //     client brand identification.
    {
        let state = Arc::clone(state);
        let server = Arc::clone(&ctx.server);
        ctx.register_listener::<PluginMessageEvent, _>(EventPriority::Lowest, move |ev| {
            if ev.cancelled || !state.is_restricted(ev.uuid, &*server) {
                return;
            }
            if ev.channel != "MC|Brand" && ev.channel != "minecraft:brand" {
                ev.cancelled = true;
            }
        });
    }
}

impl Plugin for AuthPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-auth".to_string(),
            name: "Auth".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "Account registration, password authentication, session resume, and pre-login lockdown plugin".to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        // Resolve config and storage paths cleanly (supporting both static CLI paths and
        // isolated dynamic `.so` data directories) without re-parsing files already loaded by
        // `AuthPlugin::with_paths`.
        if self.allow_data_dir_fallback {
            let data_dir_cfg = ctx.data_dir.join("auth.toml");
            let data_dir_data = ctx.data_dir.join("auth.json");
            if data_dir_cfg.is_file() {
                self.state.set_config_path(Some(data_dir_cfg.clone()));
                self.state
                    .set_config(AuthConfig::load_or_default(&data_dir_cfg));
                self.state.storage.set_data_path(data_dir_data);
            } else {
                let default_cfg = PathBuf::from(DEFAULT_CONFIG_PATH);
                if default_cfg.is_file() {
                    self.state.set_config_path(Some(default_cfg.clone()));
                    self.state
                        .set_config(AuthConfig::load_or_default(&default_cfg));
                }
                if data_dir_data.is_file() {
                    self.state.storage.set_data_path(data_dir_data);
                }
            }
        } else if !self.config_loaded_in_ctor.swap(false, Ordering::AcqRel) {
            if let Some(path) = self.state.config_path() {
                if path.is_file() {
                    self.state.set_config(AuthConfig::load_or_default(&path));
                }
            }
        }

        let cfg = self.state.config();
        self.state
            .storage
            .set_max_accounts(cfg.max_stored_accounts);
        self.state.storage.load_or_create_dir();
        self.state.storage.start_worker();

        self.state.set_event_bus(Some(Arc::clone(&ctx.events)));
        self.state.start_crypto_pool();

        *self.server.write() = Some(Arc::clone(&ctx.server));

        let srv_cfg = ctx.server.config();
        if srv_cfg.bungeecord.enabled {
            let lang = srv_cfg.language;
            if !self.state.is_active(&*ctx.server) {
                tracing::info!(
                    "{}",
                    lang.tr(
                        "检测到 BungeeCord/Velocity 代理模式（bungeecord.enabled = true），a05777mc-auth 登录验证已自动停用；如需在独立离线登录大厅（AuthLobby）启用，请在 config/auth.toml 中设置 require_in_bungeecord_mode = true。",
                        "BungeeCord/Velocity proxy mode detected (bungeecord.enabled = true): a05777mc-auth is automatically disabled. Set require_in_bungeecord_mode = true in config/auth.toml only on a dedicated offline AuthLobby server.",
                    )
                );
            } else {
                tracing::info!(
                    "{}",
                    lang.tr(
                        "检测到 BungeeCord/Velocity 代理模式且 require_in_bungeecord_mode = true，a05777mc-auth 登录验证已启用，将使用代理转发的客户端真实 IP 进行限流与会话恢复。",
                        "BungeeCord/Velocity proxy mode active with require_in_bungeecord_mode = true: a05777mc-auth is enabled using proxy-forwarded client IPs.",
                    )
                );
            }
        }

        // Register cross-DSO `AuthApi` service scoped to this plugin.
        ctx.services.register_scoped(
            &ctx.plugin_id,
            Arc::clone(&self.state) as Arc<dyn AuthApi>,
        );

        // Register all 6 authentication & admin commands.
        command::register_all_commands(ctx, &self.state);

        // Register all pre-login, join, quit, respawn, and lockdown event listeners.
        register_lockdown_listeners(ctx, &self.state);

        // Schedule 1-second repeating timer for timeout kicks, reminders, anticheat exemptions,
        // and periodic brute-force failure/cooldown cleanup.
        {
            let state = Arc::clone(&self.state);
            let mut tick_calls: u64 = 0;
            ctx.schedule_timer(
                LOCKED_TICK_PERIOD_TICKS,
                LOCKED_TICK_PERIOD_TICKS,
                move |server| {
                    state.tick_locked(server);
                    tick_calls = tick_calls.wrapping_add(1);
                    if tick_calls.is_multiple_of(FAILURE_PURGE_EVERY_CALLS) {
                        state.purge_expired();
                    }
                },
            );
        }

        Ok(())
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        let server = self
            .server
            .write()
            .take()
            .unwrap_or_else(|| Arc::clone(&ctx.server));
        self.state.shutdown_crypto_pool();
        self.state.set_event_bus(None);
        self.state.unlock_all_locked(&*server);
        self.state.storage.shutdown();
        Ok(())
    }
}

declare_plugin!(AuthPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_bedwars_api::BedwarsApi;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{
        BungeeApi, CommandDispatchResult, CommandRegistry, CommandSender, DamageCause,
        DefaultPermissionManager, EventBus, PermissionProvider, PlayerAuthSuccessEvent,
        PlayerSnapshot, ServiceRegistry, TaskScheduler,
    };
    use a05777mc_types::{
        BlockPos, BlockState, ChatComponent, Direction, EntityId, GameMode, GameProfile, ItemStack,
        Location, ServerConfig, ServerLanguage,
    };
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    struct TestHarness {
        _tmp: tempfile::TempDir,
        config_path: Option<PathBuf>,
        server: Arc<MockServerHandle>,
        events: Arc<EventBus>,
        commands: Arc<CommandRegistry>,
        scheduler: Arc<TaskScheduler>,
        permissions: Arc<DefaultPermissionManager>,
        bungee: BungeeApi,
        services: Arc<ServiceRegistry>,
        ctx: PluginContext,
        plugin: AuthPlugin,
    }

    impl Drop for TestHarness {
        fn drop(&mut self) {
            let _ = self.plugin.on_disable(&self.ctx);
        }
    }

    fn fast_test_config() -> AuthConfig {
        AuthConfig {
            pbkdf2_iterations: 10_000,
            auth_timeout_seconds: 10,
            reminder_interval_seconds: 3,
            max_failed_attempts: 3,
            lockout_seconds: 120,
            max_accounts_per_ip: 2,
            session_enabled: true,
            session_timeout_seconds: 600,
            ..AuthConfig::default()
        }
        .normalized()
    }

    impl TestHarness {
        fn with_config(cfg: AuthConfig, online_mode: bool) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let data_path = tmp.path().join("auth.json");
            let plugin = AuthPlugin::with_config(cfg, data_path);
            plugin.set_sync_crypto(true);
            Self::finish(tmp, None, plugin, online_mode)
        }

        fn with_config_bungeecord(
            cfg: AuthConfig,
            online_mode: bool,
            bungeecord_enabled: bool,
        ) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let data_path = tmp.path().join("auth.json");
            let plugin = AuthPlugin::with_config(cfg, data_path);
            plugin.set_sync_crypto(true);
            Self::finish_with_mode(tmp, None, plugin, online_mode, bungeecord_enabled)
        }

        fn with_config_async(cfg: AuthConfig, online_mode: bool) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let data_path = tmp.path().join("auth.json");
            let plugin = AuthPlugin::with_config(cfg, data_path);
            Self::finish(tmp, None, plugin, online_mode)
        }

        fn with_files(toml_content: &str, online_mode: bool) -> Self {
            Self::with_files_bungeecord(toml_content, online_mode, false)
        }

        fn with_files_bungeecord(
            toml_content: &str,
            online_mode: bool,
            bungeecord_enabled: bool,
        ) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let config_path = tmp.path().join("auth.toml");
            let data_path = tmp.path().join("auth.json");
            std::fs::write(&config_path, toml_content).unwrap();
            let plugin = AuthPlugin::with_paths(&config_path, data_path);
            plugin.set_sync_crypto(true);
            Self::finish_with_mode(
                tmp,
                Some(config_path),
                plugin,
                online_mode,
                bungeecord_enabled,
            )
        }

        fn finish(
            tmp: tempfile::TempDir,
            config_path: Option<PathBuf>,
            plugin: AuthPlugin,
            online_mode: bool,
        ) -> Self {
            Self::finish_with_mode(tmp, config_path, plugin, online_mode, false)
        }

        fn finish_with_mode(
            tmp: tempfile::TempDir,
            config_path: Option<PathBuf>,
            plugin: AuthPlugin,
            online_mode: bool,
            bungeecord_enabled: bool,
        ) -> Self {
            let server = Arc::new(MockServerHandle::new());
            let mut sc = ServerConfig::default();
            sc.network.online_mode = online_mode;
            sc.bungeecord.enabled = bungeecord_enabled;
            server.set_config(sc);

            let events = Arc::new(EventBus::new());
            server.attach_event_bus(Arc::clone(&events));
            let commands = Arc::new(CommandRegistry::new());
            let scheduler = Arc::new(TaskScheduler::new());
            let permissions = Arc::new(DefaultPermissionManager::new());
            let bungee = BungeeApi::new(Arc::clone(&server) as Arc<dyn ServerHandle>);
            let services = Arc::new(ServiceRegistry::new());

            let ctx = PluginContext {
                plugin_id: plugin.metadata().id,
                data_dir: tmp.path().to_path_buf(),
                server: Arc::clone(&server) as Arc<dyn ServerHandle>,
                events: Arc::clone(&events),
                commands: Arc::clone(&commands),
                scheduler: Arc::clone(&scheduler),
                permissions: Arc::clone(&permissions) as Arc<dyn PermissionProvider>,
                bungee: bungee.clone(),
                services: Arc::clone(&services),
            };

            plugin.on_enable(&ctx).expect("AuthPlugin on_enable failed");

            Self {
                _tmp: tmp,
                config_path,
                server,
                events,
                commands,
                scheduler,
                permissions,
                bungee,
                services,
                ctx,
                plugin,
            }
        }

        fn addr(octets: [u8; 4]) -> SocketAddr {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::from(octets)), 25565)
        }

        fn pre_login(&self, uuid: Uuid, name: &str, ip: [u8; 4]) -> PlayerPreLoginEvent {
            self.pre_login_addr(uuid, name, Self::addr(ip))
        }

        fn pre_login_addr(
            &self,
            uuid: Uuid,
            name: &str,
            remote_addr: SocketAddr,
        ) -> PlayerPreLoginEvent {
            let mut ev = PlayerPreLoginEvent {
                profile: GameProfile {
                    uuid,
                    name: name.to_string(),
                    properties: Vec::new(),
                },
                remote_addr,
                bungee_forwarded: false,
                kick_reason: None,
                cancelled: false,
            };
            self.events.fire(&mut ev);
            ev
        }

        fn join_player(
            &self,
            uuid: Uuid,
            name: &str,
            ip: [u8; 4],
            gamemode: GameMode,
            items: &[(usize, ItemStack)],
        ) {
            self.join_player_custom(EntityId(1), uuid, name, Self::addr(ip), gamemode, items);
        }

        fn join_player_custom(
            &self,
            entity_id: EntityId,
            uuid: Uuid,
            name: &str,
            remote_addr: SocketAddr,
            gamemode: GameMode,
            items: &[(usize, ItemStack)],
        ) {
            let mut snap = PlayerSnapshot::new(
                entity_id,
                uuid,
                name,
                Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
                remote_addr,
            );
            snap.gamemode = gamemode;
            self.server.add_player(snap);
            for (slot, item) in items {
                assert!(self.server.set_player_slot(uuid, *slot, Some(item.clone())));
            }
            let mut ev = PlayerJoinEvent {
                uuid,
                username: name.to_string(),
                join_message: None,
            };
            self.events.fire(&mut ev);
        }

        fn quit_player(&self, uuid: Uuid, name: &str) {
            let mut ev = PlayerQuitEvent {
                uuid,
                username: name.to_string(),
                quit_message: None,
            };
            self.events.fire(&mut ev);
            self.server.remove_player(uuid);
        }

        fn run_player_cmd(&self, uuid: Uuid, name: &str, cmd: &str) -> CommandDispatchResult {
            self.commands.dispatch_with_services(
                CommandSender::Player {
                    uuid,
                    name: name.to_string(),
                },
                cmd,
                Arc::clone(&self.server) as Arc<dyn ServerHandle>,
                Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>,
                self.bungee.clone(),
                Arc::clone(&self.services),
            )
        }

        fn run_console_cmd(&self, cmd: &str) -> CommandDispatchResult {
            self.commands.dispatch_with_services(
                CommandSender::Console,
                cmd,
                Arc::clone(&self.server) as Arc<dyn ServerHandle>,
                Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>,
                self.bungee.clone(),
                Arc::clone(&self.services),
            )
        }

        fn tab_complete(&self, sender: CommandSender, raw_line: &str) -> Vec<String> {
            self.commands.tab_complete_with_services(
                sender,
                raw_line,
                Arc::clone(&self.server) as Arc<dyn ServerHandle>,
                Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>,
                self.bungee.clone(),
                Arc::clone(&self.services),
            )
        }

        fn auth_api(&self) -> Arc<dyn AuthApi> {
            self.services
                .get::<Arc<dyn AuthApi>>()
                .expect("AuthApi service must be registered")
        }

        fn player_messages(&self, uuid: Uuid) -> Vec<String> {
            self.server
                .sent_messages()
                .into_iter()
                .filter(|(u, _)| *u == uuid)
                .map(|(_, c)| c.to_plain_text())
                .collect()
        }

        fn console_messages(&self) -> Vec<String> {
            self.server
                .console_messages()
                .into_iter()
                .map(|c| c.to_plain_text())
                .collect()
        }
    }

    // 1. Full register -> unlock -> inventory & gamemode restored -> blindness removed -> AuthApi::is_authenticated == true
    #[test]
    fn register_unlocks_restores_inventory_gamemode_blindness_and_exposes_api() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let api = h.auth_api();
        let uuid = Uuid::new_v4();
        let sword = ItemStack::new(276, 1, 0);

        h.join_player(uuid, "Steve", [10, 0, 0, 1], GameMode::Creative, &[(36, sword.clone())]);

        // While locked: creative downgraded to adventure, inventory hidden, blindness applied.
        assert!(api.is_locked(uuid));
        assert!(!api.is_authenticated(uuid));
        assert!(!api.is_registered("Steve"));
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert!(h.server.get_player_potion_effect(uuid, EFFECT_BLINDNESS).is_some());
        assert!(!h.server.sent_titles().is_empty());
        assert!(!h.server.sent_action_bars().is_empty());

        // Mismatched confirmation fails without unlocking.
        assert_eq!(
            h.run_player_cmd(uuid, "Steve", "/register StrongP@ss1 DifferentP@ss2"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_locked(uuid));

        // Weak password fails without unlocking.
        assert_eq!(
            h.run_player_cmd(uuid, "Steve", "/register 123456 123456"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_locked(uuid));

        // Valid registration unlocks and restores everything.
        assert_eq!(
            h.run_player_cmd(uuid, "Steve", "/reg StrongP@ss1 StrongP@ss1"),
            CommandDispatchResult::Executed
        );
        assert!(!api.is_locked(uuid));
        assert!(api.is_authenticated(uuid));
        assert!(api.is_registered("steve"));
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Creative);
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(sword));
        assert!(h.server.get_player_potion_effect(uuid, EFFECT_BLINDNESS).is_none());
    }

    // 2. Reconnect from same IP within session window -> auto-authenticated; different IP -> locked & requires /login
    #[test]
    fn same_ip_session_resume_and_different_ip_requires_login() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let api = h.auth_api();
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "Alice", [10, 0, 0, 2], GameMode::Survival, &[]);
        assert_eq!(
            h.run_player_cmd(uuid, "Alice", "/register MySecret99! MySecret99!"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_authenticated(uuid));

        // Quit and reconnect from SAME IP -> auto-resumed without lockdown.
        h.quit_player(uuid, "Alice");
        assert!(!api.is_authenticated(uuid));
        h.server.clear_recorded();

        let pre = h.pre_login(uuid, "Alice", [10, 0, 0, 2]);
        assert!(!pre.cancelled);
        h.join_player(uuid, "Alice", [10, 0, 0, 2], GameMode::Survival, &[]);
        assert!(!api.is_locked(uuid));
        assert!(api.is_authenticated(uuid));
        assert!(h.server.get_player_potion_effect(uuid, EFFECT_BLINDNESS).is_none());
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("恢复登录会话")));

        // Quit and reconnect from DIFFERENT IP -> locked and requires /login.
        h.quit_player(uuid, "Alice");
        h.join_player(uuid, "Alice", [10, 0, 0, 99], GameMode::Survival, &[]);
        assert!(api.is_locked(uuid));
        assert!(!api.is_authenticated(uuid));

        assert_eq!(
            h.run_player_cmd(uuid, "Alice", "/l MySecret99!"),
            CommandDispatchResult::Executed
        );
        assert!(!api.is_locked(uuid));
        assert!(api.is_authenticated(uuid));
    }

    // 3. /logout invalidates same-IP session & re-locks player; reconnect afterwards requires /login
    #[test]
    fn logout_invalidates_session_and_relocks() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let api = h.auth_api();
        let uuid = Uuid::new_v4();
        let apple = ItemStack::new(260, 4, 0);

        h.join_player(uuid, "Bob", [10, 0, 0, 3], GameMode::Survival, &[(36, apple.clone())]);
        assert_eq!(
            h.run_player_cmd(uuid, "Bob", "/register GoodPass42! GoodPass42!"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_authenticated(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(apple.clone()));

        // /logout re-locks, hides inventory again, and clears persisted session.
        assert_eq!(
            h.run_player_cmd(uuid, "Bob", "/logout"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_locked(uuid));
        assert!(!api.is_authenticated(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());

        // Disconnect & reconnect from SAME IP -> must log in (session invalidated).
        h.quit_player(uuid, "Bob");
        h.join_player(uuid, "Bob", [10, 0, 0, 3], GameMode::Survival, &[(36, apple.clone())]);
        assert!(api.is_locked(uuid));
        assert!(!api.is_authenticated(uuid));

        assert_eq!(
            h.run_player_cmd(uuid, "Bob", "/login GoodPass42!"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_authenticated(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(apple));
    }

    // 4. /login wrong password attempts -> remaining count decrements -> lockout kick on Nth failure -> PreLogin rejects
    #[test]
    fn login_wrong_password_lockout_kick_and_prelogin_rejection() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let item = ItemStack::new(264, 5, 0);

        h.join_player(uuid, "Charlie", [10, 0, 0, 4], GameMode::Survival, &[(36, item.clone())]);
        h.run_player_cmd(uuid, "Charlie", "/register RealPass99! RealPass99!");
        h.run_player_cmd(uuid, "Charlie", "/logout");
        h.server.clear_recorded();

        // max_failed_attempts = 3
        h.run_player_cmd(uuid, "Charlie", "/login Wrong1!");
        assert!(h.player_messages(uuid).iter().any(|m| m.contains('2')));
        assert!(h.server.kicks().is_empty());

        h.server.clear_recorded();
        h.run_player_cmd(uuid, "Charlie", "/login Wrong2!");
        assert!(h.player_messages(uuid).iter().any(|m| m.contains('1')));
        assert!(h.server.kicks().is_empty());

        // 3rd wrong attempt -> kicked + inventory restored prior to kick!
        h.run_player_cmd(uuid, "Charlie", "/login Wrong3!");
        assert_eq!(h.server.kicks().len(), 1);
        assert_eq!(h.server.kicks()[0].0, uuid);
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(item));
        assert!(!h.plugin.is_locked(uuid));

        // PlayerPreLoginEvent rejects while locked out.
        let pre = h.pre_login(uuid, "Charlie", [10, 0, 0, 4]);
        assert!(pre.cancelled);
        assert!(pre.kick_reason.is_some());
    }

    // 5. Exact-case username anti-spoofing (Steve registered, steve rejected in PlayerPreLoginEvent)
    #[test]
    fn exact_case_username_spoofing_rejected_in_prelogin() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();

        h.join_player(u1, "Steve", [10, 0, 0, 5], GameMode::Survival, &[]);
        h.run_player_cmd(u1, "Steve", "/register StevePass99! StevePass99!");
        h.quit_player(u1, "Steve");

        // Exact match passes PreLogin.
        let ok_pre = h.pre_login(u1, "Steve", [10, 0, 0, 5]);
        assert!(!ok_pre.cancelled);

        // Differing case rejected in PreLogin with exact registered name mentioned.
        let bad_pre = h.pre_login(u2, "steve", [10, 0, 0, 6]);
        assert!(bad_pre.cancelled);
        let reason = bad_pre.kick_reason.unwrap().to_plain_text();
        assert!(reason.contains("Steve"));
    }

    // 6. Per-IP registration cap enforcement (max_accounts_per_ip = 2)
    #[test]
    fn per_ip_registration_limit_enforced() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let ip = [10, 0, 0, 7];

        for name in ["UserOne", "UserTwo"] {
            let uuid = Uuid::new_v4();
            h.join_player(uuid, name, ip, GameMode::Survival, &[]);
            h.run_player_cmd(uuid, name, "/register ValidPass123! ValidPass123!");
            assert!(h.plugin.is_authenticated(uuid));
        }

        // 3rd account from the same IP is rejected.
        let u3 = Uuid::new_v4();
        h.join_player(u3, "UserThree", ip, GameMode::Survival, &[]);
        h.server.clear_recorded();
        h.run_player_cmd(u3, "UserThree", "/register ValidPass123! ValidPass123!");
        assert!(h.plugin.is_locked(u3));
        assert!(!h.auth_api().is_registered("UserThree"));
        assert!(h.player_messages(u3).iter().any(|m| m.contains('2')));

        // Another IP can still register cleanly.
        let u4 = Uuid::new_v4();
        h.join_player(u4, "UserFour", [10, 0, 0, 8], GameMode::Survival, &[]);
        h.run_player_cmd(u4, "UserFour", "/register ValidPass123! ValidPass123!");
        assert!(h.plugin.is_authenticated(u4));
    }

    // 7. Full lockdown matrix while unauthenticated
    #[test]
    fn full_lockdown_matrix_blocks_all_actions_and_allows_safe_exceptions() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let locked_uuid = Uuid::new_v4();
        let other_uuid = Uuid::new_v4();

        h.join_player(locked_uuid, "LockedOne", [10, 0, 0, 10], GameMode::Creative, &[]);
        h.join_player(other_uuid, "AuthedOne", [10, 0, 0, 11], GameMode::Survival, &[]);
        h.run_player_cmd(other_uuid, "AuthedOne", "/register AuthedPass1! AuthedPass1!");
        assert!(h.plugin.is_locked(locked_uuid));
        assert!(h.plugin.is_authenticated(other_uuid));

        // Creative downgraded to Adventure while locked.
        assert_eq!(
            h.server.get_player(locked_uuid).unwrap().gamemode,
            GameMode::Adventure
        );

        // XYZ move cancelled, look-only rotation allowed.
        let mut move_xyz = PlayerMoveEvent {
            uuid: locked_uuid,
            from: Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            to: Location::new(0.5, 64.0, 0.0, 0.0, 0.0, true),
            cancelled: false,
        };
        h.events.fire(&mut move_xyz);
        assert!(move_xyz.cancelled);

        let mut look_only = PlayerMoveEvent {
            uuid: locked_uuid,
            from: Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            to: Location::new(0.0, 64.0, 0.0, 90.0, -30.0, true),
            cancelled: false,
        };
        h.events.fire(&mut look_only);
        assert!(!look_only.cancelled);

        // Chat cancelled.
        let mut chat = PlayerChatEvent {
            uuid: locked_uuid,
            username: "LockedOne".to_string(),
            message: "hello".to_string(),
            formatted: None,
            cancelled: false,
        };
        h.events.fire(&mut chat);
        assert!(chat.cancelled);

        // Blocked command `/bw`, allowed `/login`, allowed `/  LOGIN`.
        let mut cmd_bw = PlayerCommandPreprocessEvent {
            uuid: locked_uuid,
            username: "LockedOne".to_string(),
            command_line: "/bw join solo".to_string(),
            cancelled: false,
        };
        h.events.fire(&mut cmd_bw);
        assert!(cmd_bw.cancelled);

        let mut cmd_login = PlayerCommandPreprocessEvent {
            uuid: locked_uuid,
            username: "LockedOne".to_string(),
            command_line: "/login mypass".to_string(),
            cancelled: false,
        };
        h.events.fire(&mut cmd_login);
        assert!(!cmd_login.cancelled);

        let mut cmd_spaced_login = PlayerCommandPreprocessEvent {
            uuid: locked_uuid,
            username: "LockedOne".to_string(),
            command_line: "/  LOGIN mypass".to_string(),
            cancelled: false,
        };
        h.events.fire(&mut cmd_spaced_login);
        assert!(!cmd_spaced_login.cancelled);

        // BlockBreak & BlockPlace cancelled.
        let mut bbreak = BlockBreakEvent {
            uuid: locked_uuid,
            pos: BlockPos::new(1, 64, 1),
            previous_state: BlockState::AIR,
            cancelled: false,
        };
        h.events.fire(&mut bbreak);
        assert!(bbreak.cancelled);

        let mut bplace = BlockPlaceEvent {
            uuid: locked_uuid,
            pos: BlockPos::new(1, 65, 1),
            placed_against: BlockPos::new(1, 64, 1),
            new_state: BlockState::AIR,
            cancelled: false,
        };
        h.events.fire(&mut bplace);
        assert!(bplace.cancelled);

        // Interact & InteractEntity cancelled.
        let mut interact = PlayerInteractEvent {
            uuid: locked_uuid,
            item: None,
            clicked_block: Some(BlockPos::new(1, 64, 1)),
            face: Some(Direction::Up),
            is_right_click: true,
            cancelled: false,
        };
        h.events.fire(&mut interact);
        assert!(interact.cancelled);

        let mut interact_ent = PlayerInteractEntityEvent {
            uuid: locked_uuid,
            target_entity_id: EntityId(42),
            is_attack: false,
            npc_id: Some("shop".to_string()),
            cancelled: false,
        };
        h.events.fire(&mut interact_ent);
        assert!(interact_ent.cancelled);

        // InventoryClick cancelled.
        let mut inv_click = InventoryClickEvent {
            uuid: locked_uuid,
            window_id: 0,
            slot: 36,
            button: 0,
            mode: 0,
            clicked_item: None,
            cancelled: false,
        };
        h.events.fire(&mut inv_click);
        assert!(inv_click.cancelled);

        // Drop / Pickup / Consume / Bow / Dismount cancelled.
        let mut drop_ev = PlayerDropItemEvent {
            uuid: locked_uuid,
            slot: 36,
            item: ItemStack::new(1, 1, 0),
            cancelled: false,
        };
        h.events.fire(&mut drop_ev);
        assert!(drop_ev.cancelled);

        let mut pickup_ev = PlayerPickupItemEvent {
            uuid: locked_uuid,
            entity_id: EntityId(55),
            item: ItemStack::new(1, 1, 0),
            cancelled: false,
        };
        h.events.fire(&mut pickup_ev);
        assert!(pickup_ev.cancelled);

        let mut consume_ev = PlayerItemConsumeEvent {
            uuid: locked_uuid,
            slot: 36,
            item: ItemStack::new(260, 1, 0),
            cancelled: false,
        };
        h.events.fire(&mut consume_ev);
        assert!(consume_ev.cancelled);

        let mut bow_ev = PlayerShootBowEvent {
            uuid: locked_uuid,
            bow: ItemStack::new(261, 1, 0),
            force: 1.0,
            cancelled: false,
        };
        h.events.fire(&mut bow_ev);
        assert!(bow_ev.cancelled);

        let mut dismount_ev = EntityDismountEvent {
            passenger_uuid: locked_uuid,
            vehicle_uuid: Uuid::new_v4(),
            cancelled: false,
        };
        h.events.fire(&mut dismount_ev);
        assert!(dismount_ev.cancelled);

        // Damage cancelled both as victim AND as attacker.
        let mut dmg_victim = PlayerDamageEvent {
            uuid: locked_uuid,
            attacker: Some(other_uuid),
            damage: 5.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.events.fire(&mut dmg_victim);
        assert!(dmg_victim.cancelled);

        let mut dmg_attacker = PlayerDamageEvent {
            uuid: other_uuid,
            attacker: Some(locked_uuid),
            damage: 5.0,
            cause: DamageCause::Melee,
            cancelled: false,
        };
        h.events.fire(&mut dmg_attacker);
        assert!(dmg_attacker.cancelled);

        // Anticheat violation & punish cancelled while locked.
        let mut ac_vl = AnticheatViolationEvent {
            uuid: locked_uuid,
            username: "LockedOne".to_string(),
            check_name: "Fly".to_string(),
            vl: 5.0,
            max_vl: 10.0,
            detail: "test".to_string(),
            cancelled: false,
        };
        h.events.fire(&mut ac_vl);
        assert!(ac_vl.cancelled);

        let mut ac_punish = AnticheatPunishEvent {
            uuid: locked_uuid,
            username: "LockedOne".to_string(),
            check_name: "Fly".to_string(),
            vl: 10.0,
            action: "kick".to_string(),
            cancelled: false,
        };
        h.events.fire(&mut ac_punish);
        assert!(ac_punish.cancelled);

        // Respawn re-applies Blindness if cleared on death/respawn.
        h.server.remove_potion_effect(locked_uuid, EFFECT_BLINDNESS);
        assert!(h
            .server
            .get_player_potion_effect(locked_uuid, EFFECT_BLINDNESS)
            .is_none());
        let mut respawn = PlayerRespawnEvent {
            uuid: locked_uuid,
            respawn_world: "world".to_string(),
            respawn_location: Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
        };
        h.events.fire(&mut respawn);
        assert!(h
            .server
            .get_player_potion_effect(locked_uuid, EFFECT_BLINDNESS)
            .is_some());

        // Unlock restores Creative mode and allows events cleanly.
        h.run_player_cmd(locked_uuid, "LockedOne", "/register UnlockPass1! UnlockPass1!");
        assert_eq!(
            h.server.get_player(locked_uuid).unwrap().gamemode,
            GameMode::Creative
        );
        let mut move_after = PlayerMoveEvent {
            uuid: locked_uuid,
            from: Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            to: Location::new(1.0, 64.0, 0.0, 0.0, 0.0, true),
            cancelled: false,
        };
        h.events.fire(&mut move_after);
        assert!(!move_after.cancelled);
    }

    // 8. Timeout kick after auth_timeout_seconds via scheduler ticks (inventory cleanly restored before kick)
    #[test]
    fn timeout_kick_via_scheduler_ticks_restores_inventory_before_kick() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let compass = ItemStack::new(345, 1, 0);

        h.join_player(uuid, "SlowPlayer", [10, 0, 0, 12], GameMode::Survival, &[(36, compass.clone())]);
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        h.server.clear_recorded();

        // Advance 180 ticks (9 seconds < 10s timeout): reminders sent, not yet kicked.
        for tick in 1..=180 {
            h.scheduler.tick(tick, &*h.server);
        }
        assert!(h.server.kicks().is_empty());
        assert!(h.plugin.is_locked(uuid));
        assert!(!h.server.sent_action_bars().is_empty());

        // Advance 20 more ticks (total 200 ticks = 10s timeout): kicked & inventory restored!
        for tick in 181..=200 {
            h.scheduler.tick(tick, &*h.server);
        }
        assert_eq!(h.server.kicks().len(), 1);
        assert_eq!(h.server.kicks()[0].0, uuid);
        assert!(!h.plugin.is_locked(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(compass));
    }

    // 9. /changepassword (verifies old password, validates new password, clears saved session, new works & old fails)
    #[test]
    fn changepassword_updates_hash_and_clears_saved_session() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "Dana", [10, 0, 0, 13], GameMode::Survival, &[]);
        h.run_player_cmd(uuid, "Dana", "/register OldPass99! OldPass99!");
        assert!(h.plugin.is_authenticated(uuid));

        // Wrong old password rejected.
        h.run_player_cmd(uuid, "Dana", "/cp WrongOld! NewPass88!");
        assert!(h
            .plugin
            .storage()
            .can_resume_session("Dana", "10.0.0.13", unix_now_secs()));

        // Weak new password rejected.
        h.run_player_cmd(uuid, "Dana", "/changepassword OldPass99! 123456");

        // Valid change updates hash & clears saved session.
        h.run_player_cmd(uuid, "Dana", "/changepassword OldPass99! NewPass88!");
        assert!(!h
            .plugin
            .storage()
            .can_resume_session("Dana", "10.0.0.13", unix_now_secs()));
        // Current online session remains authenticated.
        assert!(h.plugin.is_authenticated(uuid));

        // Reconnect from same IP now requires new password (session cleared).
        h.quit_player(uuid, "Dana");
        h.join_player(uuid, "Dana", [10, 0, 0, 13], GameMode::Survival, &[]);
        assert!(h.plugin.is_locked(uuid));

        // Old password fails, new password succeeds.
        h.run_player_cmd(uuid, "Dana", "/login OldPass99!");
        assert!(h.plugin.is_locked(uuid));
        h.run_player_cmd(uuid, "Dana", "/login NewPass88!");
        assert!(h.plugin.is_authenticated(uuid));
    }

    // 10. /unregister (verifies password, deletes account, re-locks player)
    #[test]
    fn unregister_verifies_password_deletes_account_and_relocks() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let api = h.auth_api();
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "Eve", [10, 0, 0, 14], GameMode::Survival, &[]);
        h.run_player_cmd(uuid, "Eve", "/register EvePass99! EvePass99!");
        assert!(api.is_authenticated(uuid));
        assert!(api.is_registered("Eve"));

        // Wrong password fails.
        h.run_player_cmd(uuid, "Eve", "/unregister WrongPass!");
        assert!(api.is_authenticated(uuid));
        assert!(api.is_registered("Eve"));

        // Correct password deletes account and re-locks player.
        h.run_player_cmd(uuid, "Eve", "/unregister EvePass99!");
        assert!(!api.is_registered("Eve"));
        assert!(api.is_locked(uuid));
        assert!(!api.is_authenticated(uuid));
    }

    // 11. /auth admin subcommands + non-OP denied + tab_complete never leaks passwords
    #[test]
    fn admin_commands_permissions_and_tab_complete_safety() {
        let toml = r#"
enabled = true
pbkdf2_iterations = 10000
max_accounts_per_ip = 1
"#;
        let h = TestHarness::with_files(toml, false);
        let api = h.auth_api();
        let regular_uuid = Uuid::new_v4();
        let target_uuid = Uuid::new_v4();

        h.join_player(regular_uuid, "Regular", [10, 0, 0, 15], GameMode::Survival, &[]);
        h.join_player(target_uuid, "Target", [10, 0, 0, 16], GameMode::Survival, &[]);

        // Non-OP denied.
        assert_eq!(
            h.run_player_cmd(regular_uuid, "Regular", "/auth info Target"),
            CommandDispatchResult::NoPermission(PERM_AUTH_ADMIN.to_string())
        );

        // Password commands ALWAYS return empty tab completions.
        for line in [
            "/register ",
            "/register my",
            "/login ",
            "/changepassword old ",
            "/unregister ",
            "/logout ",
        ] {
            assert!(
                h.tab_complete(
                    CommandSender::Player {
                        uuid: regular_uuid,
                        name: "Regular".to_string(),
                    },
                    line,
                )
                .is_empty(),
                "password command must never tab-complete: {line}"
            );
        }

        // /auth tab completion: subcommands at arg 1, online players at arg 2, EMPTY at arg >= 3.
        let sub_comp = h.tab_complete(CommandSender::Console, "/auth ");
        assert!(sub_comp.contains(&"register".to_string()));
        assert!(sub_comp.contains(&"reload".to_string()));

        let player_comp = h.tab_complete(CommandSender::Console, "/auth register Ta");
        assert_eq!(player_comp, vec!["Target".to_string()]);

        let pw_comp = h.tab_complete(CommandSender::Console, "/auth register Target ");
        assert!(pw_comp.is_empty());
        let pw_comp2 = h.tab_complete(CommandSender::Console, "/auth changepassword Target s");
        assert!(pw_comp2.is_empty());

        // /auth register <player> <password>
        assert_eq!(
            h.run_console_cmd("/auth register Target AdminSet123!"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_registered("Target"));
        // Still locked until player logs in (or admin runs forcelogin).
        assert!(api.is_locked(target_uuid));

        // /auth info <player> (never prints password hash!)
        h.server.clear_recorded();
        assert_eq!(
            h.run_console_cmd("/auth info Target"),
            CommandDispatchResult::Executed
        );
        let info_out = h.console_messages().join("\n");
        assert!(info_out.contains("Target"));
        assert!(!info_out.contains("pbkdf2"));

        // /auth changepassword <player> <new_password>
        assert_eq!(
            h.run_console_cmd("/auth changepassword Target ResetPass456!"),
            CommandDispatchResult::Executed
        );
        h.run_player_cmd(target_uuid, "Target", "/login AdminSet123!");
        assert!(api.is_locked(target_uuid));
        h.run_player_cmd(target_uuid, "Target", "/login ResetPass456!");
        assert!(api.is_authenticated(target_uuid));

        // /auth unregister <player> deletes account & re-locks online player.
        assert_eq!(
            h.run_console_cmd("/auth unregister Target"),
            CommandDispatchResult::Executed
        );
        assert!(!api.is_registered("Target"));
        assert!(api.is_locked(target_uuid));

        // /auth forcelogin <player> unlocks online player without password.
        assert_eq!(
            h.run_console_cmd("/auth forcelogin Target"),
            CommandDispatchResult::Executed
        );
        assert!(!api.is_locked(target_uuid));
        assert!(api.is_authenticated(target_uuid));

        // /auth reload disables auth and unlocks remaining locked players.
        assert!(api.is_locked(regular_uuid));
        std::fs::write(
            h.config_path.as_ref().unwrap(),
            "enabled = false\npbkdf2_iterations = 10000\n",
        )
        .unwrap();
        assert_eq!(
            h.run_console_cmd("/auth reload"),
            CommandDispatchResult::Executed
        );
        assert!(!h.plugin.config().enabled);
        assert!(!api.is_locked(regular_uuid));
        assert!(api.is_authenticated(regular_uuid));
    }

    // 12. online_mode = true with require_in_online_mode = false auto-skips lockdown;
    //     require_in_online_mode = true enforces lockdown
    #[test]
    fn online_mode_bypass_and_opt_in_enforcement() {
        // Default: require_in_online_mode = false -> auto-skips lockdown in online mode.
        let h_skip = TestHarness::with_config(fast_test_config(), true);
        let u1 = Uuid::new_v4();
        let item = ItemStack::new(276, 1, 0);
        h_skip.join_player(u1, "PremiumUser", [10, 0, 0, 20], GameMode::Survival, &[(36, item.clone())]);
        assert!(!h_skip.plugin.is_locked(u1));
        assert!(h_skip.plugin.is_authenticated(u1));
        assert_eq!(h_skip.server.get_player_slot(u1, 36), Some(item.clone()));
        assert!(h_skip
            .server
            .get_player_potion_effect(u1, EFFECT_BLINDNESS)
            .is_none());

        // require_in_online_mode = true -> enforces lockdown even in online mode.
        let mut enforced_cfg = fast_test_config();
        enforced_cfg.require_in_online_mode = true;
        let h_enforce = TestHarness::with_config(enforced_cfg, true);
        let u2 = Uuid::new_v4();
        h_enforce.join_player(u2, "StrictUser", [10, 0, 0, 21], GameMode::Survival, &[(36, item)]);
        assert!(h_enforce.plugin.is_locked(u2));
        assert!(!h_enforce.plugin.is_authenticated(u2));
        assert!(h_enforce.server.get_player_slot(u2, 36).is_none());
        assert!(h_enforce
            .server
            .get_player_potion_effect(u2, EFFECT_BLINDNESS)
            .is_some());
    }

    // 13. PlayerJoinEvent priority Highest executes AFTER a Normal Lobby-style listener
    //     that equips hotbar & clears potion effects, preserving the lobby hotbar cleanly across login!
    #[test]
    fn join_highest_priority_preserves_normal_lobby_hotbar_and_blindness() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let lobby_compass = ItemStack::new(345, 1, 0);
        let lobby_clock = ItemStack::new(347, 1, 0);

        // Register a Lobby-style listener at Normal priority (runs BEFORE AuthPlugin's Highest).
        {
            let server = Arc::clone(&h.server);
            let compass = lobby_compass.clone();
            let clock = lobby_clock.clone();
            h.events.register::<PlayerJoinEvent, _>("mock-lobby", EventPriority::Normal, move |ev| {
                server.clear_inventory(ev.uuid);
                server.clear_potion_effects(ev.uuid);
                let _ = server.set_player_slot(ev.uuid, 36, Some(compass.clone()));
                let _ = server.set_player_slot(ev.uuid, 44, Some(clock.clone()));
            });
        }

        // Player joins with empty inventory; Lobby equips hotbar at Normal, then Auth snapshots &
        // hides it and applies Blindness at Highest.
        h.join_player(uuid, "LobbyGuest", [10, 0, 0, 22], GameMode::Survival, &[]);

        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert!(h.server.get_player_slot(uuid, 44).is_none());
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_some());

        // After /register, Lobby's hotbar items are cleanly restored and Blindness is removed!
        assert_eq!(
            h.run_player_cmd(uuid, "LobbyGuest", "/register LobbyPass9! LobbyPass9!"),
            CommandDispatchResult::Executed
        );
        assert!(h.plugin.is_authenticated(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(lobby_compass));
        assert_eq!(h.server.get_player_slot(uuid, 44), Some(lobby_clock));
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_none());
    }

    #[test]
    fn english_locale_and_on_disable_unlocks_locked_players() {
        let h = TestHarness::with_config(fast_test_config(), false);
        h.server.set_language(ServerLanguage::En);
        let uuid = Uuid::new_v4();
        let item = ItemStack::new(278, 1, 0);

        h.join_player(uuid, "EnPlayer", [10, 0, 0, 23], GameMode::Survival, &[(36, item.clone())]);
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("[Auth]") && m.contains("/register")));

        // Disabling the plugin unlocks and restores inventory cleanly.
        h.plugin.on_disable(&h.ctx).unwrap();
        assert!(!h.plugin.is_locked(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(item));
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_none());
    }

    #[test]
    fn quit_while_locked_restores_inventory_for_downstream_quit_listener() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let pickaxe = ItemStack::new(278, 1, 0);

        let observed_slot = Arc::new(parking_lot::Mutex::new(None));
        {
            let server = Arc::clone(&h.server);
            let observed = Arc::clone(&observed_slot);
            h.events.register::<PlayerQuitEvent, _>("save-listener", EventPriority::Normal, move |ev| {
                *observed.lock() = server.get_player_slot(ev.uuid, 36);
            });
        }

        h.join_player(
            uuid,
            "Quitter",
            [10, 0, 0, 24],
            GameMode::Creative,
            &[(36, pickaxe.clone())],
        );
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);

        // Player disconnects before logging in: Lowest PlayerQuitEvent restores inventory &
        // gamemode BEFORE Normal save listener observes them.
        h.quit_player(uuid, "Quitter");
        assert_eq!(*observed_slot.lock(), Some(pickaxe));
        assert!(!h.plugin.is_locked(uuid));
        assert!(!h.plugin.is_authenticated(uuid));
    }

    #[test]
    fn login_transparently_rehashes_lower_iteration_passwords() {
        let mut cfg = fast_test_config();
        cfg.pbkdf2_iterations = 15_000;
        let h = TestHarness::with_config(cfg, false);
        let uuid = Uuid::new_v4();

        // Seed an account using legacy 10_000 iterations.
        let old_hash = crypto::hash_password_with_iterations("RehashMe99!", 10_000).unwrap();
        assert!(old_hash.starts_with("$pbkdf2-sha256$i=10000$"));
        h.plugin
            .storage()
            .register_account("Upgrader", old_hash, "10.0.0.25", 0, 0, unix_now_secs())
            .unwrap();

        h.join_player(uuid, "Upgrader", [10, 0, 0, 25], GameMode::Survival, &[]);
        assert!(h.plugin.is_locked(uuid));
        h.run_player_cmd(uuid, "Upgrader", "/login RehashMe99!");
        assert!(h.plugin.is_authenticated(uuid));

        let updated = h.plugin.storage().get_account("Upgrader").unwrap();
        assert!(updated.password_hash.starts_with("$pbkdf2-sha256$i=15000$"));
        assert!(crypto::verify_password("RehashMe99!", &updated.password_hash));
    }

    // -----------------------------------------------------------------------
    // Security hardening regression tests (C-1, H-1..H-3, M-1..M-8, L-1..L-6)
    // -----------------------------------------------------------------------

    // [C-1] Fast-reconnect PlayerQuitEvent race (both interleavings) + fail-closed listeners
    #[test]
    fn fast_reconnect_quit_race_preserves_new_lockdown_and_fail_closed_listeners() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let old_item = ItemStack::new(276, 1, 0);
        let new_item = ItemStack::new(264, 3, 0);

        // Fail-closed BEFORE PlayerJoinEvent even runs: a player registered in ServerHandle
        // without an authenticated session must be restricted immediately.
        h.server.add_player(PlayerSnapshot::new(
            EntityId(10),
            uuid,
            "Racer",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            TestHarness::addr([10, 0, 1, 1]),
        ));
        assert!(h.plugin.state.is_restricted(uuid, &*h.server));
        let mut pre_join_chat = PlayerChatEvent {
            uuid,
            username: "Racer".to_string(),
            message: "bypass".to_string(),
            formatted: None,
            cancelled: false,
        };
        h.events.fire(&mut pre_join_chat);
        assert!(pre_join_chat.cancelled, "fail-closed must block chat before join");

        // Subcase A: Connection E1 joins and is locked; E2 replaces E1 in ServerHandle, then
        // delayed PlayerQuitEvent for E1 arrives BEFORE E2's PlayerJoinEvent.
        h.join_player_custom(
            EntityId(100),
            uuid,
            "Racer",
            TestHarness::addr([10, 0, 1, 1]),
            GameMode::Creative,
            &[(36, old_item.clone())],
        );
        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());

        let mut e2_snap = PlayerSnapshot::new(
            EntityId(200),
            uuid,
            "Racer",
            Location::new(5.0, 64.0, 5.0, 0.0, 0.0, true),
            TestHarness::addr([10, 0, 1, 2]),
        );
        e2_snap.gamemode = GameMode::Survival;
        h.server.add_player(e2_snap);
        assert!(h.server.set_player_slot(uuid, 36, Some(new_item.clone())));

        // Delayed quit from E1 fires while E2 is live: must NOT restore E1's sword onto E2 or
        // clear E2's restriction.
        let mut quit_e1 = PlayerQuitEvent {
            uuid,
            username: "Racer".to_string(),
            quit_message: None,
        };
        h.events.fire(&mut quit_e1);
        assert_eq!(
            h.server.get_player_slot(uuid, 36),
            Some(new_item.clone()),
            "old entity quit must not overwrite new entity inventory"
        );
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Survival);
        assert!(h.plugin.state.is_restricted(uuid, &*h.server));

        // E2 completes join -> enters fresh lockdown with new_item hidden.
        let mut join_e2 = PlayerJoinEvent {
            uuid,
            username: "Racer".to_string(),
            join_message: None,
        };
        h.events.fire(&mut join_e2);
        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());

        // Subcase B: E3 joins and runs PlayerJoinEvent BEFORE E2's delayed PlayerQuitEvent arrives!
        let e3_item = ItemStack::new(260, 7, 0);
        h.join_player_custom(
            EntityId(300),
            uuid,
            "Racer",
            TestHarness::addr([10, 0, 1, 3]),
            GameMode::Creative,
            &[(36, e3_item.clone())],
        );
        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);

        // Delayed quit from E2 arrives AFTER E3 is locked: E3 MUST remain locked with inventory
        // hidden and Adventure gamemode!
        let mut delayed_quit_e2 = PlayerQuitEvent {
            uuid,
            username: "Racer".to_string(),
            quit_message: None,
        };
        h.events.fire(&mut delayed_quit_e2);
        assert!(
            h.plugin.is_locked(uuid),
            "delayed quit from superseded entity must not unlock E3"
        );
        assert!(
            h.server.get_player_slot(uuid, 36).is_none(),
            "delayed quit from superseded entity must not restore E3 hidden inventory"
        );
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);

        // Stale entity_id unlock or kick attempts from E2 must not affect E3.
        assert!(!h.plugin.state.unlock_player(
            uuid,
            Some(EntityId(200)),
            "Racer".to_string(),
            &*h.server
        ));
        h.plugin.state.kick_locked_player(
            uuid,
            EntityId(200),
            ChatComponent::text("stale"),
            &*h.server,
        );
        assert!(h.server.kicks().is_empty());
        assert!(h.plugin.is_locked(uuid));

        // E3's actual quit restores E3's own inventory and cleans up properly.
        h.quit_player(uuid, "Racer");
        assert!(!h.plugin.is_locked(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(e3_item));
    }

    // [C-1 / L-1] Locked OP cannot execute OR tab-complete `/auth`
    #[test]
    fn locked_op_cannot_execute_or_tab_complete_auth_admin() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let op_uuid = Uuid::new_v4();
        let target_uuid = Uuid::new_v4();

        h.permissions.add_op(op_uuid);
        h.join_player(op_uuid, "AdminOp", [10, 0, 2, 1], GameMode::Survival, &[]);
        h.join_player(target_uuid, "Victim", [10, 0, 2, 2], GameMode::Survival, &[]);
        assert!(h.plugin.is_locked(op_uuid));

        let op_sender = CommandSender::Player {
            uuid: op_uuid,
            name: "AdminOp".to_string(),
        };

        // Tab-completion must return empty while locked even for OP.
        assert!(h.tab_complete(op_sender.clone(), "/auth ").is_empty());
        assert!(h.tab_complete(op_sender.clone(), "/auth forcelogin ").is_empty());

        // Direct `/auth` execution must be denied while locked (cannot self-forcelogin!).
        h.server.clear_recorded();
        assert_eq!(
            h.run_player_cmd(op_uuid, "AdminOp", "/auth forcelogin AdminOp"),
            CommandDispatchResult::Executed
        );
        assert!(
            h.plugin.is_locked(op_uuid),
            "locked OP must not bypass auth via /auth forcelogin"
        );
        assert!(h
            .player_messages(op_uuid)
            .iter()
            .any(|m| m.contains("请先登录")));

        // Once authenticated, OP can execute & tab-complete `/auth` normally.
        h.run_player_cmd(op_uuid, "AdminOp", "/register AdminPass99! AdminPass99!");
        assert!(h.plugin.is_authenticated(op_uuid));
        assert!(!h.tab_complete(op_sender, "/auth ").is_empty());
        h.run_player_cmd(op_uuid, "AdminOp", "/auth forcelogin Victim");
        assert!(h.plugin.is_authenticated(target_uuid));
    }

    // [H-1] /changepassword rejects new == old, and wrong passwords in /changepassword &
    //       /unregister increment failures and lock out / kick on Nth failure.
    #[test]
    fn changepassword_and_unregister_enforce_same_password_and_lockout() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let u1 = Uuid::new_v4();

        h.join_player(u1, "CpUser", [10, 0, 3, 1], GameMode::Survival, &[]);
        h.run_player_cmd(u1, "CpUser", "/register SecretPass1! SecretPass1!");
        assert!(h.plugin.is_authenticated(u1));

        // Reject new == old BEFORE hashing / without burning failure count.
        h.server.clear_recorded();
        h.run_player_cmd(u1, "CpUser", "/changepassword SecretPass1! SecretPass1!");
        assert!(h
            .player_messages(u1)
            .iter()
            .any(|m| m.contains("不能与旧密码相同")));
        assert!(h.server.kicks().is_empty());

        // 3 wrong old passwords in /changepassword lock out, clear session, and kick!
        h.server.clear_recorded();
        h.run_player_cmd(u1, "CpUser", "/cp BadOld1! NewGoodPass2!");
        assert!(h.player_messages(u1).iter().any(|m| m.contains('2')));
        assert!(h.server.kicks().is_empty());

        h.server.clear_recorded();
        h.run_player_cmd(u1, "CpUser", "/cp BadOld2! NewGoodPass2!");
        assert!(h.player_messages(u1).iter().any(|m| m.contains('1')));
        assert!(h.server.kicks().is_empty());

        h.run_player_cmd(u1, "CpUser", "/cp BadOld3! NewGoodPass2!");
        assert_eq!(h.server.kicks().len(), 1);
        assert_eq!(h.server.kicks()[0].0, u1);
        assert!(!h
            .plugin
            .storage()
            .can_resume_session("CpUser", "10.0.3.1", unix_now_secs()));
        assert!(h.pre_login(u1, "CpUser", [10, 0, 3, 1]).cancelled);

        // Same lockout protection on /unregister.
        let u2 = Uuid::new_v4();
        h.join_player(u2, "UnregUser", [10, 0, 3, 2], GameMode::Survival, &[]);
        h.run_player_cmd(u2, "UnregUser", "/register UnregPass1! UnregPass1!");
        h.server.clear_recorded();

        h.run_player_cmd(u2, "UnregUser", "/unregister Wrong1!");
        assert!(h.player_messages(u2).iter().any(|m| m.contains('2')));
        h.run_player_cmd(u2, "UnregUser", "/unregister Wrong2!");
        assert!(h.server.kicks().is_empty());
        h.run_player_cmd(u2, "UnregUser", "/unregister Wrong3!");
        assert_eq!(h.server.kicks().len(), 1);
        assert_eq!(h.server.kicks()[0].0, u2);
        assert!(h.auth_api().is_registered("UnregUser"));
        assert!(!h
            .plugin
            .storage()
            .can_resume_session("UnregUser", "10.0.3.2", unix_now_secs()));
        assert!(h.pre_login(u2, "UnregUser", [10, 0, 3, 2]).cancelled);
    }

    // [H-3] LoginCommand TOCTOU + unlock_player live verification
    #[test]
    fn login_toctou_and_unlock_live_verification() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "ToctouUser", [10, 0, 4, 1], GameMode::Survival, &[]);
        h.run_player_cmd(uuid, "ToctouUser", "/register InitPass1! InitPass1!");
        let old_hash = h
            .plugin
            .storage()
            .get_account("ToctouUser")
            .unwrap()
            .password_hash;

        // Logout so user is locked.
        h.run_player_cmd(uuid, "ToctouUser", "/logout");
        assert!(h.plugin.is_locked(uuid));

        // Admin concurrently resets password -> record_login with old expected_password_hash fails
        // and does NOT overwrite the new hash or create a session.
        h.run_console_cmd("/auth changepassword ToctouUser NewAdminPass2!");
        let new_hash = h
            .plugin
            .storage()
            .get_account("ToctouUser")
            .unwrap()
            .password_hash;
        assert_ne!(old_hash, new_hash);

        assert!(h
            .plugin
            .storage()
            .record_login(
                "ToctouUser",
                "10.0.4.1",
                Some(&old_hash),
                Some("$pbkdf2-sha256$i=10000$stale$overwrite".to_string()),
                600,
                unix_now_secs(),
            )
            .is_none());
        assert_eq!(
            h.plugin
                .storage()
                .get_account("ToctouUser")
                .unwrap()
                .password_hash,
            new_hash
        );
        assert!(h.plugin.is_locked(uuid));

        // unlock_player refuses when player is already offline or entity_id mismatches.
        assert!(!h.plugin.state.unlock_player(
            uuid,
            Some(EntityId(999)),
            "ToctouUser".to_string(),
            &*h.server
        ));
        assert!(h.plugin.is_locked(uuid));

        h.quit_player(uuid, "ToctouUser");
        assert!(!h.plugin.state.unlock_player(
            uuid,
            None,
            "ToctouUser".to_string(),
            &*h.server
        ));
        assert!(!h.plugin.is_authenticated(uuid));
    }

    // [M-1] Movement anchor anti-drift (100 micro-steps of 1e-4 rejected once > 1e-4 from anchor,
    //       look-only passes, NaN rejected, respawn updates anchor)
    #[test]
    fn movement_anchor_blocks_micro_step_drift_and_nan_while_allowing_look_only() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "Drifter", [10, 0, 5, 1], GameMode::Survival, &[]);
        assert!(h.plugin.is_locked(uuid));

        // Look-only at anchor passes.
        let mut look = PlayerMoveEvent {
            uuid,
            from: Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            to: Location::new(0.0, 64.0, 0.0, 180.0, 45.0, true),
            cancelled: false,
        };
        h.events.fire(&mut look);
        assert!(!look.cancelled);

        // 100 micro-steps of 1e-4 each (total 0.01 blocks): only step 1 is within 1e-4 of anchor,
        // steps 2..=100 MUST all be cancelled!
        let mut cancelled_count = 0usize;
        for step in 1..=100 {
            let prev_x = f64::from(step - 1) * 1e-4;
            let next_x = f64::from(step) * 1e-4;
            let mut ev = PlayerMoveEvent {
                uuid,
                from: Location::new(prev_x, 64.0, 0.0, 0.0, 0.0, true),
                to: Location::new(next_x, 64.0, 0.0, 0.0, 0.0, true),
                cancelled: false,
            };
            h.events.fire(&mut ev);
            if ev.cancelled {
                cancelled_count += 1;
            }
        }
        assert_eq!(
            cancelled_count, 99,
            "every micro-step beyond 1e-4 from fixed anchor must be cancelled"
        );

        // Non-finite coordinates cancelled.
        let mut nan_move = PlayerMoveEvent {
            uuid,
            from: Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            to: Location::new(f64::NAN, 64.0, 0.0, 0.0, 0.0, true),
            cancelled: false,
        };
        h.events.fire(&mut nan_move);
        assert!(nan_move.cancelled);

        // Respawn updates anchor to respawn_location.
        let new_spawn = Location::new(100.0, 70.0, -50.0, 0.0, 0.0, true);
        let mut respawn = PlayerRespawnEvent {
            uuid,
            respawn_world: "world".to_string(),
            respawn_location: new_spawn,
        };
        h.events.fire(&mut respawn);

        let mut look_at_respawn = PlayerMoveEvent {
            uuid,
            from: new_spawn,
            to: Location::new(100.0, 70.0, -50.0, 90.0, 0.0, true),
            cancelled: false,
        };
        h.events.fire(&mut look_at_respawn);
        assert!(!look_at_respawn.cancelled);

        let mut move_from_respawn = PlayerMoveEvent {
            uuid,
            from: new_spawn,
            to: Location::new(100.01, 70.0, -50.0, 0.0, 0.0, true),
            cancelled: false,
        };
        h.events.fire(&mut move_from_respawn);
        assert!(move_from_respawn.cancelled);
    }

    // [M-3] PlayerWorldChangeEvent while locked overwrites saved inventory & gamemode from the
    //       new world, re-hides inventory, downgrades Creative/Spectator, re-applies Blindness,
    //       and updates anchor (never carrying stale items across worlds).
    #[test]
    fn world_change_while_locked_rehides_inventory_blindness_and_updates_anchor() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let original_sword = ItemStack::new(276, 1, 0);
        let hub_compass = ItemStack::new(345, 1, 0);

        h.join_player(
            uuid,
            "Traveler",
            [10, 0, 6, 1],
            GameMode::Survival,
            &[(36, original_sword)],
        );
        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());

        // Simulate world transfer that moves player, gives hub item, clears Blindness, and
        // puts player in Creative in the new world.
        let new_loc = Location::new(50.0, 80.0, 50.0, 0.0, 0.0, true);
        h.server.teleport_player(uuid, new_loc).unwrap();
        h.server.set_player_slot(uuid, 37, Some(hub_compass.clone()));
        h.server.remove_potion_effect(uuid, EFFECT_BLINDNESS);
        h.server.set_gamemode(uuid, GameMode::Creative).unwrap();

        let mut wchange = PlayerWorldChangeEvent {
            uuid,
            from_world: "world".to_string(),
            to_world: "hub".to_string(),
        };
        h.events.fire(&mut wchange);

        // Hub item cleared, Blindness re-applied, Creative downgraded back to Adventure.
        assert!(h.server.get_player_slot(uuid, 37).is_none());
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_some());
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);

        // Anchor updated to new_loc: look-only at new_loc passes, drift fails.
        let mut look_new = PlayerMoveEvent {
            uuid,
            from: new_loc,
            to: Location::new(50.0, 80.0, 50.0, 45.0, 10.0, true),
            cancelled: false,
        };
        h.events.fire(&mut look_new);
        assert!(!look_new.cancelled);

        let mut drift_new = PlayerMoveEvent {
            uuid,
            from: new_loc,
            to: Location::new(50.05, 80.0, 50.0, 0.0, 0.0, true),
            cancelled: false,
        };
        h.events.fire(&mut drift_new);
        assert!(drift_new.cancelled);

        // Registering unlocks and restores the NEW world's hub compass & Creative mode (NOT the
        // old world's original_sword).
        h.run_player_cmd(uuid, "Traveler", "/register WorldPass9! WorldPass9!");
        assert!(h.plugin.is_authenticated(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert_eq!(h.server.get_player_slot(uuid, 37), Some(hub_compass));
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Creative);
    }

    // [M-4] `/auth changepassword` evicts & re-locks currently online authenticated target
    #[test]
    fn admin_changepassword_relocks_online_authenticated_target() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let item = ItemStack::new(264, 2, 0);

        h.join_player(uuid, "OnlineTarget", [10, 0, 7, 1], GameMode::Survival, &[(36, item.clone())]);
        h.run_player_cmd(uuid, "OnlineTarget", "/register OldSecret1! OldSecret1!");
        assert!(h.plugin.is_authenticated(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(item.clone()));
        h.server.clear_recorded();

        // Admin resets password while target is online & authenticated -> target is re-locked!
        assert_eq!(
            h.run_console_cmd("/auth changepassword OnlineTarget BrandNewPass2!"),
            CommandDispatchResult::Executed
        );
        assert!(h.plugin.is_locked(uuid));
        assert!(!h.plugin.is_authenticated(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_some());
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("管理员已重置你的账号密码")));

        // Must re-login with the NEW password to unlock and get items back.
        h.run_player_cmd(uuid, "OnlineTarget", "/login OldSecret1!");
        assert!(h.plugin.is_locked(uuid));
        h.run_player_cmd(uuid, "OnlineTarget", "/login BrandNewPass2!");
        assert!(h.plugin.is_authenticated(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(item));
    }

    // [M-6] PluginMessageEvent cancelled for arbitrary/BungeeCord channels while allowing brand
    #[test]
    fn plugin_message_cancelled_while_restricted_except_brand() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "ChannelTester", [10, 0, 8, 1], GameMode::Survival, &[]);
        assert!(h.plugin.is_locked(uuid));

        for blocked_channel in ["BungeeCord", "bungeecord:main", "FML|HS", "custom:mod"] {
            let mut ev = PluginMessageEvent {
                uuid,
                channel: blocked_channel.to_string(),
                data: vec![1, 2, 3],
                cancelled: false,
            };
            h.events.fire(&mut ev);
            assert!(
                ev.cancelled,
                "channel '{blocked_channel}' must be blocked while restricted"
            );
        }

        for allowed_channel in ["MC|Brand", "minecraft:brand"] {
            let mut ev = PluginMessageEvent {
                uuid,
                channel: allowed_channel.to_string(),
                data: b"vanilla".to_vec(),
                cancelled: false,
            };
            h.events.fire(&mut ev);
            assert!(
                !ev.cancelled,
                "brand channel '{allowed_channel}' must remain allowed while restricted"
            );
        }

        // After authentication, custom plugin messages pass cleanly.
        h.run_player_cmd(uuid, "ChannelTester", "/register BrandPass1! BrandPass1!");
        let mut after = PluginMessageEvent {
            uuid,
            channel: "BungeeCord".to_string(),
            data: vec![1, 2, 3],
            cancelled: false,
        };
        h.events.fire(&mut after);
        assert!(!after.cancelled);
    }

    // [L-2] Exact-case conflict in PlayerJoinEvent kicks immediately
    #[test]
    fn exact_case_conflict_in_join_event_kicks_immediately() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();

        h.join_player(u1, "CaseHero", [10, 0, 9, 1], GameMode::Survival, &[]);
        h.run_player_cmd(u1, "CaseHero", "/register CasePass1! CasePass1!");
        h.quit_player(u1, "CaseHero");
        h.server.clear_recorded();

        // Bypass PreLogin and join directly with differing capitalization -> kicked in Join!
        h.join_player(u2, "casehero", [10, 0, 9, 2], GameMode::Survival, &[]);
        assert_eq!(h.server.kicks().len(), 1);
        assert_eq!(h.server.kicks()[0].0, u2);
        assert!(h.server.kicks()[0]
            .1
            .to_plain_text()
            .contains("CaseHero"));
        assert!(!h.plugin.is_authenticated(u2));
    }

    // [L-6] canonical_ip maps ::ffff:127.0.0.1 -> 127.0.0.1 and matches session resume
    #[test]
    fn ipv4_mapped_ipv6_matches_ipv4_session_resume() {
        assert_eq!(
            canonical_ip("::ffff:127.0.0.1".parse().unwrap()),
            "127.0.0.1"
        );

        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player_custom(
            EntityId(1),
            uuid,
            "DualStack",
            SocketAddr::new("10.0.10.5".parse().unwrap(), 25565),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(uuid, "DualStack", "/register DualPass9! DualPass9!");
        assert!(h.plugin.is_authenticated(uuid));
        h.quit_player(uuid, "DualStack");

        // Reconnect from IPv4-mapped IPv6 address `::ffff:10.0.10.5` -> session resumes cleanly!
        h.join_player_custom(
            EntityId(2),
            uuid,
            "DualStack",
            SocketAddr::new("::ffff:10.0.10.5".parse().unwrap(), 25566),
            GameMode::Survival,
            &[],
        );
        assert!(!h.plugin.is_locked(uuid));
        assert!(h.plugin.is_authenticated(uuid));
    }

    // [L-6 & L-3 & M-5] Spectator downgrade/restore, /auth forcelogin preserves legitimate
    //                   Blindness on already-authenticated player, admin register uses "admin" IP,
    //                   and RegisterCommand validates username.
    #[test]
    fn spectator_downgrade_forcelogin_noop_admin_ip_and_username_validation() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let spec_uuid = Uuid::new_v4();
        let admin_uuid = Uuid::new_v4();

        // Spectator downgraded to Adventure on lockdown, restored to Spectator on unlock.
        h.join_player(spec_uuid, "SpecUser", [10, 0, 11, 1], GameMode::Spectator, &[]);
        assert!(h.plugin.is_locked(spec_uuid));
        assert_eq!(
            h.server.get_player(spec_uuid).unwrap().gamemode,
            GameMode::Adventure
        );
        assert!(
            !h.server.closed_windows().is_empty(),
            "enter_lockdown must close open windows before snapshotting"
        );

        h.run_player_cmd(spec_uuid, "SpecUser", "/register SpecPass9! SpecPass9!");
        assert!(h.plugin.is_authenticated(spec_uuid));
        assert_eq!(
            h.server.get_player(spec_uuid).unwrap().gamemode,
            GameMode::Spectator
        );

        // Legitimate Blindness applied after authentication must NOT be stripped by `/auth forcelogin`.
        h.server.add_potion_effect(spec_uuid, EFFECT_BLINDNESS, 0, 400);
        h.server.clear_recorded();
        h.run_console_cmd("/auth forcelogin SpecUser");
        assert!(
            h.server
                .get_player_potion_effect(spec_uuid, EFFECT_BLINDNESS)
                .is_some(),
            "forcelogin on already-authenticated player must preserve legitimate Blindness"
        );
        assert!(h
            .console_messages()
            .iter()
            .any(|m| m.contains("已经处于登录状态")));

        // In-game admin `/auth register` records "admin" IP, not admin's personal IP.
        h.permissions.add_op(admin_uuid);
        h.join_player(admin_uuid, "AdminHelper", [10, 0, 11, 2], GameMode::Survival, &[]);
        h.run_player_cmd(admin_uuid, "AdminHelper", "/register AdminPass9! AdminPass9!");
        h.run_player_cmd(
            admin_uuid,
            "AdminHelper",
            "/auth register FriendOne FriendPass9!",
        );
        let friend_acct = h.plugin.storage().get_account("FriendOne").unwrap();
        assert_eq!(friend_acct.registered_ip, "admin");
        assert_eq!(h.plugin.storage().count_accounts_by_ip("10.0.11.2"), 1);

        // RegisterCommand rejects invalid Minecraft username.
        let bad_uuid = Uuid::new_v4();
        h.join_player(bad_uuid, "Bad Name!", [10, 0, 11, 3], GameMode::Survival, &[]);
        h.server.clear_recorded();
        h.run_player_cmd(bad_uuid, "Bad Name!", "/register ValidPass9! ValidPass9!");
        assert!(h.plugin.is_locked(bad_uuid));
        assert!(!h.auth_api().is_registered("Bad Name!"));
        assert!(h
            .player_messages(bad_uuid)
            .iter()
            .any(|m| m.contains("用户名格式无效")));
    }

    // [H-2] Async-kick ServerHandle wrapper: kick_player does NOT synchronously remove the player
    // from the registry (mirroring real Tokio connection teardown). Verifies Creative/Spectator is
    // NEVER restored before kick_player, player remains locked & restricted for in-flight packets,
    // tick_locked does not double-kick or send reminders while kicking, and PlayerQuitEvent cleans up.
    #[test]
    fn async_kick_keeps_adventure_mode_and_lockdown_until_quit_without_double_kick() {
        struct AsyncKickServer {
            inner: Arc<MockServerHandle>,
            kicks: parking_lot::Mutex<Vec<(Uuid, ChatComponent)>>,
        }

        impl ServerHandle for AsyncKickServer {
            fn server_version(&self) -> &str {
                self.inner.server_version()
            }
            fn config(&self) -> ServerConfig {
                self.inner.config()
            }
            fn online_players(&self) -> Vec<PlayerSnapshot> {
                self.inner.online_players()
            }
            fn online_player_count(&self) -> usize {
                self.inner.online_player_count()
            }
            fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
                self.inner.get_player(uuid)
            }
            fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
                self.inner.get_player_by_name(name)
            }
            fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
                self.inner.send_message(uuid, message)
            }
            fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
                self.inner.send_action_bar(uuid, message)
            }
            fn send_title(
                &self,
                uuid: Uuid,
                title: Option<ChatComponent>,
                subtitle: Option<ChatComponent>,
                fade_in: i32,
                stay: i32,
                fade_out: i32,
            ) -> anyhow::Result<()> {
                self.inner
                    .send_title(uuid, title, subtitle, fade_in, stay, fade_out)
            }
            fn broadcast(&self, message: ChatComponent) {
                self.inner.broadcast(message);
            }
            fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
                // Intentionally leave player online in `inner` to simulate async TCP disconnect!
                self.kicks.lock().push((uuid, reason));
                Ok(())
            }
            fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
                self.inner.teleport_player(uuid, location)
            }
            fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
                self.inner.set_gamemode(uuid, gamemode)
            }
            fn send_plugin_message(
                &self,
                uuid: Uuid,
                channel: &str,
                data: &[u8],
            ) -> anyhow::Result<()> {
                self.inner.send_plugin_message(uuid, channel, data)
            }
            fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
                self.inner.get_block(pos)
            }
            fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
                self.inner.set_block(pos, state)
            }
            fn world_time(&self) -> i64 {
                self.inner.world_time()
            }
            fn set_world_time(&self, time: i64) {
                self.inner.set_world_time(time);
            }
            fn tps(&self) -> f64 {
                self.inner.tps()
            }
            fn save_world(&self) -> anyhow::Result<()> {
                self.inner.save_world()
            }
            fn request_shutdown(&self) {
                self.inner.request_shutdown();
            }
            fn loaded_plugins(&self) -> Vec<PluginMetadata> {
                self.inner.loaded_plugins()
            }
            fn send_console_message(&self, message: ChatComponent) {
                self.inner.send_console_message(message);
            }
            fn set_player_slot(&self, uuid: Uuid, slot: usize, item: a05777mc_types::Slot) -> bool {
                self.inner.set_player_slot(uuid, slot, item)
            }
            fn get_player_slot(&self, uuid: Uuid, slot: usize) -> a05777mc_types::Slot {
                self.inner.get_player_slot(uuid, slot)
            }
            fn get_player_inventory(&self, uuid: Uuid) -> Vec<a05777mc_types::Slot> {
                self.inner.get_player_inventory(uuid)
            }
            fn clear_inventory(&self, uuid: Uuid) {
                self.inner.clear_inventory(uuid);
            }
            fn close_window(&self, uuid: Uuid, window_id: u8) {
                self.inner.close_window(uuid, window_id);
            }
            fn add_potion_effect(&self, uuid: Uuid, effect_id: i8, amplifier: i8, duration: i32) {
                self.inner
                    .add_potion_effect(uuid, effect_id, amplifier, duration);
            }
            fn remove_potion_effect(&self, uuid: Uuid, effect_id: i8) {
                self.inner.remove_potion_effect(uuid, effect_id);
            }
            fn get_player_potion_effect(&self, uuid: Uuid, effect_id: i8) -> Option<(i8, i32)> {
                self.inner.get_player_potion_effect(uuid, effect_id)
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(AuthStorage::new(tmp.path().join("auth.json")));
        storage.load_or_create_dir();
        let state = AuthState::new(None, fast_test_config(), storage);

        let mock = Arc::new(MockServerHandle::new());
        let mut sc = ServerConfig::default();
        sc.network.online_mode = false;
        mock.set_config(sc);

        let async_srv = AsyncKickServer {
            inner: Arc::clone(&mock),
            kicks: parking_lot::Mutex::new(Vec::new()),
        };

        let uuid = Uuid::new_v4();
        let sword = ItemStack::new(276, 1, 0);
        let mut snap = PlayerSnapshot::new(
            EntityId(77),
            uuid,
            "AsyncCreative",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            TestHarness::addr([10, 0, 12, 1]),
        );
        snap.gamemode = GameMode::Creative;
        mock.add_player(snap);
        mock.set_player_slot(uuid, 36, Some(sword.clone()));

        state.enter_lockdown(
            uuid,
            "AsyncCreative".to_string(),
            "10.0.12.1".to_string(),
            &async_srv,
        );
        assert_eq!(mock.get_player(uuid).unwrap().gamemode, GameMode::Adventure);
        assert!(mock.get_player_slot(uuid, 36).is_none());

        // Trigger timeout kick via 10 ticks -> kick_player runs asynchronously.
        for _ in 0..10 {
            state.tick_locked(&async_srv);
        }
        assert_eq!(async_srv.kicks.lock().len(), 1);
        // Inventory restored for snapshot safety, BUT Creative mode MUST NOT be restored before disconnect!
        assert_eq!(mock.get_player_slot(uuid, 36), Some(sword));
        assert_eq!(
            mock.get_player(uuid).unwrap().gamemode,
            GameMode::Adventure,
            "Creative mode must never be restored before async kick completes"
        );
        assert!(state.is_locked(uuid));
        assert!(state.is_restricted(uuid, &async_srv));

        // Subsequent ticks while kicking must NOT double-kick or send reminders.
        mock.clear_recorded();
        for _ in 0..5 {
            state.tick_locked(&async_srv);
        }
        assert_eq!(async_srv.kicks.lock().len(), 1);
        assert!(mock.sent_action_bars().is_empty());

        // Cannot unlock mid-kick.
        assert!(!state.unlock_player(
            uuid,
            Some(EntityId(77)),
            "AsyncCreative".to_string(),
            &async_srv
        ));

        // When PlayerQuitEvent finally arrives after disconnect, entry is cleaned up.
        mock.remove_player(uuid);
        state.handle_quit(uuid, &async_srv);
        assert!(!state.is_locked(uuid));
    }

    // -----------------------------------------------------------------------
    // Wave R2C regression tests (CryptoWorkerPool, PlayerAuthSuccessEvent,
    // Lobby join world-change race, BedWars interop, cooldowns, UX polish)
    // -----------------------------------------------------------------------

    #[test]
    fn async_crypto_worker_pool_handles_register_and_login_off_thread() {
        let h = TestHarness::with_config_async(fast_test_config(), false);
        let api = h.auth_api();
        let uuid = Uuid::new_v4();

        type RecordedAuthEvent = (Uuid, String, bool, std::thread::ThreadId);
        let auth_events: Arc<parking_lot::Mutex<Vec<RecordedAuthEvent>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        {
            let recorded = Arc::clone(&auth_events);
            h.events.register::<PlayerAuthSuccessEvent, _>(
                "async-observer",
                EventPriority::Normal,
                move |ev| {
                    recorded.lock().push((
                        ev.uuid,
                        ev.username.clone(),
                        ev.resumed_session,
                        std::thread::current().id(),
                    ));
                },
            );
        }

        let caller_tid = std::thread::current().id();
        h.join_player(uuid, "AsyncUser", [10, 0, 20, 1], GameMode::Survival, &[]);
        assert!(api.is_locked(uuid));

        assert_eq!(
            h.run_player_cmd(uuid, "AsyncUser", "/register AsyncPass99! AsyncPass99!"),
            CommandDispatchResult::Executed
        );
        h.plugin.wait_crypto_idle();
        assert!(!api.is_locked(uuid));
        assert!(api.is_authenticated(uuid));

        {
            let evs = auth_events.lock();
            assert_eq!(evs.len(), 1);
            assert_eq!(evs[0].0, uuid);
            assert_eq!(evs[0].1, "AsyncUser");
            assert!(!evs[0].2);
            assert_ne!(
                evs[0].3, caller_tid,
                "PBKDF2 & unlock must execute on dedicated crypto worker thread"
            );
        }

        // Logout & re-login off-thread.
        assert_eq!(
            h.run_player_cmd(uuid, "AsyncUser", "/logout"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_locked(uuid));

        assert_eq!(
            h.run_player_cmd(uuid, "AsyncUser", "/login AsyncPass99!"),
            CommandDispatchResult::Executed
        );
        h.plugin.wait_crypto_idle();
        assert!(api.is_authenticated(uuid));
        assert_eq!(auth_events.lock().len(), 2);
    }

    #[test]
    fn auth_success_event_fired_on_register_login_forcelogin_resume_and_not_when_inactive() {
        // Active offline server: fires on register, login, forcelogin, and session resume.
        let h = TestHarness::with_config(fast_test_config(), false);
        let events_log: Arc<parking_lot::Mutex<Vec<(Uuid, String, bool)>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        {
            let log = Arc::clone(&events_log);
            h.events.register::<PlayerAuthSuccessEvent, _>(
                "event-recorder",
                EventPriority::Normal,
                move |ev| {
                    log.lock()
                        .push((ev.uuid, ev.username.clone(), ev.resumed_session));
                },
            );
        }

        let u1 = Uuid::new_v4();
        h.join_player(u1, "EvUser1", [10, 0, 21, 1], GameMode::Survival, &[]);
        h.run_player_cmd(u1, "EvUser1", "/register EventPass1! EventPass1!");
        assert_eq!(
            *events_log.lock(),
            vec![(u1, "EvUser1".to_string(), false)]
        );

        // Same-IP reconnect -> session resume fires with resumed_session = true.
        h.quit_player(u1, "EvUser1");
        h.join_player(u1, "EvUser1", [10, 0, 21, 1], GameMode::Survival, &[]);
        assert_eq!(
            *events_log.lock(),
            vec![
                (u1, "EvUser1".to_string(), false),
                (u1, "EvUser1".to_string(), true),
            ]
        );

        // Logout & /login -> fires with resumed_session = false.
        h.run_player_cmd(u1, "EvUser1", "/logout");
        h.run_player_cmd(u1, "EvUser1", "/login EventPass1!");
        assert_eq!(events_log.lock().len(), 3);
        assert_eq!(events_log.lock()[2], (u1, "EvUser1".to_string(), false));

        // /auth forcelogin -> fires with resumed_session = false.
        let u2 = Uuid::new_v4();
        h.join_player(u2, "EvUser2", [10, 0, 21, 2], GameMode::Survival, &[]);
        h.run_console_cmd("/auth forcelogin EvUser2");
        assert_eq!(events_log.lock().len(), 4);
        assert_eq!(events_log.lock()[3], (u2, "EvUser2".to_string(), false));

        // Inactive online-mode server: MUST NOT fire PlayerAuthSuccessEvent.
        let h_online = TestHarness::with_config(fast_test_config(), true);
        let online_log: Arc<parking_lot::Mutex<Vec<PlayerAuthSuccessEvent>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        {
            let log = Arc::clone(&online_log);
            h_online.events.register::<PlayerAuthSuccessEvent, _>(
                "online-recorder",
                EventPriority::Normal,
                move |ev| {
                    log.lock().push(ev.clone());
                },
            );
        }
        let u3 = Uuid::new_v4();
        h_online.join_player(u3, "OnlinePlayer", [10, 0, 21, 3], GameMode::Survival, &[]);
        assert!(h_online.plugin.is_authenticated(u3));
        assert!(
            online_log.lock().is_empty(),
            "PlayerAuthSuccessEvent must not fire when auth is inactive"
        );
    }

    #[test]
    fn join_time_world_change_before_highest_join_does_not_wipe_lobby_hotbar_or_leave_blindness_on_resume()
    {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let lobby_compass = ItemStack::new(345, 1, 0);
        let lobby_clock = ItemStack::new(347, 1, 0);

        // Register a Lobby-style Normal listener that transfers `world -> bw_lobby` (synchronously
        // firing `PlayerWorldChangeEvent`), clears effects, and equips Lobby hotbar BEFORE
        // AuthPlugin's `PlayerJoinEvent(Highest)` runs!
        {
            let server = Arc::clone(&h.server);
            let compass = lobby_compass.clone();
            let clock = lobby_clock.clone();
            h.events.register::<PlayerJoinEvent, _>(
                "mock-lobby-transfer",
                EventPriority::Normal,
                move |ev| {
                    let _ = server.transfer_player_world(
                        ev.uuid,
                        "bw_lobby",
                        Location::new(0.0, 100.0, 0.0, 0.0, 0.0, true),
                    );
                    server.clear_inventory(ev.uuid);
                    server.clear_potion_effects(ev.uuid);
                    let _ = server.set_player_slot(ev.uuid, 36, Some(compass.clone()));
                    let _ = server.set_player_slot(ev.uuid, 44, Some(clock.clone()));
                },
            );
        }

        // First join: new account -> locked with lobby hotbar hidden, then registers & gets hotbar.
        h.join_player(uuid, "LobbyResumer", [10, 0, 22, 1], GameMode::Adventure, &[]);
        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        h.run_player_cmd(uuid, "LobbyResumer", "/register ResumePass9! ResumePass9!");
        assert!(h.plugin.is_authenticated(uuid));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(lobby_compass.clone()));
        assert_eq!(h.server.get_player_slot(uuid, 44), Some(lobby_clock.clone()));

        // Quit and reconnect from SAME IP (Session Resume):
        // Lobby's world transfer fires PlayerWorldChangeEvent BEFORE Auth's PlayerJoinEvent(Highest).
        // `handle_world_change` must NOT prematurely enter lockdown, wipe hotbar, or leave Blindness!
        h.quit_player(uuid, "LobbyResumer");
        h.join_player_custom(
            EntityId(2),
            uuid,
            "LobbyResumer",
            TestHarness::addr([10, 0, 22, 1]),
            GameMode::Adventure,
            &[],
        );

        assert!(!h.plugin.is_locked(uuid));
        assert!(h.plugin.is_authenticated(uuid));
        assert_eq!(
            h.server.get_player_slot(uuid, 36),
            Some(lobby_compass),
            "Lobby hotbar slot 36 must survive join-time world transfer on Session Resume"
        );
        assert_eq!(
            h.server.get_player_slot(uuid, 44),
            Some(lobby_clock),
            "Lobby hotbar slot 44 must survive join-time world transfer on Session Resume"
        );
        assert!(
            h.server
                .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
                .is_none(),
            "Session Resume must never leave residual Blindness from join-time world transfer"
        );
    }

    #[test]
    fn world_change_while_locked_overwrites_bedwars_gear_and_spectator_with_lobby_state() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();
        let bedwars_sword = ItemStack::new(276, 1, 0);
        let lobby_compass = ItemStack::new(345, 1, 0);

        // Player is locked while in a BedWars arena as Spectator holding BedWars gear.
        h.join_player(
            uuid,
            "BwTransfer",
            [10, 0, 23, 1],
            GameMode::Spectator,
            &[(36, bedwars_sword)],
        );
        assert!(h.plugin.is_locked(uuid));
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);
        assert!(h.server.get_player_slot(uuid, 36).is_none());

        // Arena ends and moves player to `bw_lobby` with Adventure mode and Lobby compass.
        let lobby_loc = Location::new(10.0, 100.0, 10.0, 0.0, 0.0, true);
        h.server.teleport_player(uuid, lobby_loc).unwrap();
        h.server.set_gamemode(uuid, GameMode::Adventure).unwrap();
        h.server.clear_inventory(uuid);
        h.server.set_player_slot(uuid, 40, Some(lobby_compass.clone()));
        h.server.remove_potion_effect(uuid, EFFECT_BLINDNESS);

        let mut wchange = PlayerWorldChangeEvent {
            uuid,
            from_world: "bw_arena_1".to_string(),
            to_world: "bw_lobby".to_string(),
        };
        h.events.fire(&mut wchange);

        // Still locked: Lobby compass hidden while locked, Blindness re-applied.
        assert!(h.plugin.is_locked(uuid));
        assert!(h.server.get_player_slot(uuid, 40).is_none());
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_some());

        // On login: MUST restore Lobby compass & keep Adventure (NEVER BedWars sword or Spectator!).
        h.run_player_cmd(uuid, "BwTransfer", "/register LobbyClean9! LobbyClean9!");
        assert!(h.plugin.is_authenticated(uuid));
        assert!(
            h.server.get_player_slot(uuid, 36).is_none(),
            "old BedWars gear must never carry over into Lobby"
        );
        assert_eq!(h.server.get_player_slot(uuid, 40), Some(lobby_compass));
        assert_eq!(
            h.server.get_player(uuid).unwrap().gamemode,
            GameMode::Adventure,
            "stale Spectator mode from BedWars must never carry over into Lobby"
        );
    }

    struct MockBedwarsApi {
        player_arenas: parking_lot::RwLock<std::collections::HashMap<Uuid, String>>,
        leave_calls: parking_lot::Mutex<Vec<Uuid>>,
    }

    impl MockBedwarsApi {
        fn new() -> Self {
            Self {
                player_arenas: parking_lot::RwLock::new(std::collections::HashMap::new()),
                leave_calls: parking_lot::Mutex::new(Vec::new()),
            }
        }

        fn put_in_arena(&self, uuid: Uuid, arena_id: &str) {
            self.player_arenas
                .write()
                .insert(uuid, arena_id.to_string());
        }

        fn leave_calls(&self) -> Vec<Uuid> {
            self.leave_calls.lock().clone()
        }
    }

    impl a05777mc_bedwars_api::BedwarsApi for MockBedwarsApi {
        fn join_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn join_mode(
            &self,
            _player_uuid: Uuid,
            _mode: a05777mc_bedwars_api::BedwarsMode,
        ) -> anyhow::Result<a05777mc_bedwars_api::ArenaId> {
            Ok(String::new())
        }
        fn quick_join(
            &self,
            _player_uuid: Uuid,
        ) -> anyhow::Result<a05777mc_bedwars_api::ArenaId> {
            Ok(String::new())
        }
        fn leave_arena(&self, player_uuid: Uuid) -> anyhow::Result<()> {
            self.leave_calls.lock().push(player_uuid);
            self.player_arenas.write().remove(&player_uuid);
            Ok(())
        }
        fn rejoin_arena(
            &self,
            _player_uuid: Uuid,
        ) -> anyhow::Result<a05777mc_bedwars_api::ArenaId> {
            Ok(String::new())
        }
        fn spectate_arena(&self, _player_uuid: Uuid, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_start(&self, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_stop(&self, _arena_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn arenas(&self) -> Vec<a05777mc_bedwars_api::ArenaSnapshot> {
            Vec::new()
        }
        fn get_arena(&self, _arena_id: &str) -> Option<a05777mc_bedwars_api::ArenaSnapshot> {
            None
        }
        fn online_in_mode(&self, _mode: a05777mc_bedwars_api::BedwarsMode) -> usize {
            0
        }
        fn total_playing(&self) -> usize {
            self.player_arenas.read().len()
        }
        fn player_arena(&self, player_uuid: Uuid) -> Option<a05777mc_bedwars_api::ArenaId> {
            self.player_arenas.read().get(&player_uuid).cloned()
        }
        fn player_team(&self, _player_uuid: Uuid) -> Option<a05777mc_bedwars_api::TeamColor> {
            None
        }
        fn get_stats(&self, _player_uuid: Uuid) -> Option<a05777mc_bedwars_api::BedwarsPlayerStats> {
            None
        }
        fn top_leaderboard(
            &self,
            _metric: a05777mc_bedwars_api::LeaderboardMetric,
            _limit: usize,
        ) -> Vec<a05777mc_bedwars_api::LeaderboardEntry> {
            Vec::new()
        }
        fn open_item_shop(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_upgrades_shop(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_quick_buy_editor(&self, _player_uuid: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn register_shop_item(&self, _item: a05777mc_bedwars_api::ShopItemDef) {}
        fn register_shop_category(
            &self,
            _provider: Arc<dyn a05777mc_bedwars_api::ShopCategoryProvider>,
        ) {
        }
        fn register_team_upgrade(
            &self,
            _handler: Arc<dyn a05777mc_bedwars_api::TeamUpgradeHandler>,
        ) {
        }
        fn register_trap_handler(
            &self,
            _handler: Arc<dyn a05777mc_bedwars_api::CustomTrapHandler>,
        ) {
        }
        fn register_special_item_handler(
            &self,
            _handler: Arc<dyn a05777mc_bedwars_api::SpecialItemHandler>,
        ) {
        }
        fn register_cosmetic_hook(&self, _hook: Arc<dyn a05777mc_bedwars_api::CosmeticHook>) {}
        fn register_scoreboard_provider(
            &self,
            _provider: Arc<dyn a05777mc_bedwars_api::ScoreboardProvider>,
        ) {
        }
        fn register_placeholder_provider(
            &self,
            _provider: Arc<dyn a05777mc_bedwars_api::PlaceholderProvider>,
        ) {
        }
        fn set_party_hook(&self, _hook: Arc<dyn a05777mc_bedwars_api::PartyHook>) {}
        fn set_stats_storage(&self, _backend: Arc<dyn a05777mc_bedwars_api::StatsStorageBackend>) {}
        fn register_arena(&self, _config: a05777mc_bedwars_api::ArenaConfig) -> anyhow::Result<()> {
            Ok(())
        }
        fn reload_arenas(&self) -> anyhow::Result<usize> {
            Ok(0)
        }
    }

    #[test]
    fn bedwars_arena_guard_blocks_logout_unregister_and_admin_evicts_before_locking() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let bw = Arc::new(MockBedwarsApi::new());
        h.services
            .register(Arc::clone(&bw) as Arc<dyn a05777mc_bedwars_api::BedwarsApi>);

        let uuid = Uuid::new_v4();
        h.join_player(uuid, "ArenaPlayer", [10, 0, 24, 1], GameMode::Survival, &[]);
        h.run_player_cmd(uuid, "ArenaPlayer", "/register ArenaPass9! ArenaPass9!");
        assert!(h.plugin.is_authenticated(uuid));

        // Player enters a BedWars match -> /logout and /unregister MUST be blocked!
        bw.put_in_arena(uuid, "solo_1");
        h.server.clear_recorded();
        h.run_player_cmd(uuid, "ArenaPlayer", "/logout");
        assert!(h.plugin.is_authenticated(uuid));
        assert!(!h.plugin.is_locked(uuid));
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("正在对局中")));

        h.server.clear_recorded();
        h.run_player_cmd(uuid, "ArenaPlayer", "/unregister ArenaPass9!");
        assert!(h.plugin.is_authenticated(uuid));
        assert!(h.auth_api().is_registered("ArenaPlayer"));
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("正在对局中")));

        // Admin `/auth changepassword` MUST call `bw.leave_arena(uuid)` BEFORE locking!
        h.run_console_cmd("/auth changepassword ArenaPlayer ResetArena9!");
        assert_eq!(bw.leave_calls(), vec![uuid]);
        assert!(bw.player_arena(uuid).is_none());
        assert!(h.plugin.is_locked(uuid));
        assert!(!h.plugin.is_authenticated(uuid));

        // Log back in, enter another match, and test `/auth unregister` also evicts before locking.
        h.run_player_cmd(uuid, "ArenaPlayer", "/login ResetArena9!");
        assert!(h.plugin.is_authenticated(uuid));
        bw.put_in_arena(uuid, "doubles_2");
        h.run_console_cmd("/auth unregister ArenaPlayer");
        assert_eq!(bw.leave_calls(), vec![uuid, uuid]);
        assert!(bw.player_arena(uuid).is_none());
        assert!(h.plugin.is_locked(uuid));
    }

    #[test]
    fn logout_enforces_usage_and_15s_cooldown() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "CooldownUser", [10, 0, 25, 1], GameMode::Survival, &[]);
        h.run_player_cmd(uuid, "CooldownUser", "/register CoolPass9! CoolPass9!");
        assert!(h.plugin.is_authenticated(uuid));

        // Extra args rejected with usage hint (does NOT consume cooldown).
        h.server.clear_recorded();
        h.run_player_cmd(uuid, "CooldownUser", "/logout extra");
        assert!(h.plugin.is_authenticated(uuid));
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("/logout")));

        // First /logout succeeds.
        h.run_player_cmd(uuid, "CooldownUser", "/logout");
        assert!(h.plugin.is_locked(uuid));

        // Log back in and immediately try /logout again -> blocked by 15s cooldown!
        h.run_player_cmd(uuid, "CooldownUser", "/login CoolPass9!");
        assert!(h.plugin.is_authenticated(uuid));
        h.server.clear_recorded();
        h.run_player_cmd(uuid, "CooldownUser", "/logout");
        assert!(h.plugin.is_authenticated(uuid));
        assert!(!h.plugin.is_locked(uuid));
        assert!(h
            .player_messages(uuid)
            .iter()
            .any(|m| m.contains("操作过于频繁")));

        // Clearing cooldowns (test helper) allows /logout again immediately.
        h.plugin.clear_logout_cooldowns();
        h.run_player_cmd(uuid, "CooldownUser", "/logout");
        assert!(h.plugin.is_locked(uuid));
    }

    #[test]
    fn pure_look_after_same_world_teleport_resyncs_anchor_and_stays_smooth() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "TpLooker", [10, 0, 26, 1], GameMode::Survival, &[]);
        assert!(h.plugin.is_locked(uuid));

        // Simulate same-world server teleport (e.g., Lobby void rescue or `/tp`) to (40, 80, -30)
        // without firing PlayerWorldChangeEvent.
        let tp_loc = Location::new(40.0, 80.0, -30.0, 0.0, 0.0, true);
        let mut pure_look_after_tp = PlayerMoveEvent {
            uuid,
            from: tp_loc,
            to: Location::new(40.0, 80.0, -30.0, 120.0, -15.0, true),
            cancelled: false,
        };
        h.events.fire(&mut pure_look_after_tp);
        assert!(
            !pure_look_after_tp.cancelled,
            "pure head rotation after same-world teleport must remain smooth and re-sync anchor"
        );

        // Moving away from the new re-synced anchor MUST be cancelled!
        let mut walk_from_tp = PlayerMoveEvent {
            uuid,
            from: tp_loc,
            to: Location::new(40.05, 80.0, -30.0, 120.0, -15.0, true),
            cancelled: false,
        };
        h.events.fire(&mut walk_from_tp);
        assert!(walk_from_tp.cancelled);
    }

    #[test]
    fn unlock_sends_title_reset_clears_actionbar_and_skips_empty_slots() {
        struct SlotCountingServer {
            inner: Arc<MockServerHandle>,
            slot_writes: parking_lot::Mutex<Vec<(usize, bool)>>,
        }

        impl ServerHandle for SlotCountingServer {
            fn server_version(&self) -> &str {
                self.inner.server_version()
            }
            fn config(&self) -> ServerConfig {
                self.inner.config()
            }
            fn online_players(&self) -> Vec<PlayerSnapshot> {
                self.inner.online_players()
            }
            fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
                self.inner.get_player(uuid)
            }
            fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
                self.inner.get_player_by_name(name)
            }
            fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
                self.inner.send_message(uuid, message)
            }
            fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
                self.inner.send_action_bar(uuid, message)
            }
            fn send_title(
                &self,
                uuid: Uuid,
                title: Option<ChatComponent>,
                subtitle: Option<ChatComponent>,
                fade_in: i32,
                stay: i32,
                fade_out: i32,
            ) -> anyhow::Result<()> {
                self.inner
                    .send_title(uuid, title, subtitle, fade_in, stay, fade_out)
            }
            fn broadcast(&self, message: ChatComponent) {
                self.inner.broadcast(message);
            }
            fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
                self.inner.kick_player(uuid, reason)
            }
            fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
                self.inner.teleport_player(uuid, location)
            }
            fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
                self.inner.set_gamemode(uuid, gamemode)
            }
            fn send_plugin_message(
                &self,
                uuid: Uuid,
                channel: &str,
                data: &[u8],
            ) -> anyhow::Result<()> {
                self.inner.send_plugin_message(uuid, channel, data)
            }
            fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
                self.inner.get_block(pos)
            }
            fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
                self.inner.set_block(pos, state)
            }
            fn world_time(&self) -> i64 {
                self.inner.world_time()
            }
            fn set_world_time(&self, time: i64) {
                self.inner.set_world_time(time);
            }
            fn tps(&self) -> f64 {
                self.inner.tps()
            }
            fn save_world(&self) -> anyhow::Result<()> {
                self.inner.save_world()
            }
            fn request_shutdown(&self) {
                self.inner.request_shutdown();
            }
            fn loaded_plugins(&self) -> Vec<PluginMetadata> {
                self.inner.loaded_plugins()
            }
            fn send_console_message(&self, message: ChatComponent) {
                self.inner.send_console_message(message);
            }
            fn set_player_slot(&self, uuid: Uuid, slot: usize, item: a05777mc_types::Slot) -> bool {
                self.slot_writes.lock().push((slot, item.is_some()));
                self.inner.set_player_slot(uuid, slot, item)
            }
            fn get_player_slot(&self, uuid: Uuid, slot: usize) -> a05777mc_types::Slot {
                self.inner.get_player_slot(uuid, slot)
            }
            fn get_player_inventory(&self, uuid: Uuid) -> Vec<a05777mc_types::Slot> {
                self.inner.get_player_inventory(uuid)
            }
            fn clear_inventory(&self, uuid: Uuid) {
                self.inner.clear_inventory(uuid);
            }
            fn close_window(&self, uuid: Uuid, window_id: u8) {
                self.inner.close_window(uuid, window_id);
            }
            fn add_potion_effect(&self, uuid: Uuid, effect_id: i8, amplifier: i8, duration: i32) {
                self.inner
                    .add_potion_effect(uuid, effect_id, amplifier, duration);
            }
            fn remove_potion_effect(&self, uuid: Uuid, effect_id: i8) {
                self.inner.remove_potion_effect(uuid, effect_id);
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let storage = Arc::new(AuthStorage::new(tmp.path().join("auth.json")));
        storage.load_or_create_dir();
        let state = AuthState::new(None, fast_test_config(), storage);

        let mock = Arc::new(MockServerHandle::new());
        let mut sc = ServerConfig::default();
        sc.network.online_mode = false;
        mock.set_config(sc);

        let counting = SlotCountingServer {
            inner: Arc::clone(&mock),
            slot_writes: parking_lot::Mutex::new(Vec::new()),
        };

        let uuid = Uuid::new_v4();
        let sword = ItemStack::new(276, 1, 0);
        let compass = ItemStack::new(345, 1, 0);
        mock.add_player(PlayerSnapshot::new(
            EntityId(10),
            uuid,
            "SlotTester",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            TestHarness::addr([10, 0, 27, 1]),
        ));
        mock.set_player_slot(uuid, 36, Some(sword.clone()));
        mock.set_player_slot(uuid, 44, Some(compass.clone()));

        state.enter_lockdown(
            uuid,
            "SlotTester".to_string(),
            "10.0.27.1".to_string(),
            &counting,
        );
        counting.slot_writes.lock().clear();
        mock.clear_recorded();

        assert!(state.unlock_player(
            uuid,
            Some(EntityId(10)),
            "SlotTester".to_string(),
            &counting,
        ));

        // Only the 2 non-empty slots (36 and 44) should be sent, NOT all 45 slots!
        let writes = counting.slot_writes.lock().clone();
        assert_eq!(writes, vec![(36, true), (44, true)]);
        assert_eq!(mock.get_player_slot(uuid, 36), Some(sword));
        assert_eq!(mock.get_player_slot(uuid, 44), Some(compass));

        // Title reset packet: (None, None, 0, 0, 0)
        let titles = mock.sent_titles();
        assert_eq!(titles.len(), 1);
        assert_eq!(titles[0].title, None);
        assert_eq!(titles[0].subtitle, None);
        assert_eq!(titles[0].fade_in, 0);
        assert_eq!(titles[0].stay, 0);
        assert_eq!(titles[0].fade_out, 0);

        // ActionBar cleared with empty text.
        let bars = mock.sent_action_bars();
        assert_eq!(bars.len(), 1);
        assert_eq!(bars[0].1.to_plain_text(), "");
    }

    #[test]
    fn malformed_auth_toml_logs_warning_only_once_across_with_paths_and_on_enable() {
        use std::sync::atomic::AtomicUsize;

        struct WarnCounter {
            warns: Arc<AtomicUsize>,
        }

        impl tracing::Subscriber for WarnCounter {
            fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
                *metadata.level() <= tracing::Level::WARN
            }
            fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
                tracing::span::Id::from_u64(1)
            }
            fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
            fn record_follows_from(
                &self,
                _span: &tracing::span::Id,
                _follows: &tracing::span::Id,
            ) {
            }
            fn event(&self, event: &tracing::Event<'_>) {
                if *event.metadata().level() == tracing::Level::WARN {
                    self.warns.fetch_add(1, Ordering::AcqRel);
                }
            }
            fn enter(&self, _span: &tracing::span::Id) {}
            fn exit(&self, _span: &tracing::span::Id) {}
        }

        let tmp = tempfile::tempdir().unwrap();
        let config_path = tmp.path().join("auth.toml");
        let data_path = tmp.path().join("auth.json");
        std::fs::write(&config_path, "this is = [invalid toml").unwrap();

        let warn_count = Arc::new(AtomicUsize::new(0));
        let subscriber = WarnCounter {
            warns: Arc::clone(&warn_count),
        };

        tracing::subscriber::with_default(subscriber, || {
            let plugin = AuthPlugin::with_paths(&config_path, &data_path);
            plugin.set_sync_crypto(true);
            let h = TestHarness::finish(tmp, Some(config_path), plugin, false);
            assert_eq!(h.plugin.config(), AuthConfig::default());
        });

        assert_eq!(
            warn_count.load(Ordering::Acquire),
            1,
            "malformed auth.toml must log exactly one WARN across with_paths + on_enable"
        );
    }

    #[test]
    fn command_ux_polish_extra_arg_hints_early_registered_check_reload_missing_and_storage_locked_read()
    {
        let h = TestHarness::with_files("pbkdf2_iterations = 10000\n", false);
        let u1 = Uuid::new_v4();

        // PreLogin allows 1-char valid username and rejects invalid usernames.
        assert!(!h.pre_login(Uuid::new_v4(), "X", [10, 0, 28, 1]).cancelled);
        let bad_pre = h.pre_login(Uuid::new_v4(), "Bad Name!", [10, 0, 28, 2]);
        assert!(bad_pre.cancelled);
        assert!(bad_pre.kick_reason.is_some());

        h.join_player(u1, "UxPlayer", [10, 0, 28, 3], GameMode::Survival, &[]);

        // Extra-arg hint on /register (space in password).
        h.server.clear_recorded();
        h.run_player_cmd(u1, "UxPlayer", "/register pass word pass word");
        assert!(h
            .player_messages(u1)
            .iter()
            .any(|m| m.contains("不能包含空格")));

        // Extra-arg hint on /login.
        h.server.clear_recorded();
        h.run_player_cmd(u1, "UxPlayer", "/login pass word");
        assert!(h
            .player_messages(u1)
            .iter()
            .any(|m| m.contains("不能包含空格")));

        // Register validly, then test extra-arg hint on /changepassword.
        h.run_player_cmd(u1, "UxPlayer", "/register GoodPass9! GoodPass9!");
        h.server.clear_recorded();
        h.run_player_cmd(u1, "UxPlayer", "/cp GoodPass9! new pass word");
        assert!(h
            .player_messages(u1)
            .iter()
            .any(|m| m.contains("不能包含空格")));

        // Logout so UxPlayer is locked & already registered:
        // `/register` with NO args must immediately say "already registered" (NOT usage error!).
        h.run_player_cmd(u1, "UxPlayer", "/logout");
        h.server.clear_recorded();
        h.run_player_cmd(u1, "UxPlayer", "/register");
        assert!(h
            .player_messages(u1)
            .iter()
            .any(|m| m.contains("该账号已注册")));

        // Delete auth.toml and run `/auth reload` -> resets to defaults & reports missing file.
        std::fs::remove_file(h.config_path.as_ref().unwrap()).unwrap();
        h.server.clear_recorded();
        h.run_console_cmd("/auth reload");
        assert_eq!(h.plugin.config(), AuthConfig::default());
        assert!(h
            .console_messages()
            .iter()
            .any(|m| m.contains("未找到 auth.toml")));

        // Corrupt auth.json triggers storage_locked_read on `/auth info`.
        let tmp2 = tempfile::tempdir().unwrap();
        let bad_data = tmp2.path().join("auth.json");
        std::fs::write(&bad_data, "{corrupt json").unwrap();
        let plugin2 = AuthPlugin::with_config(fast_test_config(), bad_data);
        plugin2.set_sync_crypto(true);
        let h2 = TestHarness::finish(tmp2, None, plugin2, false);
        assert!(h2.plugin.storage().is_load_failed());
        h2.server.clear_recorded();
        h2.run_console_cmd("/auth info Anyone");
        assert!(h2
            .console_messages()
            .iter()
            .any(|m| m.contains("无法读取或验证账号")));
    }

    #[test]
    fn tick_locked_sweeps_offline_locked_and_authenticated_only_after_three_checks() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let u_locked = Uuid::new_v4();
        let u_authed = Uuid::new_v4();

        h.join_player(u_locked, "GhostLocked", [10, 0, 29, 1], GameMode::Survival, &[]);
        h.join_player(u_authed, "GhostAuthed", [10, 0, 29, 2], GameMode::Survival, &[]);
        h.run_player_cmd(u_authed, "GhostAuthed", "/register GhostPass9! GhostPass9!");
        assert!(h.plugin.is_locked(u_locked));
        assert!(h.plugin.is_authenticated(u_authed));

        // Remove both players WITHOUT firing PlayerQuitEvent (dropped quit event simulation).
        h.server.remove_player(u_locked);
        h.server.remove_player(u_authed);

        // After 1 and 2 ticks, neither entry is swept yet (prevents racing in-flight quit).
        h.plugin.state.tick_locked(&*h.server);
        assert!(h.plugin.is_locked(u_locked));
        assert!(h.plugin.is_authenticated(u_authed));

        h.plugin.state.tick_locked(&*h.server);
        assert!(h.plugin.is_locked(u_locked));
        assert!(h.plugin.is_authenticated(u_authed));

        // On the 3rd consecutive offline check, both orphaned entries are cleanly swept!
        h.plugin.state.tick_locked(&*h.server);
        assert!(!h.plugin.is_locked(u_locked));
        assert!(!h.plugin.is_authenticated(u_authed));
    }

    #[test]
    fn kick_locked_player_downgrades_authenticated_creative_before_kick() {
        let h = TestHarness::with_config(fast_test_config(), false);
        let uuid = Uuid::new_v4();

        h.join_player(uuid, "CreativeCp", [10, 0, 30, 1], GameMode::Creative, &[]);
        h.run_player_cmd(uuid, "CreativeCp", "/register CreativePass1! CreativePass1!");
        assert!(h.plugin.is_authenticated(uuid));
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Creative);
        h.server.clear_recorded();

        // 3 wrong old passwords on /cp triggers lockout kick on authenticated Creative player.
        h.run_player_cmd(uuid, "CreativeCp", "/cp Bad1! NewGood2!");
        h.run_player_cmd(uuid, "CreativeCp", "/cp Bad2! NewGood2!");
        h.run_player_cmd(uuid, "CreativeCp", "/cp Bad3! NewGood2!");

        assert_eq!(h.server.kicks().len(), 1);
        assert!(
            h.server
                .gamemode_changes()
                .contains(&(uuid, GameMode::Adventure)),
            "authenticated Creative player must be downgraded to Adventure before kick_player"
        );
    }

    #[test]
    fn bungeecord_mode_auto_skips_and_opt_in_enforces_lockdown() {
        let item = ItemStack::new(276, 1, 0);

        // 1. Default AuthConfig (require_in_bungeecord_mode = false) with bungeecord.enabled = true
        //    and online_mode = false -> auto-skips lockdown completely.
        let h_skip = TestHarness::with_config_bungeecord(AuthConfig::default(), false, true);
        let u1 = Uuid::new_v4();
        h_skip.join_player(
            u1,
            "ProxyGuest",
            [10, 0, 31, 1],
            GameMode::Survival,
            &[(36, item.clone())],
        );

        assert!(!h_skip.plugin.state.is_active(&*h_skip.server));
        assert!(!h_skip.plugin.is_locked(u1));
        assert!(h_skip.plugin.is_authenticated(u1));
        assert!(!h_skip.plugin.state.is_restricted(u1, &*h_skip.server));
        assert_eq!(h_skip.server.get_player_slot(u1, 36), Some(item.clone()));
        assert!(h_skip
            .server
            .get_player_potion_effect(u1, EFFECT_BLINDNESS)
            .is_none());
        assert!(!h_skip
            .player_messages(u1)
            .iter()
            .any(|m| m.contains("/register") || m.contains("/login")));

        let mut skip_chat = PlayerChatEvent {
            uuid: u1,
            username: "ProxyGuest".to_string(),
            message: "hello behind bungeecord".to_string(),
            formatted: None,
            cancelled: false,
        };
        h_skip.events.fire(&mut skip_chat);
        assert!(
            !skip_chat.cancelled,
            "chat must be allowed immediately when auth auto-disables in BungeeCord mode"
        );

        // 2. Explicit require_in_bungeecord_mode = true -> enforces lockdown cleanly.
        let mut enforced_cfg = fast_test_config();
        enforced_cfg.require_in_bungeecord_mode = true;
        let h_enforce = TestHarness::with_config_bungeecord(enforced_cfg, false, true);
        let u2 = Uuid::new_v4();
        h_enforce.join_player(
            u2,
            "AuthLobbyGuest",
            [10, 0, 31, 2],
            GameMode::Survival,
            &[(36, item.clone())],
        );

        assert!(h_enforce.plugin.state.is_active(&*h_enforce.server));
        assert!(h_enforce.plugin.is_locked(u2));
        assert!(!h_enforce.plugin.is_authenticated(u2));
        assert!(h_enforce.plugin.state.is_restricted(u2, &*h_enforce.server));
        assert!(h_enforce.server.get_player_slot(u2, 36).is_none());
        assert!(h_enforce
            .server
            .get_player_potion_effect(u2, EFFECT_BLINDNESS)
            .is_some());

        let mut locked_chat = PlayerChatEvent {
            uuid: u2,
            username: "AuthLobbyGuest".to_string(),
            message: "blocked while locked".to_string(),
            formatted: None,
            cancelled: false,
        };
        h_enforce.events.fire(&mut locked_chat);
        assert!(
            locked_chat.cancelled,
            "chat must be blocked when require_in_bungeecord_mode = true"
        );

        assert_eq!(
            h_enforce.run_player_cmd(u2, "AuthLobbyGuest", "/register LobbyPass9! LobbyPass9!"),
            CommandDispatchResult::Executed
        );
        assert!(!h_enforce.plugin.is_locked(u2));
        assert!(h_enforce.plugin.is_authenticated(u2));
        assert!(!h_enforce.plugin.state.is_restricted(u2, &*h_enforce.server));
        assert_eq!(h_enforce.server.get_player_slot(u2, 36), Some(item));
        assert!(h_enforce
            .server
            .get_player_potion_effect(u2, EFFECT_BLINDNESS)
            .is_none());
    }

    #[test]
    fn bungeecord_reload_toggling_require_in_bungeecord_mode_unlocks_locked_players() {
        let h = TestHarness::with_files_bungeecord(
            "enabled = true\nrequire_in_bungeecord_mode = true\npbkdf2_iterations = 10000\n",
            false,
            true,
        );
        let api = h.auth_api();
        let uuid = Uuid::new_v4();
        let item = ItemStack::new(278, 1, 0);

        h.join_player(
            uuid,
            "ProxyLocked",
            [10, 0, 32, 1],
            GameMode::Creative,
            &[(36, item.clone())],
        );
        assert!(h.plugin.state.is_active(&*h.server));
        assert!(api.is_locked(uuid));
        assert!(!api.is_authenticated(uuid));
        assert!(h.plugin.state.is_restricted(uuid, &*h.server));
        assert!(h.server.get_player_slot(uuid, 36).is_none());
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Adventure);
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_some());

        // Toggle require_in_bungeecord_mode from true -> false and run `/auth reload`.
        std::fs::write(
            h.config_path.as_ref().unwrap(),
            "enabled = true\nrequire_in_bungeecord_mode = false\npbkdf2_iterations = 10000\n",
        )
        .unwrap();
        assert_eq!(
            h.run_console_cmd("/auth reload"),
            CommandDispatchResult::Executed
        );

        assert!(!h.plugin.config().require_in_bungeecord_mode);
        assert!(!h.plugin.state.is_active(&*h.server));
        assert!(!api.is_locked(uuid));
        assert!(api.is_authenticated(uuid));
        assert!(!h.plugin.state.is_restricted(uuid, &*h.server));
        assert_eq!(h.server.get_player_slot(uuid, 36), Some(item));
        assert_eq!(h.server.get_player(uuid).unwrap().gamemode, GameMode::Creative);
        assert!(h
            .server
            .get_player_potion_effect(uuid, EFFECT_BLINDNESS)
            .is_none());

        let mut chat = PlayerChatEvent {
            uuid,
            username: "ProxyLocked".to_string(),
            message: "unlocked after reload".to_string(),
            formatted: None,
            cancelled: false,
        };
        h.events.fire(&mut chat);
        assert!(!chat.cancelled);
    }

    #[test]
    fn ip_scoped_lockout_isolates_attacker_from_legitimate_ip_supports_spray_cap_and_admin_unblock()
    {
        let mut cfg = fast_test_config();
        cfg.max_failed_attempts = 3;
        cfg.lockout_seconds = 120;
        cfg.session_enabled = false;
        let h = TestHarness::with_config(cfg, false);
        let api = h.auth_api();

        let ip_attacker = [10, 0, 0, 1];
        let ip_owner = [10, 0, 0, 2];
        let attacker_v6_mapped: SocketAddr = SocketAddr::new("::ffff:10.0.0.1".parse().unwrap(), 25565);

        // Register Alice, Bob, and Carol from distinct non-attacker IPs.
        let alice_uuid = Uuid::new_v4();
        let bob_uuid = Uuid::new_v4();
        let carol_uuid = Uuid::new_v4();
        let dave_uuid = Uuid::new_v4();

        h.join_player(alice_uuid, "Alice", ip_owner, GameMode::Survival, &[]);
        h.run_player_cmd(alice_uuid, "Alice", "/register AlicePass99! AlicePass99!");
        assert!(api.is_authenticated(alice_uuid));
        h.quit_player(alice_uuid, "Alice");

        h.join_player(bob_uuid, "Bob", [10, 0, 0, 3], GameMode::Survival, &[]);
        h.run_player_cmd(bob_uuid, "Bob", "/register BobPass99! BobPass99!");
        h.quit_player(bob_uuid, "Bob");

        h.join_player(carol_uuid, "Carol", [10, 0, 0, 4], GameMode::Survival, &[]);
        h.run_player_cmd(carol_uuid, "Carol", "/register CarolPass99! CarolPass99!");
        h.quit_player(carol_uuid, "Carol");

        // 1. Attacker on 10.0.0.1 fails 3 times on Alice -> kicked, (10.0.0.1, alice) &
        //    (::ffff:10.0.0.1, alice) are locked out.
        h.server.clear_recorded();
        h.join_player_custom(
            EntityId(10),
            alice_uuid,
            "Alice",
            TestHarness::addr(ip_attacker),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(alice_uuid, "Alice", "/login Wrong1!");
        h.run_player_cmd(alice_uuid, "Alice", "/login Wrong2!");
        h.run_player_cmd(alice_uuid, "Alice", "/login Wrong3!");
        assert_eq!(h.server.kicks().len(), 1);
        assert_eq!(h.server.kicks()[0].0, alice_uuid);

        assert!(
            h.pre_login(alice_uuid, "Alice", ip_attacker).cancelled,
            "attacker IP 10.0.0.1 must be rejected for Alice"
        );
        assert!(
            h.pre_login_addr(alice_uuid, "Alice", attacker_v6_mapped)
                .cancelled,
            "canonical ::ffff:10.0.0.1 must also be rejected for Alice"
        );

        // 2. Legitimate owner on 10.0.0.2 connects as Alice -> NOT locked out, logs in cleanly!
        assert!(
            !h.pre_login(alice_uuid, "Alice", ip_owner).cancelled,
            "legitimate IP 10.0.0.2 must NEVER be locked out by attacker on 10.0.0.1"
        );
        h.join_player_custom(
            EntityId(11),
            alice_uuid,
            "Alice",
            TestHarness::addr(ip_owner),
            GameMode::Survival,
            &[],
        );
        assert!(api.is_locked(alice_uuid));
        h.run_player_cmd(alice_uuid, "Alice", "/login AlicePass99!");
        assert!(api.is_authenticated(alice_uuid));
        assert!(!api.is_locked(alice_uuid));

        // 3. After IP B's successful login as Alice, attacker IP A is STILL locked out for Alice!
        assert!(
            h.pre_login(alice_uuid, "Alice", ip_attacker).cancelled,
            "legitimate login from 10.0.0.2 must NOT clear attacker 10.0.0.1's lockout"
        );
        assert!(
            h.pre_login_addr(alice_uuid, "Alice", attacker_v6_mapped)
                .cancelled,
            "legitimate login from 10.0.0.2 must NOT clear ::ffff:10.0.0.1's lockout"
        );

        // 4. Shared-NAT non-collateral + 3x per-IP cross-account spray protection:
        //    While (10.0.0.1, alice) is locked (3/9 on IP), 10.0.0.1 can still attempt Bob.
        assert!(
            !h.pre_login(bob_uuid, "Bob", ip_attacker).cancelled,
            "Bob on same IP 10.0.0.1 must not be collateral-locked after Alice's 3 failures"
        );
        // 3 failures on Bob (total 6/9 on 10.0.0.1) + 3 failures on Carol (total 9/9 -> IP spray lock!)
        h.join_player_custom(
            EntityId(12),
            bob_uuid,
            "Bob",
            TestHarness::addr(ip_attacker),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(bob_uuid, "Bob", "/login WrongBob1!");
        h.run_player_cmd(bob_uuid, "Bob", "/login WrongBob2!");
        h.run_player_cmd(bob_uuid, "Bob", "/login WrongBob3!");
        assert!(h.pre_login(bob_uuid, "Bob", ip_attacker).cancelled);
        assert!(
            !h.pre_login(carol_uuid, "Carol", ip_attacker).cancelled,
            "at 6/9 total IP failures, Carol on 10.0.0.1 is not yet spray-locked"
        );

        h.join_player_custom(
            EntityId(13),
            carol_uuid,
            "Carol",
            TestHarness::addr(ip_attacker),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(carol_uuid, "Carol", "/login WrongCarol1!");
        h.run_player_cmd(carol_uuid, "Carol", "/login WrongCarol2!");
        h.run_player_cmd(carol_uuid, "Carol", "/login WrongCarol3!");

        // Now 10.0.0.1 has 9 failures (3 * 3) -> spray-locked across ALL accounts including fresh Dave!
        assert!(
            h.pre_login(dave_uuid, "Dave", ip_attacker).cancelled,
            "spraying IP 10.0.0.1 must be locked out for all accounts after 3x failures"
        );
        assert!(
            h.pre_login_addr(dave_uuid, "Dave", attacker_v6_mapped)
                .cancelled,
            "canonical ::ffff:10.0.0.1 must also be spray-locked"
        );
        // Legitimate IP 10.0.0.2 remains 100% unaffected across every account!
        assert!(!h.pre_login(dave_uuid, "Dave", ip_owner).cancelled);
        assert!(!h.pre_login(bob_uuid, "Bob", ip_owner).cancelled);
        assert!(!h.pre_login(carol_uuid, "Carol", ip_owner).cancelled);
        assert!(!h.pre_login(alice_uuid, "Alice", ip_owner).cancelled);

        // 5. Admin `/auth changepassword` and `/auth forcelogin` clear `pair:*|<user>` so a
        //    legitimately self-locked player can immediately log back in!
        let self_locked_uuid = Uuid::new_v4();
        let ip_self = [10, 0, 0, 50];
        h.join_player(self_locked_uuid, "SelfLocked", ip_self, GameMode::Survival, &[]);
        h.run_player_cmd(
            self_locked_uuid,
            "SelfLocked",
            "/register SelfPass99! SelfPass99!",
        );
        h.quit_player(self_locked_uuid, "SelfLocked");

        h.join_player_custom(
            EntityId(20),
            self_locked_uuid,
            "SelfLocked",
            TestHarness::addr(ip_self),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(self_locked_uuid, "SelfLocked", "/login Oops1!");
        h.run_player_cmd(self_locked_uuid, "SelfLocked", "/login Oops2!");
        h.run_player_cmd(self_locked_uuid, "SelfLocked", "/login Oops3!");
        assert!(h.pre_login(self_locked_uuid, "SelfLocked", ip_self).cancelled);

        assert_eq!(
            h.run_console_cmd("/auth changepassword SelfLocked AdminReset99!"),
            CommandDispatchResult::Executed
        );
        assert!(
            !h.pre_login(self_locked_uuid, "SelfLocked", ip_self).cancelled,
            "/auth changepassword must clear pair:*|selflocked so the player can reconnect immediately"
        );
        h.join_player_custom(
            EntityId(21),
            self_locked_uuid,
            "SelfLocked",
            TestHarness::addr(ip_self),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(self_locked_uuid, "SelfLocked", "/login AdminReset99!");
        assert!(api.is_authenticated(self_locked_uuid));

        // Verify `/auth forcelogin` also clears all `pair:*|<user>` lockouts for that user.
        let fl_uuid = Uuid::new_v4();
        let ip_fl_locked = [10, 0, 0, 51];
        let ip_fl_alt = [10, 0, 0, 52];
        h.join_player(fl_uuid, "ForceTarget", ip_fl_locked, GameMode::Survival, &[]);
        h.run_player_cmd(fl_uuid, "ForceTarget", "/register ForcePass99! ForcePass99!");
        h.quit_player(fl_uuid, "ForceTarget");

        // Lock (10.0.0.51, forcetarget).
        h.join_player_custom(
            EntityId(30),
            fl_uuid,
            "ForceTarget",
            TestHarness::addr(ip_fl_locked),
            GameMode::Survival,
            &[],
        );
        h.run_player_cmd(fl_uuid, "ForceTarget", "/login Bad1!");
        h.run_player_cmd(fl_uuid, "ForceTarget", "/login Bad2!");
        h.run_player_cmd(fl_uuid, "ForceTarget", "/login Bad3!");
        assert!(h.pre_login(fl_uuid, "ForceTarget", ip_fl_locked).cancelled);

        // Player connects from alternate IP (not locked), admin runs `/auth forcelogin ForceTarget`
        // -> unlocks player AND clears `pair:*|forcetarget`!
        h.join_player_custom(
            EntityId(31),
            fl_uuid,
            "ForceTarget",
            TestHarness::addr(ip_fl_alt),
            GameMode::Survival,
            &[],
        );
        assert_eq!(
            h.run_console_cmd("/auth forcelogin ForceTarget"),
            CommandDispatchResult::Executed
        );
        assert!(api.is_authenticated(fl_uuid));
        assert!(
            !h.pre_login(fl_uuid, "ForceTarget", ip_fl_locked).cancelled,
            "/auth forcelogin must clear pair:*|forcetarget across IPs"
        );
    }

    #[test]
    fn logout_unregister_blocked_in_duels_or_replay_and_admin_commands_evict_to_main_lobby() {
        use a05777mc_plugin::{
            DuelsApi, LobbyApi, LobbyKind, ReplayApi, ReplayMatchKind, ReplayParticipantSeed,
            ServiceRegistry,
        };
        use a05777mc_types::{BlockPos, BlockState};
        use parking_lot::Mutex;
        use std::collections::HashSet;

        #[derive(Default)]
        struct MockDuels {
            in_duel_or_queue: Mutex<HashSet<Uuid>>,
        }
        impl DuelsApi for MockDuels {
            fn is_in_duel_or_queue(&self, uuid: Uuid) -> bool {
                self.in_duel_or_queue.lock().contains(&uuid)
            }
            fn is_in_active_duel(&self, uuid: Uuid) -> bool {
                self.in_duel_or_queue.lock().contains(&uuid)
            }
            fn player_match_world(&self, _uuid: Uuid) -> Option<String> {
                None
            }
            fn live_counts(&self) -> (usize, usize) {
                (0, 0)
            }
            fn mode_live_counts(&self, _mode_key: &str) -> (usize, usize) {
                (0, 0)
            }
            fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
                false
            }
            fn open_kit_editor(
                &self,
                _server: &dyn ServerHandle,
                _uuid: Uuid,
                _mode_key: Option<&str>,
            ) -> bool {
                false
            }
            fn enqueue_mode_default(
                &self,
                _server: &dyn ServerHandle,
                _services: &ServiceRegistry,
                _uuid: Uuid,
                _mode_key: &str,
            ) -> bool {
                false
            }
            fn start_party_duel(
                &self,
                _server: &dyn ServerHandle,
                _services: &ServiceRegistry,
                _leader: Uuid,
                _team_a: Vec<Uuid>,
                _team_b: Vec<Uuid>,
                _mode_key: &str,
            ) -> Result<(), String> {
                Ok(())
            }
            fn player_wins_and_streak(&self, _uuid: Uuid) -> (u32, u32) {
                (0, 0)
            }
        }

        #[derive(Default)]
        struct MockReplay {
            watching: Mutex<HashSet<Uuid>>,
        }
        impl ReplayApi for MockReplay {
            fn start_recording(
                &self,
                _kind: ReplayMatchKind,
                _mode: &str,
                _arena_world: &str,
                _template_dir: &str,
                _map_name: &str,
                _participants: Vec<ReplayParticipantSeed>,
            ) -> Option<String> {
                None
            }
            fn record_block_change(
                &self,
                _arena_world: &str,
                _pos: BlockPos,
                _old_state: BlockState,
                _new_state: BlockState,
            ) {
            }
            fn record_custom_event(
                &self,
                _arena_world: &str,
                _kind: &str,
                _actor: Option<Uuid>,
                _target: Option<Uuid>,
                _detail: &str,
            ) {
            }
            fn finish_recording(&self, _arena_world: &str, _winner_summary: &str) -> Option<String> {
                None
            }
            fn abort_recording(&self, _arena_world: &str) {}
            fn lock_replay(&self, _replay_id: &str, _reason: &str) -> bool {
                false
            }
            fn active_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
                None
            }
            fn latest_replay_for_player(&self, _uuid: Uuid) -> Option<String> {
                None
            }
            fn is_watching_replay(&self, uuid: Uuid) -> bool {
                self.watching.lock().contains(&uuid)
            }
        }

        struct MockLobby {
            auth: Arc<dyn AuthApi>,
            evictions: Mutex<Vec<(Uuid, LobbyKind, bool)>>,
        }
        impl LobbyApi for MockLobby {
            fn main_lobby_world(&self) -> String {
                "lobby".to_string()
            }
            fn bedwars_lobby_world(&self) -> Option<String> {
                Some("bw_lobby".to_string())
            }
            fn duels_lobby_world(&self) -> Option<String> {
                Some("duels_lobby".to_string())
            }
            fn is_lobby_world(&self, world: &str) -> bool {
                matches!(world, "lobby" | "bw_lobby" | "duels_lobby")
            }
            fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
                match world {
                    "lobby" => Some(LobbyKind::Main),
                    "bw_lobby" => Some(LobbyKind::BedWars),
                    "duels_lobby" => Some(LobbyKind::Duels),
                    _ => None,
                }
            }
            fn send_to_lobby(&self, _server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
                // Record whether player was ALREADY locked when eviction ran (must be false!).
                let was_locked = self.auth.is_locked(uuid);
                self.evictions.lock().push((uuid, kind, was_locked));
                true
            }
        }

        let h = TestHarness::with_config(AuthConfig::default(), false);
        let auth_api = h.services.get::<Arc<dyn AuthApi>>().unwrap();
        let duels = Arc::new(MockDuels::default());
        let replay = Arc::new(MockReplay::default());
        let lobby = Arc::new(MockLobby {
            auth: Arc::clone(&auth_api),
            evictions: Mutex::new(Vec::new()),
        });
        h.services.register(Arc::clone(&duels) as Arc<dyn DuelsApi>);
        h.services.register(Arc::clone(&replay) as Arc<dyn ReplayApi>);
        h.services.register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

        let alice = Uuid::new_v4();
        let ip = [10, 0, 1, 1];
        h.join_player(alice, "Alice", ip, GameMode::Survival, &[]);
        h.run_player_cmd(alice, "Alice", "/register StrongPass9! StrongPass9!");
        assert!(auth_api.is_authenticated(alice));

        // 1. In Duels match/queue -> /logout and /unregister MUST be refused!
        duels.in_duel_or_queue.lock().insert(alice);
        h.run_player_cmd(alice, "Alice", "/logout");
        assert!(
            auth_api.is_authenticated(alice),
            "/logout must be blocked while in Duels"
        );
        h.run_player_cmd(alice, "Alice", "/unregister StrongPass9!");
        assert!(
            auth_api.is_authenticated(alice) && auth_api.is_registered("Alice"),
            "/unregister must be blocked while in Duels"
        );

        // 2. Admin `/auth changepassword` while in Duels -> MUST evict to LobbyKind::Main BEFORE lockdown!
        assert_eq!(
            h.run_console_cmd("/auth changepassword Alice NewStrongPass9!"),
            CommandDispatchResult::Executed
        );
        assert!(auth_api.is_locked(alice));
        {
            let evs = lobby.evictions.lock();
            assert_eq!(evs.len(), 1);
            assert_eq!(evs[0], (alice, LobbyKind::Main, false));
        }
        duels.in_duel_or_queue.lock().remove(&alice);
        h.run_player_cmd(alice, "Alice", "/login NewStrongPass9!");
        assert!(auth_api.is_authenticated(alice));

        // 3. Watching Replay -> /logout and /unregister MUST be refused!
        replay.watching.lock().insert(alice);
        h.run_player_cmd(alice, "Alice", "/logout");
        assert!(
            auth_api.is_authenticated(alice),
            "/logout must be blocked while watching Replay"
        );
        h.run_player_cmd(alice, "Alice", "/unregister NewStrongPass9!");
        assert!(
            auth_api.is_authenticated(alice) && auth_api.is_registered("Alice"),
            "/unregister must be blocked while watching Replay"
        );

        // 4. Admin `/auth unregister` while watching Replay -> MUST evict to LobbyKind::Main BEFORE lockdown!
        assert_eq!(
            h.run_console_cmd("/auth unregister Alice"),
            CommandDispatchResult::Executed
        );
        assert!(auth_api.is_locked(alice));
        assert!(!auth_api.is_registered("Alice"));
        {
            let evs = lobby.evictions.lock();
            assert_eq!(evs.len(), 2);
            assert_eq!(evs[1], (alice, LobbyKind::Main, false));
        }
    }

    #[test]
    fn logout_unregister_blocked_in_skywars_and_admin_commands_evict_to_main_lobby() {
        use a05777mc_plugin::{LobbyApi, LobbyKind, ServiceRegistry, SkywarsApi};
        use parking_lot::Mutex;
        use std::collections::HashSet;

        #[derive(Default)]
        struct MockSkywars {
            in_skywars: Mutex<HashSet<Uuid>>,
        }
        impl SkywarsApi for MockSkywars {
            fn is_in_skywars(&self, uuid: Uuid) -> bool {
                self.in_skywars.lock().contains(&uuid)
            }
            fn is_in_active_skywars(&self, uuid: Uuid) -> bool {
                self.in_skywars.lock().contains(&uuid)
            }
            fn player_match_world(&self, uuid: Uuid) -> Option<String> {
                self.is_in_skywars(uuid)
                    .then(|| "skywars_arena_1".to_string())
            }
            fn live_counts(&self) -> (usize, usize) {
                (self.in_skywars.lock().len(), 0)
            }
            fn mode_live_counts(&self, _mode_key: &str) -> usize {
                self.in_skywars.lock().len()
            }
            fn join_mode(
                &self,
                _server: &dyn ServerHandle,
                _services: &ServiceRegistry,
                _uuid: Uuid,
                _mode_key: &str,
            ) -> bool {
                false
            }
            fn open_mode_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
                false
            }
            fn open_kit_selector(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
                false
            }
            fn open_perk_manager(&self, _server: &dyn ServerHandle, _uuid: Uuid) -> bool {
                false
            }
            fn player_wins_and_kills(&self, _uuid: Uuid) -> (u32, u32) {
                (0, 0)
            }
        }

        struct MockLobby {
            auth: Arc<dyn AuthApi>,
            evictions: Mutex<Vec<(Uuid, LobbyKind, bool)>>,
        }
        impl LobbyApi for MockLobby {
            fn main_lobby_world(&self) -> String {
                "lobby".to_string()
            }
            fn bedwars_lobby_world(&self) -> Option<String> {
                Some("bw_lobby".to_string())
            }
            fn duels_lobby_world(&self) -> Option<String> {
                Some("duels_lobby".to_string())
            }
            fn skywars_lobby_world(&self) -> Option<String> {
                Some("skywars_lobby".to_string())
            }
            fn is_lobby_world(&self, world: &str) -> bool {
                self.lobby_kind_of(world).is_some()
            }
            fn lobby_kind_of(&self, world: &str) -> Option<LobbyKind> {
                match world {
                    "lobby" => Some(LobbyKind::Main),
                    "bw_lobby" => Some(LobbyKind::BedWars),
                    "duels_lobby" => Some(LobbyKind::Duels),
                    "skywars_lobby" => Some(LobbyKind::SkyWars),
                    _ => None,
                }
            }
            fn send_to_lobby(&self, _server: &dyn ServerHandle, uuid: Uuid, kind: LobbyKind) -> bool {
                // Record whether player was ALREADY locked when eviction ran (must be false!).
                let was_locked = self.auth.is_locked(uuid);
                self.evictions.lock().push((uuid, kind, was_locked));
                true
            }
        }

        let h = TestHarness::with_config(AuthConfig::default(), false);
        let auth_api = h.services.get::<Arc<dyn AuthApi>>().unwrap();
        let skywars = Arc::new(MockSkywars::default());
        let lobby = Arc::new(MockLobby {
            auth: Arc::clone(&auth_api),
            evictions: Mutex::new(Vec::new()),
        });
        h.services
            .register(Arc::clone(&skywars) as Arc<dyn SkywarsApi>);
        h.services.register(Arc::clone(&lobby) as Arc<dyn LobbyApi>);

        let alice = Uuid::new_v4();
        let ip = [10, 0, 2, 1];
        h.join_player(alice, "Alice", ip, GameMode::Survival, &[]);
        h.run_player_cmd(alice, "Alice", "/register StrongPass9! StrongPass9!");
        assert!(auth_api.is_authenticated(alice));

        // 1. Inside SkyWars -> /logout and /unregister MUST be blocked!
        skywars.in_skywars.lock().insert(alice);
        h.run_player_cmd(alice, "Alice", "/logout");
        assert!(
            auth_api.is_authenticated(alice),
            "/logout must be blocked while in SkyWars"
        );
        h.run_player_cmd(alice, "Alice", "/unregister StrongPass9!");
        assert!(
            auth_api.is_authenticated(alice) && auth_api.is_registered("Alice"),
            "/unregister must be blocked while in SkyWars"
        );

        // 2. Admin `/auth changepassword` while in SkyWars -> MUST evict to LobbyKind::Main BEFORE lockdown!
        assert_eq!(
            h.run_console_cmd("/auth changepassword Alice NewStrongPass9!"),
            CommandDispatchResult::Executed
        );
        assert!(auth_api.is_locked(alice));
        {
            let evs = lobby.evictions.lock();
            assert_eq!(evs.len(), 1);
            assert_eq!(evs[0], (alice, LobbyKind::Main, false));
        }

        // Re-login after leaving SkyWars, then enter SkyWars again and test admin `/auth unregister`.
        skywars.in_skywars.lock().remove(&alice);
        h.run_player_cmd(alice, "Alice", "/login NewStrongPass9!");
        assert!(auth_api.is_authenticated(alice));

        skywars.in_skywars.lock().insert(alice);
        assert_eq!(
            h.run_console_cmd("/auth unregister Alice"),
            CommandDispatchResult::Executed
        );
        assert!(auth_api.is_locked(alice));
        assert!(!auth_api.is_registered("Alice"));
        {
            let evs = lobby.evictions.lock();
            assert_eq!(evs.len(), 2);
            assert_eq!(evs[1], (alice, LobbyKind::Main, false));
        }
    }
}
