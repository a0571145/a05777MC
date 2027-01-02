//! 20 Hz delta-compressed match recorder supporting Duels, BedWars, and SkyWars arenas.

use crate::config::ReplayConfig;
use crate::format::{
    BlockChangeRecord, CompactItem, CustomTimelineEvent, EntityActionEvent, EntityActionKind,
    EquipmentChange, PlayerDelta, ReplayFile, ReplayFrame, ReplayHeader, ReplayIndexEntry,
    REPLAY_FORMAT_VERSION,
};
use a05777mc_plugin::{ReplayMatchKind, ReplayParticipantSeed, ServerHandle};
use a05777mc_types::{BlockPos, BlockState, Slot};
use chrono::Utc;
use dashmap::DashMap;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use uuid::Uuid;

/// Cached last-emitted sample for delta compression of a recorded participant.
#[derive(Clone, Debug)]
struct LastPlayerSample {
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    flags: u8,
    /// NPC equipment slots: `0`=held, `1`=boots, `2`=leggings, `3`=chestplate, `4`=helmet.
    equipment: [Option<CompactItem>; 5],
}

/// Active in-memory recording for a single arena world.
pub struct ActiveRecording {
    pub replay_id: String,
    pub kind: ReplayMatchKind,
    pub mode: String,
    pub arena_world: String,
    pub template_dir: String,
    pub map_name: String,
    pub recorded_at_unix: i64,
    pub recorded_at_iso: String,
    pub participants: Vec<ReplayParticipantSeed>,
    participant_indices: HashMap<Uuid, u16>,
    pub current_tick: u32,
    pub max_record_ticks: u32,
    pub capped: bool,
    last_states: Vec<Option<LastPlayerSample>>,
    pending_blocks: Vec<BlockChangeRecord>,
    pending_actions: Vec<EntityActionEvent>,
    frames: Vec<ReplayFrame>,
    custom_events: Vec<CustomTimelineEvent>,
    pub locked: bool,
    pub lock_reason: Option<String>,
}

impl ActiveRecording {
    fn to_index_entry(&self) -> ReplayIndexEntry {
        ReplayIndexEntry {
            replay_id: self.replay_id.clone(),
            kind: self.kind,
            mode: self.mode.clone(),
            map_name: self.map_name.clone(),
            template_dir: self.template_dir.clone(),
            recorded_at_unix: self.recorded_at_unix,
            recorded_at_iso: self.recorded_at_iso.clone(),
            duration_ticks: self.current_tick,
            winner_summary: String::new(),
            participants: self.participants.clone(),
            locked: self.locked,
            lock_reason: self.lock_reason.clone(),
            file_size_bytes: 0,
        }
    }

    fn into_replay_file(mut self, winner_summary: &str) -> ReplayFile {
        // Flush any trailing block changes or entity actions captured between the last tick and finish.
        if !self.capped && (!self.pending_blocks.is_empty() || !self.pending_actions.is_empty()) {
            let blocks = std::mem::take(&mut self.pending_blocks);
            let actions = std::mem::take(&mut self.pending_actions);
            self.frames.push(ReplayFrame {
                tick: self.current_tick,
                players: Vec::new(),
                blocks,
                actions,
            });
            self.current_tick = self.current_tick.saturating_add(1);
        }
        let min_duration = self
            .frames
            .last()
            .map_or(0, |f| f.tick.saturating_add(1));
        let duration_ticks = self.current_tick.max(min_duration);

        ReplayFile {
            format_version: REPLAY_FORMAT_VERSION,
            header: ReplayHeader {
                replay_id: self.replay_id,
                kind: self.kind,
                mode: self.mode,
                map_name: self.map_name,
                template_dir: self.template_dir,
                recorded_at_unix: self.recorded_at_unix,
                recorded_at_iso: self.recorded_at_iso,
                duration_ticks,
                winner_summary: winner_summary.to_string(),
                participants: self.participants,
                locked: self.locked,
                lock_reason: self.lock_reason,
            },
            frames: self.frames,
            custom_events: self.custom_events,
        }
    }
}

