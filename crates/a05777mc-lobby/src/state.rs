//! Runtime state, NPC/hologram management, hotbar & Chest GUI selector, sidebar scoreboard,
//! and action dispatch for `a05777mc-lobby`.

use crate::config::LobbyConfig;
use chrono::Local;
use dashmap::DashMap;
use parking_lot::{Mutex, RwLock};
use a05777mc_bedwars_api::{BedwarsApi, BedwarsMode, BedwarsPlayerStats, LeaderboardMetric};
use a05777mc_plugin::{BungeeApi, ServerHandle, ServiceRegistry};
use a05777mc_types::{
    hide_flags, ChatColor, ChatComponent, EntityId, GameMode, HologramSpec, ItemStack, Location,
    NpcSpec, ServerLanguage,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Chest GUI window ID opened by the Game Selector compass.
pub const GAME_SELECTOR_WINDOW_ID: u8 = 40;
/// Number of chest rows in the Game Selector GUI (`27` slots).
pub const GAME_SELECTOR_ROWS: u8 = 3;
/// Native world chest GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_CHEST: u8 = 50;
/// Native personal ender chest GUI window ID (`a05777mc-server`).
pub const WINDOW_ID_ENDER_CHEST: u8 = 51;

/// Hotbar window slots (MC 1.8.9 player window `36..=44`).
pub const SLOT_GAME_SELECTOR: usize = 36;
pub const SLOT_QUICK_PLAY: usize = 37;
pub const SLOT_STATS: usize = 40;
pub const SLOT_VISIBILITY: usize = 44;

/// 0-indexed hotbar slot (`0..=8`) holding the lobby Game Selector compass.
pub const HOTBAR_SLOT_GAME_SELECTOR: u8 = (SLOT_GAME_SELECTOR - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the lobby Quick Play Nether Star.
pub const HOTBAR_SLOT_QUICK_PLAY: u8 = (SLOT_QUICK_PLAY - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the lobby Personal Stats emerald.
pub const HOTBAR_SLOT_STATS: u8 = (SLOT_STATS - 36) as u8;
/// 0-indexed hotbar slot (`0..=8`) holding the lobby Player Visibility dye.
pub const HOTBAR_SLOT_VISIBILITY: u8 = (SLOT_VISIBILITY - 36) as u8;

/// Base maximum 3D interaction reach (in blocks) allowed for clicking a `1×` Main Lobby NPC.
pub const LOBBY_NPC_MAX_REACH: f64 = 6.5;

/// Per-player cooldown between lobby visibility dye toggles (`500ms` / 10 ticks).
pub const VISIBILITY_TOGGLE_COOLDOWN: Duration = Duration::from_millis(500);

/// Per-`(player, npc_id)` cooldown between lobby NPC clicks (`300ms` / 6 ticks) to suppress spam.
pub const NPC_CLICK_COOLDOWN: Duration = Duration::from_millis(300);

/// MC 1.8.9 item IDs used in the lobby hotbar and selector GUI.
pub const ITEM_COMPASS: i16 = 345;
pub const ITEM_NETHER_STAR: i16 = 399;
pub const ITEM_EMERALD: i16 = 388;
pub const ITEM_DYE: i16 = 351;
pub const ITEM_BED: i16 = 355;
pub const ITEM_FEATHER: i16 = 288;
pub const ITEM_EYE_OF_ENDER: i16 = 381;

/// Builds the lobby hotbar Game Selector compass item (slot 36, Chinese default).
pub fn lobby_hotbar_game_selector() -> ItemStack {
    lobby_hotbar_game_selector_localized(ServerLanguage::Zh)
}

/// Builds the localized lobby hotbar Game Selector compass item (slot 36).
pub fn lobby_hotbar_game_selector_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_COMPASS, 1, 0)
            .with_display(
                "§a§l游戏选择 §7(右键点击)",
                [
                    "§7打开起床战争模式选择菜单",
                    "§7支持经典模式与极速起床玩法",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_COMPASS, 1, 0)
            .with_display(
                "§a§lGame Selector §7(Right Click)",
                [
                    "§7Open the BedWars mode selector",
                    "§7Classic modes & Rush mode available",
                ],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the lobby hotbar Quick Play Nether Star item (slot 37, Chinese default).
pub fn lobby_hotbar_quick_play() -> ItemStack {
    lobby_hotbar_quick_play_localized(ServerLanguage::Zh)
}

/// Builds the localized lobby hotbar Quick Play Nether Star item (slot 37).
pub fn lobby_hotbar_quick_play_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_NETHER_STAR, 1, 0)
            .with_display(
                "§b§l快速加入 §7(右键点击)",
                ["§7一键匹配当前可加入的起床战争对局"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_NETHER_STAR, 1, 0)
            .with_display(
                "§b§lQuick Play §7(Right Click)",
                ["§7Instantly join the best available BedWars match"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the lobby hotbar Personal Stats emerald item (slot 40, Chinese default).
pub fn lobby_hotbar_stats() -> ItemStack {
    lobby_hotbar_stats_localized(ServerLanguage::Zh)
}

/// Builds the localized lobby hotbar Personal Stats emerald item (slot 40).
pub fn lobby_hotbar_stats_localized(lang: ServerLanguage) -> ItemStack {
    match lang {
        ServerLanguage::Zh => ItemStack::new(ITEM_EMERALD, 1, 0)
            .with_display(
                "§e§l个人战绩 §7(右键点击)",
                ["§7查看你的起床战争生涯战绩与胜场排行榜"],
            )
            .with_hide_flags(hide_flags::ALL),
        ServerLanguage::En => ItemStack::new(ITEM_EMERALD, 1, 0)
            .with_display(
                "§e§lMy Stats §7(Right Click)",
                ["§7View your BedWars lifetime stats & leaderboard"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Builds the lobby hotbar Player Visibility toggle dye item (slot 44, Chinese default).
pub fn lobby_hotbar_visibility(hidden: bool) -> ItemStack {
    lobby_hotbar_visibility_localized(hidden, ServerLanguage::Zh)
}

/// Builds the localized lobby hotbar Player Visibility toggle dye item (slot 44).
pub fn lobby_hotbar_visibility_localized(hidden: bool, lang: ServerLanguage) -> ItemStack {
    match (hidden, lang) {
        (true, ServerLanguage::Zh) => ItemStack::new(ITEM_DYE, 1, 8)
            .with_display(
                "§f玩家可见性：§c已隐藏 §7(右键切换)",
                ["§7当前已隐藏大厅内的其他玩家", "§e右键点击重新显示其他玩家"],
            )
            .with_hide_flags(hide_flags::ALL),
        (false, ServerLanguage::Zh) => ItemStack::new(ITEM_DYE, 1, 10)
            .with_display(
                "§f玩家可见性：§a已显示 §7(右键切换)",
                ["§7当前可以看到大厅内的其他玩家", "§e右键点击隐藏其他玩家"],
            )
            .with_hide_flags(hide_flags::ALL),
        (true, ServerLanguage::En) => ItemStack::new(ITEM_DYE, 1, 8)
            .with_display(
                "§fPlayers: §cHidden §7(Right Click)",
                ["§7Other lobby players are currently hidden", "§eRight-click to show players"],
            )
            .with_hide_flags(hide_flags::ALL),
        (false, ServerLanguage::En) => ItemStack::new(ITEM_DYE, 1, 10)
            .with_display(
                "§fPlayers: §aVisible §7(Right Click)",
                ["§7Other lobby players are currently visible", "§eRight-click to hide players"],
            )
            .with_hide_flags(hide_flags::ALL),
    }
}

/// Runtime handle for a spawned Main Lobby NPC and its floating hologram entities.
#[derive(Clone, Debug)]
pub struct SpawnedLobbyNpc {
    pub id: String,
    pub name: String,
    pub entity_id: EntityId,
    pub action: String,
    pub location: Location,
    pub scale: f32,
    pub look_at_players: bool,
    pub base_hologram_lines: Vec<String>,
    pub hologram_entity_ids: Vec<EntityId>,
    pub last_rendered_lines: Vec<String>,
    pub last_yaw_byte: i8,
    pub last_pitch_byte: i8,
}

/// Shared thread-safe state for [`crate::LobbyPlugin`].
pub struct LobbyRuntime {
    pub config: RwLock<LobbyConfig>,
    pub config_path: RwLock<Option<PathBuf>>,
    pub language: RwLock<ServerLanguage>,
    pub npcs: RwLock<Vec<SpawnedLobbyNpc>>,
    pub hidden_players: RwLock<HashSet<Uuid>>,
    pub visibility_cooldowns: RwLock<HashMap<Uuid, Instant>>,
    pub npc_click_cooldowns: RwLock<HashMap<(Uuid, String), Instant>>,
    pub open_selectors: RwLock<HashSet<Uuid>>,
    pub pending_lobby_transfers: RwLock<HashSet<Uuid>>,
    /// Last rendered sidebar `(title, lines)` per lobby player to suppress unchanged packet storms.
    pub last_scoreboard: DashMap<Uuid, (String, Vec<String>)>,
    /// Last rendered `(mode_counts, language)` per open Game Selector viewer.
    pub(crate) selector_rendered_state: DashMap<Uuid, ([usize; 7], ServerLanguage)>,
    /// Serializes NPC spawn/despawn/config reload lifecycle transitions to prevent leaked ghost
    /// NPCs and ArmorStand holograms under concurrent `/npc reload`, `/setlobby`, or disable calls.
    pub(crate) npc_lifecycle_lock: Mutex<()>,
}

impl LobbyRuntime {
    pub fn new(config: LobbyConfig, config_path: Option<PathBuf>) -> Self {
        Self {
            config: RwLock::new(config),
            config_path: RwLock::new(config_path),
            language: RwLock::new(ServerLanguage::Zh),
            npcs: RwLock::new(Vec::new()),
            hidden_players: RwLock::new(HashSet::new()),
            visibility_cooldowns: RwLock::new(HashMap::new()),
            npc_click_cooldowns: RwLock::new(HashMap::new()),
            open_selectors: RwLock::new(HashSet::new()),
            pending_lobby_transfers: RwLock::new(HashSet::new()),
            last_scoreboard: DashMap::new(),
            selector_rendered_state: DashMap::new(),
            npc_lifecycle_lock: Mutex::new(()),
        }
    }

    pub fn language(&self) -> ServerLanguage {
        *self.language.read()
    }

    pub fn world_name(&self) -> String {
        self.config.read().world_name.clone()
    }

    pub fn spawn_location(&self) -> Location {
        self.config.read().spawn.to_location()
    }

    pub fn active_npcs(&self) -> Vec<SpawnedLobbyNpc> {
        self.npcs.read().clone()
    }

    pub fn is_player_hidden(&self, uuid: Uuid) -> bool {
        self.hidden_players.read().contains(&uuid)
    }

    /// Spawns all NPCs and floating holograms defined in `self.config`.
    ///
    /// Strictly serialized by `npc_lifecycle_lock` so concurrent `/npc reload`, `/setlobby`,
    /// or `despawn_all_npcs` calls cannot interleave and leak ghost NPCs or holograms.
    pub fn spawn_all_npcs(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let _lifecycle_guard = self.npc_lifecycle_lock.lock();
        self.spawn_all_npcs_locked(server, services);
    }

    pub(crate) fn spawn_all_npcs_locked(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
    ) {
        self.despawn_all_npcs_locked(server);

        let cfg = self.config.read().clone();
        let lang = server.language();
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let mut spawned = Vec::with_capacity(cfg.npcs.len());

        for npc_cfg in &cfg.npcs {
            let loc = npc_cfg.to_location();
            let scale = if npc_cfg.scale.is_finite() {
                npc_cfg.scale.clamp(0.0625, 16.0)
            } else {
                1.0
            };
            let rendered_lines = if npc_cfg.hologram_lines.is_empty() {
                Vec::new()
            } else {
                render_npc_hologram_lines(
                    &npc_cfg.hologram_lines,
                    &npc_cfg.action,
                    bw_api.as_deref(),
                    lang,
                )
            };

            let (skin_value, skin_signature) = crate::npc_skins::resolve_lobby_npc_skin(
                &npc_cfg.id,
                npc_cfg.skin_name.as_deref(),
                npc_cfg.skin_value.as_deref(),
                npc_cfg.skin_signature.as_deref(),
            );
            let spec = NpcSpec {
                id: npc_cfg.id.clone(),
                name: npc_cfg.name.clone(),
                world: cfg.world_name.clone(),
                location: loc,
                skin_value,
                skin_signature,
                hologram_lines: rendered_lines.clone(),
                look_at_players: npc_cfg.look_at_players,
                scale,
            };
            let entity_id = server.spawn_npc(spec);

            let holo_ids = if npc_cfg.hologram_lines.is_empty() || rendered_lines.is_empty() {
                Vec::new()
            } else {
                let holo_loc = Location::new(loc.x, loc.y + 2.2, loc.z, 0.0, 0.0, false);
                server.spawn_hologram(HologramSpec::new(
                    format!("lobby_holo_{}", npc_cfg.id),
                    &cfg.world_name,
                    holo_loc,
                    rendered_lines.clone(),
                ))
            };

            spawned.push(SpawnedLobbyNpc {
                id: npc_cfg.id.clone(),
                name: npc_cfg.name.clone(),
                entity_id,
                action: npc_cfg.action.clone(),
                location: loc,
                scale,
                look_at_players: npc_cfg.look_at_players,
                base_hologram_lines: npc_cfg.hologram_lines.clone(),
                hologram_entity_ids: holo_ids,
                last_rendered_lines: rendered_lines,
                last_yaw_byte: angle_to_byte(loc.yaw),
                last_pitch_byte: angle_to_byte(loc.pitch),
            });
        }

        *self.npcs.write() = spawned;
    }

    /// Despawns all tracked lobby NPCs and holograms.
    pub fn despawn_all_npcs(&self, server: &dyn ServerHandle) {
        let _lifecycle_guard = self.npc_lifecycle_lock.lock();
        self.despawn_all_npcs_locked(server);
    }

    fn despawn_all_npcs_locked(&self, server: &dyn ServerHandle) {
        let old_npcs: Vec<SpawnedLobbyNpc> = self.npcs.write().drain(..).collect();
        for npc in old_npcs {
            server.despawn_npc(npc.entity_id);
            if !npc.hologram_entity_ids.is_empty() {
                server.despawn_hologram(&npc.hologram_entity_ids);
            }
        }
    }

    /// Updates live player-count lines on NPC holograms when counts change.
    pub fn refresh_holograms(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let lang = server.language();
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let mut npcs = self.npcs.write();
        for npc in npcs.iter_mut() {
            if npc.hologram_entity_ids.is_empty() {
                continue;
            }
            let new_lines = render_npc_hologram_lines(
                &npc.base_hologram_lines,
                &npc.action,
                bw_api.as_deref(),
                lang,
            );
            if new_lines != npc.last_rendered_lines {
                server.update_hologram(&npc.hologram_entity_ids, &new_lines);
                npc.last_rendered_lines = new_lines;
            }
        }
    }

    /// Rotates NPCs with `look_at_players == true` toward the nearest player within tracking
    /// radius (`10` blocks for `1×` NPCs, expanded up to `30` blocks for scaled NPCs with
    /// `scale > 1.5`), emitting packets only when the protocol-quantized `(yaw_byte, pitch_byte)`
    /// changes.
    pub fn update_npc_looks(&self, server: &dyn ServerHandle) {
        let world_name = self.world_name();
        let lobby_players = server.online_players_in_world(&world_name);
        if lobby_players.is_empty() {
            return;
        }

        let mut npcs = self.npcs.write();
        for npc in npcs.iter_mut() {
            if !npc.look_at_players {
                continue;
            }
            let max_radius = if npc.scale > 1.5 {
                10.0 * f64::from(npc.scale.clamp(1.0, 3.0))
            } else {
                10.0
            };
            let max_dist_sq = max_radius * max_radius;
            let mut best: Option<(f64, Location)> = None;
            for p in &lobby_players {
                let dist_sq = npc.location.distance_squared(&p.location);
                if dist_sq <= max_dist_sq && best.as_ref().is_none_or(|(b, _)| dist_sq < *b) {
                    best = Some((dist_sq, p.location));
                }
            }
            if let Some((_, target)) = best {
                let (yaw, pitch) = if npc.scale > 1.5 {
                    let mut npc_eye = npc.location;
                    npc_eye.y += 1.62 * f64::from(npc.scale.clamp(1.0, 16.0));
                    let mut player_eye = target;
                    player_eye.y += 1.62;
                    look_angles(npc_eye, player_eye)
                } else {
                    look_angles(npc.location, target)
                };
                let yaw_byte = angle_to_byte(yaw);
                let pitch_byte = angle_to_byte(pitch);
                if yaw_byte != npc.last_yaw_byte || pitch_byte != npc.last_pitch_byte {
                    npc.last_yaw_byte = yaw_byte;
                    npc.last_pitch_byte = pitch_byte;
                    server.update_npc_look(npc.entity_id, yaw, pitch);
                }
            }
        }
    }

    /// Transfers/teleports `uuid` to the hub spawn, sets Adventure mode, health/food,
    /// equips the lobby hotbar, and sends sidebar + tablist.
    pub fn send_player_to_lobby(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let cfg = self.config.read().clone();
        let spawn = cfg.spawn.to_location();

        server.anticheat_exempt_ticks(uuid, 40);
        if server.player_world(uuid).as_deref() != Some(&cfg.world_name) {
            self.pending_lobby_transfers.write().insert(uuid);
            let transferred = server.transfer_player_world(uuid, &cfg.world_name, spawn);
            let handled_by_event = !self.pending_lobby_transfers.write().remove(&uuid);
            if transferred && !handled_by_event {
                self.apply_lobby_state(server, services, uuid);
            }
        } else {
            let _ = server.teleport_player(uuid, spawn);
            self.apply_lobby_state(server, services, uuid);
        }
    }

    /// Applies lobby state on `PlayerJoinEvent`, transferring/teleporting only when the
    /// joining player is not already spawned at the exact hub spawn in `lobby_world`.
    pub fn send_player_to_lobby_on_join(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let cfg = self.config.read().clone();
        let spawn = cfg.spawn.to_location();

        server.anticheat_exempt_ticks(uuid, 40);
        if server.player_world(uuid).as_deref() != Some(&cfg.world_name) {
            self.pending_lobby_transfers.write().insert(uuid);
            let transferred = server.transfer_player_world(uuid, &cfg.world_name, spawn);
            let handled_by_event = !self.pending_lobby_transfers.write().remove(&uuid);
            if transferred && !handled_by_event {
                self.apply_lobby_state(server, services, uuid);
            }
        } else {
            let already_at_spawn = server.get_player(uuid).is_some_and(|p| {
                p.location.distance_squared(&spawn) <= 0.05 * 0.05
                    && (p.location.yaw - spawn.yaw).abs() < 0.5
                    && (p.location.pitch - spawn.pitch).abs() < 0.5
            });
            if !already_at_spawn {
                let _ = server.teleport_player(uuid, spawn);
            }
            self.apply_lobby_state(server, services, uuid);
        }
    }

    /// Applies Adventure mode, health/food, lobby hotbar, scoreboard, tablist,
    /// and visibility preferences without teleporting.
    pub fn apply_lobby_state(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let _ = server.set_gamemode(uuid, GameMode::Adventure);
        server.set_health(uuid, 20.0, 20);
        server.clear_potion_effects(uuid);
        server.set_invisible(uuid, false);
        self.equip_lobby_hotbar(server, uuid);
        self.last_scoreboard.remove(&uuid);
        self.update_player_scoreboard(server, services, uuid);

        let lang = server.language();
        let footer = self.config.read().scoreboard_footer.clone();
        server.set_tablist_header_footer(
            uuid,
            ChatComponent::from_legacy_str(lang.tr(
                "§e§la05777MC §7• §b起床战争大厅",
                "§e§la05777MC §7• §bBedWars Lobby",
            )),
            ChatComponent::from_legacy_str(&footer),
        );
        self.sync_visibility_on_enter(server, uuid);
    }

    /// Synchronizes hidden-player visibility whenever `uuid` enters `lobby_world`.
    pub fn sync_visibility_on_enter(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let (entering_is_hiding, hidden_snapshot) = {
            let set = self.hidden_players.read();
            if set.is_empty() {
                return;
            }
            (set.contains(&uuid), set.clone())
        };
        let world_name = self.world_name();
        let lobby_players = server.online_players_in_world(&world_name);
        if lobby_players.is_empty() {
            return;
        }
        let mut hide_for_entering = if entering_is_hiding {
            Vec::with_capacity(lobby_players.len())
        } else {
            Vec::new()
        };
        for other in &lobby_players {
            if other.uuid == uuid {
                continue;
            }
            if hidden_snapshot.contains(&other.uuid) {
                server.set_player_hidden(other.uuid, uuid, true);
            }
            if entering_is_hiding {
                hide_for_entering.push(other.uuid);
            }
        }
        if !hide_for_entering.is_empty() {
            let _ = server.set_players_hidden_batch(uuid, &hide_for_entering, true);
        }
    }

    /// Reveals all player pairs involving `uuid` when leaving `lobby_world` or disconnecting.
    pub fn clear_visibility_pairs(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let (viewer_hides_others, hidden_snapshot) = {
            let set = self.hidden_players.read();
            if set.is_empty() {
                return;
            }
            (set.contains(&uuid), set.clone())
        };
        if viewer_hides_others {
            let targets: Vec<Uuid> = server
                .online_players()
                .into_iter()
                .map(|p| p.uuid)
                .filter(|&other_uuid| other_uuid != uuid)
                .collect();
            if !targets.is_empty() {
                let _ = server.set_players_hidden_batch(uuid, &targets, false);
            }
        }
        for other_viewer in hidden_snapshot {
            if other_viewer != uuid && server.get_player(other_viewer).is_some() {
                server.set_player_hidden(other_viewer, uuid, false);
            }
        }
    }

    /// Reveals every hidden player pair tracked in `self.hidden_players` and clears the set
    /// (called on plugin disable so no player stays permanently invisible).
    pub fn unhide_all_players(&self, server: &dyn ServerHandle) {
        let viewers: Vec<Uuid> = self.hidden_players.write().drain().collect();
        if viewers.is_empty() {
            return;
        }
        let online_uuids: Vec<Uuid> = server.online_players().into_iter().map(|p| p.uuid).collect();
        for viewer in viewers {
            let targets: Vec<Uuid> = online_uuids
                .iter()
                .copied()
                .filter(|&other| other != viewer)
                .collect();
            if !targets.is_empty() {
                let _ = server.set_players_hidden_batch(viewer, &targets, false);
            }
        }
    }

    /// Clears and equips the 4 standard BedWars lobby hotbar items.
    pub fn equip_lobby_hotbar(&self, server: &dyn ServerHandle, uuid: Uuid) {
        let lang = server.language();
        server.clear_inventory(uuid);
        let hidden = self.is_player_hidden(uuid);
        server.set_player_slot(
            uuid,
            SLOT_GAME_SELECTOR,
            Some(lobby_hotbar_game_selector_localized(lang)),
        );
        server.set_player_slot(
            uuid,
            SLOT_QUICK_PLAY,
            Some(lobby_hotbar_quick_play_localized(lang)),
        );
        server.set_player_slot(uuid, SLOT_STATS, Some(lobby_hotbar_stats_localized(lang)));
        server.set_player_slot(
            uuid,
            SLOT_VISIBILITY,
            Some(lobby_hotbar_visibility_localized(hidden, lang)),
        );
    }

    /// Attempts to toggle player visibility preference for `uuid`, respecting the per-player
    /// [`VISIBILITY_TOGGLE_COOLDOWN`] (`500ms` / 10 ticks). Returns `Some(now_hidden)` when the
    /// toggle executed or `None` if suppressed by cooldown.
    pub fn try_toggle_visibility(&self, server: &dyn ServerHandle, uuid: Uuid) -> Option<bool> {
        let now = Instant::now();
        {
            let mut cooldowns = self.visibility_cooldowns.write();
            if let Some(last) = cooldowns.get(&uuid) {
                if now.duration_since(*last) < VISIBILITY_TOGGLE_COOLDOWN {
                    return None;
                }
            }
            cooldowns.insert(uuid, now);
        }

        let now_hidden = {
            let mut set = self.hidden_players.write();
            if set.contains(&uuid) {
                set.remove(&uuid);
                false
            } else {
                set.insert(uuid);
                true
            }
        };

        let world_name = self.world_name();
        let targets: Vec<Uuid> = server
            .online_players_in_world(&world_name)
            .into_iter()
            .map(|p| p.uuid)
            .filter(|&other_uuid| other_uuid != uuid)
            .collect();
        if !targets.is_empty() {
            let _ = server.set_players_hidden_batch(uuid, &targets, now_hidden);
        }

        let lang = server.language();
        server.set_player_slot(
            uuid,
            SLOT_VISIBILITY,
            Some(lobby_hotbar_visibility_localized(now_hidden, lang)),
        );
        let sound_loc = server
            .get_player(uuid)
            .map(|p| p.location)
            .unwrap_or_else(|| self.spawn_location());
        server.play_sound(
            uuid,
            "random.click",
            sound_loc,
            1.0,
            if now_hidden { 0.8 } else { 1.2 },
        );
        let msg = if now_hidden {
            ChatComponent::text(lang.tr(
                "已隐藏大厅玩家（再次右键染料可重新显示）。",
                "Lobby players are now hidden (right-click dye again to show).",
            ))
            .color(ChatColor::Red)
        } else {
            ChatComponent::text(lang.tr("已显示大厅玩家。", "Lobby players are now visible."))
                .color(ChatColor::Green)
        };
        let _ = server.send_message(uuid, msg);
        Some(now_hidden)
    }

    /// Toggles player visibility preference for `uuid`, updating hotbar slot 44 and hiding/showing
    /// all other players currently in `lobby_world` (subject to [`VISIBILITY_TOGGLE_COOLDOWN`]).
    pub fn toggle_visibility(&self, server: &dyn ServerHandle, uuid: Uuid) -> bool {
        self.try_toggle_visibility(server, uuid)
            .unwrap_or_else(|| self.is_player_hidden(uuid))
    }

    /// Opens the 27-slot BedWars Game Selector Chest GUI (`window_id = 40`).
    pub fn open_game_selector(&self, server: &dyn ServerHandle, uuid: Uuid) {
        self.open_game_selector_inner(server, None, uuid);
    }

    /// Opens the 27-slot BedWars Game Selector Chest GUI (`window_id = 40`) enriched with live
    /// per-mode online counts from [`BedwarsApi`] when available.
    pub fn open_game_selector_with_services(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        self.open_game_selector_inner(server, bw_api.as_deref(), uuid);
    }

    /// Refreshes all currently open Game Selector GUIs in-place without resetting the player's cursor,
    /// closing and cleaning up any tracked selector whose player has left the lobby world, and
    /// skipping GUI rebuilds/updates when mode counts and language are unchanged.
    pub fn refresh_open_selectors(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let viewers: Vec<Uuid> = {
            let open = self.open_selectors.read();
            if open.is_empty() {
                return;
            }
            open.iter().copied().collect()
        };

        let lobby_world = self.world_name();
        let mut active_viewers = Vec::with_capacity(viewers.len());
        let mut stale = Vec::new();
        for uuid in viewers {
            match server.player_world(uuid) {
                Some(ref w) if w == &lobby_world => active_viewers.push(uuid),
                Some(_) => stale.push((uuid, true)),
                None => stale.push((uuid, false)),
            }
        }

        if !active_viewers.is_empty() {
            let lang = server.language();
            let bw_api = services.get::<Arc<dyn BedwarsApi>>();
            let counts = selector_mode_counts(bw_api.as_deref());
            let changed_viewers: Vec<Uuid> = active_viewers
                .into_iter()
                .filter(|uuid| {
                    self.selector_rendered_state
                        .get(uuid)
                        .is_none_or(|prev| *prev != (counts, lang))
                })
                .collect();

            if !changed_viewers.is_empty() {
                let items = build_game_selector_items_from_counts(counts, lang);
                for uuid in changed_viewers {
                    if server.update_chest_gui(
                        uuid,
                        GAME_SELECTOR_WINDOW_ID,
                        GAME_SELECTOR_ROWS,
                        items.clone(),
                    ) {
                        self.selector_rendered_state.insert(uuid, (counts, lang));
                    } else {
                        stale.push((uuid, false));
                    }
                }
            }
        }

        if !stale.is_empty() {
            let mut open = self.open_selectors.write();
            for (uuid, should_close) in stale {
                self.selector_rendered_state.remove(&uuid);
                if open.remove(&uuid) && should_close {
                    server.close_window(uuid, GAME_SELECTOR_WINDOW_ID);
                }
            }
        }
    }

    fn open_game_selector_inner(
        &self,
        server: &dyn ServerHandle,
        bw_api: Option<&dyn BedwarsApi>,
        uuid: Uuid,
    ) {
        let lang = server.language();
        let counts = selector_mode_counts(bw_api);
        let items = build_game_selector_items_from_counts(counts, lang);
        if server.open_chest_gui(
            uuid,
            GAME_SELECTOR_WINDOW_ID,
            ChatComponent::from_legacy_str(lang.tr(
                "§8起床战争 · 模式选择",
                "§8BedWars • Mode Selector",
            )),
            GAME_SELECTOR_ROWS,
            items,
        ) {
            self.open_selectors.write().insert(uuid);
            self.selector_rendered_state.insert(uuid, (counts, lang));
        }
    }

    /// Renders and sends the BedWars Lobby sidebar scoreboard for `uuid`.
    pub fn update_player_scoreboard(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let lang = server.language();
        let (cfg_title, cfg_footer) = {
            let cfg = self.config.read();
            (cfg.scoreboard_title.clone(), cfg.scoreboard_footer.clone())
        };
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let online_count = server.online_player_count();
        let total_playing = bw_api.as_ref().map_or(0, |api| api.total_playing());
        let date_str = Local::now().format("%m/%d/%y").to_string();

        self.send_player_scoreboard_with_context(
            server,
            uuid,
            bw_api.as_deref(),
            lang,
            &cfg_title,
            &cfg_footer,
            online_count,
            total_playing,
            &date_str,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn send_player_scoreboard_with_context(
        &self,
        server: &dyn ServerHandle,
        uuid: Uuid,
        bw_api: Option<&dyn BedwarsApi>,
        lang: ServerLanguage,
        cfg_title: &str,
        cfg_footer: &str,
        online_count: usize,
        total_playing: usize,
        date_str: &str,
    ) {
        let stats = bw_api
            .and_then(|api| api.get_stats(uuid))
            .unwrap_or_else(|| BedwarsPlayerStats::new(uuid, ""));

        let (title, lines) = match lang {
            ServerLanguage::Zh => (
                cfg_title,
                vec![
                    format!("§7{date_str} §8大厅-1"),
                    "§1".to_string(),
                    format!("等级: §b{}★ §7[{}]", stats.level, stats.localized_prestige(lang)),
                    "§2".to_string(),
                    format!("硬币: §6{}", stats.coins),
                    format!("胜场: §a{}", stats.wins),
                    format!("最终击杀: §b{}", stats.final_kills),
                    format!("拆床数: §e{}", stats.beds_broken),
                    format!("连胜: §d{}", stats.winstreak),
                    "§3".to_string(),
                    format!("在线人数: §a{online_count} §7(游戏中: §e{total_playing}§7)"),
                    cfg_footer.to_string(),
                    "§7by a05777".to_string(),
                ],
            ),
            ServerLanguage::En => {
                let title = if cfg_title == "§e§l起床战争大厅" {
                    "§e§lBED WARS LOBBY"
                } else {
                    cfg_title
                };
                (
                    title,
                    vec![
                        format!("§7{date_str} §8Lobby-1"),
                        "§1".to_string(),
                        format!("Level: §b{}★ §7[{}]", stats.level, stats.localized_prestige(lang)),
                        "§2".to_string(),
                        format!("Coins: §6{}", stats.coins),
                        format!("Wins: §a{}", stats.wins),
                        format!("Final Kills: §b{}", stats.final_kills),
                        format!("Beds Broken: §e{}", stats.beds_broken),
                        format!("Winstreak: §d{}", stats.winstreak),
                        "§3".to_string(),
                        format!("Online: §a{online_count} §7(Playing: §e{total_playing}§7)"),
                        cfg_footer.to_string(),
                        "§7by a05777".to_string(),
                    ],
                )
            }
        };

        if self
            .last_scoreboard
            .get(&uuid)
            .is_some_and(|prev| prev.0 == title && prev.1 == lines)
        {
            return;
        }
        server.set_sidebar_scoreboard(uuid, title, &lines);
        self.last_scoreboard
            .insert(uuid, (title.to_string(), lines));
    }

    /// Refreshes sidebar scoreboards for all players currently in the lobby world, hoisting
    /// shared queries outside the loop and skipping players whose rendered sidebar is unchanged.
    pub fn refresh_all_scoreboards(&self, server: &dyn ServerHandle, services: &ServiceRegistry) {
        let (world_name, cfg_title, cfg_footer) = {
            let cfg = self.config.read();
            (
                cfg.world_name.clone(),
                cfg.scoreboard_title.clone(),
                cfg.scoreboard_footer.clone(),
            )
        };
        let lobby_players = server.online_players_in_world(&world_name);
        if lobby_players.is_empty() {
            return;
        }
        let online_count = server.online_player_count();
        let bw_api = services.get::<Arc<dyn BedwarsApi>>();
        let total_playing = bw_api.as_ref().map_or(0, |api| api.total_playing());
        let date_str = Local::now().format("%m/%d/%y").to_string();
        let lang = server.language();

        for player in lobby_players {
            self.send_player_scoreboard_with_context(
                server,
                player.uuid,
                bw_api.as_deref(),
                lang,
                &cfg_title,
                &cfg_footer,
                online_count,
                total_playing,
                &date_str,
            );
        }
    }

    /// Dispatches a lobby action triggered by clicking an NPC, hotbar item, or Selector GUI slot.
    pub fn execute_action(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        bungee: &BungeeApi,
        uuid: Uuid,
        action: &str,
    ) {
        let lang = server.language();
        let action = action.trim();
        if let Some(target_server) = action.strip_prefix("bungee:") {
            let target = target_server.trim();
            if let Err(err) = bungee.connect_player(uuid, target) {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::text(if lang.is_en() {
                        format!("Failed to connect to server {target}: {err}")
                    } else {
                        format!("无法跨服传送至 {target}：{err}")
                    })
                    .color(ChatColor::Red),
                );
            }
            return;
        }

        match action {
            "" | "none" => {}
            "statue" | "monument" => {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::from_legacy_str(lang.tr(
                        "§d§l✦ a05777 §7— §f欢迎来到 a05777MC 起床战争大厅！",
                        "§d§l✦ a05777 §7— §fWelcome to the a05777MC BedWars Lobby!",
                    )),
                );
            }
            "stats" => {
                self.send_stats_and_leaderboard(server, services, uuid);
            }
            _ if mode_for_join_action(action).is_some()
                || action == "quick_join"
                || action == "quick_buy" =>
            {
                let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
                    let _ = server.send_message(
                        uuid,
                        ChatComponent::text(lang.tr(
                            "起床战争服务当前暂不可用，请稍后再试。",
                            "BedWars service is currently unavailable. Please try again later.",
                        ))
                        .color(ChatColor::Red),
                    );
                    return;
                };

                let result = if let Some((mode, label)) = mode_for_join_action_localized(action, lang) {
                    bw_api.join_mode(uuid, mode).map(|arena| {
                        if lang.is_en() {
                            format!("Joined {label} arena: {arena}!")
                        } else {
                            format!("已加入{label}房间：{arena}！")
                        }
                    })
                } else if action == "quick_join" {
                    bw_api.quick_join(uuid).map(|arena| {
                        if lang.is_en() {
                            format!("Quick-joined BedWars arena: {arena}!")
                        } else {
                            format!("已快速加入对局：{arena}！")
                        }
                    })
                } else {
                    bw_api.open_quick_buy_editor(uuid).map(|()| {
                        lang.tr(
                            "已打开快捷购买配置界面。",
                            "Opened Quick Buy editor.",
                        )
                        .to_string()
                    })
                };

                match result {
                    Ok(msg) => {
                        let _ = server.send_message(
                            uuid,
                            ChatComponent::text(msg).color(ChatColor::Green),
                        );
                    }
                    Err(err) => {
                        let _ = server.send_message(
                            uuid,
                            ChatComponent::text(if lang.is_en() {
                                format!("Action failed: {err}")
                            } else {
                                format!("操作失败：{err}")
                            })
                            .color(ChatColor::Red),
                        );
                    }
                }
            }
            other => {
                let _ = server.send_message(
                    uuid,
                    ChatComponent::text(if lang.is_en() {
                        format!("Unknown lobby NPC action: {other}")
                    } else {
                        format!("未知的大厅 NPC 动作：{other}")
                    })
                    .color(ChatColor::Red),
                );
            }
        }
    }

    /// Formats and sends the player's BedWars lifetime stats and the Top 5 Wins leaderboard.
    pub fn send_stats_and_leaderboard(
        &self,
        server: &dyn ServerHandle,
        services: &ServiceRegistry,
        uuid: Uuid,
    ) {
        let lang = server.language();
        let Some(bw_api) = services.get::<Arc<dyn BedwarsApi>>() else {
            let _ = server.send_message(
                uuid,
                ChatComponent::text(lang.tr(
                    "起床战争战绩服务当前暂不可用。",
                    "BedWars stats service is currently unavailable.",
                ))
                .color(ChatColor::Red),
            );
            return;
        };

        let stats = bw_api
            .get_stats(uuid)
            .unwrap_or_else(|| BedwarsPlayerStats::new(uuid, lang.tr("玩家", "Player")));
        let top = bw_api.top_leaderboard(LeaderboardMetric::Wins, 5);
        let prestige = stats.localized_prestige(lang);

        let stats_msg = if lang.is_en() {
            format!(
                "§e§l=== Your BedWars Stats ===\n\
                 §7Level: §b{}★ [{}] §8| §7Coins: §6{}\n\
                 §7Wins: §a{} §8| §7Losses: §c{} §8| §7WLR: §e{:.2}\n\
                 §7Kills: §f{} §8| §7Final Kills: §b{} §8| §7FKDR: §e{:.2}\n\
                 §7Beds Broken: §e{} §8| §7Winstreak: §d{} §7(Best: {})",
                stats.level,
                prestige,
                stats.coins,
                stats.wins,
                stats.losses,
                stats.wlr(),
                stats.kills,
                stats.final_kills,
                stats.fkdr(),
                stats.beds_broken,
                stats.winstreak,
                stats.best_winstreak
            )
        } else {
            format!(
                "§e§l=== 你的起床战争战绩 ===\n\
                 §7等级: §b{}★ [{}] §8| §7硬币: §6{}\n\
                 §7胜场: §a{} §8| §7败场: §c{} §8| §7胜率(WLR): §e{:.2}\n\
                 §7击杀: §f{} §8| §7最终击杀: §b{} §8| §7FKDR: §e{:.2}\n\
                 §7拆床数: §e{} §8| §7连胜: §d{} §7(最高: {})",
                stats.level,
                prestige,
                stats.coins,
                stats.wins,
                stats.losses,
                stats.wlr(),
                stats.kills,
                stats.final_kills,
                stats.fkdr(),
                stats.beds_broken,
                stats.winstreak,
                stats.best_winstreak
            )
        };
        let _ = server.send_message(uuid, ChatComponent::from_legacy_str(&stats_msg));

        let mut lb_lines = vec![lang
            .tr("§6§l=== 胜场排行榜 Top 5 ===", "§6§l=== Top 5 Wins Leaderboard ===")
            .to_string()];
        if top.is_empty() {
            lb_lines.push(
                lang.tr("§7暂无排行榜战绩记录。", "§7No leaderboard records yet.")
                    .to_string(),
            );
        } else {
            for entry in top {
                if lang.is_en() {
                    lb_lines.push(format!(
                        "§e#{} §b[{}★] §f{} §7- §a{} Wins",
                        entry.rank, entry.level, entry.username, entry.value
                    ));
                } else {
                    lb_lines.push(format!(
                        "§e#{} §b[{}★] §f{} §7- §a{} 胜",
                        entry.rank, entry.level, entry.username, entry.value
                    ));
                }
            }
        }
        let _ = server.send_message(uuid, ChatComponent::from_legacy_str(&lb_lines.join("\n")));
    }

    /// Maps an NPC `EntityId` or `npc_id` string to its configured action.
    pub fn resolve_npc_action(&self, entity_id: EntityId, npc_id: Option<&str>) -> Option<String> {
        self.resolve_npc_action_and_location(entity_id, npc_id)
            .map(|(action, _)| action)
    }

    /// Maps an NPC `EntityId` or `npc_id` string to its `(id, action, location, scale)`.
    pub fn resolve_npc_click_target(
        &self,
        entity_id: EntityId,
        npc_id: Option<&str>,
    ) -> Option<(String, String, Location, f32)> {
        let npcs = self.npcs.read();
        npcs.iter()
            .find(|n| n.entity_id == entity_id || npc_id.is_some_and(|id| id == n.id))
            .map(|n| (n.id.clone(), n.action.clone(), n.location, n.scale))
    }

    /// Maps an NPC `EntityId` or `npc_id` string to its `(action, location)`.
    pub fn resolve_npc_action_and_location(
        &self,
        entity_id: EntityId,
        npc_id: Option<&str>,
    ) -> Option<(String, Location)> {
        self.resolve_npc_click_target(entity_id, npc_id)
            .map(|(_, action, loc, _)| (action, loc))
    }

    /// Enforces [`NPC_CLICK_COOLDOWN`] per `(uuid, npc_id)`. Returns `true` when the click is
    /// allowed and records the timestamp, or `false` when suppressed as rapid duplicate spam.
    pub fn try_acquire_npc_click_cooldown(&self, uuid: Uuid, npc_id: &str) -> bool {
        let now = Instant::now();
        let mut cooldowns = self.npc_click_cooldowns.write();
        let key = (uuid, npc_id.to_string());
        if let Some(last) = cooldowns.get(&key) {
            if now.duration_since(*last) < NPC_CLICK_COOLDOWN {
                return false;
            }
        }
        cooldowns.insert(key, now);
        true
    }

    /// Removes all NPC click cooldown entries belonging to `uuid`.
    pub fn clear_npc_click_cooldowns(&self, uuid: Uuid) {
        self.npc_click_cooldowns
            .write()
            .retain(|(player_uuid, _), _| *player_uuid != uuid);
    }

    /// Returns `true` when `player_loc` is within scaled interaction reach
    /// (`LOBBY_NPC_MAX_REACH + (scale - 1.0).max(0.0) * 1.5` blocks) of `npc_loc`.
    pub fn is_within_npc_reach(player_loc: Location, npc_loc: Location, scale: f32) -> bool {
        let clamped_scale = if scale.is_finite() {
            f64::from(scale.clamp(0.0625, 16.0))
        } else {
            1.0
        };
        let max_reach = LOBBY_NPC_MAX_REACH + (clamped_scale - 1.0).max(0.0) * 1.5;
        let dist_sq = player_loc.distance_squared(&npc_loc);
        dist_sq.is_finite() && dist_sq <= max_reach * max_reach
    }
}

fn selector_mode_counts(bw_api: Option<&dyn BedwarsApi>) -> [usize; 7] {
    [
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Custom("rush".to_string()))),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Solo)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Doubles)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Trios)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Quads)),
        bw_api.map_or(0, |a| a.online_in_mode(BedwarsMode::Custom("4v4".to_string()))),
        bw_api.map_or(0, |a| a.total_playing()),
    ]
}

/// Builds the 27-slot Game Selector GUI items from pre-queried per-mode online counts.
fn build_game_selector_items_from_counts(
    counts: [usize; 7],
    lang: ServerLanguage,
) -> Vec<(usize, ItemStack)> {
    let [rush_online, solo_online, doubles_online, trios_online, quads_online, four_v_four_online, total_playing] =
        counts;

    if lang.is_en() {
        return vec![
            (
                4,
                ItemStack::new(ITEM_FEATHER, 1, 0)
                    .with_display(
                        "§b§lBedWars • Rush Mode",
                        [
                            "§7Auto Bed-Wrap • Max Forge • Fast Bridge".to_string(),
                            format!("§7Currently Playing: §a{rush_online}"),
                            String::new(),
                            "§eClick to join Rush Mode!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                10,
                ItemStack::new(ITEM_BED, 1, 14)
                    .with_display(
                        "§c§lBedWars • Solo",
                        [
                            "§78 Teams • 1 Player Each".to_string(),
                            format!("§7Currently Playing: §a{solo_online}"),
                            String::new(),
                            "§eClick to join Solo!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                12,
                ItemStack::new(ITEM_BED, 1, 3)
                    .with_display(
                        "§b§lBedWars • Doubles",
                        [
                            "§78 Teams • 2 Players Each".to_string(),
                            format!("§7Currently Playing: §a{doubles_online}"),
                            String::new(),
                            "§eClick to join Doubles!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                14,
                ItemStack::new(ITEM_BED, 1, 4)
                    .with_display(
                        "§e§lBedWars • 4v4v4v4",
                        [
                            "§74 Teams • 4 Players Each".to_string(),
                            format!("§7Currently Playing: §a{quads_online}"),
                            String::new(),
                            "§eClick to join 4v4v4v4!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                16,
                ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
                    .with_display(
                        "§6§lQuick Join",
                        [
                            "§7Automatically join the fastest-starting arena".to_string(),
                            format!("§7Total Playing: §a{total_playing}"),
                            String::new(),
                            "§eClick to Quick Join!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                20,
                ItemStack::new(ITEM_BED, 1, 5)
                    .with_display(
                        "§a§lBedWars • 3v3v3v3",
                        [
                            "§74 Teams • 3 Players Each".to_string(),
                            format!("§7Currently Playing: §a{trios_online}"),
                            String::new(),
                            "§eClick to join 3v3v3v3!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                22,
                ItemStack::new(ITEM_EMERALD, 1, 0)
                    .with_display(
                        "§a§lStats & Leaderboard",
                        [
                            "§7View lifetime Wins, Kills, Beds & Top 5",
                            "",
                            "§eClick to view stats!",
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
            (
                24,
                ItemStack::new(ITEM_BED, 1, 10)
                    .with_display(
                        "§d§lBedWars • 4v4 Duel",
                        [
                            "§72 Teams • 4 Players Each".to_string(),
                            format!("§7Currently Playing: §a{four_v_four_online}"),
                            String::new(),
                            "§eClick to join 4v4!".to_string(),
                        ],
                    )
                    .with_hide_flags(hide_flags::ALL),
            ),
        ];
    }

    vec![
        (
            4,
            ItemStack::new(ITEM_FEATHER, 1, 0)
                .with_display(
                    "§b§l极速起床 §7(Rush)",
                    [
                        "§7自动三层包床 • 满级熔炉 • 极速搭桥".to_string(),
                        format!("§7当前在线：§a{rush_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入极速起床！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            10,
            ItemStack::new(ITEM_BED, 1, 14)
                .with_display(
                    "§c§l起床战争 · 单人模式",
                    [
                        "§78 支队伍 · 每队 1 人".to_string(),
                        format!("§7当前在线：§a{solo_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入单人模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            12,
            ItemStack::new(ITEM_BED, 1, 3)
                .with_display(
                    "§b§l起床战争 · 双人模式",
                    [
                        "§78 支队伍 · 每队 2 人".to_string(),
                        format!("§7当前在线：§a{doubles_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入双人模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            14,
            ItemStack::new(ITEM_BED, 1, 4)
                .with_display(
                    "§e§l起床战争 · 4v4v4v4",
                    [
                        "§74 支队伍 · 每队 4 人".to_string(),
                        format!("§7当前在线：§a{quads_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入 4v4v4v4 模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            16,
            ItemStack::new(ITEM_EYE_OF_ENDER, 1, 0)
                .with_display(
                    "§6§l快速加入对局",
                    [
                        "§7自动为你匹配最快开局的房间".to_string(),
                        format!("§7当前游戏人数：§a{total_playing} 人"),
                        String::new(),
                        "§e点击快速匹配！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            20,
            ItemStack::new(ITEM_BED, 1, 5)
                .with_display(
                    "§a§l起床战争 · 3v3v3v3",
                    [
                        "§74 支队伍 · 每队 3 人".to_string(),
                        format!("§7当前在线：§a{trios_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入 3v3v3v3 模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            22,
            ItemStack::new(ITEM_EMERALD, 1, 0)
                .with_display(
                    "§a§l个人战绩与排行榜",
                    [
                        "§7查看生涯胜场、击杀、拆床数据与 Top 5 排行",
                        "",
                        "§e点击查看战绩！",
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
        (
            24,
            ItemStack::new(ITEM_BED, 1, 10)
                .with_display(
                    "§d§l起床战争 · 4v4 对决",
                    [
                        "§72 支队伍 · 每队 4 人".to_string(),
                        format!("§7当前在线：§a{four_v_four_online} 人正在游玩"),
                        String::new(),
                        "§e点击加入 4v4 对决模式！".to_string(),
                    ],
                )
                .with_hide_flags(hide_flags::ALL),
        ),
    ]
}

/// Maps a lobby mode-join action to `(BedwarsMode, Chinese success label)`.
pub fn mode_for_join_action(action: &str) -> Option<(BedwarsMode, &'static str)> {
    mode_for_join_action_localized(action, ServerLanguage::Zh)
}

/// Maps a lobby mode-join action to `(BedwarsMode, localized success label)`.
pub fn mode_for_join_action_localized(
    action: &str,
    lang: ServerLanguage,
) -> Option<(BedwarsMode, &'static str)> {
    match (action, lang) {
        ("join_solo", ServerLanguage::Zh) => Some((BedwarsMode::Solo, "起床战争单人")),
        ("join_doubles", ServerLanguage::Zh) => Some((BedwarsMode::Doubles, "起床战争双人")),
        ("join_trios", ServerLanguage::Zh) => Some((BedwarsMode::Trios, "起床战争 3v3v3v3")),
        ("join_quads", ServerLanguage::Zh) => Some((BedwarsMode::Quads, "起床战争 4v4v4v4")),
        ("join_4v4", ServerLanguage::Zh) => {
            Some((BedwarsMode::Custom("4v4".to_string()), "起床战争 4v4 对决"))
        }
        ("join_rush", ServerLanguage::Zh) => {
            Some((BedwarsMode::Custom("rush".to_string()), "极速起床"))
        }
        ("join_solo", ServerLanguage::En) => Some((BedwarsMode::Solo, "BedWars Solo")),
        ("join_doubles", ServerLanguage::En) => Some((BedwarsMode::Doubles, "BedWars Doubles")),
        ("join_trios", ServerLanguage::En) => Some((BedwarsMode::Trios, "BedWars 3v3v3v3")),
        ("join_quads", ServerLanguage::En) => Some((BedwarsMode::Quads, "BedWars 4v4v4v4")),
        ("join_4v4", ServerLanguage::En) => {
            Some((BedwarsMode::Custom("4v4".to_string()), "BedWars 4v4"))
        }
        ("join_rush", ServerLanguage::En) => {
            Some((BedwarsMode::Custom("rush".to_string()), "BedWars Rush"))
        }
        _ => None,
    }
}

/// Maps a slot index inside the 27-slot Game Selector Chest GUI (`window_id = 40`) to an action.
pub fn selector_action_for_slot(slot: i16) -> Option<&'static str> {
    match slot {
        4 => Some("join_rush"),
        10 => Some("join_solo"),
        12 => Some("join_doubles"),
        14 => Some("join_quads"),
        16 => Some("quick_join"),
        20 => Some("join_trios"),
        22 => Some("stats"),
        24 => Some("join_4v4"),
        _ => None,
    }
}

fn render_npc_hologram_lines(
    base: &[String],
    action: &str,
    bw_api: Option<&dyn BedwarsApi>,
    lang: ServerLanguage,
) -> Vec<String> {
    let mut lines = base.to_vec();
    let count = if let Some((mode, _)) = mode_for_join_action(action) {
        Some(bw_api.map_or(0, |a| a.online_in_mode(mode)))
    } else if action == "quick_join" {
        Some(bw_api.map_or(0, |a| a.total_playing()))
    } else {
        None
    };
    if let Some(n) = count {
        lines.push(if lang.is_en() {
            format!("§a{n} Playing")
        } else {
            format!("§a{n} 人正在游玩")
        });
    }
    lines
}

fn look_angles(from: Location, to: Location) -> (f32, f32) {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let dz = to.z - from.z;
    let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
    let yaw = ((-dx).atan2(dz).to_degrees()) as f32;
    let pitch = (-(dy.atan2(horiz)).to_degrees()) as f32;
    (yaw, pitch)
}

fn angle_to_byte(deg: f32) -> i8 {
    (deg.rem_euclid(360.0) * (256.0 / 360.0)).floor() as u8 as i8
}
