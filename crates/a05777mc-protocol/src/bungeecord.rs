//! BungeeCord IP forwarding handshake parser, BungeeCord plugin messaging subchannels
//! (Java `DataOutputStream.writeUTF` binary format), and `MC|Brand` helpers.

use crate::error::{BungeeCordError, ProtocolError};
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::{format_uuid_undashed, parse_uuid_flexible, ProfileProperty};
use std::net::IpAddr;
use uuid::Uuid;

/// BungeeCord proxy messaging channel name.
pub const BUNGEECORD_CHANNEL: &str = "BungeeCord";

/// Minecraft client/server brand plugin channel name.
pub const MC_BRAND_CHANNEL: &str = "MC|Brand";

/// Parsed BungeeCord IP-forwarding handshake extracted from `0x00 Handshake::server_address`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BungeeCordHandshake {
    pub server_host: String,
    pub client_ip: String,
    pub player_uuid: Uuid,
    pub properties: Vec<ProfileProperty>,
    pub is_fml: bool,
}

impl BungeeCordHandshake {
    /// Parses a BungeeCord-forwarded handshake `server_address` string.
    pub fn parse(raw: &str) -> Result<Self, BungeeCordError> {
        parse_bungeecord_handshake(raw)
    }

    /// Formats this handshake back into a BungeeCord `server_address` string (useful for testing).
    pub fn format_bungeecord_handshake(&self) -> String {
        format_bungeecord_handshake(self)
    }
}

/// Parses a BungeeCord-forwarded `Handshake::server_address` string.
///
/// Supports:
/// - 3-part: `host\0ip\0uuid`
/// - 4-part: `host\0ip\0uuid\0properties_json`
/// - Forge variants containing `\0FML\0` (e.g. `host\0FML\0\0ip\0uuid`, `host\0FML\0ip\0uuid`,
///   or trailing `\0FML\0`).
pub fn parse_bungeecord_handshake(raw: &str) -> Result<BungeeCordHandshake, BungeeCordError> {
    if !raw.contains('\0') {
        return Err(BungeeCordError::InvalidHandshake(
            "missing NUL delimiter".to_string(),
        ));
    }

    let parts: Vec<&str> = raw.split('\0').collect();
    if parts.len() < 3 {
        return Err(BungeeCordError::InvalidHandshake(format!(
            "expected at least 3 NUL-delimited parts, got {}",
            parts.len()
        )));
    }

    let server_host = parts[0].to_string();
    let mut is_fml = false;
    let mut fields: Vec<&str> = Vec::with_capacity(parts.len() - 1);

    for i in 1..parts.len() {
        let part = parts[i];
        if matches!(part, "FML" | "FML2" | "FML3") {
            is_fml = true;
            continue;
        }
        // Handle the extra empty segment produced by `\0FML*\0\0` or trailing `\0FML*\0`.
        if part.is_empty() && i > 1 && matches!(parts[i - 1], "FML" | "FML2" | "FML3") {
            continue;
        }
        fields.push(part);
    }

    if fields.len() != 2 && fields.len() != 3 {
        return Err(BungeeCordError::InvalidHandshake(format!(
            "expected 2 or 3 forwarded fields after host (ip, uuid[, properties]), got {}",
            fields.len()
        )));
    }

    let client_ip = fields[0];
    if client_ip.is_empty() || client_ip.parse::<IpAddr>().is_err() {
        return Err(BungeeCordError::InvalidHandshake(format!(
            "invalid forwarded client IP '{client_ip}'"
        )));
    }

    let player_uuid = parse_uuid_flexible(fields[1]).map_err(BungeeCordError::InvalidUuid)?;

    let properties = if fields.len() == 3 {
        serde_json::from_str::<Vec<ProfileProperty>>(fields[2])
            .map_err(BungeeCordError::InvalidPropertiesJson)?
    } else {
        Vec::new()
    };

    Ok(BungeeCordHandshake {
        server_host,
        client_ip: client_ip.to_string(),
        player_uuid,
        properties,
        is_fml,
    })
}

