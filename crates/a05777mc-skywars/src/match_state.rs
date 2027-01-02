//! Per-match state machine, participant tracking, 3×4×3 glass cage geometry, and block rollback
//! tracking for `a05777mc-skywars`.

use crate::config::{SkywarsArenaTemplate, SpawnPoint};
use crate::kits::{SkywarsKit, SkywarsMode, BLOCK_GLASS};
use crate::loot::SkywarsRng;
use crate::pearl::{ActiveSkywarsPearl, ActiveSkywarsTnt};
use a05777mc_types::{BlockPos, BlockState, Location};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Unique monotonic identifier for a SkyWars match instance.
pub type MatchId = u64;

/// Kill attribution memory window in ticks (`12` seconds = `240` ticks).
pub const KILL_CREDIT_WINDOW_TICKS: u64 = 240;

/// Cage-drop fall immunity duration in ticks (`60` ticks = `3` seconds).
pub const CAGE_DROP_FALL_IMMUNITY_TICKS: u64 = 60;

/// Minimum active match duration (`200` ticks = `10` seconds) before a voluntary uncredited leave
/// counts toward `games_played` (anti-farm guard).
pub const EARLY_ABANDON_MIN_ACTIVE_TICKS: u32 = 200;

/// Sudden-death Doom safe radius from center `(0.5, 0.5)`.
pub const DOOM_SAFE_RADIUS: f64 = 18.0;

/// Damage interval during Doom sudden death (`40` ticks = `2` seconds).
pub const DOOM_DAMAGE_INTERVAL_TICKS: u32 = 40;

/// Damage dealt per Doom pulse outside `DOOM_SAFE_RADIUS` (`2.0` HP = 1 heart).
pub const DOOM_DAMAGE_AMOUNT: f32 = 2.0;

/// Lifecycle phase of a Solo SkyWars match.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MatchPhase {
    /// Players are waiting in glass cages until `min_players` join.
    Waiting,
    /// Countdown running in glass cages; shortens to `fast_countdown_seconds` at `>= 8` players.
    Countdown { ticks_remaining: u32 },
    /// Cages shattered and live combat / chest looting / refills / doom are in progress.
    Active {
        elapsed_ticks: u32,
        refill_1_done: bool,
        refill_2_done: bool,
        doom_started: bool,
    },
    /// Match concluded; brief celebration window before returning players and resetting arena.
    Ending {
        ticks_remaining: u32,
        winner: Option<(Uuid, String)>,
    },
}

impl MatchPhase {
    pub const fn is_waiting_or_countdown(&self) -> bool {
        matches!(self, Self::Waiting | Self::Countdown { .. })
    }

    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }

    pub const fn is_ending(&self) -> bool {
        matches!(self, Self::Ending { .. })
    }
}

/// Per-player state inside a SkyWars match.
#[derive(Clone, Debug)]
pub struct SkywarsParticipant {
    pub uuid: Uuid,
    pub username: String,
    pub spawn_slot: usize,
    pub spawn_loc: Location,
    pub alive: bool,
    pub kills: u32,
    pub kit: SkywarsKit,
    /// `(attacker_uuid, server_tick)` for 12-second void/fall/fire/explosion kill attribution.
    pub last_attacker: Option<(Uuid, u64)>,
    /// Server tick until which `DamageCause::Fall` is cancelled (cage-drop immunity).
    pub fall_immune_until_tick: u64,
    /// Placement rank recorded when eliminated (`0` while alive).
    pub placement: usize,
    /// Guard ensuring this participant's `games_played` can be credited at most once per match.
    pub counted_game_played: bool,
}

/// Deferred respawn destination for a player who died inside a SkyWars arena.
#[derive(Clone, Debug)]
pub enum PendingRespawnTarget {
    MatchSpectator { world: String, location: Location },
    Lobby,
}

/// Complete runtime state for a single Solo SkyWars match.
#[derive(Clone, Debug)]
pub struct SkywarsMatch {
    pub id: MatchId,
    pub world_name: String,
    pub template: SkywarsArenaTemplate,
    pub mode: SkywarsMode,
    pub phase: MatchPhase,
    pub participants: Vec<SkywarsParticipant>,
    /// External spectators who joined via `/sw spectate <player>` (eliminated participants stay in
    /// `participants` with `alive = false`).
    pub spectators: HashSet<Uuid>,
    /// First-write-wins original block state map rolled back cleanly at match end.
    pub modified_blocks: HashMap<BlockPos, BlockState>,
    /// Active in-flight Ender Pearls (`368`).
    pub active_pearls: Vec<ActiveSkywarsPearl>,
    /// Active primed TNT fuses (`46`).
    pub active_tnts: Vec<ActiveSkywarsTnt>,
    /// Per-match deterministic PRNG for perk procs and loot salt.
    pub rng: SkywarsRng,
    pub replay_started: bool,
    pub replay_finalized: bool,
    /// Number of in-flight `join_skywars_mode` transfer batches currently executing outside the lock.
    /// `Countdown -> 0` launch defers while `joining_in_flight > 0` so mid-transfer joiners cannot
    /// race with cage shattering.
    pub joining_in_flight: usize,
}

