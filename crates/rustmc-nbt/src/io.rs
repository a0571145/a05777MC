//! Big-endian binary NBT reader and writer with Java Modified UTF-8, GZip, and Zlib support.

use crate::tag::{NbtCompound, NbtTag};
use flate2::read::{GzDecoder, ZlibDecoder};
use flate2::write::{GzEncoder, ZlibEncoder};
use flate2::Compression;
use std::io::{Cursor, Read, Write};

/// Maximum nesting depth allowed when decoding NBT compounds and lists.
pub const MAX_NBT_DEPTH: usize = 512;

/// Maximum decompressed payload size accepted by [`from_gzip_bytes`] and [`from_zlib_bytes`].
pub const MAX_DECOMPRESSED_NBT_BYTES: usize = 16 * 1024 * 1024;

/// Strict weighted memory budget for untrusted network NBT payloads (`2 MiB`).
pub const NETWORK_NBT_BUDGET_BYTES: usize = 2 * 1024 * 1024;
/// Strict node count budget for untrusted network NBT payloads (`65_536` nodes).
pub const NETWORK_NBT_BUDGET_NODES: usize = 65_536;

/// Default weighted memory budget for [`from_network_bytes`] / [`read_nameless_compound`] (`8 MiB`).
pub const DEFAULT_NETWORK_NBT_BUDGET_BYTES: usize = 8 * 1024 * 1024;
/// Default node count budget for [`from_network_bytes`] / [`read_nameless_compound`] (`131_072` nodes).
pub const DEFAULT_NETWORK_NBT_BUDGET_NODES: usize = 131_072;

/// Default weighted memory budget for disk/generic binary NBT payloads (`64 MiB`).
pub const DISK_NBT_BUDGET_BYTES: usize = 64 * 1024 * 1024;
/// Default node count budget for disk/generic binary NBT payloads (`2_000_000` nodes).
pub const DISK_NBT_BUDGET_NODES: usize = 2_000_000;

const ARRAY_READ_CHUNK_BYTES: usize = 4096;
const ROOT_COMPOUND_OVERHEAD: usize = std::mem::size_of::<NbtCompound>() + 64;
const LIST_ELEM_OVERHEAD: usize = std::mem::size_of::<NbtTag>();
const COMPOUND_ENTRY_OVERHEAD: usize =
    std::mem::size_of::<String>() + std::mem::size_of::<NbtTag>() + 64;

/// Memory-weighted and node-count decoding budget to defend against NBT OOM amplification.
///
/// Tracks both estimated in-memory allocation weight (`remaining_bytes`, accounting for
/// `NbtTag` enum storage, `BTreeMap` entry overhead, key strings, and payload bytes) and
/// total decoded tag count (`remaining_nodes`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct NbtBudget {
    /// Remaining weighted memory budget in bytes.
    pub remaining_bytes: usize,
    /// Remaining NBT tag node count budget.
    pub remaining_nodes: usize,
}

impl NbtBudget {
    /// Creates a custom decoding budget with explicit weighted byte and node caps.
    pub const fn new(max_bytes: usize, max_nodes: usize) -> Self {
        Self {
            remaining_bytes: max_bytes,
            remaining_nodes: max_nodes,
        }
    }

    /// Strict budget for untrusted network NBT (`2 MiB` weighted memory, `65_536` nodes).
    pub const fn network() -> Self {
        Self::new(NETWORK_NBT_BUDGET_BYTES, NETWORK_NBT_BUDGET_NODES)
    }

    /// Disk/world budget (`64 MiB` weighted memory, `2_000_000` nodes) suitable for
    /// large Anvil chunks and schematics while still capping amplification.
    pub const fn disk() -> Self {
        Self::new(DISK_NBT_BUDGET_BYTES, DISK_NBT_BUDGET_NODES)
    }

    /// Returns the remaining weighted byte budget.
    pub const fn remaining_bytes(&self) -> usize {
        self.remaining_bytes
    }

    /// Returns the remaining tag node budget.
    pub const fn remaining_nodes(&self) -> usize {
        self.remaining_nodes
    }

    /// Charges `bytes` of weighted memory against this budget.
    pub fn charge_bytes(&mut self, bytes: usize) -> Result<(), NbtError> {
        match self.remaining_bytes.checked_sub(bytes) {
            Some(rem) => {
                self.remaining_bytes = rem;
                Ok(())
            }
            None => Err(NbtError::BudgetExceeded),
        }
    }