/// Formats a [`BungeeCordHandshake`] into a NUL-delimited BungeeCord handshake string.
pub fn format_bungeecord_handshake(hs: &BungeeCordHandshake) -> String {
    let mut out = String::new();
    out.push_str(&hs.server_host);
    if hs.is_fml {
        out.push_str("\0FML\0");
    }
    out.push('\0');
    out.push_str(&hs.client_ip);
    out.push('\0');
    out.push_str(&format_uuid_undashed(&hs.player_uuid));
    if !hs.properties.is_empty() {
        out.push('\0');
        out.push_str(
            &serde_json::to_string(&hs.properties).unwrap_or_else(|_| "[]".to_string()),
        );
    }
    out
}

/// Writes a string in Java `DataOutputStream.writeUTF` format (big-endian `u16` length + Java Modified UTF-8 bytes).
pub fn write_java_utf(buf: &mut Vec<u8>, s: &str) -> Result<(), BungeeCordError> {
    let encoded = crate::varint::encode_modified_utf8_exact(s, u16::MAX as usize)
        .map_err(BungeeCordError::UtfStringTooLong)?;
    buf.extend_from_slice(&(encoded.len() as u16).to_be_bytes());
    buf.extend_from_slice(&encoded);
    Ok(())
}

/// Reads a string in Java `DataInputStream.readUTF` format (big-endian `u16` length + Java Modified UTF-8 bytes).
pub fn read_java_utf(slice: &mut &[u8]) -> Result<String, BungeeCordError> {
    if slice.len() < 2 {
        return Err(BungeeCordError::UnexpectedEof);
    }
    let len = u16::from_be_bytes([slice[0], slice[1]]) as usize;
    *slice = &slice[2..];
    if slice.len() < len {
        return Err(BungeeCordError::UnexpectedEof);
    }
    let (head, tail) = slice.split_at(len);
    *slice = tail;
    crate::varint::decode_modified_utf8(head).map_err(BungeeCordError::InvalidPayload)
}

fn read_be_i16(slice: &mut &[u8]) -> Result<i16, BungeeCordError> {
    if slice.len() < 2 {
        return Err(BungeeCordError::UnexpectedEof);
    }
    let val = i16::from_be_bytes([slice[0], slice[1]]);
    *slice = &slice[2..];
    Ok(val)
}

fn read_be_u16(slice: &mut &[u8]) -> Result<u16, BungeeCordError> {
    if slice.len() < 2 {
        return Err(BungeeCordError::UnexpectedEof);
    }
    let val = u16::from_be_bytes([slice[0], slice[1]]);
    *slice = &slice[2..];
    Ok(val)
}

fn read_be_i32(slice: &mut &[u8]) -> Result<i32, BungeeCordError> {
    if slice.len() < 4 {
        return Err(BungeeCordError::UnexpectedEof);
    }
    let val = i32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]);
    *slice = &slice[4..];
    Ok(val)
}

fn read_exact_bytes(slice: &mut &[u8], len: usize) -> Result<Vec<u8>, BungeeCordError> {
    if slice.len() < len {
        return Err(BungeeCordError::UnexpectedEof);
    }
    let (head, tail) = slice.split_at(len);
    *slice = tail;
    Ok(head.to_vec())
}

fn split_comma_list(s: &str) -> Vec<String> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split(", ").map(|item| item.to_string()).collect()
    }
}

/// Typed representation of all BungeeCord `"BungeeCord"` plugin messaging subchannels.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BungeeCordPluginMessage {
    Connect {
        server: String,
    },
    ConnectOther {
        player: String,
        server: String,
    },
    IpRequest,
    IpResponse {
        ip: String,
        port: i32,
    },
    PlayerCountRequest {
        server: String,
    },
    PlayerCountResponse {
        server: String,
        count: i32,
    },
    PlayerListRequest {
        server: String,
    },
    PlayerListResponse {
        server: String,
        players: Vec<String>,
    },
    GetServersRequest,
    GetServersResponse {
        servers: Vec<String>,
    },
    Message {
        player: String,
        message: String,
    },
    GetServerRequest,
    GetServerResponse {
        server: String,
    },
    Forward {
        server: String,
        channel: String,
        data: Vec<u8>,
    },
    ForwardToPlayer {
        player: String,
        channel: String,
        data: Vec<u8>,
    },
    UuidRequest,
    UuidResponse {
        uuid: Uuid,
    },
    UuidOtherRequest {
        player: String,
    },
    UuidOtherResponse {
        player: String,
        uuid: Uuid,
    },
    ServerIpRequest {
        server: String,
    },
    ServerIpResponse {
        server: String,
        ip: String,
        port: u16,
    },
    KickPlayer {
        player: String,
        reason: String,
    },
    Custom {
        subchannel: String,
        data: Vec<u8>,
    },
}

