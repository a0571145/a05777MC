//! Persistent kill-rank title plugin (`KillTitlePlugin`), ported from `KillTitlePlugin.jar`
//! and usable both statically and as a `cdylib` (`.so`).

use dashmap::DashMap;
use parking_lot::{Condvar, Mutex, RwLock};
use rustmc_bedwars_api::{
    ArenaState, BedwarsApi, BedwarsArenaResetEvent, BedwarsGameEndEvent, BedwarsGameStartEvent,
    BedwarsPlayerKillEvent, BedwarsReconnectEvent,
};
use rustmc_plugin::{
    declare_plugin, Cancellable, EventPriority, PlayerChatEvent, PlayerDeathEvent, PlayerJoinEvent,
    PlayerQuitEvent, PlayerRespawnEvent, PlayerWorldChangeEvent, Plugin, PluginContext,
    PluginMetadata, ServerHandle, ServiceRegistry, PLUGIN_API_VERSION,
};
use rustmc_types::{ChatColor, ChatComponent, ServerLanguage};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static KT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default relative JSON persistence path used by [`KillTitlePlugin::default()`].
pub const DEFAULT_DATA_PATH: &str = "data/kill_titles.json";

/// Delay (in ticks) after [`BedwarsGameEndEvent`] before resyncing KillTitle tablist teams
/// (`120` ticks = 6s, AFTER BedWars' 5s Ending celebration completes).
pub const GAME_END_RESYNC_DELAY_TICKS: u64 = 120;

/// Periodic timer interval (in ticks) for background disk flushes when kill counts are dirty
/// (`100` ticks = 5s).
pub const DISK_FLUSH_INTERVAL_TICKS: u64 = 100;

/// Ordered kill-rank tiers matching `KillTitlePlugin.jar`.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub enum KillTitleTier {
    Newbie = 0,
    Warrior = 1,
    Elite = 2,
    God = 3,
}

impl KillTitleTier {
    /// All 4 scoreboard team identifiers used by kill-title display, in priority order.
    pub const ALL_TEAMS: [&'static str; 4] = [
        "kt_01_god",
        "kt_02_elite",
        "kt_03_warrior",
        "kt_04_newbie",
    ];

    /// Resolves the tier corresponding to `kills` total kills.
    pub const fn from_kills(kills: u64) -> Self {
        if kills >= 2000 {
            Self::God
        } else if kills >= 500 {
            Self::Elite
        } else if kills >= 100 {
            Self::Warrior
        } else {
            Self::Newbie
        }
    }

    /// Legacy-formatted chat & tablist prefix for this tier.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Newbie => "§7[新兵]",
            Self::Warrior => "§a[悍将]",
            Self::Elite => "§b[精锐]",
            Self::God => "§e§l[战神]",
        }
    }

    /// Language-aware legacy-formatted chat & tablist prefix for this tier.
    pub const fn localized_prefix(self, lang: ServerLanguage) -> &'static str {
        if lang.is_en() {
            match self {
                Self::Newbie => "§7[Recruit]",
                Self::Warrior => "§a[Fighter]",
                Self::Elite => "§b[Elite]",
                Self::God => "§e§l[Warlord]",
            }
        } else {
            self.prefix()
        }
    }

    /// Display name used in rank-up broadcasts.
    pub const fn display_name(self) -> &'static str {
        self.prefix()
    }

    /// Language-aware display name used in rank-up broadcasts.
    pub const fn localized_display_name(self, lang: ServerLanguage) -> &'static str {
        self.localized_prefix(lang)
    }

    /// Scoreboard team identifier (`kt_01_god..kt_04_newbie`) controlling tablist sort & prefix.
    pub const fn team_name(self) -> &'static str {
        match self {
            Self::Newbie => "kt_04_newbie",
            Self::Warrior => "kt_03_warrior",
            Self::Elite => "kt_02_elite",
            Self::God => "kt_01_god",
        }
    }

    /// Vanilla 1.8.9 scoreboard team color index (`0..=15`).
    pub const fn color_id(self) -> i8 {
        match self {
            Self::Newbie => 7,  // Gray
            Self::Warrior => 10, // Green
            Self::Elite => 11,   // Aqua
            Self::God => 14,     // Yellow
        }
    }

    /// Plain text tag name without `§` color codes (for duplicate prefix detection).
    const fn plain_tag(self) -> &'static str {
        match self {
            Self::Newbie => "[新兵]",
            Self::Warrior => "[悍将]",
            Self::Elite => "[精锐]",
            Self::God => "[战神]",
        }
    }

    /// English plain text tag name without `§` color codes (for duplicate prefix detection).
    const fn plain_tag_en(self) -> &'static str {
        match self {
            Self::Newbie => "[Recruit]",
            Self::Warrior => "[Fighter]",
            Self::Elite => "[Elite]",
            Self::God => "[Warlord]",
        }
    }
}

#[derive(Default)]
struct FlushControl {
    pending: bool,
    shutdown: bool,
}

/// Delay (in ticks) after [`BedwarsReconnectEvent`] before verifying whether the player
/// stayed outside an active BedWars match and needs their `kt_*` tablist team restored.
const RECONNECT_VERIFY_DELAY_TICKS: u64 = 5;

