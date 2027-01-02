//! Live read-only world NPC playback engine with speed control, scrubbing, pause/resume,
//! teleport cycling, ActionBar progress bar, bilingual sidebar scoreboard, and clean teardown.

use crate::config::ReplayConfig;
use crate::format::{CompactItem, EntityActionKind, ReplayFile, ReplayFrame};
use crate::i18n;
use a05777mc_plugin::{LobbyApi, LobbyKind, ReplayParticipantSeed, ServerHandle, ServiceRegistry};
use a05777mc_types::{
    hide_flags, BlockPos, BlockState, EntityId, GameMode, ItemStack, Location, NpcSpec,
    ServerLanguage,
};
use dashmap::DashMap;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Supported playback speeds in ascending order.
pub const PLAYBACK_SPEEDS: [f32; 5] = [0.25, 0.5, 1.0, 2.0, 4.0];

/// Player inventory window (`window_id = 0`) hotbar slot indices for playback controls.
pub const HOTBAR_SLOT_TELEPORT: usize = 36; // Hotbar 0
pub const HOTBAR_SLOT_REWIND: usize = 38; // Hotbar 2
pub const HOTBAR_SLOT_SLOWER: usize = 39; // Hotbar 3
pub const HOTBAR_SLOT_PAUSE: usize = 40; // Hotbar 4
pub const HOTBAR_SLOT_FASTER: usize = 41; // Hotbar 5
pub const HOTBAR_SLOT_FORWARD: usize = 42; // Hotbar 6
pub const HOTBAR_SLOT_EXIT: usize = 44; // Hotbar 8

/// MC 1.8.9 item IDs for the interactive playback control hotbar.
pub const ITEM_ARROW: i16 = 262;
pub const ITEM_COMPASS: i16 = 345;
pub const ITEM_GLOWSTONE_DUST: i16 = 348;
pub const ITEM_SUGAR: i16 = 353;
pub const ITEM_BED: i16 = 355;
pub const ITEM_BLAZE_POWDER: i16 = 377;
pub const ITEM_EMERALD: i16 = 388;
pub const ITEM_REDSTONE_BLOCK: i16 = 152;

/// Interactive playback control action triggered from the hotbar.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PlaybackControl {
    TeleportNext,
    Rewind,
    Slower,
    TogglePause,
    Faster,
    FastForward,
    Exit,
}

impl PlaybackControl {
    pub const fn from_item_id(item_id: i16) -> Option<Self> {
        match item_id {
            ITEM_COMPASS => Some(Self::TeleportNext),
            ITEM_ARROW => Some(Self::Rewind),
            ITEM_SUGAR => Some(Self::Slower),
            ITEM_EMERALD | ITEM_REDSTONE_BLOCK => Some(Self::TogglePause),
            ITEM_GLOWSTONE_DUST => Some(Self::Faster),
            ITEM_BLAZE_POWDER => Some(Self::FastForward),
            ITEM_BED => Some(Self::Exit),
            _ => None,
        }
    }
}

/// Live state for a single replayed participant NPC inside a playback world.
pub struct PlaybackNpc {
    pub seed: ReplayParticipantSeed,
    pub entity_id: EntityId,
    pub initial_location: Location,
    pub location: Location,
    pub flags: u8,
    pub equipment: [Option<CompactItem>; 5],
}

/// Active live replay playback session for one viewer.
pub struct PlaybackSession {
    pub session_id: u64,
    pub viewer: Uuid,
    pub replay_world: String,
    pub replay: ReplayFile,
    /// Map from tick -> slice index into `replay.frames` for O(1) frame lookup during 20 Hz stepping.
    frame_by_tick: HashMap<u32, usize>,
    pub npcs: Vec<PlaybackNpc>,
    /// Participants that have received `EntityStatus(3)` (Death) on their current NPC entity ID,
    /// mapped as `participant_idx -> (death_tick, death_location)`. Clients permanently discard
    /// dead entities across `1.8.9`–`26.4`, so we respawn a fresh NPC entity on subsequent respawn
    /// activity or any timeline seek.
    dead_npcs: HashMap<u16, (u32, Location)>,
    /// Monotonic counter used to assign fresh unique `NpcSpec.id` values on NPC respawn.
    npc_respawn_seq: u64,
    /// Number of replay ticks currently applied (`frames` with `tick < applied_ticks` are active).
    pub applied_ticks: u32,
    pub speed_idx: usize,
    pub speed_accumulator: f64,
    pub paused: bool,
    pub ended_notified: bool,
    pub follow_idx: usize,
    pub server_ticks_elapsed: u64,
    pub return_world: String,
    pub return_loc: Location,
    pub return_lobby_kind: Option<LobbyKind>,
    pub return_gamemode: GameMode,
    pub show_lock_info: bool,
}

impl PlaybackSession {
    pub fn speed(&self) -> f32 {
        PLAYBACK_SPEEDS[self.speed_idx]
    }

    pub fn current_tick(&self) -> u32 {
        self.applied_ticks
    }

    pub fn duration_ticks(&self) -> u32 {
        self.replay.header.duration_ticks
    }

    /// Applies the single frame at `tick` (if any) in forward playback order.
    fn apply_tick_forward(&mut self, server: &dyn ServerHandle, tick: u32) {
        let Some(&frame_idx) = self.frame_by_tick.get(&tick) else {
            return;
        };
        let frame = &self.replay.frames[frame_idx];
        for delta in &frame.players {
            let idx_usize = usize::from(delta.idx);
            let Some(npc) = self.npcs.get_mut(idx_usize) else {
                continue;
            };
            let mut next_loc = npc.location;
            let mut moved = false;
            if let Some([x, y, z]) = delta.pos {
                next_loc.x = x;
                next_loc.y = y;
                next_loc.z = z;
                moved = true;
            }
            if let Some([yaw, pitch]) = delta.rot {
                next_loc.yaw = yaw;
                next_loc.pitch = pitch;
                moved = true;
            }
            if let Some(on_ground) = delta.on_ground {
                next_loc.on_ground = on_ground;
                moved = true;
            }

            // If this NPC previously received `EntityStatus(3)` (Death), respawn a fresh entity
            // once the participant moves/acts after the 20-tick death animation OR teleports
            // > 4.0 blocks away from their death position (e.g. BedWars respawn).
            let mut respawned = false;
            if let Some(&(death_tick, death_loc)) = self.dead_npcs.get(&delta.idx) {
                let moved_after_death = moved && tick > death_tick.saturating_add(20);
                let teleported_away = delta.pos.is_some() && {
                    let dx = next_loc.x - death_loc.x;
                    let dy = next_loc.y - death_loc.y;
                    let dz = next_loc.z - death_loc.z;
                    (dx * dx + dy * dy + dz * dz) > 16.0
                };
                if moved_after_death || teleported_away {
                    respawn_npc_in_place(
                        npc,
                        &mut self.npc_respawn_seq,
                        self.session_id,
                        idx_usize,
                        &self.replay_world,
                        next_loc,
                        server,
                    );
                    self.dead_npcs.remove(&delta.idx);
                    respawned = true;
                }
            }

            if respawned {
                if let Some(flags) = delta.flags {
                    npc.flags = flags;
                }
                for eq in &delta.equipment {
                    if (0..5).contains(&eq.slot) {
                        npc.equipment[eq.slot as usize] = eq.item.clone();
                    }
                }
                server.move_npc(npc.entity_id, npc.location);
                server.set_npc_flags(npc.entity_id, npc.flags);
                for slot in 0..5 {
                    if let Some(ref item) = npc.equipment[slot] {
                        server.set_npc_equipment(
                            npc.entity_id,
                            slot as i16,
                            Some(item.to_item_stack()),
                        );
                    }
                }
            } else {
                if moved {
                    npc.location = next_loc;
                    server.move_npc(npc.entity_id, npc.location);
                }
                if let Some(flags) = delta.flags {
                    npc.flags = flags;
                    server.set_npc_flags(npc.entity_id, flags);
                }
                for eq in &delta.equipment {
                    if (0..5).contains(&eq.slot) {
                        let s = eq.slot as usize;
                        npc.equipment[s] = eq.item.clone();
                        server.set_npc_equipment(
                            npc.entity_id,
                            eq.slot,
                            eq.item.as_ref().map(CompactItem::to_item_stack),
                        );
                    }
                }
            }
        }

        if frame.blocks.len() == 1 {
            let b = frame.blocks[0];
            server.set_block_in(&self.replay_world, b.pos, BlockState(b.new_raw));
        } else if frame.blocks.len() > 1 {
            let batch: Vec<(BlockPos, BlockState)> = frame
                .blocks
                .iter()
                .map(|b| (b.pos, BlockState(b.new_raw)))
                .collect();
            server.set_blocks_batch(&self.replay_world, &batch);
        }

        for act in &frame.actions {
            let Some(npc) = self.npcs.get(usize::from(act.idx)) else {
                continue;
            };
            match act.kind {
                EntityActionKind::Animation(anim) => {
                    server.send_entity_animation(&self.replay_world, npc.entity_id, anim);
                }
                EntityActionKind::Status(status) => {
                    server.send_entity_status(&self.replay_world, npc.entity_id, status);
                    if status == 3 {
                        self.dead_npcs.insert(act.idx, (tick, npc.location));
                    }
                }
            }
        }
    }

