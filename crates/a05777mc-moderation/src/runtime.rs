//! Core thread-safe moderation runtime implementing [`ModerationApi`], event listeners,
//! punishment execution, and report submission with `ReplayApi` auto-locking.

use crate::config::{ModerationConfig, PERM_STAFF};
use crate::duration::{parse_duration, ParsedDuration};
use crate::gui::{PendingReportGui, REPORT_GUI_WINDOW_ID};
use crate::i18n;
use crate::storage::{
    ModerationStorage, MuteRecord, PlayerHistorySnapshot, ReportOpError, ReportRecord,
    ReportStatus, TempBanRecord,
};
use a05777mc_plugin::{
    AuthApi, BanSnapshot, ModerationApi, MuteSnapshot, PermissionProvider, PlayerChatEvent,
    PlayerJoinEvent, PlayerPreLoginEvent, PlayerQuitEvent, PlayerWorldChangeEvent, ReplayApi,
    ServerHandle, ServiceRegistry,
};
use a05777mc_types::{offline_uuid, parse_uuid_flexible, ServerLanguage};
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Maximum report reason length in characters.
const MAX_REPORT_REASON_CHARS: usize = 200;

/// Recently seen player metadata kept in memory so recently disconnected players can still be
/// reported within `recent_player_window_secs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentlySeenPlayer {
    pub uuid: Uuid,
    pub username: String,
    pub world: String,
    pub last_seen_unix_secs: i64,
}

/// Resolved report target identity and world.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedReportTarget {
    pub uuid: Uuid,
    pub username: String,
    pub world: String,
}

/// Resolved mute target identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedMuteTarget {
    pub uuid: Uuid,
    pub username: String,
    pub online: bool,
    pub inferred_uuid: bool,
}

/// Resolved tempban target identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedTempBanTarget {
    pub uuid: Option<Uuid>,
    pub username: Option<String>,
    pub display_name: String,
    pub online_uuid: Option<Uuid>,
}

/// Shared thread-safe runtime powering [`crate::ModerationPlugin`] and implementing [`ModerationApi`].
pub struct ModerationRuntime {
    pub config: RwLock<ModerationConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub storage: Arc<ModerationStorage>,
    pub open_report_guis: RwLock<HashMap<Uuid, PendingReportGui>>,
    report_cooldowns: Mutex<HashMap<Uuid, i64>>,
    recently_seen: RwLock<HashMap<Uuid, RecentlySeenPlayer>>,
    server: RwLock<Option<Arc<dyn ServerHandle>>>,
    language: RwLock<ServerLanguage>,
    services: RwLock<Option<Arc<ServiceRegistry>>>,
    permissions: RwLock<Option<Arc<dyn PermissionProvider>>>,
    /// Optional deterministic clock override for testing (`0` = real wall clock).
    clock_override: AtomicI64,
}

impl ModerationRuntime {
    /// Creates a new [`ModerationRuntime`] backed by `config` and `storage`.
    pub fn new(
        config: ModerationConfig,
        config_path: Option<PathBuf>,
        storage: Arc<ModerationStorage>,
    ) -> Self {
        Self {
            config: RwLock::new(config),
            config_path: RwLock::new(config_path),
            storage,
            open_report_guis: RwLock::new(HashMap::new()),
            report_cooldowns: Mutex::new(HashMap::new()),
            recently_seen: RwLock::new(HashMap::new()),
            server: RwLock::new(None),
            language: RwLock::new(ServerLanguage::Zh),
            services: RwLock::new(None),
            permissions: RwLock::new(None),
            clock_override: AtomicI64::new(0),
        }
    }

    /// Attaches live `ServerHandle`, `ServiceRegistry`, and `PermissionProvider` handles on plugin enable.
    pub(crate) fn attach_context(
        &self,
        server: Arc<dyn ServerHandle>,
        services: Arc<ServiceRegistry>,
        permissions: Arc<dyn PermissionProvider>,
    ) {
        *self.language.write() = server.language();
        *self.server.write() = Some(server);
        *self.services.write() = Some(services);
        *self.permissions.write() = Some(permissions);
    }

