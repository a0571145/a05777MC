//! a05777MC async Minecraft (1.8.9 - 26.4+) server library with core multi-version translation,
//! core anticheat, BungeeCord support, multi-world management, plugin integration, and 20 TPS game loop.

pub mod anticheat_bridge;
pub mod anvil;
pub mod auth;
pub mod chunk_pool;
pub mod combat;
pub mod commands;
pub mod crafting;
pub mod enchanting;
pub mod entities;
pub mod network;
pub mod persistence;
pub mod play;
pub mod server;

pub use auth::{
    mojang_server_hash, MojangSessionVerifier, OfflineSessionVerifier, RsaKeyPair, SessionVerifier,
    UnconfiguredOnlineSessionVerifier, DEFAULT_MOJANG_HAS_JOINED_URL,
};
pub use server::{ConnectedPlayer, RunningServer, Server, ServerBuilder, ServerInner};
