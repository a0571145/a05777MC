//! Status (Server List Ping) state packets (Minecraft `1.8.9`–`26.4+`).

use crate::error::ProtocolError;
use crate::packets::{PacketDecode, PacketEncode};
use crate::state::ConnectionState;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::ChatComponent;
use serde::{Deserialize, Serialize};

/// Server version section inside a `0x00 Response` status JSON payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VersionInfo {
    pub name: String,
    pub protocol: i32,
}

/// Individual player entry inside [`PlayersInfo::sample`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlayerSample {
    pub name: String,
    pub id: String,
}

/// Online/max player counts and optional sample list inside [`StatusResponse`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlayersInfo {
    pub max: usize,
    pub online: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sample: Vec<PlayerSample>,
}

/// Structured Server List Ping JSON payload for `0x00 Response`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StatusResponse {
    pub version: VersionInfo,
    pub players: PlayersInfo,
    pub description: ChatComponent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
    #[serde(
        default,
        rename = "enforcesSecureChat",
        skip_serializing_if = "Option::is_none"
    )]
    pub enforces_secure_chat: Option<bool>,
}

impl StatusResponse {
    /// Builder helper to configure the `1.19.1+` `enforcesSecureChat` status field.
    pub fn with_enforces_secure_chat(mut self, enforces: bool) -> Self {
        self.enforces_secure_chat = Some(enforces);
        self
    }

    /// Serializes this status response into JSON for `StatusClientbound::Response`.
    pub fn to_json(&self) -> Result<String, ProtocolError> {
        Ok(serde_json::to_string(self)?)
    }

    /// Serializes this status response into JSON using protocol-appropriate text schema:
    /// - `< 735` (`1.8.9`–`1.15.2`): downgrades `#rrggbb` RGB hex colors to nearest legacy 16-color.
    /// - `735..765` (`1.16`–`1.20.2`): standard legacy JSON chat schema with RGB hex support.
    /// - `765..770` (`1.20.3`–`1.21.4`): drops removed `show_achievement` / clamps `show_item` count.
    /// - `>= 770` (`1.21.5+`): snake_case `click_event`/`hover_event` with validated typed fields.
    pub fn to_json_for_protocol(&self, protocol: i32) -> Result<String, ProtocolError> {
        if (735..765).contains(&protocol) {
            return self.to_json();
        }
        #[derive(Serialize)]
        struct StatusResponseWire<'a> {
            version: &'a VersionInfo,
            players: &'a PlayersInfo,
            description: serde_json::Value,
            #[serde(skip_serializing_if = "Option::is_none")]
            favicon: Option<&'a str>,
            #[serde(rename = "enforcesSecureChat", skip_serializing_if = "Option::is_none")]
            enforces_secure_chat: Option<bool>,
        }
        let desc_json = self.description.to_json_string_for_protocol(protocol);
        let description: serde_json::Value = serde_json::from_str(&desc_json)?;
        let wire = StatusResponseWire {
            version: &self.version,
            players: &self.players,
            description,
            favicon: self.favicon.as_deref(),
            enforces_secure_chat: self.enforces_secure_chat,
        };
        Ok(serde_json::to_string(&wire)?)
    }

    /// Parses a [`StatusResponse`] from a JSON string.
    pub fn from_json(json: &str) -> Result<Self, ProtocolError> {
        Ok(serde_json::from_str(json)?)
    }
}

/// Serverbound packets in the `Status` state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StatusServerbound {
    /// `0x00` — Server list status request (empty payload).
    Request,
    /// `0x01` — Ping request with client timestamp/nonce.
    Ping { payload: i64 },
}

impl PacketEncode for StatusServerbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::Request => 0x00,
            Self::Ping { .. } => 0x01,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::Request => {}
            Self::Ping { payload } => writer.write_i64(*payload),
        }
    }
}

impl PacketDecode for StatusServerbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => Ok(Self::Request),
            0x01 => Ok(Self::Ping {
                payload: reader.read_i64()?,
            }),
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Status,
                id,
            }),
        }
    }
}

/// Clientbound packets in the `Status` state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StatusClientbound {
    /// `0x00` — JSON status response.
    Response { json_response: String },
    /// `0x01` — Ping response echoing client `payload`.
    Pong { payload: i64 },
}

impl StatusClientbound {
    /// Builds a `0x00 Response` packet from a structured [`StatusResponse`].
    pub fn from_status_response(resp: &StatusResponse) -> Result<Self, ProtocolError> {
        Ok(Self::Response {
            json_response: resp.to_json()?,
        })
    }