    /// Charges one tag node and `bytes` of weighted memory against this budget.
    pub fn charge_node(&mut self, bytes: usize) -> Result<(), NbtError> {
        let Some(rem_nodes) = self.remaining_nodes.checked_sub(1) else {
            return Err(NbtError::BudgetExceeded);
        };
        let Some(rem_bytes) = self.remaining_bytes.checked_sub(bytes) else {
            return Err(NbtError::BudgetExceeded);
        };
        self.remaining_nodes = rem_nodes;
        self.remaining_bytes = rem_bytes;
        Ok(())
    }
}

impl Default for NbtBudget {
    fn default() -> Self {
        Self::disk()
    }
}

/// Errors returned while encoding or decoding binary NBT data.
#[derive(Debug, thiserror::Error)]
pub enum NbtError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected end of NBT stream")]
    UnexpectedEof,
    #[error("invalid NBT tag ID: {0}")]
    InvalidTagId(u8),
    #[error("expected root TAG_Compound (10), got tag ID {0}")]
    ExpectedRootCompound(u8),
    #[error("unexpected TAG_End")]
    UnexpectedEndTag,
    #[error("invalid Java Modified UTF-8 string: {0}")]
    InvalidModifiedUtf8(String),
    #[error("string exceeds maximum NBT length of 65535 bytes ({0} bytes)")]
    StringTooLong(usize),
    #[error("negative NBT length: {0}")]
    NegativeLength(i32),
    #[error("NBT array/list length exceeds maximum i32 length ({0})")]
    LengthTooLarge(usize),
    #[error("maximum NBT nesting depth ({0}) exceeded")]
    MaxDepthExceeded(usize),
    #[error("TAG_List contains elements of mixed types")]
    HeterogeneousList,
    #[error("TAG_List cannot contain TAG_End elements")]
    EndTagInList,
    #[error("decompressed NBT stream exceeds maximum allowed size ({0} bytes)")]
    DecompressedTooLarge(usize),
    #[error("NBT decoding memory or node budget exceeded")]
    BudgetExceeded,
}

fn map_eof(err: std::io::Error) -> NbtError {
    if err.kind() == std::io::ErrorKind::UnexpectedEof {
        NbtError::UnexpectedEof
    } else {
        NbtError::Io(err)
    }
}

/// Encodes a Rust UTF-8 string into Java Modified UTF-8 bytes.
pub fn encode_modified_utf8(s: &str) -> Result<Vec<u8>, NbtError> {
    // Modified UTF-8 is always at least as long as UTF-8 (`\0` -> 2B, supplementary -> 6B),
    // so reject oversized strings upfront before allocating `Vec::with_capacity(s.len())`.
    if s.len() > u16::MAX as usize {
        return Err(NbtError::StringTooLong(s.len()));
    }
    let mut out = Vec::with_capacity(s.len());
    for ch in s.chars() {
        let cp = ch as u32;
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
            let hi = 0xD800 + (u >> 10);
            let lo = 0xDC00 + (u & 0x3FF);
            for unit in [hi, lo] {
                out.push(0xE0 | ((unit >> 12) as u8));
                out.push(0x80 | (((unit >> 6) & 0x3F) as u8));
                out.push(0x80 | ((unit & 0x3F) as u8));
            }
        }
    }
    if out.len() > u16::MAX as usize {
        return Err(NbtError::StringTooLong(out.len()));
    }
    Ok(out)
}