impl BungeeCordPluginMessage {
    /// Encodes this message into BungeeCord Java `DataOutputStream` binary wire format.
    pub fn encode(&self) -> Result<Vec<u8>, BungeeCordError> {
        let mut buf = Vec::new();
        match self {
            Self::Connect { server } => {
                write_java_utf(&mut buf, "Connect")?;
                write_java_utf(&mut buf, server)?;
            }
            Self::ConnectOther { player, server } => {
                write_java_utf(&mut buf, "ConnectOther")?;
                write_java_utf(&mut buf, player)?;
                write_java_utf(&mut buf, server)?;
            }
            Self::IpRequest => {
                write_java_utf(&mut buf, "IP")?;
            }
            Self::IpResponse { ip, port } => {
                write_java_utf(&mut buf, "IP")?;
                write_java_utf(&mut buf, ip)?;
                buf.extend_from_slice(&port.to_be_bytes());
            }
            Self::PlayerCountRequest { server } => {
                write_java_utf(&mut buf, "PlayerCount")?;
                write_java_utf(&mut buf, server)?;
            }
            Self::PlayerCountResponse { server, count } => {
                write_java_utf(&mut buf, "PlayerCount")?;
                write_java_utf(&mut buf, server)?;
                buf.extend_from_slice(&count.to_be_bytes());
            }
            Self::PlayerListRequest { server } => {
                write_java_utf(&mut buf, "PlayerList")?;
                write_java_utf(&mut buf, server)?;
            }
            Self::PlayerListResponse { server, players } => {
                write_java_utf(&mut buf, "PlayerList")?;
                write_java_utf(&mut buf, server)?;
                write_java_utf(&mut buf, &players.join(", "))?;
            }
            Self::GetServersRequest => {
                write_java_utf(&mut buf, "GetServers")?;
            }
            Self::GetServersResponse { servers } => {
                write_java_utf(&mut buf, "GetServers")?;
                write_java_utf(&mut buf, &servers.join(", "))?;
            }
            Self::Message { player, message } => {
                write_java_utf(&mut buf, "Message")?;
                write_java_utf(&mut buf, player)?;
                write_java_utf(&mut buf, message)?;
            }
            Self::GetServerRequest => {
                write_java_utf(&mut buf, "GetServer")?;
            }
            Self::GetServerResponse { server } => {
                write_java_utf(&mut buf, "GetServer")?;
                write_java_utf(&mut buf, server)?;
            }
            Self::Forward {
                server,
                channel,
                data,
            } => {
                let len = i16::try_from(data.len()).map_err(|_| {
                    BungeeCordError::InvalidPayload(format!(
                        "Forward payload length {} exceeds i16::MAX",
                        data.len()
                    ))
                })?;
                write_java_utf(&mut buf, "Forward")?;
                write_java_utf(&mut buf, server)?;
                write_java_utf(&mut buf, channel)?;
                buf.extend_from_slice(&len.to_be_bytes());
                buf.extend_from_slice(data);
            }
            Self::ForwardToPlayer {
                player,
                channel,
                data,
            } => {
                let len = i16::try_from(data.len()).map_err(|_| {
                    BungeeCordError::InvalidPayload(format!(
                        "ForwardToPlayer payload length {} exceeds i16::MAX",
                        data.len()
                    ))
                })?;
                write_java_utf(&mut buf, "ForwardToPlayer")?;
                write_java_utf(&mut buf, player)?;
                write_java_utf(&mut buf, channel)?;
                buf.extend_from_slice(&len.to_be_bytes());
                buf.extend_from_slice(data);
            }
            Self::UuidRequest => {
                write_java_utf(&mut buf, "UUID")?;
            }
            Self::UuidResponse { uuid } => {
                write_java_utf(&mut buf, "UUID")?;
                write_java_utf(&mut buf, &format_uuid_undashed(uuid))?;
            }
            Self::UuidOtherRequest { player } => {
                write_java_utf(&mut buf, "UUIDOther")?;
                write_java_utf(&mut buf, player)?;
            }
            Self::UuidOtherResponse { player, uuid } => {
                write_java_utf(&mut buf, "UUIDOther")?;
                write_java_utf(&mut buf, player)?;
                write_java_utf(&mut buf, &format_uuid_undashed(uuid))?;
            }
            Self::ServerIpRequest { server } => {
                write_java_utf(&mut buf, "ServerIP")?;
                write_java_utf(&mut buf, server)?;
            }
            Self::ServerIpResponse { server, ip, port } => {
                write_java_utf(&mut buf, "ServerIP")?;
                write_java_utf(&mut buf, server)?;
                write_java_utf(&mut buf, ip)?;
                buf.extend_from_slice(&port.to_be_bytes());
            }
            Self::KickPlayer { player, reason } => {
                write_java_utf(&mut buf, "KickPlayer")?;
                write_java_utf(&mut buf, player)?;
                write_java_utf(&mut buf, reason)?;
            }
            Self::Custom { subchannel, data } => {
                write_java_utf(&mut buf, subchannel)?;
                buf.extend_from_slice(data);
            }
        }
        Ok(buf)
    }

