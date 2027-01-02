//! Player authentication commands (`/register`, `/login`, `/changepassword`, `/logout`,
//! `/unregister`) and administrative `/auth` management command.

use crate::config::{is_valid_mc_username, AuthConfig, PERM_AUTH_ADMIN};
use crate::crypto;
use crate::messages;
use crate::session::{canonical_ip, AuthState, FailureOutcome};
use crate::storage::{unix_now_secs, RegisterError};
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{
    CommandContext, CommandHandler, CommandSender, CommandSpec, DuelsApi, LobbyApi, LobbyKind,
    PluginContext, ReplayApi, ServerHandle, ServiceRegistry, SkywarsApi,
};
use a05777mc_types::{ChatComponent, EntityId, ServerLanguage};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;
use zeroize::Zeroize;

const ADMIN_SUBCOMMANDS: &[&str] = &[
    "register",
    "changepassword",
    "unregister",
    "forcelogin",
    "info",
    "reload",
];

/// Registers all 6 `a05777mc-auth` commands on `ctx`.
pub(crate) fn register_all_commands(ctx: &PluginContext, state: &Arc<AuthState>) {
    let lang = ctx.server.language();
    ctx.register_command(Arc::new(RegisterCommand {
        state: Arc::clone(state),
        language: lang,
    }));
    ctx.register_command(Arc::new(LoginCommand {
        state: Arc::clone(state),
        language: lang,
    }));
    ctx.register_command(Arc::new(ChangePasswordCommand {
        state: Arc::clone(state),
        language: lang,
    }));
    ctx.register_command(Arc::new(LogoutCommand {
        state: Arc::clone(state),
        language: lang,
    }));
    ctx.register_command(Arc::new(UnregisterCommand {
        state: Arc::clone(state),
        language: lang,
    }));
    ctx.register_command(Arc::new(AuthAdminCommand {
        state: Arc::clone(state),
        language: lang,
    }));
}

fn require_player(ctx: &CommandContext) -> Option<(Uuid, EntityId, String, String)> {
    match &ctx.sender {
        CommandSender::Player { uuid, name } => {
            let player = ctx.server.get_player(*uuid)?;
            let ip = canonical_ip(player.remote_addr.ip());
            Some((*uuid, player.entity_id, name.clone(), ip))
        }
        CommandSender::Console => {
            ctx.reply(messages::player_only_command(ctx.server.language()));
            None
        }
    }
}

fn sender_player_uuid(sender: &CommandSender) -> Option<Uuid> {
    match sender {
        CommandSender::Player { uuid, .. } => Some(*uuid),
        CommandSender::Console => None,
    }
}

fn send_reply(server: &dyn ServerHandle, target: Option<Uuid>, msg: ChatComponent) {
    match target {
        Some(uuid) => {
            let _ = server.send_message(uuid, msg);
        }
        None => {
            server.send_console_message(msg);
        }
    }
}

fn is_in_bedwars_arena(services: &ServiceRegistry, uuid: Uuid) -> bool {
    services
        .get::<Arc<dyn BedwarsApi>>()
        .is_some_and(|bw| bw.player_arena(uuid).is_some())
}

fn is_in_duels_or_queue(services: &ServiceRegistry, uuid: Uuid) -> bool {
    services
        .get::<Arc<dyn DuelsApi>>()
        .is_some_and(|duels| duels.is_in_duel_or_queue(uuid))
}

fn is_in_skywars(services: &ServiceRegistry, uuid: Uuid) -> bool {
    services
        .get::<Arc<dyn SkywarsApi>>()
        .is_some_and(|sw| sw.is_in_skywars(uuid))
}

fn is_watching_replay(services: &ServiceRegistry, uuid: Uuid) -> bool {
    services
        .get::<Arc<dyn ReplayApi>>()
        .is_some_and(|replay| replay.is_watching_replay(uuid))
}

fn leave_bedwars_arena_if_in_match(services: &ServiceRegistry, uuid: Uuid) {
    if let Some(bw) = services.get::<Arc<dyn BedwarsApi>>() {
        if bw.player_arena(uuid).is_some() {
            let _ = bw.leave_arena(uuid);
        }
    }
}

fn evict_from_active_activities(
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    uuid: Uuid,
) {
    leave_bedwars_arena_if_in_match(services, uuid);
    if is_in_duels_or_queue(services, uuid)
        || is_in_skywars(services, uuid)
        || is_watching_replay(services, uuid)
    {
        if let Some(lobby) = services.get::<Arc<dyn LobbyApi>>() {
            let _ = lobby.send_to_lobby(server, uuid, LobbyKind::Main);
        }
    }
}

// ---------------------------------------------------------------------------
// /register (alias: /reg)
// ---------------------------------------------------------------------------

pub(crate) struct RegisterCommand {
    pub state: Arc<AuthState>,
    pub language: ServerLanguage,
}