    /// Detaches context handles and closes open report GUI windows on plugin disable.
    pub(crate) fn detach_context(&self, server: &dyn ServerHandle) {
        let open_uuids: Vec<Uuid> = {
            let mut map = self.open_report_guis.write();
            map.drain().map(|(u, _)| u).collect()
        };
        for uuid in open_uuids {
            server.close_window(uuid, REPORT_GUI_WINDOW_ID);
        }
        *self.server.write() = None;
        *self.services.write() = None;
        *self.permissions.write() = None;
    }

    /// Returns the active server language (`ServerLanguage::Zh` if no server is attached yet).
    pub fn language(&self) -> ServerLanguage {
        if let Some(ref srv) = *self.server.read() {
            srv.language()
        } else {
            *self.language.read()
        }
    }

    /// Returns the current Unix timestamp in seconds (or the test clock override when set).
    pub fn now_unix_secs(&self) -> i64 {
        let overridden = self.clock_override.load(Ordering::Relaxed);
        if overridden > 0 {
            overridden
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        }
    }

    /// Sets or clears a deterministic Unix timestamp clock override (for unit/integration tests).
    #[cfg(test)]
    pub fn set_clock_for_test(&self, unix_secs: Option<i64>) {
        self.clock_override
            .store(unix_secs.unwrap_or(0).max(0), Ordering::Relaxed);
    }