    /// Decodes a backend-server -> proxy BungeeCord plugin message request.
    pub fn decode_request(mut data: &[u8]) -> Result<Self, BungeeCordError> {
        let subchannel = read_java_utf(&mut data)?;
        match subchannel.as_str() {
            "Connect" => Ok(Self::Connect {
                server: read_java_utf(&mut data)?,
            }),
            "ConnectOther" => Ok(Self::ConnectOther {
                player: read_java_utf(&mut data)?,
                server: read_java_utf(&mut data)?,
            }),
            "IP" => Ok(Self::IpRequest),
            "PlayerCount" => Ok(Self::PlayerCountRequest {
                server: read_java_utf(&mut data)?,
            }),
            "PlayerList" => Ok(Self::PlayerListRequest {
                server: read_java_utf(&mut data)?,
            }),
            "GetServers" => Ok(Self::GetServersRequest),
            "Message" => Ok(Self::Message {
                player: read_java_utf(&mut data)?,
                message: read_java_utf(&mut data)?,
            }),
            "GetServer" => Ok(Self::GetServerRequest),
            "Forward" => {
                let server = read_java_utf(&mut data)?;
                let channel = read_java_utf(&mut data)?;
                let len = read_be_i16(&mut data)?;
                if len < 0 {
                    return Err(BungeeCordError::InvalidPayload(format!(
                        "negative Forward length {len}"
                    )));
                }
                let payload = read_exact_bytes(&mut data, len as usize)?;
                Ok(Self::Forward {
                    server,
                    channel,
                    data: payload,
                })
            }
            "ForwardToPlayer" => {
                let player = read_java_utf(&mut data)?;
                let channel = read_java_utf(&mut data)?;
                let len = read_be_i16(&mut data)?;
                if len < 0 {
                    return Err(BungeeCordError::InvalidPayload(format!(
                        "negative ForwardToPlayer length {len}"
                    )));
                }
                let payload = read_exact_bytes(&mut data, len as usize)?;
                Ok(Self::ForwardToPlayer {
                    player,
                    channel,
                    data: payload,
                })
            }
            "UUID" => Ok(Self::UuidRequest),
            "UUIDOther" => Ok(Self::UuidOtherRequest {
                player: read_java_utf(&mut data)?,
            }),
            "ServerIP" => Ok(Self::ServerIpRequest {
                server: read_java_utf(&mut data)?,
            }),
            "KickPlayer" => Ok(Self::KickPlayer {
                player: read_java_utf(&mut data)?,
                reason: read_java_utf(&mut data)?,
            }),
            _ => Ok(Self::Custom {
                subchannel,
                data: data.to_vec(),
            }),
        }
    }