    /// Seeks cleanly to `target_applied` (`0..=duration_ticks`), reverting block changes in reverse
    /// order on rewind or applying them in forward order on fast-forward, and synchronizing every
    /// NPC's exact position, flags, and 5 equipment slots at `target_applied`.
    pub fn seek_to(&mut self, server: &dyn ServerHandle, target_applied: u32) {
        let clamped = target_applied.min(self.duration_ticks());
        let prev = self.applied_ticks;

        if clamped < prev {
            // Rewind: revert all blocks in frames with `clamped <= frame.tick < prev` in reverse order.
            let mut updates: Vec<(BlockPos, BlockState)> = Vec::new();
            let mut pos_idx: HashMap<BlockPos, usize> = HashMap::new();
            for frame in self.replay.frames.iter().rev() {
                if frame.tick >= prev {
                    continue;
                }
                if frame.tick < clamped {
                    break;
                }
                for b in frame.blocks.iter().rev() {
                    let state = BlockState(b.old_raw);
                    if let Some(&i) = pos_idx.get(&b.pos) {
                        updates[i].1 = state;
                    } else {
                        pos_idx.insert(b.pos, updates.len());
                        updates.push((b.pos, state));
                    }
                }
            }
            apply_block_updates(server, &self.replay_world, &updates);
        } else if clamped > prev {
            // Fast-forward: apply all blocks in frames with `prev <= frame.tick < clamped` in forward order.
            let mut updates: Vec<(BlockPos, BlockState)> = Vec::new();
            let mut pos_idx: HashMap<BlockPos, usize> = HashMap::new();
            for frame in &self.replay.frames {
                if frame.tick < prev {
                    continue;
                }
                if frame.tick >= clamped {
                    break;
                }
                for b in &frame.blocks {
                    let state = BlockState(b.new_raw);
                    if let Some(&i) = pos_idx.get(&b.pos) {
                        updates[i].1 = state;
                    } else {
                        pos_idx.insert(b.pos, updates.len());
                        updates.push((b.pos, state));
                    }
                }
            }
            apply_block_updates(server, &self.replay_world, &updates);
        }

        // Reconstruct exact participant states at `clamped` (frames with `tick < clamped`).
        let mut target_locs: Vec<Location> = self.npcs.iter().map(|n| n.initial_location).collect();
        let mut target_flags: Vec<u8> = vec![0; self.npcs.len()];
        let mut target_eq: Vec<[Option<CompactItem>; 5]> =
            vec![[None, None, None, None, None]; self.npcs.len()];

        for frame in &self.replay.frames {
            if frame.tick >= clamped {
                break;
            }
            for delta in &frame.players {
                let idx = usize::from(delta.idx);
                if idx >= self.npcs.len() {
                    continue;
                }
                if let Some([x, y, z]) = delta.pos {
                    target_locs[idx].x = x;
                    target_locs[idx].y = y;
                    target_locs[idx].z = z;
                }
                if let Some([yaw, pitch]) = delta.rot {
                    target_locs[idx].yaw = yaw;
                    target_locs[idx].pitch = pitch;
                }
                if let Some(og) = delta.on_ground {
                    target_locs[idx].on_ground = og;
                }
                if let Some(f) = delta.flags {
                    target_flags[idx] = f;
                }
                for eq in &delta.equipment {
                    if (0..5).contains(&eq.slot) {
                        target_eq[idx][eq.slot as usize] = eq.item.clone();
                    }
                }
            }
        }

        let dead_set: HashSet<u16> = self.dead_npcs.drain().map(|(k, _)| k).collect();

        for (i, npc) in self.npcs.iter_mut().enumerate() {
            let was_dead = u16::try_from(i).is_ok_and(|p_idx| dead_set.contains(&p_idx));
            if was_dead {
                respawn_npc_in_place(
                    npc,
                    &mut self.npc_respawn_seq,
                    self.session_id,
                    i,
                    &self.replay_world,
                    target_locs[i],
                    server,
                );
                server.move_npc(npc.entity_id, npc.location);
                npc.flags = target_flags[i];
                server.set_npc_flags(npc.entity_id, npc.flags);
                for slot in 0..5 {
                    npc.equipment[slot] = target_eq[i][slot].clone();
                    if let Some(ref item) = npc.equipment[slot] {
                        server.set_npc_equipment(
                            npc.entity_id,
                            slot as i16,
                            Some(item.to_item_stack()),
                        );
                    }
                }
            } else {
                npc.location = target_locs[i];
                server.move_npc(npc.entity_id, npc.location);
                if npc.flags != target_flags[i] {
                    npc.flags = target_flags[i];
                    server.set_npc_flags(npc.entity_id, npc.flags);
                }
                for slot in 0..5 {
                    if npc.equipment[slot] != target_eq[i][slot] {
                        npc.equipment[slot] = target_eq[i][slot].clone();
                        server.set_npc_equipment(
                            npc.entity_id,
                            slot as i16,
                            npc.equipment[slot].as_ref().map(CompactItem::to_item_stack),
                        );
                    }
                }
            }
        }

        self.applied_ticks = clamped;
        self.speed_accumulator = 0.0;
        if clamped < self.duration_ticks() {
            self.ended_notified = false;
        }
    }

    /// Sends the live ActionBar progress line to the viewer.
    pub fn send_action_bar(&self, server: &dyn ServerHandle) {
        let bar = i18n::format_action_bar(
            self.applied_ticks,
            self.duration_ticks(),
            self.speed(),
            self.paused,
        );
        let _ = server.send_action_bar(self.viewer, bar);
    }