/// Manages all currently active arena match recordings.
pub struct RecorderManager {
    recordings_by_world: RwLock<HashMap<String, ActiveRecording>>,
    player_to_world: DashMap<Uuid, String>,
    id_seq: AtomicU64,
}

impl Default for RecorderManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RecorderManager {
    pub fn new() -> Self {
        Self {
            recordings_by_world: RwLock::new(HashMap::new()),
            player_to_world: DashMap::new(),
            id_seq: AtomicU64::new(0),
        }
    }

    /// Generates a unique short readable replay ID such as `D-20270101-0001-A3F2`,
    /// `BW-20270101-0002-9C1E`, or `S-20270101-0003-4F0B`.
    fn generate_replay_id(&self, kind: ReplayMatchKind) -> String {
        let prefix = match kind {
            ReplayMatchKind::Duels => "D",
            ReplayMatchKind::BedWars => "BW",
            ReplayMatchKind::SkyWars => "S",
        };
        let now = Utc::now();
        let date = now.format("%Y%m%d");
        let seq = self.id_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let rand_suffix = (Uuid::new_v4().as_u128() & 0xFFFF) as u16;
        format!("{prefix}-{date}-{seq:04}-{rand_suffix:04X}")
    }

    /// Starts recording a match in `arena_world`. Returns the newly assigned replay ID.
    #[allow(clippy::too_many_arguments)]
    pub fn start_recording(
        &self,
        config: &ReplayConfig,
        kind: ReplayMatchKind,
        mode: &str,
        arena_world: &str,
        template_dir: &str,
        map_name: &str,
        participants: Vec<ReplayParticipantSeed>,
    ) -> Option<String> {
        if !config.enabled {
            return None;
        }
        let enabled_for_kind = match kind {
            ReplayMatchKind::Duels => config.record_duels,
            ReplayMatchKind::BedWars => config.record_bedwars,
            ReplayMatchKind::SkyWars => config.record_skywars,
        };
        if !enabled_for_kind {
            return None;
        }
        if arena_world.trim().is_empty() {
            return None;
        }

        let replay_id = self.generate_replay_id(kind);
        let now = Utc::now();
        let mut participant_indices = HashMap::with_capacity(participants.len());
        for (i, seed) in participants.iter().enumerate() {
            if let Ok(idx) = u16::try_from(i) {
                participant_indices.insert(seed.uuid, idx);
            }
        }
        let participant_count = participants.len();

        let rec = ActiveRecording {
            replay_id: replay_id.clone(),
            kind,
            mode: mode.to_string(),
            arena_world: arena_world.to_string(),
            template_dir: template_dir.to_string(),
            map_name: map_name.to_string(),
            recorded_at_unix: now.timestamp(),
            recorded_at_iso: now.format("%Y-%m-%d %H:%M:%S").to_string(),
            participants,
            participant_indices,
            current_tick: 0,
            max_record_ticks: config.max_record_ticks,
            capped: false,
            last_states: vec![None; participant_count],
            pending_blocks: Vec::new(),
            pending_actions: Vec::new(),
            frames: Vec::new(),
            custom_events: Vec::new(),
            locked: false,
            lock_reason: None,
        };

        let mut map = self.recordings_by_world.write();
        if let Some(old) = map.remove(arena_world) {
            for p in &old.participants {
                if self
                    .player_to_world
                    .get(&p.uuid)
                    .is_some_and(|w| w.value() == arena_world)
                {
                    self.player_to_world.remove(&p.uuid);
                }
            }
        }
        for p in &rec.participants {
            self.player_to_world
                .insert(p.uuid, arena_world.to_string());
        }
        map.insert(arena_world.to_string(), rec);
        Some(replay_id)
    }