struct KillTitleState {
    data_path: PathBuf,
    online_cache: DashMap<Uuid, u64>,
    persisted: RwLock<HashMap<Uuid, u64>>,
    /// Tracks the last `KillTitleTier` tablist team applied for `(viewer_uuid, target_uuid)`.
    applied_teams: DashMap<(Uuid, Uuid), KillTitleTier>,
    /// Tracks unsuppressed players whose current tier is already synced with other synced lobby peers.
    fully_synced: DashMap<Uuid, KillTitleTier>,
    update_lock: Mutex<()>,
    save_lock: Mutex<()>,
    /// Set when `load_from_disk` encounters a non-`NotFound` I/O read failure (or fails to back up a
    /// corrupt file); prevents `save_to_disk_locked` from clobbering an unreadable existing file.
    load_failed: AtomicBool,
    dirty: AtomicBool,
    write_version: AtomicU64,
    flushed_version: AtomicU64,
    worker_running: AtomicBool,
    flush_lock: Mutex<FlushControl>,
    flush_cv: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl KillTitleState {
    fn new(data_path: PathBuf) -> Self {
        Self {
            data_path,
            online_cache: DashMap::new(),
            persisted: RwLock::new(HashMap::new()),
            applied_teams: DashMap::new(),
            fully_synced: DashMap::new(),
            update_lock: Mutex::new(()),
            save_lock: Mutex::new(()),
            load_failed: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            write_version: AtomicU64::new(0),
            flushed_version: AtomicU64::new(0),
            worker_running: AtomicBool::new(false),
            flush_lock: Mutex::new(FlushControl::default()),
            flush_cv: Condvar::new(),
            worker: Mutex::new(None),
        }
    }

    fn is_load_failed(&self) -> bool {
        self.load_failed.load(Ordering::Acquire)
    }

    fn clear_applied_for_player(&self, uuid: Uuid) {
        self.fully_synced.remove(&uuid);
        self.applied_teams
            .retain(|&(viewer, target), _| viewer != uuid && target != uuid);
    }

    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Acquire)
            || self.flushed_version.load(Ordering::Acquire)
                < self.write_version.load(Ordering::Acquire)
    }

    fn start_background_flusher(self: &Arc<Self>) {
        let mut guard = self.worker.lock();
        if guard.is_some() {
            return;
        }
        {
            let mut ctrl = self.flush_lock.lock();
            ctrl.shutdown = false;
            ctrl.pending = false;
        }
        let state = Arc::clone(self);
        match std::thread::Builder::new()
            .name("rustmc-killtitle-io".to_string())
            .spawn(move || loop {
                let should_exit = {
                    let mut ctrl = state.flush_lock.lock();
                    while !ctrl.shutdown && !ctrl.pending {
                        state.flush_cv.wait(&mut ctrl);
                    }
                    let exit = ctrl.shutdown;
                    ctrl.pending = false;
                    exit
                };
                state.flush_if_dirty();
                if should_exit {
                    break;
                }
            }) {
            Ok(handle) => {
                self.worker_running.store(true, Ordering::Release);
                *guard = Some(handle);
            }
            Err(err) => {
                tracing::warn!(error = %err, "启动击杀称号后台磁盘刷新线程失败，将在定时/卸载时回退保存");
            }
        }
    }

    fn request_async_flush(&self) {
        if self.worker_running.load(Ordering::Acquire) {
            let mut ctrl = self.flush_lock.lock();
            ctrl.pending = true;
            self.flush_cv.notify_one();
        } else {
            self.flush_if_dirty();
        }
    }

    fn stop_background_flusher_and_flush(&self) {
        {
            let mut ctrl = self.flush_lock.lock();
            ctrl.shutdown = true;
            ctrl.pending = true;
            self.flush_cv.notify_one();
        }
        let handle = self.worker.lock().take();
        if let Some(h) = handle {
            let _ = h.join();
        }
        self.worker_running.store(false, Ordering::Release);
        self.flush_if_dirty();
    }

    fn backup_corrupt_file(&self) -> std::io::Result<PathBuf> {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let file_name = self
            .data_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("kill_titles.json");
        let mut backup_path = self
            .data_path
            .with_file_name(format!("{file_name}.corrupt.{ts}"));
        if backup_path.exists() {
            let seq = KT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            backup_path = self
                .data_path
                .with_file_name(format!("{file_name}.corrupt.{ts}.{seq}"));
        }
        std::fs::rename(&self.data_path, &backup_path)?;
        Ok(backup_path)
    }

    fn load_from_disk(&self) {
        match std::fs::read(&self.data_path) {
            Ok(raw_bytes) => {
                let parsed = std::str::from_utf8(&raw_bytes)
                    .map_err(|err| format!("无效 UTF-8 编码: {err}"))
                    .and_then(|raw| {
                        serde_json::from_str::<BTreeMap<Uuid, u64>>(raw)
                            .map_err(|err| format!("JSON 解析失败: {err}"))
                    });
                match parsed {
                    Ok(entries) => {
                        let mut map = self.persisted.write();
                        map.clear();
                        for (uuid, kills) in entries {
                            if kills > 0 {
                                map.insert(uuid, kills);
                            }
                        }
                        self.load_failed.store(false, Ordering::Release);
                    }
                    Err(parse_err) => {
                        self.persisted.write().clear();
                        match self.backup_corrupt_file() {
                            Ok(backup_path) => {
                                self.load_failed.store(false, Ordering::Release);
                                tracing::warn!(
                                    path = %self.data_path.display(),
                                    backup = %backup_path.display(),
                                    error = %parse_err,
                                    "解析 kill_titles.json 失败，已备份损坏文件并使用空战绩记录"
                                );
                            }
                            Err(backup_err) => {
                                self.load_failed.store(true, Ordering::Release);
                                tracing::error!(
                                    path = %self.data_path.display(),
                                    parse_error = %parse_err,
                                    backup_error = %backup_err,
                                    "kill_titles.json 已损坏且备份失败，已启用写入保护防止覆盖原文件"
                                );
                            }
                        }
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.persisted.write().clear();
                self.load_failed.store(false, Ordering::Release);
            }
            Err(err) => {
                self.load_failed.store(true, Ordering::Release);
                tracing::error!(
                    path = %self.data_path.display(),
                    error = %err,
                    "读取 kill_titles.json 发生 I/O 错误，已启用写入保护（拒绝覆盖现有数据文件）"
                );
            }
        }
    }

    fn flush_if_dirty(&self) -> bool {
        let _io_guard = self.save_lock.lock();
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return false;
        }
        let target_ver = self.write_version.load(Ordering::Acquire);
        if !self.save_to_disk_locked() {
            self.dirty.store(true, Ordering::Release);
            return false;
        }
        self.flushed_version
            .fetch_max(target_ver, Ordering::Release);
        true
    }

    fn save_to_disk_locked(&self) -> bool {
        if self.is_load_failed() {
            tracing::error!(
                path = %self.data_path.display(),
                "拒绝写入 kill_titles.json：初始读取失败保护已激活，防止覆盖不可读数据文件"
            );
            return false;
        }

        let snapshot: BTreeMap<Uuid, u64> = {
            let mut merged = self.persisted.read().clone();
            for entry in self.online_cache.iter() {
                if *entry.value() > 0 {
                    merged.insert(*entry.key(), *entry.value());
                } else {
                    merged.remove(entry.key());
                }
            }
            merged
                .into_iter()
                .filter(|(_, kills)| *kills > 0)
                .collect()
        };

        if let Some(parent) = self.data_path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    tracing::warn!(
                        path = %parent.display(),
                        error = %err,
                        "创建击杀称号数据目录失败"
                    );
                    return false;
                }
            }
        }

        match serde_json::to_string_pretty(&snapshot) {
            Ok(json) => {
                let seq = KT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
                let file_name = self
                    .data_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("kill_titles.json");
                let tmp_path = self
                    .data_path
                    .with_file_name(format!("{file_name}.tmp.{}.{seq}", std::process::id()));

                let write_and_rename = (|| -> std::io::Result<()> {
                    let mut file = std::fs::File::create(&tmp_path)?;
                    file.write_all(json.as_bytes())?;
                    file.sync_all()?;
                    drop(file);
                    std::fs::rename(&tmp_path, &self.data_path)?;
                    Ok(())
                })();

                if let Err(err) = write_and_rename {
                    let _ = std::fs::remove_file(&tmp_path);
                    tracing::warn!(
                        path = %self.data_path.display(),
                        error = %err,
                        "保存 kill_titles.json 失败"
                    );
                    return false;
                }

                #[cfg(unix)]
                {
                    let parent_dir = self
                        .data_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| Path::new("."));
                    if let Ok(dir) = std::fs::File::open(parent_dir) {
                        if let Err(err) = dir.sync_all() {
                            tracing::debug!(
                                path = %parent_dir.display(),
                                error = %err,
                                "同步 kill_titles.json 父目录元数据失败"
                            );
                        }
                    }
                }
                true
            }
            Err(err) => {
                tracing::warn!(error = %err, "序列化击杀称号数据失败");
                false
            }
        }
    }

    fn load_player_into_cache(&self, uuid: Uuid) -> u64 {
        let _guard = self.update_lock.lock();
        let persisted_val = *self.persisted.read().get(&uuid).unwrap_or(&0);
        *self.online_cache.entry(uuid).or_insert(persisted_val)
    }

    fn drop_player_from_cache(&self, uuid: Uuid) {
        let _guard = self.update_lock.lock();
        if let Some((_, kills)) = self.online_cache.remove(&uuid) {
            let mut persisted = self.persisted.write();
            if kills == 0 {
                persisted.remove(&uuid);
            } else {
                persisted.insert(uuid, kills);
            }
        }
    }

    fn get_kills(&self, uuid: Uuid) -> u64 {
        if let Some(entry) = self.online_cache.get(&uuid) {
            return *entry;
        }
        *self.persisted.read().get(&uuid).unwrap_or(&0)
    }

    fn get_tier(&self, uuid: Uuid) -> KillTitleTier {
        KillTitleTier::from_kills(self.get_kills(uuid))
    }

    fn increment_kill(&self, uuid: Uuid) -> (u64, KillTitleTier, KillTitleTier) {
        let (new_kills, old_tier, new_tier) = {
            let _guard = self.update_lock.lock();
            let old_kills = self.get_kills(uuid);
            let old_tier = KillTitleTier::from_kills(old_kills);
            let new_kills = old_kills.saturating_add(1);
            let new_tier = KillTitleTier::from_kills(new_kills);

            if self.online_cache.contains_key(&uuid) {
                self.online_cache.insert(uuid, new_kills);
            }
            self.persisted.write().insert(uuid, new_kills);
            (new_kills, old_tier, new_tier)
        };
        // Mark dirty without blocking the main tick/event thread on synchronous disk I/O.
        // Milestone tier rank-ups promptly wake the background flusher while normal kills
        // coalesce onto the periodic background flush timer and `on_disable`.
        self.write_version.fetch_add(1, Ordering::AcqRel);
        self.dirty.store(true, Ordering::Release);
        if new_tier > old_tier {
            self.request_async_flush();
        }

        (new_kills, old_tier, new_tier)
    }
}

/// Persistent kill-count rank title plugin (`[新兵]`, `[悍将]`, `[精锐]`, `[战神]`).
pub struct KillTitlePlugin {
    state: Arc<KillTitleState>,
}

impl Drop for KillTitlePlugin {
    fn drop(&mut self) {
        self.state.stop_background_flusher_and_flush();
    }
}

impl Default for KillTitlePlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl KillTitlePlugin {
    /// Creates a [`KillTitlePlugin`] persisting to `data/kill_titles.json`.
    pub fn new() -> Self {
        Self::with_data_path(DEFAULT_DATA_PATH)
    }

    /// Creates a [`KillTitlePlugin`] persisting to a custom JSON path.
    pub fn with_data_path(path: impl Into<PathBuf>) -> Self {
        Self {
            state: Arc::new(KillTitleState::new(path.into())),
        }
    }

    /// Returns the path of the JSON file backing this plugin's kill counts.
    pub fn data_path(&self) -> &Path {
        &self.state.data_path
    }

    /// Returns the total recorded kills for `uuid`.
    pub fn get_kills(&self, uuid: Uuid) -> u64 {
        self.state.get_kills(uuid)
    }

    /// Returns the current [`KillTitleTier`] for `uuid`.
    pub fn get_tier(&self, uuid: Uuid) -> KillTitleTier {
        self.state.get_tier(uuid)
    }

    /// Returns `true` if there are kill-count updates waiting to be flushed to disk.
    pub fn is_dirty(&self) -> bool {
        self.state.is_dirty()
    }

    /// Deterministically flushes pending dirty kill counts to disk immediately.
    /// Returns `true` if a flush was written.
    pub fn flush_now(&self) -> bool {
        self.state.flush_if_dirty()
    }
}