    /// Decodes a proxy -> backend-server BungeeCord plugin message response.
    pub fn decode_response(mut data: &[u8]) -> Result<Self, BungeeCordError> {
        let subchannel = read_java_utf(&mut data)?;
        match subchannel.as_str() {
            "IP" => Ok(Self::IpResponse {
                ip: read_java_utf(&mut data)?,
                port: read_be_i32(&mut data)?,
            }),
            "PlayerCount" => Ok(Self::PlayerCountResponse {
                server: read_java_utf(&mut data)?,
                count: read_be_i32(&mut data)?,
            }),
            "PlayerList" => {
                let server = read_java_utf(&mut data)?;
                let raw_list = read_java_utf(&mut data)?;
                Ok(Self::PlayerListResponse {
                    server,
                    players: split_comma_list(&raw_list),
                })
            }
            "GetServers" => {
                let raw_list = read_java_utf(&mut data)?;
                Ok(Self::GetServersResponse {
                    servers: split_comma_list(&raw_list),
                })
            }
            "GetServer" => Ok(Self::GetServerResponse {
                server: read_java_utf(&mut data)?,
            }),
            "Forward" => {
                let server = read_java_utf(&mut data)?;
                let channel = read_java_utf(&mut data)?;
                let len = read_be_i16(&mut data)?;
                if len < 0 {
                    return Err(BungeeCordError::InvalidPayload(format!(
                        "negative Forward length {len}"
                    )));
                }
                let payload = read_exact_bytes(&mut data, len as usize)?;
                Ok(Self::Forward {
                    server,
                    channel,
                    data: payload,
                })
            }
            "ForwardToPlayer" => {
                let player = read_java_utf(&mut data)?;
                let channel = read_java_utf(&mut data)?;
                let len = read_be_i16(&mut data)?;
                if len < 0 {
                    return Err(BungeeCordError::InvalidPayload(format!(
                        "negative ForwardToPlayer length {len}"
                    )));
                }
                let payload = read_exact_bytes(&mut data, len as usize)?;
                Ok(Self::ForwardToPlayer {
                    player,
                    channel,
                    data: payload,
                })
            }
            "UUID" => {
                let raw_uuid = read_java_utf(&mut data)?;
                let uuid = parse_uuid_flexible(&raw_uuid)?;
                Ok(Self::UuidResponse { uuid })
            }
            "UUIDOther" => {
                let player = read_java_utf(&mut data)?;
                let raw_uuid = read_java_utf(&mut data)?;
                let uuid = parse_uuid_flexible(&raw_uuid)?;
                Ok(Self::UuidOtherResponse { player, uuid })
            }
            "ServerIP" => Ok(Self::ServerIpResponse {
                server: read_java_utf(&mut data)?,
                ip: read_java_utf(&mut data)?,
                port: read_be_u16(&mut data)?,
            }),
            _ => Ok(Self::Custom {
                subchannel,
                data: data.to_vec(),
            }),
        }
    }
}

/// Encodes a server/client brand string for the `"MC|Brand"` plugin channel (VarInt-prefixed UTF-8).
pub fn encode_mc_brand(brand: &str) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.write_string(brand);
    writer.into_inner()
}

