//! Core `ReplayRuntime` coordinating 20 Hz recording, Gzip archive storage, live NPC playback,
//! Replay Browser GUI (`window_id = 85`), event listeners, and cross-DSO `ReplayApi` implementation.

use crate::config::ReplayConfig;
use crate::format::{is_valid_replay_id, ReplayStorage};
use crate::gui::{
    open_browser_gui, OpenBrowserState, REPLAY_BROWSER_WINDOW_ID, SLOT_CLOSE, SLOT_NEXT_PAGE,
    SLOT_PREV_PAGE,
};
use crate::i18n;
use crate::playback::{PlaybackControl, PlaybackManager};
use crate::recorder::RecorderManager;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{
    AuthApi, BlockBreakEvent, BlockPlaceEvent, DamageCause, DuelsApi, InventoryClickEvent,
    InventoryCloseEvent, LobbyApi, PermissionProvider, PlayerDamageEvent, PlayerDeathEvent,
    PlayerDropItemEvent, PlayerInteractEntityEvent, PlayerInteractEvent, PlayerPickupItemEvent,
    PlayerShootBowEvent, ReplayApi, ReplayMatchKind, ReplayParticipantSeed, ServerHandle,
    ServiceRegistry, SkywarsApi,
};
use a05777mc_types::{BlockPos, BlockState, ServerLanguage};
use chrono::Utc;
use dashmap::DashMap;
use parking_lot::RwLock;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::warn;
use uuid::Uuid;

/// Permission allowing staff to browse all players' replays.
pub const PERM_STAFF: &str = "a05777mc.replay.staff";
/// Permission allowing admins to permanently lock replays against pruning.
pub const PERM_ADMIN: &str = "a05777mc.replay.admin";
/// Moderation staff permission also accepted for watching reported replays (`/reports watch <id>`).
pub const PERM_MODERATION_STAFF: &str = "a05777mc.moderation.staff";

/// Shared runtime state for `a05777mc-replay` implementing [`ReplayApi`].
pub struct ReplayRuntime {
    pub config: RwLock<ReplayConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub storage: Arc<ReplayStorage>,
    pub recorder: Arc<RecorderManager>,
    pub playback: Arc<PlaybackManager>,
    pub open_browsers: DashMap<Uuid, OpenBrowserState>,
    pub services: RwLock<Option<Arc<ServiceRegistry>>>,
    pub permissions: RwLock<Option<Arc<dyn PermissionProvider>>>,
    language: RwLock<ServerLanguage>,
}

impl ReplayRuntime {
    pub fn new(
        config: ReplayConfig,
        config_path: Option<PathBuf>,
        storage: Arc<ReplayStorage>,
    ) -> Self {
        Self {
            config: RwLock::new(config),
            config_path: RwLock::new(config_path),
            storage,
            recorder: Arc::new(RecorderManager::new()),
            playback: Arc::new(PlaybackManager::new()),
            open_browsers: DashMap::new(),
            services: RwLock::new(None),
            permissions: RwLock::new(None),
            language: RwLock::new(ServerLanguage::Zh),
        }
    }

    /// Returns the active server language cached on plugin enable.
    pub fn language(&self) -> ServerLanguage {
        *self.language.read()
    }

    /// Updates the cached server language.
    pub fn set_language(&self, lang: ServerLanguage) {
        *self.language.write() = lang;
    }