impl SkywarsMatch {
    pub fn new(
        id: MatchId,
        world_name: String,
        template: SkywarsArenaTemplate,
        mode: SkywarsMode,
        seed_tick: u64,
    ) -> Self {
        Self {
            id,
            world_name,
            template,
            mode,
            phase: MatchPhase::Waiting,
            participants: Vec::with_capacity(12),
            spectators: HashSet::new(),
            modified_blocks: HashMap::new(),
            active_pearls: Vec::new(),
            active_tnts: Vec::new(),
            rng: SkywarsRng::new(id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ seed_tick),
            replay_started: false,
            replay_finalized: false,
            joining_in_flight: 0,
        }
    }

    pub fn participant(&self, uuid: Uuid) -> Option<&SkywarsParticipant> {
        self.participants.iter().find(|p| p.uuid == uuid)
    }

    pub fn participant_mut(&mut self, uuid: Uuid) -> Option<&mut SkywarsParticipant> {
        self.participants.iter_mut().find(|p| p.uuid == uuid)
    }

    pub fn alive_count(&self) -> usize {
        self.participants.iter().filter(|p| p.alive).count()
    }

    pub fn alive_uuids(&self) -> Vec<Uuid> {
        self.participants
            .iter()
            .filter(|p| p.alive)
            .map(|p| p.uuid)
            .collect()
    }

    /// Returns all spectators currently watching this match (both external spectators and eliminated
    /// `!alive` participants still attached to this match).
    pub fn all_spectator_uuids(&self) -> Vec<Uuid> {
        let mut out: Vec<Uuid> = self.spectators.iter().copied().collect();
        for p in &self.participants {
            if !p.alive && !out.contains(&p.uuid) {
                out.push(p.uuid);
            }
        }
        out
    }

    /// Returns all viewers (participants + external spectators) for broadcasts and scoreboards.
    pub fn all_viewers(&self) -> Vec<Uuid> {
        let mut out: Vec<Uuid> = self.participants.iter().map(|p| p.uuid).collect();
        for &s in &self.spectators {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }

    /// Allocates the lowest unused spawn island slot in `0..max_slots`.
    pub fn next_free_spawn_slot(&self, max_slots: usize) -> Option<usize> {
        let limit = max_slots.min(self.template.spawns.len());
        (0..limit).find(|&slot| !self.participants.iter().any(|p| p.spawn_slot == slot))
    }

    /// Records the original block state at `pos` using first-write-wins semantics so rollback
    /// always restores the exact template state.
    pub fn record_modified_block(&mut self, pos: BlockPos, original: BlockState) {
        self.modified_blocks.entry(pos).or_insert(original);
    }

    /// Resolves the credit-worthy attacker for `victim` within [`KILL_CREDIT_WINDOW_TICKS`].
    pub fn resolve_recent_attacker(&self, victim: Uuid, now_tick: u64) -> Option<Uuid> {
        let (att, hit_tick) = self.participant(victim)?.last_attacker?;
        if att == victim {
            return None;
        }
        if now_tick.saturating_sub(hit_tick) <= KILL_CREDIT_WINDOW_TICKS
            && self.participant(att).is_some()
        {
            Some(att)
        } else {
            None
        }
    }
}

/// Computes the exact 34 block coordinates forming a hollow `3×4×3` glass cage (`GLASS = 20`)
/// around `spawn` (`(ix, 76, iz)`):
/// - Floor `y - 1` (`y = 75`): full `3×3` glass floor (9 blocks)
/// - Walls `y` and `y + 1` (`y = 76, 77`): perimeter ring (8 + 8 = 16 blocks), keeping `(ix, 76, iz)`
///   and `(ix, 77, iz)` AIR for the standing player
/// - Roof `y + 2` (`y = 78`): full `3×3` glass roof (9 blocks)
pub fn cage_block_positions(spawn: &SpawnPoint) -> Vec<BlockPos> {
    let bx = spawn.x.floor() as i32;
    let by = spawn.y.floor() as i32;
    let bz = spawn.z.floor() as i32;
    let mut blocks = Vec::with_capacity(34);
    for dy in -1..=2 {
        for dx in -1..=1 {
            for dz in -1..=1 {
                // Leave the 2 interior standing blocks (feet & head) AIR.
                if dx == 0 && dz == 0 && (dy == 0 || dy == 1) {
                    continue;
                }
                blocks.push(BlockPos::new(bx + dx, by + dy, bz + dz));
            }
        }
    }
    blocks
}

/// Builds the `(BlockPos, BlockState::new(GLASS, 0))` batch for a single player's glass cage.
pub fn build_cage_batch(spawn: &SpawnPoint) -> Vec<(BlockPos, BlockState)> {
    let glass = BlockState::new(BLOCK_GLASS, 0);
    cage_block_positions(spawn)
        .into_iter()
        .map(|pos| (pos, glass))
        .collect()
}

/// Builds the `(BlockPos, BlockState::AIR)` batch clearing a single player's glass cage.
pub fn clear_cage_batch(spawn: &SpawnPoint) -> Vec<(BlockPos, BlockState)> {
    cage_block_positions(spawn)
        .into_iter()
        .map(|pos| (pos, BlockState::AIR))
        .collect()
}

/// Builds a single atomic `(BlockPos, BlockState::AIR)` batch clearing ALL 12 glass cages at `GO!`.
pub fn clear_all_cages_batch(template: &SkywarsArenaTemplate) -> Vec<(BlockPos, BlockState)> {
    let mut batch = Vec::with_capacity(template.spawns.len() * 34);
    for spawn in &template.spawns {
        for pos in cage_block_positions(spawn) {
            batch.push((pos, BlockState::AIR));
        }
    }
    batch
}