    /// Sends or refreshes the bilingual sidebar scoreboard for the viewer.
    pub fn update_scoreboard(&self, server: &dyn ServerHandle, footer: &str) {
        let (title, lines) = i18n::format_playback_scoreboard(
            server.language(),
            &self.replay.header,
            self.applied_ticks,
            self.speed(),
            self.paused,
            footer,
            self.show_lock_info,
        );
        server.set_sidebar_scoreboard(self.viewer, &title, &lines);
    }
}

fn apply_block_updates(server: &dyn ServerHandle, world: &str, updates: &[(BlockPos, BlockState)]) {
    if updates.len() == 1 {
        server.set_block_in(world, updates[0].0, updates[0].1);
    } else if updates.len() > 1 {
        server.set_blocks_batch(world, updates);
    }
}

fn build_participant_npc_spec(
    session_id: u64,
    idx: usize,
    respawn_seq: u64,
    seed: &ReplayParticipantSeed,
    replay_world: &str,
    loc: Location,
) -> NpcSpec {
    let short_name: String = seed.username.chars().take(16).collect();
    let npc_id = if respawn_seq == 0 {
        format!("replay_{session_id}_p_{idx}")
    } else {
        format!("replay_{session_id}_p_{idx}_r{respawn_seq}")
    };
    let mut spec = NpcSpec::new(npc_id, short_name, replay_world.to_string(), loc);
    spec.skin_value = seed.skin_value.clone();
    spec.skin_signature = seed.skin_signature.clone();
    spec.look_at_players = false;
    spec
}

fn respawn_npc_in_place(
    npc: &mut PlaybackNpc,
    npc_respawn_seq: &mut u64,
    session_id: u64,
    idx: usize,
    replay_world: &str,
    loc: Location,
    server: &dyn ServerHandle,
) {
    server.despawn_npc(npc.entity_id);
    *npc_respawn_seq = npc_respawn_seq.saturating_add(1);
    let spec = build_participant_npc_spec(
        session_id,
        idx,
        *npc_respawn_seq,
        &npc.seed,
        replay_world,
        loc,
    );
    npc.entity_id = server.spawn_npc(spec);
    npc.location = loc;
}

/// RAII guard guaranteeing a viewer's in-flight startup reservation is always released on early
/// return or panic if the session is not committed to `sessions_by_viewer`.
struct StartingViewerGuard<'a> {
    starting_viewers: &'a Mutex<HashSet<Uuid>>,
    viewer: Uuid,
    active: bool,
}

impl StartingViewerGuard<'_> {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for StartingViewerGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            self.starting_viewers.lock().remove(&self.viewer);
        }
    }
}

/// Manages all active live replay playback sessions.
pub struct PlaybackManager {
    sessions_by_viewer: DashMap<Uuid, Arc<Mutex<PlaybackSession>>>,
    starting_viewers: Mutex<HashSet<Uuid>>,
    replay_worlds: DashMap<String, Uuid>,
    next_session_id: AtomicU64,
}

impl Default for PlaybackManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackManager {
    pub fn new() -> Self {
        Self {
            sessions_by_viewer: DashMap::new(),
            starting_viewers: Mutex::new(HashSet::new()),
            replay_worlds: DashMap::new(),
            next_session_id: AtomicU64::new(1),
        }
    }

    pub fn is_watching(&self, viewer: Uuid) -> bool {
        self.sessions_by_viewer.contains_key(&viewer)
            || self.starting_viewers.lock().contains(&viewer)
    }

    pub fn is_replay_world(&self, world: &str) -> bool {
        self.replay_worlds.contains_key(world)
    }

    pub fn active_count(&self) -> usize {
        self.sessions_by_viewer.len()
    }

    pub fn viewer_replay_world(&self, viewer: Uuid) -> Option<String> {
        let session = self.sessions_by_viewer.get(&viewer)?.value().clone();
        let guard = session.lock();
        Some(guard.replay_world.clone())
    }

    /// Starts a live playback session for `viewer`, loading the template world read-only,
    /// spawning participant NPCs, equipping the interactive hotbar, and initializing HUD elements.
    pub fn start_session(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        config: &ReplayConfig,
        viewer: Uuid,
        replay: ReplayFile,
        show_lock_info: bool,
    ) -> Result<String, String> {
        let lang = server.language();

        // Atomically reserve a startup slot for `viewer` BEFORE loading the world or spawning NPCs
        // so concurrent `start_session` calls can never leak a `replay_*` world or overshoot
        // `max_concurrent_playbacks`.
        let mut start_guard = {
            let mut starting = self.starting_viewers.lock();
            if self.sessions_by_viewer.contains_key(&viewer) || starting.contains(&viewer) {
                return Err(i18n::err_already_watching(lang));
            }
            if self.sessions_by_viewer.len() + starting.len() >= config.max_concurrent_playbacks {
                return Err(i18n::err_max_playbacks(lang));
            }
            starting.insert(viewer);
            StartingViewerGuard {
                starting_viewers: &self.starting_viewers,
                viewer,
                active: true,
            }
        };

        let Some(player) = server.get_player(viewer) else {
            return Err(lang
                .tr("§c玩家不在线。", "§cPlayer is not online.")
                .to_string());
        };

        let session_id = self.next_session_id.fetch_add(1, Ordering::Relaxed);
        let replay_world = format!("replay_{session_id}");
        let template_path = Path::new(&replay.header.template_dir);

        if let Err(err) = server.load_world_readonly(&replay_world, template_path, "empty") {
            return Err(if lang.is_en() {
                format!("§cFailed to load replay map '{}': {err}", replay.header.map_name)
            } else {
                format!("§c无法加载回放地图 '{}'：{err}", replay.header.map_name)
            });
        }

        let return_lobby_kind = services
            .and_then(|svc| svc.get::<Arc<dyn LobbyApi>>())
            .and_then(|lobby| lobby.lobby_kind_of(&player.world));

        let initial_locs = compute_initial_participant_locations(
            &replay.header.participants,
            &replay.frames,
            server.world_spawn_location(&replay_world),
        );
        let viewer_spawn = initial_locs
            .first()
            .map(|loc| Location::new(loc.x, loc.y + 3.0, loc.z, loc.yaw, 20.0, false))
            .unwrap_or_else(|| {
                server
                    .world_spawn_location(&replay_world)
                    .unwrap_or(Location::new(0.5, 68.0, 0.5, 0.0, 20.0, false))
            });

        let mut frame_by_tick = HashMap::with_capacity(replay.frames.len());
        for (i, f) in replay.frames.iter().enumerate() {
            frame_by_tick.insert(f.tick, i);
        }

        let speed_idx = nearest_speed_index(config.default_playback_speed);

        let mut npcs = Vec::with_capacity(replay.header.participants.len());
        for (idx, seed) in replay.header.participants.iter().enumerate() {
            let loc = initial_locs[idx];
            let spec = build_participant_npc_spec(session_id, idx, 0, seed, &replay_world, loc);
            let entity_id = server.spawn_npc(spec);
            npcs.push(PlaybackNpc {
                seed: seed.clone(),
                entity_id,
                initial_location: loc,
                location: loc,
                flags: 0,
                equipment: [None, None, None, None, None],
            });
        }

        let header_clone = replay.header.clone();
        let session = Arc::new(Mutex::new(PlaybackSession {
            session_id,
            viewer,
            replay_world: replay_world.clone(),
            replay,
            frame_by_tick,
            npcs,
            dead_npcs: HashMap::new(),
            npc_respawn_seq: 0,
            applied_ticks: 0,
            speed_idx,
            speed_accumulator: 0.0,
            paused: false,
            ended_notified: false,
            follow_idx: 0,
            server_ticks_elapsed: 0,
            return_world: player.world.clone(),
            return_loc: player.location,
            return_lobby_kind,
            return_gamemode: player.gamemode,
            show_lock_info,
        }));

        // Atomically promote reservation -> active session BEFORE transfer so
        // `PlayerWorldChangeEvent` sees the entering world accurately and capacity never dips.
        {
            let mut starting = self.starting_viewers.lock();
            self.sessions_by_viewer.insert(viewer, Arc::clone(&session));
            self.replay_worlds.insert(replay_world.clone(), viewer);
            starting.remove(&viewer);
            start_guard.disarm();
        }

        server.anticheat_movement_exempt_ticks(viewer, 40);
        if !server.transfer_player_world(viewer, &replay_world, viewer_spawn) {
            // Rollback cleanly.
            self.sessions_by_viewer.remove(&viewer);
            self.replay_worlds.remove(&replay_world);
            let guard = session.lock();
            for npc in &guard.npcs {
                server.despawn_npc(npc.entity_id);
            }
            drop(guard);
            let _ = server.unload_world(&replay_world);
            return Err(lang
                .tr("§c传送进入回放世界失败。", "§cFailed to transfer into replay world.")
                .to_string());
        }

        let _ = server.set_gamemode(viewer, GameMode::Adventure);
        server.set_player_flight(viewer, true, true);
        server.set_invisible(viewer, true);
        server.anticheat_movement_exempt_ticks(viewer, 40);
        server.clear_potion_effects(viewer);
        server.set_health(viewer, 20.0, 20);
        server.set_fire_ticks(viewer, 0);
        server.clear_inventory(viewer);
        equip_control_hotbar(server, viewer, lang, false);
        server.set_held_slot(viewer, 0);

        {
            let guard = session.lock();
            guard.send_action_bar(server);
            guard.update_scoreboard(server, &config.scoreboard_footer);
        }
        let _ = server.send_message(viewer, i18n::info_playback_started(lang, &header_clone));
        Ok(replay_world)
    }