/// Decodes Java Modified UTF-8 bytes into a Rust `String`.
pub fn decode_modified_utf8(bytes: &[u8]) -> Result<String, NbtError> {
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        if b0 == 0 {
            return Err(NbtError::InvalidModifiedUtf8(
                "unexpected unencoded NUL byte 0x00".to_string(),
            ));
        } else if b0 < 0x80 {
            out.push(b0 as char);
            i += 1;
        } else if (b0 & 0xE0) == 0xC0 {
            if i + 1 >= bytes.len() {
                return Err(NbtError::InvalidModifiedUtf8(
                    "truncated 2-byte sequence".to_string(),
                ));
            }
            let b1 = bytes[i + 1];
            if (b1 & 0xC0) != 0x80 {
                return Err(NbtError::InvalidModifiedUtf8(
                    "invalid 2-byte continuation byte".to_string(),
                ));
            }
            let code_unit = (((b0 & 0x1F) as u32) << 6) | ((b1 & 0x3F) as u32);
            if code_unit != 0 && code_unit < 0x80 {
                return Err(NbtError::InvalidModifiedUtf8(
                    "overlong 2-byte sequence".to_string(),
                ));
            }
            let ch = char::from_u32(code_unit).ok_or_else(|| {
                NbtError::InvalidModifiedUtf8("invalid code point in 2-byte sequence".to_string())
            })?;
            out.push(ch);
            i += 2;
        } else if (b0 & 0xF0) == 0xE0 {
            let (code_unit, next_i) = decode_three_byte_unit(bytes, i)?;
            if (0xD800..=0xDBFF).contains(&code_unit) {
                if next_i >= bytes.len() || (bytes[next_i] & 0xF0) != 0xE0 {
                    return Err(NbtError::InvalidModifiedUtf8(
                        "unpaired high surrogate".to_string(),
                    ));
                }
                let (lo_unit, after_lo) = decode_three_byte_unit(bytes, next_i)?;
                if !(0xDC00..=0xDFFF).contains(&lo_unit) {
                    return Err(NbtError::InvalidModifiedUtf8(
                        "high surrogate not followed by low surrogate".to_string(),
                    ));
                }
                let cp = 0x10000
                    + (((code_unit as u32) - 0xD800) << 10)
                    + ((lo_unit as u32) - 0xDC00);
                let ch = char::from_u32(cp).ok_or_else(|| {
                    NbtError::InvalidModifiedUtf8("invalid surrogate pair".to_string())
                })?;
                out.push(ch);
                i = after_lo;
            } else if (0xDC00..=0xDFFF).contains(&code_unit) {
                return Err(NbtError::InvalidModifiedUtf8(
                    "unpaired low surrogate".to_string(),
                ));
            } else {
                let ch = char::from_u32(code_unit as u32).ok_or_else(|| {
                    NbtError::InvalidModifiedUtf8("invalid BMP code point".to_string())
                })?;
                out.push(ch);
                i = next_i;
            }
        } else {
            return Err(NbtError::InvalidModifiedUtf8(format!(
                "invalid leading byte 0x{b0:02x}"
            )));
        }
    }
    Ok(out)
}

fn decode_three_byte_unit(bytes: &[u8], i: usize) -> Result<(u16, usize), NbtError> {
    if i + 2 >= bytes.len() {
        return Err(NbtError::InvalidModifiedUtf8(
            "truncated 3-byte sequence".to_string(),
        ));
    }
    let b0 = bytes[i];
    let b1 = bytes[i + 1];
    let b2 = bytes[i + 2];
    if (b1 & 0xC0) != 0x80 || (b2 & 0xC0) != 0x80 {
        return Err(NbtError::InvalidModifiedUtf8(
            "invalid 3-byte continuation byte".to_string(),
        ));
    }
    let unit = (((b0 & 0x0F) as u16) << 12) | (((b1 & 0x3F) as u16) << 6) | ((b2 & 0x3F) as u16);
    if unit < 0x0800 {
        return Err(NbtError::InvalidModifiedUtf8(
            "overlong 3-byte sequence".to_string(),
        ));
    }
    Ok((unit, i + 3))
}

fn read_u8<R: Read>(r: &mut R) -> Result<u8, NbtError> {
    let mut buf = [0u8; 1];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(buf[0])
}

fn read_i8<R: Read>(r: &mut R) -> Result<i8, NbtError> {
    Ok(read_u8(r)? as i8)
}

fn read_i16<R: Read>(r: &mut R) -> Result<i16, NbtError> {
    let mut buf = [0u8; 2];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(i16::from_be_bytes(buf))
}

fn read_u16<R: Read>(r: &mut R) -> Result<u16, NbtError> {
    let mut buf = [0u8; 2];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(u16::from_be_bytes(buf))
}

fn read_i32<R: Read>(r: &mut R) -> Result<i32, NbtError> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(i32::from_be_bytes(buf))
}

fn read_i64<R: Read>(r: &mut R) -> Result<i64, NbtError> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(i64::from_be_bytes(buf))
}