impl Plugin for KillTitlePlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "rustmc-killtitle".to_string(),
            name: "击杀称号".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["RustMC Contributors".to_string()],
            description: "根据玩家累计击杀自动晋升聊天与列表称号（新兵/悍将/精锐/战神）"
                .to_string(),
            dependencies: Vec::new(),
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        self.state.load_from_disk();
        self.state.start_background_flusher();

        // Populate cache for any players already online when dynamically loaded
        for p in ctx.server.online_players() {
            self.state.load_player_into_cache(p.uuid);
        }
        resync_unsynced_players(ctx.server.as_ref(), &ctx.services, &self.state);

        // 0. Periodic debounced background disk flush (never blocks the tick thread)
        {
            let state = Arc::clone(&self.state);
            ctx.schedule_timer(
                DISK_FLUSH_INTERVAL_TICKS,
                DISK_FLUSH_INTERVAL_TICKS,
                move |_srv| {
                    if state.is_dirty() {
                        state.request_async_flush();
                    }
                },
            );
        }

        // 1. PlayerJoinEvent: cache kills & schedule 20-tick delayed team refresh
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<PlayerJoinEvent, _>(EventPriority::Normal, move |ev| {
                let uuid = ev.uuid;
                state.load_player_into_cache(uuid);
                state.clear_applied_for_player(uuid);

                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, 20, move |srv| {
                    sync_player_and_viewers(uuid, srv, &services_task, &state_task);
                });
            });
        }

        // 2. PlayerWorldChangeEvent & PlayerRespawnEvent:
        //    immediate sync when returning to a lobby world + 20-tick follow-up sync
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<PlayerWorldChangeEvent, _>(EventPriority::Normal, move |ev| {
                let uuid = ev.uuid;
                state.clear_applied_for_player(uuid);
                if is_lobby_world(&ev.to_world) {
                    sync_player_and_viewers(uuid, server.as_ref(), &services, &state);
                }
                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, 20, move |srv| {
                    sync_player_and_viewers(uuid, srv, &services_task, &state_task);
                });
            });
        }

        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<PlayerRespawnEvent, _>(EventPriority::Normal, move |ev| {
                let uuid = ev.uuid;
                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, 20, move |srv| {
                    refresh_player_team(uuid, srv, &services_task, &state_task);
                });
            });
        }

        // 3. BedwarsGameStartEvent, BedwarsReconnectEvent, BedwarsGameEndEvent & BedwarsArenaResetEvent:
        //    suppress/clear kt_* during active BedWars matches (Playing/Ending/Restarting) and restore post-match
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<BedwarsGameStartEvent, _>(EventPriority::Normal, move |ev| {
                let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
                    return;
                };
                let online = server.online_players();
                let arena_players: Vec<_> = online
                    .iter()
                    .filter(|p| {
                        bw_api.player_arena(p.uuid).as_deref() == Some(ev.arena_id.as_str())
                    })
                    .collect();
                if arena_players.is_empty() {
                    return;
                }
                for viewer in &online {
                    for target in &arena_players {
                        state.applied_teams.remove(&(viewer.uuid, target.uuid));
                        for team in KillTitleTier::ALL_TEAMS {
                            server.remove_tablist_team_entry(
                                viewer.uuid,
                                team,
                                &target.username,
                            );
                        }
                    }
                }
                for target in &arena_players {
                    state.clear_applied_for_player(target.uuid);
                }
            });
        }
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<BedwarsReconnectEvent, _>(EventPriority::Monitor, move |ev| {
                if ev.is_cancelled() {
                    return;
                }
                let Some(reconnected) = server.get_player(ev.player_uuid) else {
                    return;
                };
                state.clear_applied_for_player(ev.player_uuid);
                let online = server.online_players();
                for viewer in &online {
                    for team in KillTitleTier::ALL_TEAMS {
                        server.remove_tablist_team_entry(viewer.uuid, team, &reconnected.username);
                    }
                }
                if let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() {
                    for other in &online {
                        if other.uuid != ev.player_uuid
                            && bw_api.player_arena(other.uuid).as_deref()
                                == Some(ev.arena_id.as_str())
                        {
                            for team in KillTitleTier::ALL_TEAMS {
                                server.remove_tablist_team_entry(
                                    ev.player_uuid,
                                    team,
                                    &other.username,
                                );
                            }
                        }
                    }
                }
                // Guard against post-event rejoin failure leaving the player in lobby without kt_* teams
                let player_uuid = ev.player_uuid;
                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, RECONNECT_VERIFY_DELAY_TICKS, move |srv| {
                    if !is_in_active_bedwars_match(player_uuid, &services_task) {
                        sync_player_and_viewers(player_uuid, srv, &services_task, &state_task);
                    }
                });
            });
        }
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let scheduler = Arc::clone(&ctx.scheduler);
            let plugin_id = ctx.plugin_id.clone();

            ctx.register_listener::<BedwarsGameEndEvent, _>(EventPriority::Normal, move |_ev| {
                let state_task = Arc::clone(&state);
                let services_task = Arc::clone(&services);
                scheduler.run_later(&plugin_id, GAME_END_RESYNC_DELAY_TICKS, move |srv| {
                    resync_unsynced_players(srv, &services_task, &state_task);
                });
            });
        }
        {
            let state = Arc::clone(&self.state);
            let services = Arc::clone(&ctx.services);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<BedwarsArenaResetEvent, _>(EventPriority::Monitor, move |_ev| {
                resync_unsynced_players(server.as_ref(), &services, &state);
            });
        }

        // 4. PlayerQuitEvent: clean up kt_* teams across remaining viewers & drop cache entry
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<PlayerQuitEvent, _>(EventPriority::Normal, move |ev| {
                state.drop_player_from_cache(ev.uuid);
                state.clear_applied_for_player(ev.uuid);
                for viewer in server.online_players() {
                    if viewer.uuid != ev.uuid {
                        for team in KillTitleTier::ALL_TEAMS {
                            server.remove_tablist_team_entry(viewer.uuid, team, &ev.username);
                        }
                    }
                }
            });
        }

        // 5. PlayerChatEvent: prepend tier prefix if not cancelled & not already prefixed
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);

            ctx.register_listener::<PlayerChatEvent, _>(EventPriority::High, move |ev| {
                if ev.is_cancelled() {
                    return;
                }
                let tier = state.get_tier(ev.uuid);
                let prefix = tier.localized_prefix(server.language());
                match ev.formatted.take() {
                    Some(existing) => {
                        let plain = existing.to_plain_text();
                        if has_killtitle_prefix(&plain, &ev.username, &ev.message) {
                            ev.formatted = Some(existing);
                        } else {
                            // Attach both prefix and existing component to an unstyled root so
                            // tier color/bold formatting never bleeds into `existing`.
                            ev.formatted = Some(
                                ChatComponent::text("")
                                    .extra(ChatComponent::from_legacy_str(&format!("{prefix} ")))
                                    .extra(existing),
                            );
                        }
                    }
                    None => {
                        ev.formatted = Some(
                            ChatComponent::text("")
                                .extra(ChatComponent::from_legacy_str(&format!("{prefix} ")))
                                .extra(
                                    ChatComponent::text(format!("{}: ", ev.username))
                                        .color(ChatColor::White),
                                )
                                .extra(ChatComponent::text(&ev.message).color(ChatColor::Gray)),
                        );
                    }
                }
            });
        }

        // 6. BedwarsPlayerKillEvent: primary kill attribution inside BedWars arenas
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);

            ctx.register_listener::<BedwarsPlayerKillEvent, _>(EventPriority::Monitor, move |ev| {
                let Some(killer_uuid) = ev.killer_uuid else {
                    return;
                };
                if killer_uuid == ev.victim_uuid {
                    return;
                }
                handle_recorded_kill(
                    killer_uuid,
                    ev.killer_name.as_deref(),
                    server.as_ref(),
                    &services,
                    &state,
                );
            });
        }

        // 7. PlayerDeathEvent: non-BedWars kill attribution (deduplicated against BedwarsApi)
        {
            let state = Arc::clone(&self.state);
            let server = Arc::clone(&ctx.server);
            let services = Arc::clone(&ctx.services);

            ctx.register_listener::<PlayerDeathEvent, _>(EventPriority::Monitor, move |ev| {
                let Some(killer_uuid) = ev.killer else {
                    return;
                };
                if killer_uuid == ev.uuid {
                    return;
                }
                if let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() {
                    if bw_api.player_arena(killer_uuid).is_some()
                        || bw_api.player_arena(ev.uuid).is_some()
                    {
                        return;
                    }
                }
                handle_recorded_kill(killer_uuid, None, server.as_ref(), &services, &state);
            });
        }

        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        self.state.stop_background_flusher_and_flush();
        self.state.online_cache.clear();
        self.state.applied_teams.clear();
        self.state.fully_synced.clear();
        Ok(())
    }
}

fn handle_recorded_kill(
    killer_uuid: Uuid,
    fallback_name: Option<&str>,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let (new_kills, old_tier, new_tier) = state.increment_kill(killer_uuid);
    if new_tier > old_tier {
        refresh_player_team(killer_uuid, server, services, state);
        let online = server.get_player(killer_uuid);
        let killer_name = online
            .as_ref()
            .map(|p| p.username.clone())
            .or_else(|| fallback_name.map(str::to_string))
            .unwrap_or_else(|| killer_uuid.to_string());
        let loc = online.as_ref().map(|p| p.location).unwrap_or_default();

        let lang = server.language();
        let rank_up_msg = if lang.is_en() {
            format!(
                "§6§l[RANK UP] §fCongratulations §e{killer_name} §fon reaching §a{new_kills} §fkills and unlocking {}§f!",
                new_tier.localized_display_name(lang)
            )
        } else {
            format!(
                "§6§l[升级] §f祝贺玩家 §e{killer_name} §f总击杀达到 §a{new_kills}§f，自动晋升为 {}§f！",
                new_tier.display_name()
            )
        };
        server.broadcast(ChatComponent::from_legacy_str(&rank_up_msg));
        server.play_sound(killer_uuid, "random.levelup", loc, 1.0, 1.0);
    }
}

fn has_killtitle_prefix(plain: &str, username: &str, message: &str) -> bool {
    let (header, stripped_message) = if !message.is_empty() {
        match plain.rfind(message) {
            Some(msg_idx) => (&plain[..msg_idx], true),
            None => (plain, false),
        }
    } else {
        (plain, false)
    };

    let prefix_region = if !username.is_empty() {
        let user_pos = if stripped_message {
            header.rfind(username)
        } else {
            header.find(username)
        };
        if let Some(idx) = user_pos {
            &header[..idx]
        } else if let Some((before_colon, _)) = header.split_once(": ") {
            before_colon
        } else {
            header.trim_start()
        }
    } else if let Some((before_colon, _)) = header.split_once(": ") {
        before_colon
    } else {
        header.trim_start()
    };

    [
        KillTitleTier::Newbie,
        KillTitleTier::Warrior,
        KillTitleTier::Elite,
        KillTitleTier::God,
    ]
    .iter()
    .any(|t| prefix_region.contains(t.plain_tag()) || prefix_region.contains(t.plain_tag_en()))
}

fn is_lobby_world(world: &str) -> bool {
    let lower = world.to_ascii_lowercase();
    lower == "bw_lobby" || lower.contains("lobby") || lower == "hub" || lower == "world"
}

fn is_in_active_bedwars_match(uuid: Uuid, services: &ServiceRegistry) -> bool {
    let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
        return false;
    };
    let Some(arena_id) = bw_api.player_arena(uuid) else {
        return false;
    };
    bw_api.get_arena(&arena_id).is_some_and(|snap| {
        matches!(
            snap.state,
            ArenaState::Playing | ArenaState::Ending | ArenaState::Restarting
        )
    })
}

fn apply_team_for_pair(
    viewer_uuid: Uuid,
    target_uuid: Uuid,
    target_username: &str,
    tier: KillTitleTier,
    prefix: &str,
    server: &dyn ServerHandle,
    state: &KillTitleState,
) {
    let prev = state
        .applied_teams
        .get(&(viewer_uuid, target_uuid))
        .map(|entry| *entry);
    if prev == Some(tier) {
        return;
    }
    if let Some(old_tier) = prev {
        server.remove_tablist_team_entry(viewer_uuid, old_tier.team_name(), target_username);
    } else {
        for old_team in KillTitleTier::ALL_TEAMS {
            if old_team != tier.team_name() {
                server.remove_tablist_team_entry(viewer_uuid, old_team, target_username);
            }
        }
    }
    server.set_tablist_team(
        viewer_uuid,
        tier.team_name(),
        target_username,
        prefix,
        "",
        tier.color_id(),
    );
    state.applied_teams.insert((viewer_uuid, target_uuid), tier);
}

