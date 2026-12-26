//! Core-layer prediction-based anticheat engine for a05777MC (`AGPL-3.0-only`).
//!
//! Clean-room Rust architecture inspired by open-source simulation anticheats
//! (GrimAC / NoCheatPlus design principles): 1:1 vanilla client movement prediction,
//! 3D multi-box block collision & occlusion, Grim-style transaction ping-pong lag
//! compensation, raycast Reach/Hitbox, rotation GCD analysis, and exact tick-based mining.

pub mod aabb;
pub mod aim_ml;
pub mod blocks;
pub mod checks;
pub mod checks_combat;
pub mod checks_protocol;
pub mod checks_world;
pub mod collision;
pub mod engine;
pub mod math_lut;
pub mod player;
pub mod prediction;
pub mod transaction;

pub use aabb::{
    eye_position, look_vector, resolve_entity_collision, resolve_entity_collision_versioned, Aabb,
    CollisionResult,
};
pub use aim_ml::{AimInferenceResult, AimTickSample, AimWindowRing, LocalAimModel};
pub use blocks::{
    block_collision_heights_for_protocol, block_collision_top_y, block_collision_top_y_for_protocol,
    block_hardness, expected_break_ticks, expected_break_time_ms, is_bouncy_surface, is_climbable,
    is_climbable_at, is_climbable_state_at, is_full_cube, is_ice, is_liquid,
    is_occluding_for_raycast, is_open_fence_gate, is_placeable_against, is_slime, is_stairs,
    is_tall_fence_like, is_vanilla_instant_break, is_web, min_break_time_ms,
    vanilla_break_damage_per_tick, BlockLookup, ClosureBlockLookup, EmptyBlockLookup,
};
pub use checks::{
    dig_status, generic_ban_message, generic_ban_reason, generic_kick_message, CheckType,
    CheckViolation, ViolationAction,
};
pub use collision::{
    block_slipperiness, collect_collision_boxes, is_soul_sand, push_block_collision_boxes,
    segment_blocked_by_3d_boxes, BoxList, ExemptBlockOverlayLookup, FixedWorldCache,
    LocalWorldCache, OverlayCacheLookup, RaycastWorldCache, RAYCAST_WORLD_CACHE_CAP,
};
pub use engine::{AnticheatEngine, MovementCheckResult};
pub use math_lut::TrigMode;
pub use player::{
    AabbSample, ItemUseKind, PendingAttackFov, PendingKnockback, PendingScaffoldPlace,
    PlayerCheckData, TrackedCombatEntity, MAX_POSITION_HISTORY,
};
pub use transaction::{
    ConfirmedTxEvents, EntityPosUpdate, PendingTx, TransactionTracker, TxEvent, TxPongAnomaly,
    TxPongResult,
};