fn read_f32<R: Read>(r: &mut R) -> Result<f32, NbtError> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(f32::from_be_bytes(buf))
}

fn read_f64<R: Read>(r: &mut R) -> Result<f64, NbtError> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf).map_err(map_eof)?;
    Ok(f64::from_be_bytes(buf))
}

#[inline(never)]
fn read_string<R: Read>(
    r: &mut R,
    budget: &mut NbtBudget,
    scratch: &mut [u8],
) -> Result<String, NbtError> {
    let len = read_u16(r)? as usize;
    budget.charge_bytes(len)?;
    if len == 0 {
        return Ok(String::new());
    }
    if len <= scratch.len() {
        r.read_exact(&mut scratch[..len]).map_err(map_eof)?;
        decode_modified_utf8(&scratch[..len])
    } else {
        let mut buf = vec![0u8; len];
        r.read_exact(&mut buf).map_err(map_eof)?;
        decode_modified_utf8(&buf)
    }
}

fn read_compound_payload<R: Read>(
    r: &mut R,
    depth: usize,
    budget: &mut NbtBudget,
    scratch: &mut [u8],
) -> Result<NbtCompound, NbtError> {
    if depth > MAX_NBT_DEPTH {
        return Err(NbtError::MaxDepthExceeded(MAX_NBT_DEPTH));
    }
    let mut compound = NbtCompound::new();
    loop {
        let tag_id = read_u8(r)?;
        if tag_id == 0 {
            break;
        }
        budget.charge_node(COMPOUND_ENTRY_OVERHEAD)?;
        let name = read_string(r, budget, scratch)?;
        let tag = read_tag_payload(r, tag_id, depth + 1, budget, scratch)?;
        compound.insert(name, tag);
    }
    Ok(compound)
}

fn read_tag_payload<R: Read>(
    r: &mut R,
    tag_id: u8,
    depth: usize,
    budget: &mut NbtBudget,
    scratch: &mut [u8],
) -> Result<NbtTag, NbtError> {
    if depth > MAX_NBT_DEPTH {
        return Err(NbtError::MaxDepthExceeded(MAX_NBT_DEPTH));
    }
    match tag_id {
        0 => Err(NbtError::UnexpectedEndTag),
        1 => Ok(NbtTag::Byte(read_i8(r)?)),
        2 => Ok(NbtTag::Short(read_i16(r)?)),
        3 => Ok(NbtTag::Int(read_i32(r)?)),
        4 => Ok(NbtTag::Long(read_i64(r)?)),
        5 => Ok(NbtTag::Float(read_f32(r)?)),
        6 => Ok(NbtTag::Double(read_f64(r)?)),
        7 => {
            let len = read_i32(r)?;
            if len < 0 {
                return Err(NbtError::NegativeLength(len));
            }
            Ok(NbtTag::ByteArray(read_byte_array(
                r,
                len as usize,
                budget,
                scratch,
            )?))
        }
        8 => Ok(NbtTag::String(read_string(r, budget, scratch)?)),
        9 => {
            let elem_id = read_u8(r)?;
            let len = read_i32(r)?;
            if len < 0 {
                return Err(NbtError::NegativeLength(len));
            }
            if len > 0 && elem_id == 0 {
                return Err(NbtError::EndTagInList);
            }
            if elem_id > 12 {
                return Err(NbtError::InvalidTagId(elem_id));
            }
            let count = len as usize;
            let min_bytes = count.saturating_mul(LIST_ELEM_OVERHEAD);
            if count > budget.remaining_nodes || min_bytes > budget.remaining_bytes {
                return Err(NbtError::BudgetExceeded);
            }
            let mut list = Vec::with_capacity(count.min(512));
            for _ in 0..count {
                budget.charge_node(LIST_ELEM_OVERHEAD)?;
                list.push(read_tag_payload(r, elem_id, depth + 1, budget, scratch)?);
            }
            Ok(NbtTag::List(list))
        }
        10 => Ok(NbtTag::Compound(read_compound_payload(
            r, depth, budget, scratch,
        )?)),
        11 => {
            let len = read_i32(r)?;
            if len < 0 {
                return Err(NbtError::NegativeLength(len));
            }
            Ok(NbtTag::IntArray(read_int_array(
                r,
                len as usize,
                budget,
                scratch,
            )?))
        }
        12 => {
            let len = read_i32(r)?;
            if len < 0 {
                return Err(NbtError::NegativeLength(len));
            }
            Ok(NbtTag::LongArray(read_long_array(
                r,
                len as usize,
                budget,
                scratch,
            )?))
        }
        other => Err(NbtError::InvalidTagId(other)),
    }
}

