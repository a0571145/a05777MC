//! Typed BedWars domain events fired on [`a05777mc_plugin::EventBus`].

use crate::models::{
    ArenaId, ArenaState, BedwarsMode, Currency, GeneratorType, KillCause, SpecialItemKind,
    TeamColor, TrapType,
};
use a05777mc_plugin::{Cancellable, Event};
use a05777mc_types::{ItemStack, Location};
use uuid::Uuid;

/// Fired when a player attempts to join an arena.
#[derive(Clone, Debug)]
pub struct BedwarsPlayerJoinArenaEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub player_name: String,
    pub cancelled: bool,
}

/// Fired when a player leaves or disconnects from an arena.
#[derive(Clone, Debug)]
pub struct BedwarsPlayerLeaveArenaEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub was_spectator: bool,
}

/// Fired when an arena transitions between lifecycle states.
#[derive(Clone, Debug)]
pub struct BedwarsArenaStateChangeEvent {
    pub arena_id: ArenaId,
    pub old_state: ArenaState,
    pub new_state: ArenaState,
}

/// Fired when an arena match transitions from countdown into active play.
#[derive(Clone, Debug)]
pub struct BedwarsGameStartEvent {
    pub arena_id: ArenaId,
    pub mode: BedwarsMode,
    pub teams: Vec<TeamColor>,
    pub player_count: usize,
}

/// Fired when a BedWars match concludes.
#[derive(Clone, Debug)]
pub struct BedwarsGameEndEvent {
    pub arena_id: ArenaId,
    pub winning_team: Option<TeamColor>,
    pub winners: Vec<Uuid>,
    pub duration_secs: u64,
}

/// Fired when a player attempts to break an enemy team's bed.
#[derive(Clone, Debug)]
pub struct BedwarsBedBreakEvent {
    pub arena_id: ArenaId,
    pub team: TeamColor,
    pub breaker_uuid: Uuid,
    pub breaker_name: String,
    pub breaker_team: Option<TeamColor>,
    pub cancelled: bool,
}

/// Fired when a player is killed in a BedWars match (normal or final kill).
#[derive(Clone, Debug)]
pub struct BedwarsPlayerKillEvent {
    pub arena_id: ArenaId,
    pub victim_uuid: Uuid,
    pub victim_name: String,
    pub victim_team: TeamColor,
    pub killer_uuid: Option<Uuid>,
    pub killer_name: Option<String>,
    pub killer_team: Option<TeamColor>,
    pub cause: KillCause,
    pub is_final_kill: bool,
}

/// Fired when a dead player completes their respawn timer and returns to their base.
#[derive(Clone, Debug)]
pub struct BedwarsPlayerRespawnEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub team: TeamColor,
    pub spawn_location: Location,
}

/// Fired when the final player of a team without a bed is eliminated.
#[derive(Clone, Debug)]
pub struct BedwarsTeamEliminatedEvent {
    pub arena_id: ArenaId,
    pub team: TeamColor,
    pub remaining_teams: Vec<TeamColor>,
}

/// Fired before a player completes an item shop purchase.
#[derive(Clone, Debug)]
pub struct BedwarsShopPurchaseEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub item_id: String,
    pub display_name: String,
    pub currency: Currency,
    pub cost: u8,
    pub cancelled: bool,
}

/// Fired before a player purchases a team upgrade.
#[derive(Clone, Debug)]
pub struct BedwarsUpgradePurchaseEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub team: TeamColor,
    pub upgrade_id: String,
    pub new_level: u8,
    pub diamond_cost: u8,
    pub cancelled: bool,
}

/// Fired when an enemy intruder triggers a queued base trap.
#[derive(Clone, Debug)]
pub struct BedwarsTrapTriggerEvent {
    pub arena_id: ArenaId,
    pub target_team: TeamColor,
    pub intruder_uuid: Uuid,
    pub trap: TrapType,
    pub cancelled: bool,
}

/// Fired before a resource generator spawns an item drop.
#[derive(Clone, Debug)]
pub struct BedwarsGeneratorSpawnEvent {
    pub arena_id: ArenaId,
    pub generator_type: GeneratorType,
    pub team: Option<TeamColor>,
    pub location: Location,
    pub item: ItemStack,
    pub cancelled: bool,
}

/// Fired when a generator tier upgrades (e.g., Diamond II / III or Emerald II / III).
#[derive(Clone, Debug)]
pub struct BedwarsGeneratorUpgradeEvent {
    pub arena_id: ArenaId,
    pub generator_type: GeneratorType,
    pub new_tier: u8,
}

