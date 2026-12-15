//! Lightweight binary NBT encoder/decoder for `1.20.3+` Network NBT Text Components,
//! Heightmaps (`1.14–1.21.4`), and Configuration/JoinGame registry codecs (`1.16–26.4`).

use crate::error::ProtocolError;
use crate::multiversion::version::ProtocolVersion;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::{ChatColor, ChatComponent, ClickAction, ClickEvent, HoverAction, HoverEvent};
use uuid::Uuid;

const MAX_NBT_DEPTH: usize = 128;

/// Default maximum total wire/decoded bytes allowed when parsing untrusted NBT trees (2 MiB).
pub const MAX_NBT_BYTES: usize = 2 * 1024 * 1024;
/// Default maximum total NBT tag nodes allowed when parsing untrusted NBT trees.
pub const MAX_NBT_NODES: usize = 32_768;
/// Default maximum total chat component nodes materialized when decoding Network NBT text.
pub const MAX_CHAT_COMPONENTS: usize = 1_024;

/// Resource budget threaded through NBT and Network NBT text decoders to prevent
/// OOM amplification (e.g., an 8 MiB `TAG_List` of empty compounds expanding to gigabytes).
#[derive(Clone, Debug)]
pub struct NbtBudget {
    pub bytes_left: usize,
    pub nodes_left: usize,
    pub chat_components_left: usize,
}

impl Default for NbtBudget {
    fn default() -> Self {
        Self {
            bytes_left: MAX_NBT_BYTES,
            nodes_left: MAX_NBT_NODES,
            chat_components_left: MAX_CHAT_COMPONENTS,
        }
    }
}

impl NbtBudget {
    /// Creates a custom NBT decoding budget.
    pub const fn new(max_bytes: usize, max_nodes: usize, max_chat_components: usize) -> Self {
        Self {
            bytes_left: max_bytes,
            nodes_left: max_nodes,
            chat_components_left: max_chat_components,
        }
    }

    pub fn charge_bytes(&mut self, bytes: usize) -> Result<(), ProtocolError> {
        if bytes > self.bytes_left {
            return Err(ProtocolError::InvalidNbt(
                "NBT byte budget exceeded".to_string(),
            ));
        }
        self.bytes_left -= bytes;
        Ok(())
    }

    pub fn charge_nodes(&mut self, nodes: usize) -> Result<(), ProtocolError> {
        if nodes > self.nodes_left {
            return Err(ProtocolError::InvalidNbt(
                "NBT node budget exceeded".to_string(),
            ));
        }
        self.nodes_left -= nodes;
        Ok(())
    }

    pub fn charge_chat_component(&mut self) -> Result<(), ProtocolError> {
        if self.chat_components_left == 0 {
            return Err(ProtocolError::InvalidNbt(
                "NBT chat component budget exceeded".to_string(),
            ));
        }
        self.chat_components_left -= 1;
        Ok(())
    }
}