#[inline(never)]
fn read_byte_array<R: Read>(
    r: &mut R,
    count: usize,
    budget: &mut NbtBudget,
    scratch: &mut [u8],
) -> Result<Vec<i8>, NbtError> {
    let chunk_cap = scratch.len().max(1);
    let mut out = Vec::with_capacity(count.min(chunk_cap).min(budget.remaining_bytes));
    let mut remaining = count;
    while remaining > 0 {
        let chunk_len = remaining.min(chunk_cap);
        r.read_exact(&mut scratch[..chunk_len]).map_err(map_eof)?;
        budget.charge_bytes(chunk_len)?;
        out.extend(scratch[..chunk_len].iter().map(|&b| b as i8));
        remaining -= chunk_len;
    }
    Ok(out)
}

#[inline(never)]
fn read_int_array<R: Read>(
    r: &mut R,
    count: usize,
    budget: &mut NbtBudget,
    scratch: &mut [u8],
) -> Result<Vec<i32>, NbtError> {
    let chunk_elems = (scratch.len() / 4).max(1);
    let mut out = Vec::with_capacity(count.min(chunk_elems).min(budget.remaining_bytes / 4));
    let mut remaining = count;
    while remaining > 0 {
        let elems = remaining.min(chunk_elems);
        let byte_len = elems * 4;
        r.read_exact(&mut scratch[..byte_len]).map_err(map_eof)?;
        budget.charge_bytes(byte_len)?;
        for chunk in scratch[..byte_len].as_chunks::<4>().0 {
            out.push(i32::from_be_bytes(*chunk));
        }
        remaining -= elems;
    }
    Ok(out)
}

#[inline(never)]
fn read_long_array<R: Read>(
    r: &mut R,
    count: usize,
    budget: &mut NbtBudget,
    scratch: &mut [u8],
) -> Result<Vec<i64>, NbtError> {
    let chunk_elems = (scratch.len() / 8).max(1);
    let mut out = Vec::with_capacity(count.min(chunk_elems).min(budget.remaining_bytes / 8));
    let mut remaining = count;
    while remaining > 0 {
        let elems = remaining.min(chunk_elems);
        let byte_len = elems * 8;
        r.read_exact(&mut scratch[..byte_len]).map_err(map_eof)?;
        budget.charge_bytes(byte_len)?;
        for chunk in scratch[..byte_len].as_chunks::<8>().0 {
            out.push(i64::from_be_bytes(*chunk));
        }
        remaining -= elems;
    }
    Ok(out)
}

fn checked_nbt_len(len: usize) -> Result<i32, NbtError> {
    i32::try_from(len).map_err(|_| NbtError::LengthTooLarge(len))
}

fn write_string<W: Write>(w: &mut W, s: &str) -> Result<(), NbtError> {
    let bytes = s.as_bytes();
    if bytes.is_ascii() && !bytes.contains(&0) {
        let len = u16::try_from(bytes.len()).map_err(|_| NbtError::StringTooLong(bytes.len()))?;
        w.write_all(&len.to_be_bytes())?;
        w.write_all(bytes)?;
        return Ok(());
    }
    let encoded = encode_modified_utf8(s)?;
    let len = u16::try_from(encoded.len()).map_err(|_| NbtError::StringTooLong(encoded.len()))?;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(&encoded)?;
    Ok(())
}

#[inline(never)]
fn write_byte_array<W: Write>(w: &mut W, arr: &[i8]) -> Result<(), NbtError> {
    let len = checked_nbt_len(arr.len())?;
    w.write_all(&len.to_be_bytes())?;
    let mut buf = [0u8; ARRAY_READ_CHUNK_BYTES];
    for chunk in arr.chunks(ARRAY_READ_CHUNK_BYTES) {
        for (dst, &src) in buf.iter_mut().zip(chunk) {
            *dst = src as u8;
        }
        w.write_all(&buf[..chunk.len()])?;
    }
    Ok(())
}