    /// Advances all active playback sessions by 1 server tick (20 Hz).
    pub fn tick(&self, server: &dyn ServerHandle, config: &ReplayConfig) {
        let sessions: Vec<Arc<Mutex<PlaybackSession>>> = self
            .sessions_by_viewer
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();

        for session_arc in sessions {
            let mut s = session_arc.lock();
            s.server_ticks_elapsed = s.server_ticks_elapsed.saturating_add(1);

            let mut reached_end_now = false;
            let mut advanced_any = false;

            if !s.paused {
                let dur = s.duration_ticks();
                if s.applied_ticks >= dur {
                    s.paused = true;
                    if !s.ended_notified {
                        s.ended_notified = true;
                        reached_end_now = true;
                    }
                } else {
                    s.speed_accumulator += f64::from(s.speed());
                    while s.speed_accumulator >= 1.0 && s.applied_ticks < dur {
                        s.speed_accumulator -= 1.0;
                        let tick_to_apply = s.applied_ticks;
                        s.apply_tick_forward(server, tick_to_apply);
                        s.applied_ticks = s.applied_ticks.saturating_add(1);
                        advanced_any = true;
                    }
                    if s.applied_ticks >= dur {
                        s.paused = true;
                        if !s.ended_notified {
                            s.ended_notified = true;
                            reached_end_now = true;
                        }
                    }
                }
            }

            if reached_end_now {
                let lang = server.language();
                update_pause_hotbar_item(server, s.viewer, lang, true);
                s.send_action_bar(server);
                s.update_scoreboard(server, &config.scoreboard_footer);
                let _ = server.send_message(s.viewer, i18n::info_playback_ended(lang));
            } else {
                let interval = config.actionbar_update_interval_ticks.max(1);
                if s.server_ticks_elapsed % interval == 0 {
                    s.send_action_bar(server);
                }
                if advanced_any && s.server_ticks_elapsed % 10 == 0 {
                    s.update_scoreboard(server, &config.scoreboard_footer);
                }
            }
        }
    }

    /// Executes an interactive playback hotbar action for `viewer`.
    /// Returns `true` if the viewer requested exit (caller should invoke [`Self::stop_session`]).
    pub fn handle_control(
        &self,
        server: &dyn ServerHandle,
        config: &ReplayConfig,
        viewer: Uuid,
        control: PlaybackControl,
    ) -> bool {
        let Some(session_arc) = self
            .sessions_by_viewer
            .get(&viewer)
            .map(|e| Arc::clone(e.value()))
        else {
            return false;
        };
        let lang = server.language();

        if control == PlaybackControl::Exit {
            return true;
        }

        let mut s = session_arc.lock();
        let sound_loc = server
            .get_player(viewer)
            .map_or(Location::default(), |p| p.location);
        server.play_sound(viewer, "random.click", sound_loc, 0.7, 1.2);

        match control {
            PlaybackControl::TeleportNext => {
                if !s.npcs.is_empty() {
                    let idx = s.follow_idx % s.npcs.len();
                    s.follow_idx = (idx + 1) % s.npcs.len();
                    let target_loc = s.npcs[idx].location;
                    let target_name = s.npcs[idx].seed.username.clone();
                    let dest = Location::new(
                        target_loc.x,
                        target_loc.y + 1.5,
                        target_loc.z,
                        target_loc.yaw,
                        target_loc.pitch,
                        false,
                    );
                    server.anticheat_movement_exempt_ticks(viewer, 20);
                    let _ = server.teleport_player(viewer, dest);
                    let _ = server.send_message(
                        viewer,
                        i18n::info_teleported_to_player(lang, &target_name),
                    );
                }
            }
            PlaybackControl::Rewind => {
                let target = s.applied_ticks.saturating_sub(config.scrub_ticks);
                s.seek_to(server, target);
                let secs = config.scrub_ticks / 20;
                s.send_action_bar(server);
                s.update_scoreboard(server, &config.scoreboard_footer);
                let _ = server.send_message(
                    viewer,
                    i18n::info_scrubbed(lang, false, secs, s.applied_ticks),
                );
            }
            PlaybackControl::FastForward => {
                let target = s
                    .applied_ticks
                    .saturating_add(config.scrub_ticks)
                    .min(s.duration_ticks());
                s.seek_to(server, target);
                let secs = config.scrub_ticks / 20;
                s.send_action_bar(server);
                s.update_scoreboard(server, &config.scoreboard_footer);
                let _ = server.send_message(
                    viewer,
                    i18n::info_scrubbed(lang, true, secs, s.applied_ticks),
                );
            }
            PlaybackControl::Slower => {
                s.speed_idx = s.speed_idx.saturating_sub(1);
                let spd = s.speed();
                s.send_action_bar(server);
                s.update_scoreboard(server, &config.scoreboard_footer);
                let _ = server.send_message(viewer, i18n::info_speed_changed(lang, spd));
            }
            PlaybackControl::Faster => {
                s.speed_idx = (s.speed_idx + 1).min(PLAYBACK_SPEEDS.len() - 1);
                let spd = s.speed();
                s.send_action_bar(server);
                s.update_scoreboard(server, &config.scoreboard_footer);
                let _ = server.send_message(viewer, i18n::info_speed_changed(lang, spd));
            }
            PlaybackControl::TogglePause => {
                if s.paused {
                    // If already at end, restart cleanly from tick 0 on Resume!
                    if s.applied_ticks >= s.duration_ticks() {
                        s.seek_to(server, 0);
                    }
                    s.paused = false;
                } else {
                    s.paused = true;
                }
                let paused = s.paused;
                update_pause_hotbar_item(server, viewer, lang, paused);
                s.send_action_bar(server);
                s.update_scoreboard(server, &config.scoreboard_footer);
                let _ = server.send_message(viewer, i18n::info_paused(lang, paused));
            }
            PlaybackControl::Exit => unreachable!(),
        }
        false
    }