    /// Returns `true` if `AuthApi` reports `uuid` as unauthenticated or locked.
    pub fn is_auth_locked(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|auth| !auth.is_authenticated(uuid) || auth.is_locked(uuid))
    }

    // ---- Event Handlers ----

    /// `PlayerPreLoginEvent` (`Highest`): blocks login if an active tempban matches `uuid` or `name`,
    /// auto-clearing expired tempbans and setting a localized kick screen with remaining duration.
    pub fn on_player_pre_login(&self, server: &dyn ServerHandle, ev: &mut PlayerPreLoginEvent) {
        if ev.cancelled {
            return;
        }
        let now = self.now_unix_secs();
        if let Some(ban) =
            self.storage
                .active_tempban(Some(ev.profile.uuid), Some(&ev.profile.name), now)
        {
            ev.cancelled = true;
            ev.kick_reason = Some(i18n::tempban_kick_screen(
                server.language(),
                &ban.to_snapshot(),
                now,
            ));
            return;
        }
        if self
            .storage
            .record_known_player(ev.profile.uuid, &ev.profile.name)
        {
            self.storage.save_logged();
        }
    }

    /// `PlayerJoinEvent` (`Monitor`): records player identity in known-players & recently-seen map.
    pub fn on_player_join(&self, server: &dyn ServerHandle, ev: &PlayerJoinEvent) {
        let now = self.now_unix_secs();
        let world = server
            .player_world(ev.uuid)
            .unwrap_or_else(|| "world".to_string());
        self.recently_seen.write().insert(
            ev.uuid,
            RecentlySeenPlayer {
                uuid: ev.uuid,
                username: ev.username.clone(),
                world,
                last_seen_unix_secs: now,
            },
        );
        if self.storage.record_known_player(ev.uuid, &ev.username) {
            self.storage.save_logged();
        }
    }

    /// `PlayerQuitEvent` (`Monitor`): refreshes `last_seen_unix_secs` and clears open report GUI.
    pub fn on_player_quit(&self, server: &dyn ServerHandle, ev: &PlayerQuitEvent) {
        let now = self.now_unix_secs();
        self.open_report_guis.write().remove(&ev.uuid);
        let world = server
            .player_world(ev.uuid)
            .or_else(|| {
                self.recently_seen
                    .read()
                    .get(&ev.uuid)
                    .map(|s| s.world.clone())
            })
            .unwrap_or_else(|| "world".to_string());
        self.recently_seen.write().insert(
            ev.uuid,
            RecentlySeenPlayer {
                uuid: ev.uuid,
                username: ev.username.clone(),
                world,
                last_seen_unix_secs: now,
            },
        );
    }

    /// `PlayerWorldChangeEvent` (`Monitor`): clears any open report GUI state and updates cached
    /// world for recently-seen tracking.
    pub fn on_player_world_change(&self, server: &dyn ServerHandle, ev: &PlayerWorldChangeEvent) {
        self.open_report_guis.write().remove(&ev.uuid);
        let now = self.now_unix_secs();
        let username = server
            .get_player(ev.uuid)
            .map(|p| p.username)
            .or_else(|| {
                self.recently_seen
                    .read()
                    .get(&ev.uuid)
                    .map(|s| s.username.clone())
            })
            .or_else(|| self.storage.find_known_name_by_uuid(ev.uuid));
        if let Some(username) = username {
            self.recently_seen.write().insert(
                ev.uuid,
                RecentlySeenPlayer {
                    uuid: ev.uuid,
                    username,
                    world: ev.to_world.clone(),
                    last_seen_unix_secs: now,
                },
            );
        }
    }

    /// `PlayerChatEvent` (`Low`): cancels chat if player has an active mute (auto-pruning
    /// expired mutes) and notifies them with remaining duration & reason. Runs after Auth
    /// (`Lowest`) and strictly before BedWars/Duels/Social (`Normal`) chat routers.
    pub fn on_player_chat(&self, server: &dyn ServerHandle, ev: &mut PlayerChatEvent) {
        if ev.cancelled {
            return;
        }
        let now = self.now_unix_secs();
        if let Some(mute) = self
            .storage
            .active_mute_for_chat(ev.uuid, &ev.username, now)
        {
            ev.cancelled = true;
            let _ = server.send_message(
                ev.uuid,
                i18n::chat_blocked_muted(
                    server.language(),
                    mute.expires_unix_secs,
                    now,
                    &mute.reason,
                ),
            );
        }
    }

    /// Periodic cleanup timer: prunes expired mutes, expired tempbans, and stale in-memory caches.
    pub fn periodic_cleanup(&self) {
        let now = self.now_unix_secs();
        self.storage.prune_expired(now);

        let cfg = self.config.read().clone();
        let cooldown_window = cfg.report_cooldown_secs as i64;
        self.report_cooldowns
            .lock()
            .retain(|_, &mut ts| now.saturating_sub(ts) < cooldown_window);

        let recent_window = cfg.recent_player_window_secs as i64;
        self.recently_seen
            .write()
            .retain(|_, seen| now.saturating_sub(seen.last_seen_unix_secs) <= recent_window);
    }

    // ---- Target Resolution Helpers ----

    /// Resolves a `/mute` target (online username, UUID string, known offline player, or unseen
    /// offline username via Notchian `offline_uuid`).
    pub fn resolve_mute_target(
        &self,
        server: &dyn ServerHandle,
        target: &str,
    ) -> ResolvedMuteTarget {
        let trimmed = target.trim();
        if let Some(online) = server.get_player_by_name(trimmed) {
            return ResolvedMuteTarget {
                uuid: online.uuid,
                username: online.username,
                online: true,
                inferred_uuid: false,
            };
        }
        if let Ok(uuid) = parse_uuid_flexible(trimmed) {
            if let Some(online) = server.get_player(uuid) {
                return ResolvedMuteTarget {
                    uuid,
                    username: online.username,
                    online: true,
                    inferred_uuid: false,
                };
            }
            let username = self
                .storage
                .find_known_name_by_uuid(uuid)
                .unwrap_or_else(|| uuid.to_string());
            return ResolvedMuteTarget {
                uuid,
                username,
                online: false,
                inferred_uuid: false,
            };
        }
        if let Some((uuid, username)) = self.storage.find_known_by_name(trimmed) {
            let online = server.get_player(uuid).is_some();
            return ResolvedMuteTarget {
                uuid,
                username,
                online,
                inferred_uuid: false,
            };
        }
        ResolvedMuteTarget {
            uuid: offline_uuid(trimmed),
            username: trimmed.to_string(),
            online: false,
            inferred_uuid: true,
        }
    }

    /// Resolves a `/tempban` target (online player, UUID string, known offline player, or unseen
    /// offline username).
    pub fn resolve_tempban_target(
        &self,
        server: &dyn ServerHandle,
        target: &str,
    ) -> ResolvedTempBanTarget {
        let trimmed = target.trim();
        if let Some(online) = server.get_player_by_name(trimmed) {
            return ResolvedTempBanTarget {
                uuid: Some(online.uuid),
                username: Some(online.username.clone()),
                display_name: online.username,
                online_uuid: Some(online.uuid),
            };
        }
        if let Ok(uuid) = parse_uuid_flexible(trimmed) {
            if let Some(online) = server.get_player(uuid) {
                return ResolvedTempBanTarget {
                    uuid: Some(uuid),
                    username: Some(online.username.clone()),
                    display_name: online.username,
                    online_uuid: Some(uuid),
                };
            }
            let known_name = self.storage.find_known_name_by_uuid(uuid);
            let display = known_name.clone().unwrap_or_else(|| uuid.to_string());
            return ResolvedTempBanTarget {
                uuid: Some(uuid),
                username: known_name,
                display_name: display,
                online_uuid: None,
            };
        }
        if let Some((uuid, username)) = self.storage.find_known_by_name(trimmed) {
            let online_uuid = server.get_player(uuid).map(|p| p.uuid);
            return ResolvedTempBanTarget {
                uuid: Some(uuid),
                username: Some(username.clone()),
                display_name: username,
                online_uuid,
            };
        }
        ResolvedTempBanTarget {
            uuid: None,
            username: Some(trimmed.to_string()),
            display_name: trimmed.to_string(),
            online_uuid: None,
        }
    }

    /// Resolves a `/report` target: must be currently online or seen within `recent_player_window_secs`.
    pub(crate) fn resolve_report_target(
        &self,
        server: &dyn ServerHandle,
        target: &str,
    ) -> Option<ResolvedReportTarget> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(online) = server.get_player_by_name(trimmed) {
            return Some(ResolvedReportTarget {
                uuid: online.uuid,
                username: online.username,
                world: online.world,
            });
        }
        let parsed_uuid = parse_uuid_flexible(trimmed).ok();
        if let Some(u) = parsed_uuid {
            if let Some(online) = server.get_player(u) {
                return Some(ResolvedReportTarget {
                    uuid: online.uuid,
                    username: online.username,
                    world: online.world,
                });
            }
        }

        let now = self.now_unix_secs();
        let window = self.config.read().recent_player_window_secs as i64;
        let seen_map = self.recently_seen.read();
        if let Some(u) = parsed_uuid {
            if let Some(seen) = seen_map.get(&u) {
                if now.saturating_sub(seen.last_seen_unix_secs) <= window {
                    return Some(ResolvedReportTarget {
                        uuid: seen.uuid,
                        username: seen.username.clone(),
                        world: seen.world.clone(),
                    });
                }
            }
        }
        seen_map
            .values()
            .filter(|s| {
                s.username.eq_ignore_ascii_case(trimmed)
                    && now.saturating_sub(s.last_seen_unix_secs) <= window
            })
            .max_by_key(|s| s.last_seen_unix_secs)
            .map(|seen| ResolvedReportTarget {
                uuid: seen.uuid,
                username: seen.username.clone(),
                world: seen.world.clone(),
            })
    }

    // ---- Mute & TempBan Actions ----

    /// Applies a mute and notifies the target immediately if online.
    pub fn execute_mute(
        &self,
        server: &dyn ServerHandle,
        target_arg: &str,
        duration: ParsedDuration,
        reason: Option<&str>,
        issued_by: &str,
    ) -> MuteRecord {
        let now = self.now_unix_secs();
        let cfg = self.config.read().clone();
        let resolved = self.resolve_mute_target(server, target_arg);
        let final_reason = reason
            .map(i18n::strip_legacy_formatting)
            .map(|s| s.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or(cfg.default_mute_reason);

        let expires_unix_secs = duration.expires_at(now);
        let record = MuteRecord {
            uuid: resolved.uuid,
            username: resolved.username.clone(),
            reason: final_reason.clone(),
            issued_by: issued_by.to_string(),
            created_unix_secs: now,
            expires_unix_secs,
            inferred_uuid: resolved.inferred_uuid,
        };

        self.storage
            .apply_mute(record.clone(), duration.as_secs(), cfg.max_history_entries);

        if resolved.online {
            let _ = server.send_message(
                resolved.uuid,
                i18n::mute_applied_target(
                    server.language(),
                    expires_unix_secs,
                    now,
                    &final_reason,
                    issued_by,
                ),
            );
        }

        tracing::info!(
            target = %record.username,
            uuid = %record.uuid,
            issued_by = %issued_by,
            expires_unix_secs = ?expires_unix_secs,
            reason = %record.reason,
            "Player muted"
        );
        record
    }

    /// Removes an active mute by username or UUID and notifies target if online.
    pub fn execute_unmute(
        &self,
        server: &dyn ServerHandle,
        target_arg: &str,
        actor: &str,
        reason: Option<&str>,
    ) -> Option<MuteRecord> {
        let now = self.now_unix_secs();
        let max_hist = self.config.read().max_history_entries;
        let lang = server.language();
        let final_reason = reason
            .map(i18n::strip_legacy_formatting)
            .map(|s| s.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| lang.tr("解除禁言", "Unmuted").to_string());

        let removed =
            self.storage
                .remove_mute_by_target(target_arg, actor, &final_reason, now, max_hist)?;

        if server.get_player(removed.uuid).is_some() {
            let _ = server.send_message(removed.uuid, i18n::unmute_applied_target(lang, actor));
        }

        tracing::info!(
            target = %removed.username,
            uuid = %removed.uuid,
            actor = %actor,
            "Player unmuted"
        );
        Some(removed)
    }

    /// Applies a finite temporary ban and kicks the player immediately if online.
    pub fn execute_tempban(
        &self,
        server: &dyn ServerHandle,
        target_arg: &str,
        duration_secs: u64,
        reason: Option<&str>,
        issued_by: &str,
    ) -> TempBanRecord {
        let now = self.now_unix_secs();
        let cfg = self.config.read().clone();
        let resolved = self.resolve_tempban_target(server, target_arg);
        let final_reason = reason
            .map(i18n::strip_legacy_formatting)
            .map(|s| s.trim().to_string())
            .filter(|r| !r.is_empty())
            .unwrap_or(cfg.default_tempban_reason);

        let expires_unix_secs = Some(now.saturating_add(duration_secs as i64));
        let record = TempBanRecord {
            uuid: resolved.uuid,
            username: resolved.username.clone(),
            reason: final_reason.clone(),
            issued_by: issued_by.to_string(),
            created_unix_secs: now,
            expires_unix_secs,
        };

        self.storage
            .apply_tempban(record.clone(), Some(duration_secs), cfg.max_history_entries);

        if let Some(online_uuid) = resolved.online_uuid {
            let kick_msg =
                i18n::tempban_kick_screen(server.language(), &record.to_snapshot(), now);
            let _ = server.kick_player(online_uuid, kick_msg);
        }

        tracing::info!(
            target = %resolved.display_name,
            uuid = ?record.uuid,
            issued_by = %issued_by,
            duration_secs,
            reason = %record.reason,
            "Player tempbanned"
        );
        record
    }

    /// Removes an active temporary ban by username or UUID.
    pub fn remove_tempban_internal(
        &self,
        target: &str,
        actor: &str,
        reason: &str,
    ) -> Option<TempBanRecord> {
        let now = self.now_unix_secs();
        let max_hist = self.config.read().max_history_entries;
        let clean_reason = i18n::strip_legacy_formatting(reason);
        let removed = self.storage.remove_tempban_by_target(
            target,
            actor,
            clean_reason.trim(),
            now,
            max_hist,
        )?;
        tracing::info!(
            target = %removed.display_target(),
            actor = %actor,
            "Player tempban removed"
        );
        Some(removed)
    }

    /// Builds a [`PlayerHistorySnapshot`] for `/history <player>`.
    pub fn lookup_history(
        &self,
        server: &dyn ServerHandle,
        target: &str,
    ) -> PlayerHistorySnapshot {
        let trimmed = target.trim();
        let now = self.now_unix_secs();
        if let Some(online) = server.get_player_by_name(trimmed) {
            return self
                .storage
                .player_history(Some(online.uuid), Some(&online.username), now);
        }
        if let Ok(uuid) = parse_uuid_flexible(trimmed) {
            let name = server
                .get_player(uuid)
                .map(|p| p.username)
                .or_else(|| self.storage.find_known_name_by_uuid(uuid));
            return self
                .storage
                .player_history(Some(uuid), name.as_deref(), now);
        }
        self.storage.player_history(None, Some(trimmed), now)
    }

    // ---- Report Actions ----

    /// Returns remaining report cooldown seconds for `reporter_uuid`, if currently on cooldown.
    pub fn remaining_report_cooldown(&self, reporter_uuid: Uuid) -> Option<u64> {
        let cooldown = self.config.read().report_cooldown_secs;
        if cooldown == 0 {
            return None;
        }
        let now = self.now_unix_secs();
        let map = self.report_cooldowns.lock();
        let &last = map.get(&reporter_uuid)?;
        let elapsed = now.saturating_sub(last);
        if elapsed < cooldown as i64 {
            Some((cooldown as i64 - elapsed) as u64)
        } else {
            None
        }
    }

    /// Submits a `/report <player> <reason...>` command directly (resolving target, checking auth,
    /// self-report, and cooldown, auto-locking replay, persisting, and alerting online staff).
    #[allow(clippy::too_many_arguments)]
    pub fn submit_command_report(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        permissions: &dyn PermissionProvider,
        reporter_uuid: Uuid,
        reporter_name: &str,
        target_input: &str,
        reason: &str,
    ) -> Option<ReportRecord> {
        let lang = server.language();

        if Self::is_auth_locked(services, reporter_uuid) {
            let _ = server.send_message(reporter_uuid, i18n::err_auth_locked(lang));
            return None;
        }

        let Some(target) = self.resolve_report_target(server, target_input) else {
            let _ = server.send_message(
                reporter_uuid,
                i18n::err_report_target_not_found(lang, target_input),
            );
            return None;
        };

        self.submit_resolved_report(
            server,
            services,
            permissions,
            reporter_uuid,
            reporter_name,
            target.uuid,
            &target.username,
            &target.world,
            reason,
        )
    }

    /// Finalizes a report against an already-resolved target (shared by command and GUI clicks).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit_resolved_report(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        permissions: &dyn PermissionProvider,
        reporter_uuid: Uuid,
        reporter_name: &str,
        target_uuid: Uuid,
        target_name: &str,
        world: &str,
        raw_reason: &str,
    ) -> Option<ReportRecord> {
        let lang = server.language();

        if Self::is_auth_locked(services, reporter_uuid) {
            let _ = server.send_message(reporter_uuid, i18n::err_auth_locked(lang));
            return None;
        }

        if target_uuid == reporter_uuid || target_name.eq_ignore_ascii_case(reporter_name) {
            let _ = server.send_message(reporter_uuid, i18n::err_self_report(lang));
            return None;
        }

        let cfg = self.config.read().clone();
        let now = self.now_unix_secs();

        // Atomically check & stamp cooldown so rapid double submissions cannot race past it.
        if cfg.report_cooldown_secs > 0 {
            let mut cooldowns = self.report_cooldowns.lock();
            if let Some(&last) = cooldowns.get(&reporter_uuid) {
                let elapsed = now.saturating_sub(last);
                if elapsed < cfg.report_cooldown_secs as i64 {
                    let rem = (cfg.report_cooldown_secs as i64 - elapsed) as u64;
                    drop(cooldowns);
                    let _ = server.send_message(
                        reporter_uuid,
                        i18n::err_report_cooldown(lang, rem),
                    );
                    return None;
                }
            }
            cooldowns.insert(reporter_uuid, now);
        }

        let cleaned_reason = i18n::strip_legacy_formatting(raw_reason);
        let reason: String = cleaned_reason
            .trim()
            .chars()
            .take(MAX_REPORT_REASON_CHARS)
            .collect();
        let reason = if reason.is_empty() {
            lang.tr("其他违规", "Other").to_string()
        } else {
            reason
        };

        let id = self.storage.allocate_report_id();

        // Query ReplayApi OUTSIDE our storage lock to avoid cross-plugin lock ordering hazards.
        let replay_id = if cfg.auto_lock_replay_on_report {
            services.get::<Arc<dyn ReplayApi>>().and_then(|replay| {
                let found = replay
                    .active_replay_for_player(target_uuid)
                    .or_else(|| replay.latest_replay_for_player(target_uuid));
                if let Some(ref rid) = found {
                    let lock_reason = format!("report #{id}: {reason}");
                    let locked = replay.lock_replay(rid, &lock_reason);
                    tracing::info!(
                        report_id = id,
                        replay_id = %rid,
                        locked,
                        "Linked replay to player report"
                    );
                }
                found
            })
        } else {
            None
        };

        let record = ReportRecord {
            id,
            reporter_uuid,
            reporter_name: reporter_name.to_string(),
            target_uuid,
            target_name: target_name.to_string(),
            reason,
            world: world.to_string(),
            replay_id,
            created_unix_secs: now,
            status: ReportStatus::Open,
            handled_by: None,
            resolution_note: None,
        };

        self.storage
            .insert_report(record.clone(), cfg.max_closed_reports);

        let _ = server.send_message(reporter_uuid, i18n::report_submitted_reporter(lang, &record));

        let alert = i18n::report_staff_alert(lang, &record);
        for online in server.online_players() {
            if permissions.player_has_permission(online.uuid, PERM_STAFF) {
                let _ = server.send_message(online.uuid, alert.clone());
            }
        }
        if cfg.notify_console_on_report {
            server.send_console_message(alert);
        }

        Some(record)
    }

    /// Claims report `id` for `staff_name`.
    pub fn claim_report(&self, id: u64, staff_name: &str) -> Result<ReportRecord, ReportOpError> {
        self.storage.claim_report(id, staff_name)
    }

    /// Closes report `id` with optional `note`.
    pub fn close_report(
        &self,
        id: u64,
        staff_name: &str,
        note: Option<String>,
    ) -> Result<ReportRecord, ReportOpError> {
        let max_closed = self.config.read().max_closed_reports;
        let sanitized_note = note
            .map(|n| i18n::strip_legacy_formatting(&n))
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty());
        self.storage
            .close_report(id, staff_name, sanitized_note, max_closed)
    }

    /// Lists recently seen players eligible for `/report` tab-completion.
    pub fn recent_reportable_usernames(&self) -> Vec<String> {
        let now = self.now_unix_secs();
        let window = self.config.read().recent_player_window_secs as i64;
        self.recently_seen
            .read()
            .values()
            .filter(|s| now.saturating_sub(s.last_seen_unix_secs) <= window)
            .map(|s| s.username.clone())
            .collect()
    }

    /// Parses optional mute duration argument according to `/mute <player> [duration] [reason...]`
    /// semantics: if `args[1]` parses as a duration, returns `(duration, reason_from_args_2..)`,
    /// otherwise uses config default/permanent duration and treats `args[1..]` as the reason.
    pub fn parse_mute_args(&self, args: &[String]) -> (ParsedDuration, Option<String>) {
        if args.len() <= 1 {
            return (self.config.read().default_mute_parsed_duration(), None);
        }
        if let Some(dur) = parse_duration(&args[1]) {
            let reason = if args.len() > 2 {
                Some(args[2..].join(" "))
            } else {
                None
            };
            (dur, reason)
        } else {
            let dur = self.config.read().default_mute_parsed_duration();
            (dur, Some(args[1..].join(" ")))
        }
    }
}

