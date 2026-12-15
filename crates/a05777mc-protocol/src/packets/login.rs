//! Login state packets (Minecraft 1.8.9, Protocol 47).

use crate::error::ProtocolError;
use crate::packets::{PacketDecode, PacketEncode};
use crate::state::ConnectionState;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::{format_uuid_hyphenated, parse_uuid_flexible, ChatComponent};
use uuid::Uuid;

/// Serverbound packets in the `Login` state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoginServerbound {
    /// `0x00` — Client initiates login with its username.
    LoginStart { name: String },
    /// `0x01` — Client responds to `EncryptionRequest` with RSA-encrypted secret and token.
    EncryptionResponse {
        shared_secret: Vec<u8>,
        verify_token: Vec<u8>,
    },
}

impl PacketEncode for LoginServerbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::LoginStart { .. } => 0x00,
            Self::EncryptionResponse { .. } => 0x01,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::LoginStart { name } => writer.write_string(name),
            Self::EncryptionResponse {
                shared_secret,
                verify_token,
            } => {
                writer.write_byte_array(shared_secret);
                writer.write_byte_array(verify_token);
            }
        }
    }
}

impl PacketDecode for LoginServerbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => Ok(Self::LoginStart {
                name: reader.read_string_bounded(16)?,
            }),
            0x01 => Ok(Self::EncryptionResponse {
                shared_secret: reader.read_byte_array()?,
                verify_token: reader.read_byte_array()?,
            }),
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id,
            }),
        }
    }
}

/// Clientbound packets in the `Login` state.
#[derive(Clone, Debug, PartialEq)]
pub enum LoginClientbound {
    /// `0x00` — Disconnects client during login with a JSON chat reason.
    Disconnect { reason: ChatComponent },
    /// `0x01` — Requests online-mode encryption from client.
    EncryptionRequest {
        server_id: String,
        public_key: Vec<u8>,
        verify_token: Vec<u8>,
    },
    /// `0x02` — Login succeeded; transitions to `Play`.
    ///
    /// Note: in Protocol 47 (1.8.9), `uuid` is encoded on the wire as a **36-char hyphenated UTF-8 string**.
    LoginSuccess { uuid: Uuid, username: String },
    /// `0x03` — Enables zlib packet compression for all subsequent packets when `threshold >= 0`.
    SetCompression { threshold: i32 },
}

impl PacketEncode for LoginClientbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::Disconnect { .. } => 0x00,
            Self::EncryptionRequest { .. } => 0x01,
            Self::LoginSuccess { .. } => 0x02,
            Self::SetCompression { .. } => 0x03,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::Disconnect { reason } => writer.write_string(&reason.to_json_string_legacy()),
            Self::EncryptionRequest {
                server_id,
                public_key,
                verify_token,
            } => {
                writer.write_string(server_id);
                writer.write_byte_array(public_key);
                writer.write_byte_array(verify_token);
            }
            Self::LoginSuccess { uuid, username } => {
                // Protocol 47 invariant: UUID is a 36-char hyphenated UTF-8 string!
                writer.write_string(&format_uuid_hyphenated(uuid));
                writer.write_string(username);
            }
            Self::SetCompression { threshold } => writer.write_varint(*threshold),
        }
    }
}

impl PacketDecode for LoginClientbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => {
                let raw = reader.read_string()?;
                Ok(Self::Disconnect {
                    reason: ChatComponent::from_json_str(&raw)?,
                })
            }
            0x01 => Ok(Self::EncryptionRequest {
                server_id: reader.read_string_bounded(20)?,
                public_key: reader.read_byte_array()?,
                verify_token: reader.read_byte_array()?,
            }),
            0x02 => {
                let uuid_str = reader.read_string_bounded(36)?;
                let uuid = parse_uuid_flexible(&uuid_str)?;
                let username = reader.read_string()?;
                Ok(Self::LoginSuccess { uuid, username })
            }
            0x03 => Ok(Self::SetCompression {
                threshold: reader.read_varint()?,
            }),
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Login,
                id,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::offline_uuid;

    #[test]
    fn login_serverbound_round_trip() {
        let packets = [
            LoginServerbound::LoginStart {
                name: "Steve".to_string(),
            },
            LoginServerbound::EncryptionResponse {
                shared_secret: vec![1, 2, 3, 4],
                verify_token: vec![5, 6, 7, 8],
            },
        ];
        for pkt in packets {
            let mut w = PacketWriter::new();
            pkt.encode(&mut w);
            let mut r = PacketReader::new(w.as_slice());
            let dec = LoginServerbound::decode(pkt.packet_id(), &mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(dec, pkt);
        }
    }

    #[test]
    fn login_clientbound_round_trip_and_uuid_wire_format() {
        let uuid = offline_uuid("Notch");
        let success = LoginClientbound::LoginSuccess {
            uuid,
            username: "Notch".to_string(),
        };
        let mut w = PacketWriter::new();
        success.encode(&mut w);
        // Verify first field is a 36-byte hyphenated UUID string (length byte 0x24 = 36)
        assert_eq!(w.as_slice()[0], 36);
        assert_eq!(&w.as_slice()[1..37], format_uuid_hyphenated(&uuid).as_bytes());

        let packets = [
            LoginClientbound::Disconnect {
                reason: ChatComponent::text("You are banned"),
            },
            LoginClientbound::EncryptionRequest {
                server_id: String::new(),
                public_key: vec![0x30, 0x81, 0x9F],
                verify_token: vec![0xAA, 0xBB, 0xCC, 0xDD],
            },
            success,
            LoginClientbound::SetCompression { threshold: 256 },
        ];
        for pkt in packets {
            let mut w = PacketWriter::new();
            pkt.encode(&mut w);
            let mut r = PacketReader::new(w.as_slice());
            let dec = LoginClientbound::decode(pkt.packet_id(), &mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(dec, pkt);
        }
    }

    #[test]
    fn login_start_bounds_username_to_16_and_disconnect_downgrades_hex_colors() {
        // LoginStart > 16 chars rejected
        let mut w = PacketWriter::new();
        w.write_string("ThisNameIsTooLong17");
        let mut r = PacketReader::new(w.as_slice());
        assert!(matches!(
            LoginServerbound::decode(0x00, &mut r),
            Err(ProtocolError::StringTooLong { len: 19, max: 16 })
        ));

        // LoginStart == 16 chars accepted
        let mut w16 = PacketWriter::new();
        w16.write_string("Exactly16Chars!!");
        let mut r16 = PacketReader::new(w16.as_slice());
        assert_eq!(
            LoginServerbound::decode(0x00, &mut r16).unwrap(),
            LoginServerbound::LoginStart {
                name: "Exactly16Chars!!".to_string(),
            }
        );

        // Protocol 47 LoginClientbound::Disconnect downgrades RGB hex colors to nearest 16-color
        let disc = LoginClientbound::Disconnect {
            reason: ChatComponent::text("Sunset").with_hex_color("#FFAA00"),
        };
        let mut wd = PacketWriter::new();
        disc.encode(&mut wd);
        let mut rd = PacketReader::new(wd.as_slice());
        let raw_json = rd.read_string().unwrap();
        assert!(!raw_json.contains('#'), "unexpected hex in 1.8.9 login disconnect: {raw_json}");
        assert!(raw_json.contains(r#""color":"gold""#));
    }
}