    /// Cleanly tears down `viewer`'s playback session: despawns all NPCs, clears scoreboard,
    /// flight, invisibility, and inventory, optionally transfers viewer back to lobby, and unloads
    /// the replay world once empty.
    pub fn stop_session(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        config: &ReplayConfig,
        viewer: Uuid,
        transfer_back: bool,
        notify_viewer: bool,
    ) -> bool {
        self.stop_session_with_destination(
            server,
            services,
            config,
            viewer,
            transfer_back,
            notify_viewer,
            None,
        )
    }

    /// Internal teardown helper accepting the destination world for unmanaged exits (such as
    /// `/hub`, `/lobby`, or external world transfers) so `return_gamemode` is only restored when
    /// NOT entering a lobby world (allowing `LobbyPlugin` at `High` priority to apply `Adventure`
    /// + Lobby hotbar/scoreboard cleanly right after).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn stop_session_with_destination(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        config: &ReplayConfig,
        viewer: Uuid,
        transfer_back: bool,
        notify_viewer: bool,
        destination_world: Option<&str>,
    ) -> bool {
        let Some((_, session_arc)) = self.sessions_by_viewer.remove(&viewer) else {
            return false;
        };

        let (replay_world, npc_ids, return_world, return_loc, return_lobby_kind, return_gamemode) = {
            let guard = session_arc.lock();
            let ids: Vec<EntityId> = guard.npcs.iter().map(|n| n.entity_id).collect();
            (
                guard.replay_world.clone(),
                ids,
                guard.return_world.clone(),
                guard.return_loc,
                guard.return_lobby_kind,
                guard.return_gamemode,
            )
        };
        self.replay_worlds.remove(&replay_world);

        for eid in npc_ids {
            server.despawn_npc(eid);
        }

        // Restore viewer state while online (skip if quitting and already removed, though clearing is safe).
        server.clear_sidebar_scoreboard(viewer);
        server.set_player_flight(viewer, false, false);
        server.set_invisible(viewer, false);
        server.clear_inventory(viewer);
        server.clear_potion_effects(viewer);

        let entering_lobby_world = !transfer_back && {
            let current_world = server.player_world(viewer);
            let target_world = destination_world.or(current_world.as_deref());
            target_world.is_some_and(|w| {
                services
                    .and_then(|svc| svc.get::<Arc<dyn LobbyApi>>())
                    .is_some_and(|lobby| lobby.is_lobby_world(w))
            })
        };
        if !entering_lobby_world {
            let _ = server.set_gamemode(viewer, return_gamemode);
        }

        if transfer_back {
            server.anticheat_movement_exempt_ticks(viewer, 40);
            let mut transferred = false;
            if let Some(lobby) = services.and_then(|svc| svc.get::<Arc<dyn LobbyApi>>()) {
                transferred = match return_lobby_kind {
                    Some(kind) => lobby.send_to_lobby(server, viewer, kind),
                    None => lobby.send_to_lobby_world(server, viewer),
                };
            }
            if !transferred && !return_world.is_empty() && return_world != replay_world {
                transferred = server.transfer_player_world(viewer, &return_world, return_loc);
            }
            if !transferred {
                let _ = server.transfer_player_world(
                    viewer,
                    &config.fallback_lobby_world,
                    config.fallback_lobby_spawn.to_location(),
                );
            }
            if notify_viewer {
                let _ = server.send_message(viewer, i18n::info_playback_left(server.language()));
            }
        }

        // Unload replay world once no other online player remains inside it.
        let other_players_present = server
            .online_players_in_world(&replay_world)
            .into_iter()
            .any(|p| p.uuid != viewer);
        if !other_players_present {
            let _ = server.unload_world(&replay_world);
        }
        true
    }

    /// Stops all active playback sessions cleanly (e.g. during `on_disable`).
    pub fn stop_all(
        &self,
        server: &dyn ServerHandle,
        services: Option<&ServiceRegistry>,
        config: &ReplayConfig,
    ) {
        let viewers: Vec<Uuid> = self.sessions_by_viewer.iter().map(|e| *e.key()).collect();
        for viewer in viewers {
            self.stop_session(server, services, config, viewer, true, false);
        }
    }

    /// Inspects a viewer's current playback state `(applied_ticks, speed, paused, npc_entity_ids)`.
    pub fn session_snapshot(&self, viewer: Uuid) -> Option<(u32, f32, bool, Vec<EntityId>)> {
        let session = self.sessions_by_viewer.get(&viewer)?.value().clone();
        let guard = session.lock();
        Some((
            guard.applied_ticks,
            guard.speed(),
            guard.paused,
            guard.npcs.iter().map(|n| n.entity_id).collect(),
        ))
    }
}

fn nearest_speed_index(speed: f32) -> usize {
    let mut best_idx = 2; // 1.0x
    let mut best_diff = f32::MAX;
    for (i, &cand) in PLAYBACK_SPEEDS.iter().enumerate() {
        let diff = (cand - speed).abs();
        if diff < best_diff {
            best_diff = diff;
            best_idx = i;
        }
    }
    best_idx
}

fn compute_initial_participant_locations(
    participants: &[ReplayParticipantSeed],
    frames: &[ReplayFrame],
    fallback_spawn: Option<Location>,
) -> Vec<Location> {
    let default_loc = fallback_spawn.unwrap_or(Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true));
    let mut found: Vec<Option<Location>> = vec![None; participants.len()];
    let mut remaining = participants.len();

    for frame in frames {
        if remaining == 0 {
            break;
        }
        for delta in &frame.players {
            let idx = usize::from(delta.idx);
            if idx < found.len() && found[idx].is_none() {
                if let Some([x, y, z]) = delta.pos {
                    let [yaw, pitch] = delta.rot.unwrap_or([0.0, 0.0]);
                    let on_ground = delta.on_ground.unwrap_or(true);
                    found[idx] = Some(Location::new(x, y, z, yaw, pitch, on_ground));
                    remaining -= 1;
                }
            }
        }
    }

    found
        .into_iter()
        .map(|opt| opt.unwrap_or(default_loc))
        .collect()
}

