//! Binary primitive codecs (`VarInt`, `VarLong`, strings, positions, UUIDs, slots)
//! for Minecraft 1.8.9 (Protocol 47).

use crate::error::ProtocolError;
use bytes::{Buf, BufMut};
use a05777mc_types::{BlockPos, ItemStack, Slot};
use uuid::Uuid;

/// Default maximum string length in Minecraft 1.8.9 protocol packets.
pub const DEFAULT_MAX_STRING_LEN: usize = 32_767;

/// Maximum recursion depth when skipping/copying binary NBT inside a [`Slot`].
const MAX_NBT_DEPTH: usize = 512;

/// Maximum total byte size allowed for a single untrusted slot's binary NBT payload (2 MiB).
pub const MAX_SLOT_NBT_BYTES: usize = 2 * 1024 * 1024;

/// Maximum total NBT tag nodes allowed inside a single untrusted slot's binary NBT payload.
pub const MAX_SLOT_NBT_NODES: usize = 16_384;

/// Tracks byte-size and node-count budgets while validating/skipping untrusted slot NBT.
struct SlotNbtBudget {
    start_pos: usize,
    max_bytes: usize,
    nodes_left: usize,
}

impl SlotNbtBudget {
    const fn new(start_pos: usize) -> Self {
        Self {
            start_pos,
            max_bytes: MAX_SLOT_NBT_BYTES,
            nodes_left: MAX_SLOT_NBT_NODES,
        }
    }

    fn charge_node(&mut self) -> Result<(), ProtocolError> {
        if self.nodes_left == 0 {
            return Err(ProtocolError::InvalidNbt(
                "slot NBT node budget exceeded".to_string(),
            ));
        }
        self.nodes_left -= 1;
        Ok(())
    }

    fn check_bytes(&self, current_pos: usize) -> Result<(), ProtocolError> {
        if current_pos.saturating_sub(self.start_pos) > self.max_bytes {
            return Err(ProtocolError::InvalidNbt(
                "slot NBT byte budget exceeded".to_string(),
            ));
        }
        Ok(())
    }

    fn check_additional_bytes(&self, current_pos: usize, extra: usize) -> Result<(), ProtocolError> {
        let used = current_pos.saturating_sub(self.start_pos);
        if used.checked_add(extra).is_none_or(|total| total > self.max_bytes) {
            return Err(ProtocolError::InvalidNbt(
                "slot NBT byte budget exceeded".to_string(),
            ));
        }
        Ok(())
    }
}

/// Truncates `s` to at most `max_utf16_units` UTF-16 code units without splitting any UTF-8
/// character or leaving a dangling trailing `'§'` formatting escape.
pub(crate) fn clamp_utf16_no_trailing_section(s: &str, max_utf16_units: usize) -> &str {
    if s.encode_utf16().count() <= max_utf16_units {
        return s;
    }
    let mut utf16_len = 0usize;
    let mut byte_end = 0usize;
    for (idx, ch) in s.char_indices() {
        let units = ch.len_utf16();
        if utf16_len + units > max_utf16_units {
            break;
        }
        utf16_len += units;
        byte_end = idx + ch.len_utf8();
    }
    let mut slice = &s[..byte_end];
    while let Some(stripped) = slice.strip_suffix('§') {
        slice = stripped;
    }
    slice
}

/// Returns the encoded byte length of `value` as a Minecraft `VarInt` (`1..=5`).
pub const fn varint_len(value: i32) -> usize {
    let mut v = value as u32;
    let mut len = 1;
    while v >= 0x80 {
        v >>= 7;
        len += 1;
    }
    len
}

/// Returns the encoded byte length of `value` as a Minecraft `VarLong` (`1..=10`).
pub const fn varlong_len(value: i64) -> usize {
    let mut v = value as u64;
    let mut len = 1;
    while v >= 0x80 {
        v >>= 7;
        len += 1;
    }
    len
}

/// Writes a 32-bit integer in Minecraft `VarInt` format (1 to 5 bytes).
pub fn write_varint(buf: &mut impl BufMut, value: i32) {
    let mut val = value as u32;
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        buf.put_u8(byte);
        if val == 0 {
            break;
        }
    }
}

/// Reads a Minecraft `VarInt` (up to 5 bytes) from any [`Buf`].
pub fn read_varint(buf: &mut impl Buf) -> Result<i32, ProtocolError> {
    let mut num_read = 0usize;
    let mut result = 0u32;
    loop {
        if !buf.has_remaining() {
            return Err(ProtocolError::UnexpectedEof);
        }
        let byte = buf.get_u8();
        let value = (byte & 0x7F) as u32;
        result |= value << (7 * num_read);
        num_read += 1;
        if (byte & 0x80) == 0 {
            return Ok(result as i32);
        }
        if num_read >= 5 {
            return Err(ProtocolError::VarIntTooBig);
        }
    }
}

/// Peeks a `VarInt` from a byte slice without mutating it.
///
/// Returns `Ok(None)` when more bytes are needed, `Ok(Some((value, bytes_consumed)))` on success,
/// or `Err(ProtocolError::VarIntTooBig)` if the VarInt exceeds 5 bytes.
pub fn peek_varint(slice: &[u8]) -> Result<Option<(i32, usize)>, ProtocolError> {
    let mut num_read = 0usize;
    let mut result = 0u32;
    for &byte in slice {
        let value = (byte & 0x7F) as u32;
        result |= value << (7 * num_read);
        num_read += 1;
        if (byte & 0x80) == 0 {
            return Ok(Some((result as i32, num_read)));
        }
        if num_read >= 5 {
            return Err(ProtocolError::VarIntTooBig);
        }
    }
    Ok(None)
}

/// Writes a 64-bit integer in Minecraft `VarLong` format (1 to 10 bytes).
pub fn write_varlong(buf: &mut impl BufMut, value: i64) {
    let mut val = value as u64;
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        buf.put_u8(byte);
        if val == 0 {
            break;
        }
    }
}

/// Reads a Minecraft `VarLong` (up to 10 bytes) from any [`Buf`].
pub fn read_varlong(buf: &mut impl Buf) -> Result<i64, ProtocolError> {
    let mut num_read = 0usize;
    let mut result = 0u64;
    loop {
        if !buf.has_remaining() {
            return Err(ProtocolError::UnexpectedEof);
        }
        let byte = buf.get_u8();
        let value = (byte & 0x7F) as u64;
        result |= value << (7 * num_read);
        num_read += 1;
        if (byte & 0x80) == 0 {
            return Ok(result as i64);
        }
        if num_read >= 10 {
            return Err(ProtocolError::VarLongTooBig);
        }
    }
}

