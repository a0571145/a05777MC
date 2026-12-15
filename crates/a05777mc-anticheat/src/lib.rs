//! Core-layer commercial anticheat engine for a05777MC.
//!
//! Designed to run directly inside `a05777mc-server`'s packet and tick pipeline with
//! lag-compensated AABB history, knockback compliance verification, 3D DDA voxel
//! raycasting, and 14 physics-backed checks.

pub mod aabb;
pub mod blocks;
pub mod checks;
pub mod engine;
pub mod player;

pub use aabb::{eye_position, look_vector, Aabb};
pub use blocks::{
    block_collision_heights_for_protocol, block_collision_top_y, block_collision_top_y_for_protocol,
    block_hardness, expected_break_time_ms, is_bouncy_surface, is_climbable, is_climbable_at,
    is_climbable_state_at, is_full_cube, is_ice, is_liquid, is_occluding_for_raycast,
    is_open_fence_gate, is_placeable_against, is_slime, is_stairs, is_tall_fence_like,
    is_vanilla_instant_break, is_web, min_break_time_ms, BlockLookup, ClosureBlockLookup,
    EmptyBlockLookup,
};
pub use checks::{dig_status, CheckType, CheckViolation, ViolationAction};
pub use engine::{AnticheatEngine, MovementCheckResult};
pub use player::{
    AabbSample, PendingAttackFov, PendingKnockback, PendingScaffoldPlace, PlayerCheckData,
    MAX_POSITION_HISTORY,
};