/// Equips the 7-item Interactive Playback Control Hotbar on `viewer`.
pub fn equip_control_hotbar(
    server: &dyn ServerHandle,
    viewer: Uuid,
    lang: ServerLanguage,
    paused: bool,
) {
    let compass = ItemStack::new(ITEM_COMPASS, 1, 0)
        .with_display(
            lang.tr("§b§l切换玩家视角 §7(右键)", "§b§lTeleport to Player §7(Right-Click)"),
            [lang.tr("§7循环传送至下一名录制玩家", "§7Cycle & teleport to next recorded player")],
        )
        .with_hide_flags(hide_flags::ALL);

    let rewind = ItemStack::new(ITEM_ARROW, 1, 0)
        .with_display(
            lang.tr("§e§l回退 -10秒 §7(右键)", "§e§lRewind -10s §7(Right-Click)"),
            [lang.tr("§7向后回退 10 秒并还原方块变化", "§7Rewind 10 seconds & revert block edits")],
        )
        .with_hide_flags(hide_flags::ALL);

    let slower = ItemStack::new(ITEM_SUGAR, 1, 0)
        .with_display(
            lang.tr("§d§l减速播放 §7(右键)", "§d§lSlower Speed §7(Right-Click)"),
            [lang.tr("§7降低播放倍速 (0.25x - 4.0x)", "§7Decrease playback speed (0.25x - 4.0x)")],
        )
        .with_hide_flags(hide_flags::ALL);

    let faster = ItemStack::new(ITEM_GLOWSTONE_DUST, 1, 0)
        .with_display(
            lang.tr("§d§l加速播放 §7(右键)", "§d§lFaster Speed §7(Right-Click)"),
            [lang.tr("§7提高播放倍速 (0.25x - 4.0x)", "§7Increase playback speed (0.25x - 4.0x)")],
        )
        .with_hide_flags(hide_flags::ALL);

    let forward = ItemStack::new(ITEM_BLAZE_POWDER, 1, 0)
        .with_display(
            lang.tr("§6§l快进 +10秒 §7(右键)", "§6§lFast-Forward +10s §7(Right-Click)"),
            [lang.tr("§7向前快进 10 秒并应用中间方块变化", "§7Fast-forward 10 seconds & apply block edits")],
        )
        .with_hide_flags(hide_flags::ALL);

    let exit_bed = ItemStack::new(ITEM_BED, 1, 0)
        .with_display(
            lang.tr("§c§l退出回放 §7(右键)", "§c§lExit Replay §7(Right-Click)"),
            [lang.tr("§7离开回放世界并返回大厅", "§7Exit replay playback & return to lobby")],
        )
        .with_hide_flags(hide_flags::ALL);

    server.set_player_slot(viewer, HOTBAR_SLOT_TELEPORT, Some(compass));
    server.set_player_slot(viewer, HOTBAR_SLOT_REWIND, Some(rewind));
    server.set_player_slot(viewer, HOTBAR_SLOT_SLOWER, Some(slower));
    update_pause_hotbar_item(server, viewer, lang, paused);
    server.set_player_slot(viewer, HOTBAR_SLOT_FASTER, Some(faster));
    server.set_player_slot(viewer, HOTBAR_SLOT_FORWARD, Some(forward));
    server.set_player_slot(viewer, HOTBAR_SLOT_EXIT, Some(exit_bed));
}

