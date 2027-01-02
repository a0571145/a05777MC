//! Duel match data structures, participant state, fire/build tracking, and pending challenges.

use crate::config::ArenaTemplateConfig;
use crate::kit::{DuelMode, DuelTeam, TeamSize};
use crate::pearl::ActiveDuelPearl;
use crate::stats::EloDelta;
use a05777mc_types::{BlockPos, BlockState, Location};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Unique monotonic match identifier.
pub type MatchId = u64;

/// Lifecycle phase of an active duel match.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MatchPhase {
    /// Pre-fight freeze countdown (default 5s = 100 ticks).
    Countdown { ticks_remaining: u32 },
    /// Live PvP combat (default max 600s = 12000 ticks).
    Active { elapsed_ticks: u32, max_ticks: u32 },
    /// Post-match celebration period before lobby return and arena rollback (default 4s = 80 ticks).
    Ending {
        ticks_remaining: u32,
        winning_team: Option<DuelTeam>,
    },
}

impl MatchPhase {
    pub const fn is_countdown(self) -> bool {
        matches!(self, Self::Countdown { .. })
    }

    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active { .. })
    }

    pub const fn is_ending(self) -> bool {
        matches!(self, Self::Ending { .. })
    }

    /// Returns `true` during `Countdown` or `Active` (when mutual exclusion locks apply).
    pub const fn is_in_progress(self) -> bool {
        matches!(self, Self::Countdown { .. } | Self::Active { .. })
    }
}

/// Per-player state within a running [`DuelMatch`].
#[derive(Clone, Debug)]
pub struct MatchParticipant {
    pub uuid: Uuid,
    pub username: String,
    pub team: DuelTeam,
    pub spawn_loc: Location,
    pub alive: bool,
    pub hits_landed: u32,
    pub current_combo: u32,
    pub best_combo: u32,
    pub last_attacker: Option<(Uuid, u64)>,
    pub pearl_cooldown_ticks: u32,
    pub final_hp: f32,
    pub final_pots: usize,
}

/// Placed fire block tracked in Classic mode for auto-extinguish and rollback.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PlacedFire {
    pub pos: BlockPos,
    pub expire_tick: u64,
}

/// Full runtime state of one concurrent duel match.
#[derive(Debug)]
pub struct DuelMatch {
    pub id: MatchId,
    pub world_name: String,
    pub template: ArenaTemplateConfig,
    pub mode: DuelMode,
    pub team_size: TeamSize,
    pub is_private: bool,
    pub phase: MatchPhase,
    pub participants: Vec<MatchParticipant>,
    pub spectators: HashSet<Uuid>,
    pub placed_fires: Vec<PlacedFire>,
    /// First-write-wins original block states modified during BuildUHC for instant O(changes) rollback.
    pub modified_blocks: HashMap<BlockPos, BlockState>,
    pub active_pearls: Vec<ActiveDuelPearl>,
    pub elo_deltas: Vec<EloDelta>,
    pub replay_started: bool,
    pub replay_finalized: bool,
}

impl DuelMatch {
    pub fn participant(&self, uuid: Uuid) -> Option<&MatchParticipant> {
        self.participants.iter().find(|p| p.uuid == uuid)
    }

    pub fn participant_mut(&mut self, uuid: Uuid) -> Option<&mut MatchParticipant> {
        self.participants.iter_mut().find(|p| p.uuid == uuid)
    }

    pub fn team_of(&self, uuid: Uuid) -> Option<DuelTeam> {
        self.participant(uuid).map(|p| p.team)
    }

    pub fn alive_count(&self, team: DuelTeam) -> usize {
        self.participants
            .iter()
            .filter(|p| p.team == team && p.alive)
            .count()
    }

    pub fn team_hits(&self, team: DuelTeam) -> u32 {
        self.participants
            .iter()
            .filter(|p| p.team == team)
            .map(|p| p.hits_landed)
            .fold(0u32, u32::saturating_add)
    }

    pub fn team_members(&self, team: DuelTeam) -> Vec<(Uuid, String)> {
        self.participants
            .iter()
            .filter(|p| p.team == team)
            .map(|p| (p.uuid, p.username.clone()))
            .collect()
    }

    pub fn all_viewers(&self) -> Vec<Uuid> {
        let mut viewers: Vec<Uuid> = self.participants.iter().map(|p| p.uuid).collect();
        viewers.extend(self.spectators.iter().copied());
        viewers
    }

    /// Returns all spectator UUIDs in this match (external spectators + eliminated `!alive` teammates).
    pub fn all_spectator_uuids(&self) -> Vec<Uuid> {
        let mut out: Vec<Uuid> = self.spectators.iter().copied().collect();
        for p in &self.participants {
            if !p.alive && !out.contains(&p.uuid) {
                out.push(p.uuid);
            }
        }
        out
    }

    /// Tracks a newly placed Classic fire block (or refreshes its expiry if already tracked).
    pub fn track_fire(&mut self, pos: BlockPos, expire_tick: u64) {
        if let Some(existing) = self.placed_fires.iter_mut().find(|f| f.pos == pos) {
            existing.expire_tick = expire_tick;
        } else {
            self.placed_fires.push(PlacedFire { pos, expire_tick });
        }
    }

    /// Removes `pos` from tracked fire blocks (e.g. punched out by a player).
    pub fn remove_fire(&mut self, pos: BlockPos) {
        self.placed_fires.retain(|f| f.pos != pos);
    }

    /// Drains all fire positions whose `expire_tick <= current_tick`.
    pub fn drain_expired_fires(&mut self, current_tick: u64) -> Vec<BlockPos> {
        let mut expired = Vec::new();
        self.placed_fires.retain(|f| {
            if current_tick >= f.expire_tick {
                expired.push(f.pos);
                false
            } else {
                true
            }
        });
        expired
    }

    /// Drains all tracked fire positions for full arena rollback on match end.
    pub fn drain_all_fires(&mut self) -> Vec<BlockPos> {
        self.placed_fires.drain(..).map(|f| f.pos).collect()
    }

    /// Records the original [`BlockState`] at `pos` using first-write-wins semantics so repeated
    /// edits to the same cell always roll back to the untouched arena template state.
    pub fn record_modified_block(&mut self, pos: BlockPos, original_state: BlockState) {
        self.modified_blocks.entry(pos).or_insert(original_state);
    }

    /// Drains all BuildUHC modified cells for instant O(changes) rollback on match end.
    pub fn drain_modified_blocks(&mut self) -> Vec<(BlockPos, BlockState)> {
        self.modified_blocks.drain().collect()
    }
}

/// Pending 1v1 challenge sent via `/duel <player> [mode]`.
#[derive(Clone, Debug)]
pub struct PendingChallenge {
    pub challenger: Uuid,
    pub challenger_name: String,
    pub target: Uuid,
    pub target_name: String,
    pub mode: DuelMode,
    pub expires_at_tick: u64,
}

/// Destination recorded on death so `PlayerRespawnEvent` routes players accurately.
#[derive(Clone, Debug)]
pub enum PendingRespawnTarget {
    MatchSpectator { world: String, location: Location },
    Lobby,
}
