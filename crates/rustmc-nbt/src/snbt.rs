//! Stringified NBT (SNBT) formatter for debugging and Minecraft commands.

use crate::io::MAX_NBT_DEPTH;
use crate::tag::{NbtCompound, NbtTag};
use std::fmt::{self, Write};

impl NbtTag {
    /// Formats this tag as Stringified NBT (SNBT).
    pub fn to_snbt(&self) -> String {
        let mut out = String::new();
        write_tag_snbt(self, &mut out, 0);
        out
    }
}

impl NbtCompound {
    /// Formats this compound as Stringified NBT (SNBT).
    pub fn to_snbt(&self) -> String {
        let mut out = String::new();
        write_compound_snbt(self, &mut out, 0);
        out
    }
}

impl fmt::Display for NbtTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_snbt())
    }
}

impl fmt::Display for NbtCompound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_snbt())
    }
}

/// Formats an [`NbtTag`] into SNBT.
pub fn to_snbt(tag: &NbtTag) -> String {
    tag.to_snbt()
}

fn write_tag_snbt(tag: &NbtTag, out: &mut String, depth: usize) {
    if depth > MAX_NBT_DEPTH {
        out.push_str("\"...\"");
        return;
    }
    match tag {
        NbtTag::End => {}
        NbtTag::Byte(v) => {
            let _ = write!(out, "{v}b");
        }
        NbtTag::Short(v) => {
            let _ = write!(out, "{v}s");
        }
        NbtTag::Int(v) => {
            let _ = write!(out, "{v}");
        }
        NbtTag::Long(v) => {
            let _ = write!(out, "{v}L");
        }
        NbtTag::Float(v) => {
            let _ = write!(out, "{v}f");
        }
        NbtTag::Double(v) => {
            let _ = write!(out, "{v}d");
        }
        NbtTag::ByteArray(arr) => {
            out.push_str("[B;");
            for (idx, b) in arr.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{b}b");
            }
            out.push(']');
        }
        NbtTag::String(s) => write_quoted_str(s, out),
        NbtTag::List(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_tag_snbt(item, out, depth + 1);
            }
            out.push(']');
        }
        NbtTag::Compound(c) => write_compound_snbt(c, out, depth),
        NbtTag::IntArray(arr) => {
            out.push_str("[I;");
            for (idx, v) in arr.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{v}");
            }
            out.push(']');
        }
        NbtTag::LongArray(arr) => {
            out.push_str("[L;");
            for (idx, v) in arr.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{v}L");
            }
            out.push(']');
        }
    }
}

fn write_compound_snbt(compound: &NbtCompound, out: &mut String, depth: usize) {
    if depth > MAX_NBT_DEPTH {
        out.push_str("\"...\"");
        return;
    }
    out.push('{');
    for (idx, (k, v)) in compound.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        if is_simple_snbt_key(k) {
            out.push_str(k);
        } else {
            write_quoted_str(k, out);
        }
        out.push(':');
        write_tag_snbt(v, out, depth + 1);
    }
    out.push('}');
}

fn is_simple_snbt_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+'))
}

fn write_quoted_str(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
}