/// Minimal self-contained NBT value tree for protocol translation payloads.
#[derive(Clone, Debug, PartialEq)]
pub enum NbtValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(String),
    List(Vec<NbtValue>),
    Compound(Vec<(String, NbtValue)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl NbtValue {
    pub const fn tag_id(&self) -> u8 {
        match self {
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(_) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }

    /// Encodes a compound as a standard named NBT root (`0x0A`, root name, entries, `0x00`).
    pub fn encode_named_compound(root_name: &str, entries: &[(String, NbtValue)]) -> Vec<u8> {
        Self::encode_named_compound_for_protocol(root_name, entries, 47)
    }

    /// Encodes a compound as a standard named NBT root tailored for `protocol`.
    pub fn encode_named_compound_for_protocol(
        root_name: &str,
        entries: &[(String, NbtValue)],
        protocol: i32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(0x0A);
        write_nbt_str(&mut out, root_name);
        write_compound_body(&mut out, entries, protocol >= 770);
        out
    }

    /// Encodes a compound as a `1.20.2+` anonymous Network NBT root (`0x0A`, entries, `0x00`).
    pub fn encode_network_compound(entries: &[(String, NbtValue)]) -> Vec<u8> {
        Self::encode_network_compound_for_protocol(entries, 770)
    }

    /// Encodes a compound as an anonymous Network NBT root tailored for `protocol`
    /// (`>= 770` uses `1.21.5+` `{ "": item }` heterogeneous list wrappers; `< 770` normalizes
    /// mixed lists to valid compounds without `""` wrappers).
    pub fn encode_network_compound_for_protocol(
        entries: &[(String, NbtValue)],
        protocol: i32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(0x0A);
        write_compound_body(&mut out, entries, protocol >= 770);
        out
    }

    /// Encodes any [`NbtValue`] as a `1.20.2+` anonymous Network NBT root (`tag_id`, payload).
    pub fn encode_network(&self) -> Vec<u8> {
        self.encode_network_for_protocol(770)
    }

    /// Encodes any [`NbtValue`] as an anonymous Network NBT root tailored for `protocol`.
    pub fn encode_network_for_protocol(&self, protocol: i32) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(self.tag_id());
        write_payload(&mut out, self, protocol >= 770);
        out
    }
}

#[inline]
fn write_nbt_str(out: &mut Vec<u8>, s: &str) {
    crate::varint::write_nbt_str_into(out, s);
}

fn is_empty_key_wrapper_compound(val: &NbtValue) -> bool {
    matches!(val, NbtValue::Compound(entries) if entries.len() == 1 && entries[0].0.is_empty())
}

fn write_compound_body(
    out: &mut Vec<u8>,
    entries: &[(String, NbtValue)],
    allow_1_21_5_wrappers: bool,
) {
    for (name, val) in entries {
        out.push(val.tag_id());
        write_nbt_str(out, name);
        write_payload(out, val, allow_1_21_5_wrappers);
    }
    out.push(0x00);
}

fn write_payload(out: &mut Vec<u8>, val: &NbtValue, allow_1_21_5_wrappers: bool) {
    match val {
        NbtValue::Byte(v) => out.push(*v as u8),
        NbtValue::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        NbtValue::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        NbtValue::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        NbtValue::Float(v) => out.extend_from_slice(&v.to_be_bytes()),
        NbtValue::Double(v) => out.extend_from_slice(&v.to_be_bytes()),
        NbtValue::ByteArray(arr) => {
            out.extend_from_slice(&(arr.len() as i32).to_be_bytes());
            out.extend_from_slice(arr);
        }
        NbtValue::String(s) => write_nbt_str(out, s),
        NbtValue::List(items) => {
            if items.is_empty() {
                out.push(0x00);
                out.extend_from_slice(&0i32.to_be_bytes());
            } else {
                let first_tag = items[0].tag_id();
                let homogeneous = items.iter().all(|item| item.tag_id() == first_tag);
                let needs_double_wrap = allow_1_21_5_wrappers
                    && first_tag == 0x0A
                    && items.iter().any(is_empty_key_wrapper_compound);
                if homogeneous && !needs_double_wrap {
                    out.push(first_tag);
                    out.extend_from_slice(&(items.len() as i32).to_be_bytes());
                    for item in items {
                        write_payload(out, item, allow_1_21_5_wrappers);
                    }
                } else if allow_1_21_5_wrappers {
                    // Minecraft 1.21.5+ (`>= 770`): promote mixed-type lists to TAG_Compound (0x0A),
                    // wrapping non-compound items AND any compound whose sole key is `""` in `{ "": item }`.
                    out.push(0x0A);
                    out.extend_from_slice(&(items.len() as i32).to_be_bytes());
                    for item in items {
                        match item {
                            NbtValue::Compound(entries) if !is_empty_key_wrapper_compound(item) => {
                                write_compound_body(out, entries, true);
                            }
                            other => {
                                out.push(other.tag_id());
                                write_nbt_str(out, "");
                                write_payload(out, other, true);
                                out.push(0x00);
                            }
                        }
                    }
                } else {
                    // Pre-1.21.5 (`< 770`): clients do NOT support `{ "": item }` list wrappers.
                    // Normalize mixed elements cleanly into TAG_Compound text components without `""`.
                    out.push(0x0A);
                    out.extend_from_slice(&(items.len() as i32).to_be_bytes());
                    for item in items {
                        match item {
                            NbtValue::Compound(entries) => {
                                write_compound_body(out, entries, false);
                            }
                            NbtValue::String(s) => {
                                let wrapped = [("text".to_string(), NbtValue::String(s.clone()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::Byte(v) => {
                                let wrapped = [("text".to_string(), NbtValue::String(v.to_string()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::Short(v) => {
                                let wrapped = [("text".to_string(), NbtValue::String(v.to_string()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::Int(v) => {
                                let wrapped = [("text".to_string(), NbtValue::String(v.to_string()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::Long(v) => {
                                let wrapped = [("text".to_string(), NbtValue::String(v.to_string()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::Float(v) => {
                                let wrapped = [("text".to_string(), NbtValue::String(v.to_string()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::Double(v) => {
                                let wrapped = [("text".to_string(), NbtValue::String(v.to_string()))];
                                write_compound_body(out, &wrapped, false);
                            }
                            NbtValue::List(sub) => {
                                let wrapped = [
                                    ("text".to_string(), NbtValue::String(String::new())),
                                    ("extra".to_string(), NbtValue::List(sub.clone())),
                                ];
                                write_compound_body(out, &wrapped, false);
                            }
                            other => {
                                let wrapped = [("value".to_string(), other.clone())];
                                write_compound_body(out, &wrapped, false);
                            }
                        }
                    }
                }
            }
        }
        NbtValue::Compound(entries) => write_compound_body(out, entries, allow_1_21_5_wrappers),
        NbtValue::IntArray(arr) => {
            out.extend_from_slice(&(arr.len() as i32).to_be_bytes());
            for v in arr {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
        NbtValue::LongArray(arr) => {
            out.extend_from_slice(&(arr.len() as i32).to_be_bytes());
            for v in arr {
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
    }
}

/// Returns `true` if `url` is a safe `http://` or `https://` URI accepted by Minecraft `1.21.5+`
/// (`java.net.URI`) codecs.
fn is_valid_http_url(url: &str) -> bool {
    let bytes = url.as_bytes();
    let rest = if bytes
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
    {
        &url[7..]
    } else if bytes
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"https://"))
    {
        &url[8..]
    } else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }

    // Reject control characters, whitespace, and java.net.URI-illegal characters.
    for ch in url.chars() {
        if ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '{' | '}' | '\\' | '^' | '`' | '"' | '<' | '>' | '|')
        {
            return false;
        }
    }

    // Validate every percent-escape (%XX with two ASCII hex digits).
    let rest_bytes = rest.as_bytes();
    let mut i = 0;
    while i < rest_bytes.len() {
        if rest_bytes[i] == b'%' {
            if i + 2 >= rest_bytes.len()
                || !rest_bytes[i + 1].is_ascii_hexdigit()
                || !rest_bytes[i + 2].is_ascii_hexdigit()
            {
                return false;
            }
            i += 3;
        } else {
            i += 1;
        }
    }

    // Split authority from path/query/fragment.
    let (authority, tail) = match rest.find(['/', '?', '#']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || tail.contains(['[', ']']) {
        return false;
    }

    // Optional userinfo@ before host[:port].
    let hostport = match authority.split_once('@') {
        Some((userinfo, hp)) => {
            if userinfo.contains(['[', ']', '@']) {
                return false;
            }
            hp
        }
        None => authority,
    };
    if hostport.is_empty() || hostport.contains('@') {
        return false;
    }

    // Validate host (bracketed IPv6 literal or regular host) and optional port.
    if let Some(after_open) = hostport.strip_prefix('[') {
        let Some((ipv6_str, after_close)) = after_open.split_once(']') else {
            return false;
        };
        if ipv6_str.is_empty()
            || ipv6_str.contains(['[', ']'])
            || ipv6_str.parse::<std::net::Ipv6Addr>().is_err()
        {
            return false;
        }
        if after_close.is_empty() {
            true
        } else if let Some(port) = after_close.strip_prefix(':') {
            port.is_empty()
                || (port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok())
        } else {
            false
        }
    } else {
        if hostport.contains(['[', ']']) {
            return false;
        }
        let (host, port_opt) = match hostport.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (hostport, None),
        };
        if host.is_empty() {
            return false;
        }
        if let Some(port) = port_opt {
            if !port.is_empty()
                && !(port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok())
            {
                return false;
            }
        }
        true
    }
}

/// Strips disallowed control chars and legacy `§` characters for `1.21.5+` command click events.
fn sanitize_command_str(cmd: &str) -> String {
    cmd.chars()
        .filter(|&c| !c.is_control() && c != '§')
        .collect()
}

/// Returns `true` if `s` is a valid Minecraft resource location (`[namespace:]path`).
fn is_valid_resource_id(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if let Some((ns, path)) = s.split_once(':') {
        !ns.is_empty()
            && !path.is_empty()
            && ns
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
            && path.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'_' | b'-' | b'.' | b'/')
            })
    } else {
        s.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'_' | b'-' | b'.' | b'/')
        })
    }
}

/// Converts a JSON value into a best-effort [`NbtValue`] (for structured hover event payloads).
fn json_value_to_nbt(val: &serde_json::Value) -> Option<NbtValue> {
    match val {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(b) => Some(NbtValue::Byte(i8::from(*b))),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(i32_val) = i32::try_from(i) {
                    Some(NbtValue::Int(i32_val))
                } else {
                    Some(NbtValue::Long(i))
                }
            } else {
                n.as_f64().map(NbtValue::Double)
            }
        }
        serde_json::Value::String(s) => Some(NbtValue::String(s.clone())),
        serde_json::Value::Array(arr) => {
            let items: Vec<NbtValue> = arr.iter().filter_map(json_value_to_nbt).collect();
            Some(NbtValue::List(items))
        }
        serde_json::Value::Object(map) => {
            let entries: Vec<(String, NbtValue)> = map
                .iter()
                .filter_map(|(k, v)| Some((k.clone(), json_value_to_nbt(v)?)))
                .collect();
            Some(NbtValue::Compound(entries))
        }
    }
}

/// Converts an [`NbtValue`] into a [`serde_json::Value`].
fn nbt_value_to_json(val: &NbtValue) -> serde_json::Value {
    match val {
        NbtValue::Byte(v) => serde_json::Value::Number((*v).into()),
        NbtValue::Short(v) => serde_json::Value::Number((*v).into()),
        NbtValue::Int(v) => serde_json::Value::Number((*v).into()),
        NbtValue::Long(v) => serde_json::Value::Number((*v).into()),
        NbtValue::Float(v) => serde_json::Number::from_f64(f64::from(*v))
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        NbtValue::Double(v) => serde_json::Number::from_f64(*v)
            .map_or(serde_json::Value::Null, serde_json::Value::Number),
        NbtValue::ByteArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|b| serde_json::Value::Number((*b).into()))
                .collect(),
        ),
        NbtValue::String(s) => serde_json::Value::String(s.clone()),
        NbtValue::List(items) => {
            serde_json::Value::Array(items.iter().map(nbt_value_to_json).collect())
        }
        NbtValue::Compound(entries) => {
            let mut map = serde_json::Map::new();
            for (k, v) in entries {
                map.insert(k.clone(), nbt_value_to_json(v));
            }
            serde_json::Value::Object(map)
        }
        NbtValue::IntArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|i| serde_json::Value::Number((*i).into()))
                .collect(),
        ),
        NbtValue::LongArray(arr) => serde_json::Value::Array(
            arr.iter()
                .map(|i| serde_json::Value::Number((*i).into()))
                .collect(),
        ),
    }
}

fn uuid_int_array_to_string(arr: &[i32]) -> Option<String> {
    if arr.len() != 4 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for (i, &word) in arr.iter().enumerate() {
        bytes[i * 4..(i + 1) * 4].copy_from_slice(&word.to_be_bytes());
    }
    Some(Uuid::from_bytes(bytes).hyphenated().to_string())
}

fn parse_uuid_nbt_from_json(val: &serde_json::Value) -> Option<NbtValue> {
    match val {
        serde_json::Value::String(s) => {
            let u = Uuid::parse_str(s.trim()).ok()?;
            Some(NbtValue::String(u.hyphenated().to_string()))
        }
        serde_json::Value::Array(arr) if arr.len() == 4 => {
            let mut ints = Vec::with_capacity(4);
            for item in arr {
                let v = item.as_i64()?;
                ints.push(i32::try_from(v).ok()?);
            }
            Some(NbtValue::IntArray(ints))
        }
        _ => None,
    }
}

fn encode_click_event_nbt(click: &ClickEvent, modern_1_21_5: bool) -> Option<(String, NbtValue)> {
    let action_name = match click.action {
        ClickAction::OpenUrl => "open_url",
        ClickAction::RunCommand => "run_command",
        ClickAction::SuggestCommand => "suggest_command",
        ClickAction::ChangePage => "change_page",
        ClickAction::CopyToClipboard => "copy_to_clipboard",
    };
    if modern_1_21_5 {
        let mut ce = vec![(
            "action".to_string(),
            NbtValue::String(action_name.to_string()),
        )];
        match click.action {
            ClickAction::OpenUrl => {
                if !is_valid_http_url(&click.value) {
                    return None;
                }
                ce.push(("url".to_string(), NbtValue::String(click.value.clone())));
            }
            ClickAction::RunCommand | ClickAction::SuggestCommand => {
                ce.push((
                    "command".to_string(),
                    NbtValue::String(sanitize_command_str(&click.value)),
                ));
            }
            ClickAction::ChangePage => {
                let page = click.value.trim().parse::<i32>().unwrap_or(1).max(1);
                ce.push(("page".to_string(), NbtValue::Int(page)));
            }
            ClickAction::CopyToClipboard => {
                ce.push(("value".to_string(), NbtValue::String(click.value.clone())));
            }
        }
        Some(("click_event".to_string(), NbtValue::Compound(ce)))
    } else {
        Some((
            "clickEvent".to_string(),
            NbtValue::Compound(vec![
                (
                    "action".to_string(),
                    NbtValue::String(action_name.to_string()),
                ),
                ("value".to_string(), NbtValue::String(click.value.clone())),
            ]),
        ))
    }
}

fn encode_hover_event_nbt(hover: &HoverEvent, protocol: i32) -> Option<(String, NbtValue)> {
    let modern_1_21_5 = protocol >= 770;
    match hover.action {
        HoverAction::ShowText => {
            let text_nbt = match &hover.value {
                serde_json::Value::String(s) => NbtValue::String(s.clone()),
                val => {
                    if let Ok(inner) = serde_json::from_value::<ChatComponent>(val.clone()) {
                        NbtValue::Compound(chat_component_to_nbt_entries_impl(&inner, protocol))
                    } else {
                        NbtValue::String(val.to_string())
                    }
                }
            };
            if modern_1_21_5 {
                Some((
                    "hover_event".to_string(),
                    NbtValue::Compound(vec![
                        ("action".to_string(), NbtValue::String("show_text".to_string())),
                        ("value".to_string(), text_nbt),
                    ]),
                ))
            } else {
                Some((
                    "hoverEvent".to_string(),
                    NbtValue::Compound(vec![
                        ("action".to_string(), NbtValue::String("show_text".to_string())),
                        ("contents".to_string(), text_nbt),
                    ]),
                ))
            }
        }
        HoverAction::ShowItem => {
            let mut fields: Vec<(String, NbtValue)> = Vec::new();
            match &hover.value {
                serde_json::Value::Object(obj) => {
                    let id = obj.get("id").and_then(|v| v.as_str())?;
                    if !is_valid_resource_id(id) {
                        return None;
                    }
                    fields.push(("id".to_string(), NbtValue::String(id.to_string())));
                    if let Some(count) = obj.get("count").and_then(|v| {
                        v.as_i64()
                            .or_else(|| v.as_u64().map(|u| u.min(i64::MAX as u64) as i64))
                    }) {
                        if protocol >= 766 {
                            // 1.20.5+ ExtraCodecs.intRange(1, 99) rejects counts outside 1..=99.
                            let clamped = count.clamp(1, 99) as i32;
                            fields.push(("count".to_string(), NbtValue::Int(clamped)));
                        } else if let Ok(c) = i32::try_from(count) {
                            if c > 0 {
                                fields.push(("count".to_string(), NbtValue::Int(c)));
                            }
                        }
                    }
                    if protocol >= 766 {
                        if let Some(components) = obj.get("components") {
                            if let Some(nbt_comp) = json_value_to_nbt(components) {
                                fields.push(("components".to_string(), nbt_comp));
                            }
                        }
                    } else if let Some(tag_str) = obj.get("tag").and_then(|v| v.as_str()) {
                        // 1.20.3–1.20.4 (protocol 765) uses SNBT string `tag`, NOT `components`.
                        fields.push(("tag".to_string(), NbtValue::String(tag_str.to_string())));
                    }
                }
                serde_json::Value::String(s) => {
                    if !is_valid_resource_id(s) {
                        // Raw legacy SNBT (e.g. `{id:"minecraft:stone",Count:1b}`) cannot be
                        // safely structured in 1.20.3+ NBT hover codecs; omit rather than crash.
                        return None;
                    }
                    fields.push(("id".to_string(), NbtValue::String(s.clone())));
                }
                _ => return None,
            }

            if modern_1_21_5 {
                let mut he = vec![(
                    "action".to_string(),
                    NbtValue::String("show_item".to_string()),
                )];
                he.extend(fields);
                Some(("hover_event".to_string(), NbtValue::Compound(he)))
            } else {
                Some((
                    "hoverEvent".to_string(),
                    NbtValue::Compound(vec![
                        ("action".to_string(), NbtValue::String("show_item".to_string())),
                        ("contents".to_string(), NbtValue::Compound(fields)),
                    ]),
                ))
            }
        }
        HoverAction::ShowEntity => {
            let serde_json::Value::Object(obj) = &hover.value else {
                return None;
            };
            // Accept both pre-1.21.5 (`type` + `id`) and 1.21.5+ (`id` + `uuid`) JSON shapes.
            let (entity_type, uuid_nbt) = if let (Some(ty), Some(id_val)) = (
                obj.get("type").and_then(|v| v.as_str()),
                obj.get("id"),
            ) {
                (ty, parse_uuid_nbt_from_json(id_val)?)
            } else if let (Some(ty), Some(uuid_val)) = (
                obj.get("id").and_then(|v| v.as_str()),
                obj.get("uuid"),
            ) {
                (ty, parse_uuid_nbt_from_json(uuid_val)?)
            } else {
                return None;
            };
            if !is_valid_resource_id(entity_type) {
                return None;
            }
            let name_nbt = obj.get("name").and_then(|v| match v {
                serde_json::Value::String(s) => Some(NbtValue::String(s.clone())),
                other => serde_json::from_value::<ChatComponent>(other.clone())
                    .ok()
                    .map(|c| NbtValue::Compound(chat_component_to_nbt_entries_impl(&c, protocol))),
            });

            if modern_1_21_5 {
                let mut he = vec![
                    (
                        "action".to_string(),
                        NbtValue::String("show_entity".to_string()),
                    ),
                    ("id".to_string(), NbtValue::String(entity_type.to_string())),
                    ("uuid".to_string(), uuid_nbt),
                ];
                if let Some(name) = name_nbt {
                    he.push(("name".to_string(), name));
                }
                Some(("hover_event".to_string(), NbtValue::Compound(he)))
            } else {
                let mut contents = vec![
                    (
                        "type".to_string(),
                        NbtValue::String(entity_type.to_string()),
                    ),
                    ("id".to_string(), uuid_nbt),
                ];
                if let Some(name) = name_nbt {
                    contents.push(("name".to_string(), name));
                }
                Some((
                    "hoverEvent".to_string(),
                    NbtValue::Compound(vec![
                        (
                            "action".to_string(),
                            NbtValue::String("show_entity".to_string()),
                        ),
                        ("contents".to_string(), NbtValue::Compound(contents)),
                    ]),
                ))
            }
        }
        // `show_achievement` was removed in 1.12 and causes decode failures on >= 765; omit.
        HoverAction::ShowAchievement => None,
    }
}

/// Converts a [`ChatComponent`] into an [`NbtValue::Compound`] structure matching `1.20.3–1.20.4` text NBT.
pub fn chat_component_to_nbt_entries(component: &ChatComponent) -> Vec<(String, NbtValue)> {
    chat_component_to_nbt_entries_impl(component, 765)
}

/// Converts a [`ChatComponent`] into an [`NbtValue::Compound`] structure for `version` (`>= 770` uses `1.21.5+` event layout).
pub fn chat_component_to_nbt_entries_for_version(
    component: &ChatComponent,
    version: ProtocolVersion,
) -> Vec<(String, NbtValue)> {
    chat_component_to_nbt_entries_impl(component, version.protocol)
}

fn chat_component_to_nbt_entries_impl(
    component: &ChatComponent,
    protocol: i32,
) -> Vec<(String, NbtValue)> {
    let modern_1_21_5 = protocol >= 770;
    let mut entries = Vec::new();
    if let Some(ref text) = component.text {
        entries.push(("text".to_string(), NbtValue::String(text.clone())));
    } else if let Some(ref translate) = component.translate {
        entries.push(("translate".to_string(), NbtValue::String(translate.clone())));
        if !component.with.is_empty() {
            let with_list = component
                .with
                .iter()
                .map(|c| NbtValue::Compound(chat_component_to_nbt_entries_impl(c, protocol)))
                .collect();
            entries.push(("with".to_string(), NbtValue::List(with_list)));
        }
    } else {
        entries.push(("text".to_string(), NbtValue::String(String::new())));
    }

    if let Some(color) = component.effective_color_str() {
        entries.push(("color".to_string(), NbtValue::String(color.to_string())));
    }
    if let Some(bold) = component.bold {
        entries.push(("bold".to_string(), NbtValue::Byte(i8::from(bold))));
    }
    if let Some(italic) = component.italic {
        entries.push(("italic".to_string(), NbtValue::Byte(i8::from(italic))));
    }
    if let Some(underlined) = component.underlined {
        entries.push(("underlined".to_string(), NbtValue::Byte(i8::from(underlined))));
    }
    if let Some(strikethrough) = component.strikethrough {
        entries.push((
            "strikethrough".to_string(),
            NbtValue::Byte(i8::from(strikethrough)),
        ));
    }
    if let Some(obfuscated) = component.obfuscated {
        entries.push(("obfuscated".to_string(), NbtValue::Byte(i8::from(obfuscated))));
    }
    if let Some(ref insertion) = component.insertion {
        entries.push(("insertion".to_string(), NbtValue::String(insertion.clone())));
    }
    if let Some(ref click) = component.click_event {
        if let Some(entry) = encode_click_event_nbt(click, modern_1_21_5) {
            entries.push(entry);
        }
    }
    if let Some(ref hover) = component.hover_event {
        if let Some(entry) = encode_hover_event_nbt(hover, protocol) {
            entries.push(entry);
        }
    }
    if !component.extra.is_empty() {
        let extras = component
            .extra
            .iter()
            .map(|c| NbtValue::Compound(chat_component_to_nbt_entries_impl(c, protocol)))
            .collect();
        entries.push(("extra".to_string(), NbtValue::List(extras)));
    }
    entries
}

#[inline]
fn stream_nbt_string_field(out: &mut Vec<u8>, key: &str, value: &str) {
    out.push(0x08);
    write_nbt_str(out, key);
    write_nbt_str(out, value);
}

#[inline]
fn stream_nbt_bool_byte_field(out: &mut Vec<u8>, key: &str, value: bool) {
    out.push(0x01);
    write_nbt_str(out, key);
    out.push(u8::from(value));
}

fn stream_click_event_nbt(out: &mut Vec<u8>, click: &ClickEvent, modern_1_21_5: bool) {
    let action_name = match click.action {
        ClickAction::OpenUrl => "open_url",
        ClickAction::RunCommand => "run_command",
        ClickAction::SuggestCommand => "suggest_command",
        ClickAction::ChangePage => "change_page",
        ClickAction::CopyToClipboard => "copy_to_clipboard",
    };
    if modern_1_21_5 {
        if click.action == ClickAction::OpenUrl && !is_valid_http_url(&click.value) {
            return;
        }
        out.push(0x0A);
        write_nbt_str(out, "click_event");
        stream_nbt_string_field(out, "action", action_name);
        match click.action {
            ClickAction::OpenUrl => {
                stream_nbt_string_field(out, "url", &click.value);
            }
            ClickAction::RunCommand | ClickAction::SuggestCommand => {
                let sanitized = sanitize_command_str(&click.value);
                stream_nbt_string_field(out, "command", &sanitized);
            }
            ClickAction::ChangePage => {
                let page = click.value.trim().parse::<i32>().unwrap_or(1).max(1);
                out.push(0x03);
                write_nbt_str(out, "page");
                out.extend_from_slice(&page.to_be_bytes());
            }
            ClickAction::CopyToClipboard => {
                stream_nbt_string_field(out, "value", &click.value);
            }
        }
        out.push(0x00);
    } else {
        out.push(0x0A);
        write_nbt_str(out, "clickEvent");
        stream_nbt_string_field(out, "action", action_name);
        stream_nbt_string_field(out, "value", &click.value);
        out.push(0x00);
    }
}

fn stream_chat_component_nbt_body(out: &mut Vec<u8>, component: &ChatComponent, protocol: i32) {
    let modern_1_21_5 = protocol >= 770;
    if let Some(ref text) = component.text {
        stream_nbt_string_field(out, "text", text);
    } else if let Some(ref translate) = component.translate {
        stream_nbt_string_field(out, "translate", translate);
        if !component.with.is_empty() {
            out.push(0x09); // TAG_List
            write_nbt_str(out, "with");
            out.push(0x0A); // elem_type = TAG_Compound
            out.extend_from_slice(&(component.with.len() as i32).to_be_bytes());
            for child in &component.with {
                stream_chat_component_nbt_body(out, child, protocol);
            }
        }
    } else {
        stream_nbt_string_field(out, "text", "");
    }

    if let Some(color) = component.effective_color_str() {
        stream_nbt_string_field(out, "color", color);
    }
    if let Some(bold) = component.bold {
        stream_nbt_bool_byte_field(out, "bold", bold);
    }
    if let Some(italic) = component.italic {
        stream_nbt_bool_byte_field(out, "italic", italic);
    }
    if let Some(underlined) = component.underlined {
        stream_nbt_bool_byte_field(out, "underlined", underlined);
    }
    if let Some(strikethrough) = component.strikethrough {
        stream_nbt_bool_byte_field(out, "strikethrough", strikethrough);
    }
    if let Some(obfuscated) = component.obfuscated {
        stream_nbt_bool_byte_field(out, "obfuscated", obfuscated);
    }
    if let Some(ref insertion) = component.insertion {
        stream_nbt_string_field(out, "insertion", insertion);
    }
    if let Some(ref click) = component.click_event {
        stream_click_event_nbt(out, click, modern_1_21_5);
    }
    if let Some(ref hover) = component.hover_event {
        if let Some((name, val)) = encode_hover_event_nbt(hover, protocol) {
            out.push(val.tag_id());
            write_nbt_str(out, &name);
            write_payload(out, &val, modern_1_21_5);
        }
    }
    if !component.extra.is_empty() {
        out.push(0x09); // TAG_List
        write_nbt_str(out, "extra");
        out.push(0x0A); // elem_type = TAG_Compound
        out.extend_from_slice(&(component.extra.len() as i32).to_be_bytes());
        for child in &component.extra {
            stream_chat_component_nbt_body(out, child, protocol);
        }
    }
    out.push(0x00); // TAG_End
}

#[inline]
fn stream_chat_component_nbt(out: &mut Vec<u8>, component: &ChatComponent, protocol: i32) {
    out.push(0x0A); // Anonymous Network NBT root TAG_Compound
    stream_chat_component_nbt_body(out, component, protocol);
}

/// Encodes a [`ChatComponent`] as a `1.20.3+` anonymous Network NBT compound (`0x0A ... 0x00`).
pub fn encode_chat_component_nbt(component: &ChatComponent) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    stream_chat_component_nbt(&mut out, component, 765);
    out
}

/// Encodes a [`ChatComponent`] as anonymous Network NBT tailored to `version` (`>= 770` uses `click_event`/`hover_event`).
pub fn encode_chat_component_nbt_for_version(
    component: &ChatComponent,
    version: ProtocolVersion,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    stream_chat_component_nbt(&mut out, component, version.protocol);
    out
}

/// Writes a [`ChatComponent`] using JSON string (`< 765`, downgrading RGB hex colors for `< 735`)
/// or Network NBT (`>= 765`), streaming NBT directly into `writer` with zero intermediate AST allocations.
pub fn write_text_component(
    writer: &mut PacketWriter,
    component: &ChatComponent,
    version: ProtocolVersion,
) {
    if version.uses_nbt_text_component() {
        stream_chat_component_nbt(writer.as_mut_vec(), component, version.protocol);
    } else if version.protocol < 735 {
        writer.write_string(&component.to_json_string_legacy());
    } else {
        writer.write_string(&component.to_json_string());
    }
}

/// Reads a [`ChatComponent`] using JSON string (`< 765`) or Network NBT (`>= 765`).
pub fn read_text_component(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
) -> Result<ChatComponent, ProtocolError> {
    if version.uses_nbt_text_component() {
        decode_chat_component_nbt(reader)
    } else {
        Ok(ChatComponent::from_json_str(&reader.read_string()?)?)
    }
}

/// Decodes a `1.20.3+` Network NBT text component (`TAG_Byte..TAG_Double`, `TAG_String`,
/// `TAG_List`, or `TAG_Compound`) using the default [`NbtBudget`].
pub fn decode_chat_component_nbt(
    reader: &mut PacketReader<'_>,
) -> Result<ChatComponent, ProtocolError> {
    let mut budget = NbtBudget::default();
    decode_chat_component_nbt_with_budget(reader, &mut budget)
}

/// Decodes a `1.20.3+` Network NBT text component enforcing an explicit [`NbtBudget`].
pub fn decode_chat_component_nbt_with_budget(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<ChatComponent, ProtocolError> {
    let tag_type = reader.read_u8()?;
    budget.charge_bytes(1)?;
    match tag_type {
        0x01..=0x06 => {
            let val = read_nbt_payload_with_budget(reader, tag_type, 0, budget)?;
            nbt_value_to_chat_component(&val, budget)?.ok_or_else(|| {
                ProtocolError::InvalidNbt(format!(
                    "unsupported primitive NBT text component tag 0x{tag_type:02X}"
                ))
            })
        }
        0x08 => {
            budget.charge_nodes(1)?;
            budget.charge_chat_component()?;
            let s = read_nbt_str_with_budget(reader, budget)?;
            Ok(ChatComponent::text(s))
        }
        0x09 => match read_nbt_payload_with_budget(reader, 0x09, 0, budget)? {
            NbtValue::List(items) => nbt_list_to_chat_component(&items, budget),
            _ => unreachable!(),
        },
        0x0A => {
            let entries = read_compound_entries_with_budget(reader, 0, budget)?;
            nbt_entries_to_chat_component(&entries, budget)
        }
        other => Err(ProtocolError::InvalidNbt(format!(
            "expected primitive (0x01..=0x06), TAG_String (0x08), TAG_List (0x09), or TAG_Compound (0x0A) for text component, got 0x{other:02X}"
        ))),
    }
}

fn read_nbt_str_with_budget(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<String, ProtocolError> {
    let len = reader.read_u16()? as usize;
    budget.charge_bytes(len.saturating_add(2))?;
    let bytes = reader.read_bytes(len)?;
    crate::varint::decode_modified_utf8(bytes).map_err(ProtocolError::InvalidNbt)
}

#[cfg(test)]
fn read_nbt_str(reader: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    read_nbt_str_with_budget(reader, &mut NbtBudget::default())
}

pub fn read_compound_entries(
    reader: &mut PacketReader<'_>,
    depth: usize,
) -> Result<Vec<(String, NbtValue)>, ProtocolError> {
    let mut budget = NbtBudget::default();
    read_compound_entries_with_budget(reader, depth, &mut budget)
}

pub fn read_compound_entries_with_budget(
    reader: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<Vec<(String, NbtValue)>, ProtocolError> {
    if depth >= MAX_NBT_DEPTH {
        return Err(ProtocolError::InvalidNbt(
            "NBT depth limit exceeded".to_string(),
        ));
    }
    budget.charge_nodes(1)?;
    let mut entries = Vec::new();
    loop {
        let tag_type = reader.read_u8()?;
        budget.charge_bytes(1)?;
        if tag_type == 0x00 {
            return Ok(entries);
        }
        let name = read_nbt_str_with_budget(reader, budget)?;
        let val = read_nbt_payload_with_budget(reader, tag_type, depth + 1, budget)?;
        entries.push((name, val));
    }
}

#[cfg(test)]
fn read_nbt_payload(
    reader: &mut PacketReader<'_>,
    tag_type: u8,
    depth: usize,
) -> Result<NbtValue, ProtocolError> {
    let mut budget = NbtBudget::default();
    read_nbt_payload_with_budget(reader, tag_type, depth, &mut budget)
}

fn read_nbt_payload_with_budget(
    reader: &mut PacketReader<'_>,
    tag_type: u8,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<NbtValue, ProtocolError> {
    if depth >= MAX_NBT_DEPTH {
        return Err(ProtocolError::InvalidNbt(
            "NBT depth limit exceeded".to_string(),
        ));
    }
    match tag_type {
        1 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(1)?;
            Ok(NbtValue::Byte(reader.read_i8()?))
        }
        2 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(2)?;
            Ok(NbtValue::Short(reader.read_i16()?))
        }
        3 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(4)?;
            Ok(NbtValue::Int(reader.read_i32()?))
        }
        4 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(8)?;
            Ok(NbtValue::Long(reader.read_i64()?))
        }
        5 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(4)?;
            Ok(NbtValue::Float(reader.read_f32()?))
        }
        6 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(8)?;
            Ok(NbtValue::Double(reader.read_f64()?))
        }
        7 => {
            budget.charge_nodes(1)?;
            let len = reader.read_i32()?;
            if len < 0 {
                return Err(ProtocolError::InvalidNbt(
                    "negative ByteArray length".to_string(),
                ));
            }
            let len_usize = len as usize;
            budget.charge_bytes(len_usize.saturating_add(4))?;
            Ok(NbtValue::ByteArray(reader.read_vec(len_usize)?))
        }
        8 => {
            budget.charge_nodes(1)?;
            Ok(NbtValue::String(read_nbt_str_with_budget(reader, budget)?))
        }
        9 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(5)?;
            let elem_type = reader.read_u8()?;
            let count = reader.read_i32()?;
            if elem_type > 12 {
                return Err(ProtocolError::InvalidNbt(format!(
                    "invalid TAG_List element type: {elem_type}"
                )));
            }
            if count < 0 {
                return Err(ProtocolError::InvalidNbt("negative List length".to_string()));
            }
            if count > 0 && elem_type == 0 {
                return Err(ProtocolError::InvalidNbt(format!(
                    "invalid non-empty TAG_List element type: {elem_type}"
                )));
            }
            let count_usize = count as usize;
            if count_usize > budget.nodes_left {
                return Err(ProtocolError::InvalidNbt(
                    "NBT node budget exceeded".to_string(),
                ));
            }
            let mut list = Vec::with_capacity(count_usize.min(1024));
            for _ in 0..count_usize {
                list.push(read_nbt_payload_with_budget(
                    reader,
                    elem_type,
                    depth + 1,
                    budget,
                )?);
            }
            Ok(NbtValue::List(list))
        }
        10 => Ok(NbtValue::Compound(read_compound_entries_with_budget(
            reader, depth, budget,
        )?)),
        11 => {
            budget.charge_nodes(1)?;
            let count = reader.read_i32()?;
            if count < 0 {
                return Err(ProtocolError::InvalidNbt(
                    "negative IntArray length".to_string(),
                ));
            }
            let count_usize = count as usize;
            let byte_len = count_usize
                .checked_mul(4)
                .ok_or_else(|| ProtocolError::InvalidNbt("IntArray length overflow".to_string()))?;
            budget.charge_bytes(byte_len.saturating_add(4))?;
            if reader.remaining() < byte_len {
                return Err(ProtocolError::UnexpectedEof);
            }
            let mut arr = Vec::with_capacity(count_usize.min(4096));
            for _ in 0..count_usize {
                arr.push(reader.read_i32()?);
            }
            Ok(NbtValue::IntArray(arr))
        }
        12 => {
            budget.charge_nodes(1)?;
            let count = reader.read_i32()?;
            if count < 0 {
                return Err(ProtocolError::InvalidNbt(
                    "negative LongArray length".to_string(),
                ));
            }
            let count_usize = count as usize;
            let byte_len = count_usize.checked_mul(8).ok_or_else(|| {
                ProtocolError::InvalidNbt("LongArray length overflow".to_string())
            })?;
            budget.charge_bytes(byte_len.saturating_add(4))?;
            if reader.remaining() < byte_len {
                return Err(ProtocolError::UnexpectedEof);
            }
            let mut arr = Vec::with_capacity(count_usize.min(4096));
            for _ in 0..count_usize {
                arr.push(reader.read_i64()?);
            }
            Ok(NbtValue::LongArray(arr))
        }
        other => Err(ProtocolError::InvalidNbt(format!(
            "unknown NBT tag type {other}"
        ))),
    }
}

fn nbt_value_to_chat_component(
    val: &NbtValue,
    budget: &mut NbtBudget,
) -> Result<Option<ChatComponent>, ProtocolError> {
    match val {
        NbtValue::Compound(c) => Ok(Some(nbt_entries_to_chat_component(c, budget)?)),
        NbtValue::String(s) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(s)))
        }
        NbtValue::Byte(v) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(v.to_string())))
        }
        NbtValue::Short(v) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(v.to_string())))
        }
        NbtValue::Int(v) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(v.to_string())))
        }
        NbtValue::Long(v) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(v.to_string())))
        }
        NbtValue::Float(v) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(v.to_string())))
        }
        NbtValue::Double(v) => {
            budget.charge_chat_component()?;
            Ok(Some(ChatComponent::text(v.to_string())))
        }
        NbtValue::List(items) => Ok(Some(nbt_list_to_chat_component(items, budget)?)),
        _ => Ok(None),
    }
}