fn write_compound_payload<W: Write>(
    w: &mut W,
    compound: &NbtCompound,
    depth: usize,
) -> Result<(), NbtError> {
    if depth > MAX_NBT_DEPTH {
        return Err(NbtError::MaxDepthExceeded(MAX_NBT_DEPTH));
    }
    for (name, tag) in compound.iter() {
        let id = tag.tag_id();
        if id == 0 {
            return Err(NbtError::UnexpectedEndTag);
        }
        w.write_all(&[id])?;
        write_string(w, name)?;
        write_tag_payload(w, tag, depth + 1)?;
    }
    w.write_all(&[0])?;
    Ok(())
}

fn write_tag_payload<W: Write>(w: &mut W, tag: &NbtTag, depth: usize) -> Result<(), NbtError> {
    if depth > MAX_NBT_DEPTH {
        return Err(NbtError::MaxDepthExceeded(MAX_NBT_DEPTH));
    }
    match tag {
        NbtTag::End => Err(NbtError::UnexpectedEndTag),
        NbtTag::Byte(v) => Ok(w.write_all(&[*v as u8])?),
        NbtTag::Short(v) => Ok(w.write_all(&v.to_be_bytes())?),
        NbtTag::Int(v) => Ok(w.write_all(&v.to_be_bytes())?),
        NbtTag::Long(v) => Ok(w.write_all(&v.to_be_bytes())?),
        NbtTag::Float(v) => Ok(w.write_all(&v.to_be_bytes())?),
        NbtTag::Double(v) => Ok(w.write_all(&v.to_be_bytes())?),
        NbtTag::ByteArray(arr) => write_byte_array(w, arr),
        NbtTag::String(s) => write_string(w, s),
        NbtTag::List(items) => {
            if items.is_empty() {
                w.write_all(&[0])?;
                w.write_all(&0i32.to_be_bytes())?;
                return Ok(());
            }
            let len = checked_nbt_len(items.len())?;
            let elem_id = items[0].tag_id();
            if elem_id == 0 {
                return Err(NbtError::EndTagInList);
            }
            for item in items {
                if item.tag_id() != elem_id {
                    return Err(NbtError::HeterogeneousList);
                }
            }
            w.write_all(&[elem_id])?;
            w.write_all(&len.to_be_bytes())?;
            for item in items {
                write_tag_payload(w, item, depth + 1)?;
            }
            Ok(())
        }
        NbtTag::Compound(c) => write_compound_payload(w, c, depth),
        NbtTag::IntArray(arr) => {
            let len = checked_nbt_len(arr.len())?;
            w.write_all(&len.to_be_bytes())?;
            for &v in arr {
                w.write_all(&v.to_be_bytes())?;
            }
            Ok(())
        }
        NbtTag::LongArray(arr) => {
            let len = checked_nbt_len(arr.len())?;
            w.write_all(&len.to_be_bytes())?;
            for &v in arr {
                w.write_all(&v.to_be_bytes())?;
            }
            Ok(())
        }
    }
}

/// Reads a named root `TAG_Compound` from a binary NBT stream, enforcing `budget`.
pub fn read_named_tag_with_budget<R: Read>(
    reader: &mut R,
    budget: &mut NbtBudget,
) -> Result<(String, NbtCompound), NbtError> {
    let root_id = read_u8(reader)?;
    if root_id != 10 {
        return Err(NbtError::ExpectedRootCompound(root_id));
    }
    budget.charge_node(ROOT_COMPOUND_OVERHEAD)?;
    let mut scratch = [0u8; ARRAY_READ_CHUNK_BYTES];
    let name = read_string(reader, budget, &mut scratch)?;
    let compound = read_compound_payload(reader, 0, budget, &mut scratch)?;
    Ok((name, compound))
}

/// Reads a named root `TAG_Compound` from a binary NBT stream using [`NbtBudget::disk()`].
pub fn read_named_compound<R: Read>(reader: &mut R) -> Result<(String, NbtCompound), NbtError> {
    let mut budget = NbtBudget::disk();
    read_named_tag_with_budget(reader, &mut budget)
}

/// Writes a named root `TAG_Compound` to a binary NBT stream.
pub fn write_named_compound<W: Write>(
    writer: &mut W,
    name: &str,
    compound: &NbtCompound,
) -> Result<(), NbtError> {
    writer.write_all(&[10])?;
    write_string(writer, name)?;
    write_compound_payload(writer, compound, 0)?;
    Ok(())
}