impl CommandHandler for RegisterCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "register".to_string(),
            aliases: vec!["reg".to_string()],
            description: self
                .language
                .tr("注册服务器登录账号", "Register an authentication account")
                .to_string(),
            usage: self
                .language
                .tr(
                    "/register <密码> <确认密码>",
                    "/register <password> <confirm>",
                )
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some((uuid, entity_id, username, ip)) = require_player(ctx) else {
            return Ok(());
        };

        if !self.state.is_active(&*ctx.server) {
            ctx.reply(messages::auth_disabled(lang));
            return Ok(());
        }

        if self.state.is_authenticated_live(uuid, &*ctx.server) {
            ctx.reply(messages::already_logged_in(lang));
            return Ok(());
        }

        // Check existing registration before argument/password validation so already-registered
        // players immediately receive the login reminder instead of usage/strength errors.
        if self.state.storage.is_registered(&username) {
            ctx.reply(messages::already_registered(lang));
            return Ok(());
        }

        if ctx.args.len() > 2 {
            ctx.reply(messages::usage_register_extra_args(lang));
            return Ok(());
        }
        if ctx.args.len() != 2 {
            ctx.reply(messages::usage_register(lang));
            return Ok(());
        }

        if !is_valid_mc_username(&username) {
            ctx.reply(messages::invalid_username(lang));
            return Ok(());
        }

        let password = &ctx.args[0];
        let confirm = &ctx.args[1];
        if password != confirm {
            ctx.reply(messages::passwords_do_not_match(lang));
            return Ok(());
        }

        let cfg = self.state.config();
        if let Err(err) = crypto::validate_password(password, &username, &cfg) {
            ctx.reply(messages::password_validation_error(lang, &err));
            return Ok(());
        }

        // Pre-hash checks to avoid burning PBKDF2 CPU on rejected requests.
        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked(lang));
            return Ok(());
        }

        let Some(ip_guard) = self
            .state
            .try_reserve_ip_registration(&ip, cfg.max_accounts_per_ip)
        else {
            ctx.reply(messages::ip_registration_limit(
                lang,
                cfg.max_accounts_per_ip,
            ));
            return Ok(());
        };

        let Some(crypto_guard) = self.state.try_acquire_crypto(Some(uuid)) else {
            ctx.reply(messages::auth_busy(lang));
            return Ok(());
        };

        let state = Arc::clone(&self.state);
        let server = Arc::clone(&ctx.server);
        let mut owned_password = password.clone();

        if self
            .state
            .submit_crypto_job(move || {
                enum RegisterOutcome {
                    Reply(ChatComponent),
                    Unlock(String),
                    Abort,
                }

                // Release both `crypto_guard` and `ip_guard` before sending any packets to the
                // client so an immediate follow-up command cannot race against guard drop.
                let outcome = 'work: {
                    let _ip_guard = ip_guard;
                    let _crypto_guard = crypto_guard;

                    // Compute PBKDF2 hash OUTSIDE any storage lock on the dedicated crypto pool.
                    let hash = match crypto::hash_password_with_iterations(
                        &owned_password,
                        cfg.pbkdf2_iterations,
                    ) {
                        Ok(h) => {
                            owned_password.zeroize();
                            h
                        }
                        Err(err) => {
                            owned_password.zeroize();
                            tracing::error!(error = %err, "Failed to hash password during account registration");
                            break 'work RegisterOutcome::Reply(messages::internal_error(lang));
                        }
                    };

                    if state.is_kicking(uuid)
                        || !server
                            .get_player(uuid)
                            .is_some_and(|p| p.entity_id == entity_id)
                    {
                        break 'work RegisterOutcome::Abort;
                    }

                    match state.storage.register_account(
                        &username,
                        hash,
                        &ip,
                        cfg.max_accounts_per_ip,
                        cfg.effective_session_ttl_secs(),
                        unix_now_secs(),
                    ) {
                        Ok(account) => {
                            state.failures.clear_pair(&account.username, &ip);
                            RegisterOutcome::Unlock(account.username)
                        }
                        Err(RegisterError::InvalidUsername) => {
                            RegisterOutcome::Reply(messages::invalid_username(lang))
                        }
                        Err(RegisterError::AlreadyExists { .. }) => {
                            RegisterOutcome::Reply(messages::already_registered(lang))
                        }
                        Err(RegisterError::IpLimitReached { limit }) => {
                            RegisterOutcome::Reply(messages::ip_registration_limit(lang, limit))
                        }
                        Err(RegisterError::CapacityReached { .. }) => {
                            RegisterOutcome::Reply(messages::storage_capacity_reached(lang))
                        }
                        Err(RegisterError::StorageLocked) => {
                            RegisterOutcome::Reply(messages::storage_locked(lang))
                        }
                    }
                };

                match outcome {
                    RegisterOutcome::Unlock(account_username) => {
                        if state.unlock_player(
                            uuid,
                            Some(entity_id),
                            account_username,
                            &*server,
                        ) {
                            let _ = server.send_message(uuid, messages::register_success(lang));
                        }
                    }
                    RegisterOutcome::Reply(msg) => {
                        let _ = server.send_message(uuid, msg);
                    }
                    RegisterOutcome::Abort => {}
                }
            })
            .is_err()
        {
            ctx.reply(messages::auth_busy(lang));
        }

        Ok(())
    }

    fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// /login (alias: /l)
// ---------------------------------------------------------------------------

pub(crate) struct LoginCommand {
    pub state: Arc<AuthState>,
    pub language: ServerLanguage,
}