    /// Records a reversible block state transition for `arena_world`'s active recording.
    pub fn record_block_change(
        &self,
        arena_world: &str,
        pos: BlockPos,
        old_state: BlockState,
        new_state: BlockState,
    ) {
        if old_state == new_state {
            return;
        }
        let mut map = self.recordings_by_world.write();
        let Some(rec) = map.get_mut(arena_world) else {
            return;
        };
        if rec.capped {
            return;
        }
        rec.pending_blocks.push(BlockChangeRecord {
            pos,
            old_raw: old_state.0,
            new_raw: new_state.0,
        });
    }

    /// Records a structured custom timeline event (kill, bed_break, pearl, victory, etc.).
    pub fn record_custom_event(
        &self,
        arena_world: &str,
        kind: &str,
        actor: Option<Uuid>,
        target: Option<Uuid>,
        detail: &str,
    ) {
        let mut map = self.recordings_by_world.write();
        let Some(rec) = map.get_mut(arena_world) else {
            return;
        };
        rec.custom_events.push(CustomTimelineEvent {
            tick: rec.current_tick,
            kind: kind.to_string(),
            actor,
            target,
            detail: detail.to_string(),
        });
    }

    /// Records a discrete entity animation (`0` = SwingArm) for `uuid` if they are currently
    /// inside their actively recorded arena world.
    pub fn record_player_animation(&self, server: &dyn ServerHandle, uuid: Uuid, animation: u8) {
        let Some(world) = self.player_to_world.get(&uuid).map(|w| w.value().clone()) else {
            return;
        };
        if server.player_world(uuid).as_deref() != Some(world.as_str()) {
            return;
        }
        let mut map = self.recordings_by_world.write();
        let Some(rec) = map.get_mut(&world) else {
            return;
        };
        if rec.capped || server.player_world(uuid).as_deref() != Some(rec.arena_world.as_str()) {
            return;
        }
        let Some(&idx) = rec.participant_indices.get(&uuid) else {
            return;
        };
        let ev = EntityActionEvent {
            idx,
            kind: EntityActionKind::Animation(animation),
        };
        // Avoid duplicating identical swing animations within a single tick.
        if !rec.pending_actions.contains(&ev) {
            rec.pending_actions.push(ev);
        }
    }

    /// Records a discrete entity status (`2` = Hurt, `3` = Death) for `uuid` if they are currently
    /// inside their actively recorded arena world.
    pub fn record_player_status(&self, server: &dyn ServerHandle, uuid: Uuid, status: i8) {
        let Some(world) = self.player_to_world.get(&uuid).map(|w| w.value().clone()) else {
            return;
        };
        if server.player_world(uuid).as_deref() != Some(world.as_str()) {
            return;
        }
        let mut map = self.recordings_by_world.write();
        let Some(rec) = map.get_mut(&world) else {
            return;
        };
        if rec.capped || server.player_world(uuid).as_deref() != Some(rec.arena_world.as_str()) {
            return;
        }
        let Some(&idx) = rec.participant_indices.get(&uuid) else {
            return;
        };
        rec.pending_actions.push(EntityActionEvent {
            idx,
            kind: EntityActionKind::Status(status),
        });
    }