/// Reads a nameless root `TAG_Compound` (Minecraft 1.20.2+ Network NBT) from a binary stream,
/// enforcing `budget`.
pub fn read_network_tag_with_budget<R: Read>(
    reader: &mut R,
    budget: &mut NbtBudget,
) -> Result<NbtCompound, NbtError> {
    let root_id = read_u8(reader)?;
    if root_id != 10 {
        return Err(NbtError::ExpectedRootCompound(root_id));
    }
    budget.charge_node(ROOT_COMPOUND_OVERHEAD)?;
    let mut scratch = [0u8; ARRAY_READ_CHUNK_BYTES];
    read_compound_payload(reader, 0, budget, &mut scratch)
}

/// Reads a nameless root `TAG_Compound` (Minecraft 1.20.2+ Network NBT) from a binary stream,
/// enforcing the default network decoding budget (`8 MiB` weighted / `131_072` nodes).
pub fn read_nameless_compound<R: Read>(reader: &mut R) -> Result<NbtCompound, NbtError> {
    let mut budget = NbtBudget::new(
        DEFAULT_NETWORK_NBT_BUDGET_BYTES,
        DEFAULT_NETWORK_NBT_BUDGET_NODES,
    );
    read_network_tag_with_budget(reader, &mut budget)
}

/// Writes a nameless root `TAG_Compound` (Minecraft 1.20.2+ Network NBT) to a binary stream.
pub fn write_nameless_compound<W: Write>(
    writer: &mut W,
    compound: &NbtCompound,
) -> Result<(), NbtError> {
    writer.write_all(&[10])?;
    write_compound_payload(writer, compound, 0)?;
    Ok(())
}

/// Parses an uncompressed binary NBT slice into `(root_name, NbtCompound)` with an explicit `budget`.
pub fn from_bytes_with_budget(
    bytes: &[u8],
    mut budget: NbtBudget,
) -> Result<(String, NbtCompound), NbtError> {
    let mut cursor = Cursor::new(bytes);
    read_named_tag_with_budget(&mut cursor, &mut budget)
}

/// Parses an uncompressed binary NBT slice into `(root_name, NbtCompound)` using [`NbtBudget::disk()`].
pub fn from_bytes(bytes: &[u8]) -> Result<(String, NbtCompound), NbtError> {
    from_bytes_with_budget(bytes, NbtBudget::disk())
}

/// Serializes `(name, compound)` into uncompressed big-endian binary NBT bytes.
pub fn to_bytes(name: &str, compound: &NbtCompound) -> Result<Vec<u8>, NbtError> {
    let mut out = Vec::new();
    write_named_compound(&mut out, name, compound)?;
    Ok(out)
}

/// Parses an uncompressed Minecraft 1.20.2+ Network NBT slice into an [`NbtCompound`]
/// with an explicit `budget`.
pub fn from_network_bytes_with_budget(
    bytes: &[u8],
    mut budget: NbtBudget,
) -> Result<NbtCompound, NbtError> {
    let mut cursor = Cursor::new(bytes);
    read_network_tag_with_budget(&mut cursor, &mut budget)
}

/// Parses an uncompressed Minecraft 1.20.2+ Network NBT slice into an [`NbtCompound`],
/// enforcing the default network decoding budget (`8 MiB` weighted / `131_072` nodes).
pub fn from_network_bytes(bytes: &[u8]) -> Result<NbtCompound, NbtError> {
    from_network_bytes_with_budget(
        bytes,
        NbtBudget::new(
            DEFAULT_NETWORK_NBT_BUDGET_BYTES,
            DEFAULT_NETWORK_NBT_BUDGET_NODES,
        ),
    )
}

/// Serializes an [`NbtCompound`] into uncompressed Minecraft 1.20.2+ Network NBT bytes.
pub fn to_network_bytes(compound: &NbtCompound) -> Result<Vec<u8>, NbtError> {
    let mut out = Vec::new();
    write_nameless_compound(&mut out, compound)?;
    Ok(out)
}

struct BoundedReader<R> {
    inner: R,
    max_bytes: usize,
    total_read: usize,
    exceeded: bool,
}