impl CommandHandler for LoginCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "login".to_string(),
            aliases: vec!["l".to_string()],
            description: self
                .language
                .tr("输入密码登录账号", "Log in to your account")
                .to_string(),
            usage: self
                .language
                .tr("/login <密码>", "/login <password>")
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some((uuid, entity_id, username, ip)) = require_player(ctx) else {
            return Ok(());
        };

        if !self.state.is_active(&*ctx.server) {
            ctx.reply(messages::auth_disabled(lang));
            return Ok(());
        }

        if self.state.is_authenticated_live(uuid, &*ctx.server) {
            ctx.reply(messages::already_logged_in(lang));
            return Ok(());
        }

        if ctx.args.len() > 1 {
            ctx.reply(messages::usage_login_extra_args(lang));
            return Ok(());
        }
        if ctx.args.is_empty() {
            ctx.reply(messages::usage_login(lang));
            return Ok(());
        }

        if let Some(remaining_secs) = self.state.failures.check_lockout(&username, &ip) {
            ctx.reply(messages::locked_out(lang, remaining_secs));
            self.state.kick_locked_player(
                uuid,
                entity_id,
                messages::kick_locked_out(lang, remaining_secs),
                &*ctx.server,
            );
            return Ok(());
        }

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked_read(lang));
            return Ok(());
        }

        let Some(account) = self.state.storage.get_account(&username) else {
            ctx.reply(messages::not_registered(lang));
            return Ok(());
        };

        let cfg = self.state.config();
        if cfg.enforce_exact_username_case && account.username != username {
            self.state.kick_locked_player(
                uuid,
                entity_id,
                messages::kick_exact_case_mismatch(lang, &account.username),
                &*ctx.server,
            );
            return Ok(());
        }

        let Some(crypto_guard) = self.state.try_acquire_crypto(Some(uuid)) else {
            ctx.reply(messages::auth_busy(lang));
            return Ok(());
        };

        let state = Arc::clone(&self.state);
        let server = Arc::clone(&ctx.server);
        let mut owned_password = ctx.args[0].clone();

        if self
            .state
            .submit_crypto_job(move || {
                enum LoginOutcome {
                    Reply(ChatComponent),
                    Kick(ChatComponent),
                    Unlock(String),
                    Abort,
                }

                // Release `crypto_guard` before sending any packets or kicking so an immediate
                // follow-up command from the player cannot race against guard drop.
                let outcome = 'work: {
                    let _crypto_guard = crypto_guard;

                    // Verify password OUTSIDE any storage lock on the dedicated crypto pool.
                    if !crypto::verify_password(&owned_password, &account.password_hash) {
                        owned_password.zeroize();
                        break 'work match state.failures.record_failure(
                            &username,
                            &ip,
                            cfg.max_failed_attempts,
                            cfg.lockout_seconds,
                        ) {
                            FailureOutcome::Remaining { remaining } => {
                                LoginOutcome::Reply(messages::wrong_password_attempts(
                                    lang, remaining,
                                ))
                            }
                            FailureOutcome::LockedOut { remaining_secs } => {
                                LoginOutcome::Kick(messages::kick_locked_out(
                                    lang,
                                    remaining_secs,
                                ))
                            }
                        };
                    }

                    // Transparently upgrade low-iteration hashes OUTSIDE any storage lock.
                    let upgraded_hash =
                        if crypto::needs_rehash(&account.password_hash, cfg.pbkdf2_iterations) {
                            match crypto::hash_password_with_iterations(
                                &owned_password,
                                cfg.pbkdf2_iterations,
                            ) {
                                Ok(h) => Some(h),
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        "Failed to upgrade PBKDF2 hash iterations on login; keeping existing hash"
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        };
                    owned_password.zeroize();

                    // Ensure the player has not timed out, been kicked, or disconnected during PBKDF2
                    // before persisting a fresh auto-resume session.
                    if state.is_kicking(uuid)
                        || !server
                            .get_player(uuid)
                            .is_some_and(|p| p.entity_id == entity_id)
                    {
                        break 'work LoginOutcome::Abort;
                    }

                    let Some(logged_account) = state.storage.record_login(
                        &account.username,
                        &ip,
                        Some(&account.password_hash),
                        upgraded_hash,
                        cfg.effective_session_ttl_secs(),
                        unix_now_secs(),
                    ) else {
                        break 'work if state.storage.is_load_failed() {
                            LoginOutcome::Reply(messages::storage_locked(lang))
                        } else if !state.storage.is_registered(&account.username) {
                            LoginOutcome::Reply(messages::not_registered(lang))
                        } else {
                            LoginOutcome::Reply(messages::wrong_password(lang))
                        };
                    };

                    state.failures.clear_pair(&logged_account.username, &ip);
                    LoginOutcome::Unlock(logged_account.username)
                };

                match outcome {
                    LoginOutcome::Unlock(logged_username) => {
                        if state.unlock_player(
                            uuid,
                            Some(entity_id),
                            logged_username.clone(),
                            &*server,
                        ) {
                            let _ = server.send_message(uuid, messages::login_success(lang));
                        } else if state.is_kicking(uuid) {
                            let _ = state.storage.clear_session(&logged_username);
                        }
                    }
                    LoginOutcome::Reply(msg) => {
                        let _ = server.send_message(uuid, msg);
                    }
                    LoginOutcome::Kick(reason) => {
                        state.kick_locked_player(uuid, entity_id, reason, &*server);
                    }
                    LoginOutcome::Abort => {}
                }
            })
            .is_err()
        {
            ctx.reply(messages::auth_busy(lang));
        }

        Ok(())
    }

    fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// /changepassword (alias: /cp)
// ---------------------------------------------------------------------------