    /// Returns `true` if `AuthApi` is registered and reports `uuid` as unauthenticated or locked.
    pub fn is_auth_locked(services: &ServiceRegistry, uuid: Uuid) -> bool {
        services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|auth| !auth.is_authenticated(uuid) || auth.is_locked(uuid))
    }

    /// Returns `true` if `uuid` has `a05777mc.replay.staff`, `a05777mc.replay.admin`,
    /// `a05777mc.moderation.staff`, or OP status.
    pub fn is_staff_or_admin(&self, uuid: Uuid) -> bool {
        self.permissions.read().as_ref().is_some_and(|p| {
            p.is_op(uuid)
                || p.player_has_permission(uuid, PERM_STAFF)
                || p.player_has_permission(uuid, PERM_ADMIN)
                || p.player_has_permission(uuid, PERM_MODERATION_STAFF)
        })
    }

    /// Advances both active match recorders and live NPC playback sessions by 1 tick (20 Hz).
    pub fn tick(&self, server: &dyn ServerHandle) {
        let cfg = self.config.read().clone();
        if !cfg.enabled {
            return;
        }
        self.recorder
            .tick(server, cfg.position_epsilon, cfg.rotation_epsilon);
        self.playback.tick(server, &cfg);
    }

    /// Locks either an active in-progress recording OR an already-saved replay on disk.
    pub fn lock_replay_internal(&self, replay_id: &str, reason: &str) -> bool {
        if !is_valid_replay_id(replay_id) {
            return false;
        }
        if self.recorder.lock_active_recording(replay_id, reason) {
            return true;
        }
        self.storage.lock_saved_replay(replay_id, reason)
    }

    /// Opens the 54-slot Replay Browser Chest GUI (`window_id = 85`) for `viewer`.
    pub fn open_browser_for_player(
        &self,
        server: &dyn ServerHandle,
        viewer: Uuid,
        page: usize,
        staff_all: bool,
    ) -> bool {
        if let Some(svc) = self.services.read().as_ref() {
            if Self::is_auth_locked(svc, viewer) {
                let _ = server.send_message(viewer, i18n::err_auth_locked(server.language()));
                return false;
            }
        }
        let entries = self.storage.list_entries(Some(viewer), staff_all);
        let show_lock_info = staff_all || self.is_staff_or_admin(viewer);
        if let Some(state) =
            open_browser_gui(server, viewer, &entries, page, staff_all, show_lock_info)
        {
            self.open_browsers.insert(viewer, state);
            true
        } else {
            false
        }
    }

    /// Starts live NPC playback for `viewer`, running all safety guards (`AuthApi`, already watching,
    /// `BedwarsApi`, `DuelsApi`, `SkywarsApi`, active match recording, `LobbyApi` world check, and
    /// participant / staff authorization).
    pub fn start_watching_with_services(
        &self,
        server: &dyn ServerHandle,
        explicit_services: Option<&ServiceRegistry>,
        viewer: Uuid,
        replay_id: &str,
    ) -> Result<(), String> {
        let lang = server.language();
        let stored_services = self.services.read().clone();
        let svc_ref: Option<&ServiceRegistry> =
            explicit_services.or(stored_services.as_deref());

        if let Some(svc) = svc_ref {
            if Self::is_auth_locked(svc, viewer) {
                return Err(lang
                    .tr(
                        "§c请先完成账号登录再使用回放功能。",
                        "§cPlease log in before using Replays.",
                    )
                    .to_string());
            }
        }

        if self.playback.is_watching(viewer) {
            return Err(i18n::err_already_watching(lang));
        }

        if let Some(svc) = svc_ref {
            if svc
                .get::<Arc<dyn BedwarsApi>>()
                .is_some_and(|bw| bw.player_arena(viewer).is_some())
            {
                return Err(i18n::err_in_active_game(lang));
            }
            if svc
                .get::<Arc<dyn DuelsApi>>()
                .is_some_and(|duels| duels.is_in_duel_or_queue(viewer))
            {
                return Err(i18n::err_in_active_game(lang));
            }
            if svc
                .get::<Arc<dyn SkywarsApi>>()
                .is_some_and(|sw| sw.is_in_skywars(viewer))
            {
                return Err(i18n::err_in_active_game(lang));
            }
        }

        if let Some(rec_world) = self.recorder.active_recording_world_for_player(viewer) {
            if server.player_world(viewer).as_deref() == Some(rec_world.as_str()) {
                return Err(i18n::err_in_active_game(lang));
            }
        }

        let Some(player) = server.get_player(viewer) else {
            return Err(lang
                .tr("§c玩家不在线。", "§cPlayer is not online.")
                .to_string());
        };

        if let Some(svc) = svc_ref {
            if let Some(lobby) = svc.get::<Arc<dyn LobbyApi>>() {
                if !lobby.is_lobby_world(&player.world) {
                    return Err(i18n::err_must_be_in_lobby(lang));
                }
            }
        }

        if !is_valid_replay_id(replay_id) {
            return Err(i18n::err_replay_not_found(lang, replay_id));
        }
        let Some(entry) = self.storage.get_entry(replay_id) else {
            return Err(i18n::err_replay_not_found(lang, replay_id));
        };
        let is_staff = self.is_staff_or_admin(viewer);
        if !is_staff && !entry.involves_uuid(viewer) {
            return Err(i18n::err_replay_access_denied(lang));
        }

        let replay = self
            .storage
            .load_replay(&entry.replay_id)
            .map_err(|err| {
                if lang.is_en() {
                    format!("§cFailed to read replay '{}': {err}", entry.replay_id)
                } else {
                    format!("§c读取回放文件 '{}' 失败：{err}", entry.replay_id)
                }
            })?;

        let cfg = self.config.read().clone();
        self.playback
            .start_session(server, svc_ref, &cfg, viewer, replay, is_staff)?;
        Ok(())
    }

    /// Cleanly exits `viewer` from any active replay playback session.
    pub fn stop_watching_with_services(
        &self,
        server: &dyn ServerHandle,
        explicit_services: Option<&ServiceRegistry>,
        viewer: Uuid,
        transfer_back: bool,
        notify_viewer: bool,
    ) -> bool {
        let stored_services = self.services.read().clone();
        let svc_ref: Option<&ServiceRegistry> =
            explicit_services.or(stored_services.as_deref());
        let cfg = self.config.read().clone();
        self.playback
            .stop_session(server, svc_ref, &cfg, viewer, transfer_back, notify_viewer)
    }

    // ---- Event Handlers ----

    pub fn on_player_damage_normal(&self, ev: &mut PlayerDamageEvent) {
        if self.playback.is_watching(ev.uuid) {
            ev.cancelled = true;
        }
    }

    pub fn on_player_damage_monitor(&self, server: &dyn ServerHandle, ev: &PlayerDamageEvent) {
        if ev.cancelled {
            return;
        }
        self.recorder.record_player_status(server, ev.uuid, 2); // Hurt
        if ev.cause == DamageCause::Melee {
            if let Some(attacker) = ev.attacker {
                self.recorder.record_player_animation(server, attacker, 0); // SwingArm
            }
        }
    }

    pub fn on_player_death_monitor(&self, server: &dyn ServerHandle, ev: &PlayerDeathEvent) {
        self.recorder.record_player_status(server, ev.uuid, 3); // Death
    }

    pub fn on_player_interact_normal(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut PlayerInteractEvent,
    ) {
        if ev.cancelled {
            return;
        }
        if !self.playback.is_watching(ev.uuid) {
            return;
        }
        ev.cancelled = true;
        if Self::is_auth_locked(services, ev.uuid) {
            return;
        }

        let item_id = ev
            .item
            .as_ref()
            .filter(|i| !i.is_empty())
            .map(|i| i.item_id)
            .or_else(|| {
                let held = server.get_player(ev.uuid)?.held_slot.min(8);
                server
                    .get_player_slot(ev.uuid, 36 + usize::from(held))
                    .map(|i| i.item_id)
            });

        let Some(control) = item_id.and_then(PlaybackControl::from_item_id) else {
            return;
        };

        let cfg = self.config.read().clone();
        let should_exit = self
            .playback
            .handle_control(server, &cfg, ev.uuid, control);
        if should_exit {
            self.stop_watching_with_services(server, Some(services), ev.uuid, true, true);
        }
    }

    pub fn on_player_interact_monitor(&self, server: &dyn ServerHandle, ev: &PlayerInteractEvent) {
        if ev.cancelled {
            return;
        }
        self.recorder.record_player_animation(server, ev.uuid, 0); // SwingArm
    }

    pub fn on_player_interact_entity_normal(&self, ev: &mut PlayerInteractEntityEvent) {
        if self.playback.is_watching(ev.uuid) {
            ev.cancelled = true;
        }
    }

    pub fn on_player_interact_entity_monitor(
        &self,
        server: &dyn ServerHandle,
        ev: &PlayerInteractEntityEvent,
    ) {
        if ev.cancelled || !ev.is_attack {
            return;
        }
        self.recorder.record_player_animation(server, ev.uuid, 0); // SwingArm
    }

    pub fn on_player_shoot_bow_monitor(&self, server: &dyn ServerHandle, ev: &PlayerShootBowEvent) {
        if ev.cancelled {
            return;
        }
        self.recorder.record_player_animation(server, ev.uuid, 0); // SwingArm
    }

    pub fn on_block_break(&self, server: &dyn ServerHandle, ev: &mut BlockBreakEvent) {
        if self.playback.is_watching(ev.uuid)
            || server
                .player_world(ev.uuid)
                .is_some_and(|w| self.playback.is_replay_world(&w))
        {
            ev.cancelled = true;
        }
    }

    pub fn on_block_place(&self, server: &dyn ServerHandle, ev: &mut BlockPlaceEvent) {
        if self.playback.is_watching(ev.uuid)
            || server
                .player_world(ev.uuid)
                .is_some_and(|w| self.playback.is_replay_world(&w))
        {
            ev.cancelled = true;
        }
    }

    pub fn on_player_drop_item(&self, ev: &mut PlayerDropItemEvent) {
        if self.playback.is_watching(ev.uuid) {
            ev.cancelled = true;
        }
    }

    pub fn on_player_pickup_item(&self, ev: &mut PlayerPickupItemEvent) {
        if self.playback.is_watching(ev.uuid) {
            ev.cancelled = true;
        }
    }

    pub fn on_inventory_click(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        ev: &mut InventoryClickEvent,
    ) {
        if ev.cancelled {
            return;
        }
        // Protect viewer's control hotbar & inventory while inside a replay world.
        if ev.window_id == 0 && self.playback.is_watching(ev.uuid) {
            ev.cancelled = true;
            return;
        }

        if ev.window_id != REPLAY_BROWSER_WINDOW_ID {
            return;
        }
        ev.cancelled = true;

        if Self::is_auth_locked(services, ev.uuid) {
            self.open_browsers.remove(&ev.uuid);
            server.close_window(ev.uuid, REPLAY_BROWSER_WINDOW_ID);
            let _ = server.send_message(ev.uuid, i18n::err_auth_locked(server.language()));
            return;
        }

        if !matches!(ev.mode, 0 | 1) || !matches!(ev.button, 0 | 1) {
            return;
        }

        let Ok(slot) = usize::try_from(ev.slot) else {
            return;
        };

        // Snapshot open browser state and immediately release DashMap shard lock before any action.
        let state = self.open_browsers.get(&ev.uuid).map(|s| s.value().clone());
        let Some(state) = state else {
            return;
        };

        if let Some(replay_id) = state.slot_replays.get(&slot).cloned() {
            self.open_browsers.remove(&ev.uuid);
            server.close_window(ev.uuid, REPLAY_BROWSER_WINDOW_ID);
            if let Err(err) = self.start_watching_with_services(
                server,
                Some(services),
                ev.uuid,
                &replay_id,
            ) {
                let lang = server.language();
                let _ = server.send_message(ev.uuid, i18n::msg(lang, &err, &err));
            }
            return;
        }

        if slot == SLOT_PREV_PAGE && state.has_prev {
            self.open_browser_for_player(
                server,
                ev.uuid,
                state.page.saturating_sub(1),
                state.staff_all,
            );
        } else if slot == SLOT_NEXT_PAGE && state.has_next {
            self.open_browser_for_player(server, ev.uuid, state.page + 1, state.staff_all);
        } else if slot == SLOT_CLOSE {
            self.open_browsers.remove(&ev.uuid);
            server.close_window(ev.uuid, REPLAY_BROWSER_WINDOW_ID);
        }
    }

    pub fn on_inventory_close(&self, ev: &InventoryCloseEvent) {
        if ev.window_id == REPLAY_BROWSER_WINDOW_ID {
            self.open_browsers.remove(&ev.uuid);
        }
    }

    pub fn on_player_quit(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.open_browsers.remove(&uuid);
        self.stop_watching_with_services(server, None, uuid, false, false);
    }

    pub fn on_player_world_change(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        from_world: &str,
        to_world: &str,
    ) {
        self.open_browsers.remove(&uuid);
        if let Some(replay_world) = self.playback.viewer_replay_world(uuid) {
            if from_world == replay_world && to_world != replay_world {
                let stored_services = self.services.read().clone();
                let cfg = self.config.read().clone();
                self.playback.stop_session_with_destination(
                    server,
                    stored_services.as_deref(),
                    &cfg,
                    uuid,
                    false,
                    false,
                    Some(to_world),
                );
            }
        }
    }

    /// Tears down all active playback sessions, persists any locked in-progress recordings,
    /// and drains + joins the background replay writer thread on shutdown.
    pub fn shutdown_all(&self, server: &dyn ServerHandle) {
        self.open_browsers.clear();
        let stored_services = self.services.read().clone();
        let cfg = self.config.read().clone();
        self.playback
            .stop_all(server, stored_services.as_deref(), &cfg);

        let locked_files = self.recorder.drain_locked_on_shutdown("Server Shutdown");
        let now_unix = Utc::now().timestamp();
        for replay in locked_files {
            let replay_id = replay.header.replay_id.clone();
            if let Err(err) = self.storage.save_replay_and_prune_owned(
                replay,
                cfg.max_unlocked_replays,
                cfg.max_age_days,
                now_unix,
            ) {
                warn!(
                    replay_id = %replay_id,
                    error = %err,
                    "failed to save locked active replay during shutdown"
                );
            }
        }
        self.storage.shutdown_and_flush();
    }
}

