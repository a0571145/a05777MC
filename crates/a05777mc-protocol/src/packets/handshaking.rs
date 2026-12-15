//! Handshaking state packets (Minecraft 1.8.9, Protocol 47).

use crate::error::ProtocolError;
use crate::packets::{PacketDecode, PacketEncode};
use crate::state::ConnectionState;
use crate::varint::{PacketReader, PacketWriter};

/// Target protocol state requested by the client in a `0x00 Handshake` packet.
#[repr(i32)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum NextState {
    Status = 1,
    Login = 2,
    /// `1.20.5+` (`>= 766`) Transfer intent; transitions into the `Login` state.
    Transfer = 3,
}

impl NextState {
    /// Converts a VarInt `next_state` value (`1`, `2`, or `3`) into [`NextState`].
    pub const fn from_i32(val: i32) -> Option<Self> {
        match val {
            1 => Some(Self::Status),
            2 => Some(Self::Login),
            3 => Some(Self::Transfer),
            _ => None,
        }
    }

    /// Returns the numeric protocol value (`1`, `2`, or `3`).
    pub const fn as_i32(self) -> i32 {
        self as i32
    }

    /// Converts to the corresponding [`ConnectionState`].
    pub const fn to_connection_state(self) -> ConnectionState {
        match self {
            Self::Status => ConnectionState::Status,
            Self::Login | Self::Transfer => ConnectionState::Login,
        }
    }
}

/// Serverbound packets in the `Handshaking` state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum HandshakingServerbound {
    /// `0x00` — Client handshake initiating Status or Login.
    Handshake {
        protocol_version: i32,
        server_address: String,
        server_port: u16,
        next_state: NextState,
    },
}

impl PacketEncode for HandshakingServerbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::Handshake { .. } => 0x00,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::Handshake {
                protocol_version,
                server_address,
                server_port,
                next_state,
            } => {
                writer.write_varint(*protocol_version);
                writer.write_string(server_address);
                writer.write_u16(*server_port);
                writer.write_varint(next_state.as_i32());
            }
        }
    }
}

impl PacketDecode for HandshakingServerbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => {
                let protocol_version = reader.read_varint()?;
                // Allow large strings for BungeeCord 4-part forwarding with Mojang skin properties.
                let server_address = reader.read_string()?;
                let server_port = reader.read_u16()?;
                let raw_state = reader.read_varint()?;
                let next_state = NextState::from_i32(raw_state).ok_or(
                    ProtocolError::InvalidEnumValue {
                        name: "NextState",
                        value: raw_state as i64,
                    },
                )?;
                Ok(Self::Handshake {
                    protocol_version,
                    server_address,
                    server_port,
                    next_state,
                })
            }
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Handshaking,
                id,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::PROTOCOL_VERSION_1_8_9;

    #[test]
    fn handshake_round_trip() {
        for next_state in [NextState::Status, NextState::Login, NextState::Transfer] {
            let pkt = HandshakingServerbound::Handshake {
                protocol_version: PROTOCOL_VERSION_1_8_9,
                server_address: "play.example.com".to_string(),
                server_port: 25565,
                next_state,
            };
            let mut w = PacketWriter::new();
            pkt.encode(&mut w);
            let mut r = PacketReader::new(w.as_slice());
            let decoded = HandshakingServerbound::decode(pkt.packet_id(), &mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(decoded, pkt);
        }

        assert_eq!(NextState::from_i32(3), Some(NextState::Transfer));
        assert_eq!(NextState::Transfer.as_i32(), 3);
        assert_eq!(NextState::Transfer.to_connection_state(), ConnectionState::Login);
        assert_eq!(NextState::from_i32(4), None);
    }
}
