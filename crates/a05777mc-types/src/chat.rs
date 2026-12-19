//! Minecraft JSON chat component, legacy `§`-code parser, colors, click/hover events,
//! and version-aware JSON serialization (`1.8.9`–`26.4+`).

use serde::{Deserialize, Serialize};

/// The 16 legacy and JSON chat colors in Minecraft.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatColor {
    Black,
    DarkBlue,
    DarkGreen,
    DarkAqua,
    DarkRed,
    DarkPurple,
    Gold,
    Gray,
    DarkGray,
    Blue,
    Green,
    Aqua,
    Red,
    LightPurple,
    Yellow,
    White,
}

impl ChatColor {
    /// Returns the legacy `§` formatting character for this color (`'0'..='9'`, `'a'..='f'`).
    pub const fn code_char(self) -> char {
        match self {
            Self::Black => '0',
            Self::DarkBlue => '1',
            Self::DarkGreen => '2',
            Self::DarkAqua => '3',
            Self::DarkRed => '4',
            Self::DarkPurple => '5',
            Self::Gold => '6',
            Self::Gray => '7',
            Self::DarkGray => '8',
            Self::Blue => '9',
            Self::Green => 'a',
            Self::Aqua => 'b',
            Self::Red => 'c',
            Self::LightPurple => 'd',
            Self::Yellow => 'e',
            Self::White => 'f',
        }
    }

    /// Returns the Minecraft JSON color name (e.g., `"dark_aqua"`).
    pub const fn json_name(self) -> &'static str {
        match self {
            Self::Black => "black",
            Self::DarkBlue => "dark_blue",
            Self::DarkGreen => "dark_green",
            Self::DarkAqua => "dark_aqua",
            Self::DarkRed => "dark_red",
            Self::DarkPurple => "dark_purple",
            Self::Gold => "gold",
            Self::Gray => "gray",
            Self::DarkGray => "dark_gray",
            Self::Blue => "blue",
            Self::Green => "green",
            Self::Aqua => "aqua",
            Self::Red => "red",
            Self::LightPurple => "light_purple",
            Self::Yellow => "yellow",
            Self::White => "white",
        }
    }

    /// Parses a Minecraft JSON color name (e.g., `"dark_aqua"`) into a [`ChatColor`].
    pub fn from_json_name(name: &str) -> Option<Self> {
        match name {
            "black" => Some(Self::Black),
            "dark_blue" => Some(Self::DarkBlue),
            "dark_green" => Some(Self::DarkGreen),
            "dark_aqua" => Some(Self::DarkAqua),
            "dark_red" => Some(Self::DarkRed),
            "dark_purple" => Some(Self::DarkPurple),
            "gold" => Some(Self::Gold),
            "gray" => Some(Self::Gray),
            "dark_gray" => Some(Self::DarkGray),
            "blue" => Some(Self::Blue),
            "green" => Some(Self::Green),
            "aqua" => Some(Self::Aqua),
            "red" => Some(Self::Red),
            "light_purple" => Some(Self::LightPurple),
            "yellow" => Some(Self::Yellow),
            "white" => Some(Self::White),
            _ => None,
        }
    }

    /// Parses a legacy formatting code character (case-insensitive) into a [`ChatColor`].
    pub const fn from_code(c: char) -> Option<Self> {
        match c.to_ascii_lowercase() {
            '0' => Some(Self::Black),
            '1' => Some(Self::DarkBlue),
            '2' => Some(Self::DarkGreen),
            '3' => Some(Self::DarkAqua),
            '4' => Some(Self::DarkRed),
            '5' => Some(Self::DarkPurple),
            '6' => Some(Self::Gold),
            '7' => Some(Self::Gray),
            '8' => Some(Self::DarkGray),
            '9' => Some(Self::Blue),
            'a' => Some(Self::Green),
            'b' => Some(Self::Aqua),
            'c' => Some(Self::Red),
            'd' => Some(Self::LightPurple),
            'e' => Some(Self::Yellow),
            'f' => Some(Self::White),
            _ => None,
        }
    }

    /// Returns the vanilla RGB triplet `(r, g, b)` for this legacy chat color.
    pub const fn rgb(self) -> (u8, u8, u8) {
        match self {
            Self::Black => (0x00, 0x00, 0x00),
            Self::DarkBlue => (0x00, 0x00, 0xAA),
            Self::DarkGreen => (0x00, 0xAA, 0x00),
            Self::DarkAqua => (0x00, 0xAA, 0xAA),
            Self::DarkRed => (0xAA, 0x00, 0x00),
            Self::DarkPurple => (0xAA, 0x00, 0xAA),
            Self::Gold => (0xFF, 0xAA, 0x00),
            Self::Gray => (0xAA, 0xAA, 0xAA),
            Self::DarkGray => (0x55, 0x55, 0x55),
            Self::Blue => (0x55, 0x55, 0xFF),
            Self::Green => (0x55, 0xFF, 0x55),
            Self::Aqua => (0x55, 0xFF, 0xFF),
            Self::Red => (0xFF, 0x55, 0x55),
            Self::LightPurple => (0xFF, 0x55, 0xFF),
            Self::Yellow => (0xFF, 0xFF, 0x55),
            Self::White => (0xFF, 0xFF, 0xFF),
        }
    }

    /// Finds the nearest legacy [`ChatColor`] in Euclidean RGB space for pre-1.16 fallback.
    pub fn nearest_from_hex(hex: &str) -> Option<Self> {
        let raw = hex.strip_prefix('#').unwrap_or(hex);
        if raw.len() != 6 || !raw.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let r = u8::from_str_radix(&raw[0..2], 16).ok()? as i32;
        let g = u8::from_str_radix(&raw[2..4], 16).ok()? as i32;
        let b = u8::from_str_radix(&raw[4..6], 16).ok()? as i32;
        const ALL: [ChatColor; 16] = [
            ChatColor::Black,
            ChatColor::DarkBlue,
            ChatColor::DarkGreen,
            ChatColor::DarkAqua,
            ChatColor::DarkRed,
            ChatColor::DarkPurple,
            ChatColor::Gold,
            ChatColor::Gray,
            ChatColor::DarkGray,
            ChatColor::Blue,
            ChatColor::Green,
            ChatColor::Aqua,
            ChatColor::Red,
            ChatColor::LightPurple,
            ChatColor::Yellow,
            ChatColor::White,
        ];
        ALL.into_iter().min_by_key(|c| {
            let (cr, cg, cb) = c.rgb();
            let dr = r - cr as i32;
            let dg = g - cg as i32;
            let db = b - cb as i32;
            dr * dr + dg * dg + db * db
        })
    }
}

/// Validates and normalizes an RGB hex string (`"#RRGGBB"` or `"RRGGBB"`) into `"#rrggbb"`.
fn normalize_hex_color(input: &str) -> Option<String> {
    let raw = input.strip_prefix('#').unwrap_or(input);
    if raw.len() == 6 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("#{}", raw.to_ascii_lowercase()))
    } else {
        None
    }
}

/// Supported click actions in Minecraft JSON chat.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClickAction {
    OpenUrl,
    RunCommand,
    SuggestCommand,
    ChangePage,
    /// Copies text to the client clipboard (`1.15+`).
    CopyToClipboard,
}

/// Click interaction attached to a [`ChatComponent`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ClickEvent {
    pub action: ClickAction,
    pub value: String,
}

#[derive(Deserialize)]
struct ClickEventDe {
    action: ClickAction,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    page: Option<serde_json::Value>,
}

impl<'de> Deserialize<'de> for ClickEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = ClickEventDe::deserialize(deserializer)?;
        let value = raw
            .value
            .or(raw.url)
            .or(raw.command)
            .or_else(|| match raw.page {
                Some(serde_json::Value::Number(n)) => Some(n.to_string()),
                Some(serde_json::Value::String(s)) => Some(s),
                _ => None,
            })
            .ok_or_else(|| serde::de::Error::missing_field("value"))?;
        Ok(Self {
            action: raw.action,
            value,
        })
    }
}

impl ClickEvent {
    /// Creates an `open_url` click event.
    pub fn open_url(url: impl Into<String>) -> Self {
        Self {
            action: ClickAction::OpenUrl,
            value: url.into(),
        }
    }

    /// Creates a `run_command` click event.
    pub fn run_command(cmd: impl Into<String>) -> Self {
        Self {
            action: ClickAction::RunCommand,
            value: cmd.into(),
        }
    }

    /// Creates a `suggest_command` click event.
    pub fn suggest_command(cmd: impl Into<String>) -> Self {
        Self {
            action: ClickAction::SuggestCommand,
            value: cmd.into(),
        }
    }

    /// Creates a `change_page` click event (for books).
    pub fn change_page(page: impl Into<String>) -> Self {
        Self {
            action: ClickAction::ChangePage,
            value: page.into(),
        }
    }

    /// Creates a `copy_to_clipboard` click event (`1.15+`).
    pub fn copy_to_clipboard(text: impl Into<String>) -> Self {
        Self {
            action: ClickAction::CopyToClipboard,
            value: text.into(),
        }
    }
}

/// Supported hover actions in Minecraft JSON chat.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HoverAction {
    ShowText,
    ShowItem,
    ShowEntity,
    ShowAchievement,
}

/// Hover tooltip attached to a [`ChatComponent`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HoverEvent {
    pub action: HoverAction,
    pub value: serde_json::Value,
}