fn resync_unsynced_players(
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let online = server.online_players();
    if online.is_empty() {
        return;
    }

    let mut unsuppressed = Vec::with_capacity(online.len());
    let mut needs_sync = Vec::new();
    for player in &online {
        if is_in_active_bedwars_match(player.uuid, services) {
            state.fully_synced.remove(&player.uuid);
            continue;
        }
        let tier = state.get_tier(player.uuid);
        let already_synced = state
            .fully_synced
            .get(&player.uuid)
            .is_some_and(|entry| *entry == tier);
        let idx = unsuppressed.len();
        unsuppressed.push((player, tier));
        if !already_synced {
            needs_sync.push(idx);
        }
    }

    if needs_sync.is_empty() {
        return;
    }

    let lang = server.language();
    for &target_idx in &needs_sync {
        let (target, tier) = unsuppressed[target_idx];
        let prefix = format!("{} ", tier.localized_prefix(lang));
        for &(viewer, _) in &unsuppressed {
            apply_team_for_pair(
                viewer.uuid,
                target.uuid,
                &target.username,
                tier,
                &prefix,
                server,
                state,
            );
        }
    }

    for &(other, other_tier) in &unsuppressed {
        let prefix = format!("{} ", other_tier.localized_prefix(lang));
        for &viewer_idx in &needs_sync {
            let (viewer, _) = unsuppressed[viewer_idx];
            apply_team_for_pair(
                viewer.uuid,
                other.uuid,
                &other.username,
                other_tier,
                &prefix,
                server,
                state,
            );
        }
    }

    for &idx in &needs_sync {
        let (player, tier) = unsuppressed[idx];
        state.fully_synced.insert(player.uuid, tier);
    }
}

fn sync_player_and_viewers(
    uuid: Uuid,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    if is_in_active_bedwars_match(uuid, services) {
        state.fully_synced.remove(&uuid);
        return;
    }
    let Some(target) = server.get_player(uuid) else {
        return;
    };
    let lang = server.language();
    let online = server.online_players();
    let tier = state.get_tier(uuid);
    let prefix = format!("{} ", tier.localized_prefix(lang));

    for other in &online {
        if is_in_active_bedwars_match(other.uuid, services) {
            continue;
        }
        apply_team_for_pair(
            other.uuid,
            uuid,
            &target.username,
            tier,
            &prefix,
            server,
            state,
        );
        if other.uuid != uuid {
            let other_tier = state.get_tier(other.uuid);
            let other_prefix = format!("{} ", other_tier.localized_prefix(lang));
            apply_team_for_pair(
                uuid,
                other.uuid,
                &other.username,
                other_tier,
                &other_prefix,
                server,
                state,
            );
        }
    }
    state.fully_synced.insert(uuid, tier);
}

fn refresh_player_team(
    target_uuid: Uuid,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    let Some(target) = server.get_player(target_uuid) else {
        return;
    };
    if is_in_active_bedwars_match(target_uuid, services) {
        state.fully_synced.remove(&target_uuid);
        return;
    }
    let tier = state.get_tier(target_uuid);
    let prefix = format!("{} ", tier.localized_prefix(server.language()));

    for viewer in server.online_players() {
        if is_in_active_bedwars_match(viewer.uuid, services) {
            continue;
        }
        apply_team_for_pair(
            viewer.uuid,
            target_uuid,
            &target.username,
            tier,
            &prefix,
            server,
            state,
        );
    }
    if let Some(mut entry) = state.fully_synced.get_mut(&target_uuid) {
        *entry = tier;
    }
}

#[cfg(test)]
fn refresh_player_team_for_viewer(
    target_uuid: Uuid,
    target_username: &str,
    viewer_uuid: Uuid,
    server: &dyn ServerHandle,
    services: &ServiceRegistry,
    state: &KillTitleState,
) {
    if is_in_active_bedwars_match(target_uuid, services)
        || is_in_active_bedwars_match(viewer_uuid, services)
    {
        return;
    }
    let tier = state.get_tier(target_uuid);
    let prefix = format!("{} ", tier.prefix());
    apply_team_for_pair(
        viewer_uuid,
        target_uuid,
        target_username,
        tier,
        &prefix,
        server,
        state,
    );
}