    /// Runs one 20 Hz sampling tick across all active recordings.
    pub fn tick(&self, server: &dyn ServerHandle, pos_eps: f64, rot_eps: f32) {
        let pos_eps_sq = pos_eps * pos_eps;
        let mut map = self.recordings_by_world.write();
        for rec in map.values_mut() {
            if rec.capped {
                continue;
            }
            let online = server.online_players_in_world(&rec.arena_world);
            let mut online_by_uuid: HashMap<Uuid, _> = HashMap::with_capacity(online.len());
            for p in online {
                online_by_uuid.insert(p.uuid, p);
            }

            let mut deltas = Vec::new();
            for (idx_usize, seed) in rec.participants.iter_mut().enumerate() {
                let Ok(idx) = u16::try_from(idx_usize) else {
                    break;
                };
                if server.player_world(seed.uuid).as_deref() != Some(rec.arena_world.as_str()) {
                    continue;
                }
                let Some(snap) = online_by_uuid.get(&seed.uuid) else {
                    continue;
                };

                // Opportunistically capture live skin texture if caller didn't pre-populate it.
                if seed.skin_value.is_none() {
                    if let Some((val, sig)) = server.get_player_skin(seed.uuid) {
                        seed.skin_value = Some(val);
                        seed.skin_signature = sig;
                    }
                }

                let loc = snap.location;
                let mut flags = 0u8;
                if server.get_fire_ticks(seed.uuid) > 0 {
                    flags |= 0x01;
                }
                if server.is_player_sneaking(seed.uuid) {
                    flags |= 0x02;
                }
                if snap.invisible {
                    flags |= 0x20;
                }

                let equipment = sample_equipment(server, seed.uuid, snap.held_slot);

                match &mut rec.last_states[idx_usize] {
                    None => {
                        let mut eq_changes = Vec::new();
                        for (slot_idx, item) in equipment.iter().enumerate() {
                            if item.is_some() {
                                eq_changes.push(EquipmentChange {
                                    slot: slot_idx as i16,
                                    item: item.clone(),
                                });
                            }
                        }
                        deltas.push(PlayerDelta {
                            idx,
                            pos: Some([loc.x, loc.y, loc.z]),
                            rot: Some([loc.yaw, loc.pitch]),
                            on_ground: Some(loc.on_ground),
                            flags: Some(flags),
                            equipment: eq_changes,
                        });
                        rec.last_states[idx_usize] = Some(LastPlayerSample {
                            x: loc.x,
                            y: loc.y,
                            z: loc.z,
                            yaw: loc.yaw,
                            pitch: loc.pitch,
                            on_ground: loc.on_ground,
                            flags,
                            equipment,
                        });
                    }
                    Some(prev) => {
                        let dx = loc.x - prev.x;
                        let dy = loc.y - prev.y;
                        let dz = loc.z - prev.z;
                        let pos_changed = (dx * dx + dy * dy + dz * dz) > pos_eps_sq;
                        let rot_changed = yaw_diff_deg(loc.yaw, prev.yaw) > rot_eps
                            || (loc.pitch - prev.pitch).abs() > rot_eps;
                        let ground_changed = loc.on_ground != prev.on_ground;
                        let flags_changed = flags != prev.flags;

                        let mut eq_changes = Vec::new();
                        for (slot_idx, cur_item) in equipment.iter().enumerate() {
                            if cur_item != &prev.equipment[slot_idx] {
                                eq_changes.push(EquipmentChange {
                                    slot: slot_idx as i16,
                                    item: cur_item.clone(),
                                });
                            }
                        }

                        if pos_changed
                            || rot_changed
                            || ground_changed
                            || flags_changed
                            || !eq_changes.is_empty()
                        {
                            let delta = PlayerDelta {
                                idx,
                                pos: pos_changed.then_some([loc.x, loc.y, loc.z]),
                                rot: rot_changed.then_some([loc.yaw, loc.pitch]),
                                on_ground: ground_changed.then_some(loc.on_ground),
                                flags: flags_changed.then_some(flags),
                                equipment: eq_changes,
                            };
                            if pos_changed {
                                prev.x = loc.x;
                                prev.y = loc.y;
                                prev.z = loc.z;
                            }
                            if rot_changed {
                                prev.yaw = loc.yaw;
                                prev.pitch = loc.pitch;
                            }
                            if ground_changed {
                                prev.on_ground = loc.on_ground;
                            }
                            if flags_changed {
                                prev.flags = flags;
                            }
                            prev.equipment = equipment;
                            deltas.push(delta);
                        }
                    }
                }
            }

            let blocks = std::mem::take(&mut rec.pending_blocks);
            let actions = std::mem::take(&mut rec.pending_actions);
            let frame = ReplayFrame {
                tick: rec.current_tick,
                players: deltas,
                blocks,
                actions,
            };
            if !frame.is_empty() {
                rec.frames.push(frame);
            }

            rec.current_tick = rec.current_tick.saturating_add(1);
            if rec.current_tick >= rec.max_record_ticks {
                rec.capped = true;
            }
        }
    }