fn nbt_list_to_chat_component(
    items: &[NbtValue],
    budget: &mut NbtBudget,
) -> Result<ChatComponent, ProtocolError> {
    let mut first: Option<ChatComponent> = None;
    for item in items {
        if let Some(comp) = nbt_value_to_chat_component(item, budget)? {
            if let Some(ref mut root) = first {
                root.extra.push(comp);
            } else {
                first = Some(comp);
            }
        }
    }
    if let Some(root) = first {
        Ok(root)
    } else {
        budget.charge_chat_component()?;
        Ok(ChatComponent::text(""))
    }
}

fn parse_hex_color(s: &str) -> Option<String> {
    if s.len() == 7
        && s.starts_with('#')
        && s.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        Some(s.to_ascii_lowercase())
    } else {
        None
    }
}

fn nbt_entries_to_chat_component(
    entries: &[(String, NbtValue)],
    budget: &mut NbtBudget,
) -> Result<ChatComponent, ProtocolError> {
    // Handle `1.21.5+` heterogeneous list wrapper compounds (`{ "": "..." }` / `{ "": { ... } }`).
    if entries.len() == 1 && entries[0].0.is_empty() {
        if let Some(wrapped) = nbt_value_to_chat_component(&entries[0].1, budget)? {
            return Ok(wrapped);
        }
    }

    budget.charge_chat_component()?;
    let mut comp = ChatComponent::default();
    for (key, val) in entries {
        match (key.as_str(), val) {
            ("text", NbtValue::String(s)) => comp.text = Some(s.clone()),
            ("translate", NbtValue::String(s)) => comp.translate = Some(s.clone()),
            ("with", NbtValue::List(items)) => {
                let mut with_out = Vec::with_capacity(items.len().min(64));
                for item in items {
                    if let Some(c) = nbt_value_to_chat_component(item, budget)? {
                        with_out.push(c);
                    }
                }
                comp.with = with_out;
            }
            ("color", NbtValue::String(s)) => {
                if s == "reset" {
                    comp.color = None;
                    comp.hex_color = None;
                } else if let Some(hex) = parse_hex_color(s) {
                    comp.color = None;
                    comp.hex_color = Some(hex);
                } else if let Some(named) = parse_chat_color_name(s) {
                    comp.color = Some(named);
                    comp.hex_color = None;
                }
            }
            ("bold", NbtValue::Byte(b)) => comp.bold = Some(*b != 0),
            ("italic", NbtValue::Byte(b)) => comp.italic = Some(*b != 0),
            ("underlined", NbtValue::Byte(b)) => comp.underlined = Some(*b != 0),
            ("strikethrough", NbtValue::Byte(b)) => comp.strikethrough = Some(*b != 0),
            ("obfuscated", NbtValue::Byte(b)) => comp.obfuscated = Some(*b != 0),
            ("insertion", NbtValue::String(s)) => comp.insertion = Some(s.clone()),
            ("clickEvent" | "click_event", NbtValue::Compound(ce)) => {
                comp.click_event = parse_click_event_nbt(ce);
            }
            ("hoverEvent" | "hover_event", NbtValue::Compound(he)) => {
                comp.hover_event = parse_hover_event_nbt(he, budget)?;
            }
            ("extra", NbtValue::List(items)) => {
                let mut extra_out = Vec::with_capacity(items.len().min(64));
                for item in items {
                    if let Some(c) = nbt_value_to_chat_component(item, budget)? {
                        extra_out.push(c);
                    }
                }
                comp.extra = extra_out;
            }
            _ => {}
        }
    }
    Ok(comp)
}