impl ReplayApi for ReplayRuntime {
    fn start_recording(
        &self,
        kind: ReplayMatchKind,
        mode: &str,
        arena_world: &str,
        template_dir: &str,
        map_name: &str,
        participants: Vec<ReplayParticipantSeed>,
    ) -> Option<String> {
        let cfg = self.config.read().clone();
        self.recorder.start_recording(
            &cfg,
            kind,
            mode,
            arena_world,
            template_dir,
            map_name,
            participants,
        )
    }

    fn record_block_change(
        &self,
        arena_world: &str,
        pos: BlockPos,
        old_state: BlockState,
        new_state: BlockState,
    ) {
        self.recorder
            .record_block_change(arena_world, pos, old_state, new_state);
    }

    fn record_custom_event(
        &self,
        arena_world: &str,
        kind: &str,
        actor: Option<Uuid>,
        target: Option<Uuid>,
        detail: &str,
    ) {
        self.recorder
            .record_custom_event(arena_world, kind, actor, target, detail);
    }

    fn finish_recording(&self, arena_world: &str, winner_summary: &str) -> Option<String> {
        let replay = self.recorder.finish_recording(arena_world, winner_summary)?;
        let replay_id = replay.header.replay_id.clone();
        let cfg = self.config.read().clone();
        let now_unix = Utc::now().timestamp();
        match self.storage.save_replay_and_prune_owned(
            replay,
            cfg.max_unlocked_replays,
            cfg.max_age_days,
            now_unix,
        ) {
            Ok(_) => Some(replay_id),
            Err(err) => {
                warn!(
                    replay_id = %replay_id,
                    arena_world = %arena_world,
                    error = %err,
                    "failed to enqueue finished replay archive for persistence"
                );
                None
            }
        }
    }

    fn abort_recording(&self, arena_world: &str) {
        self.recorder.abort_recording(arena_world);
    }

    fn lock_replay(&self, replay_id: &str, reason: &str) -> bool {
        self.lock_replay_internal(replay_id, reason)
    }

    fn active_replay_for_player(&self, uuid: Uuid) -> Option<String> {
        self.recorder.active_replay_for_player(uuid)
    }

    fn latest_replay_for_player(&self, uuid: Uuid) -> Option<String> {
        self.storage.latest_for_player(uuid)
    }

    fn is_watching_replay(&self, uuid: Uuid) -> bool {
        self.playback.is_watching(uuid)
    }

    fn open_replay_browser(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        let staff = self.is_staff_or_admin(uuid);
        self.open_browser_for_player(server, uuid, 0, staff)
    }

    fn start_watching_replay(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        replay_id: &str,
    ) -> Result<(), String> {
        self.start_watching_with_services(server, None, uuid, replay_id)
    }
}