    /// Removes and finalizes the active recording for `arena_world` into a [`ReplayFile`].
    pub fn finish_recording(&self, arena_world: &str, winner_summary: &str) -> Option<ReplayFile> {
        let rec = {
            let mut map = self.recordings_by_world.write();
            let rec = map.remove(arena_world)?;
            for p in &rec.participants {
                if self
                    .player_to_world
                    .get(&p.uuid)
                    .is_some_and(|w| w.value() == arena_world)
                {
                    self.player_to_world.remove(&p.uuid);
                }
            }
            rec
        };
        Some(rec.into_replay_file(winner_summary))
    }

    /// Discards an active recording without persisting it.
    pub fn abort_recording(&self, arena_world: &str) -> bool {
        let mut map = self.recordings_by_world.write();
        let Some(rec) = map.remove(arena_world) else {
            return false;
        };
        for p in &rec.participants {
            if self
                .player_to_world
                .get(&p.uuid)
                .is_some_and(|w| w.value() == arena_world)
            {
                self.player_to_world.remove(&p.uuid);
            }
        }
        true
    }

    /// Marks an active in-progress recording as locked so it persists as locked upon finish.
    pub fn lock_active_recording(&self, replay_id: &str, reason: &str) -> bool {
        let mut map = self.recordings_by_world.write();
        for rec in map.values_mut() {
            if rec.replay_id.eq_ignore_ascii_case(replay_id) {
                rec.locked = true;
                let trimmed = reason.trim();
                if !trimmed.is_empty() {
                    rec.lock_reason = Some(trimmed.to_string());
                } else if rec.lock_reason.is_none() {
                    rec.lock_reason = Some("Locked".to_string());
                }
                return true;
            }
        }
        false
    }

    /// Returns the active replay ID currently being recorded for `uuid`, if any.
    pub fn active_replay_for_player(&self, uuid: Uuid) -> Option<String> {
        let world = self.player_to_world.get(&uuid)?.value().clone();
        self.recordings_by_world
            .read()
            .get(&world)
            .map(|r| r.replay_id.clone())
    }

    /// Returns the arena world name of an active recording that lists `uuid` as a participant.
    pub fn active_recording_world_for_player(&self, uuid: Uuid) -> Option<String> {
        let world = self.player_to_world.get(&uuid)?.value().clone();
        self.recordings_by_world
            .read()
            .get(&world)
            .map(|r| r.arena_world.clone())
    }

    /// Returns a metadata snapshot of an active recording by `replay_id` (case-insensitive).
    pub fn active_entry(&self, replay_id: &str) -> Option<ReplayIndexEntry> {
        self.recordings_by_world
            .read()
            .values()
            .find(|r| r.replay_id.eq_ignore_ascii_case(replay_id))
            .map(ActiveRecording::to_index_entry)
    }

    /// Drains all active recordings during shutdown, returning any **locked** recordings so report
    /// evidence is never lost while discarding unlocked in-progress recordings cleanly.
    pub fn drain_locked_on_shutdown(&self, shutdown_label: &str) -> Vec<ReplayFile> {
        let drained: Vec<ActiveRecording> = {
            let mut map = self.recordings_by_world.write();
            self.player_to_world.clear();
            map.drain().map(|(_, rec)| rec).collect()
        };
        drained
            .into_iter()
            .filter(|r| r.locked)
            .map(|r| r.into_replay_file(shutdown_label))
            .collect()
    }

    /// Returns the number of currently active recordings.
    pub fn active_count(&self) -> usize {
        self.recordings_by_world.read().len()
    }
}

fn yaw_diff_deg(a: f32, b: f32) -> f32 {
    let mut d = (a - b).rem_euclid(360.0);
    if d > 180.0 {
        d -= 360.0;
    }
    d.abs()
}

