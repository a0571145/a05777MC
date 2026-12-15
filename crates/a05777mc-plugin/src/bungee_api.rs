//! BungeeCord / Waterfall plugin messaging API (`"BungeeCord"` channel) and Java
//! `DataOutputStream.writeUTF` / `DataInputStream.readUTF` wire encoding.

use crate::server_api::ServerHandle;
use std::sync::Arc;
use uuid::Uuid;

/// Official BungeeCord plugin messaging channel name.
pub const BUNGEECORD_CHANNEL: &str = "BungeeCord";

/// Encodes a string in Java `DataOutputStream.writeUTF` Modified UTF-8 format:
/// 2-byte big-endian `u16` byte length followed by Modified UTF-8 bytes
/// (`\0` as `0xC0 0x80` and supplementary `U+10000+` as CESU-8 surrogate pairs).
pub fn write_utf(buf: &mut Vec<u8>, s: &str) -> anyhow::Result<()> {
    let mut encoded = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        if (1..=0x7F).contains(&code) {
            encoded.push(code as u8);
        } else if code == 0 || code <= 0x07FF {
            encoded.push(0xC0 | ((code >> 6) & 0x1F) as u8);
            encoded.push(0x80 | (code & 0x3F) as u8);
        } else if code <= 0xFFFF {
            encoded.push(0xE0 | ((code >> 12) & 0x0F) as u8);
            encoded.push(0x80 | ((code >> 6) & 0x3F) as u8);
            encoded.push(0x80 | (code & 0x3F) as u8);
        } else {
            let mut units = [0u16; 2];
            for u in ch.encode_utf16(&mut units) {
                let c = *u as u32;
                encoded.push(0xE0 | ((c >> 12) & 0x0F) as u8);
                encoded.push(0x80 | ((c >> 6) & 0x3F) as u8);
                encoded.push(0x80 | (c & 0x3F) as u8);
            }
        }
    }
    let len = u16::try_from(encoded.len()).map_err(|_| {
        anyhow::anyhow!(
            "Modified UTF-8 length {} exceeds Java writeUTF u16 maximum (65535)",
            encoded.len()
        )
    })?;
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(&encoded);
    Ok(())
}

/// Decodes a Java `DataInputStream.readUTF` Modified UTF-8 string from `cursor`, advancing it.
pub fn read_utf(cursor: &mut &[u8]) -> Option<String> {
    let len = read_u16(cursor)? as usize;
    if cursor.len() < len {
        return None;
    }
    let (str_bytes, rest) = cursor.split_at(len);
    *cursor = rest;
    decode_modified_utf8(str_bytes)
}