declare_plugin!(KillTitlePlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use rustmc_bedwars_api::{
        ArenaConfig, ArenaId, ArenaSnapshot, ArenaState, BedwarsMode, BedwarsPlayerStats,
        CosmeticHook, CustomTrapHandler, GamePhase, KillCause, LeaderboardEntry,
        LeaderboardMetric, PartyHook, PlaceholderProvider, ScoreboardProvider,
        ShopCategoryProvider, ShopItemDef, SpecialItemHandler, StatsStorageBackend, TeamColor,
        TeamUpgradeHandler,
    };
    use rustmc_plugin::testing::MockServerHandle;
    use rustmc_plugin::{DamageCause, PlayerSnapshot, PluginManager};
    use rustmc_types::{EntityId, Location};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    struct MockBedwarsApi {
        in_arena: RwLock<HashMap<Uuid, (ArenaId, ArenaState)>>,
    }

    impl MockBedwarsApi {
        fn new() -> Self {
            Self {
                in_arena: RwLock::new(HashMap::new()),
            }
        }

        fn set_player_arena(&self, uuid: Uuid, arena: &str, state: ArenaState) {
            self.in_arena
                .write()
                .insert(uuid, (arena.to_string(), state));
        }

        fn clear_player(&self, uuid: Uuid) {
            self.in_arena.write().remove(&uuid);
        }
    }

    impl BedwarsApi for MockBedwarsApi {
        fn join_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn join_mode(&self, _: Uuid, _: BedwarsMode) -> anyhow::Result<ArenaId> {
            Ok("a".into())
        }
        fn quick_join(&self, _: Uuid) -> anyhow::Result<ArenaId> {
            Ok("a".into())
        }
        fn leave_arena(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn rejoin_arena(&self, _: Uuid) -> anyhow::Result<ArenaId> {
            Ok("a".into())
        }
        fn spectate_arena(&self, _: Uuid, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_start(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn force_stop(&self, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn arenas(&self) -> Vec<ArenaSnapshot> {
            Vec::new()
        }
        fn get_arena(&self, arena_id: &str) -> Option<ArenaSnapshot> {
            let state = self
                .in_arena
                .read()
                .values()
                .find(|(id, _)| id == arena_id)
                .map(|(_, st)| *st)?;
            Some(ArenaSnapshot {
                id: arena_id.to_string(),
                display_name: arena_id.to_string(),
                mode: BedwarsMode::Solo,
                state,
                phase: GamePhase::Initial,
                phase_remaining_secs: 0,
                countdown_secs: None,
                player_count: 1,
                max_players: 8,
                spectator_count: 0,
                teams: Vec::new(),
            })
        }
        fn online_in_mode(&self, _: BedwarsMode) -> usize {
            0
        }
        fn total_playing(&self) -> usize {
            0
        }
        fn player_arena(&self, player_uuid: Uuid) -> Option<ArenaId> {
            self.in_arena
                .read()
                .get(&player_uuid)
                .map(|(id, _)| id.clone())
        }
        fn player_team(&self, _: Uuid) -> Option<TeamColor> {
            None
        }
        fn get_stats(&self, _: Uuid) -> Option<BedwarsPlayerStats> {
            None
        }
        fn top_leaderboard(&self, _: LeaderboardMetric, _: usize) -> Vec<LeaderboardEntry> {
            Vec::new()
        }
        fn open_item_shop(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_upgrades_shop(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn open_quick_buy_editor(&self, _: Uuid) -> anyhow::Result<()> {
            Ok(())
        }
        fn register_shop_item(&self, _: ShopItemDef) {}
        fn register_shop_category(&self, _: Arc<dyn ShopCategoryProvider>) {}
        fn register_team_upgrade(&self, _: Arc<dyn TeamUpgradeHandler>) {}
        fn register_trap_handler(&self, _: Arc<dyn CustomTrapHandler>) {}
        fn register_special_item_handler(&self, _: Arc<dyn SpecialItemHandler>) {}
        fn register_cosmetic_hook(&self, _: Arc<dyn CosmeticHook>) {}
        fn register_scoreboard_provider(&self, _: Arc<dyn ScoreboardProvider>) {}
        fn register_placeholder_provider(&self, _: Arc<dyn PlaceholderProvider>) {}
        fn set_party_hook(&self, _: Arc<dyn PartyHook>) {}
        fn set_stats_storage(&self, _: Arc<dyn StatsStorageBackend>) {}
        fn register_arena(&self, _: ArenaConfig) -> anyhow::Result<()> {
            Ok(())
        }
        fn reload_arenas(&self) -> anyhow::Result<usize> {
            Ok(0)
        }
    }

    fn sock() -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565)
    }

    #[test]
    fn tier_thresholds() {
        assert_eq!(KillTitleTier::from_kills(0), KillTitleTier::Newbie);
        assert_eq!(KillTitleTier::from_kills(99), KillTitleTier::Newbie);
        assert_eq!(KillTitleTier::from_kills(100), KillTitleTier::Warrior);
        assert_eq!(KillTitleTier::from_kills(499), KillTitleTier::Warrior);
        assert_eq!(KillTitleTier::from_kills(500), KillTitleTier::Elite);
        assert_eq!(KillTitleTier::from_kills(1999), KillTitleTier::Elite);
        assert_eq!(KillTitleTier::from_kills(2000), KillTitleTier::God);

        assert_eq!(KillTitleTier::Newbie.team_name(), "kt_04_newbie");
        assert_eq!(KillTitleTier::Warrior.team_name(), "kt_03_warrior");
        assert_eq!(KillTitleTier::Elite.team_name(), "kt_02_elite");
        assert_eq!(KillTitleTier::God.team_name(), "kt_01_god");
    }

    #[test]
    fn elite_and_god_rankups() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("elite_god.json");
        let p_elite = Uuid::new_v4();
        let p_god = Uuid::new_v4();
        let victim = Uuid::new_v4();
        std::fs::write(
            &data_path,
            format!(r#"{{"{p_elite}": 499, "{p_god}": 1999}}"#),
        )
        .unwrap();

        let server = Arc::new(MockServerHandle::new());
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p_elite,
            "Ace",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            p_god,
            "Legend",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(p_elite),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(p_god),
            cause: DamageCause::Projectile,
            death_message: None,
            keep_inventory: false,
        });

        let broadcasts = server.broadcasts();
        assert_eq!(broadcasts.len(), 2);
        assert!(broadcasts[0].to_plain_text().contains("[精锐]"));
        assert!(broadcasts[1].to_plain_text().contains("[战神]"));

        assert!(server
            .tablist_teams()
            .iter()
            .any(|(_, team, target, ..)| target == "Ace" && team == "kt_02_elite"));
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(_, team, target, ..)| target == "Legend" && team == "kt_01_god"));

        manager.disable_all();
    }

    #[test]
    fn kills_dedup_rankup_chat_teams_and_json_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");

        let killer = Uuid::new_v4();
        let victim = Uuid::new_v4();
        let viewer = Uuid::new_v4();

        // Pre-seed 99 kills for killer so next kill ranks up to Warrior (100)
        std::fs::write(&data_path, format!(r#"{{"{killer}": 99}}"#)).unwrap();

        let server = Arc::new(MockServerHandle::new());
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            killer,
            "Killer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            victim,
            "Victim",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            viewer,
            "Viewer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());

        let mut manager = PluginManager::new();
        let bw_service: Arc<dyn BedwarsApi> = Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>;
        manager.services().register(bw_service);

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Pre-existing online players were synced on enable; clear and verify Join's 20-tick delay
        assert!(!server.tablist_teams().is_empty());
        server.clear_recorded();

        // Join fires 20-tick delayed refresh
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: killer,
            username: "Killer".to_string(),
            join_message: None,
        });
        assert!(server.tablist_teams().is_empty());
        manager.scheduler().tick(19, server.as_ref());
        assert!(server.tablist_teams().is_empty());
        manager.scheduler().tick(20, server.as_ref());
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(_, team, target, ..)| target == "Killer" && team == "kt_04_newbie"));

        // Chat before rank-up -> [新兵]
        let mut chat1 = PlayerChatEvent {
            uuid: killer,
            username: "Killer".to_string(),
            message: "hi".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat1);
        assert_eq!(
            chat1.formatted.as_ref().unwrap().to_plain_text(),
            "[新兵] Killer: hi"
        );

        // Self-kill is ignored
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: killer,
            killer: Some(killer),
            cause: DamageCause::Void,
            death_message: None,
            keep_inventory: false,
        });

        // BedWars kill deduplication: while inside BedWars Playing arena, PlayerDeathEvent is ignored
        // and only BedwarsPlayerKillEvent increments once!
        bw_mock.set_player_arena(killer, "lighthouse", ArenaState::Playing);
        server.clear_recorded();

        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(killer),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });
        manager.events().fire(&mut BedwarsPlayerKillEvent {
            arena_id: "lighthouse".to_string(),
            victim_uuid: victim,
            victim_name: "Victim".to_string(),
            victim_team: TeamColor::Blue,
            killer_uuid: Some(killer),
            killer_name: Some("Killer".to_string()),
            killer_team: Some(TeamColor::Red),
            cause: KillCause::Melee,
            is_final_kill: false,
        });

        // Total kills must be 100 (99 + 1, not 101!) -> Warrior rank-up broadcast + sound,
        // while kt_* tablist updates remain suppressed while inside an active Playing BedWars arena.
        assert_eq!(server.broadcasts().len(), 1);
        let upgrade_msg = server.broadcasts()[0].to_plain_text();
        assert!(upgrade_msg.contains("[升级]"));
        assert!(upgrade_msg.contains("100"));
        assert!(upgrade_msg.contains("[悍将]"));

        assert!(server
            .sounds()
            .iter()
            .any(|s| s.uuid == Some(killer) && s.sound == "random.levelup"));
        assert!(server.tablist_teams().is_empty());

        // Chat with pre-formatted prefix avoids double prefixing on repeated runs
        let mut chat2 = PlayerChatEvent {
            uuid: killer,
            username: "Killer".to_string(),
            message: "gg".to_string(),
            formatted: Some(ChatComponent::text("[红队] Killer: gg")),
            cancelled: false,
        };
        manager.events().fire(&mut chat2);
        assert_eq!(
            chat2.formatted.as_ref().unwrap().to_plain_text(),
            "[悍将] [红队] Killer: gg"
        );

        // Chat without pre-formatted component must treat legacy § codes inside message literally
        let mut chat_raw_legacy = PlayerChatEvent {
            uuid: killer,
            username: "Killer".to_string(),
            message: "§chello".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat_raw_legacy);
        let comp = chat_raw_legacy.formatted.as_ref().unwrap();
        assert_eq!(comp.to_plain_text(), "[悍将] Killer: §chello");
        assert_eq!(comp.extra.last().unwrap().color, Some(ChatColor::Gray));

        // BedwarsGameStartEvent cleans up kt_* team entries across viewers; Respawn/Ending keep them suppressed
        bw_mock.set_player_arena(killer, "lighthouse", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "lighthouse".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red, TeamColor::Blue],
            player_count: 2,
        });
        assert!(server
            .tablist_team_removals()
            .iter()
            .any(|(v, team, target)| *v == viewer && team == "kt_04_newbie" && target == "Killer"));
        manager.events().fire(&mut PlayerRespawnEvent {
            uuid: killer,
            respawn_world: "arena_lighthouse".to_string(),
            respawn_location: Location::default(),
        });
        manager.scheduler().tick(40, server.as_ref());
        assert!(
            server.tablist_teams().is_empty(),
            "must not overwrite active BedWars Playing team"
        );

        bw_mock.set_player_arena(killer, "lighthouse", ArenaState::Ending);
        manager.events().fire(&mut BedwarsGameEndEvent {
            arena_id: "lighthouse".to_string(),
            winning_team: Some(TeamColor::Red),
            winners: vec![killer],
            duration_secs: 120,
        });
        // BedwarsGameEndEvent schedules resync after 120 ticks (6s, after 5s Ending phase),
        // so at +20 ticks (tick 60) it must NOT have fired yet.
        manager.scheduler().tick(60, server.as_ref());
        assert!(
            !server
                .tablist_teams()
                .iter()
                .any(|(_, _, target, ..)| target == "Killer"),
            "BedwarsGameEndEvent resync must wait 120 ticks (not 20 ticks)"
        );

        // Leaving arena + BedwarsArenaResetEvent/PlayerWorldChangeEvent restores kt_* tag and syncs lobby viewers
        bw_mock.clear_player(killer);
        bw_mock.clear_player(victim);
        manager.events().fire(&mut BedwarsArenaResetEvent {
            arena_id: "lighthouse".to_string(),
            restored_blocks: 0,
        });
        assert!(server
            .tablist_team_removals()
            .iter()
            .any(|(v, team, target)| *v == viewer && team == "kt_04_newbie" && target == "Killer"));
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(v, team, target, ..)| *v == viewer && target == "Killer" && team == "kt_03_warrior"));

        server.clear_recorded();
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: killer,
            from_world: "arena_lighthouse".to_string(),
            to_world: "bw_lobby".to_string(),
        });
        // Returning to bw_lobby syncs KillTitle tablist IMMEDIATELY (0-tick delay)
        assert!(server
            .tablist_teams()
            .iter()
            .any(|(v, team, target, ..)| *v == killer && target == "Viewer" && team == "kt_04_newbie"));
        manager.scheduler().tick(80, server.as_ref());

        // Non-BedWars PlayerDeathEvent increments when not in any arena (100 -> 101)
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(killer),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });

        // PlayerQuitEvent cleans up kt_* teams across viewers
        server.clear_recorded();
        manager.events().fire(&mut PlayerQuitEvent {
            uuid: killer,
            username: "Killer".to_string(),
            quit_message: None,
        });
        assert_eq!(
            server
                .tablist_team_removals()
                .iter()
                .filter(|(v, _, target)| *v == viewer && target == "Killer")
                .count(),
            4
        );

        manager.disable_all();

        // Reload fresh plugin from persisted JSON and verify 101 kills survived
        let reloaded = KillTitlePlugin::with_data_path(&data_path);
        reloaded.state.load_from_disk();
        assert_eq!(reloaded.get_kills(killer), 101);
        assert_eq!(reloaded.get_tier(killer), KillTitleTier::Warrior);
    }

    fn find_cdylib_path() -> PathBuf {
        let lib_name = format!(
            "{}rustmc_killtitle.{}",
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
            .args(["build", "--lib", "-p", "rustmc-killtitle"])
            .status()
            .expect("failed to build cdylib");
        assert!(status.success(), "cargo build --lib failed");

        locate().unwrap_or_else(|| panic!("could not locate compiled cdylib {lib_name}"))
    }

    #[test]
    fn dynamic_cdylib_loading_and_execution() {
        let cdylib_path = find_cdylib_path();
        let dir = tempfile::tempdir().unwrap();
        let server = Arc::new(MockServerHandle::new());
        let p = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "Hero",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        let meta = manager.load_dynamic_file(&cdylib_path).unwrap();
        assert_eq!(meta.id, "rustmc-killtitle");
        assert_eq!(meta.api_version, PLUGIN_API_VERSION);

        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let mut chat = PlayerChatEvent {
            uuid: p,
            username: "Hero".to_string(),
            message: "test".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        assert_eq!(
            chat.formatted.as_ref().unwrap().to_plain_text(),
            "[新兵] Hero: test"
        );

        manager.disable_all();
        assert_eq!(manager.events().total_listeners(), 0);
    }

    #[test]
    fn audit_fixes_corrupt_backup_chat_prefix_and_viewer_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");
        std::fs::write(&data_path, "{corrupt json").unwrap();

        let server = Arc::new(MockServerHandle::new());
        let p1 = Uuid::new_v4();
        let viewer_in_match = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p1,
            "LobbyPlayer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            viewer_in_match,
            "MatchViewer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        bw_mock.set_player_arena(viewer_in_match, "lighthouse", ArenaState::Playing);

        let mut manager = PluginManager::new();
        let bw_dyn: Arc<dyn BedwarsApi> = Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>;
        manager.services().register(bw_dyn);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // KT-02: corrupt JSON backed up rather than silently wiped
        assert!(std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains(".corrupt.")));

        // KT-01: Active Playing match viewer must NOT receive kt_* updates for lobby player
        assert!(server
            .tablist_teams()
            .iter()
            .all(|(v, ..)| *v != viewer_in_match));

        // KT-03: message body containing "[战神]" still gets sender's [新兵] prefix; cancelled chat skipped
        let mut chat = PlayerChatEvent {
            uuid: p1,
            username: "LobbyPlayer".to_string(),
            message: "nice [战神]".to_string(),
            formatted: Some(ChatComponent::text("LobbyPlayer: nice [战神]")),
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        assert!(chat
            .formatted
            .as_ref()
            .unwrap()
            .to_plain_text()
            .starts_with("[新兵] "));

        let mut cancelled_chat = PlayerChatEvent {
            uuid: p1,
            username: "LobbyPlayer".to_string(),
            message: "team secret".to_string(),
            formatted: None,
            cancelled: true,
        };
        manager.events().fire(&mut cancelled_chat);
        assert!(cancelled_chat.formatted.is_none());

        manager.disable_all();
    }

    #[test]
    fn active_match_states_suppress_killtitle_while_waiting_and_starting_do_not() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("states.json");
        let server = Arc::new(MockServerHandle::new());
        let p = Uuid::new_v4();
        let viewer = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "WaitingHero",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            viewer,
            "Viewer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        for non_active in [ArenaState::Waiting, ArenaState::Starting, ArenaState::Disabled] {
            let state = KillTitleState::new(data_path.clone());
            bw_mock.set_player_arena(p, "lighthouse", non_active);
            assert!(
                !is_in_active_bedwars_match(p, manager.services()),
                "state {non_active:?} must NOT suppress KillTitle"
            );
            server.clear_recorded();
            refresh_player_team(p, server.as_ref(), manager.services(), &state);
            assert!(
                server
                    .tablist_teams()
                    .iter()
                    .any(|(v, team, target, ..)| *v == viewer
                        && target == "WaitingHero"
                        && team == "kt_04_newbie"),
                "expected KillTitle tablist team in {non_active:?}"
            );
        }

        // Active match states (Playing, Ending celebration, Restarting) MUST suppress KillTitle
        // so BedWars bw_* team tags remain intact through the 5s victory celebration.
        let state = KillTitleState::new(data_path);
        for active in [ArenaState::Playing, ArenaState::Ending, ArenaState::Restarting] {
            bw_mock.set_player_arena(p, "lighthouse", active);
            assert!(
                is_in_active_bedwars_match(p, manager.services()),
                "state {active:?} MUST suppress KillTitle"
            );
            server.clear_recorded();
            refresh_player_team(p, server.as_ref(), manager.services(), &state);
            assert!(
                server.tablist_teams().is_empty(),
                "{active:?} must suppress KillTitle tablist teams"
            );
        }

        manager.disable_all();
    }

    #[test]
    fn game_end_resyncs_at_120_ticks_and_world_change_to_lobby_syncs_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("end_sync.json");
        let server = Arc::new(MockServerHandle::new());
        let p = Uuid::new_v4();
        let lobby_viewer = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "Winner",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby_viewer,
            "LobbyPeer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        bw_mock.set_player_arena(p, "lighthouse", ArenaState::Ending);

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameEndEvent {
            arena_id: "lighthouse".to_string(),
            winning_team: Some(TeamColor::Red),
            winners: vec![p],
            duration_secs: 180,
        });

        // Must NOT fire before 120 ticks
        manager.scheduler().tick(119, server.as_ref());
        assert!(
            server.tablist_teams().is_empty(),
            "expected no BedwarsGameEndEvent resync before tick 120"
        );

        // After the 5s Ending celebration concludes, player leaves arena before tick 120;
        // at tick 120, resync fires and restores Winner's KillTitle tablist tag
        bw_mock.clear_player(p);
        manager.scheduler().tick(120, server.as_ref());
        assert!(server.tablist_teams().iter().any(|(v, team, target, ..)| {
            *v == lobby_viewer && target == "Winner" && team == "kt_04_newbie"
        }));

        // Also test immediate lobby return via PlayerWorldChangeEvent (0 ticks!)
        server.clear_recorded();
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: p,
            from_world: "arena_lighthouse".to_string(),
            to_world: "bw_lobby".to_string(),
        });
        assert!(
            server.tablist_teams().iter().any(|(v, team, target, ..)| {
                *v == lobby_viewer && target == "Winner" && team == "kt_04_newbie"
            }),
            "returning to bw_lobby must immediately assign Winner's kt_* team"
        );
        assert!(
            server.tablist_teams().iter().any(|(v, team, target, ..)| {
                *v == p && target == "LobbyPeer" && team == "kt_04_newbie"
            }),
            "returning to bw_lobby must immediately sync LobbyPeer's kt_* team for Winner"
        );

        manager.disable_all();
    }

    #[test]
    fn bedwars_reconnect_yields_kt_teams_and_respects_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("reconnect.json");
        let server = Arc::new(MockServerHandle::new());
        let rejoiner = Uuid::new_v4();
        let teammate = Uuid::new_v4();
        let lobby_peer = Uuid::new_v4();

        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            rejoiner,
            "Rejoiner",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            teammate,
            "Teammate",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            lobby_peer,
            "LobbyPeer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        bw_mock.set_player_arena(teammate, "lighthouse", ArenaState::Playing);

        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Cancelled BedwarsReconnectEvent must NOT strip kt_* teams
        server.clear_recorded();
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: true,
        });
        assert!(server.tablist_team_removals().is_empty());

        // Uncancelled BedwarsReconnectEvent immediately yields all 4 kt_* teams cleanly to BedWars
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: false,
        });
        let removals = server.tablist_team_removals();
        for expected_viewer in [rejoiner, teammate, lobby_peer] {
            assert_eq!(
                removals
                    .iter()
                    .filter(|(v, _, target)| *v == expected_viewer && target == "Rejoiner")
                    .count(),
                4,
                "expected all 4 kt_* teams removed for Rejoiner on viewer {expected_viewer}"
            );
        }
        assert_eq!(
            removals
                .iter()
                .filter(|(v, _, target)| *v == rejoiner && target == "Teammate")
                .count(),
            4,
            "expected stale kt_* teams for arena Teammate cleared on Rejoiner's client"
        );

        manager.disable_all();
    }

    #[test]
    fn async_debounced_disk_flush_coalesces_kills_and_flushes_on_timer_and_disable() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("debounced.json");
        let server = Arc::new(MockServerHandle::new());
        let killer = Uuid::new_v4();
        let victim = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            killer,
            "SpeedRunner",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Record 5 normal kills -> marked dirty, NO synchronous disk write on the event thread
        for _ in 0..5 {
            manager.events().fire(&mut PlayerDeathEvent {
                uuid: victim,
                killer: Some(killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            });
        }
        assert_eq!(state.get_kills(killer), 5);
        assert!(state.is_dirty());
        assert!(
            !data_path.exists(),
            "normal kills must not block the event thread with synchronous std::fs::write"
        );

        // Periodic timer at DISK_FLUSH_INTERVAL_TICKS triggers background async flush
        manager
            .scheduler()
            .tick(DISK_FLUSH_INTERVAL_TICKS, server.as_ref());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while state.is_dirty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!state.is_dirty(), "periodic background flush should clear dirty flag");
        let raw = std::fs::read_to_string(&data_path).expect("persisted JSON after timer flush");
        assert!(raw.contains(&killer.to_string()) && raw.contains(": 5"));

        // Additional kills before disable -> flushed cleanly on on_disable
        for _ in 0..3 {
            manager.events().fire(&mut PlayerDeathEvent {
                uuid: victim,
                killer: Some(killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            });
        }
        assert!(state.is_dirty());
        manager.disable_all();
        assert!(!state.is_dirty());

        let reloaded = KillTitlePlugin::with_data_path(&data_path);
        reloaded.state.load_from_disk();
        assert_eq!(reloaded.get_kills(killer), 8);
    }

    #[test]
    fn rankup_burst_wakes_background_flusher_and_flush_now_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("burst_rankup.json");
        let server = Arc::new(MockServerHandle::new());
        let killer = Uuid::new_v4();
        let victim = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            killer,
            "BurstHero",
            Location::default(),
            sock(),
        ));

        let mut manager = PluginManager::new();
        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Kills 1..99 coalesce in memory without touching disk
        for _ in 0..99 {
            manager.events().fire(&mut PlayerDeathEvent {
                uuid: victim,
                killer: Some(killer),
                cause: DamageCause::Melee,
                death_message: None,
                keep_inventory: false,
            });
        }
        assert!(state.is_dirty());
        assert!(!data_path.exists());

        // Kill 100 ranks up to Warrior and wakes the background writer immediately (off main thread)
        manager.events().fire(&mut PlayerDeathEvent {
            uuid: victim,
            killer: Some(killer),
            cause: DamageCause::Melee,
            death_message: None,
            keep_inventory: false,
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while state.is_dirty() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!state.is_dirty());
        let json_raw = std::fs::read_to_string(&data_path).expect("rankup flushed JSON");
        assert!(json_raw.contains(&killer.to_string()) && json_raw.contains("100"));

        // Deterministic flush_now helper on a standalone plugin instance
        let det_path = dir.path().join("deterministic.json");
        let det = KillTitlePlugin::with_data_path(&det_path);
        assert!(!det.is_dirty());
        assert!(!det.flush_now());
        det.state.increment_kill(killer);
        assert!(det.is_dirty());
        assert!(det.flush_now());
        assert!(!det.is_dirty());
        assert!(std::fs::read_to_string(&det_path).unwrap().contains(": 1"));

        manager.disable_all();
    }

    #[test]
    fn invalid_utf8_file_is_backed_up_before_starting_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");
        // Raw invalid UTF-8 bytes (e.g., power-loss corruption)
        let bad_bytes: &[u8] = &[0xFF, 0xFE, 0x00, 0x80, b'{', b'}'];
        std::fs::write(&data_path, bad_bytes).unwrap();

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        plugin.state.load_from_disk();
        assert!(!plugin.state.is_load_failed());
        assert!(
            !data_path.exists(),
            "corrupt UTF-8 file should have been moved aside to a .corrupt.* backup"
        );

        let backup = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .find(|e| e.file_name().to_string_lossy().contains(".corrupt."))
            .expect("expected .corrupt.* backup for invalid UTF-8 file");
        assert_eq!(std::fs::read(backup.path()).unwrap(), bad_bytes);

        // Fresh saves proceed cleanly after backup
        let player = Uuid::new_v4();
        plugin.state.increment_kill(player);
        assert!(plugin.flush_now());
        let saved = std::fs::read_to_string(&data_path).unwrap();
        assert!(saved.contains(&player.to_string()) && saved.contains(": 1"));
    }

    #[test]
    fn unreadable_io_error_sets_load_failed_and_refuses_to_clobber_file() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_titles.json");
        // Creating a directory at `data_path` triggers EISDIR (non-NotFound I/O error) even as root.
        std::fs::create_dir(&data_path).unwrap();

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        plugin.state.load_from_disk();
        assert!(
            plugin.state.is_load_failed(),
            "non-NotFound I/O read failure must activate load_failed guard"
        );

        // Even if the path is now a regular file with valuable existing data, save_to_disk_locked
        // MUST refuse to overwrite it while `load_failed` is set!
        std::fs::remove_dir(&data_path).unwrap();
        let existing_uuid = Uuid::new_v4();
        let sentinel = format!(r#"{{"{existing_uuid}": 9999}}"#);
        std::fs::write(&data_path, &sentinel).unwrap();

        let new_player = Uuid::new_v4();
        plugin.state.increment_kill(new_player);
        assert!(
            !plugin.flush_now(),
            "flush_now must return false and refuse to clobber when load_failed is set"
        );
        assert!(
            plugin.is_dirty(),
            "dirty flag must remain set after refused write"
        );
        assert_eq!(
            std::fs::read_to_string(&data_path).unwrap(),
            sentinel,
            "existing file content must remain completely untouched"
        );
        // No leftover temp files created when write is refused
        assert!(
            !std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .any(|e| e.file_name().to_string_lossy().contains(".tmp.")),
            "refused write must not leave temp files behind"
        );
    }

    #[test]
    fn zero_kill_visitors_are_not_persisted_in_memory_or_disk() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("visitors.json");
        let visitor1 = Uuid::new_v4();
        let visitor2 = Uuid::new_v4();
        let killer = Uuid::new_v4();

        // Pre-seed a legacy file that also has a stale 0-kill entry
        let stale_zero = Uuid::new_v4();
        std::fs::write(
            &data_path,
            format!(r#"{{"{stale_zero}": 0, "{killer}": 2}}"#),
        )
        .unwrap();

        let plugin = KillTitlePlugin::with_data_path(&data_path);
        plugin.state.load_from_disk();
        assert!(!plugin.state.persisted.read().contains_key(&stale_zero));
        assert_eq!(plugin.get_kills(killer), 2);

        // Visitors join and quit with 0 kills -> evicted from online_cache AND NOT inserted into persisted
        plugin.state.load_player_into_cache(visitor1);
        plugin.state.load_player_into_cache(visitor2);
        plugin.state.drop_player_from_cache(visitor1);
        assert!(
            !plugin.state.persisted.read().contains_key(&visitor1),
            "0-kill visitor must not accumulate in persisted HashMap on quit"
        );

        // Even while visitor2 is still online with 0 kills, flushing to disk filters out 0-kill entries
        plugin.state.increment_kill(killer);
        assert!(plugin.flush_now());
        let on_disk: BTreeMap<Uuid, u64> =
            serde_json::from_str(&std::fs::read_to_string(&data_path).unwrap()).unwrap();
        assert_eq!(on_disk.len(), 1);
        assert_eq!(on_disk.get(&killer), Some(&3));
        assert!(!on_disk.contains_key(&visitor1));
        assert!(!on_disk.contains_key(&visitor2));
        assert!(!on_disk.contains_key(&stale_zero));
    }

    #[test]
    fn chat_prefix_isolates_tier_style_and_detects_non_leading_duplicate_tags() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("chat_style.json");
        let god = Uuid::new_v4();
        std::fs::write(&data_path, format!(r#"{{"{god}": 2500}}"#)).unwrap();

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // 1. Style bleed prevention: God tier (§e§l[战神]) MUST NOT make `existing` yellow/bold
        let mut chat = PlayerChatEvent {
            uuid: god,
            username: "Legend".to_string(),
            message: "hello".to_string(),
            formatted: Some(ChatComponent::text("[红队] Legend: hello")),
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        let root = chat.formatted.as_ref().expect("formatted");
        assert_eq!(root.to_plain_text(), "[战神] [红队] Legend: hello");
        assert_eq!(root.text.as_deref(), Some(""));
        assert_eq!(
            root.color, None,
            "root wrapper must be unstyled so tier color never bleeds into existing component"
        );
        assert_eq!(
            root.bold, None,
            "root wrapper must not be bold so God bold never bleeds into existing component"
        );
        assert_eq!(root.extra.len(), 2);
        assert_eq!(root.extra[0].color, Some(ChatColor::Yellow));
        assert_eq!(root.extra[0].bold, Some(true));
        assert_eq!(root.extra[1].text.as_deref(), Some("[红队] Legend: hello"));
        assert_eq!(root.extra[1].color, None);
        assert_eq!(root.extra[1].bold, None);

        // 2. Non-leading duplicate detection: `[VIP] [新兵] Legend: hi` must NOT get another prefix
        let mut vip_dup = PlayerChatEvent {
            uuid: god,
            username: "Legend".to_string(),
            message: "hi".to_string(),
            formatted: Some(ChatComponent::text("[VIP] [新兵] Legend: hi")),
            cancelled: false,
        };
        manager.events().fire(&mut vip_dup);
        assert_eq!(
            vip_dup.formatted.as_ref().unwrap().to_plain_text(),
            "[VIP] [新兵] Legend: hi"
        );

        // 3. Username matching tag token: `[VIP] [战神] VIP: hi` still detects existing `[战神]`
        let mut tag_user = PlayerChatEvent {
            uuid: god,
            username: "VIP".to_string(),
            message: "hi".to_string(),
            formatted: Some(ChatComponent::text("[VIP] [战神] VIP: hi")),
            cancelled: false,
        };
        manager.events().fire(&mut tag_user);
        assert_eq!(
            tag_user.formatted.as_ref().unwrap().to_plain_text(),
            "[VIP] [战神] VIP: hi"
        );

        // 4. Tag appearing ONLY inside message body (even followed by username) MUST still get prefixed
        let mut body_tag = PlayerChatEvent {
            uuid: god,
            username: "Legend".to_string(),
            message: "nice [战神] Legend".to_string(),
            formatted: Some(ChatComponent::text("[红队] Legend: nice [战神] Legend")),
            cancelled: false,
        };
        manager.events().fire(&mut body_tag);
        assert_eq!(
            body_tag.formatted.as_ref().unwrap().to_plain_text(),
            "[战神] [红队] Legend: nice [战神] Legend"
        );

        manager.disable_all();
    }

    #[test]
    fn tablist_refresh_never_flickers_current_team_and_skips_unchanged_and_unrelated_peers() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("noflicker.json");
        let server = Arc::new(MockServerHandle::new());

        let lobby1 = Uuid::new_v4();
        let lobby2 = Uuid::new_v4();
        let arena_player = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            lobby1,
            "LobbyOne",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby2,
            "LobbyTwo",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(3),
            arena_player,
            "ArenaHero",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        let plugin = KillTitlePlugin::with_data_path(&data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Initial enable sync must NEVER remove a player's OWN target team (`kt_04_newbie`)
        assert!(
            !server
                .tablist_team_removals()
                .iter()
                .any(|(_, team, _)| team == KillTitleTier::Newbie.team_name()),
            "must never remove-before-add on the player's current team"
        );

        // Unchanged refresh sends 0 packets (no flicker, no packet storm)
        server.clear_recorded();
        refresh_player_team(lobby1, server.as_ref(), manager.services(), &state);
        refresh_player_team_for_viewer(
            lobby2,
            "LobbyTwo",
            lobby1,
            server.as_ref(),
            manager.services(),
            &state,
        );
        assert!(server.tablist_teams().is_empty());
        assert!(server.tablist_team_removals().is_empty());

        // Rank-up from Newbie -> Warrior removes ONLY the previous team (`kt_04_newbie`),
        // never removing the target team (`kt_03_warrior`) before setting it
        for _ in 0..100 {
            state.increment_kill(lobby1);
        }
        server.clear_recorded();
        refresh_player_team(lobby1, server.as_ref(), manager.services(), &state);
        let removals = server.tablist_team_removals();
        assert_eq!(
            removals
                .iter()
                .filter(|(v, team, target)| {
                    *v == lobby2 && team == "kt_04_newbie" && target == "LobbyOne"
                })
                .count(),
            1,
            "tier transition should remove only the previous team for each viewer"
        );
        assert!(
            !removals
                .iter()
                .any(|(_, team, _)| team == KillTitleTier::Warrior.team_name()),
            "must never remove the newly assigned team before adding"
        );
        assert!(server.tablist_teams().iter().any(|(v, team, target, ..)| {
            *v == lobby2 && team == "kt_03_warrior" && target == "LobbyOne"
        }));

        // Arena player starts a match -> cleared; unrelated lobby peers stay synced
        bw_mock.set_player_arena(arena_player, "lighthouse", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "lighthouse".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red],
            player_count: 1,
        });
        assert!(server
            .tablist_team_removals()
            .iter()
            .any(|(v, team, target)| *v == lobby1 && team == "kt_04_newbie" && target == "ArenaHero"));

        // Arena player finishes and leaves -> BedwarsArenaResetEvent syncs ONLY ArenaHero pairs,
        // NOT LobbyOne <-> LobbyTwo (preventing O(N^2) lobby packet storms!)
        bw_mock.clear_player(arena_player);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsArenaResetEvent {
            arena_id: "lighthouse".to_string(),
            restored_blocks: 0,
        });
        let teams = server.tablist_teams();
        assert!(teams.iter().any(|(v, team, target, ..)| {
            *v == lobby1 && target == "ArenaHero" && team == "kt_04_newbie"
        }));
        assert!(teams.iter().any(|(v, team, target, ..)| {
            *v == arena_player && target == "LobbyOne" && team == "kt_03_warrior"
        }));
        assert!(teams.iter().any(|(v, team, target, ..)| {
            *v == arena_player && target == "LobbyTwo" && team == "kt_04_newbie"
        }));
        assert!(
            !teams.iter().any(|(v, _, target, ..)| {
                (*v == lobby1 || *v == lobby2) && (target == "LobbyOne" || target == "LobbyTwo")
            }),
            "unrelated synced lobby peers must not be resent on BedwarsArenaResetEvent: {teams:?}"
        );

        // Subsequent BedwarsGameEndEvent 120-tick resync after already synced -> 0 packets!
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameEndEvent {
            arena_id: "lighthouse".to_string(),
            winning_team: Some(TeamColor::Red),
            winners: vec![arena_player],
            duration_secs: 60,
        });
        manager
            .scheduler()
            .tick(GAME_END_RESYNC_DELAY_TICKS, server.as_ref());
        assert!(server.tablist_teams().is_empty());
        assert!(server.tablist_team_removals().is_empty());

        manager.disable_all();
    }

    #[test]
    fn bedwars_reconnect_restores_kt_team_if_player_remains_in_lobby() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("reconnect_fallback.json");
        let server = Arc::new(MockServerHandle::new());
        let rejoiner = Uuid::new_v4();
        let lobby_peer = Uuid::new_v4();

        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            rejoiner,
            "Rejoiner",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            lobby_peer,
            "LobbyPeer",
            Location::default(),
            sock(),
        ));

        let bw_mock = Arc::new(MockBedwarsApi::new());
        let mut manager = PluginManager::new();
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);
        manager
            .register_static(Box::new(KillTitlePlugin::with_data_path(&data_path)))
            .unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        // Fire uncancelled BedwarsReconnectEvent, but simulate commit_rejoin failing so player stays in lobby
        server.clear_recorded();
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: false,
        });
        assert!(!server.tablist_team_removals().is_empty());
        assert!(server.tablist_teams().is_empty());

        // After verification delay, because rejoiner is NOT in an active BedWars match, kt_* is restored
        manager
            .scheduler()
            .tick(RECONNECT_VERIFY_DELAY_TICKS, server.as_ref());
        assert!(
            server.tablist_teams().iter().any(|(v, team, target, ..)| {
                *v == lobby_peer && target == "Rejoiner" && team == "kt_04_newbie"
            }),
            "expected kt_* team restored when post-reconnect player remains in lobby"
        );

        // Now repeat with successful reconnect (player enters ArenaState::Playing) -> stays suppressed
        server.clear_recorded();
        bw_mock.set_player_arena(rejoiner, "lighthouse", ArenaState::Playing);
        manager.events().fire(&mut BedwarsReconnectEvent {
            arena_id: "lighthouse".to_string(),
            player_uuid: rejoiner,
            team: TeamColor::Red,
            cancelled: false,
        });
        manager
            .scheduler()
            .tick(RECONNECT_VERIFY_DELAY_TICKS * 2, server.as_ref());
        assert!(
            server.tablist_teams().is_empty(),
            "active reconnected player must keep BedWars teams without kt_* overwrite"
        );

        manager.disable_all();
    }

    #[test]
    fn game_start_removes_all_kt_teams_after_world_change_and_refresh_preserves_unsynced_state() {
        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kill_counts.json");

        let server = Arc::new(MockServerHandle::new());
        let mut manager = PluginManager::new();
        let bw_mock = Arc::new(MockBedwarsApi::new());
        manager
            .services()
            .register(Arc::clone(&bw_mock) as Arc<dyn BedwarsApi>);

        let plugin = KillTitlePlugin::with_data_path(data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let lobby_viewer = Uuid::new_v4();
        let fast_starter = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            lobby_viewer,
            "LobbyViewer",
            Location::default(),
            sock(),
        ));
        server.add_player(PlayerSnapshot::new(
            EntityId(2),
            fast_starter,
            "FastStarter",
            Location::default(),
            sock(),
        ));

        // Give FastStarter Warrior tier and sync both players in lobby
        for _ in 0..100 {
            state.increment_kill(fast_starter);
        }
        resync_unsynced_players(server.as_ref(), manager.services(), &state);
        assert!(state.fully_synced.contains_key(&fast_starter));

        // 1. FastStarter enters arena waiting world -> PlayerWorldChangeEvent clears applied_teams & fully_synced
        bw_mock.set_player_arena(fast_starter, "rush_1", ArenaState::Waiting);
        manager.events().fire(&mut PlayerWorldChangeEvent {
            uuid: fast_starter,
            from_world: "bw_lobby".to_string(),
            to_world: "world_rush_1".to_string(),
        });
        assert!(!state.fully_synced.contains_key(&fast_starter));

        // 2. Before delayed sync fires, BedwarsGameStartEvent fires immediately ->
        //    LobbyViewer MUST still receive removals for ALL kt_* teams for FastStarter!
        bw_mock.set_player_arena(fast_starter, "rush_1", ArenaState::Playing);
        server.clear_recorded();
        manager.events().fire(&mut BedwarsGameStartEvent {
            arena_id: "rush_1".to_string(),
            mode: BedwarsMode::Solo,
            teams: vec![TeamColor::Red, TeamColor::Blue],
            player_count: 2,
        });
        let removals = server.tablist_team_removals();
        for team in KillTitleTier::ALL_TEAMS {
            assert!(
                removals
                    .iter()
                    .any(|(v, t, target)| *v == lobby_viewer && t == team && target == "FastStarter"),
                "BedwarsGameStartEvent must remove {team} for FastStarter on LobbyViewer even after world-change cleared applied_teams"
            );
        }

        // 3. After returning to lobby, clear fully_synced for FastStarter (unsynced target) and
        //    call refresh_player_team -> MUST NOT falsely mark FastStarter as fully_synced!
        bw_mock.clear_player(fast_starter);
        state.clear_applied_for_player(fast_starter);
        assert!(!state.fully_synced.contains_key(&fast_starter));

        server.clear_recorded();
        refresh_player_team(fast_starter, server.as_ref(), manager.services(), &state);
        assert!(
            !state.fully_synced.contains_key(&fast_starter),
            "refresh_player_team only syncs viewer->target and must NOT insert an unsynced target into fully_synced"
        );

        // Next resync_unsynced_players MUST still sync target->other (FastStarter receiving LobbyViewer's team)
        server.clear_recorded();
        resync_unsynced_players(server.as_ref(), manager.services(), &state);
        assert!(
            server.tablist_teams().iter().any(|(v, _, target, ..)| {
                *v == fast_starter && target == "LobbyViewer"
            }),
            "unsynced FastStarter must receive LobbyViewer's kt_* team on subsequent resync_unsynced_players"
        );
        assert!(state.fully_synced.contains_key(&fast_starter));

        manager.disable_all();
    }

    #[test]
    fn english_mode_rank_prefixes_tablist_and_rankup_broadcast_have_zero_cjk() {
        fn has_cjk(s: &str) -> bool {
            s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
        }

        assert_eq!(KillTitleTier::Newbie.localized_prefix(ServerLanguage::En), "§7[Recruit]");
        assert_eq!(KillTitleTier::Warrior.localized_prefix(ServerLanguage::En), "§a[Fighter]");
        assert_eq!(KillTitleTier::Elite.localized_prefix(ServerLanguage::En), "§b[Elite]");
        assert_eq!(KillTitleTier::God.localized_prefix(ServerLanguage::En), "§e§l[Warlord]");

        let dir = tempfile::tempdir().unwrap();
        let data_path = dir.path().join("kt_en.json");
        let server = Arc::new(MockServerHandle::with_language(ServerLanguage::En));
        let mut manager = PluginManager::new();
        let plugin = KillTitlePlugin::with_data_path(data_path);
        let state = Arc::clone(&plugin.state);
        manager.register_static(Box::new(plugin)).unwrap();
        manager
            .enable_all(dir.path(), Arc::clone(&server) as Arc<dyn ServerHandle>)
            .unwrap();

        let p = Uuid::new_v4();
        server.add_player(PlayerSnapshot::new(
            EntityId(1),
            p,
            "EnglishKnight",
            Location::default(),
            sock(),
        ));
        manager.events().fire(&mut PlayerJoinEvent {
            uuid: p,
            username: "EnglishKnight".to_string(),
            join_message: None,
        });
        manager.scheduler().tick(20, server.as_ref());

        // TabList team prefix uses English [Recruit]
        assert!(server.tablist_teams().iter().any(|(_, team, target, prefix, _, _)| {
            team == "kt_04_newbie" && target == "EnglishKnight" && prefix.contains("[Recruit]")
        }));

        // Chat prefix uses English [Recruit]
        let mut chat = PlayerChatEvent {
            uuid: p,
            username: "EnglishKnight".to_string(),
            message: "gg".to_string(),
            formatted: None,
            cancelled: false,
        };
        manager.events().fire(&mut chat);
        let formatted_plain = chat.formatted.unwrap().to_plain_text();
        assert!(formatted_plain.contains("[Recruit]"), "chat: {formatted_plain}");
        assert!(!has_cjk(&formatted_plain), "chat has CJK: {formatted_plain}");

        // Push to 99 kills, then record 100th kill -> English [RANK UP] broadcast with [Fighter]
        for _ in 0..99 {
            state.increment_kill(p);
        }
        server.clear_recorded();
        handle_recorded_kill(p, Some("EnglishKnight"), server.as_ref(), manager.services(), &state);
        let broadcasts: Vec<String> = server
            .broadcasts()
            .into_iter()
            .map(|c| c.to_plain_text())
            .collect();
        assert!(
            broadcasts
                .iter()
                .any(|m| m.contains("[RANK UP]") && m.contains("[Fighter]") && m.contains("100")),
            "broadcasts: {broadcasts:?}"
        );
        assert!(broadcasts.iter().all(|m| !has_cjk(m)));

        manager.disable_all();
    }
}