fn parse_chat_color_name(name: &str) -> Option<ChatColor> {
    ChatColor::from_json_name(name)
}

fn parse_click_event_nbt(entries: &[(String, NbtValue)]) -> Option<ClickEvent> {
    let mut action = None;
    let mut value = None;
    for (k, v) in entries {
        match (k.as_str(), v) {
            ("action", NbtValue::String(s)) => {
                action = match s.as_str() {
                    "open_url" => Some(ClickAction::OpenUrl),
                    "run_command" => Some(ClickAction::RunCommand),
                    "suggest_command" => Some(ClickAction::SuggestCommand),
                    "change_page" => Some(ClickAction::ChangePage),
                    "copy_to_clipboard" => Some(ClickAction::CopyToClipboard),
                    _ => None,
                };
            }
            ("value" | "url" | "command", NbtValue::String(s)) => value = Some(s.clone()),
            ("page", NbtValue::Int(p)) => value = Some(p.to_string()),
            ("page", NbtValue::String(s)) => value = Some(s.clone()),
            _ => {}
        }
    }
    Some(ClickEvent {
        action: action?,
        value: value.unwrap_or_default(),
    })
}

fn parse_entity_hover_entries(
    entries: &[(String, NbtValue)],
    budget: &mut NbtBudget,
) -> Result<serde_json::Value, ProtocolError> {
    let mut map = serde_json::Map::new();
    for (k, v) in entries {
        if k == "action" {
            continue;
        }
        match (k.as_str(), v) {
            ("name", NbtValue::Compound(c)) => {
                let comp = nbt_entries_to_chat_component(c, budget)?;
                if let Ok(json_name) = serde_json::to_value(comp) {
                    map.insert(k.clone(), json_name);
                }
            }
            ("id" | "uuid", NbtValue::IntArray(arr)) => {
                if let Some(u) = uuid_int_array_to_string(arr) {
                    map.insert(k.clone(), serde_json::Value::String(u));
                } else {
                    map.insert(k.clone(), nbt_value_to_json(v));
                }
            }
            _ => {
                map.insert(k.clone(), nbt_value_to_json(v));
            }
        }
    }
    Ok(serde_json::Value::Object(map))
}