impl ModerationApi for ModerationRuntime {
    fn active_mute(&self, uuid: Uuid) -> Option<MuteSnapshot> {
        let username = self
            .server
            .read()
            .as_ref()
            .and_then(|s| s.get_player(uuid))
            .map(|p| p.username)
            .or_else(|| {
                self.recently_seen
                    .read()
                    .get(&uuid)
                    .map(|s| s.username.clone())
            });
        self.storage
            .active_mute_for_identity(uuid, username.as_deref(), self.now_unix_secs())
            .map(|rec| rec.to_snapshot())
    }

    fn active_tempban(&self, uuid: Option<Uuid>, username: Option<&str>) -> Option<BanSnapshot> {
        self.storage
            .active_tempban(uuid, username, self.now_unix_secs())
            .map(|rec| rec.to_snapshot())
    }

    fn remove_tempban_by_target(&self, target: &str) -> bool {
        let reason = self.language().tr("通过 /unban 解除", "Removed via /unban");
        self.remove_tempban_internal(target, "CONSOLE", reason)
            .is_some()
    }

    fn open_reports_count(&self) -> usize {
        self.storage.open_reports_count()
    }

    fn open_report_gui(
        &self,
        server: &dyn ServerHandle,
        reporter: Uuid,
        target_name: &str,
    ) -> bool {
        let services = self
            .services
            .read()
            .clone()
            .unwrap_or_else(|| Arc::new(ServiceRegistry::new()));
        self.open_report_gui_for_player(server, &services, reporter, target_name)
    }
}