pub(crate) struct ChangePasswordCommand {
    pub state: Arc<AuthState>,
    pub language: ServerLanguage,
}

impl CommandHandler for ChangePasswordCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "changepassword".to_string(),
            aliases: vec!["cp".to_string()],
            description: self
                .language
                .tr("修改账号登录密码", "Change your account password")
                .to_string(),
            usage: self
                .language
                .tr(
                    "/changepassword <旧密码> <新密码>",
                    "/changepassword <oldPassword> <newPassword>",
                )
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some((uuid, entity_id, username, ip)) = require_player(ctx) else {
            return Ok(());
        };

        if !self.state.is_active(&*ctx.server) {
            ctx.reply(messages::auth_disabled(lang));
            return Ok(());
        }

        if self.state.is_restricted(uuid, &*ctx.server) {
            ctx.reply(messages::not_logged_in(lang));
            return Ok(());
        }

        if ctx.args.len() > 2 {
            ctx.reply(messages::usage_changepassword_extra_args(lang));
            return Ok(());
        }
        if ctx.args.len() != 2 {
            ctx.reply(messages::usage_changepassword(lang));
            return Ok(());
        }

        if let Some(remaining_secs) = self.state.failures.check_lockout(&username, &ip) {
            let _ = self.state.storage.clear_session(&username);
            ctx.reply(messages::locked_out(lang, remaining_secs));
            self.state.kick_locked_player(
                uuid,
                entity_id,
                messages::kick_locked_out(lang, remaining_secs),
                &*ctx.server,
            );
            return Ok(());
        }

        let old_pw = &ctx.args[0];
        let new_pw = &ctx.args[1];
        if old_pw == new_pw {
            ctx.reply(messages::new_password_same_as_old(lang));
            return Ok(());
        }

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked(lang));
            return Ok(());
        }

        let Some(account) = self.state.storage.get_account(&username) else {
            ctx.reply(messages::not_registered(lang));
            return Ok(());
        };

        let cfg = self.state.config();
        if let Err(err) = crypto::validate_password(new_pw, &account.username, &cfg) {
            ctx.reply(messages::password_validation_error(lang, &err));
            return Ok(());
        }

        let Some(crypto_guard) = self.state.try_acquire_crypto(Some(uuid)) else {
            ctx.reply(messages::auth_busy(lang));
            return Ok(());
        };

        let state = Arc::clone(&self.state);
        let server = Arc::clone(&ctx.server);
        let mut owned_old_pw = old_pw.clone();
        let mut owned_new_pw = new_pw.clone();

        if self
            .state
            .submit_crypto_job(move || {
                enum ChangePasswordOutcome {
                    Reply(ChatComponent),
                    Kick(ChatComponent),
                }

                let outcome = 'work: {
                    let _crypto_guard = crypto_guard;

                    // Verify old password OUTSIDE any storage lock on the dedicated crypto pool.
                    let old_matches =
                        crypto::verify_password(&owned_old_pw, &account.password_hash);
                    owned_old_pw.zeroize();
                    if !old_matches {
                        owned_new_pw.zeroize();
                        break 'work match state.failures.record_failure(
                            &username,
                            &ip,
                            cfg.max_failed_attempts,
                            cfg.lockout_seconds,
                        ) {
                            FailureOutcome::Remaining { remaining } => {
                                ChangePasswordOutcome::Reply(messages::wrong_password_attempts(
                                    lang, remaining,
                                ))
                            }
                            FailureOutcome::LockedOut { remaining_secs } => {
                                let _ = state.storage.clear_session(&account.username);
                                ChangePasswordOutcome::Kick(messages::kick_locked_out(
                                    lang,
                                    remaining_secs,
                                ))
                            }
                        };
                    }

                    // Compute new PBKDF2 hash OUTSIDE any storage lock.
                    let new_hash = match crypto::hash_password_with_iterations(
                        &owned_new_pw,
                        cfg.pbkdf2_iterations,
                    ) {
                        Ok(h) => {
                            owned_new_pw.zeroize();
                            h
                        }
                        Err(err) => {
                            owned_new_pw.zeroize();
                            tracing::error!(error = %err, "Failed to hash password during /changepassword");
                            break 'work ChangePasswordOutcome::Reply(messages::internal_error(
                                lang,
                            ));
                        }
                    };

                    // Invalidate saved auto-resume session while keeping the current online session active.
                    if state.storage.update_password_if_hash_matches(
                        &account.username,
                        &account.password_hash,
                        new_hash,
                        true,
                    ) {
                        state.failures.clear_pair(&account.username, &ip);
                        ChangePasswordOutcome::Reply(messages::password_changed(lang))
                    } else if state.storage.is_load_failed() {
                        ChangePasswordOutcome::Reply(messages::storage_locked(lang))
                    } else if !state.storage.is_registered(&account.username) {
                        ChangePasswordOutcome::Reply(messages::not_registered(lang))
                    } else {
                        ChangePasswordOutcome::Reply(messages::wrong_password(lang))
                    }
                };

                match outcome {
                    ChangePasswordOutcome::Reply(msg) => {
                        let _ = server.send_message(uuid, msg);
                    }
                    ChangePasswordOutcome::Kick(reason) => {
                        state.kick_locked_player(uuid, entity_id, reason, &*server);
                    }
                }
            })
            .is_err()
        {
            ctx.reply(messages::auth_busy(lang));
        }

        Ok(())
    }

    fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// /logout