fn parse_hover_event_nbt(
    entries: &[(String, NbtValue)],
    budget: &mut NbtBudget,
) -> Result<Option<HoverEvent>, ProtocolError> {
    let Some(action) = entries.iter().find_map(|(k, v)| match (k.as_str(), v) {
        ("action", NbtValue::String(s)) => match s.as_str() {
            "show_text" => Some(HoverAction::ShowText),
            "show_item" => Some(HoverAction::ShowItem),
            "show_entity" => Some(HoverAction::ShowEntity),
            "show_achievement" => Some(HoverAction::ShowAchievement),
            _ => None,
        },
        _ => None,
    }) else {
        return Ok(None);
    };

    let contents_entry = entries
        .iter()
        .find(|(k, _)| k == "contents")
        .map(|(_, v)| v);
    let value_entry = entries.iter().find(|(k, _)| k == "value").map(|(_, v)| v);

    let value = match action {
        HoverAction::ShowText => match value_entry.or(contents_entry) {
            Some(NbtValue::String(s)) => serde_json::Value::String(s.clone()),
            Some(NbtValue::Compound(c)) => {
                serde_json::to_value(nbt_entries_to_chat_component(c, budget)?)
                    .unwrap_or(serde_json::Value::String(String::new()))
            }
            Some(NbtValue::List(items)) => {
                serde_json::to_value(nbt_list_to_chat_component(items, budget)?)
                    .unwrap_or(serde_json::Value::String(String::new()))
            }
            _ => serde_json::Value::String(String::new()),
        },
        HoverAction::ShowItem => {
            if let Some(contents) = contents_entry {
                match contents {
                    NbtValue::String(s) => serde_json::Value::String(s.clone()),
                    NbtValue::Compound(c) => nbt_value_to_json(&NbtValue::Compound(c.clone())),
                    other => nbt_value_to_json(other),
                }
            } else {
                // `1.21.5+` inlined fields (`id`, optional `count`, optional `components`).
                let mut map = serde_json::Map::new();
                for (k, v) in entries {
                    if k != "action" {
                        map.insert(k.clone(), nbt_value_to_json(v));
                    }
                }
                serde_json::Value::Object(map)
            }
        }
        HoverAction::ShowEntity => {
            if let Some(contents) = contents_entry {
                match contents {
                    NbtValue::String(s) => serde_json::Value::String(s.clone()),
                    NbtValue::Compound(c) => parse_entity_hover_entries(c, budget)?,
                    other => nbt_value_to_json(other),
                }
            } else {
                // `1.21.5+` inlined fields (`id`, `uuid`, optional `name`).
                parse_entity_hover_entries(entries, budget)?
            }
        }
        HoverAction::ShowAchievement => match contents_entry.or(value_entry) {
            Some(NbtValue::String(s)) => serde_json::Value::String(s.clone()),
            Some(other) => nbt_value_to_json(other),
            None => serde_json::Value::String(String::new()),
        },
    };

    Ok(Some(HoverEvent { action, value }))
}

