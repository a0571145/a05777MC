//! RustMC async Minecraft (1.8.9 - 26.4+) server library with core multi-version translation,
//! core anticheat, BungeeCord support, multi-world management, plugin integration, and 20 TPS game loop.

pub mod anticheat_bridge;
pub mod auth;
pub mod combat;
pub mod commands;
pub mod entities;
pub mod network;
pub mod play;
pub mod server;

pub use auth::{
    mojang_server_hash, OfflineSessionVerifier, RsaKeyPair, SessionVerifier,
    UnconfiguredOnlineSessionVerifier,
};
pub use server::{ConnectedPlayer, RunningServer, Server, ServerBuilder, ServerInner};