fn sample_equipment(
    server: &dyn ServerHandle,
    uuid: Uuid,
    held_slot: u8,
) -> [Option<CompactItem>; 5] {
    let held_window_slot = 36usize + usize::from(held_slot.min(8));
    let inv = server.get_player_inventory(uuid);
    let read_slot = |slot_idx: usize| -> Slot {
        if inv.len() > slot_idx {
            inv[slot_idx].clone()
        } else {
            server.get_player_slot(uuid, slot_idx)
        }
    };
    let to_compact = |slot: Slot| slot.as_ref().and_then(CompactItem::from_item_stack);
    [
        to_compact(read_slot(held_window_slot)), // 0 = held item
        to_compact(read_slot(8)),                // 1 = boots
        to_compact(read_slot(7)),                // 2 = leggings
        to_compact(read_slot(6)),                // 3 = chestplate
        to_compact(read_slot(5)),                // 4 = helmet
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_plugin::testing::MockServerHandle;
    use a05777mc_plugin::PlayerSnapshot;
    use a05777mc_types::{EntityId, ItemStack, Location};
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    fn test_addr() -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565))
    }

    #[test]
    fn delta_compression_skips_idle_ticks_and_captures_changes() {
        let mock = MockServerHandle::new();
        let alice = Uuid::new_v4();
        let mut snap = PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::new(0.0, 65.0, 0.0, 0.0, 0.0, true),
            test_addr(),
        );
        snap.world = "duels_1".to_string();
        mock.add_player(snap.clone());
        mock.set_player_slot(alice, 36, Some(ItemStack::new(276, 1, 0)));

        let cfg = ReplayConfig::default();
        let recorder = RecorderManager::new();
        let id = recorder
            .start_recording(
                &cfg,
                ReplayMatchKind::Duels,
                "classic_1v1",
                "duels_1",
                "maps/duels/colosseum",
                "Colosseum",
                vec![ReplayParticipantSeed {
                    uuid: alice,
                    username: "Alice".to_string(),
                    team: None,
                    skin_value: None,
                    skin_signature: None,
                }],
            )
            .unwrap();
        assert!(id.starts_with("D-"));

        // Tick 0: initial full delta emitted.
        recorder.tick(&mock, cfg.position_epsilon, cfg.rotation_epsilon);
        // Tick 1: sub-epsilon movement (0.001 < 0.002) and sub-epsilon yaw (0.2 < 0.5) -> skipped!
        snap.location.x = 0.001;
        snap.location.yaw = 0.2;
        mock.add_player(snap.clone());
        recorder.tick(&mock, cfg.position_epsilon, cfg.rotation_epsilon);

        // Tick 2: movement > 0.002 + sneaking flag + sword replaced with bow -> emitted!
        snap.location.x = 1.5;
        mock.add_player(snap.clone());
        mock.set_player_sneaking(alice, true);
        mock.set_player_slot(alice, 36, Some(ItemStack::new(261, 1, 0)));
        recorder.tick(&mock, cfg.position_epsilon, cfg.rotation_epsilon);

        let file = recorder.finish_recording("duels_1", "Alice").unwrap();
        assert_eq!(file.header.duration_ticks, 3);
        // Only tick 0 and tick 2 produced non-empty frames!
        assert_eq!(file.frames.len(), 2);
        assert_eq!(file.frames[0].tick, 0);
        assert_eq!(file.frames[1].tick, 2);
        let d2 = &file.frames[1].players[0];
        assert_eq!(d2.pos, Some([1.5, 65.0, 0.0]));
        assert_eq!(d2.flags, Some(0x02));
        assert_eq!(d2.equipment.len(), 1);
        assert_eq!(d2.equipment[0].slot, 0);
        assert_eq!(d2.equipment[0].item.as_ref().unwrap().item_id, 261);
    }

    #[test]
    fn yaw_wraparound_difference_is_shortest_arc() {
        assert!((yaw_diff_deg(359.8, 0.1) - 0.3).abs() < 1e-4);
        assert!((yaw_diff_deg(-179.9, 179.9) - 0.2).abs() < 1e-4);
        assert!((yaw_diff_deg(0.0, 180.0) - 180.0).abs() < 1e-4);
    }
}