fn decode_modified_utf8(bytes: &[u8]) -> Option<String> {
    if bytes.iter().all(|&b| (1..=0x7F).contains(&b)) {
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 == 0 {
            return None;
        } else if b0 < 0x80 {
            out.push(b0 as char);
            i += 1;
        } else if (b0 & 0xE0) == 0xC0 {
            if i + 1 >= bytes.len() {
                return None;
            }
            let b1 = bytes[i + 1];
            if (b1 & 0xC0) != 0x80 {
                return None;
            }
            let unit = (((b0 & 0x1F) as u32) << 6) | ((b1 & 0x3F) as u32);
            if unit != 0 && unit < 0x80 {
                return None;
            }
            out.push(char::from_u32(unit)?);
            i += 2;
        } else if (b0 & 0xF0) == 0xE0 {
            if i + 2 >= bytes.len() {
                return None;
            }
            let b1 = bytes[i + 1];
            let b2 = bytes[i + 2];
            if (b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80 {
                return None;
            }
            let u1 = (((b0 & 0x0F) as u16) << 12) | (((b1 & 0x3F) as u16) << 6) | ((b2 & 0x3F) as u16);
            if u1 < 0x0800 {
                return None;
            }
            if (0xD800..=0xDBFF).contains(&u1) {
                if i + 5 >= bytes.len() {
                    return None;
                }
                let s0 = bytes[i + 3];
                let s1 = bytes[i + 4];
                let s2 = bytes[i + 5];
                if (s0 & 0xF0) != 0xE0 || (s1 & 0xC0) != 0x80 || (s2 & 0xC0) != 0x80 {
                    return None;
                }
                let u2 = (((s0 & 0x0F) as u16) << 12)
                    | (((s1 & 0x3F) as u16) << 6)
                    | ((s2 & 0x3F) as u16);
                if !(0xDC00..=0xDFFF).contains(&u2) {
                    return None;
                }
                let cp = 0x10000 + ((((u1 - 0xD800) as u32) << 10) | ((u2 - 0xDC00) as u32));
                out.push(char::from_u32(cp)?);
                i += 6;
            } else if (0xDC00..=0xDFFF).contains(&u1) {
                return None;
            } else {
                out.push(char::from_u32(u1 as u32)?);
                i += 3;
            }
        } else {
            return None;
        }
    }
    Some(out)
}

/// Reads a big-endian `u16` from `cursor`, advancing it.
pub fn read_u16(cursor: &mut &[u8]) -> Option<u16> {
    if cursor.len() < 2 {
        return None;
    }
    let (bytes, rest) = cursor.split_at(2);
    *cursor = rest;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Reads a big-endian `i32` from `cursor`, advancing it.
pub fn read_i32(cursor: &mut &[u8]) -> Option<i32> {
    if cursor.len() < 4 {
        return None;
    }
    let (bytes, rest) = cursor.split_at(4);
    *cursor = rest;
    Some(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// High-level helper for sending BungeeCord proxy commands over [`BUNGEECORD_CHANNEL`].
#[derive(Clone)]
pub struct BungeeApi {
    server: Arc<dyn ServerHandle>,
}

impl BungeeApi {
    /// Creates a new [`BungeeApi`] bound to `server`.
    pub fn new(server: Arc<dyn ServerHandle>) -> Self {
        Self { server }
    }

    fn send_utf_parts(&self, via_player: Uuid, parts: &[&str]) -> anyhow::Result<()> {
        let mut buf = Vec::new();
        for part in parts {
            write_utf(&mut buf, part)?;
        }
        self.server
            .send_plugin_message(via_player, BUNGEECORD_CHANNEL, &buf)
    }

    /// Connects `player_uuid` to another BungeeCord backend server (`Connect`).
    pub fn connect_player(&self, player_uuid: Uuid, server: &str) -> anyhow::Result<()> {
        self.send_utf_parts(player_uuid, &["Connect", server])
    }

    /// Connects `target_player_name` to `server`, relayed through `via_player` (`ConnectOther`).
    pub fn connect_other(
        &self,
        via_player: Uuid,
        target_player_name: &str,
        server: &str,
    ) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["ConnectOther", target_player_name, server])
    }

    /// Requests the real client IP and port of `player_uuid` (`IP`).
    pub fn request_ip(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        self.send_utf_parts(player_uuid, &["IP"])
    }

    /// Requests the player count on `server` (or `"ALL"` for proxy-wide) (`PlayerCount`).
    pub fn request_player_count(&self, via_player: Uuid, server: &str) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["PlayerCount", server])
    }

    /// Requests the list of online players on `server` (or `"ALL"`) (`PlayerList`).
    pub fn request_player_list(&self, via_player: Uuid, server: &str) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["PlayerList", server])
    }

    /// Requests the list of all configured BungeeCord server names (`GetServers`).
    pub fn request_servers(&self, via_player: Uuid) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["GetServers"])
    }

    /// Requests the current backend server name as known by BungeeCord (`GetServer`).
    pub fn request_current_server(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        self.send_utf_parts(player_uuid, &["GetServer"])
    }

    /// Sends a chat message to `target_player_name` anywhere on the proxy (`Message`).
    pub fn send_proxy_message(
        &self,
        via_player: Uuid,
        target_player_name: &str,
        message: &str,
    ) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["Message", target_player_name, message])
    }

    fn send_forward(
        &self,
        via_player: Uuid,
        subcommand: &str,
        target: &str,
        subchannel: &str,
        payload: &[u8],
    ) -> anyhow::Result<()> {
        let len = i16::try_from(payload.len()).map_err(|_| {
            anyhow::anyhow!(
                "forward payload length {} exceeds Java writeShort maximum (32767)",
                payload.len()
            )
        })?;
        let mut buf = Vec::with_capacity(64 + payload.len());
        write_utf(&mut buf, subcommand)?;
        write_utf(&mut buf, target)?;
        write_utf(&mut buf, subchannel)?;
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(payload);
        self.server
            .send_plugin_message(via_player, BUNGEECORD_CHANNEL, &buf)
    }

    /// Forwards a custom subchannel payload to `target_server` (`"ALL"`, `"ONLINE"`, or server name) (`Forward`).
    pub fn forward(
        &self,
        via_player: Uuid,
        target_server: &str,
        subchannel: &str,
        payload: &[u8],
    ) -> anyhow::Result<()> {
        self.send_forward(via_player, "Forward", target_server, subchannel, payload)
    }

    /// Forwards a custom subchannel payload to the server `target_player_name` is on (`ForwardToPlayer`).
    pub fn forward_to_player(
        &self,
        via_player: Uuid,
        target_player_name: &str,
        subchannel: &str,
        payload: &[u8],
    ) -> anyhow::Result<()> {
        self.send_forward(
            via_player,
            "ForwardToPlayer",
            target_player_name,
            subchannel,
            payload,
        )
    }

    /// Requests the proxy-assigned UUID of `player_uuid` (`UUID`).
    pub fn request_uuid(&self, player_uuid: Uuid) -> anyhow::Result<()> {
        self.send_utf_parts(player_uuid, &["UUID"])
    }

    /// Requests the UUID of another player on the proxy (`UUIDOther`).
    pub fn request_uuid_other(
        &self,
        via_player: Uuid,
        target_player_name: &str,
    ) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["UUIDOther", target_player_name])
    }

    /// Requests the IP address and port of a named backend `server` (`ServerIP`).
    pub fn request_server_ip(&self, via_player: Uuid, server: &str) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["ServerIP", server])
    }

    /// Kicks `target_player_name` from the BungeeCord proxy with `reason` (`KickPlayer`).
    pub fn kick_proxy_player(
        &self,
        via_player: Uuid,
        target_player_name: &str,
        reason: &str,
    ) -> anyhow::Result<()> {
        self.send_utf_parts(via_player, &["KickPlayer", target_player_name, reason])
    }
}