/// Updates Hotbar slot 4 (`slot 40`) to Emerald (`388`, playing) or Redstone Block (`152`, paused).
pub fn update_pause_hotbar_item(
    server: &dyn ServerHandle,
    viewer: Uuid,
    lang: ServerLanguage,
    paused: bool,
) {
    let item = if paused {
        ItemStack::new(ITEM_REDSTONE_BLOCK, 1, 0)
            .with_display(
                lang.tr("§c§l已暂停 §7(点击继续)", "§c§lPaused §7(Click to Resume)"),
                [lang.tr("§7点击恢复回放播放", "§7Click to resume playback")],
            )
            .with_hide_flags(hide_flags::ALL)
    } else {
        ItemStack::new(ITEM_EMERALD, 1, 0)
            .with_display(
                lang.tr("§a§l播放中 §7(点击暂停)", "§a§lPlaying §7(Click to Pause)"),
                [lang.tr("§7点击暂停回放播放", "§7Click to pause playback")],
            )
            .with_hide_flags(hide_flags::ALL)
    };
    server.set_player_slot(viewer, HOTBAR_SLOT_PAUSE, Some(item));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{ReplayHeader, REPLAY_FORMAT_VERSION};
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::{PlayerSnapshot, PluginMetadata, ReplayMatchKind};
    use a05777mc_types::{ChatComponent, ServerConfig};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    /// `ServerHandle` wrapper over [`MockServerHandle`] that allows tests to pause deterministically
    /// inside `load_world_readonly` or inject load failures to prove atomic `starting_viewers`
    /// reservation safety under concurrency.
    struct HookedServerHandle {
        inner: MockServerHandle,
        load_calls: AtomicUsize,
        fail_load: AtomicBool,
        entered_tx: Mutex<Option<mpsc::Sender<()>>>,
        proceed_rx: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl HookedServerHandle {
        fn new() -> Self {
            Self {
                inner: MockServerHandle::with_language(ServerLanguage::En),
                load_calls: AtomicUsize::new(0),
                fail_load: AtomicBool::new(false),
                entered_tx: Mutex::new(None),
                proceed_rx: Mutex::new(None),
            }
        }

        fn install_load_gate(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (proceed_tx, proceed_rx) = mpsc::channel();
            *self.entered_tx.lock() = Some(entered_tx);
            *self.proceed_rx.lock() = Some(proceed_rx);
            (entered_rx, proceed_tx)
        }
    }

    impl ServerHandle for HookedServerHandle {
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
            self.inner.broadcast(message)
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
        fn send_plugin_message(&self, uuid: Uuid, channel: &str, data: &[u8]) -> anyhow::Result<()> {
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
            self.inner.set_world_time(time)
        }
        fn tps(&self) -> f64 {
            self.inner.tps()
        }
        fn save_world(&self) -> anyhow::Result<()> {
            self.inner.save_world()
        }
        fn request_shutdown(&self) {
            self.inner.request_shutdown()
        }
        fn loaded_plugins(&self) -> Vec<PluginMetadata> {
            self.inner.loaded_plugins()
        }
        fn send_console_message(&self, message: ChatComponent) {
            self.inner.send_console_message(message)
        }
        fn world_names(&self) -> Vec<String> {
            self.inner.world_names()
        }
        fn load_world_readonly(&self, name: &str, dir: &Path, generator: &str) -> anyhow::Result<()> {
            self.load_calls.fetch_add(1, Ordering::SeqCst);
            if let Some(tx) = self.entered_tx.lock().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.proceed_rx.lock().take() {
                let _ = rx.recv_timeout(Duration::from_secs(5));
            }
            if self.fail_load.load(Ordering::SeqCst) {
                anyhow::bail!("simulated readonly map load failure");
            }
            self.inner.load_world_readonly(name, dir, generator)
        }
        fn unload_world(&self, name: &str) -> bool {
            self.inner.unload_world(name)
        }
        fn transfer_player_world(&self, uuid: Uuid, world: &str, location: Location) -> bool {
            self.inner.transfer_player_world(uuid, world, location)
        }
        fn spawn_npc(&self, spec: NpcSpec) -> EntityId {
            self.inner.spawn_npc(spec)
        }
        fn despawn_npc(&self, entity_id: EntityId) {
            self.inner.despawn_npc(entity_id);
        }
    }

    fn make_replay(participant: Uuid) -> ReplayFile {
        ReplayFile {
            format_version: REPLAY_FORMAT_VERSION,
            header: ReplayHeader {
                replay_id: "D-TEST-CONC".to_string(),
                kind: ReplayMatchKind::Duels,
                mode: "classic_1v1".to_string(),
                map_name: "Colosseum".to_string(),
                template_dir: "maps/duels/colosseum".to_string(),
                recorded_at_unix: 1_800_000_000,
                recorded_at_iso: "2027-01-01 12:00:00".to_string(),
                duration_ticks: 40,
                winner_summary: "Alice".to_string(),
                participants: vec![ReplayParticipantSeed {
                    uuid: participant,
                    username: "Alice".to_string(),
                    team: None,
                    skin_value: None,
                    skin_signature: None,
                }],
                locked: false,
                lock_reason: None,
            },
            frames: Vec::new(),
            custom_events: Vec::new(),
        }
    }

    fn add_mock_player(srv: &HookedServerHandle, id: i32, uuid: Uuid, name: &str) {
        let mut p = PlayerSnapshot::new(
            EntityId(id),
            uuid,
            name,
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565)),
        );
        p.world = "bw_lobby".to_string();
        srv.inner.add_player(p);
    }

    #[test]
    fn concurrent_start_session_same_viewer_never_leaks_world() {
        let srv = Arc::new(HookedServerHandle::new());
        let pm = Arc::new(PlaybackManager::new());
        let alice = Uuid::new_v4();
        add_mock_player(&srv, 1, alice, "Alice");
        let cfg = ReplayConfig::default();

        let (entered_rx, proceed_tx) = srv.install_load_gate();

        let srv1 = Arc::clone(&srv);
        let pm1 = Arc::clone(&pm);
        let cfg1 = cfg.clone();
        let replay1 = make_replay(alice);
        let t1 = std::thread::spawn(move || {
            pm1.start_session(srv1.as_ref(), None, &cfg1, alice, replay1, false)
        });

        // Wait until thread 1 is actively inside `load_world_readonly`.
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("thread 1 must enter load_world_readonly");

        // Concurrent second `start_session` for the SAME viewer MUST be rejected immediately
        // without ever invoking `load_world_readonly`!
        let err = pm
            .start_session(srv.as_ref(), None, &cfg, alice, make_replay(alice), false)
            .expect_err("duplicate concurrent start_session must fail");
        assert!(err.contains("already watching"), "unexpected err: {err}");
        assert_eq!(srv.load_calls.load(Ordering::SeqCst), 1);

        // Release thread 1 and verify exactly 1 session and 1 replay world exist.
        let _ = proceed_tx.send(());
        let world = t1.join().unwrap().expect("thread 1 must succeed");
        assert_eq!(pm.active_count(), 1);
        assert_eq!(srv.load_calls.load(Ordering::SeqCst), 1);
        assert!(pm.is_replay_world(&world));
        assert!(pm.starting_viewers.lock().is_empty());
    }

    #[test]
    fn concurrent_start_session_respects_max_concurrent_playbacks() {
        let srv = Arc::new(HookedServerHandle::new());
        let pm = Arc::new(PlaybackManager::new());
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();
        add_mock_player(&srv, 1, alice, "Alice");
        add_mock_player(&srv, 2, bob, "Bob");
        let cfg = ReplayConfig {
            max_concurrent_playbacks: 1,
            ..Default::default()
        };

        let (entered_rx, proceed_tx) = srv.install_load_gate();

        let srv1 = Arc::clone(&srv);
        let pm1 = Arc::clone(&pm);
        let cfg1 = cfg.clone();
        let replay1 = make_replay(alice);
        let t1 = std::thread::spawn(move || {
            pm1.start_session(srv1.as_ref(), None, &cfg1, alice, replay1, false)
        });

        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("thread 1 must enter load_world_readonly");

        // While Alice's startup is in flight (0 active + 1 starting == max 1), Bob MUST be rejected!
        let err = pm
            .start_session(srv.as_ref(), None, &cfg, bob, make_replay(bob), false)
            .expect_err("second concurrent viewer must respect max_concurrent_playbacks");
        assert!(err.contains("Maximum concurrent"), "unexpected err: {err}");
        assert_eq!(srv.load_calls.load(Ordering::SeqCst), 1);

        let _ = proceed_tx.send(());
        t1.join().unwrap().expect("thread 1 must succeed");
        assert_eq!(pm.active_count(), 1);
        assert!(pm.starting_viewers.lock().is_empty());
    }

    #[test]
    fn failed_start_session_releases_starting_viewer_reservation() {
        let srv = HookedServerHandle::new();
        let pm = PlaybackManager::new();
        let alice = Uuid::new_v4();
        add_mock_player(&srv, 1, alice, "Alice");
        let cfg = ReplayConfig::default();

        srv.fail_load.store(true, Ordering::SeqCst);
        let err = pm
            .start_session(&srv, None, &cfg, alice, make_replay(alice), false)
            .expect_err("simulated load failure must error");
        assert!(err.contains("Failed to load"));
        assert!(!pm.is_watching(alice));
        assert!(pm.starting_viewers.lock().is_empty());

        // Subsequent attempt succeeds cleanly because the RAII guard cleared the reservation!
        srv.fail_load.store(false, Ordering::SeqCst);
        pm.start_session(&srv, None, &cfg, alice, make_replay(alice), false)
            .expect("subsequent start_session must succeed");
        assert_eq!(pm.active_count(), 1);
        assert!(pm.starting_viewers.lock().is_empty());
    }

    #[test]
    fn dead_npc_respawns_on_subsequent_move_teleport_and_seek() {
        use crate::format::{EntityActionEvent, EquipmentChange, PlayerDelta};

        let srv = MockServerHandle::with_language(ServerLanguage::En);
        let pm = PlaybackManager::new();
        let viewer = Uuid::new_v4();
        let alice = Uuid::new_v4();

        let mut vp = PlayerSnapshot::new(
            EntityId(1),
            viewer,
            "Viewer",
            Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true),
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565)),
        );
        vp.world = "bw_lobby".to_string();
        srv.add_player(vp);

        let sword = CompactItem {
            item_id: 276,
            count: 1,
            damage: 0,
            nbt_bytes: None,
        };
        let replay = ReplayFile {
            format_version: REPLAY_FORMAT_VERSION,
            header: ReplayHeader {
                replay_id: "BW-TEST-RESPAWN".to_string(),
                kind: ReplayMatchKind::BedWars,
                mode: "solo".to_string(),
                map_name: "Lighthouse".to_string(),
                template_dir: "maps/bw/lighthouse".to_string(),
                recorded_at_unix: 1_800_000_000,
                recorded_at_iso: "2027-01-01 12:00:00".to_string(),
                duration_ticks: 40,
                winner_summary: "Red".to_string(),
                participants: vec![ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: Some("Red".to_string()),
                    skin_value: Some("skin_val".to_string()),
                    skin_signature: Some("skin_sig".to_string()),
                }],
                locked: false,
                lock_reason: None,
            },
            frames: vec![
                // Tick 0: initial position, sneaking flag, diamond sword equipped
                ReplayFrame {
                    tick: 0,
                    players: vec![PlayerDelta {
                        idx: 0,
                        pos: Some([0.0, 65.0, 0.0]),
                        rot: Some([0.0, 0.0]),
                        on_ground: Some(true),
                        flags: Some(0x02),
                        equipment: vec![EquipmentChange {
                            slot: 0,
                            item: Some(sword.clone()),
                        }],
                    }],
                    blocks: Vec::new(),
                    actions: Vec::new(),
                },
                // Tick 5: Alice receives EntityStatus(3) (Death)
                ReplayFrame {
                    tick: 5,
                    players: Vec::new(),
                    blocks: Vec::new(),
                    actions: vec![EntityActionEvent {
                        idx: 0,
                        kind: EntityActionKind::Status(3),
                    }],
                },
                // Tick 10: small 1.0-block tumble within 20 ticks -> must NOT prematurely respawn
                ReplayFrame {
                    tick: 10,
                    players: vec![PlayerDelta {
                        idx: 0,
                        pos: Some([1.0, 65.0, 0.0]),
                        rot: None,
                        on_ground: None,
                        flags: None,
                        equipment: Vec::new(),
                    }],
                    blocks: Vec::new(),
                    actions: Vec::new(),
                },
                // Tick 26 (> death_tick 5 + 20): movement delta -> MUST respawn fresh entity ID
                ReplayFrame {
                    tick: 26,
                    players: vec![PlayerDelta {
                        idx: 0,
                        pos: Some([2.5, 65.0, 0.0]),
                        rot: Some([45.0, 0.0]),
                        on_ground: Some(true),
                        flags: None,
                        equipment: Vec::new(),
                    }],
                    blocks: Vec::new(),
                    actions: Vec::new(),
                },
                // Tick 30: second death
                ReplayFrame {
                    tick: 30,
                    players: Vec::new(),
                    blocks: Vec::new(),
                    actions: vec![EntityActionEvent {
                        idx: 0,
                        kind: EntityActionKind::Status(3),
                    }],
                },
                // Tick 32: BedWars respawn teleport > 4.0 blocks away -> MUST respawn immediately
                ReplayFrame {
                    tick: 32,
                    players: vec![PlayerDelta {
                        idx: 0,
                        pos: Some([50.0, 65.0, 0.0]),
                        rot: Some([90.0, 0.0]),
                        on_ground: Some(true),
                        flags: None,
                        equipment: Vec::new(),
                    }],
                    blocks: Vec::new(),
                    actions: Vec::new(),
                },
                // Tick 35: third death right before end of replay
                ReplayFrame {
                    tick: 35,
                    players: Vec::new(),
                    blocks: Vec::new(),
                    actions: vec![EntityActionEvent {
                        idx: 0,
                        kind: EntityActionKind::Status(3),
                    }],
                },
            ],
            custom_events: Vec::new(),
        };

        let cfg = ReplayConfig::default();
        pm.start_session(&srv, None, &cfg, viewer, replay, false)
            .expect("start_session must succeed");

        let initial_eid = pm.session_snapshot(viewer).unwrap().3[0];
        assert!(srv.active_npcs().contains_key(&initial_eid));

        // Advance through tick 11 (past death at tick 5 and 1-block tumble at tick 10).
        for _ in 0..12 {
            pm.tick(&srv, &cfg);
        }
        assert_eq!(
            pm.session_snapshot(viewer).unwrap().3[0],
            initial_eid,
            "small move within 20 ticks of death must not prematurely respawn"
        );

        // Advance through tick 26 (`26 > 5 + 20`) -> fresh entity ID must be spawned!
        for _ in 12..27 {
            pm.tick(&srv, &cfg);
        }
        let respawned_eid_1 = pm.session_snapshot(viewer).unwrap().3[0];
        assert_ne!(
            respawned_eid_1, initial_eid,
            "move after death_tick + 20 must despawn dead NPC and spawn a fresh entity ID"
        );
        assert!(!srv.active_npcs().contains_key(&initial_eid));
        assert!(srv.active_npcs().contains_key(&respawned_eid_1));
        assert_eq!(srv.npc_location(respawned_eid_1).unwrap().x, 2.5);
        assert_eq!(srv.npc_flags(respawned_eid_1), 0x02);
        assert_eq!(
            srv.npc_equipment(respawned_eid_1, 0).unwrap().item_id,
            276
        );

        // Advance through tick 32 (death at 30 + teleport 47.5 blocks at 32) -> immediate respawn!
        for _ in 27..33 {
            pm.tick(&srv, &cfg);
        }
        let respawned_eid_2 = pm.session_snapshot(viewer).unwrap().3[0];
        assert_ne!(
            respawned_eid_2, respawned_eid_1,
            "teleport > 4.0 blocks from death position must respawn a fresh entity ID immediately"
        );
        assert!(!srv.active_npcs().contains_key(&respawned_eid_1));
        assert_eq!(srv.npc_location(respawned_eid_2).unwrap().x, 50.0);
        assert_eq!(srv.npc_flags(respawned_eid_2), 0x02);
        assert_eq!(
            srv.npc_equipment(respawned_eid_2, 0).unwrap().item_id,
            276
        );

        // Advance to end (tick 40; Alice died at tick 35 and stayed dead).
        for _ in 33..41 {
            pm.tick(&srv, &cfg);
        }
        assert!(pm.session_snapshot(viewer).unwrap().2, "should pause at end");
        assert_eq!(pm.session_snapshot(viewer).unwrap().3[0], respawned_eid_2);

        // Rewind to tick 4 (where sword + flags were active) -> MUST respawn fresh entity ID and
        // re-apply tick-4 location, flags (0x02), and diamond sword (276)!
        {
            let session_arc = pm.sessions_by_viewer.get(&viewer).unwrap().value().clone();
            session_arc.lock().seek_to(&srv, 4);
        }
        let rewound_eid = pm.session_snapshot(viewer).unwrap().3[0];
        assert_ne!(
            rewound_eid, respawned_eid_2,
            "seek_to / rewind after death must respawn a fresh entity ID"
        );
        assert!(!srv.active_npcs().contains_key(&respawned_eid_2));
        assert_eq!(srv.npc_location(rewound_eid).unwrap().x, 0.0);
        assert_eq!(srv.npc_flags(rewound_eid), 0x02);
        assert_eq!(srv.npc_equipment(rewound_eid, 0).unwrap().item_id, 276);

        // Unpause from tick 4 and play all the way to tick 40 (through death at tick 35),
        // then test Resume from end (`seek_to(0)` via TogglePause).
        assert!(!pm.handle_control(&srv, &cfg, viewer, PlaybackControl::TogglePause));
        assert!(!pm.session_snapshot(viewer).unwrap().2, "should be playing");
        for _ in 0..37 {
            pm.tick(&srv, &cfg);
        }
        let (end_tick, _, end_paused, end_eids) = pm.session_snapshot(viewer).unwrap();
        assert_eq!(end_tick, 40, "should have reached end tick");
        assert!(end_paused, "should auto-pause at end");
        let dead_at_end_eid = end_eids[0];
        assert!(!pm.handle_control(&srv, &cfg, viewer, PlaybackControl::TogglePause));
        let restarted_eid = pm.session_snapshot(viewer).unwrap().3[0];
        assert_ne!(
            restarted_eid, dead_at_end_eid,
            "resuming from end (seek_to(0)) after death must respawn a fresh entity ID"
        );
        assert!(!srv.active_npcs().contains_key(&dead_at_end_eid));
        assert_eq!(srv.npc_location(restarted_eid).unwrap().x, 0.0);
    }
}