// ---------------------------------------------------------------------------

pub(crate) struct LogoutCommand {
    pub state: Arc<AuthState>,
    pub language: ServerLanguage,
}

impl CommandHandler for LogoutCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "logout".to_string(),
            aliases: Vec::new(),
            description: self
                .language
                .tr("退出当前登录会话并重新锁定", "Log out of your current session")
                .to_string(),
            usage: "/logout".to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some((uuid, _entity_id, username, ip)) = require_player(ctx) else {
            return Ok(());
        };

        if !self.state.is_active(&*ctx.server) {
            ctx.reply(messages::auth_disabled(lang));
            return Ok(());
        }

        if self.state.is_restricted(uuid, &*ctx.server) {
            ctx.reply(messages::not_logged_in(lang));
            return Ok(());
        }

        if !ctx.args.is_empty() {
            ctx.reply(messages::usage_logout(lang));
            return Ok(());
        }

        if is_watching_replay(&ctx.services, uuid) {
            ctx.reply(messages::cannot_logout_in_replay(lang));
            return Ok(());
        }

        if is_in_bedwars_arena(&ctx.services, uuid)
            || is_in_duels_or_queue(&ctx.services, uuid)
            || is_in_skywars(&ctx.services, uuid)
        {
            ctx.reply(messages::cannot_logout_in_match(lang));
            return Ok(());
        }

        if let Some(remaining_secs) = self.state.check_and_record_logout_cooldown(uuid) {
            ctx.reply(messages::logout_cooldown(lang, remaining_secs));
            return Ok(());
        }

        let _ = self.state.storage.clear_session(&username);
        self.state
            .enter_lockdown(uuid, username, ip, &*ctx.server);
        ctx.reply(messages::logout_success(lang));
        Ok(())
    }

    fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// /unregister
// ---------------------------------------------------------------------------

pub(crate) struct UnregisterCommand {
    pub state: Arc<AuthState>,
    pub language: ServerLanguage,
}

impl CommandHandler for UnregisterCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "unregister".to_string(),
            aliases: Vec::new(),
            description: self
                .language
                .tr("注销当前登录账号", "Unregister your authentication account")
                .to_string(),
            usage: self
                .language
                .tr("/unregister <当前密码>", "/unregister <currentPassword>")
                .to_string(),
            permission: None,
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        let Some((uuid, entity_id, username, ip)) = require_player(ctx) else {
            return Ok(());
        };

        if !self.state.is_active(&*ctx.server) {
            ctx.reply(messages::auth_disabled(lang));
            return Ok(());
        }

        if self.state.is_restricted(uuid, &*ctx.server) {
            ctx.reply(messages::not_logged_in(lang));
            return Ok(());
        }

        if is_watching_replay(&ctx.services, uuid) {
            ctx.reply(messages::cannot_unregister_in_replay(lang));
            return Ok(());
        }

        if is_in_bedwars_arena(&ctx.services, uuid)
            || is_in_duels_or_queue(&ctx.services, uuid)
            || is_in_skywars(&ctx.services, uuid)
        {
            ctx.reply(messages::cannot_unregister_in_match(lang));
            return Ok(());
        }

        if ctx.args.len() != 1 {
            ctx.reply(messages::usage_unregister(lang));
            return Ok(());
        }

        if let Some(remaining_secs) = self.state.failures.check_lockout(&username, &ip) {
            let _ = self.state.storage.clear_session(&username);
            ctx.reply(messages::locked_out(lang, remaining_secs));
            self.state.kick_locked_player(
                uuid,
                entity_id,
                messages::kick_locked_out(lang, remaining_secs),
                &*ctx.server,
            );
            return Ok(());
        }

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked(lang));
            return Ok(());
        }

        let Some(account) = self.state.storage.get_account(&username) else {
            ctx.reply(messages::not_registered(lang));
            return Ok(());
        };

        let cfg = self.state.config();
        let Some(crypto_guard) = self.state.try_acquire_crypto(Some(uuid)) else {
            ctx.reply(messages::auth_busy(lang));
            return Ok(());
        };

        let state = Arc::clone(&self.state);
        let server = Arc::clone(&ctx.server);
        let services = Arc::clone(&ctx.services);
        let mut owned_password = ctx.args[0].clone();

        if self
            .state
            .submit_crypto_job(move || {
                enum UnregisterOutcome {
                    Reply(ChatComponent),
                    Kick(ChatComponent),
                    LockdownAndReply(ChatComponent),
                }

                let outcome = 'work: {
                    let _crypto_guard = crypto_guard;

                    // Verify password OUTSIDE any storage lock on the dedicated crypto pool.
                    let matches = crypto::verify_password(&owned_password, &account.password_hash);
                    owned_password.zeroize();
                    if !matches {
                        break 'work match state.failures.record_failure(
                            &username,
                            &ip,
                            cfg.max_failed_attempts,
                            cfg.lockout_seconds,
                        ) {
                            FailureOutcome::Remaining { remaining } => {
                                UnregisterOutcome::Reply(messages::wrong_password_attempts(
                                    lang, remaining,
                                ))
                            }
                            FailureOutcome::LockedOut { remaining_secs } => {
                                let _ = state.storage.clear_session(&account.username);
                                UnregisterOutcome::Kick(messages::kick_locked_out(
                                    lang,
                                    remaining_secs,
                                ))
                            }
                        };
                    }

                    // Re-check arena/duel/skywars/replay membership after PBKDF2 in case the player
                    // joined a match, queue, or replay while verification was in flight.
                    if is_watching_replay(&services, uuid) {
                        break 'work UnregisterOutcome::Reply(
                            messages::cannot_unregister_in_replay(lang),
                        );
                    }
                    if is_in_bedwars_arena(&services, uuid)
                        || is_in_duels_or_queue(&services, uuid)
                        || is_in_skywars(&services, uuid)
                    {
                        break 'work UnregisterOutcome::Reply(
                            messages::cannot_unregister_in_match(lang),
                        );
                    }

                    if state
                        .storage
                        .unregister_account_if_hash_matches(&account.username, &account.password_hash)
                        .is_some()
                    {
                        state.failures.clear_all_pairs_for_user(&account.username);
                        UnregisterOutcome::LockdownAndReply(messages::unregister_success(lang))
                    } else if state.storage.is_load_failed() {
                        UnregisterOutcome::Reply(messages::storage_locked(lang))
                    } else if !state.storage.is_registered(&account.username) {
                        UnregisterOutcome::Reply(messages::not_registered(lang))
                    } else {
                        UnregisterOutcome::Reply(messages::wrong_password(lang))
                    }
                };

                match outcome {
                    UnregisterOutcome::LockdownAndReply(msg) => {
                        state.enter_lockdown(uuid, username, ip, &*server);
                        let _ = server.send_message(uuid, msg);
                    }
                    UnregisterOutcome::Reply(msg) => {
                        let _ = server.send_message(uuid, msg);
                    }
                    UnregisterOutcome::Kick(reason) => {
                        state.kick_locked_player(uuid, entity_id, reason, &*server);
                    }
                }
            })
            .is_err()
        {
            ctx.reply(messages::auth_busy(lang));
        }

        Ok(())
    }

    fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// /auth (admin management command)
