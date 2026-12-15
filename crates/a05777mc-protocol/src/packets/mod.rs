//! Packet definitions and traits for all Minecraft 1.8.9 protocol states.

pub mod handshaking;
pub mod login;
pub mod play;
pub mod status;

use crate::error::ProtocolError;
use crate::varint::{PacketReader, PacketWriter};

/// Trait implemented by all encodable protocol packets.
pub trait PacketEncode {
    /// Returns the Minecraft 1.8.9 (Protocol 47) numeric packet ID.
    fn packet_id(&self) -> i32;

    /// Encodes the packet payload (excluding frame length and packet ID) into `writer`.
    fn encode(&self, writer: &mut PacketWriter);

    /// Convenience helper encoding the packet payload into a fresh `Vec<u8>`.
    fn encode_payload(&self) -> Vec<u8> {
        let mut writer = PacketWriter::new();
        self.encode(&mut writer);
        writer.into_inner()
    }
}

/// Trait implemented by all decodable protocol packets.
pub trait PacketDecode: Sized {
    /// Decodes a packet given its `packet_id` and payload `reader`.
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError>;
}

pub use handshaking::{HandshakingServerbound, NextState};
pub use login::{LoginClientbound, LoginServerbound};
pub use play::{
    mob_type, object_type, particle_extra_data_len, pos_flags, steer_flags, AttributeModifier,
    BlockChangeRecord, ChatPosition, ClientStatusAction, EntityActionKind, EntityProperty,
    MapChunkColumn, PlayClientbound, PlayServerbound, PlayerListAction, PlayerListAddEntry,
    ResourcePackResult, ScoreboardObjectiveMode, TeamMode, TitleAction, UpdateScoreAction,
    UseEntityAction, WireBlockEntity,
};
pub use status::{
    PlayerSample, PlayersInfo, StatusClientbound, StatusResponse, StatusServerbound, VersionInfo,
};
