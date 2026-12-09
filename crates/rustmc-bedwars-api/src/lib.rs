//! Commercial BedWars Extension API crate for RustMC.
//!
//! Third-party plugins depend only on `rustmc-types`, `rustmc-plugin`, and `rustmc-bedwars-api`
//! to subscribe to typed BedWars events, query arena/player stats via [`BedwarsApi`], and
//! register custom shop items, categories, team upgrades, traps, special items, cosmetics,
//! scoreboards, placeholders, party hooks, and stats storage backends.

pub mod api;
pub mod events;
pub mod extensions;
pub mod models;
pub mod stats;

pub use api::BedwarsApi;
pub use events::{
    BedwarsArenaResetEvent, BedwarsArenaStateChangeEvent, BedwarsBedBreakEvent, BedwarsGameEndEvent,
    BedwarsGameStartEvent, BedwarsGeneratorSpawnEvent, BedwarsGeneratorUpgradeEvent,
    BedwarsPlayerJoinArenaEvent, BedwarsPlayerKillEvent, BedwarsPlayerLeaveArenaEvent,
    BedwarsPlayerRespawnEvent, BedwarsReconnectEvent, BedwarsShopPurchaseEvent,
    BedwarsSpecialItemUseEvent, BedwarsTeamEliminatedEvent, BedwarsTrapTriggerEvent,
    BedwarsUpgradePurchaseEvent,
};
pub use extensions::{
    CosmeticHook, CustomTeamUpgradeDef, CustomTrapHandler, PartyHook, PlaceholderProvider,
    ScoreboardProvider, ShopCategoryDef, ShopCategoryProvider, ShopItemDef, SpecialItemHandler,
    StatsStorageBackend, TeamUpgradeHandler,
};
pub use models::{
    extract_english_arena_name, ArenaConfig, ArenaId, ArenaState, BedwarsGlobalConfig,
    BedwarsMode, Currency, ForgeRatesOverride, GamePhase, GeneratorPointConfig, GeneratorType,
    KillCause, LocConfig, PhaseScheduleConfig, RewardsConfig, SpecialItemKind, TeamArenaConfig,
    TeamColor, TrapType, Vec3Config,
};
pub use stats::{
    prestige_for_level, prestige_for_level_localized, ArenaSnapshot, BedwarsPlayerStats,
    LeaderboardEntry, LeaderboardMetric, TeamSnapshot,
};