// ---------------------------------------------------------------------------

pub(crate) struct AuthAdminCommand {
    pub state: Arc<AuthState>,
    pub language: ServerLanguage,
}

impl AuthAdminCommand {
    fn send_usage(ctx: &CommandContext) {
        let lang = ctx.server.language();
        for line in messages::admin_usage_lines(lang) {
            ctx.reply(line);
        }
    }

    fn has_admin_perm(ctx: &CommandContext) -> bool {
        ctx.permissions.has_permission(&ctx.sender, PERM_AUTH_ADMIN)
    }

    fn handle_register(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if ctx.args.len() != 3 {
            Self::send_usage(ctx);
            return;
        }
        let target = &ctx.args[1];
        let password = &ctx.args[2];

        if !is_valid_mc_username(target) {
            ctx.reply(messages::invalid_username(lang));
            return;
        }

        let cfg = self.state.config();
        if let Err(err) = crypto::validate_password(password, target, &cfg) {
            ctx.reply(messages::password_validation_error(lang, &err));
            return;
        }

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked(lang));
            return;
        }
        if let Some(existing) = self.state.storage.get_account(target) {
            ctx.reply(messages::admin_register_already_exists(
                lang,
                &existing.username,
            ));
            return;
        }

        let sender_uuid = sender_player_uuid(&ctx.sender);
        let Some(crypto_guard) = self.state.try_acquire_crypto(sender_uuid) else {
            ctx.reply(messages::auth_busy(lang));
            return;
        };

        // Record a synthetic administrative marker rather than the admin's personal IP so
        // registering accounts for other players never consumes the admin's `max_accounts_per_ip`.
        let reg_ip = match &ctx.sender {
            CommandSender::Console => "console",
            CommandSender::Player { .. } => "admin",
        };

        let state = Arc::clone(&self.state);
        let server = Arc::clone(&ctx.server);
        let owned_target = target.clone();
        let mut owned_password = password.clone();

        let task = move || {
            let reply = 'work: {
                let _crypto_guard = crypto_guard;

                let hash = match crypto::hash_password_with_iterations(
                    &owned_password,
                    cfg.pbkdf2_iterations,
                ) {
                    Ok(h) => {
                        owned_password.zeroize();
                        h
                    }
                    Err(err) => {
                        owned_password.zeroize();
                        tracing::error!(error = %err, "Failed to hash password during admin /auth register");
                        break 'work messages::internal_error(lang);
                    }
                };

                // Admins bypass per-IP registration caps (`max_per_ip = 0`) and do not pre-create an
                // auto-login session (`session_ttl_secs = 0`) so the player must still log in.
                match state
                    .storage
                    .register_account(&owned_target, hash, reg_ip, 0, 0, unix_now_secs())
                {
                    Ok(account) => {
                        state.failures.clear_all_pairs_for_user(&account.username);
                        if let Some(online) = server.get_player_by_name(&account.username) {
                            state.update_locked_registered(online.uuid, true, &*server);
                        }
                        messages::admin_register_success(lang, &account.username)
                    }
                    Err(RegisterError::InvalidUsername) => messages::invalid_username(lang),
                    Err(RegisterError::AlreadyExists { existing_username }) => {
                        messages::admin_register_already_exists(lang, &existing_username)
                    }
                    Err(RegisterError::IpLimitReached { limit }) => {
                        messages::ip_registration_limit(lang, limit)
                    }
                    Err(RegisterError::CapacityReached { .. }) => {
                        messages::storage_capacity_reached(lang)
                    }
                    Err(RegisterError::StorageLocked) => messages::storage_locked(lang),
                }
            };

            send_reply(&*server, sender_uuid, reply);
        };

        // Run Console invocations synchronously on the dedicated console thread; offload in-game
        // Player admin commands to the bounded crypto worker pool.
        if sender_uuid.is_none() {
            task();
        } else if self.state.submit_crypto_job(task).is_err() {
            ctx.reply(messages::auth_busy(lang));
        }
    }

    fn handle_changepassword(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if ctx.args.len() != 3 {
            Self::send_usage(ctx);
            return;
        }
        let target = &ctx.args[1];
        let new_pw = &ctx.args[2];

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked(lang));
            return;
        }

        let Some(account) = self.state.storage.get_account(target) else {
            ctx.reply(messages::admin_player_not_found(lang, target));
            return;
        };

        let cfg = self.state.config();
        if let Err(err) = crypto::validate_password(new_pw, &account.username, &cfg) {
            ctx.reply(messages::password_validation_error(lang, &err));
            return;
        }

        let sender_uuid = sender_player_uuid(&ctx.sender);
        let Some(crypto_guard) = self.state.try_acquire_crypto(sender_uuid) else {
            ctx.reply(messages::auth_busy(lang));
            return;
        };

        let state = Arc::clone(&self.state);
        let server = Arc::clone(&ctx.server);
        let services = Arc::clone(&ctx.services);
        let owned_target = target.clone();
        let mut owned_new_pw = new_pw.clone();

        let task = move || {
            let (updated, reply) = 'work: {
                let _crypto_guard = crypto_guard;

                let new_hash = match crypto::hash_password_with_iterations(
                    &owned_new_pw,
                    cfg.pbkdf2_iterations,
                ) {
                    Ok(h) => {
                        owned_new_pw.zeroize();
                        h
                    }
                    Err(err) => {
                        owned_new_pw.zeroize();
                        tracing::error!(error = %err, "Failed to hash password during admin /auth changepassword");
                        break 'work (false, messages::internal_error(lang));
                    }
                };

                if state.storage.update_password(&account.username, new_hash, true) {
                    state.failures.clear_all_pairs_for_user(&account.username);
                    (
                        true,
                        messages::admin_changepassword_success(lang, &account.username),
                    )
                } else if state.storage.is_load_failed() {
                    (false, messages::storage_locked(lang))
                } else {
                    (
                        false,
                        messages::admin_player_not_found(lang, &owned_target),
                    )
                }
            };

            if updated && state.is_active(&*server) {
                if let Some(online) = server.get_player_by_name(&account.username) {
                    // Evict from any active BedWars arena, Duels match/queue, SkyWars match, or
                    // Replay session BEFORE locking so the player's Lobby state (not arena gear /
                    // Spectator / replay hotbar) is snapshotted.
                    evict_from_active_activities(&*server, &services, online.uuid);
                    // Lock unconditionally under `lock_transition` (idempotent if already
                    // locked, removing any race window with concurrent `/auth forcelogin`).
                    state.enter_lockdown(
                        online.uuid,
                        online.username.clone(),
                        canonical_ip(online.remote_addr.ip()),
                        &*server,
                    );
                    let _ = server.send_message(
                        online.uuid,
                        messages::admin_password_changed_target_notice(lang),
                    );
                }
            }
            send_reply(&*server, sender_uuid, reply);
        };

        if sender_uuid.is_none() {
            task();
        } else if self.state.submit_crypto_job(task).is_err() {
            ctx.reply(messages::auth_busy(lang));
        }
    }

    fn handle_unregister(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if ctx.args.len() != 2 {
            Self::send_usage(ctx);
            return;
        }
        let target = &ctx.args[1];

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked(lang));
            return;
        }

        match self.state.storage.unregister_account(target) {
            Some(removed) => {
                self.state
                    .failures
                    .clear_all_pairs_for_user(&removed.username);
                if self.state.is_active(&*ctx.server) {
                    if let Some(online) = ctx.server.get_player_by_name(&removed.username) {
                        evict_from_active_activities(&*ctx.server, &ctx.services, online.uuid);
                        let ip = canonical_ip(online.remote_addr.ip());
                        self.state.enter_lockdown(
                            online.uuid,
                            online.username,
                            ip,
                            &*ctx.server,
                        );
                    }
                }
                ctx.reply(messages::admin_unregister_success(lang, &removed.username));
            }
            None => {
                ctx.reply(messages::admin_player_not_found(lang, target));
            }
        }
    }

    fn handle_forcelogin(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if ctx.args.len() != 2 {
            Self::send_usage(ctx);
            return;
        }
        let target = &ctx.args[1];

        let Some(online) = ctx.server.get_player_by_name(target) else {
            ctx.reply(messages::admin_player_offline(lang, target));
            return;
        };

        if !self.state.is_restricted(online.uuid, &*ctx.server) {
            ctx.reply(messages::admin_forcelogin_already_authenticated(
                lang,
                &online.username,
            ));
            return;
        }

        self.state
            .failures
            .clear_all_pairs_for_user(&online.username);
        if self.state.unlock_player(
            online.uuid,
            Some(online.entity_id),
            online.username.clone(),
            &*ctx.server,
        ) {
            let _ = ctx
                .server
                .send_message(online.uuid, messages::admin_forcelogin_target_notice(lang));
            ctx.reply(messages::admin_forcelogin_success(lang, &online.username));
        } else {
            ctx.reply(messages::admin_player_offline(lang, target));
        }
    }

    fn handle_info(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if ctx.args.len() != 2 {
            Self::send_usage(ctx);
            return;
        }
        let target = &ctx.args[1];

        if self.state.storage.is_load_failed() {
            ctx.reply(messages::storage_locked_read(lang));
            return;
        }

        let Some(account) = self.state.storage.get_account(target) else {
            ctx.reply(messages::admin_player_not_found(lang, target));
            return;
        };

        let (online, authenticated) = match ctx.server.get_player_by_name(&account.username) {
            Some(snap) => (
                true,
                self.state.is_authenticated_live(snap.uuid, &*ctx.server),
            ),
            None => (false, false),
        };

        for line in
            messages::admin_info_lines(lang, &account, online, authenticated, unix_now_secs())
        {
            ctx.reply(line);
        }
    }

    fn handle_reload(&self, ctx: &CommandContext) {
        let lang = ctx.server.language();
        if ctx.args.len() != 1 {
            Self::send_usage(ctx);
            return;
        }

        let mut missing_file = false;
        if let Some(path) = self.state.config_path() {
            if path.exists() {
                match AuthConfig::load_from_file(&path) {
                    Ok(new_cfg) => {
                        self.state
                            .storage
                            .set_max_accounts(new_cfg.max_stored_accounts);
                        self.state.set_config(new_cfg);
                    }
                    Err(err) => {
                        ctx.reply(messages::admin_reload_failed(lang, &err.to_string()));
                        return;
                    }
                }
            } else {
                missing_file = true;
                let def = AuthConfig::default();
                self.state
                    .storage
                    .set_max_accounts(def.max_stored_accounts);
                self.state.set_config(def);
            }
        }

        let active = self.state.is_active(&*ctx.server);
        if !active {
            self.state.unlock_all_locked(&*ctx.server);
        }
        if missing_file {
            ctx.reply(messages::admin_reload_missing_defaults(lang, active));
        } else {
            ctx.reply(messages::admin_reload_success(lang, active));
        }
    }
}