#[derive(Deserialize)]
struct HoverEventDe {
    action: HoverAction,
    #[serde(default)]
    value: Option<serde_json::Value>,
    #[serde(default)]
    contents: Option<serde_json::Value>,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

impl<'de> Deserialize<'de> for HoverEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = HoverEventDe::deserialize(deserializer)?;
        let value = raw.value.or(raw.contents).unwrap_or_else(|| {
            if !raw.extra.is_empty() {
                serde_json::Value::Object(raw.extra)
            } else {
                serde_json::Value::String(String::new())
            }
        });
        Ok(Self {
            action: raw.action,
            value,
        })
    }
}

impl HoverEvent {
    /// Creates a `show_text` hover event from a [`ChatComponent`].
    pub fn show_text(component: ChatComponent) -> Self {
        let value =
            serde_json::to_value(component).unwrap_or(serde_json::Value::String(String::new()));
        Self {
            action: HoverAction::ShowText,
            value,
        }
    }

    /// Creates a `show_text` hover event from plain text.
    pub fn show_text_str(text: impl Into<String>) -> Self {
        Self {
            action: HoverAction::ShowText,
            value: serde_json::Value::String(text.into()),
        }
    }

    /// Creates a `show_item` hover event from SNBT item text.
    pub fn show_item(snbt: impl Into<String>) -> Self {
        Self {
            action: HoverAction::ShowItem,
            value: serde_json::Value::String(snbt.into()),
        }
    }

    /// Creates a `show_entity` hover event from SNBT entity text.
    pub fn show_entity(snbt: impl Into<String>) -> Self {
        Self {
            action: HoverAction::ShowEntity,
            value: serde_json::Value::String(snbt.into()),
        }
    }

    /// Creates a `show_achievement` hover event.
    pub fn show_achievement(id: impl Into<String>) -> Self {
        Self {
            action: HoverAction::ShowAchievement,
            value: serde_json::Value::String(id.into()),
        }
    }
}

/// Minecraft JSON chat component (`1.8.9`–`26.4+`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChatComponent {
    pub text: Option<String>,
    pub translate: Option<String>,
    pub with: Vec<ChatComponent>,
    pub color: Option<ChatColor>,
    /// Optional 24-bit RGB hex color (`"#rrggbb"`, Minecraft `1.16+`).
    /// Takes precedence over `color` when serialized.
    pub hex_color: Option<String>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underlined: Option<bool>,
    pub strikethrough: Option<bool>,
    pub obfuscated: Option<bool>,
    pub insertion: Option<String>,
    pub click_event: Option<ClickEvent>,
    pub hover_event: Option<HoverEvent>,
    pub extra: Vec<ChatComponent>,
}

fn slice_is_empty(s: &&[ChatComponent]) -> bool {
    s.is_empty()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChatComponentSer<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    translate: Option<&'a str>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    with: &'a [ChatComponent],
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    underlined: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    strikethrough: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    obfuscated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    insertion: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    click_event: Option<&'a ClickEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hover_event: Option<&'a HoverEvent>,
    #[serde(skip_serializing_if = "slice_is_empty")]
    extra: &'a [ChatComponent],
}

impl Serialize for ChatComponent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        // MC 1.8.9 requires every JSON chat object to carry at least `"text"` or `"translate"`.
        let text = if self.text.is_none() && self.translate.is_none() {
            Some("")
        } else {
            self.text.as_deref()
        };
        ChatComponentSer {
            text,
            translate: self.translate.as_deref(),
            with: &self.with,
            color: self.effective_color_str(),
            bold: self.bold,
            italic: self.italic,
            underlined: self.underlined,
            strikethrough: self.strikethrough,
            obfuscated: self.obfuscated,
            insertion: self.insertion.as_deref(),
            click_event: self.click_event.as_ref(),
            hover_event: self.hover_event.as_ref(),
            extra: &self.extra,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChatComponentObject {
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    translate: Option<String>,
    #[serde(default)]
    with: Vec<ChatComponent>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    bold: Option<bool>,
    #[serde(default)]
    italic: Option<bool>,
    #[serde(default)]
    underlined: Option<bool>,
    #[serde(default)]
    strikethrough: Option<bool>,
    #[serde(default)]
    obfuscated: Option<bool>,
    #[serde(default)]
    insertion: Option<String>,
    #[serde(default, alias = "click_event")]
    click_event: Option<ClickEvent>,
    #[serde(default, alias = "hover_event")]
    hover_event: Option<HoverEvent>,
    #[serde(default)]
    extra: Vec<ChatComponent>,
}

impl ChatComponentObject {
    fn into_component<E: serde::de::Error>(self) -> Result<ChatComponent, E> {
        let (color, hex_color) = match self.color {
            None => (None, None),
            Some(ref s) if s == "reset" => (None, None),
            Some(ref s) if s.starts_with('#') => {
                let norm = normalize_hex_color(s)
                    .ok_or_else(|| E::custom(format!("invalid hex chat color: {s}")))?;
                (None, Some(norm))
            }
            Some(ref s) => {
                let c = ChatColor::from_json_name(s)
                    .ok_or_else(|| E::custom(format!("unknown chat color: {s}")))?;
                (Some(c), None)
            }
        };
        Ok(ChatComponent {
            text: self.text,
            translate: self.translate,
            with: self.with,
            color,
            hex_color,
            bold: self.bold,
            italic: self.italic,
            underlined: self.underlined,
            strikethrough: self.strikethrough,
            obfuscated: self.obfuscated,
            insertion: self.insertion,
            click_event: self.click_event,
            hover_event: self.hover_event,
            extra: self.extra,
        })
    }
}

impl<'de> Deserialize<'de> for ChatComponent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct ChatComponentVisitor;

        impl<'de> serde::de::Visitor<'de> for ChatComponentVisitor {
            type Value = ChatComponent;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a Minecraft JSON chat string, array, or object")
            }

            fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
                Ok(ChatComponent::text(v))
            }

            fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
                Ok(ChatComponent::text(v))
            }

            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::SeqAccess<'de>,
            {
                let Some(mut root) = seq.next_element::<ChatComponent>()? else {
                    return Ok(ChatComponent::text(""));
                };
                while let Some(child) = seq.next_element::<ChatComponent>()? {
                    root.extra.push(child);
                }
                Ok(root)
            }

            fn visit_map<A>(self, map: A) -> Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let obj = ChatComponentObject::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )?;
                obj.into_component()
            }
        }

        deserializer.deserialize_any(ChatComponentVisitor)
    }
}

/// Maximum recursion depth when inspecting/rewriting JSON values inside hover events.
const MAX_CHAT_JSON_DEPTH: usize = 128;

/// Returns `true` if `url` is a safe `http://` or `https://` URI accepted by Minecraft 1.21.5+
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

/// Returns `true` if `s` is a valid Minecraft resource location (`[namespace:]path`).
fn is_valid_resource_id(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if let Some((ns, path)) = s.split_once(':') {
        !ns.is_empty()
            && !path.is_empty()
            && ns.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
            })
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

/// Validates and normalizes a JSON UUID representation (hyphenated/32-hex string or 4-i32 array).
fn normalize_uuid_json(val: &serde_json::Value) -> Option<serde_json::Value> {
    match val {
        serde_json::Value::String(s) => {
            let u = uuid::Uuid::parse_str(s.trim()).ok()?;
            Some(serde_json::Value::String(u.hyphenated().to_string()))
        }
        serde_json::Value::Array(arr) if arr.len() == 4 => {
            let mut ints = Vec::with_capacity(4);
            for item in arr {
                let v = item.as_i64()?;
                let i = i32::try_from(v).ok()?;
                ints.push(serde_json::Value::Number(i.into()));
            }
            Some(serde_json::Value::Array(ints))
        }
        _ => None,
    }
}

/// Clamps a `show_item` hover object's `"count"` field to `1..=99` (`ExtraCodecs.intRange(1, 99)`).
fn clamp_show_item_count(obj: &mut serde_json::Map<String, serde_json::Value>) {
    if let Some(count_val) = obj.get_mut("count") {
        let clamped = if let Some(n) = count_val.as_i64() {
            n.clamp(1, 99)
        } else if let Some(n) = count_val.as_u64() {
            n.clamp(1, 99) as i64
        } else if let Some(f) = count_val.as_f64() {
            if f.is_finite() {
                (f.trunc() as i64).clamp(1, 99)
            } else {
                1
            }
        } else {
            1
        };
        *count_val = serde_json::Value::Number(clamped.into());
    }
}

fn json_value_has_hex_color(val: &serde_json::Value, depth: usize) -> bool {
    if depth > MAX_CHAT_JSON_DEPTH {
        return false;
    }
    match val {
        serde_json::Value::Object(map) => {
            if map
                .get("color")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| s.starts_with('#'))
            {
                return true;
            }
            if let Some(extra) = map.get("extra") {
                if json_value_has_hex_color(extra, depth + 1) {
                    return true;
                }
            }
            if let Some(with) = map.get("with") {
                if json_value_has_hex_color(with, depth + 1) {
                    return true;
                }
            }
            for key in ["hoverEvent", "hover_event"] {
                if let Some(serde_json::Value::Object(he)) = map.get(key) {
                    if he.get("action").and_then(serde_json::Value::as_str) == Some("show_text") {
                        if let Some(v) = he.get("value").or_else(|| he.get("contents")) {
                            if json_value_has_hex_color(v, depth + 1) {
                                return true;
                            }
                        }
                    }
                }
            }
            false
        }
        serde_json::Value::Array(arr) => arr
            .iter()
            .any(|elem| json_value_has_hex_color(elem, depth + 1)),
        _ => false,
    }
}