/// Cursor-based reader over an uncompressed packet payload.
#[derive(Clone, Debug)]
pub struct PacketReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> PacketReader<'a> {
    /// Creates a new [`PacketReader`] over `data`.
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Returns the number of unread bytes remaining.
    pub const fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Returns `true` if no unread bytes remain.
    pub const fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    /// Returns the unread slice without advancing the cursor.
    pub fn as_slice(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    /// Reads an exact slice of `len` bytes.
    pub fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(ProtocolError::UnexpectedEof)?;
        if end > self.data.len() {
            return Err(ProtocolError::UnexpectedEof);
        }
        let slice = &self.data[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Reads `len` bytes into a new `Vec<u8>`.
    pub fn read_vec(&mut self, len: usize) -> Result<Vec<u8>, ProtocolError> {
        Ok(self.read_bytes(len)?.to_vec())
    }

    /// Consumes and returns all remaining bytes as a slice.
    pub fn read_remaining(&mut self) -> &'a [u8] {
        let slice = &self.data[self.pos..];
        self.pos = self.data.len();
        slice
    }

    /// Consumes and returns all remaining bytes as a `Vec<u8>`.
    pub fn read_remaining_vec(&mut self) -> Vec<u8> {
        self.read_remaining().to_vec()
    }

    /// Reads a `u8`.
    pub fn read_u8(&mut self) -> Result<u8, ProtocolError> {
        let bytes = self.read_bytes(1)?;
        Ok(bytes[0])
    }

    /// Reads an `i8`.
    pub fn read_i8(&mut self) -> Result<i8, ProtocolError> {
        Ok(self.read_u8()? as i8)
    }

    /// Reads a Minecraft boolean (`!= 0`).
    pub fn read_bool(&mut self) -> Result<bool, ProtocolError> {
        Ok(self.read_u8()? != 0)
    }

    /// Reads a big-endian `u16`.
    pub fn read_u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    /// Reads a big-endian `i16`.
    pub fn read_i16(&mut self) -> Result<i16, ProtocolError> {
        let b = self.read_bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    /// Reads a big-endian `i32`.
    pub fn read_i32(&mut self) -> Result<i32, ProtocolError> {
        let b = self.read_bytes(4)?;
        Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a big-endian `u32`.
    pub fn read_u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a big-endian `i64`.
    pub fn read_i64(&mut self) -> Result<i64, ProtocolError> {
        let b = self.read_bytes(8)?;
        Ok(i64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a big-endian `u64`.
    pub fn read_u64(&mut self) -> Result<u64, ProtocolError> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a big-endian `f32`.
    pub fn read_f32(&mut self) -> Result<f32, ProtocolError> {
        let b = self.read_bytes(4)?;
        Ok(f32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Reads a big-endian `f64`.
    pub fn read_f64(&mut self) -> Result<f64, ProtocolError> {
        let b = self.read_bytes(8)?;
        Ok(f64::from_be_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// Reads a Minecraft `VarInt` (max 5 bytes).
    pub fn read_varint(&mut self) -> Result<i32, ProtocolError> {
        let mut num_read = 0usize;
        let mut result = 0u32;
        loop {
            let byte = self.read_u8()?;
            let value = (byte & 0x7F) as u32;
            result |= value << (7 * num_read);
            num_read += 1;
            if (byte & 0x80) == 0 {
                return Ok(result as i32);
            }
            if num_read >= 5 {
                return Err(ProtocolError::VarIntTooBig);
            }
        }
    }

    /// Reads a Minecraft `VarLong` (max 10 bytes).
    pub fn read_varlong(&mut self) -> Result<i64, ProtocolError> {
        let mut num_read = 0usize;
        let mut result = 0u64;
        loop {
            let byte = self.read_u8()?;
            let value = (byte & 0x7F) as u64;
            result |= value << (7 * num_read);
            num_read += 1;
            if (byte & 0x80) == 0 {
                return Ok(result as i64);
            }
            if num_read >= 10 {
                return Err(ProtocolError::VarLongTooBig);
            }
        }
    }

    /// Reads a VarInt-prefixed UTF-8 string up to [`DEFAULT_MAX_STRING_LEN`] characters.
    pub fn read_string(&mut self) -> Result<String, ProtocolError> {
        self.read_string_bounded(DEFAULT_MAX_STRING_LEN)
    }

    /// Reads a VarInt-prefixed UTF-8 string, enforcing `max_chars` (and `max_chars * 4` bytes).
    pub fn read_string_bounded(&mut self, max_chars: usize) -> Result<String, ProtocolError> {
        let byte_len = self.read_varint()?;
        if byte_len < 0 {
            return Err(ProtocolError::NegativeLength(byte_len));
        }
        let byte_len = byte_len as usize;
        let max_bytes = max_chars.saturating_mul(4);
        if byte_len > max_bytes {
            return Err(ProtocolError::StringTooLong {
                len: byte_len,
                max: max_bytes,
            });
        }
        let raw = self.read_bytes(byte_len)?;
        let s = std::str::from_utf8(raw)?;
        let utf16_len = s.encode_utf16().count();
        if utf16_len > max_chars {
            return Err(ProtocolError::StringTooLong {
                len: utf16_len,
                max: max_chars,
            });
        }
        Ok(s.to_owned())
    }

    /// Reads a 64-bit packed Minecraft 1.8.9 [`BlockPos`].
    pub fn read_position(&mut self) -> Result<BlockPos, ProtocolError> {
        Ok(BlockPos::from_packed_i64(self.read_i64()?))
    }

    /// Reads a 16-byte raw big-endian [`Uuid`].
    pub fn read_uuid(&mut self) -> Result<Uuid, ProtocolError> {
        let b = self.read_bytes(16)?;
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(b);
        Ok(Uuid::from_bytes(bytes))
    }

    /// Reads a VarInt-prefixed byte array.
    pub fn read_byte_array(&mut self) -> Result<Vec<u8>, ProtocolError> {
        let len = self.read_varint()?;
        if len < 0 {
            return Err(ProtocolError::NegativeLength(len));
        }
        self.read_vec(len as usize)
    }

    /// Reads a Minecraft 1.8.9 inventory [`Slot`] (`Option<ItemStack>`), preserving raw NBT bytes losslessly.
    pub fn read_slot(&mut self) -> Result<Slot, ProtocolError> {
        let item_id = self.read_i16()?;
        if item_id < 0 {
            return Ok(None);
        }
        let count = self.read_i8()?;
        let damage = self.read_i16()?;

        let nbt_start = self.pos;
        let tag_type = self.read_u8()?;
        let nbt_bytes = if tag_type == 0x00 {
            None
        } else if tag_type == 0x0A {
            // Named TAG_Compound: validate 2-byte name length + Modified UTF-8 name, then compound payload.
            let mut budget = SlotNbtBudget::new(nbt_start);
            budget.charge_node()?;
            let name_len = self.read_u16()? as usize;
            budget.check_additional_bytes(self.pos, name_len)?;
            let name_bytes = self.read_bytes(name_len)?;
            decode_modified_utf8(name_bytes).map_err(ProtocolError::InvalidNbt)?;
            self.skip_nbt_compound(0, &mut budget)?;
            budget.check_bytes(self.pos)?;
            let nbt_end = self.pos;
            Some(self.data[nbt_start..nbt_end].to_vec())
        } else {
            return Err(ProtocolError::InvalidNbt(format!(
                "expected TAG_End (0x00) or TAG_Compound (0x0A), got 0x{tag_type:02X}"
            )));
        };

        if item_id == 0 || count <= 0 {
            return Ok(None);
        }

        Ok(Some(ItemStack {
            item_id,
            count,
            damage,
            nbt_bytes,
        }))
    }

    fn skip_nbt_compound(
        &mut self,
        initial_depth: usize,
        budget: &mut SlotNbtBudget,
    ) -> Result<(), ProtocolError> {
        enum SkipFrame {
            Compound,
            List { elem_type: u8, remaining: usize },
        }

        if initial_depth > MAX_NBT_DEPTH {
            return Err(ProtocolError::InvalidNbt(
                "NBT nesting depth exceeded".to_string(),
            ));
        }

        let mut stack = vec![SkipFrame::Compound];
        while let Some(top) = stack.last_mut() {
            let (tag_type, child_depth) = match top {
                SkipFrame::Compound => {
                    budget.check_additional_bytes(self.pos, 1)?;
                    let child_type = self.read_u8()?;
                    if child_type == 0x00 {
                        stack.pop();
                        continue;
                    }
                    budget.check_additional_bytes(self.pos, 2)?;
                    let name_len = self.read_u16()? as usize;
                    budget.check_additional_bytes(self.pos, name_len)?;
                    let name_bytes = self.read_bytes(name_len)?;
                    decode_modified_utf8(name_bytes).map_err(ProtocolError::InvalidNbt)?;
                    (child_type, initial_depth + stack.len())
                }
                SkipFrame::List {
                    elem_type,
                    remaining,
                } => {
                    if *remaining == 0 {
                        stack.pop();
                        continue;
                    }
                    *remaining -= 1;
                    (*elem_type, initial_depth + stack.len())
                }
            };

            if child_depth > MAX_NBT_DEPTH {
                return Err(ProtocolError::InvalidNbt(
                    "NBT nesting depth exceeded".to_string(),
                ));
            }
            budget.charge_node()?;

            match tag_type {
                0 => {}
                1 => {
                    budget.check_additional_bytes(self.pos, 1)?;
                    self.read_bytes(1)?;
                }
                2 => {
                    budget.check_additional_bytes(self.pos, 2)?;
                    self.read_bytes(2)?;
                }
                3 | 5 => {
                    budget.check_additional_bytes(self.pos, 4)?;
                    self.read_bytes(4)?;
                }
                4 | 6 => {
                    budget.check_additional_bytes(self.pos, 8)?;
                    self.read_bytes(8)?;
                }
                7 => {
                    budget.check_additional_bytes(self.pos, 4)?;
                    let len = self.read_i32()?;
                    if len < 0 {
                        return Err(ProtocolError::InvalidNbt(format!(
                            "negative TAG_Byte_Array length {len}"
                        )));
                    }
                    budget.check_additional_bytes(self.pos, len as usize)?;
                    self.read_bytes(len as usize)?;
                }
                8 => {
                    budget.check_additional_bytes(self.pos, 2)?;
                    let len = self.read_u16()? as usize;
                    budget.check_additional_bytes(self.pos, len)?;
                    let str_bytes = self.read_bytes(len)?;
                    decode_modified_utf8(str_bytes).map_err(ProtocolError::InvalidNbt)?;
                }
                9 => {
                    budget.check_additional_bytes(self.pos, 5)?;
                    let elem_type = self.read_u8()?;
                    let count = self.read_i32()?;
                    if elem_type > 12 {
                        return Err(ProtocolError::InvalidNbt(format!(
                            "invalid TAG_List element type {elem_type}"
                        )));
                    }
                    if count < 0 {
                        return Err(ProtocolError::InvalidNbt(format!(
                            "negative TAG_List length {count}"
                        )));
                    }
                    if count == 0 {
                        continue;
                    }
                    if elem_type == 0 {
                        return Err(ProtocolError::InvalidNbt(format!(
                            "invalid TAG_List element type {elem_type} with count {count}"
                        )));
                    }
                    if (count as usize) > budget.nodes_left {
                        return Err(ProtocolError::InvalidNbt(
                            "slot NBT node budget exceeded".to_string(),
                        ));
                    }
                    stack.push(SkipFrame::List {
                        elem_type,
                        remaining: count as usize,
                    });
                }
                10 => {
                    stack.push(SkipFrame::Compound);
                }
                11 => {
                    budget.check_additional_bytes(self.pos, 4)?;
                    let count = self.read_i32()?;
                    if count < 0 {
                        return Err(ProtocolError::InvalidNbt(format!(
                            "negative TAG_Int_Array length {count}"
                        )));
                    }
                    let byte_len = (count as usize).checked_mul(4).ok_or_else(|| {
                        ProtocolError::InvalidNbt("TAG_Int_Array overflow".to_string())
                    })?;
                    budget.check_additional_bytes(self.pos, byte_len)?;
                    self.read_bytes(byte_len)?;
                }
                12 => {
                    budget.check_additional_bytes(self.pos, 4)?;
                    let count = self.read_i32()?;
                    if count < 0 {
                        return Err(ProtocolError::InvalidNbt(format!(
                            "negative TAG_Long_Array length {count}"
                        )));
                    }
                    let byte_len = (count as usize).checked_mul(8).ok_or_else(|| {
                        ProtocolError::InvalidNbt("TAG_Long_Array overflow".to_string())
                    })?;
                    budget.check_additional_bytes(self.pos, byte_len)?;
                    self.read_bytes(byte_len)?;
                }
                other => {
                    return Err(ProtocolError::InvalidNbt(format!(
                        "unknown NBT tag type {other}"
                    )));
                }
            }
        }
        Ok(())
    }
}

fn push_modified_utf8_char(out: &mut Vec<u8>, ch: char, max_bytes: usize) -> bool {
    let cp = ch as u32;
    let needed = if cp == 0 {
        2
    } else if cp <= 0x7F {
        1
    } else if cp <= 0x7FF {
        2
    } else if cp <= 0xFFFF {
        3
    } else {
        6
    };
    if out.len() + needed > max_bytes {
        return false;
    }
    if cp == 0 {
        out.push(0xC0);
        out.push(0x80);
    } else if cp <= 0x7F {
        out.push(cp as u8);
    } else if cp <= 0x7FF {
        out.push(0xC0 | ((cp >> 6) as u8));
        out.push(0x80 | ((cp & 0x3F) as u8));
    } else if cp <= 0xFFFF {
        out.push(0xE0 | ((cp >> 12) as u8));
        out.push(0x80 | (((cp >> 6) & 0x3F) as u8));
        out.push(0x80 | ((cp & 0x3F) as u8));
    } else {
        let u = cp - 0x10000;
        for unit in [0xD800 + (u >> 10), 0xDC00 + (u & 0x3FF)] {
            out.push(0xE0 | ((unit >> 12) as u8));
            out.push(0x80 | (((unit >> 6) & 0x3F) as u8));
            out.push(0x80 | ((unit & 0x3F) as u8));
        }
    }
    true
}

#[cfg(test)]
pub(crate) fn encode_modified_utf8_truncated(s: &str, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len().min(max_bytes));
    for ch in s.chars() {
        if !push_modified_utf8_char(&mut out, ch, max_bytes) {
            break;
        }
    }
    out
}

/// Writes an NBT length-prefixed (`u16` BE) Java Modified UTF-8 string (truncated to at most
/// `u16::MAX` encoded bytes) directly into `out` with zero intermediate heap allocations.
///
/// Uses a single-memcpy fast path when `s` is pure non-NUL ASCII.
#[inline]
pub(crate) fn write_nbt_str_into(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    if bytes.is_ascii() && !bytes.contains(&0) {
        let len = bytes.len().min(u16::MAX as usize);
        out.extend_from_slice(&(len as u16).to_be_bytes());
        out.extend_from_slice(&bytes[..len]);
        return;
    }
    write_nbt_str_slow(out, s);
}

#[inline(never)]
fn write_nbt_str_slow(out: &mut Vec<u8>, s: &str) {
    let len_pos = out.len();
    out.extend_from_slice(&[0u8, 0u8]);
    let start = out.len();
    let max_end = start + (u16::MAX as usize);
    for ch in s.chars() {
        if !push_modified_utf8_char(out, ch, max_end) {
            break;
        }
    }
    let written = (out.len() - start) as u16;
    out[len_pos..len_pos + 2].copy_from_slice(&written.to_be_bytes());
}

pub(crate) fn encode_modified_utf8_exact(s: &str, max_bytes: usize) -> Result<Vec<u8>, usize> {
    let mut total = 0usize;
    for ch in s.chars() {
        let cp = ch as u32;
        total += if cp == 0 {
            2
        } else if cp <= 0x7F {
            1
        } else if cp <= 0x7FF {
            2
        } else if cp <= 0xFFFF {
            3
        } else {
            6
        };
    }
    if total > max_bytes {
        return Err(total);
    }
    let mut out = Vec::with_capacity(total);
    for ch in s.chars() {
        let _ = push_modified_utf8_char(&mut out, ch, max_bytes);
    }
    Ok(out)
}

pub(crate) fn decode_modified_utf8(bytes: &[u8]) -> Result<String, String> {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 == 0 {
            return Err("unexpected unencoded NUL byte 0x00".to_string());
        } else if b0 < 0x80 {
            out.push(b0 as char);
            i += 1;
        } else if (b0 & 0xE0) == 0xC0 {
            if i + 1 >= bytes.len() {
                return Err("truncated 2-byte Modified UTF-8 sequence".to_string());
            }
            let b1 = bytes[i + 1];
            if (b1 & 0xC0) != 0x80 {
                return Err("invalid 2-byte Modified UTF-8 continuation".to_string());
            }
            let code_unit = (((b0 & 0x1F) as u32) << 6) | ((b1 & 0x3F) as u32);
            if code_unit != 0 && code_unit < 0x80 {
                return Err("overlong 2-byte Modified UTF-8 sequence".to_string());
            }
            let ch = char::from_u32(code_unit).ok_or_else(|| "invalid code point".to_string())?;
            out.push(ch);
            i += 2;
        } else if (b0 & 0xF0) == 0xE0 {
            let (unit, next_i) = decode_mod_utf8_3byte(bytes, i)?;
            if (0xD800..=0xDBFF).contains(&unit) {
                if next_i >= bytes.len() || (bytes[next_i] & 0xF0) != 0xE0 {
                    return Err("unpaired high surrogate in Modified UTF-8".to_string());
                }
                let (lo, after_lo) = decode_mod_utf8_3byte(bytes, next_i)?;
                if !(0xDC00..=0xDFFF).contains(&lo) {
                    return Err("high surrogate not followed by low surrogate".to_string());
                }
                let cp = 0x10000 + (((unit as u32) - 0xD800) << 10) + ((lo as u32) - 0xDC00);
                let ch = char::from_u32(cp).ok_or_else(|| "invalid surrogate pair".to_string())?;
                out.push(ch);
                i = after_lo;
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                return Err("unpaired low surrogate in Modified UTF-8".to_string());
            } else {
                let ch =
                    char::from_u32(unit as u32).ok_or_else(|| "invalid BMP code point".to_string())?;
                out.push(ch);
                i = next_i;
            }
        } else {
            return Err(format!("invalid Modified UTF-8 lead byte 0x{b0:02X}"));
        }
    }
    Ok(out)
}

fn decode_mod_utf8_3byte(bytes: &[u8], i: usize) -> Result<(u16, usize), String> {
    if i + 2 >= bytes.len() {
        return Err("truncated 3-byte Modified UTF-8 sequence".to_string());
    }
    let (b0, b1, b2) = (bytes[i], bytes[i + 1], bytes[i + 2]);
    if (b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80 {
        return Err("invalid 3-byte Modified UTF-8 continuation".to_string());
    }
    let unit = (((b0 & 0x0F) as u16) << 12) | (((b1 & 0x3F) as u16) << 6) | ((b2 & 0x3F) as u16);
    if unit < 0x0800 {
        return Err("overlong 3-byte Modified UTF-8 sequence".to_string());
    }
    Ok((unit, i + 3))
}

/// Returns `true` if `bytes` is a complete, valid Named Root `TAG_Compound`
/// (`0x0A`, `u16` name length, Modified UTF-8 name bytes, compound entries, `0x00`) with no trailing bytes.
pub(crate) fn is_valid_named_root_compound(bytes: &[u8]) -> bool {
    if bytes.len() < 3 || bytes[0] != 0x0A {
        return false;
    }
    let mut r = PacketReader::new(bytes);
    if r.read_u8().is_err() {
        return false;
    }
    let Ok(name_len) = r.read_u16() else {
        return false;
    };
    let Ok(name_bytes) = r.read_bytes(name_len as usize) else {
        return false;
    };
    if decode_modified_utf8(name_bytes).is_err() {
        return false;
    }
    let mut budget = SlotNbtBudget::new(0);
    if budget.charge_node().is_err() || budget.check_bytes(r.pos).is_err() {
        return false;
    }
    r.skip_nbt_compound(0, &mut budget).is_ok() && r.is_empty()
}

/// Returns `true` if `bytes` is a complete, valid Anonymous Network Root `TAG_Compound`
/// (`0x0A`, compound entries, `0x00`) with no trailing bytes.
pub(crate) fn is_valid_network_root_compound(bytes: &[u8]) -> bool {
    if bytes.len() < 2 || bytes[0] != 0x0A {
        return false;
    }
    let mut r = PacketReader::new(bytes);
    if r.read_u8().is_err() {
        return false;
    }
    let mut budget = SlotNbtBudget::new(0);
    if budget.charge_node().is_err() || budget.check_bytes(r.pos).is_err() {
        return false;
    }
    r.skip_nbt_compound(0, &mut budget).is_ok() && r.is_empty()
}

/// Growable buffer writer for encoding Minecraft 1.8.9 packet payloads.
#[derive(Clone, Debug, Default)]
pub struct PacketWriter {
    buf: Vec<u8>,
}

impl PacketWriter {
    /// Creates an empty [`PacketWriter`].
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    /// Creates a [`PacketWriter`] with preallocated capacity.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            buf: Vec::with_capacity(capacity),
        }
    }

    /// Returns the written bytes so far.
    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    /// Returns a mutable reference to the backing byte vector for zero-copy streaming encoders.
    #[inline]
    pub(crate) fn as_mut_vec(&mut self) -> &mut Vec<u8> {
        &mut self.buf
    }

    /// Consumes the writer and returns the backing byte vector.
    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }

    /// Returns the number of bytes written.
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Returns `true` if no bytes have been written.
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Clears the writer buffer without releasing capacity.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// Appends raw bytes.
    pub fn write_bytes(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Writes a `u8`.
    pub fn write_u8(&mut self, val: u8) {
        self.buf.push(val);
    }

    /// Writes an `i8`.
    pub fn write_i8(&mut self, val: i8) {
        self.buf.push(val as u8);
    }

    /// Writes a boolean (`1` or `0`).
    pub fn write_bool(&mut self, val: bool) {
        self.buf.push(u8::from(val));
    }

    /// Writes a big-endian `u16`.
    pub fn write_u16(&mut self, val: u16) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `i16`.
    pub fn write_i16(&mut self, val: i16) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `i32`.
    pub fn write_i32(&mut self, val: i32) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `u32`.
    pub fn write_u32(&mut self, val: u32) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `i64`.
    pub fn write_i64(&mut self, val: i64) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `u64`.
    pub fn write_u64(&mut self, val: u64) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `f32`.
    pub fn write_f32(&mut self, val: f32) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a big-endian `f64`.
    pub fn write_f64(&mut self, val: f64) {
        self.buf.extend_from_slice(&val.to_be_bytes());
    }

    /// Writes a Minecraft `VarInt`.
    pub fn write_varint(&mut self, val: i32) {
        write_varint(&mut self.buf, val);
    }

    /// Writes a Minecraft `VarLong`.
    pub fn write_varlong(&mut self, val: i64) {
        write_varlong(&mut self.buf, val);
    }

    /// Writes a VarInt-prefixed UTF-8 string.
    pub fn write_string(&mut self, s: &str) {
        self.write_varint(s.len() as i32);
        self.buf.extend_from_slice(s.as_bytes());
    }

    /// Writes a 64-bit packed Minecraft 1.8.9 [`BlockPos`].
    pub fn write_position(&mut self, pos: BlockPos) {
        self.write_i64(pos.to_packed_i64());
    }

    /// Writes a 16-byte raw big-endian [`Uuid`].
    pub fn write_uuid(&mut self, uuid: &Uuid) {
        self.buf.extend_from_slice(uuid.as_bytes());
    }

    /// Writes a VarInt-prefixed byte array.
    pub fn write_byte_array(&mut self, data: &[u8]) {
        self.write_varint(data.len() as i32);
        self.buf.extend_from_slice(data);
    }

    /// Writes a Minecraft 1.8.9 inventory [`Slot`] (`Option<ItemStack>`).
    ///
    /// - Filters empty/air slots (`item_id <= 0 || count <= 0`) to `-1i16`.
    /// - Clamps Bed (`355`) damage to `0` (colored beds did not exist in 1.8.9).
    /// - Maps Iron Golem spawn egg (`383:99`) to Ghast (`56`) so 1.8.9 renders a spotted egg.
    /// - Guards NBT payloads against empty network compounds (`[0x0A, 0x00]`) and accidental
    ///   anonymous network compounds so 1.8.9 wire framing never corrupts.
    pub fn write_slot(&mut self, slot: &Slot) {
        match slot {
            None => self.write_i16(-1),
            Some(item) => {
                if item.item_id <= 0 || item.count <= 0 {
                    self.write_i16(-1);
                    return;
                }
                let wire_damage = match (item.item_id, item.damage) {
                    (355, _) => 0,
                    (383, 99) => 56,
                    (_, dmg) => dmg,
                };
                self.write_i16(item.item_id);
                self.write_i8(item.count);
                self.write_i16(wire_damage);
                match item.nbt_bytes.as_deref() {
                    None | Some([]) | Some([0x0A, 0x00]) => self.write_u8(0x00),
                    Some(nbt)
                        if nbt.len() >= 4
                            && nbt[0] == 0x0A
                            && nbt[1] == 0x00
                            && nbt[2] == 0x00
                            && is_valid_named_root_compound(nbt) =>
                    {
                        self.write_bytes(nbt);
                    }
                    Some(nbt) if is_valid_network_root_compound(nbt) => {
                        self.write_u8(0x0A);
                        self.write_u16(0);
                        self.write_bytes(&nbt[1..]);
                    }
                    Some(nbt) if is_valid_named_root_compound(nbt) => self.write_bytes(nbt),
                    Some(_) => self.write_u8(0x00),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_edge_cases() {
        let cases = [
            (0, vec![0x00]),
            (1, vec![0x01]),
            (2, vec![0x02]),
            (127, vec![0x7f]),
            (128, vec![0x80, 0x01]),
            (255, vec![0xff, 0x01]),
            (25565, vec![0xdd, 0xc7, 0x01]),
            (2097151, vec![0xff, 0xff, 0x7f]),
            (2147483647, vec![0xff, 0xff, 0xff, 0xff, 0x07]),
            (-1, vec![0xff, 0xff, 0xff, 0xff, 0x0f]),
            (-2147483648, vec![0x80, 0x80, 0x80, 0x80, 0x08]),
        ];

        for (val, expected) in cases {
            let mut writer = PacketWriter::new();
            writer.write_varint(val);
            assert_eq!(writer.as_slice(), expected.as_slice(), "val={val}");
            assert_eq!(varint_len(val), expected.len(), "len val={val}");

            let mut reader = PacketReader::new(writer.as_slice());
            assert_eq!(reader.read_varint().unwrap(), val);
            assert!(reader.is_empty());

            let mut slice = writer.as_slice();
            assert_eq!(read_varint(&mut slice).unwrap(), val);
            assert_eq!(peek_varint(writer.as_slice()).unwrap(), Some((val, expected.len())));
        }
    }

    #[test]
    fn varint_too_big_and_eof() {
        let too_big = [0x80, 0x80, 0x80, 0x80, 0x80, 0x00];
        let mut r = PacketReader::new(&too_big);
        assert!(matches!(r.read_varint(), Err(ProtocolError::VarIntTooBig)));
        assert!(matches!(peek_varint(&too_big), Err(ProtocolError::VarIntTooBig)));

        let truncated = [0x80, 0x80];
        let mut r2 = PacketReader::new(&truncated);
        assert!(matches!(r2.read_varint(), Err(ProtocolError::UnexpectedEof)));
        assert_eq!(peek_varint(&truncated).unwrap(), None);
    }

    #[test]
    fn varlong_edge_cases() {
        let cases = [
            0i64,
            1,
            127,
            128,
            2147483647,
            9223372036854775807,
            -1,
            -2147483648,
            -9223372036854775808,
        ];
        for val in cases {
            let mut writer = PacketWriter::new();
            writer.write_varlong(val);
            assert_eq!(varlong_len(val), writer.len());
            let mut reader = PacketReader::new(writer.as_slice());
            assert_eq!(reader.read_varlong().unwrap(), val);
            assert!(reader.is_empty());
        }

        let too_big = [0x80; 11];
        let mut r = PacketReader::new(&too_big);
        assert!(matches!(r.read_varlong(), Err(ProtocolError::VarLongTooBig)));
    }

    #[test]
    fn slot_without_and_with_complex_nbt() {
        // Empty slot
        let mut w = PacketWriter::new();
        w.write_slot(&None);
        assert_eq!(w.as_slice(), &[0xFF, 0xFF]);
        let mut r = PacketReader::new(w.as_slice());
        assert_eq!(r.read_slot().unwrap(), None);

        // Plain item without NBT
        let plain = Some(ItemStack::new(276, 1, 0));
        w.clear();
        w.write_slot(&plain);
        let mut r = PacketReader::new(w.as_slice());
        assert_eq!(r.read_slot().unwrap(), plain);

        // Complex nested NBT compound:
        // TAG_Compound("") {
        //   TAG_Int("RepairCost", 3)
        //   TAG_Byte_Array("ba", [1, 2, 3])
        //   TAG_Int_Array("ia", [42, -7])
        //   TAG_List("ench", TAG_Compound, 1) [
        //     { TAG_Short("id", 16), TAG_Short("lvl", 5) }
        //   ]
        //   TAG_Compound("display") {
        //     TAG_String("Name", "Excalibur")
        //     TAG_List("Lore", TAG_String, 1) [ "Sharp!" ]
        //   }
        // }
        let mut nbt = Vec::new();
        // Root TAG_Compound("")
        nbt.push(0x0A);
        nbt.extend_from_slice(&0u16.to_be_bytes());
        // TAG_Int("RepairCost", 3)
        nbt.push(0x03);
        nbt.extend_from_slice(&10u16.to_be_bytes());
        nbt.extend_from_slice(b"RepairCost");
        nbt.extend_from_slice(&3i32.to_be_bytes());
        // TAG_Byte_Array("ba", [1, 2, 3])
        nbt.push(0x07);
        nbt.extend_from_slice(&2u16.to_be_bytes());
        nbt.extend_from_slice(b"ba");
        nbt.extend_from_slice(&3i32.to_be_bytes());
        nbt.extend_from_slice(&[1, 2, 3]);
        // TAG_Int_Array("ia", [42, -7])
        nbt.push(0x0B);
        nbt.extend_from_slice(&2u16.to_be_bytes());
        nbt.extend_from_slice(b"ia");
        nbt.extend_from_slice(&2i32.to_be_bytes());
        nbt.extend_from_slice(&42i32.to_be_bytes());
        nbt.extend_from_slice(&(-7i32).to_be_bytes());
        // TAG_List("ench", TAG_Compound, 1)
        nbt.push(0x09);
        nbt.extend_from_slice(&4u16.to_be_bytes());
        nbt.extend_from_slice(b"ench");
        nbt.push(0x0A);
        nbt.extend_from_slice(&1i32.to_be_bytes());
        // compound element
        nbt.push(0x02);
        nbt.extend_from_slice(&2u16.to_be_bytes());
        nbt.extend_from_slice(b"id");
        nbt.extend_from_slice(&16i16.to_be_bytes());
        nbt.push(0x02);
        nbt.extend_from_slice(&3u16.to_be_bytes());
        nbt.extend_from_slice(b"lvl");
        nbt.extend_from_slice(&5i16.to_be_bytes());
        nbt.push(0x00); // end compound element
        // TAG_Compound("display")
        nbt.push(0x0A);
        nbt.extend_from_slice(&7u16.to_be_bytes());
        nbt.extend_from_slice(b"display");
        nbt.push(0x08);
        nbt.extend_from_slice(&4u16.to_be_bytes());
        nbt.extend_from_slice(b"Name");
        nbt.extend_from_slice(&9u16.to_be_bytes());
        nbt.extend_from_slice(b"Excalibur");
        nbt.push(0x09);
        nbt.extend_from_slice(&4u16.to_be_bytes());
        nbt.extend_from_slice(b"Lore");
        nbt.push(0x08);
        nbt.extend_from_slice(&1i32.to_be_bytes());
        nbt.extend_from_slice(&6u16.to_be_bytes());
        nbt.extend_from_slice(b"Sharp!");
        nbt.push(0x00); // end display
        nbt.push(0x00); // end root

        let sword = Some(ItemStack::new(276, 1, 5).with_nbt(nbt.clone()));
        w.clear();
        w.write_slot(&sword);
        w.write_i32(0x12345678); // trailing sentinel to verify exact NBT boundary
        let mut r = PacketReader::new(w.as_slice());
        let decoded = r.read_slot().unwrap();
        assert_eq!(decoded, sword);
        assert_eq!(r.read_i32().unwrap(), 0x12345678);
        assert!(r.is_empty());
    }

    #[test]
    fn slot_invalid_nbt_rejected() {
        let bad = [0x01, 0x14, 0x01, 0x00, 0x00, 0x03]; // item 276, tag type 3 instead of 0 or 10
        let mut r = PacketReader::new(&bad);
        assert!(matches!(r.read_slot(), Err(ProtocolError::InvalidNbt(_))));
    }

    #[test]
    fn write_slot_filters_empty_clamps_bed_maps_golem_egg_and_guards_nbt() {
        // 1. Air (item_id == 0) and zero-count items must write -1i16
        for empty in [
            Some(ItemStack::new(0, 1, 0)),
            Some(ItemStack::new(-1, 1, 0)),
            Some(ItemStack::new(276, 0, 0)),
            Some(ItemStack::new(276, -5, 0)),
        ] {
            let mut w = PacketWriter::new();
            w.write_slot(&empty);
            assert_eq!(w.as_slice(), &(-1i16).to_be_bytes());
        }

        // 2. Bed (355) clamps non-zero damage to 0 on 1.8.9
        let mut w = PacketWriter::new();
        w.write_slot(&Some(ItemStack::new(355, 1, 14)));
        let mut r = PacketReader::new(w.as_slice());
        let decoded_bed = r.read_slot().unwrap().unwrap();
        assert!(r.is_empty());
        assert_eq!(decoded_bed.item_id, 355);
        assert_eq!(decoded_bed.damage, 0);

        // 3. Iron Golem spawn egg (383:99) maps to Ghast spotted egg (56) on 1.8.9
        w.clear();
        w.write_slot(&Some(ItemStack::new(383, 1, 99)));
        let mut r = PacketReader::new(w.as_slice());
        let decoded_egg = r.read_slot().unwrap().unwrap();
        assert!(r.is_empty());
        assert_eq!(decoded_egg.item_id, 383);
        assert_eq!(decoded_egg.damage, 56);

        // 4. Empty 2-byte network compound `[0x0A, 0x00]` normalizes to `0x00` (no NBT)
        w.clear();
        w.write_slot(&Some(ItemStack::new(276, 1, 0).with_nbt(vec![0x0A, 0x00])));
        w.write_u8(0xEE);
        let mut r = PacketReader::new(w.as_slice());
        let decoded_empty_nbt = r.read_slot().unwrap().unwrap();
        assert_eq!(decoded_empty_nbt.nbt_bytes, None);
        assert_eq!(r.read_u8().unwrap(), 0xEE);
        assert!(r.is_empty());

        // 5. Accidental anonymous network compound (non-empty) normalizes to Named Root (0x0A 0x00 0x00 ...)
        let mut net_nbt = vec![0x0A, 0x01]; // root compound + TAG_Byte
        net_nbt.extend_from_slice(&11u16.to_be_bytes());
        net_nbt.extend_from_slice(b"Unbreakable");
        net_nbt.push(0x01);
        net_nbt.push(0x00); // TAG_End
        w.clear();
        w.write_slot(&Some(ItemStack::new(276, 1, 0).with_nbt(net_nbt.clone())));
        w.write_u8(0xDD);
        let mut r = PacketReader::new(w.as_slice());
        let decoded_norm = r.read_slot().unwrap().unwrap();
        assert_eq!(r.read_u8().unwrap(), 0xDD);
        assert!(r.is_empty());
        let got_nbt = decoded_norm.nbt_bytes.unwrap();
        assert_eq!(&got_nbt[..3], &[0x0A, 0x00, 0x00]);
        assert_eq!(&got_nbt[3..], &net_nbt[1..]);

        // 6. Malformed garbage NBT falls back to 0x00 so framing never corrupts
        w.clear();
        w.write_slot(&Some(ItemStack::new(276, 1, 0).with_nbt(vec![0x0A, 0xFF, 0xFF])));
        w.write_u8(0xCC);
        let mut r = PacketReader::new(w.as_slice());
        let decoded_bad = r.read_slot().unwrap().unwrap();
        assert_eq!(decoded_bad.nbt_bytes, None);
        assert_eq!(r.read_u8().unwrap(), 0xCC);
        assert!(r.is_empty());
    }

    #[test]
    fn string_and_position_and_uuid() {
        let pos = BlockPos::new(-12345, 64, 98765);
        let uuid = Uuid::from_u128(0x0123456789abcdef0123456789abcdef);
        let mut w = PacketWriter::new();
        w.write_string("hello §a world");
        w.write_position(pos);
        w.write_uuid(&uuid);
        w.write_byte_array(&[1, 2, 3, 4]);

        let mut r = PacketReader::new(w.as_slice());
        assert_eq!(r.read_string().unwrap(), "hello §a world");
        assert_eq!(r.read_position().unwrap(), pos);
        assert_eq!(r.read_uuid().unwrap(), uuid);
        assert_eq!(r.read_byte_array().unwrap(), vec![1, 2, 3, 4]);
        assert!(r.is_empty());
    }

    #[test]
    fn slot_nbt_enforces_byte_and_node_budgets_and_list_elem_validation() {
        // 1. Byte budget (> MAX_SLOT_NBT_BYTES = 2 MiB) rejected
        let mut w = PacketWriter::new();
        w.write_i16(276);
        w.write_i8(1);
        w.write_i16(0);
        w.write_u8(0x0A);
        w.write_u16(0);
        w.write_u8(0x07); // TAG_Byte_Array
        w.write_u16(1);
        w.write_bytes(b"a");
        w.write_i32((MAX_SLOT_NBT_BYTES + 16) as i32);
        w.write_bytes(&vec![0u8; MAX_SLOT_NBT_BYTES + 16]);
        w.write_u8(0x00);
        let mut r = PacketReader::new(w.as_slice());
        assert!(matches!(r.read_slot(), Err(ProtocolError::InvalidNbt(_))));

        // 2. Node budget (> MAX_SLOT_NBT_NODES = 16_384) rejected immediately
        let mut w2 = PacketWriter::new();
        w2.write_i16(276);
        w2.write_i8(1);
        w2.write_i16(0);
        w2.write_u8(0x0A);
        w2.write_u16(0);
        w2.write_u8(0x09); // TAG_List
        w2.write_u16(1);
        w2.write_bytes(b"l");
        w2.write_u8(0x0A); // elem = TAG_Compound
        w2.write_i32((MAX_SLOT_NBT_NODES + 1) as i32);
        w2.write_bytes(&vec![0x00u8; MAX_SLOT_NBT_NODES + 1]);
        w2.write_u8(0x00);
        let mut r2 = PacketReader::new(w2.as_slice());
        assert!(matches!(r2.read_slot(), Err(ProtocolError::InvalidNbt(_))));

        // 3. TAG_List with invalid elem_type (> 12) AND count == 0 MUST be rejected
        let mut w3 = PacketWriter::new();
        w3.write_i16(276);
        w3.write_i8(1);
        w3.write_i16(0);
        w3.write_u8(0x0A);
        w3.write_u16(0);
        w3.write_u8(0x09);
        w3.write_u16(1);
        w3.write_bytes(b"x");
        w3.write_u8(99); // invalid elem_type > 12
        w3.write_i32(0); // count == 0
        w3.write_u8(0x00);
        let mut r3 = PacketReader::new(w3.as_slice());
        assert!(matches!(r3.read_slot(), Err(ProtocolError::InvalidNbt(_))));

        // 4. Depth alignment: 512 nested compounds accepted, 513 rejected
        let make_nested_slot = |depth: usize| {
            let mut buf = PacketWriter::new();
            buf.write_i16(276);
            buf.write_i8(1);
            buf.write_i16(0);
            buf.write_u8(0x0A);
            buf.write_u16(0); // root compound (depth 0)
            for _ in 0..depth {
                buf.write_u8(0x0A);
                buf.write_u16(1);
                buf.write_bytes(b"a");
            }
            for _ in 0..=depth {
                buf.write_u8(0x00);
            }
            buf.into_inner()
        };
        let ok_512 = make_nested_slot(MAX_NBT_DEPTH);
        assert!(PacketReader::new(&ok_512).read_slot().is_ok());
        let bad_513 = make_nested_slot(MAX_NBT_DEPTH + 1);
        assert!(matches!(
            PacketReader::new(&bad_513).read_slot(),
            Err(ProtocolError::InvalidNbt(_))
        ));
    }

    #[test]
    fn modified_utf8_rejects_overlong_and_slot_validates_strings_and_260byte_network_nbt() {
        // 1. Canonical MUTF-8 U+0000 (`0xC0 0x80`) is valid; overlong 2-byte and 3-byte are rejected
        assert_eq!(decode_modified_utf8(&[0xC0, 0x80]).unwrap(), "\0");
        assert!(decode_modified_utf8(&[0xC0, 0xAF]).is_err()); // overlong '/'
        assert!(decode_modified_utf8(&[0xC1, 0x81]).is_err()); // overlong 'A'
        assert!(decode_modified_utf8(&[0xE0, 0x80, 0xAF]).is_err()); // overlong 3-byte '/'
        assert!(decode_modified_utf8(&[0xE0, 0x9F, 0xBF]).is_err()); // overlong 3-byte U+07FF
        assert_eq!(decode_modified_utf8(&[0xE0, 0xA0, 0x80]).unwrap(), "\u{0800}");

        // 2. Invalid Modified UTF-8 in key name or TAG_String value is rejected in read_slot
        let mut bad_key = PacketWriter::new();
        bad_key.write_i16(276);
        bad_key.write_i8(1);
        bad_key.write_i16(0);
        bad_key.write_u8(0x0A);
        bad_key.write_u16(0);
        bad_key.write_u8(0x01); // TAG_Byte
        bad_key.write_u16(2);
        bad_key.write_bytes(&[0xC0, 0xAF]); // overlong key!
        bad_key.write_u8(1);
        bad_key.write_u8(0x00);
        assert!(matches!(
            PacketReader::new(bad_key.as_slice()).read_slot(),
            Err(ProtocolError::InvalidNbt(_))
        ));

        let mut bad_val = PacketWriter::new();
        bad_val.write_i16(276);
        bad_val.write_i8(1);
        bad_val.write_i16(0);
        bad_val.write_u8(0x0A);
        bad_val.write_u16(0);
        bad_val.write_u8(0x08); // TAG_String
        bad_val.write_u16(1);
        bad_val.write_bytes(b"k");
        bad_val.write_u16(3);
        bad_val.write_bytes(&[0xE0, 0x80, 0xAF]); // overlong value!
        bad_val.write_u8(0x00);
        assert!(matches!(
            PacketReader::new(bad_val.as_slice()).read_slot(),
            Err(ProtocolError::InvalidNbt(_))
        ));

        // 3. 260-byte anonymous Network NBT starting with `0x0A 0x01 0x00 ...` MUST NOT be
        //    misclassified as Named NBT with a 256-byte root name!
        //    Layout: 0x0A (compound), 0x01 (TAG_Byte), 0x00 0x01 ("a"), 0x01 (byte val),
        //    then TAG_String padding so total length == 260 bytes (bytes[1..3] == 0x0100 == 256,
        //    followed by 256 bytes + 0x00 TAG_End!).
        let mut net_260 = Vec::new();
        net_260.push(0x0A); // anonymous network root compound
        net_260.push(0x01); // child 1: TAG_Byte  -> bytes[1] = 0x01
        net_260.extend_from_slice(&1u16.to_be_bytes()); // bytes[2] = 0x00, bytes[3] = 0x01!
        net_260.push(b'a');
        net_260.push(1); // TAG_Byte payload
        // Now total so far = 6 bytes; add TAG_String "p" to reach exact total length 260:
        // 6 + 1(tag) + 2(keylen) + 1(key) + 2(strlen) + str_len + 1(TAG_End) == 260 => str_len = 247
        net_260.push(0x08);
        net_260.extend_from_slice(&1u16.to_be_bytes());
        net_260.push(b'p');
        net_260.extend_from_slice(&247u16.to_be_bytes());
        net_260.extend(std::iter::repeat_n(b'x', 247));
        net_260.push(0x00); // TAG_End
        assert_eq!(net_260.len(), 260);
        // Because byte[3] is raw 0x01 and byte[1..3] = 0x0100 = 256, previously
        // is_valid_named_root_compound skipped 256 bytes and hit the trailing 0x00!
        // Wait: byte[3..259] contains a raw 0x00 inside keylen (0x00 0x01) and strlen (0x00 0xF7)!
        // Strict Modified UTF-8 rejects raw 0x00 in the root name, so it CANNOT be Named NBT!
        assert!(!is_valid_named_root_compound(&net_260));
        assert!(is_valid_network_root_compound(&net_260));

        // PacketWriter::write_slot must normalize it to Named NBT (prepend 0x00 0x00 after 0x0A)
        let mut w = PacketWriter::new();
        w.write_slot(&Some(ItemStack::new(276, 1, 0).with_nbt(net_260.clone())));
        let mut r = PacketReader::new(w.as_slice());
        let decoded = r.read_slot().unwrap().unwrap();
        assert!(r.is_empty());
        let got = decoded.nbt_bytes.unwrap();
        assert_eq!(&got[..3], &[0x0A, 0x00, 0x00]);
        assert_eq!(&got[3..], &net_260[1..]);
    }

    #[test]
    fn read_slot_normalizes_air_and_non_positive_count_to_none() {
        // 1. Air item (item_id == 0) with positive count consumes all wire bytes and returns Ok(None)
        let mut w = PacketWriter::new();
        w.write_i16(0); // item_id == 0 (air)
        w.write_i8(1); // count
        w.write_i16(0); // damage
        w.write_u8(0x00); // TAG_End (no NBT)
        w.write_u8(0xAB); // trailing sentinel
        let mut r = PacketReader::new(w.as_slice());
        assert_eq!(r.read_slot().unwrap(), None);
        assert_eq!(r.read_u8().unwrap(), 0xAB);
        assert!(r.is_empty());

        // 2. Non-positive count (count == 0 or negative) with valid NBT consumes full NBT and returns Ok(None)
        for bad_count in [0i8, -3i8] {
            let mut w2 = PacketWriter::new();
            w2.write_i16(276);
            w2.write_i8(bad_count);
            w2.write_i16(0);
            // Valid named root compound: { "k": 1b }
            w2.write_bytes(&[0x0A, 0x00, 0x00, 0x01, 0x00, 0x01, b'k', 0x01, 0x00]);
            w2.write_u8(0xCD);
            let mut r2 = PacketReader::new(w2.as_slice());
            assert_eq!(r2.read_slot().unwrap(), None);
            assert_eq!(r2.read_u8().unwrap(), 0xCD);
            assert!(r2.is_empty());
        }

        // 3. Invalid NBT on air item (item_id == 0) is still rejected
        let bad_air = [0x00, 0x00, 0x01, 0x00, 0x00, 0x03];
        let mut r3 = PacketReader::new(&bad_air);
        assert!(matches!(r3.read_slot(), Err(ProtocolError::InvalidNbt(_))));
    }
}