impl CommandHandler for AuthAdminCommand {
    fn spec(&self) -> CommandSpec {
        CommandSpec {
            name: "auth".to_string(),
            aliases: Vec::new(),
            description: self
                .language
                .tr("登录验证管理员指令", "Authentication administration command")
                .to_string(),
            usage: "/auth <register|changepassword|unregister|forcelogin|info|reload>".to_string(),
            permission: Some(PERM_AUTH_ADMIN.to_string()),
        }
    }

    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
        let lang = ctx.server.language();
        if !Self::has_admin_perm(ctx) {
            ctx.reply(messages::no_permission(lang));
            return Ok(());
        }
        if let CommandSender::Player { uuid, .. } = &ctx.sender {
            if self.state.is_restricted(*uuid, &*ctx.server) {
                ctx.reply(messages::not_logged_in(lang));
                return Ok(());
            }
        }

        let Some(sub) = ctx.args.first().map(|s| s.to_ascii_lowercase()) else {
            Self::send_usage(ctx);
            return Ok(());
        };

        match sub.as_str() {
            "register" | "reg" => self.handle_register(ctx),
            "changepassword" | "cp" | "passwd" => self.handle_changepassword(ctx),
            "unregister" | "delete" | "del" | "remove" => self.handle_unregister(ctx),
            "forcelogin" | "fl" => self.handle_forcelogin(ctx),
            "info" => self.handle_info(ctx),
            "reload" => self.handle_reload(ctx),
            _ => Self::send_usage(ctx),
        }