/// Decodes a `"MC|Brand"` plugin channel payload.
pub fn decode_mc_brand(data: &[u8]) -> Result<String, ProtocolError> {
    let mut reader = PacketReader::new(data);
    reader.read_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::offline_uuid;

    #[test]
    fn handshake_3_part_4_part_and_fml() {
        let uuid = offline_uuid("Notch");
        let undashed = format_uuid_undashed(&uuid);

        // 3-part
        let raw3 = format!("play.example.com\0192.168.1.50\0{undashed}");
        let hs3 = parse_bungeecord_handshake(&raw3).unwrap();
        assert_eq!(hs3.server_host, "play.example.com");
        assert_eq!(hs3.client_ip, "192.168.1.50");
        assert_eq!(hs3.player_uuid, uuid);
        assert!(hs3.properties.is_empty());
        assert!(!hs3.is_fml);
        assert_eq!(parse_bungeecord_handshake(&hs3.format_bungeecord_handshake()).unwrap(), hs3);

        // 4-part with properties JSON
        let props = vec![ProfileProperty {
            name: "textures".to_string(),
            value: "eyJ0ZXh0dXJlcyI6e319".to_string(),
            signature: Some("sig123".to_string()),
        }];
        let props_json = serde_json::to_string(&props).unwrap();
        let raw4 = format!("mc.server.org\02001:db8::1\0{undashed}\0{props_json}");
        let hs4 = parse_bungeecord_handshake(&raw4).unwrap();
        assert_eq!(hs4.server_host, "mc.server.org");
        assert_eq!(hs4.client_ip, "2001:db8::1");
        assert_eq!(hs4.player_uuid, uuid);
        assert_eq!(hs4.properties, props);
        assert!(!hs4.is_fml);
        assert_eq!(parse_bungeecord_handshake(&hs4.format_bungeecord_handshake()).unwrap(), hs4);

        // Forge \0FML\0 variants
        let fml_double_nul = format!("forge.host\0FML\0\010.0.0.5\0{undashed}\0{props_json}");
        let hs_fml1 = parse_bungeecord_handshake(&fml_double_nul).unwrap();
        assert!(hs_fml1.is_fml);
        assert_eq!(hs_fml1.server_host, "forge.host");
        assert_eq!(hs_fml1.client_ip, "10.0.0.5");
        assert_eq!(hs_fml1.properties, props);
        assert_eq!(
            parse_bungeecord_handshake(&hs_fml1.format_bungeecord_handshake()).unwrap(),
            hs_fml1
        );

        let fml_single_nul = format!("forge.host\0FML\010.0.0.5\0{undashed}");
        let hs_fml2 = parse_bungeecord_handshake(&fml_single_nul).unwrap();
        assert!(hs_fml2.is_fml);
        assert_eq!(hs_fml2.server_host, "forge.host");
        assert_eq!(hs_fml2.client_ip, "10.0.0.5");

        let fml_trailing = format!("forge.host\010.0.0.5\0{undashed}\0FML\0");
        let hs_fml3 = parse_bungeecord_handshake(&fml_trailing).unwrap();
        assert!(hs_fml3.is_fml);
        assert_eq!(hs_fml3.client_ip, "10.0.0.5");

        let fml2_modern = format!("forge119.host\0FML2\010.0.0.6\0{undashed}");
        let hs_fml2_modern = parse_bungeecord_handshake(&fml2_modern).unwrap();
        assert!(hs_fml2_modern.is_fml);
        assert_eq!(hs_fml2_modern.client_ip, "10.0.0.6");

        let fml3_modern = format!("forge120.host\0FML3\0\010.0.0.7\0{undashed}\0FML3\0");
        let hs_fml3_modern = parse_bungeecord_handshake(&fml3_modern).unwrap();
        assert!(hs_fml3_modern.is_fml);
        assert_eq!(hs_fml3_modern.client_ip, "10.0.0.7");
    }

    #[test]
    fn handshake_invalid_cases() {
        assert!(parse_bungeecord_handshake("play.example.com").is_err());
        assert!(parse_bungeecord_handshake("play.example.com\0FML\0").is_err());
        assert!(parse_bungeecord_handshake("host\0not-an-ip\0b50ad385829d3141a2167e7d7539ba7f").is_err());
        assert!(parse_bungeecord_handshake("host\x00127.0.0.1\0bad-uuid").is_err());
        assert!(parse_bungeecord_handshake(
            "host\x00127.0.0.1\0b50ad385829d3141a2167e7d7539ba7f\0{badjson"
        )
        .is_err());
        assert!(parse_bungeecord_handshake("host\0\0b50ad385829d3141a2167e7d7539ba7f").is_err());
    }

    #[test]
    fn plugin_message_requests_and_responses_round_trip() {
        let uuid = offline_uuid("Notch");

        let requests = [
            BungeeCordPluginMessage::Connect {
                server: "lobby".to_string(),
            },
            BungeeCordPluginMessage::ConnectOther {
                player: "Notch".to_string(),
                server: "factions".to_string(),
            },
            BungeeCordPluginMessage::IpRequest,
            BungeeCordPluginMessage::PlayerCountRequest {
                server: "ALL".to_string(),
            },
            BungeeCordPluginMessage::PlayerListRequest {
                server: "lobby".to_string(),
            },
            BungeeCordPluginMessage::GetServersRequest,
            BungeeCordPluginMessage::Message {
                player: "Notch".to_string(),
                message: "§aWelcome!".to_string(),
            },
            BungeeCordPluginMessage::GetServerRequest,
            BungeeCordPluginMessage::Forward {
                server: "ALL".to_string(),
                channel: "MyPlugin".to_string(),
                data: vec![1, 2, 3, 4],
            },
            BungeeCordPluginMessage::ForwardToPlayer {
                player: "Steve".to_string(),
                channel: "MyPlugin".to_string(),
                data: vec![9, 8, 7],
            },
            BungeeCordPluginMessage::UuidRequest,
            BungeeCordPluginMessage::UuidOtherRequest {
                player: "Steve".to_string(),
            },
            BungeeCordPluginMessage::ServerIpRequest {
                server: "survival".to_string(),
            },
            BungeeCordPluginMessage::KickPlayer {
                player: "Griefer".to_string(),
                reason: "Rule violation".to_string(),
            },
            BungeeCordPluginMessage::Custom {
                subchannel: "CustomSub".to_string(),
                data: vec![0xDE, 0xAD, 0xBE, 0xEF],
            },
        ];

        for msg in requests {
            let encoded = msg.encode().unwrap();
            let decoded = BungeeCordPluginMessage::decode_request(&encoded).unwrap();
            assert_eq!(decoded, msg);
        }

        let responses = [
            BungeeCordPluginMessage::IpResponse {
                ip: "127.0.0.1".to_string(),
                port: 54321,
            },
            BungeeCordPluginMessage::PlayerCountResponse {
                server: "ALL".to_string(),
                count: 42,
            },
            BungeeCordPluginMessage::PlayerListResponse {
                server: "lobby".to_string(),
                players: vec!["Notch".to_string(), "Steve".to_string()],
            },
            BungeeCordPluginMessage::PlayerListResponse {
                server: "empty".to_string(),
                players: vec![],
            },
            BungeeCordPluginMessage::GetServersResponse {
                servers: vec!["lobby".to_string(), "survival".to_string()],
            },
            BungeeCordPluginMessage::GetServerResponse {
                server: "lobby".to_string(),
            },
            BungeeCordPluginMessage::Forward {
                server: "ALL".to_string(),
                channel: "Sync".to_string(),
                data: vec![10, 20],
            },
            BungeeCordPluginMessage::ForwardToPlayer {
                player: "Notch".to_string(),
                channel: "Sync".to_string(),
                data: vec![30, 40],
            },
            BungeeCordPluginMessage::UuidResponse { uuid },
            BungeeCordPluginMessage::UuidOtherResponse {
                player: "Notch".to_string(),
                uuid,
            },
            BungeeCordPluginMessage::ServerIpResponse {
                server: "survival".to_string(),
                ip: "10.0.0.2".to_string(),
                port: 25566,
            },
            BungeeCordPluginMessage::Custom {
                subchannel: "ForwardedCustom".to_string(),
                data: vec![0x00, 0x03, 1, 2, 3],
            },
        ];

        for msg in responses {
            let encoded = msg.encode().unwrap();
            let decoded = BungeeCordPluginMessage::decode_response(&encoded).unwrap();
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn mc_brand_round_trip() {
        let encoded = encode_mc_brand("a05777MC 1.8.9");
        assert_eq!(encoded[0], 14);
        assert_eq!(decode_mc_brand(&encoded).unwrap(), "a05777MC 1.8.9");
    }

    #[test]
    fn java_utf_uses_modified_utf8() {
        let input = "a\0b\u{1F600}";
        let mut buf = Vec::new();
        write_java_utf(&mut buf, input).unwrap();
        assert!(!buf[2..].contains(&0x00));
        assert_eq!(u16::from_be_bytes([buf[0], buf[1]]) as usize, 1 + 2 + 1 + 6);
        let mut slice = buf.as_slice();
        assert_eq!(read_java_utf(&mut slice).unwrap(), input);
        assert!(slice.is_empty());
    }
}
