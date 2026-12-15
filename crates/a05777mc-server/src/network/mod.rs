//! Network handshake, status ping, login/encryption, BungeeCord validation, and async Play loop.

pub mod bungee;
pub mod connection;

pub use bungee::{validate_bungeecord_login, BungeeRejectReason, ForwardedIdentity};