/// Encodes chunk `MOTION_BLOCKING` heightmaps as Named NBT (`< 764`) or Network NBT (`764..=769`).
pub fn encode_heightmaps_nbt(network_nbt: bool, motion_blocking: &[i64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(28 + motion_blocking.len() * 8);
    out.push(0x0A); // TAG_Compound
    if !network_nbt {
        out.extend_from_slice(&0u16.to_be_bytes()); // root name ""
    }
    out.push(0x0C); // TAG_Long_Array
    write_nbt_str(&mut out, "MOTION_BLOCKING");
    out.extend_from_slice(&(motion_blocking.len() as i32).to_be_bytes());
    for &v in motion_blocking {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.push(0x00); // TAG_End
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_nbt_chat_component_round_trip() {
        let comp = ChatComponent::text("BedWars ")
            .color(ChatColor::Gold)
            .bold(true)
            .click_event(ClickEvent::run_command("/play solo"))
            .extra(ChatComponent::text("Click!").color(ChatColor::Green));

        let encoded = encode_chat_component_nbt(&comp);
        assert_eq!(encoded[0], 0x0A); // TAG_Compound
        // Immediately followed by first entry tag type (NOT 0x00 0x00 root name!)
        assert_ne!(encoded[1], 0x00);

        let mut reader = PacketReader::new(&encoded);
        let decoded = decode_chat_component_nbt(&mut reader).unwrap();
        assert!(reader.is_empty());
        assert_eq!(decoded, comp);
    }

    #[test]
    fn hover_event_compound_long_string_and_1_21_5_events() {
        let comp = ChatComponent::text("Hover")
            .click_event(ClickEvent::open_url("https://example.com"))
            .hover_event(HoverEvent::show_text(
                ChatComponent::text("Tooltip").color(ChatColor::Aqua),
            ));

        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V1_21_5] {
            let mut w = PacketWriter::new();
            write_text_component(&mut w, &comp, ver);
            let mut r = PacketReader::new(w.as_slice());
            let decoded = read_text_component(&mut r, ver).unwrap();
            assert!(r.is_empty());
            assert_eq!(decoded, comp);
        }

        // Safe truncation on multibyte string exceeding u16::MAX without slicing panic
        let long_emoji = "😀".repeat(20_000);
        let mut out = Vec::new();
        write_nbt_str(&mut out, &long_emoji);
        let mut r = PacketReader::new(&out);
        let parsed = read_nbt_str(&mut r).unwrap();
        assert!(r.is_empty());
        assert!(!parsed.is_empty());
    }

    #[test]
    fn copy_to_clipboard_and_hex_color_and_reset_round_trip() {
        let comp = ChatComponent::text("IP: test.rustmc.dev")
            .with_hex_color("#FF55AA")
            .click_event(ClickEvent::copy_to_clipboard("test.rustmc.dev"));

        for ver in [ProtocolVersion::V1_20_4, ProtocolVersion::V1_21_5] {
            let entries = chat_component_to_nbt_entries_for_version(&comp, ver);
            assert!(entries
                .iter()
                .any(|(k, v)| k == "color" && *v == NbtValue::String("#ff55aa".to_string())));

            let encoded = encode_chat_component_nbt_for_version(&comp, ver);
            let mut r = PacketReader::new(&encoded);
            let decoded = decode_chat_component_nbt(&mut r).unwrap();
            assert!(r.is_empty());
            assert_eq!(decoded.hex_color.as_deref(), Some("#ff55aa"));
            assert_eq!(decoded.color, None);
            assert_eq!(
                decoded.click_event,
                Some(ClickEvent::copy_to_clipboard("test.rustmc.dev"))
            );
        }

        // Decoding `"color": "reset"` clears color cleanly without error.
        let reset_nbt = NbtValue::encode_network_compound(&[
            ("text".to_string(), NbtValue::String("Reset".to_string())),
            ("color".to_string(), NbtValue::String("reset".to_string())),
        ]);
        let mut r = PacketReader::new(&reset_nbt);
        let decoded = decode_chat_component_nbt(&mut r).unwrap();
        assert_eq!(decoded.text.as_deref(), Some("Reset"));
        assert_eq!(decoded.color, None);
        assert_eq!(decoded.hex_color, None);
    }

    #[test]
    fn click_event_1_21_5_sanitization() {
        // Invalid URLs must be omitted on >= 770 so 1.21.5+ clients never disconnect.
        for bad in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://example.com/has space",
            "https://example.com/\nnewline",
            "http://",
        ] {
            let comp = ChatComponent::text("Bad").click_event(ClickEvent::open_url(bad));
            let entries = chat_component_to_nbt_entries_for_version(&comp, ProtocolVersion::V1_21_5);
            assert!(
                !entries.iter().any(|(k, _)| k == "click_event"),
                "expected invalid url {bad:?} to be omitted on 1.21.5+"
            );
        }

        // Control chars and § are stripped from run_command / suggest_command on >= 770.
        let run = ChatComponent::text("Run")
            .click_event(ClickEvent::run_command("/say §ahello\n\x07world"));
        let encoded = encode_chat_component_nbt_for_version(&run, ProtocolVersion::V1_21_5);
        let mut r = PacketReader::new(&encoded);
        let decoded = decode_chat_component_nbt(&mut r).unwrap();
        assert_eq!(
            decoded.click_event,
            Some(ClickEvent::run_command("/say ahelloworld"))
        );

        let suggest = ChatComponent::text("Suggest")
            .click_event(ClickEvent::suggest_command("/msg §bBob\r\t"));
        let encoded = encode_chat_component_nbt_for_version(&suggest, ProtocolVersion::V1_21_5);
        let mut r = PacketReader::new(&encoded);
        let decoded = decode_chat_component_nbt(&mut r).unwrap();
        assert_eq!(
            decoded.click_event,
            Some(ClickEvent::suggest_command("/msg bBob"))
        );
    }

    #[test]
    fn hover_events_show_item_show_entity_show_achievement_765_vs_770() {
        // ShowAchievement is NEVER emitted on >= 765.
        let ach = ChatComponent::text("Ach")
            .hover_event(HoverEvent::show_achievement("achievement.openInventory"));
        for ver in [ProtocolVersion::V1_20_4, ProtocolVersion::V1_21_5] {
            let entries = chat_component_to_nbt_entries_for_version(&ach, ver);
            assert!(!entries
                .iter()
                .any(|(k, _)| k == "hoverEvent" || k == "hover_event"));
        }

        // ShowItem: valid structured item encodes with contents on 765 and inlined on 770.
        let item_comp = ChatComponent::text("Sword").hover_event(HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!({ "id": "minecraft:diamond_sword", "count": 1 }),
        });
        let e765 = chat_component_to_nbt_entries_for_version(&item_comp, ProtocolVersion::V1_20_4);
        let (_, he765) = e765.iter().find(|(k, _)| k == "hoverEvent").unwrap();
        match he765 {
            NbtValue::Compound(fields) => {
                assert!(fields.iter().any(|(k, _)| k == "contents"));
            }
            _ => panic!("expected compound hoverEvent"),
        }
        let encoded765 = encode_chat_component_nbt_for_version(&item_comp, ProtocolVersion::V1_20_4);
        let decoded765 = decode_chat_component_nbt(&mut PacketReader::new(&encoded765)).unwrap();
        assert_eq!(decoded765.hover_event, item_comp.hover_event);

        let e770 = chat_component_to_nbt_entries_for_version(&item_comp, ProtocolVersion::V1_21_5);
        let (_, he770) = e770.iter().find(|(k, _)| k == "hover_event").unwrap();
        match he770 {
            NbtValue::Compound(fields) => {
                assert!(!fields.iter().any(|(k, _)| k == "contents"));
                assert!(fields
                    .iter()
                    .any(|(k, v)| k == "id" && *v == NbtValue::String("minecraft:diamond_sword".into())));
            }
            _ => panic!("expected compound hover_event"),
        }
        let encoded770 = encode_chat_component_nbt_for_version(&item_comp, ProtocolVersion::V1_21_5);
        let decoded770 = decode_chat_component_nbt(&mut PacketReader::new(&encoded770)).unwrap();
        assert_eq!(decoded770.hover_event, item_comp.hover_event);

        // Raw legacy SNBT ShowItem is safely omitted.
        let legacy_snbt_item = ChatComponent::text("Legacy")
            .hover_event(HoverEvent::show_item(r#"{id:"minecraft:stone",Count:1b}"#));
        assert!(!chat_component_to_nbt_entries_for_version(
            &legacy_snbt_item,
            ProtocolVersion::V1_21_5
        )
        .iter()
        .any(|(k, _)| k == "hover_event"));

        // ShowEntity: `contents: { type, id }` on 765 vs inlined `{ id, uuid }` on 770.
        let uuid_str = "01234567-89ab-cdef-0123-456789abcdef";
        let ent_comp = ChatComponent::text("Pig").hover_event(HoverEvent {
            action: HoverAction::ShowEntity,
            value: serde_json::json!({
                "id": "minecraft:pig",
                "uuid": uuid_str,
                "name": { "text": "Techno" }
            }),
        });
        let ee765 = chat_component_to_nbt_entries_for_version(&ent_comp, ProtocolVersion::V1_20_4);
        let (_, h765) = ee765.iter().find(|(k, _)| k == "hoverEvent").unwrap();
        match h765 {
            NbtValue::Compound(fields) => {
                let (_, contents) = fields.iter().find(|(k, _)| k == "contents").unwrap();
                match contents {
                    NbtValue::Compound(cf) => {
                        assert!(cf.iter().any(|(k, v)| k == "type" && *v == NbtValue::String("minecraft:pig".into())));
                        assert!(cf.iter().any(|(k, v)| k == "id" && *v == NbtValue::String(uuid_str.into())));
                    }
                    _ => panic!("expected contents compound"),
                }
            }
            _ => panic!("expected hoverEvent compound"),
        }
        let raw_ent_765 = encode_chat_component_nbt_for_version(&ent_comp, ProtocolVersion::V1_20_4);
        let dec_ent_765 = decode_chat_component_nbt(&mut PacketReader::new(&raw_ent_765)).unwrap();
        let he_val_765 = &dec_ent_765.hover_event.unwrap().value;
        assert_eq!(he_val_765["type"], "minecraft:pig");
        assert_eq!(he_val_765["id"], uuid_str);
        assert_eq!(he_val_765["name"]["text"], "Techno");

        let ee770 = chat_component_to_nbt_entries_for_version(&ent_comp, ProtocolVersion::V1_21_5);
        let (_, h770) = ee770.iter().find(|(k, _)| k == "hover_event").unwrap();
        match h770 {
            NbtValue::Compound(fields) => {
                assert!(!fields.iter().any(|(k, _)| k == "contents"));
                assert!(fields.iter().any(|(k, v)| k == "id" && *v == NbtValue::String("minecraft:pig".into())));
                assert!(fields.iter().any(|(k, v)| k == "uuid" && *v == NbtValue::String(uuid_str.into())));
            }
            _ => panic!("expected hover_event compound"),
        }
        let raw_ent_770 = encode_chat_component_nbt_for_version(&ent_comp, ProtocolVersion::V1_21_5);
        let dec_ent_770 = decode_chat_component_nbt(&mut PacketReader::new(&raw_ent_770)).unwrap();
        let he_val_770 = &dec_ent_770.hover_event.unwrap().value;
        assert_eq!(he_val_770["id"], "minecraft:pig");
        assert_eq!(he_val_770["uuid"], uuid_str);
        assert_eq!(he_val_770["name"]["text"], "Techno");
    }

    #[test]
    fn root_tag_list_wrapper_compounds_and_heterogeneous_list_encoding() {
        // 1. Decode `{ "": "hello" }` wrapper compound directly.
        let wrapped = NbtValue::encode_network_compound(&[(
            String::new(),
            NbtValue::String("hello".to_string()),
        )]);
        let dec_wrapped = decode_chat_component_nbt(&mut PacketReader::new(&wrapped)).unwrap();
        assert_eq!(dec_wrapped, ChatComponent::text("hello"));

        // 2. Encode heterogeneous NbtValue::List (mixed String + Compound) -> must auto-promote
        // to TAG_Compound (0x0A) wrapping non-compound elements as `{ "": item }`.
        let mixed_list = NbtValue::List(vec![
            NbtValue::String("Prefix ".to_string()),
            NbtValue::Compound(vec![
                ("text".to_string(), NbtValue::String("World".to_string())),
                ("color".to_string(), NbtValue::String("green".to_string())),
            ]),
        ]);
        let encoded_root_list = mixed_list.encode_network();
        assert_eq!(encoded_root_list[0], 0x09); // Root TAG_List
        assert_eq!(encoded_root_list[1], 0x0A); // Auto-promoted element type = TAG_Compound!

        // 3. Decode root 0x09 TAG_List back into a ChatComponent.
        let mut r = PacketReader::new(&encoded_root_list);
        let decoded_list = decode_chat_component_nbt(&mut r).unwrap();
        assert!(r.is_empty());
        assert_eq!(decoded_list.text.as_deref(), Some("Prefix "));
        assert_eq!(decoded_list.extra.len(), 1);
        assert_eq!(decoded_list.extra[0].text.as_deref(), Some("World"));
        assert_eq!(decoded_list.extra[0].color, Some(ChatColor::Green));
        assert_eq!(decoded_list.to_plain_text(), "Prefix World");

        // 4. Empty root TAG_List decodes to empty text component.
        let empty_list = NbtValue::List(vec![]).encode_network();
        let dec_empty = decode_chat_component_nbt(&mut PacketReader::new(&empty_list)).unwrap();
        assert_eq!(dec_empty, ChatComponent::text(""));
    }

    #[test]
    fn tag_list_end_elem_type_validation_and_depth_limit() {
        // Empty list with TAG_End element type (0) is valid in NBT.
        let mut valid_empty = Vec::new();
        valid_empty.push(0x00); // elem_type = TAG_End
        valid_empty.extend_from_slice(&0i32.to_be_bytes());
        let mut r = PacketReader::new(&valid_empty);
        assert!(matches!(read_nbt_payload(&mut r, 9, 0), Ok(NbtValue::List(v)) if v.is_empty()));

        // Non-empty list with TAG_End element type (0) must be rejected.
        let mut invalid_nonempty = Vec::new();
        invalid_nonempty.push(0x00); // elem_type = TAG_End
        invalid_nonempty.extend_from_slice(&2i32.to_be_bytes());
        let mut r = PacketReader::new(&invalid_nonempty);
        assert!(matches!(
            read_nbt_payload(&mut r, 9, 0),
            Err(ProtocolError::InvalidNbt(_))
        ));

        // Non-empty list with out-of-range element type (> 12) must be rejected.
        let mut invalid_range = Vec::new();
        invalid_range.push(99);
        invalid_range.extend_from_slice(&1i32.to_be_bytes());
        let mut r = PacketReader::new(&invalid_range);
        assert!(matches!(
            read_nbt_payload(&mut r, 9, 0),
            Err(ProtocolError::InvalidNbt(_))
        ));

        // Unified MAX_NBT_DEPTH check across read_compound_entries and read_nbt_payload.
        let mut r_c = PacketReader::new(&[0x00]);
        assert!(matches!(
            read_compound_entries(&mut r_c, MAX_NBT_DEPTH),
            Err(ProtocolError::InvalidNbt(_))
        ));
        let mut r_p = PacketReader::new(&[0x01]);
        assert!(matches!(
            read_nbt_payload(&mut r_p, 1, MAX_NBT_DEPTH),
            Err(ProtocolError::InvalidNbt(_))
        ));
    }

    #[test]
    fn write_text_component_downgrades_hex_colors_below_1_16() {
        let comp = ChatComponent::text("Sunset").with_hex_color("#FFAA00");

        // Pre-1.16 (< 735): must downgrade `#ffaa00` -> `"gold"`
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_15_2,
        ] {
            let mut w = PacketWriter::new();
            write_text_component(&mut w, &comp, ver);
            let mut r = PacketReader::new(w.as_slice());
            let raw_json = r.read_string().unwrap();
            assert!(r.is_empty());
            assert!(
                raw_json.contains(r#""color":"gold""#),
                "expected legacy gold on {ver}, got {raw_json}"
            );
            assert!(!raw_json.contains('#'), "unexpected hex color on {ver}: {raw_json}");
        }

        // 1.16..=1.20.2 (735..765): JSON preserves `#ffaa00`
        for ver in [
            ProtocolVersion::V1_16,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_20_2,
        ] {
            let mut w = PacketWriter::new();
            write_text_component(&mut w, &comp, ver);
            let mut r = PacketReader::new(w.as_slice());
            let raw_json = r.read_string().unwrap();
            assert!(r.is_empty());
            assert!(
                raw_json.contains(r##""color":"#ffaa00""##),
                "expected hex color preserved on {ver}, got {raw_json}"
            );
        }

        // 1.20.3+ (>= 765): Network NBT preserves `#ffaa00`
        for ver in [
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_4,
        ] {
            let mut w = PacketWriter::new();
            write_text_component(&mut w, &comp, ver);
            let mut r = PacketReader::new(w.as_slice());
            let decoded = read_text_component(&mut r, ver).unwrap();
            assert!(r.is_empty());
            assert_eq!(decoded.hex_color.as_deref(), Some("#ffaa00"));
        }
    }

    #[test]
    fn nbt_budget_blocks_oom_amplification_and_chat_component_flood() {
        // 1. Adversarial TAG_List claiming 8,000,000 empty compounds (0x00) in an 8 MiB payload
        //    must be rejected immediately in O(1) without allocating gigabytes!
        let mut bomb = Vec::with_capacity(64);
        bomb.push(0x09); // root TAG_List
        bomb.push(0x0A); // element = TAG_Compound
        bomb.extend_from_slice(&8_000_000i32.to_be_bytes());
        bomb.extend_from_slice(&[0x00; 32]);
        let mut r = PacketReader::new(&bomb);
        assert!(matches!(
            decode_chat_component_nbt(&mut r),
            Err(ProtocolError::InvalidNbt(msg)) if msg.contains("budget")
        ));

        // 2. TAG_List with invalid elem_type > 12 AND count == 0 must be rejected!
        let mut bad_empty_list = vec![99u8];
        bad_empty_list.extend_from_slice(&0i32.to_be_bytes());
        let mut r_bad = PacketReader::new(&bad_empty_list);
        assert!(matches!(
            read_nbt_payload(&mut r_bad, 9, 0),
            Err(ProtocolError::InvalidNbt(_))
        ));

        // 3. Chat component budget (> MAX_CHAT_COMPONENTS = 1024) rejected cleanly
        let items: Vec<NbtValue> = (0..(MAX_CHAT_COMPONENTS + 5))
            .map(|_| NbtValue::String("a".to_string()))
            .collect();
        let raw_many = NbtValue::List(items).encode_network();
        assert!(matches!(
            decode_chat_component_nbt(&mut PacketReader::new(&raw_many)),
            Err(ProtocolError::InvalidNbt(msg)) if msg.contains("budget")
        ));
    }

    #[test]
    fn heterogeneous_list_protocol_gating_double_wrapping_and_primitive_text() {
        let mixed = NbtValue::List(vec![
            NbtValue::String("Prefix ".to_string()),
            NbtValue::Compound(vec![
                ("text".to_string(), NbtValue::String("World".to_string())),
            ]),
        ]);

        // Pre-1.21.5 (< 770): normalizes mixed list without `{ "": item }` wrapper!
        let raw_765 = mixed.encode_network_for_protocol(765);
        assert_eq!(raw_765[0], 0x09);
        let parsed_765 = read_nbt_payload(&mut PacketReader::new(&raw_765[1..]), 9, 0).unwrap();
        match parsed_765 {
            NbtValue::List(elems) => {
                assert_eq!(elems.len(), 2);
                match &elems[0] {
                    NbtValue::Compound(fields) => {
                        assert!(!fields.iter().any(|(k, _)| k.is_empty()));
                        assert_eq!(
                            fields,
                            &[("text".to_string(), NbtValue::String("Prefix ".to_string()))]
                        );
                    }
                    other => panic!("expected compound, got {other:?}"),
                }
            }
            other => panic!("expected list, got {other:?}"),
        }

        // 1.21.5+ (>= 770): double-wraps compounds whose sole key is `""` so unwrapping preserves them!
        let sole_empty_key = NbtValue::Compound(vec![(
            String::new(),
            NbtValue::String("literal_empty_key".to_string()),
        )]);
        let tricky = NbtValue::List(vec![
            NbtValue::String("A".to_string()),
            sole_empty_key.clone(),
        ]);
        let raw_770 = tricky.encode_network_for_protocol(770);
        let parsed_770 = read_nbt_payload(&mut PacketReader::new(&raw_770[1..]), 9, 0).unwrap();
        match parsed_770 {
            NbtValue::List(elems) => {
                assert_eq!(elems.len(), 2);
                // Element 1 must be double-wrapped `{ "": { "": "literal_empty_key" } }`!
                assert_eq!(
                    elems[1],
                    NbtValue::Compound(vec![(String::new(), sole_empty_key)])
                );
            }
            other => panic!("expected list, got {other:?}"),
        }

        // Primitive NBT text components (TAG_Byte..TAG_Double) decode cleanly
        for (val, expected) in [
            (NbtValue::Byte(7), "7"),
            (NbtValue::Short(-12), "-12"),
            (NbtValue::Int(42), "42"),
            (NbtValue::Long(9999999999), "9999999999"),
            (NbtValue::Float(1.5), "1.5"),
            (NbtValue::Double(2.25), "2.25"),
        ] {
            let raw = val.encode_network();
            let dec = decode_chat_component_nbt(&mut PacketReader::new(&raw)).unwrap();
            assert_eq!(dec, ChatComponent::text(expected));
        }
    }

    #[test]
    fn show_item_hover_protocol_765_vs_766_and_strict_java_uri_validation() {
        // ShowItem: 765 emits `tag` and omits `components`; >= 766 clamps count to 1..=99 and emits `components`
        let hover = HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!({
                "id": "minecraft:diamond_sword",
                "count": 500,
                "tag": "{Unbreakable:1b}",
                "components": { "minecraft:unbreakable": {} }
            }),
        };
        let comp = ChatComponent::text("Item").hover_event(hover);

        let e765 = chat_component_to_nbt_entries_for_version(&comp, ProtocolVersion::V1_20_4);
        let (_, he765) = e765.iter().find(|(k, _)| k == "hoverEvent").unwrap();
        match he765 {
            NbtValue::Compound(fields) => {
                let (_, NbtValue::Compound(contents)) =
                    fields.iter().find(|(k, _)| k == "contents").unwrap()
                else {
                    panic!("expected contents compound");
                };
                assert!(contents.iter().any(|(k, _)| k == "tag"));
                assert!(!contents.iter().any(|(k, _)| k == "components"));
            }
            _ => panic!("expected compound"),
        }

        let e766 = chat_component_to_nbt_entries_for_version(&comp, ProtocolVersion::V1_20_6);
        let (_, he766) = e766.iter().find(|(k, _)| k == "hoverEvent").unwrap();
        match he766 {
            NbtValue::Compound(fields) => {
                let (_, NbtValue::Compound(contents)) =
                    fields.iter().find(|(k, _)| k == "contents").unwrap()
                else {
                    panic!("expected contents compound");
                };
                assert!(contents.iter().any(|(k, _)| k == "components"));
                assert!(!contents.iter().any(|(k, _)| k == "tag"));
                assert_eq!(
                    contents.iter().find(|(k, _)| k == "count").map(|(_, v)| v),
                    Some(&NbtValue::Int(99))
                );
            }
            _ => panic!("expected compound"),
        }

        // Strict java.net.URI URL checks
        for bad in [
            "https://example.com/{bad}",
            "https://example.com/a|b",
            "https://example.com/%ZZ",
            "https://example.com/%2",
            "https://[::g]/bad-ipv6",
            "https://example.com:99999/bad-port",
            "https://example.com/path[0]",
        ] {
            assert!(!is_valid_http_url(bad), "should reject {bad:?}");
        }
        for good in [
            "https://example.com/ok%20path?a=1#frag",
            "http://[::1]:8080/status",
            "https://user@example.com:443/v1",
        ] {
            assert!(is_valid_http_url(good), "should accept {good:?}");
        }
    }

    #[test]
    fn write_nbt_str_ascii_fast_path_and_streaming_text_component_byte_equivalence() {
        // 1. Verify write_nbt_str matches encode_modified_utf8_truncated across ASCII, NUL, §, emoji, and > u16::MAX
        let oversized_ascii = "A".repeat(u16::MAX as usize + 500);
        let cases = [
            "",
            "BedWars Lobby #1",
            "plain_ascii_0123456789!@#$%^&*()",
            "contains\0nul\0bytes",
            "§c§lBED WARS §7(§e16/16§7)",
            "emoji 😀🚀🔥 mixed",
            oversized_ascii.as_str(),
        ];
        for s in cases {
            let mut fast = Vec::new();
            write_nbt_str(&mut fast, s);

            let ref_encoded = crate::varint::encode_modified_utf8_truncated(s, u16::MAX as usize);
            let mut expected = Vec::with_capacity(2 + ref_encoded.len());
            expected.extend_from_slice(&(ref_encoded.len() as u16).to_be_bytes());
            expected.extend_from_slice(&ref_encoded);

            assert_eq!(fast, expected, "write_nbt_str mismatch for len={}", s.len());
        }

        // 2. Verify streaming write_text_component / encode_chat_component_nbt_for_version is
        //    byte-for-byte identical to AST-based NbtValue::encode_network_compound_for_protocol
        let rich = ChatComponent::text("§6[MVP+] ")
            .with_hex_color("#FFAA00")
            .bold(true)
            .italic(false)
            .underlined(true)
            .strikethrough(false)
            .obfuscated(false)
            .insertion("Alex")
            .click_event(ClickEvent::run_command("/say §ahello\nworld"))
            .hover_event(HoverEvent::show_text(
                ChatComponent::text("Click to party!").color(ChatColor::Aqua),
            ))
            .extra(
                ChatComponent::text("Alex")
                    .color(ChatColor::Gold)
                    .click_event(ClickEvent::open_url("https://example.com/profile")),
            )
            .extra(
                ChatComponent::translate(
                    "chat.type.text",
                    vec![
                        ChatComponent::text("Bob").color(ChatColor::Green),
                        ChatComponent::text("gg!").click_event(ClickEvent::change_page("3")),
                    ],
                )
                .click_event(ClickEvent::copy_to_clipboard("test.rustmc.dev")),
            )
            .extra(
                ChatComponent::text("BadURL")
                    .click_event(ClickEvent::open_url("javascript:alert(1)")),
            )
            .extra(ChatComponent::default());

        for ver in [
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_3,
        ] {
            let expected = NbtValue::encode_network_compound_for_protocol(
                &chat_component_to_nbt_entries_for_version(&rich, ver),
                ver.protocol,
            );
            let streamed = encode_chat_component_nbt_for_version(&rich, ver);
            assert_eq!(streamed, expected, "streamed NBT mismatch for {ver}");

            let mut w = PacketWriter::new();
            write_text_component(&mut w, &rich, ver);
            assert_eq!(w.as_slice(), expected.as_slice(), "write_text_component mismatch for {ver}");
        }
    }
}