fn downgrade_hex_colors_in_json_value(val: &mut serde_json::Value, depth: usize) {
    if depth > MAX_CHAT_JSON_DEPTH {
        return;
    }
    match val {
        serde_json::Value::Object(map) => {
            if let Some(color_str) = map
                .get("color")
                .and_then(serde_json::Value::as_str)
                .filter(|s| s.starts_with('#'))
                .map(str::to_owned)
            {
                if let Some(nearest) = ChatColor::nearest_from_hex(&color_str) {
                    map.insert(
                        "color".to_string(),
                        serde_json::Value::String(nearest.json_name().to_string()),
                    );
                } else {
                    map.remove("color");
                }
            }
            if let Some(extra) = map.get_mut("extra") {
                downgrade_hex_colors_in_json_value(extra, depth + 1);
            }
            if let Some(with) = map.get_mut("with") {
                downgrade_hex_colors_in_json_value(with, depth + 1);
            }
            for key in ["hoverEvent", "hover_event"] {
                if let Some(serde_json::Value::Object(he)) = map.get_mut(key) {
                    if he.get("action").and_then(serde_json::Value::as_str) == Some("show_text") {
                        if let Some(v) = he.get_mut("value") {
                            downgrade_hex_colors_in_json_value(v, depth + 1);
                        }
                        if let Some(c) = he.get_mut("contents") {
                            downgrade_hex_colors_in_json_value(c, depth + 1);
                        }
                    }
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for elem in arr {
                downgrade_hex_colors_in_json_value(elem, depth + 1);
            }
        }
        _ => {}
    }
}

fn json_value_has_1_16_hover_rewrite(val: &serde_json::Value, protocol: i32, depth: usize) -> bool {
    if depth > MAX_CHAT_JSON_DEPTH {
        return false;
    }
    match val {
        serde_json::Value::Object(map) => {
            for key in ["hoverEvent", "hover_event"] {
                if let Some(serde_json::Value::Object(he)) = map.get(key) {
                    match he.get("action").and_then(serde_json::Value::as_str) {
                        Some("show_item" | "show_entity") => return true,
                        Some("show_achievement") if protocol >= 765 => return true,
                        Some("show_text") => {
                            if let Some(v) = he.get("value").or_else(|| he.get("contents")) {
                                if json_value_has_1_16_hover_rewrite(v, protocol, depth + 1) {
                                    return true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(extra) = map.get("extra") {
                if json_value_has_1_16_hover_rewrite(extra, protocol, depth + 1) {
                    return true;
                }
            }
            if let Some(with) = map.get("with") {
                if json_value_has_1_16_hover_rewrite(with, protocol, depth + 1) {
                    return true;
                }
            }
            false
        }
        serde_json::Value::Array(arr) => arr
            .iter()
            .any(|elem| json_value_has_1_16_hover_rewrite(elem, protocol, depth + 1)),
        _ => false,
    }
}

/// Converts a [`ChatComponent`] into a `serde_json::Value` conforming to `1.16–1.21.4` (`735..770`),
/// emitting structured `show_item`/`show_entity` payloads under `"contents"` rather than `"value"`,
/// dropping `show_achievement` on `>= 765`, stripping `"components"` on `< 766` and `"tag"` on `>= 766`,
/// and clamping `show_item.count` to `1..=99` on `>= 766`.
fn component_to_1_16_to_1_21_4_json_value(
    comp: &ChatComponent,
    protocol: i32,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();

    if let Some(ref text) = comp.text {
        map.insert("text".to_string(), serde_json::Value::String(text.clone()));
    } else if let Some(ref translate) = comp.translate {
        map.insert(
            "translate".to_string(),
            serde_json::Value::String(translate.clone()),
        );
    } else {
        map.insert("text".to_string(), serde_json::Value::String(String::new()));
    }

    if !comp.with.is_empty() {
        let with_vals = comp
            .with
            .iter()
            .map(|c| component_to_1_16_to_1_21_4_json_value(c, protocol))
            .collect();
        map.insert("with".to_string(), serde_json::Value::Array(with_vals));
    }

    if let Some(color) = comp.effective_color_str() {
        map.insert(
            "color".to_string(),
            serde_json::Value::String(color.to_string()),
        );
    }
    if let Some(bold) = comp.bold {
        map.insert("bold".to_string(), serde_json::Value::Bool(bold));
    }
    if let Some(italic) = comp.italic {
        map.insert("italic".to_string(), serde_json::Value::Bool(italic));
    }
    if let Some(underlined) = comp.underlined {
        map.insert(
            "underlined".to_string(),
            serde_json::Value::Bool(underlined),
        );
    }
    if let Some(strikethrough) = comp.strikethrough {
        map.insert(
            "strikethrough".to_string(),
            serde_json::Value::Bool(strikethrough),
        );
    }
    if let Some(obfuscated) = comp.obfuscated {
        map.insert(
            "obfuscated".to_string(),
            serde_json::Value::Bool(obfuscated),
        );
    }
    if let Some(ref insertion) = comp.insertion {
        map.insert(
            "insertion".to_string(),
            serde_json::Value::String(insertion.clone()),
        );
    }

    if let Some(ref click) = comp.click_event {
        if let Ok(ce) = serde_json::to_value(click) {
            map.insert("clickEvent".to_string(), ce);
        }
    }

    if let Some(ref hover) = comp.hover_event {
        if let Some(he) = hover_event_to_1_16_to_1_21_4_json(hover, protocol) {
            map.insert("hoverEvent".to_string(), he);
        }
    }

    if !comp.extra.is_empty() {
        let extra_vals = comp
            .extra
            .iter()
            .map(|c| component_to_1_16_to_1_21_4_json_value(c, protocol))
            .collect();
        map.insert("extra".to_string(), serde_json::Value::Array(extra_vals));
    }

    serde_json::Value::Object(map)
}

fn hover_event_to_1_16_to_1_21_4_json(
    hover: &HoverEvent,
    protocol: i32,
) -> Option<serde_json::Value> {
    let strict = protocol >= 765;
    let components_era = protocol >= 766;
    match hover.action {
        HoverAction::ShowAchievement => {
            if strict {
                None
            } else {
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_achievement".to_string()),
                );
                he.insert("value".to_string(), hover.value.clone());
                Some(serde_json::Value::Object(he))
            }
        }
        HoverAction::ShowText => {
            let val = match &hover.value {
                serde_json::Value::String(s) => serde_json::Value::String(s.clone()),
                other => {
                    if let Ok(inner) = serde_json::from_value::<ChatComponent>(other.clone()) {
                        component_to_1_16_to_1_21_4_json_value(&inner, protocol)
                    } else {
                        other.clone()
                    }
                }
            };
            let mut he = serde_json::Map::new();
            he.insert(
                "action".to_string(),
                serde_json::Value::String("show_text".to_string()),
            );
            he.insert("contents".to_string(), val);
            Some(serde_json::Value::Object(he))
        }
        HoverAction::ShowItem => match &hover.value {
            serde_json::Value::Object(obj) => {
                let id = obj.get("id").and_then(serde_json::Value::as_str)?;
                if !is_valid_resource_id(id) {
                    return None;
                }
                let mut contents = serde_json::Map::new();
                contents.insert("id".to_string(), serde_json::Value::String(id.to_string()));
                if let Some(count) = obj.get("count") {
                    if components_era {
                        contents.insert("count".to_string(), count.clone());
                        clamp_show_item_count(&mut contents);
                    } else if let Some(n) = count
                        .as_i64()
                        .or_else(|| count.as_u64().map(|u| u.min(i64::MAX as u64) as i64))
                    {
                        if let Ok(c) = i32::try_from(n) {
                            if c > 0 {
                                contents.insert("count".to_string(), serde_json::Value::Number(c.into()));
                            }
                        }
                    }
                }
                if components_era {
                    if let Some(components) = obj.get("components") {
                        if components.is_object() {
                            contents.insert("components".to_string(), components.clone());
                        }
                    }
                } else if let Some(tag_str) = obj.get("tag").and_then(serde_json::Value::as_str) {
                    contents.insert(
                        "tag".to_string(),
                        serde_json::Value::String(tag_str.to_string()),
                    );
                }
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_item".to_string()),
                );
                he.insert("contents".to_string(), serde_json::Value::Object(contents));
                Some(serde_json::Value::Object(he))
            }
            serde_json::Value::String(s) => {
                if is_valid_resource_id(s) {
                    let mut contents = serde_json::Map::new();
                    contents.insert("id".to_string(), serde_json::Value::String(s.clone()));
                    let mut he = serde_json::Map::new();
                    he.insert(
                        "action".to_string(),
                        serde_json::Value::String("show_item".to_string()),
                    );
                    he.insert("contents".to_string(), serde_json::Value::Object(contents));
                    Some(serde_json::Value::Object(he))
                } else if !strict {
                    let mut he = serde_json::Map::new();
                    he.insert(
                        "action".to_string(),
                        serde_json::Value::String("show_item".to_string()),
                    );
                    he.insert("value".to_string(), serde_json::Value::String(s.clone()));
                    Some(serde_json::Value::Object(he))
                } else {
                    None
                }
            }
            _ => None,
        },
        HoverAction::ShowEntity => match &hover.value {
            serde_json::Value::Object(obj) => {
                // Accept both pre-1.21.5 (`type` + `id`) and 1.21.5+ (`id` + `uuid`) JSON shapes.
                let (entity_type, uuid_val) = if let (Some(ty), Some(id_val)) = (
                    obj.get("type").and_then(serde_json::Value::as_str),
                    obj.get("id"),
                ) {
                    (ty, normalize_uuid_json(id_val)?)
                } else if let (Some(ty), Some(u_val)) = (
                    obj.get("id").and_then(serde_json::Value::as_str),
                    obj.get("uuid"),
                ) {
                    (ty, normalize_uuid_json(u_val)?)
                } else {
                    return None;
                };
                if !is_valid_resource_id(entity_type) {
                    return None;
                }
                let mut contents = serde_json::Map::new();
                contents.insert(
                    "type".to_string(),
                    serde_json::Value::String(entity_type.to_string()),
                );
                contents.insert("id".to_string(), uuid_val);
                if let Some(name_val) = obj.get("name") {
                    match name_val {
                        serde_json::Value::String(s) => {
                            contents
                                .insert("name".to_string(), serde_json::Value::String(s.clone()));
                        }
                        other => {
                            if let Ok(inner) = serde_json::from_value::<ChatComponent>(other.clone())
                            {
                                contents.insert(
                                    "name".to_string(),
                                    component_to_1_16_to_1_21_4_json_value(&inner, protocol),
                                );
                            }
                        }
                    }
                }
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_entity".to_string()),
                );
                he.insert("contents".to_string(), serde_json::Value::Object(contents));
                Some(serde_json::Value::Object(he))
            }
            serde_json::Value::String(s) if !strict => {
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_entity".to_string()),
                );
                he.insert("value".to_string(), serde_json::Value::String(s.clone()));
                Some(serde_json::Value::Object(he))
            }
            _ => None,
        },
    }
}

/// Strips control characters and legacy `§` formatting characters disallowed by 1.21.5+ command codecs.
fn sanitize_command_str(cmd: &str) -> String {
    cmd.chars()
        .filter(|&c| !c.is_control() && c != '§')
        .collect()
}

/// Converts a [`ChatComponent`] into a `serde_json::Value` conforming to the `1.21.5+` (`>= 770`)
/// JSON Text Component schema (`click_event`, `hover_event`, typed event fields).
fn component_to_1_21_5_json_value(comp: &ChatComponent) -> serde_json::Value {
    let mut map = serde_json::Map::new();

    if let Some(ref text) = comp.text {
        map.insert("text".to_string(), serde_json::Value::String(text.clone()));
    } else if let Some(ref translate) = comp.translate {
        map.insert(
            "translate".to_string(),
            serde_json::Value::String(translate.clone()),
        );
    } else {
        map.insert("text".to_string(), serde_json::Value::String(String::new()));
    }

    if !comp.with.is_empty() {
        let with_vals = comp
            .with
            .iter()
            .map(component_to_1_21_5_json_value)
            .collect();
        map.insert("with".to_string(), serde_json::Value::Array(with_vals));
    }

    if let Some(color) = comp.effective_color_str() {
        map.insert(
            "color".to_string(),
            serde_json::Value::String(color.to_string()),
        );
    }
    if let Some(bold) = comp.bold {
        map.insert("bold".to_string(), serde_json::Value::Bool(bold));
    }
    if let Some(italic) = comp.italic {
        map.insert("italic".to_string(), serde_json::Value::Bool(italic));
    }
    if let Some(underlined) = comp.underlined {
        map.insert(
            "underlined".to_string(),
            serde_json::Value::Bool(underlined),
        );
    }
    if let Some(strikethrough) = comp.strikethrough {
        map.insert(
            "strikethrough".to_string(),
            serde_json::Value::Bool(strikethrough),
        );
    }
    if let Some(obfuscated) = comp.obfuscated {
        map.insert(
            "obfuscated".to_string(),
            serde_json::Value::Bool(obfuscated),
        );
    }
    if let Some(ref insertion) = comp.insertion {
        map.insert(
            "insertion".to_string(),
            serde_json::Value::String(insertion.clone()),
        );
    }

    if let Some(ref click) = comp.click_event {
        if let Some(ce) = click_event_to_1_21_5_json(click) {
            map.insert("click_event".to_string(), ce);
        }
    }

    if let Some(ref hover) = comp.hover_event {
        if let Some(he) = hover_event_to_1_21_5_json(hover) {
            map.insert("hover_event".to_string(), he);
        }
    }

    if !comp.extra.is_empty() {
        let extra_vals = comp
            .extra
            .iter()
            .map(component_to_1_21_5_json_value)
            .collect();
        map.insert("extra".to_string(), serde_json::Value::Array(extra_vals));
    }

    serde_json::Value::Object(map)
}

fn click_event_to_1_21_5_json(click: &ClickEvent) -> Option<serde_json::Value> {
    let mut ce = serde_json::Map::new();
    match click.action {
        ClickAction::OpenUrl => {
            if !is_valid_http_url(&click.value) {
                return None;
            }
            ce.insert(
                "action".to_string(),
                serde_json::Value::String("open_url".to_string()),
            );
            ce.insert(
                "url".to_string(),
                serde_json::Value::String(click.value.clone()),
            );
        }
        ClickAction::RunCommand => {
            ce.insert(
                "action".to_string(),
                serde_json::Value::String("run_command".to_string()),
            );
            ce.insert(
                "command".to_string(),
                serde_json::Value::String(sanitize_command_str(&click.value)),
            );
        }
        ClickAction::SuggestCommand => {
            ce.insert(
                "action".to_string(),
                serde_json::Value::String("suggest_command".to_string()),
            );
            ce.insert(
                "command".to_string(),
                serde_json::Value::String(sanitize_command_str(&click.value)),
            );
        }
        ClickAction::ChangePage => {
            let page = click.value.trim().parse::<i32>().unwrap_or(1).max(1);
            ce.insert(
                "action".to_string(),
                serde_json::Value::String("change_page".to_string()),
            );
            ce.insert("page".to_string(), serde_json::Value::Number(page.into()));
        }
        ClickAction::CopyToClipboard => {
            ce.insert(
                "action".to_string(),
                serde_json::Value::String("copy_to_clipboard".to_string()),
            );
            ce.insert(
                "value".to_string(),
                serde_json::Value::String(click.value.clone()),
            );
        }
    }
    Some(serde_json::Value::Object(ce))
}

fn hover_event_to_1_21_5_json(hover: &HoverEvent) -> Option<serde_json::Value> {
    match hover.action {
        HoverAction::ShowText => {
            let val = match &hover.value {
                serde_json::Value::String(s) => serde_json::Value::String(s.clone()),
                other => {
                    if let Ok(inner) = serde_json::from_value::<ChatComponent>(other.clone()) {
                        component_to_1_21_5_json_value(&inner)
                    } else {
                        serde_json::Value::String(other.to_string())
                    }
                }
            };
            let mut he = serde_json::Map::new();
            he.insert(
                "action".to_string(),
                serde_json::Value::String("show_text".to_string()),
            );
            he.insert("value".to_string(), val);
            Some(serde_json::Value::Object(he))
        }
        HoverAction::ShowItem => match &hover.value {
            serde_json::Value::Object(obj) => {
                let id = obj.get("id").and_then(serde_json::Value::as_str)?;
                if !is_valid_resource_id(id) {
                    return None;
                }
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_item".to_string()),
                );
                he.insert("id".to_string(), serde_json::Value::String(id.to_string()));
                if let Some(count) = obj.get("count") {
                    he.insert("count".to_string(), count.clone());
                    clamp_show_item_count(&mut he);
                }
                if let Some(components) = obj.get("components") {
                    if components.is_object() {
                        he.insert("components".to_string(), components.clone());
                    }
                }
                Some(serde_json::Value::Object(he))
            }
            serde_json::Value::String(s) if is_valid_resource_id(s) => {
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_item".to_string()),
                );
                he.insert("id".to_string(), serde_json::Value::String(s.clone()));
                Some(serde_json::Value::Object(he))
            }
            _ => None,
        },
        HoverAction::ShowEntity => match &hover.value {
            serde_json::Value::Object(obj) => {
                // Accept both pre-1.21.5 (`type` + `id`) and 1.21.5+ (`id` + `uuid`) JSON shapes.
                let (entity_type, uuid_val) = if let (Some(ty), Some(id_val)) = (
                    obj.get("type").and_then(serde_json::Value::as_str),
                    obj.get("id"),
                ) {
                    (ty, normalize_uuid_json(id_val)?)
                } else if let (Some(ty), Some(u_val)) = (
                    obj.get("id").and_then(serde_json::Value::as_str),
                    obj.get("uuid"),
                ) {
                    (ty, normalize_uuid_json(u_val)?)
                } else {
                    return None;
                };
                if !is_valid_resource_id(entity_type) {
                    return None;
                }
                let mut he = serde_json::Map::new();
                he.insert(
                    "action".to_string(),
                    serde_json::Value::String("show_entity".to_string()),
                );
                he.insert(
                    "id".to_string(),
                    serde_json::Value::String(entity_type.to_string()),
                );
                he.insert("uuid".to_string(), uuid_val);
                if let Some(name_val) = obj.get("name") {
                    match name_val {
                        serde_json::Value::String(s) => {
                            he.insert("name".to_string(), serde_json::Value::String(s.clone()));
                        }
                        other => {
                            if let Ok(inner) = serde_json::from_value::<ChatComponent>(other.clone())
                            {
                                he.insert(
                                    "name".to_string(),
                                    component_to_1_21_5_json_value(&inner),
                                );
                            }
                        }
                    }
                }
                Some(serde_json::Value::Object(he))
            }
            _ => None,
        },
        // `show_achievement` was removed in 1.12 and is rejected by 1.21.5+ codecs.
        HoverAction::ShowAchievement => None,
    }
}

impl ChatComponent {
    /// Creates a literal text [`ChatComponent`].
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Default::default()
        }
    }

    /// Creates a translatable [`ChatComponent`] with substitution arguments.
    pub fn translate(key: impl Into<String>, with: Vec<ChatComponent>) -> Self {
        Self {
            translate: Some(key.into()),
            with,
            ..Default::default()
        }
    }

    /// Sets the component named legacy color (clears any custom RGB `hex_color`).
    pub fn color(mut self, color: ChatColor) -> Self {
        self.color = Some(color);
        self.hex_color = None;
        self
    }

    /// Sets an optional `1.16+` 24-bit RGB hex color (`"#RRGGBB"` or `"RRGGBB"`).
    /// Invalid hex strings are ignored.
    pub fn with_hex_color(mut self, hex: impl Into<String>) -> Self {
        let s = hex.into();
        if let Some(norm) = normalize_hex_color(&s) {
            self.hex_color = Some(norm);
            self.color = None;
        }
        self
    }

    /// Alias for [`Self::with_hex_color`] for builder consistency.
    pub fn hex_color(self, hex: impl Into<String>) -> Self {
        self.with_hex_color(hex)
    }

    /// Returns the effective Minecraft color string (`"#rrggbb"` or named legacy color).
    pub fn effective_color_str(&self) -> Option<&str> {
        if let Some(ref hex) = self.hex_color {
            Some(hex.as_str())
        } else {
            self.color.map(ChatColor::json_name)
        }
    }

    /// Sets whether the component text is bold.
    pub fn bold(mut self, bold: bool) -> Self {
        self.bold = Some(bold);
        self
    }

    /// Sets whether the component text is italic.
    pub fn italic(mut self, italic: bool) -> Self {
        self.italic = Some(italic);
        self
    }

    /// Sets whether the component text is underlined.
    pub fn underlined(mut self, underlined: bool) -> Self {
        self.underlined = Some(underlined);
        self
    }

    /// Sets whether the component text has strikethrough.
    pub fn strikethrough(mut self, strikethrough: bool) -> Self {
        self.strikethrough = Some(strikethrough);
        self
    }

    /// Sets whether the component text is obfuscated (`§k`).
    pub fn obfuscated(mut self, obfuscated: bool) -> Self {
        self.obfuscated = Some(obfuscated);
        self
    }

    /// Sets the shift-click insertion text.
    pub fn insertion(mut self, insertion: impl Into<String>) -> Self {
        self.insertion = Some(insertion.into());
        self
    }

    /// Attaches a [`ClickEvent`] to this component.
    pub fn click_event(mut self, event: ClickEvent) -> Self {
        self.click_event = Some(event);
        self
    }

    /// Attaches a [`HoverEvent`] to this component.
    pub fn hover_event(mut self, event: HoverEvent) -> Self {
        self.hover_event = Some(event);
        self
    }

    /// Appends a child component to `extra`.
    pub fn extra(mut self, component: ChatComponent) -> Self {
        self.extra.push(component);
        self
    }

    /// Appends multiple child components to `extra`.
    pub fn extras(mut self, components: impl IntoIterator<Item = ChatComponent>) -> Self {
        self.extra.extend(components);
        self
    }

    /// Parses a legacy `§`-formatted string into a structured [`ChatComponent`].
    ///
    /// Follows Minecraft legacy formatting semantics: color codes reset active
    /// formatting flags, `§r` resets both color and formatting flags, and
    /// Spigot/BungeeCord `§x§R§R§G§G§B§B` hex sequences are supported.
    pub fn from_legacy_str(input: &str) -> Self {
        parse_legacy_str(input, false, false)
    }

    /// Parses a legacy `§`-formatted string identically to [`Self::from_legacy_str`],
    /// explicitly setting `italic: Some(false)` on the root and every segment that is not
    /// explicitly styled with `§o`.
    ///
    /// Use this for item custom names and lore so `1.13`–`26.4+` clients do not inherit
    /// vanilla's default italic styling.
    pub fn from_legacy_str_no_italic(s: &str) -> Self {
        parse_legacy_str(s, true, false)
    }

    /// Parses a legacy `§`-formatted string for item `custom_name` or `lore`:
    /// sets `italic: Some(false)` on every non-`§o` segment AND sets explicit
    /// `color: Some(ChatColor::White)` when `default_white` is true and no color is active
    /// (including after `§r`), preventing Minecraft `1.14–26.4+` lore from inheriting
    /// vanilla's default `dark_purple` italic style.
    pub fn from_legacy_item_str(input: &str, default_white: bool) -> Self {
        parse_legacy_str(input, true, default_white)
    }

    /// Returns a cloned component tree where all `1.16+` RGB `hex_color` values are
    /// downgraded to their nearest legacy 16-color [`ChatColor`] for pre-1.16 (`< 735`) clients,
    /// including inside `HoverAction::ShowText` component values.
    pub fn with_downgraded_hex_colors(&self) -> Self {
        let mut cloned = self.clone();
        if let Some(ref hex) = cloned.hex_color.take() {
            cloned.color = ChatColor::nearest_from_hex(hex).or(cloned.color);
        }
        if let Some(ref mut he) = cloned.hover_event {
            if he.action == HoverAction::ShowText {
                downgrade_hex_colors_in_json_value(&mut he.value, 0);
            }
        }
        cloned.with = cloned
            .with
            .iter()
            .map(Self::with_downgraded_hex_colors)
            .collect();
        cloned.extra = cloned
            .extra
            .iter()
            .map(Self::with_downgraded_hex_colors)
            .collect();
        cloned
    }

    /// Serializes this component to a JSON chat string compatible with pre-1.16 (`< 735`) clients,
    /// automatically downgrading any 24-bit RGB `hex_color` to the nearest legacy 16-color name.
    pub fn to_json_string_legacy(&self) -> String {
        if self.has_any_hex_color() {
            self.with_downgraded_hex_colors().to_json_string()
        } else {
            self.to_json_string()
        }
    }

    fn has_any_hex_color(&self) -> bool {
        self.hex_color.is_some()
            || self.hover_event.as_ref().is_some_and(|he| {
                he.action == HoverAction::ShowText && json_value_has_hex_color(&he.value, 0)
            })
            || self.with.iter().any(Self::has_any_hex_color)
            || self.extra.iter().any(Self::has_any_hex_color)
    }

    fn needs_1_16_hover_rewrite(&self, protocol: i32) -> bool {
        let hover_needs = match self.hover_event.as_ref() {
            Some(he) => match he.action {
                HoverAction::ShowItem | HoverAction::ShowEntity => true,
                HoverAction::ShowAchievement => protocol >= 765,
                HoverAction::ShowText => {
                    json_value_has_1_16_hover_rewrite(&he.value, protocol, 0)
                }
            },
            None => false,
        };
        hover_needs
            || self
                .with
                .iter()
                .any(|c| c.needs_1_16_hover_rewrite(protocol))
            || self
                .extra
                .iter()
                .any(|c| c.needs_1_16_hover_rewrite(protocol))
    }

    /// Recursively flattens this component and its `extra` children into plain text.
    pub fn to_plain_text(&self) -> String {
        let mut out = String::new();
        self.append_plain_text(&mut out);
        out
    }

    fn append_plain_text(&self, out: &mut String) {
        if let Some(ref text) = self.text {
            out.push_str(text);
        } else if let Some(ref translate) = self.translate {
            out.push_str(translate);
        }
        for child in &self.extra {
            child.append_plain_text(out);
        }
    }

    /// Serializes this component to a legacy/pre-1.21.5 JSON chat string.
    pub fn to_json_string(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| r#"{"text":""}"#.to_string())
    }

    /// Serializes this component to a JSON chat string tailored to `protocol`.
    ///
    /// - For `protocol < 735` (`1.8.9`–`1.15.2`): delegates to [`Self::to_json_string_legacy`],
    ///   downgrading `#rrggbb` RGB colors (including inside `show_text` hover values).
    /// - For `735..770` (`1.16`–`1.21.4`): emits structured `show_item`/`show_entity` hover
    ///   payloads under `"contents"`, drops removed `show_achievement` hover events on `>= 765`,
    ///   strips `"components"` on `< 766` and `"tag"` on `>= 766`, and clamps `show_item`
    ///   `"count"` to `1..=99` on `>= 766`.
    /// - For `protocol >= 770` (`1.21.5+`, used by `LoginDisconnect` and `StatusResponse`):
    ///   emits snake_case `click_event` / `hover_event` with validated/sanitized typed fields,
    ///   clamps `show_item` `"count"` to `1..=99`, and omits legacy `show_achievement`.
    pub fn to_json_string_for_protocol(&self, protocol: i32) -> String {
        if protocol < 735 {
            self.to_json_string_legacy()
        } else if protocol < 770 {
            if self.needs_1_16_hover_rewrite(protocol) {
                let val = component_to_1_16_to_1_21_4_json_value(self, protocol);
                serde_json::to_string(&val).unwrap_or_else(|_| r#"{"text":""}"#.to_string())
            } else {
                self.to_json_string()
            }
        } else {
            let val = component_to_1_21_5_json_value(self);
            serde_json::to_string(&val).unwrap_or_else(|_| r#"{"text":""}"#.to_string())
        }
    }

    /// Deserializes a JSON chat string into a [`ChatComponent`].
    pub fn from_json_str(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }
}

#[derive(Default)]
struct LegacyStyle {
    color: Option<ChatColor>,
    hex_color: Option<String>,
    bold: bool,
    italic: bool,
    underlined: bool,
    strikethrough: bool,
    obfuscated: bool,
}

fn parse_legacy_str(input: &str, default_no_italic: bool, default_white: bool) -> ChatComponent {
    if !input.contains('§') {
        let mut comp = ChatComponent::text(input);
        if default_no_italic {
            comp.italic = Some(false);
        }
        if default_white {
            comp.color = Some(ChatColor::White);
        }
        return comp;
    }

    let mut root = ChatComponent::text("");
    if default_no_italic {
        root.italic = Some(false);
    }
    let mut style = LegacyStyle::default();
    let mut buf = String::new();
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '§' {
            if let Some(&code) = chars.peek() {
                if let Some(color) = ChatColor::from_code(code) {
                    chars.next();
                    flush_legacy_segment(
                        &mut root,
                        &mut buf,
                        &style,
                        default_no_italic,
                        default_white,
                    );
                    style = LegacyStyle {
                        color: Some(color),
                        ..Default::default()
                    };
                    continue;
                }
                match code.to_ascii_lowercase() {
                    'x' => {
                        // Try Spigot/BungeeCord RGB sequence: §x§R§R§G§G§B§B
                        let mut look = chars.clone();
                        look.next(); // consume 'x'
                        let mut hex = String::with_capacity(7);
                        hex.push('#');
                        let mut matched = true;
                        for _ in 0..6 {
                            match (look.next(), look.next()) {
                                (Some('§'), Some(h)) if h.is_ascii_hexdigit() => {
                                    hex.push(h.to_ascii_lowercase());
                                }
                                _ => {
                                    matched = false;
                                    break;
                                }
                            }
                        }
                        if matched {
                            chars = look;
                            flush_legacy_segment(
                                &mut root,
                                &mut buf,
                                &style,
                                default_no_italic,
                                default_white,
                            );
                            style = LegacyStyle {
                                hex_color: Some(hex),
                                ..Default::default()
                            };
                            continue;
                        }
                    }
                    'k' => {
                        chars.next();
                        flush_legacy_segment(
                            &mut root,
                            &mut buf,
                            &style,
                            default_no_italic,
                            default_white,
                        );
                        style.obfuscated = true;
                        continue;
                    }
                    'l' => {
                        chars.next();
                        flush_legacy_segment(
                            &mut root,
                            &mut buf,
                            &style,
                            default_no_italic,
                            default_white,
                        );
                        style.bold = true;
                        continue;
                    }
                    'm' => {
                        chars.next();
                        flush_legacy_segment(
                            &mut root,
                            &mut buf,
                            &style,
                            default_no_italic,
                            default_white,
                        );
                        style.strikethrough = true;
                        continue;
                    }
                    'n' => {
                        chars.next();
                        flush_legacy_segment(
                            &mut root,
                            &mut buf,
                            &style,
                            default_no_italic,
                            default_white,
                        );
                        style.underlined = true;
                        continue;
                    }
                    'o' => {
                        chars.next();
                        flush_legacy_segment(
                            &mut root,
                            &mut buf,
                            &style,
                            default_no_italic,
                            default_white,
                        );
                        style.italic = true;
                        continue;
                    }
                    'r' => {
                        chars.next();
                        flush_legacy_segment(
                            &mut root,
                            &mut buf,
                            &style,
                            default_no_italic,
                            default_white,
                        );
                        style = LegacyStyle::default();
                        continue;
                    }
                    _ => {}
                }
            }
        }
        buf.push(c);
    }

    flush_legacy_segment(
        &mut root,
        &mut buf,
        &style,
        default_no_italic,
        default_white,
    );

    if root.extra.len() == 1 {
        root.extra.pop().unwrap()
    } else {
        root
    }
}

fn flush_legacy_segment(
    root: &mut ChatComponent,
    buf: &mut String,
    style: &LegacyStyle,
    default_no_italic: bool,
    default_white: bool,
) {
    if buf.is_empty() {
        return;
    }
    let mut comp = ChatComponent::text(std::mem::take(buf));
    if let Some(ref hex) = style.hex_color {
        comp.hex_color = Some(hex.clone());
    } else if let Some(color) = style.color {
        comp.color = Some(color);
    } else if default_white {
        comp.color = Some(ChatColor::White);
    }
    if style.bold {
        comp.bold = Some(true);
    }
    if style.italic {
        comp.italic = Some(true);
    } else if default_no_italic {
        comp.italic = Some(false);
    }
    if style.underlined {
        comp.underlined = Some(true);
    }
    if style.strikethrough {
        comp.strikethrough = Some(true);
    }
    if style.obfuscated {
        comp.obfuscated = Some(true);
    }
    root.extra.push(comp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_color_codes() {
        assert_eq!(ChatColor::from_code('a'), Some(ChatColor::Green));
        assert_eq!(ChatColor::from_code('A'), Some(ChatColor::Green));
        assert_eq!(ChatColor::DarkAqua.code_char(), '3');
        assert_eq!(ChatColor::DarkAqua.json_name(), "dark_aqua");
        assert_eq!(ChatColor::from_json_name("dark_aqua"), Some(ChatColor::DarkAqua));
        assert_eq!(ChatColor::from_code('z'), None);
        assert_eq!(ChatColor::nearest_from_hex("#FFAA00"), Some(ChatColor::Gold));
    }

    #[test]
    fn chat_component_builder_and_json() {
        let comp = ChatComponent::text("Click ")
            .color(ChatColor::Gold)
            .extra(
                ChatComponent::text("here")
                    .color(ChatColor::Green)
                    .bold(true)
                    .underlined(true)
                    .click_event(ClickEvent::run_command("/help"))
                    .hover_event(HoverEvent::show_text(ChatComponent::text("Run /help"))),
            );

        let json = comp.to_json_string();
        assert!(json.contains(r#""color":"gold""#));
        assert!(json.contains(r#""clickEvent""#));
        assert!(json.contains(r#""hoverEvent""#));
        assert!(!json.contains("strikethrough"));

        let parsed = ChatComponent::from_json_str(&json).unwrap();
        assert_eq!(parsed, comp);
        assert_eq!(parsed.to_plain_text(), "Click here");
    }

    #[test]
    fn legacy_parser() {
        let comp = ChatComponent::from_legacy_str("§a§lHello §cWorld§r!");
        assert_eq!(comp.to_plain_text(), "Hello World!");
        assert_eq!(comp.extra.len(), 3);
        assert_eq!(comp.extra[0].color, Some(ChatColor::Green));
        assert_eq!(comp.extra[0].bold, Some(true));
        // Color code resets bold
        assert_eq!(comp.extra[1].color, Some(ChatColor::Red));
        assert_eq!(comp.extra[1].bold, None);
        // §r resets color
        assert_eq!(comp.extra[2].color, None);
        assert_eq!(comp.extra[2].text.as_deref(), Some("!"));
    }

    #[test]
    fn legacy_parser_no_italic() {
        let plain = ChatComponent::from_legacy_str_no_italic("Diamond Sword");
        assert_eq!(plain.text.as_deref(), Some("Diamond Sword"));
        assert_eq!(plain.italic, Some(false));

        let single = ChatComponent::from_legacy_str_no_italic("§bEmerald");
        assert_eq!(single.text.as_deref(), Some("Emerald"));
        assert_eq!(single.color, Some(ChatColor::Aqua));
        assert_eq!(single.italic, Some(false));

        let explicit_italic = ChatComponent::from_legacy_str_no_italic("§b§oEnchanted");
        assert_eq!(explicit_italic.color, Some(ChatColor::Aqua));
        assert_eq!(explicit_italic.italic, Some(true));

        let multi = ChatComponent::from_legacy_str_no_italic("§aHello §oItalic §cReset");
        assert_eq!(multi.italic, Some(false));
        assert_eq!(multi.extra.len(), 3);
        assert_eq!(multi.extra[0].italic, Some(false));
        assert_eq!(multi.extra[1].italic, Some(true));
        assert_eq!(multi.extra[2].italic, Some(false));
        assert_eq!(multi.extra[2].color, Some(ChatColor::Red));
    }

    #[test]
    fn hex_color_round_trip_and_legacy_hex() {
        let comp = ChatComponent::text("Sunset").with_hex_color("#FF5500");
        assert_eq!(comp.color, None);
        assert_eq!(comp.hex_color.as_deref(), Some("#ff5500"));
        let json = comp.to_json_string();
        assert_eq!(json, r##"{"text":"Sunset","color":"#ff5500"}"##);
        let parsed = ChatComponent::from_json_str(&json).unwrap();
        assert_eq!(parsed, comp);

        let from_legacy = ChatComponent::from_legacy_str("§x§f§f§5§5§0§0Sunset");
        assert_eq!(from_legacy.hex_color.as_deref(), Some("#ff5500"));
        assert_eq!(from_legacy.to_plain_text(), "Sunset");
    }

    #[test]
    fn protocol_aware_json_1_21_5_events() {
        // Legacy protocol (< 770) delegates to to_json_string()
        let url_comp = ChatComponent::text("Docs")
            .click_event(ClickEvent::open_url("https://example.com"))
            .hover_event(HoverEvent::show_text(
                ChatComponent::text("Hover").color(ChatColor::Aqua),
            ));
        assert_eq!(
            url_comp.to_json_string_for_protocol(769),
            url_comp.to_json_string()
        );
        assert!(url_comp
            .to_json_string_for_protocol(769)
            .contains(r#""clickEvent""#));

        // 1.21.5+ (>= 770): snake_case events + typed keys
        let modern_url = url_comp.to_json_string_for_protocol(770);
        let v: serde_json::Value = serde_json::from_str(&modern_url).unwrap();
        assert_eq!(v["click_event"]["action"], "open_url");
        assert_eq!(v["click_event"]["url"], "https://example.com");
        assert!(v.get("clickEvent").is_none());
        assert_eq!(v["hover_event"]["action"], "show_text");
        assert_eq!(v["hover_event"]["value"]["text"], "Hover");
        assert_eq!(v["hover_event"]["value"]["color"], "aqua");
        assert!(v.get("hoverEvent").is_none());

        // Round-trip deserialize of 1.21.5+ JSON
        let reparsed = ChatComponent::from_json_str(&modern_url).unwrap();
        assert_eq!(reparsed.click_event, url_comp.click_event);

        // Invalid URL is stripped in 1.21.5+
        let bad_url = ChatComponent::text("Bad").click_event(ClickEvent::open_url("javascript:alert(1)"));
        let v_bad: serde_json::Value =
            serde_json::from_str(&bad_url.to_json_string_for_protocol(770)).unwrap();
        assert!(v_bad.get("click_event").is_none());

        // run_command / suggest_command sanitize control chars and §
        let cmd_comp = ChatComponent::text("Cmd")
            .click_event(ClickEvent::run_command("/say §ahi\n\x00world"));
        let v_cmd: serde_json::Value =
            serde_json::from_str(&cmd_comp.to_json_string_for_protocol(770)).unwrap();
        assert_eq!(v_cmd["click_event"]["action"], "run_command");
        assert_eq!(v_cmd["click_event"]["command"], "/say ahiworld");

        // change_page emits integer page
        let page_comp = ChatComponent::text("Page").click_event(ClickEvent::change_page("3"));
        let v_page: serde_json::Value =
            serde_json::from_str(&page_comp.to_json_string_for_protocol(770)).unwrap();
        assert_eq!(v_page["click_event"]["action"], "change_page");
        assert_eq!(v_page["click_event"]["page"], 3);

        // copy_to_clipboard emits value
        let copy_comp =
            ChatComponent::text("Copy").click_event(ClickEvent::copy_to_clipboard("test.rustmc.dev"));
        let v_copy: serde_json::Value =
            serde_json::from_str(&copy_comp.to_json_string_for_protocol(770)).unwrap();
        assert_eq!(v_copy["click_event"]["action"], "copy_to_clipboard");
        assert_eq!(v_copy["click_event"]["value"], "test.rustmc.dev");

        // show_achievement is omitted in 1.21.5+
        let ach_comp = ChatComponent::text("Ach")
            .hover_event(HoverEvent::show_achievement("achievement.openInventory"));
        let v_ach: serde_json::Value =
            serde_json::from_str(&ach_comp.to_json_string_for_protocol(770)).unwrap();
        assert!(v_ach.get("hover_event").is_none());
    }

    #[test]
    fn translate_component() {
        let comp = ChatComponent::translate(
            "chat.type.text",
            vec![ChatComponent::text("Notch"), ChatComponent::text("hi")],
        );
        let json = comp.to_json_string();
        assert!(json.contains(r#""translate":"chat.type.text""#));
        assert!(json.contains(r#""with""#));
    }

    #[test]
    fn json_string_array_and_mixed_extra_components() {
        let plain = ChatComponent::from_json_str(r#""Hello""#).unwrap();
        assert_eq!(plain.to_plain_text(), "Hello");

        let arr = ChatComponent::from_json_str(r#"["Hello ",{"text":"world","color":"green"}]"#)
            .unwrap();
        assert_eq!(arr.to_plain_text(), "Hello world");
        assert_eq!(arr.extra.len(), 1);
        assert_eq!(arr.extra[0].color, Some(ChatColor::Green));

        let empty_arr = ChatComponent::from_json_str("[]").unwrap();
        assert_eq!(empty_arr.to_plain_text(), "");
        assert_eq!(empty_arr.text.as_deref(), Some(""));
        assert_eq!(empty_arr.to_json_string(), r#"{"text":""}"#);

        let default_json = ChatComponent::default().to_json_string();
        assert_eq!(default_json, r#"{"text":""}"#);

        let styled_no_text = ChatComponent::default().color(ChatColor::Red);
        assert_eq!(styled_no_text.to_json_string(), r#"{"text":"","color":"red"}"#);

        let mixed = ChatComponent::from_json_str(
            r#"{"text":"Prefix ","extra":["plain",{"text":"!"}]}"#,
        )
        .unwrap();
        assert_eq!(mixed.to_plain_text(), "Prefix plain!");
    }

    #[test]
    fn protocol_47_downgrades_hex_colors_including_show_text_hover() {
        let comp = ChatComponent::text("Sunset")
            .with_hex_color("#FFAA00")
            .hover_event(HoverEvent::show_text(
                ChatComponent::text("Tooltip")
                    .with_hex_color("#55FF55")
                    .extra(ChatComponent::text(" nested").with_hex_color("#FF5555")),
            ));

        let legacy_json = comp.to_json_string_for_protocol(47);
        assert!(
            !legacy_json.contains('#'),
            "protocol 47 must not contain any hex color: {legacy_json}"
        );
        let v: serde_json::Value = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(v["color"], "gold");
        assert_eq!(v["hoverEvent"]["value"]["color"], "green");
        assert_eq!(v["hoverEvent"]["value"]["extra"][0]["color"], "red");

        // Even when ONLY hover_event ShowText (as a JSON array) has a hex color, protocol 47 downgrades it
        let hover_only_hex = ChatComponent::text("Plain").hover_event(HoverEvent {
            action: HoverAction::ShowText,
            value: serde_json::json!([
                {"text": "A", "color": "#55FFFF"},
                {"text": "B", "color": "#FFFF55"}
            ]),
        });
        assert!(hover_only_hex.has_any_hex_color());
        let hover_legacy = hover_only_hex.to_json_string_for_protocol(47);
        assert!(!hover_legacy.contains('#'), "got {hover_legacy}");
        let hv: serde_json::Value = serde_json::from_str(&hover_legacy).unwrap();
        assert_eq!(hv["hoverEvent"]["value"][0]["color"], "aqua");
        assert_eq!(hv["hoverEvent"]["value"][1]["color"], "yellow");

        // Protocol 735 (1.16+) keeps hex colors intact
        let modern_json = comp.to_json_string_for_protocol(735);
        assert!(modern_json.contains("#ffaa00"));
        assert!(modern_json.contains("#55ff55"));
    }

    #[test]
    fn protocol_765_to_770_sanitizes_show_achievement_and_clamps_show_item_count() {
        // show_achievement dropped for 765..770 and >= 770, kept for 764
        let ach = ChatComponent::text("Badge")
            .hover_event(HoverEvent::show_achievement("achievement.openInventory"));
        let v764: serde_json::Value =
            serde_json::from_str(&ach.to_json_string_for_protocol(764)).unwrap();
        assert_eq!(v764["hoverEvent"]["action"], "show_achievement");
        for proto in [765, 766, 769] {
            let v: serde_json::Value =
                serde_json::from_str(&ach.to_json_string_for_protocol(proto)).unwrap();
            assert!(
                v.get("hoverEvent").is_none(),
                "protocol {proto} must drop show_achievement"
            );
        }

        // ShowItem count clamped to 1..=99 on >= 766 (both 766..770 and >= 770)
        let big_item = ChatComponent::text("Sword").hover_event(HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!({
                "id": "minecraft:diamond_sword",
                "count": 250
            }),
        });
        let zero_item = ChatComponent::text("Zero").hover_event(HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!({
                "id": "minecraft:stone",
                "count": 0
            }),
        });
        let valid_item = ChatComponent::text("Stack").hover_event(HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!({
                "id": "minecraft:stone",
                "count": 64
            }),
        });

        for proto in [766, 769] {
            let vb: serde_json::Value =
                serde_json::from_str(&big_item.to_json_string_for_protocol(proto)).unwrap();
            assert_eq!(vb["hoverEvent"]["contents"]["count"], 99, "proto {proto}");
            assert!(vb["hoverEvent"].get("value").is_none(), "proto {proto}");
            let vz: serde_json::Value =
                serde_json::from_str(&zero_item.to_json_string_for_protocol(proto)).unwrap();
            assert_eq!(vz["hoverEvent"]["contents"]["count"], 1, "proto {proto}");
            let vv: serde_json::Value =
                serde_json::from_str(&valid_item.to_json_string_for_protocol(proto)).unwrap();
            assert_eq!(vv["hoverEvent"]["contents"]["count"], 64, "proto {proto}");
        }

        // Pre-1.21.5 show_entity (`type` + `id`) converts cleanly to 1.16-1.21.4 `contents` AND 1.21.5+ (`id` + `uuid`)
        // including recursive conversion of `name`.
        let pre_entity = ChatComponent::text("Mob").hover_event(HoverEvent {
            action: HoverAction::ShowEntity,
            value: serde_json::json!({
                "type": "minecraft:pig",
                "id": "00000000-0000-0000-0000-000000000002",
                "name": {
                    "text": "Bacon",
                    "clickEvent": {"action": "run_command", "value": "/say hi"}
                }
            }),
        });
        let v765: serde_json::Value =
            serde_json::from_str(&pre_entity.to_json_string_for_protocol(765)).unwrap();
        assert_eq!(v765["hoverEvent"]["action"], "show_entity");
        assert_eq!(v765["hoverEvent"]["contents"]["type"], "minecraft:pig");
        assert_eq!(
            v765["hoverEvent"]["contents"]["id"],
            "00000000-0000-0000-0000-000000000002"
        );
        assert!(v765["hoverEvent"].get("value").is_none());

        let v770: serde_json::Value =
            serde_json::from_str(&pre_entity.to_json_string_for_protocol(770)).unwrap();
        assert_eq!(v770["hover_event"]["action"], "show_entity");
        assert_eq!(v770["hover_event"]["id"], "minecraft:pig");
        assert_eq!(
            v770["hover_event"]["uuid"],
            "00000000-0000-0000-0000-000000000002"
        );
        assert_eq!(
            v770["hover_event"]["name"]["click_event"]["action"],
            "run_command"
        );
        assert!(v770["hover_event"]["name"].get("clickEvent").is_none());

        // Legacy `tag` stripped on >= 766, `components` stripped on < 766, invalid id rejected
        let mixed_item = ChatComponent::text("Mixed").hover_event(HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!({
                "id": "minecraft:stone",
                "count": 2,
                "tag": "{Custom:1b}",
                "components": {"minecraft:damage": 1}
            }),
        });
        let m765: serde_json::Value =
            serde_json::from_str(&mixed_item.to_json_string_for_protocol(765)).unwrap();
        assert_eq!(m765["hoverEvent"]["contents"]["tag"], "{Custom:1b}");
        assert!(m765["hoverEvent"]["contents"].get("components").is_none());
        let m766: serde_json::Value =
            serde_json::from_str(&mixed_item.to_json_string_for_protocol(766)).unwrap();
        assert!(m766["hoverEvent"]["contents"].get("tag").is_none());
        assert_eq!(
            m766["hoverEvent"]["contents"]["components"]["minecraft:damage"],
            1
        );
        let m770: serde_json::Value =
            serde_json::from_str(&mixed_item.to_json_string_for_protocol(770)).unwrap();
        assert!(m770["hover_event"].get("tag").is_none());
        assert_eq!(m770["hover_event"]["components"]["minecraft:damage"], 1);

        let bad_item = ChatComponent::text("Bad").hover_event(HoverEvent {
            action: HoverAction::ShowItem,
            value: serde_json::json!("not a valid resource id!"),
        });
        let b770: serde_json::Value =
            serde_json::from_str(&bad_item.to_json_string_for_protocol(770)).unwrap();
        assert!(b770.get("hover_event").is_none());

        for proto in [770, 778, 779] {
            let vb: serde_json::Value =
                serde_json::from_str(&big_item.to_json_string_for_protocol(proto)).unwrap();
            assert_eq!(vb["hover_event"]["action"], "show_item");
            assert_eq!(vb["hover_event"]["count"], 99, "proto {proto}");
            let vz: serde_json::Value =
                serde_json::from_str(&zero_item.to_json_string_for_protocol(proto)).unwrap();
            assert_eq!(vz["hover_event"]["count"], 1, "proto {proto}");
            let vv: serde_json::Value =
                serde_json::from_str(&valid_item.to_json_string_for_protocol(proto)).unwrap();
            assert_eq!(vv["hover_event"]["count"], 64, "proto {proto}");
        }
    }

    #[test]
    fn deserialize_color_reset_and_1_21_5_inlined_hover_events() {
        // "color": "reset" must deserialize cleanly as (None, None)
        let reset = ChatComponent::from_json_str(r#"{"text":"Clear","color":"reset"}"#).unwrap();
        assert_eq!(reset.text.as_deref(), Some("Clear"));
        assert_eq!(reset.color, None);
        assert_eq!(reset.hex_color, None);

        // Truly invalid colors still fail
        assert!(ChatComponent::from_json_str(r#"{"text":"Bad","color":"ultraviolet"}"#).is_err());

        // 1.21.5+ inlined show_item round-trips all fields
        let item_json = r#"{
            "text": "Blade",
            "hover_event": {
                "action": "show_item",
                "id": "minecraft:diamond_sword",
                "count": 2,
                "components": {"minecraft:damage": 5}
            }
        }"#;
        let parsed_item = ChatComponent::from_json_str(item_json).unwrap();
        let he_item = parsed_item.hover_event.as_ref().unwrap();
        assert_eq!(he_item.action, HoverAction::ShowItem);
        assert_eq!(he_item.value["id"], "minecraft:diamond_sword");
        assert_eq!(he_item.value["count"], 2);
        assert_eq!(he_item.value["components"]["minecraft:damage"], 5);
        let re_emitted: serde_json::Value =
            serde_json::from_str(&parsed_item.to_json_string_for_protocol(770)).unwrap();
        assert_eq!(re_emitted["hover_event"]["action"], "show_item");
        assert_eq!(re_emitted["hover_event"]["id"], "minecraft:diamond_sword");
        assert_eq!(re_emitted["hover_event"]["count"], 2);
        assert_eq!(re_emitted["hover_event"]["components"]["minecraft:damage"], 5);

        // 1.21.5+ inlined show_entity round-trips all fields
        let entity_json = r#"{
            "text": "Mob",
            "hover_event": {
                "action": "show_entity",
                "id": "minecraft:zombie",
                "uuid": "00000000-0000-0000-0000-000000000001",
                "name": {"text": "Bob"}
            }
        }"#;
        let parsed_entity = ChatComponent::from_json_str(entity_json).unwrap();
        let he_ent = parsed_entity.hover_event.as_ref().unwrap();
        assert_eq!(he_ent.action, HoverAction::ShowEntity);
        assert_eq!(he_ent.value["id"], "minecraft:zombie");
        assert_eq!(he_ent.value["uuid"], "00000000-0000-0000-0000-000000000001");
        assert_eq!(he_ent.value["name"]["text"], "Bob");
        let re_ent: serde_json::Value =
            serde_json::from_str(&parsed_entity.to_json_string_for_protocol(770)).unwrap();
        assert_eq!(re_ent["hover_event"]["action"], "show_entity");
        assert_eq!(re_ent["hover_event"]["id"], "minecraft:zombie");
        assert_eq!(
            re_ent["hover_event"]["uuid"],
            "00000000-0000-0000-0000-000000000001"
        );
        assert_eq!(re_ent["hover_event"]["name"]["text"], "Bob");
    }

    #[test]
    fn http_url_validation_rejects_java_uri_illegal_inputs() {
        for good in [
            "http://example.com",
            "https://example.com/path?a=1&b=%20#frag",
            "HTTPS://TEST.RUSTMC.DEV:8443/docs/%2Findex",
            "http://[::1]:8080/status",
            "https://[2001:db8::1]/",
        ] {
            assert!(is_valid_http_url(good), "expected valid URL: {good}");
        }

        for bad in [
            "",
            "http://",
            "https://",
            "http:///path",
            "http://?query=1",
            "http://:8080/path",
            "http://user@",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "你好世界测试",
            "https://example.com/{brace}",
            "https://example.com/foo}bar",
            "https://example.com/a|b",
            r"https://example.com/a\b",
            r#"https://example.com/a"b"#,
            "https://example.com/a^b",
            "https://example.com/a`b",
            "https://example.com/<a>",
            "https://example.com/a[0]",
            "https://example.com/a]b",
            "https://[not-ipv6]/",
            "https://[]/",
            "https://example.com/%ZZ",
            "https://example.com/%2",
            "https://example.com/%",
            "https://example.com:abc/path",
            "https://example.com:99999/path",
            "https://exa mple.com",
            "https://example.com/\n",
        ] {
            assert!(!is_valid_http_url(bad), "expected rejected URL: {bad}");
            let comp = ChatComponent::text("L").click_event(ClickEvent::open_url(bad));
            let v: serde_json::Value =
                serde_json::from_str(&comp.to_json_string_for_protocol(770)).unwrap();
            assert!(
                v.get("click_event").is_none(),
                "1.21.5+ must strip invalid click_event URL: {bad}"
            );
        }
    }
}
