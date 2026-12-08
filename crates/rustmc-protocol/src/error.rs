//! Error types for the Minecraft 1.8.9 protocol codec and BungeeCord forwarding.

use crate::state::ConnectionState;
use thiserror::Error;

/// Errors that can occur when framing, encrypting, compressing, or decoding packets.
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("unexpected end of packet buffer")]
    UnexpectedEof,

    #[error("VarInt exceeds 5 bytes")]
    VarIntTooBig,

    #[error("VarLong exceeds 10 bytes")]
    VarLongTooBig,

    #[error("string length {len} exceeds maximum allowed {max}")]
    StringTooLong { len: usize, max: usize },

    #[error("negative length value {0}")]
    NegativeLength(i32),

    #[error("invalid UTF-8 string: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    #[error("invalid JSON payload: {0}")]
    Json(#[from] serde_json::Error),

    #[error("invalid UUID: {0}")]
    Uuid(#[from] uuid::Error),

    #[error("packet size {size} exceeds maximum {max} bytes")]
    PacketTooLarge { size: usize, max: usize },

    #[error("decompressed packet size {size} exceeds maximum {max} bytes")]
    DecompressedTooLarge { size: usize, max: usize },

    #[error("invalid frame: {0}")]
    InvalidFrame(String),

    #[error("I/O or compression error: {0}")]
    Io(#[from] std::io::Error),

    #[error("unknown packet ID 0x{id:02X} in state {state}")]
    UnknownPacketId { state: ConnectionState, id: i32 },

    #[error("invalid enum value {value} for {name}")]
    InvalidEnumValue { name: &'static str, value: i64 },

    #[error("invalid NBT data in slot: {0}")]
    InvalidNbt(String),

    #[error("invalid entity metadata: {0}")]
    InvalidMetadata(String),

    #[error("BungeeCord protocol error: {0}")]
    BungeeCord(#[from] BungeeCordError),
}

/// Errors that can occur when parsing or encoding BungeeCord handshakes or plugin messages.
#[derive(Debug, Error)]
pub enum BungeeCordError {
    #[error("invalid BungeeCord handshake: {0}")]
    InvalidHandshake(String),

    #[error("invalid player UUID in BungeeCord payload: {0}")]
    InvalidUuid(#[from] uuid::Error),

    #[error("invalid properties JSON in BungeeCord handshake: {0}")]
    InvalidPropertiesJson(#[from] serde_json::Error),

    #[error("unexpected end of BungeeCord plugin message")]
    UnexpectedEof,

    #[error("invalid UTF-8 in BungeeCord UTF string: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),

    #[error("Java UTF string length {0} exceeds u16::MAX")]
    UtfStringTooLong(usize),

    #[error("unknown BungeeCord subchannel: {0}")]
    UnknownSubchannel(String),

    #[error("invalid BungeeCord payload: {0}")]
    InvalidPayload(String),
}