/// Decoded response received on the `"BungeeCord"` plugin messaging channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BungeeResponse {
    Ip { ip: String, port: i32 },
    PlayerCount { server: String, count: i32 },
    PlayerList { server: String, players: Vec<String> },
    GetServers(Vec<String>),
    GetServer(String),
    Uuid(String),
    UuidOther { player: String, uuid: String },
    ServerIp { server: String, ip: String, port: u16 },
    Forwarded { subchannel: String, data: Vec<u8> },
}

fn split_comma_list(raw: &str) -> Vec<String> {
    raw.split(", ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Parses an incoming `"BungeeCord"` plugin message payload into a [`BungeeResponse`].
pub fn parse_bungee_response(data: &[u8]) -> Option<BungeeResponse> {
    let mut cursor = data;
    let subchannel = read_utf(&mut cursor)?;
    match subchannel.as_str() {
        "IP" => {
            let ip = read_utf(&mut cursor)?;
            let port = read_i32(&mut cursor)?;
            Some(BungeeResponse::Ip { ip, port })
        }
        "PlayerCount" => {
            let server = read_utf(&mut cursor)?;
            let count = read_i32(&mut cursor)?;
            Some(BungeeResponse::PlayerCount { server, count })
        }
        "PlayerList" => {
            let server = read_utf(&mut cursor)?;
            let raw = read_utf(&mut cursor)?;
            Some(BungeeResponse::PlayerList {
                server,
                players: split_comma_list(&raw),
            })
        }
        "GetServers" => {
            let raw = read_utf(&mut cursor)?;
            Some(BungeeResponse::GetServers(split_comma_list(&raw)))
        }
        "GetServer" => {
            let server = read_utf(&mut cursor)?;
            Some(BungeeResponse::GetServer(server))
        }
        "UUID" => {
            let uuid = read_utf(&mut cursor)?;
            Some(BungeeResponse::Uuid(uuid))
        }
        "UUIDOther" => {
            let player = read_utf(&mut cursor)?;
            let uuid = read_utf(&mut cursor)?;
            Some(BungeeResponse::UuidOther { player, uuid })
        }
        "ServerIP" => {
            let server = read_utf(&mut cursor)?;
            let ip = read_utf(&mut cursor)?;
            let port = read_u16(&mut cursor)?;
            Some(BungeeResponse::ServerIp { server, ip, port })
        }
        _ => {
            let len = read_u16(&mut cursor)? as usize;
            if cursor.len() < len {
                return None;
            }
            Some(BungeeResponse::Forwarded {
                subchannel,
                data: cursor[..len].to_vec(),
            })
        }
    }
}