/// Fired before a player activates a special tactical BedWars item.
#[derive(Clone, Debug)]
pub struct BedwarsSpecialItemUseEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub kind: SpecialItemKind,
    pub location: Location,
    pub cancelled: bool,
}

/// Fired after an arena finishes rolling back block deltas to its pristine map state.
#[derive(Clone, Debug)]
pub struct BedwarsArenaResetEvent {
    pub arena_id: ArenaId,
    pub restored_blocks: usize,
}

/// Fired when a disconnected player attempts to rejoin their active BedWars match.
#[derive(Clone, Debug)]
pub struct BedwarsReconnectEvent {
    pub arena_id: ArenaId,
    pub player_uuid: Uuid,
    pub team: TeamColor,
    pub cancelled: bool,
}

macro_rules! impl_bw_cancellable {
    ($($ty:ty),* $(,)?) => {
        $(
            impl Cancellable for $ty {
                fn is_cancelled(&self) -> bool {
                    self.cancelled
                }

                fn set_cancelled(&mut self, cancelled: bool) {
                    self.cancelled = cancelled;
                }
            }
        )*
    };
}

impl_bw_cancellable!(
    BedwarsPlayerJoinArenaEvent,
    BedwarsBedBreakEvent,
    BedwarsShopPurchaseEvent,
    BedwarsUpgradePurchaseEvent,
    BedwarsTrapTriggerEvent,
    BedwarsGeneratorSpawnEvent,
    BedwarsSpecialItemUseEvent,
    BedwarsReconnectEvent,
);

macro_rules! impl_bw_cross_dso_events {
    ($($ty:ty => $schema_id:expr),* $(,)?) => {
        $(
            // SAFETY: `a05777mc-plugin`'s `build.rs` hashes `a05777mc-bedwars-api/src`,
            // `a05777mc-plugin/src`, `a05777mc-types/src`, and `Cargo.lock` into
            // `PLUGIN_ABI_FINGERPRINT`, guaranteeing identical layout and semantics across
            // any two DSOs with matching ABI fingerprints.
            unsafe impl Event for $ty {
                const CROSS_DSO_SCHEMA_ID: Option<u128> = Some($schema_id);
            }
        )*
    };
}

impl_bw_cross_dso_events!(
    BedwarsPlayerJoinArenaEvent  => 0x524d_4257_0001_4001_9b22_6e41_ad32_0001,
    BedwarsPlayerLeaveArenaEvent => 0x524d_4257_0001_4002_9b22_6e41_ad32_0002,
    BedwarsArenaStateChangeEvent => 0x524d_4257_0001_4003_9b22_6e41_ad32_0003,
    BedwarsGameStartEvent        => 0x524d_4257_0001_4004_9b22_6e41_ad32_0004,
    BedwarsGameEndEvent          => 0x524d_4257_0001_4005_9b22_6e41_ad32_0005,
    BedwarsBedBreakEvent         => 0x524d_4257_0001_4006_9b22_6e41_ad32_0006,
    BedwarsPlayerKillEvent       => 0x524d_4257_0001_4007_9b22_6e41_ad32_0007,
    BedwarsPlayerRespawnEvent    => 0x524d_4257_0001_4008_9b22_6e41_ad32_0008,
    BedwarsTeamEliminatedEvent   => 0x524d_4257_0001_4009_9b22_6e41_ad32_0009,
    BedwarsShopPurchaseEvent     => 0x524d_4257_0001_400a_9b22_6e41_ad32_000a,
    BedwarsUpgradePurchaseEvent  => 0x524d_4257_0001_400b_9b22_6e41_ad32_000b,
    BedwarsTrapTriggerEvent      => 0x524d_4257_0001_400c_9b22_6e41_ad32_000c,
    BedwarsGeneratorSpawnEvent   => 0x524d_4257_0001_400d_9b22_6e41_ad32_000d,
    BedwarsGeneratorUpgradeEvent => 0x524d_4257_0001_400e_9b22_6e41_ad32_000e,
    BedwarsSpecialItemUseEvent   => 0x524d_4257_0001_400f_9b22_6e41_ad32_000f,
    BedwarsArenaResetEvent       => 0x524d_4257_0001_4010_9b22_6e41_ad32_0010,
    BedwarsReconnectEvent        => 0x524d_4257_0001_4011_9b22_6e41_ad32_0011,
);