impl<R: Read> Read for BoundedReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let remaining = self.max_bytes.saturating_sub(self.total_read);
        if remaining == 0 {
            let mut probe = [0u8; 1];
            let n = self.inner.read(&mut probe)?;
            if n > 0 {
                self.exceeded = true;
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "decompressed NBT exceeds limit",
                ));
            }
            return Ok(0);
        }
        let cap = buf.len().min(remaining);
        let n = self.inner.read(&mut buf[..cap])?;
        self.total_read += n;
        Ok(n)
    }
}

/// Decompresses a GZip-compressed NBT payload and parses `(root_name, NbtCompound)`,
/// enforcing [`MAX_DECOMPRESSED_NBT_BYTES`] and [`NbtBudget::disk()`].
pub fn from_gzip_bytes(bytes: &[u8]) -> Result<(String, NbtCompound), NbtError> {
    from_gzip_bytes_with_limit(bytes, MAX_DECOMPRESSED_NBT_BYTES)
}

/// Decompresses a GZip-compressed NBT payload with a custom decompressed byte cap
/// and [`NbtBudget::disk()`].
pub fn from_gzip_bytes_with_limit(
    bytes: &[u8],
    max_decompressed_bytes: usize,
) -> Result<(String, NbtCompound), NbtError> {
    from_gzip_bytes_with_budget(bytes, max_decompressed_bytes, NbtBudget::disk())
}

/// Decompresses a GZip-compressed NBT payload with custom decompressed byte cap and `budget`.
pub fn from_gzip_bytes_with_budget(
    bytes: &[u8],
    max_decompressed_bytes: usize,
    mut budget: NbtBudget,
) -> Result<(String, NbtCompound), NbtError> {
    let mut reader = BoundedReader {
        inner: GzDecoder::new(bytes),
        max_bytes: max_decompressed_bytes,
        total_read: 0,
        exceeded: false,
    };
    match read_named_tag_with_budget(&mut reader, &mut budget) {
        Ok(res) => Ok(res),
        Err(err) => {
            if reader.exceeded {
                Err(NbtError::DecompressedTooLarge(max_decompressed_bytes))
            } else {
                Err(err)
            }
        }
    }
}

/// Serializes `(name, compound)` into GZip-compressed NBT bytes.
pub fn to_gzip_bytes(name: &str, compound: &NbtCompound) -> Result<Vec<u8>, NbtError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    write_named_compound(&mut encoder, name, compound)?;
    Ok(encoder.finish()?)
}

/// Decompresses a Zlib-compressed NBT payload and parses `(root_name, NbtCompound)`,
/// enforcing [`MAX_DECOMPRESSED_NBT_BYTES`] and [`NbtBudget::disk()`].
pub fn from_zlib_bytes(bytes: &[u8]) -> Result<(String, NbtCompound), NbtError> {
    from_zlib_bytes_with_limit(bytes, MAX_DECOMPRESSED_NBT_BYTES)
}

/// Decompresses a Zlib-compressed NBT payload with a custom decompressed byte cap
/// and [`NbtBudget::disk()`].
pub fn from_zlib_bytes_with_limit(
    bytes: &[u8],
    max_decompressed_bytes: usize,
) -> Result<(String, NbtCompound), NbtError> {
    from_zlib_bytes_with_budget(bytes, max_decompressed_bytes, NbtBudget::disk())
}

/// Decompresses a Zlib-compressed NBT payload with custom decompressed byte cap and `budget`.
pub fn from_zlib_bytes_with_budget(
    bytes: &[u8],
    max_decompressed_bytes: usize,
    mut budget: NbtBudget,
) -> Result<(String, NbtCompound), NbtError> {
    let mut reader = BoundedReader {
        inner: ZlibDecoder::new(bytes),
        max_bytes: max_decompressed_bytes,
        total_read: 0,
        exceeded: false,
    };
    match read_named_tag_with_budget(&mut reader, &mut budget) {
        Ok(res) => Ok(res),
        Err(err) => {
            if reader.exceeded {
                Err(NbtError::DecompressedTooLarge(max_decompressed_bytes))
            } else {
                Err(err)
            }
        }
    }
}

/// Serializes `(name, compound)` into Zlib-compressed NBT bytes.
pub fn to_zlib_bytes(name: &str, compound: &NbtCompound) -> Result<Vec<u8>, NbtError> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    write_named_compound(&mut encoder, name, compound)?;
    Ok(encoder.finish()?)
}