        Ok(())
    }

    fn tab_complete(&self, ctx: &CommandContext) -> Vec<String> {
        if !Self::has_admin_perm(ctx) {
            return Vec::new();
        }
        if let CommandSender::Player { uuid, .. } = &ctx.sender {
            if self.state.is_restricted(*uuid, &*ctx.server) {
                return Vec::new();
            }
        }

        if ctx.args.is_empty() {
            return ADMIN_SUBCOMMANDS.iter().map(|s| (*s).to_string()).collect();
        }

        if ctx.args.len() == 1 {
            let prefix = ctx.args[0].to_ascii_lowercase();
            return ADMIN_SUBCOMMANDS
                .iter()
                .filter(|sub| sub.starts_with(&prefix))
                .map(|sub| (*sub).to_string())
                .collect();
        }

        if ctx.args.len() == 2 {
            let sub = ctx.args[0].to_ascii_lowercase();
            let takes_player = matches!(
                sub.as_str(),
                "register"
                    | "reg"
                    | "changepassword"
                    | "cp"
                    | "passwd"
                    | "unregister"
                    | "delete"
                    | "del"
                    | "remove"
                    | "forcelogin"
                    | "fl"
                    | "info"
            );
            if !takes_player {
                return Vec::new();
            }

            let prefix = ctx.args[1].to_ascii_lowercase();
            let mut names = BTreeSet::new();
            for player in ctx.server.online_players() {
                if player.username.to_ascii_lowercase().starts_with(&prefix) {
                    names.insert(player.username);
                }
            }
            return names.into_iter().collect();
        }

        // Never complete arguments at position >= 3 (password positions).
        Vec::new()
    }
}