    /// Builds a `0x00 Response` packet using protocol-appropriate JSON text component formatting.
    pub fn from_status_response_for_protocol(
        resp: &StatusResponse,
        protocol: i32,
    ) -> Result<Self, ProtocolError> {
        Ok(Self::Response {
            json_response: resp.to_json_for_protocol(protocol)?,
        })
    }
}

impl PacketEncode for StatusClientbound {
    fn packet_id(&self) -> i32 {
        match self {
            Self::Response { .. } => 0x00,
            Self::Pong { .. } => 0x01,
        }
    }

    fn encode(&self, writer: &mut PacketWriter) {
        match self {
            Self::Response { json_response } => writer.write_string(json_response),
            Self::Pong { payload } => writer.write_i64(*payload),
        }
    }
}

impl PacketDecode for StatusClientbound {
    fn decode(packet_id: i32, reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        match packet_id {
            0x00 => Ok(Self::Response {
                json_response: reader.read_string()?,
            }),
            0x01 => Ok(Self::Pong {
                payload: reader.read_i64()?,
            }),
            id => Err(ProtocolError::UnknownPacketId {
                state: ConnectionState::Status,
                id,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::{MC_VERSION_1_8_9, PROTOCOL_VERSION_1_8_9};

    #[test]
    fn status_packets_round_trip() {
        let sb = [
            StatusServerbound::Request,
            StatusServerbound::Ping {
                payload: 1_700_000_000_000,
            },
        ];
        for pkt in sb {
            let mut w = PacketWriter::new();
            pkt.encode(&mut w);
            let mut r = PacketReader::new(w.as_slice());
            let dec = StatusServerbound::decode(pkt.packet_id(), &mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(dec, pkt);
        }

        let status = StatusResponse {
            version: VersionInfo {
                name: MC_VERSION_1_8_9.to_string(),
                protocol: PROTOCOL_VERSION_1_8_9,
            },
            players: PlayersInfo {
                max: 100,
                online: 1,
                sample: vec![PlayerSample {
                    name: "Notch".to_string(),
                    id: "069a79f4-44e9-4726-a5be-fca90e38aaf5".to_string(),
                }],
            },
            description: ChatComponent::text("a05777MC 1.8.9 Server"),
            favicon: Some("data:image/png;base64,AAAA".to_string()),
            enforces_secure_chat: None,
        };

        let raw = status.to_json().unwrap();
        assert!(!raw.contains("enforcesSecureChat"));

        let cb = [
            StatusClientbound::from_status_response(&status).unwrap(),
            StatusClientbound::Pong {
                payload: 1_700_000_000_000,
            },
        ];
        for pkt in cb {
            let mut w = PacketWriter::new();
            pkt.encode(&mut w);
            let mut r = PacketReader::new(w.as_slice());
            let dec = StatusClientbound::decode(pkt.packet_id(), &mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(dec, pkt);
        }

        let parsed_status = StatusResponse::from_json(&raw).unwrap();
        assert_eq!(parsed_status, status);

        let secure_status = status.clone().with_enforces_secure_chat(false);
        let secure_json = secure_status.to_json().unwrap();
        assert!(secure_json.contains(r#""enforcesSecureChat":false"#));
        assert_eq!(
            StatusResponse::from_json(&secure_json).unwrap(),
            secure_status
        );
    }

    #[test]
    fn status_response_to_json_for_protocol_downgrades_hex_colors_below_1_16() {
        let status = StatusResponse {
            version: VersionInfo {
                name: MC_VERSION_1_8_9.to_string(),
                protocol: PROTOCOL_VERSION_1_8_9,
            },
            players: PlayersInfo {
                max: 100,
                online: 0,
                sample: vec![],
            },
            description: ChatComponent::text("a05777MC").with_hex_color("#FFAA00"),
            favicon: None,
            enforces_secure_chat: None,
        };

        for proto in [47, 340, 578] {
            let json = status.to_json_for_protocol(proto).unwrap();
            assert!(!json.contains('#'), "unexpected hex color for proto {proto}: {json}");
            assert!(json.contains(r#""color":"gold""#), "expected gold for proto {proto}: {json}");
        }

        let json_1_16 = status.to_json_for_protocol(735).unwrap();
        assert!(json_1_16.contains(r##""color":"#ffaa00""##));
    }
}
