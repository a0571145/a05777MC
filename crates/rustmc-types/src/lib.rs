//! Core types and configuration for RustMC (Minecraft 1.8.9, Protocol 47).

pub mod chat;
pub mod config;
pub mod game;
pub mod item;
pub mod npc;
pub mod position;
pub mod profile;

pub use chat::{ChatColor, ChatComponent, ClickAction, ClickEvent, HoverAction, HoverEvent};
pub use config::{
    AnticheatCheckConfig, AnticheatConfig, BungeeCordConfig, ConfigError, MultiVersionConfig,
    NetworkConfig, PerformanceConfig, PluginConfig, ServerConfig, WorldConfig,
};
pub use game::{
    BlockState, Difficulty, Dimension, EntityId, GameMode, PlayerAbilities, MC_VERSION_1_8_9,
    PROTOCOL_VERSION_1_8_9,
};
pub use item::{hide_flags, CustomPotionEffect, ItemStack, Slot};
pub use npc::{HologramSpec, NpcSpec};
pub use position::{BlockPos, ChunkPos, Direction, Location};
pub use profile::{
    format_uuid_hyphenated, format_uuid_undashed, offline_uuid, parse_uuid_flexible, GameProfile,
    ProfileProperty,
};
