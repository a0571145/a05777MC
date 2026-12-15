//! Minecraft 1.8.9 packet framing, zlib threshold compression, AES-128/CFB8 stream
//! encryption, and async [`MinecraftStream`] wrapper.

use crate::error::ProtocolError;
use crate::packets::{PacketDecode, PacketEncode};
use crate::varint::{peek_varint, varint_len, write_varint, PacketReader};
use aes::Aes128;
use bytes::{Buf, BufMut, Bytes, BytesMut};
use cipher::generic_array::GenericArray;
use cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::cell::RefCell;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum uncompressed or decompressed packet size (8 MiB, matching vanilla 1.17.1+
/// `CompressionDecoder.MAXIMUM_UNCOMPRESSED_LENGTH`).
pub const MAX_PACKET_SIZE: usize = 8 * 1024 * 1024;

/// Maximum outer wire frame size (`2^21 - 1 = 2_097_151` bytes, matching Minecraft's 3-byte
/// `VarInt21FrameDecoder` wire limit).
pub const MAX_WIRE_FRAME_SIZE: usize = 2_097_151;

const TLS_SCRATCH_SHRINK_THRESHOLD: usize = 256 * 1024;
const TLS_SCRATCH_IDLE_CAP: usize = 16 * 1024;
const WRITE_BUF_SHRINK_THRESHOLD: usize = 32 * 1024;
const WRITE_BUF_IDLE_CAP: usize = 8192;
const READ_BUF_SHRINK_THRESHOLD: usize = 16 * 1024;
const READ_BUF_IDLE_CAP: usize = 4096;

thread_local! {
    static TLS_COMPRESS: RefCell<Compress> =
        RefCell::new(Compress::new(Compression::fast(), true));
    static TLS_DECOMPRESS: RefCell<Decompress> = RefCell::new(Decompress::new(true));
    static TLS_SCRATCH: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

#[inline]
fn write_varint_slice(buf: &mut [u8; 5], value: i32) -> usize {
    let mut val = value as u32;
    let mut i = 0usize;
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        buf[i] = byte;
        i += 1;
        if val == 0 {
            return i;
        }
    }
}

#[inline]
fn maybe_shrink_scratch(buf: &mut Vec<u8>) {
    buf.clear();
    if buf.capacity() > TLS_SCRATCH_SHRINK_THRESHOLD {
        *buf = Vec::with_capacity(TLS_SCRATCH_IDLE_CAP);
    }
}

fn compress_two_slices(a: &[u8], b: &[u8], out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    out.clear();
    let initial = (a.len() + b.len()).clamp(64, 65_536);
    if out.capacity() < initial {
        out.reserve(initial);
    }

    TLS_COMPRESS.with(|cell| {
        let mut comp = cell.borrow_mut();
        comp.reset();

        for slice in [a, b] {
            let mut pos = 0usize;
            while pos < slice.len() {
                if out.capacity() - out.len() < 256 {
                    let grow = out.len().clamp(1024, 65_536);
                    out.reserve(grow);
                }
                let before_in = comp.total_in();
                let before_out = comp.total_out();
                let status = comp
                    .compress_vec(&slice[pos..], out, FlushCompress::None)
                    .map_err(|e| ProtocolError::Io(std::io::Error::other(e)))?;
                let consumed = (comp.total_in() - before_in) as usize;
                let produced = (comp.total_out() - before_out) as usize;
                pos += consumed;
                if status == Status::BufError || (consumed == 0 && produced == 0) {
                    let grow = out.len().clamp(4096, 65_536);
                    out.reserve((out.capacity() - out.len()).saturating_add(grow));
                }
            }
        }

        loop {
            if out.capacity() - out.len() < 256 {
                let grow = out.len().clamp(1024, 65_536);
                out.reserve(grow);
            }
            let before_out = comp.total_out();
            let status = comp
                .compress_vec(&[], out, FlushCompress::Finish)
                .map_err(|e| ProtocolError::Io(std::io::Error::other(e)))?;
            let produced = (comp.total_out() - before_out) as usize;
            match status {
                Status::StreamEnd => break,
                Status::Ok | Status::BufError => {
                    if produced == 0 {
                        let grow = out.len().clamp(4096, 65_536);
                        out.reserve((out.capacity() - out.len()).saturating_add(grow));
                    }
                }
            }
        }
        Ok(())
    })
}

fn decompress_exact_bounded(
    input: &[u8],
    expected_len: usize,
    max_size: usize,
) -> Result<Vec<u8>, ProtocolError> {
    if expected_len > max_size {
        return Err(ProtocolError::DecompressedTooLarge {
            size: expected_len,
            max: max_size,
        });
    }
    let limit = expected_len.saturating_add(1);
    let mut out = Vec::with_capacity(expected_len.min(65_536));
    let mut chunk = [0u8; 8192];

    TLS_DECOMPRESS.with(|cell| {
        let mut decomp = cell.borrow_mut();
        decomp.reset(true);

        let mut in_pos = 0usize;
        loop {
            if out.len() >= limit {
                break;
            }
            let chunk_cap = chunk.len().min(limit - out.len());
            let before_in = decomp.total_in();
            let before_out = decomp.total_out();
            let status = decomp
                .decompress(&input[in_pos..], &mut chunk[..chunk_cap], FlushDecompress::Sync)
                .map_err(|e| {
                    ProtocolError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                })?;
            let consumed = (decomp.total_in() - before_in) as usize;
            let produced = (decomp.total_out() - before_out) as usize;
            in_pos += consumed;
            if produced > 0 {
                out.extend_from_slice(&chunk[..produced]);
            }
            match status {
                Status::StreamEnd => break,
                Status::Ok | Status::BufError => {
                    if out.len() >= limit {
                        break;
                    }
                    if consumed == 0 && produced == 0 {
                        return Err(ProtocolError::Io(std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "truncated or corrupt zlib packet stream",
                        )));
                    }
                }
            }
        }
        Ok(())
    })?;

    if out.len() > max_size {
        return Err(ProtocolError::DecompressedTooLarge {
            size: out.len(),
            max: max_size,
        });
    }
    if out.len() != expected_len {
        return Err(ProtocolError::InvalidFrame(format!(
            "decompressed length {} does not match header data_length {}",
            out.len(),
            expected_len
        )));
    }
    Ok(out)
}

fn encode_unencrypted_frame_into(
    compression_threshold: Option<i32>,
    max_outbound_packet_size: usize,
    packet_id: i32,
    payload: &[u8],
    dst: &mut BytesMut,
) -> Result<(), ProtocolError> {
    let mut id_buf = [0u8; 5];
    let id_len = write_varint_slice(&mut id_buf, packet_id);
    let raw_len = id_len
        .checked_add(payload.len())
        .ok_or(ProtocolError::PacketTooLarge {
            size: usize::MAX,
            max: max_outbound_packet_size,
        })?;
    if raw_len > max_outbound_packet_size {
        return Err(ProtocolError::PacketTooLarge {
            size: raw_len,
            max: max_outbound_packet_size,
        });
    }

    let max_wire_size = max_outbound_packet_size.min(MAX_WIRE_FRAME_SIZE);

    match compression_threshold {
        None => {
            if raw_len > max_wire_size {
                return Err(ProtocolError::PacketTooLarge {
                    size: raw_len,
                    max: max_wire_size,
                });
            }
            let body_len = raw_len as i32;
            dst.reserve(varint_len(body_len) + raw_len);
            write_varint(dst, body_len);
            dst.put_slice(&id_buf[..id_len]);
            dst.put_slice(payload);
            Ok(())
        }
        Some(threshold) if raw_len < threshold as usize => {
            let body_len_usize = 1 + raw_len;
            if body_len_usize > max_wire_size {
                return Err(ProtocolError::PacketTooLarge {
                    size: body_len_usize,
                    max: max_wire_size,
                });
            }
            let body_len = body_len_usize as i32;
            dst.reserve(varint_len(body_len) + body_len_usize);
            write_varint(dst, body_len);
            dst.put_u8(0);
            dst.put_slice(&id_buf[..id_len]);
            dst.put_slice(payload);
            Ok(())
        }
        Some(_) => {
            let data_len = i32::try_from(raw_len).map_err(|_| ProtocolError::PacketTooLarge {
                size: raw_len,
                max: max_outbound_packet_size,
            })?;
            TLS_SCRATCH.with(|scratch_cell| {
                let mut compressed = scratch_cell.borrow_mut();
                if let Err(err) = compress_two_slices(&id_buf[..id_len], payload, &mut compressed) {
                    maybe_shrink_scratch(&mut compressed);
                    return Err(err);
                }
                let body_len_usize = varint_len(data_len) + compressed.len();
                if body_len_usize > max_wire_size {
                    maybe_shrink_scratch(&mut compressed);
                    return Err(ProtocolError::PacketTooLarge {
                        size: body_len_usize,
                        max: max_wire_size,
                    });
                }
                let body_len = body_len_usize as i32;
                dst.reserve(varint_len(body_len) + body_len_usize);
                write_varint(dst, body_len);
                write_varint(dst, data_len);
                dst.put_slice(&compressed);
                maybe_shrink_scratch(&mut compressed);
                Ok(())
            })
        }
    }
}

/// Appends `(packet_id, payload)` as an unencrypted, ready-to-send wire frame directly into `dst`
/// with `VarInt` length prefix and optional zlib compression applied via the thread-local
/// pooled compressor, enforcing `max_outbound_packet_size` as the maximum uncompressed packet
/// size (and `min(max_outbound_packet_size, MAX_WIRE_FRAME_SIZE)` as the maximum wire frame size).
///
/// Pass `compression_threshold < 0` to disable compression (matching [`PacketCodec::set_compression`]).
/// Leaves `dst` unmodified on error.
pub fn try_preframe_packet_into_with_limit(
    compression_threshold: i32,
    max_outbound_packet_size: usize,
    packet_id: i32,
    payload: &[u8],
    dst: &mut BytesMut,
) -> Result<(), ProtocolError> {
    let threshold = (compression_threshold >= 0).then_some(compression_threshold);
    let max_outbound = max_outbound_packet_size.min(i32::MAX as usize);
    let start = dst.len();
    if let Err(err) =
        encode_unencrypted_frame_into(threshold, max_outbound, packet_id, payload, dst)
    {
        dst.truncate(start);
        return Err(err);
    }
    Ok(())
}

/// Appends `(packet_id, payload)` as an unencrypted, ready-to-send wire frame directly into `dst`
/// with `VarInt` length prefix and optional zlib compression applied via the thread-local
/// pooled compressor.
///
/// Pass `compression_threshold < 0` to disable compression (matching [`PacketCodec::set_compression`]).
/// Leaves `dst` unmodified on error.
pub fn try_preframe_packet_into(
    compression_threshold: i32,
    packet_id: i32,
    payload: &[u8],
    dst: &mut BytesMut,
) -> Result<(), ProtocolError> {
    try_preframe_packet_into_with_limit(
        compression_threshold,
        MAX_PACKET_SIZE,
        packet_id,
        payload,
        dst,
    )
}

/// Encodes `(packet_id, payload)` into an unencrypted, ready-to-send wire frame (`Bytes`)
/// with `VarInt` length prefix and optional zlib compression applied via the thread-local
/// pooled compressor, enforcing `max_outbound_packet_size`.
///
/// Pass `compression_threshold < 0` to disable compression (matching [`PacketCodec::set_compression`]).
pub fn try_preframe_packet_with_limit(
    compression_threshold: i32,
    max_outbound_packet_size: usize,
    packet_id: i32,
    payload: &[u8],
) -> Result<Bytes, ProtocolError> {
    let mut dst = BytesMut::new();
    try_preframe_packet_into_with_limit(
        compression_threshold,
        max_outbound_packet_size,
        packet_id,
        payload,
        &mut dst,
    )?;
    Ok(dst.freeze())
}

/// Encodes `(packet_id, payload)` into an unencrypted, ready-to-send wire frame (`Bytes`)
/// with `VarInt` length prefix and optional zlib compression applied via the thread-local
/// pooled compressor.
///
/// Pass `compression_threshold < 0` to disable compression (matching [`PacketCodec::set_compression`]).
pub fn try_preframe_packet(
    compression_threshold: i32,
    packet_id: i32,
    payload: &[u8],
) -> Result<Bytes, ProtocolError> {
    try_preframe_packet_with_limit(compression_threshold, MAX_PACKET_SIZE, packet_id, payload)
}

/// Encodes `(packet_id, payload)` into an unencrypted, ready-to-send wire frame (`Bytes`)
/// with `VarInt` length prefix and optional zlib compression applied via the thread-local
/// pooled compressor.
///
/// Pass `compression_threshold < 0` to disable compression. Returns an empty [`Bytes`] if the
/// packet exceeds [`MAX_PACKET_SIZE`] or [`MAX_WIRE_FRAME_SIZE`]; use [`try_preframe_packet`]
/// if explicit error handling is needed.
pub fn preframe_packet(compression_threshold: i32, packet_id: i32, payload: &[u8]) -> Bytes {
    try_preframe_packet(compression_threshold, packet_id, payload).unwrap_or_default()
}

type Aes128Cfb8Enc = cfb8::Encryptor<Aes128>;
type Aes128Cfb8Dec = cfb8::Decryptor<Aes128>;

/// Stateful Minecraft 1.8.9 binary frame codec handling framing, zlib compression, and AES-128/CFB8.
pub struct PacketCodec {
    compression_threshold: Option<i32>,
    encryptor: Option<Aes128Cfb8Enc>,
    decryptor: Option<Aes128Cfb8Dec>,
    max_inbound_packet_size: usize,
    max_outbound_packet_size: usize,
}

impl Default for PacketCodec {
    fn default() -> Self {
        Self::new()
    }
}

impl PacketCodec {
    /// Creates a new [`PacketCodec`] with no compression and no encryption.
    pub fn new() -> Self {
        Self {
            compression_threshold: None,
            encryptor: None,
            decryptor: None,
            max_inbound_packet_size: MAX_PACKET_SIZE,
            max_outbound_packet_size: MAX_PACKET_SIZE,
        }
    }

    /// Configures zlib compression threshold (`threshold >= 0` enables; `< 0` disables).
    pub fn set_compression(&mut self, threshold: i32) {
        if threshold >= 0 {
            self.compression_threshold = Some(threshold);
        } else {
            self.compression_threshold = None;
        }
    }

    /// Returns the active compression threshold, if enabled.
    pub const fn compression_threshold(&self) -> Option<i32> {
        self.compression_threshold
    }

    /// Enables AES-128/CFB8 stream encryption using `secret` as both key and IV (`1.8.9–26.3`).
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.enable_encryption_with_keys(secret, secret, secret, secret);
    }

    /// Enables AES-128/CFB8 stream encryption with distinct outbound (encrypt) and inbound
    /// (decrypt) keys and IVs (`26.4+` `SessionKeyExchange` + `StreamCryptoUtils$IVGenerator`).
    pub fn enable_encryption_with_keys(
        &mut self,
        encrypt_key: &[u8; 16],
        encrypt_iv: &[u8; 16],
        decrypt_key: &[u8; 16],
        decrypt_iv: &[u8; 16],
    ) {
        self.encryptor = Some(Aes128Cfb8Enc::new(encrypt_key.into(), encrypt_iv.into()));
        self.decryptor = Some(Aes128Cfb8Dec::new(decrypt_key.into(), decrypt_iv.into()));
    }

    /// Enables ONLY inbound AES-128/CFB8 decryption (used by `26.4+` clients between receiving
    /// `ApplyOptions` and sending `OptionsApplied`).
    pub fn enable_inbound_encryption(&mut self, decrypt_key: &[u8; 16], decrypt_iv: &[u8; 16]) {
        self.decryptor = Some(Aes128Cfb8Dec::new(decrypt_key.into(), decrypt_iv.into()));
    }

    /// Enables ONLY outbound AES-128/CFB8 encryption (used by `26.4+` clients immediately after
    /// sending `OptionsApplied`).
    pub fn enable_outbound_encryption(&mut self, encrypt_key: &[u8; 16], encrypt_iv: &[u8; 16]) {
        self.encryptor = Some(Aes128Cfb8Enc::new(encrypt_key.into(), encrypt_iv.into()));
    }

    /// Returns `true` if AES-128/CFB8 encryption is active.
    pub const fn is_encrypted(&self) -> bool {
        self.encryptor.is_some() && self.decryptor.is_some()
    }

    /// Overrides the maximum allowed packet/decompressed size in bytes for both inbound and
    /// outbound frames (clamped to `<= i32::MAX`).
    pub fn set_max_packet_size(&mut self, max_size: usize) {
        let clamped = max_size.min(i32::MAX as usize);
        self.max_inbound_packet_size = clamped;
        self.max_outbound_packet_size = clamped;
    }

    /// Overrides the maximum allowed inbound wire/decompressed packet size in bytes.
    pub fn set_max_inbound_packet_size(&mut self, max_size: usize) {
        self.max_inbound_packet_size = max_size.min(i32::MAX as usize);
    }

    /// Overrides the maximum allowed outbound uncompressed packet size in bytes.
    pub fn set_max_outbound_packet_size(&mut self, max_size: usize) {
        self.max_outbound_packet_size = max_size.min(i32::MAX as usize);
    }

    /// Decrypts incoming wire bytes in-place if encryption is enabled.
    pub fn decrypt_in_place(&mut self, buf: &mut [u8]) {
        if let Some(dec) = &mut self.decryptor {
            for byte in buf.iter_mut() {
                dec.decrypt_block_mut(GenericArray::from_mut_slice(std::slice::from_mut(byte)));
            }
        }
    }

    /// Encrypts outgoing wire bytes in-place if encryption is enabled.
    pub fn encrypt_in_place(&mut self, buf: &mut [u8]) {
        if let Some(enc) = &mut self.encryptor {
            for byte in buf.iter_mut() {
                enc.encrypt_block_mut(GenericArray::from_mut_slice(std::slice::from_mut(byte)));
            }
        }
    }

    /// Encodes `(packet_id, payload)` directly into `dst` (with VarInt length prefix, optional
    /// threshold compression via the thread-local pooled compressor, and in-place AES-128/CFB8
    /// encryption of ONLY the newly appended slice).
    ///
    /// Leaves `dst` unmodified on error.
    pub fn encode_frame_into(
        &mut self,
        packet_id: i32,
        payload: &[u8],
        dst: &mut BytesMut,
    ) -> Result<(), ProtocolError> {
        let start = dst.len();
        encode_unencrypted_frame_into(
            self.compression_threshold,
            self.max_outbound_packet_size,
            packet_id,
            payload,
            dst,
        )?;
        self.encrypt_in_place(&mut dst[start..]);
        Ok(())
    }

    /// Encodes `(packet_id, payload)` into a framed (optionally compressed & encrypted) wire buffer.
    pub fn encode_frame(
        &mut self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        let init_cap = if self.compression_threshold.is_some() && payload.len() >= 1024 {
            (payload.len() / 2).min(65_536)
        } else {
            varint_len(packet_id) + payload.len() + 10
        };
        let mut dst = BytesMut::with_capacity(init_cap);
        self.encode_frame_into(packet_id, payload, &mut dst)?;
        Ok(dst.to_vec())
    }

    /// Attempts to decode one packet from an already-decrypted `src` buffer.
    ///
    /// Returns `Ok(None)` if more bytes are needed.
    pub fn try_decode_frame(
        &mut self,
        src: &mut BytesMut,
    ) -> Result<Option<(i32, Vec<u8>)>, ProtocolError> {
        let Some((packet_length, len_bytes)) = peek_varint(src)? else {
            return Ok(None);
        };
        if packet_length <= 0 {
            return Err(ProtocolError::InvalidFrame(format!(
                "non-positive packet_length {packet_length}"
            )));
        }
        let packet_length = packet_length as usize;
        let max_wire_size = self.max_inbound_packet_size.min(MAX_WIRE_FRAME_SIZE);
        if packet_length > max_wire_size {
            return Err(ProtocolError::PacketTooLarge {
                size: packet_length,
                max: max_wire_size,
            });
        }

        let total_len =
            len_bytes
                .checked_add(packet_length)
                .ok_or(ProtocolError::PacketTooLarge {
                    size: packet_length,
                    max: max_wire_size,
                })?;
        if src.len() < total_len {
            return Ok(None);
        }

        let decoded = {
            let frame = &src[len_bytes..total_len];
            if let Some(threshold) = self.compression_threshold {
                let mut frame_reader = PacketReader::new(frame);
                match frame_reader.read_varint() {
                    Err(e) => Err(e),
                    Ok(data_length) if data_length < 0 => {
                        Err(ProtocolError::NegativeLength(data_length))
                    }
                    Ok(0) => {
                        let mut inner = PacketReader::new(frame_reader.as_slice());
                        inner
                            .read_varint()
                            .map(|packet_id| Some((packet_id, inner.read_remaining_vec())))
                    }
                    Ok(data_length) if data_length < threshold => Err(ProtocolError::InvalidFrame(
                        format!(
                            "compressed packet data_length {data_length} is below compression threshold {threshold}"
                        ),
                    )),
                    Ok(data_length) => {
                        let expected_len = data_length as usize;
                        decompress_exact_bounded(
                            frame_reader.as_slice(),
                            expected_len,
                            self.max_inbound_packet_size,
                        )
                        .and_then(|decompressed| {
                            let mut inner = PacketReader::new(&decompressed);
                            let packet_id = inner.read_varint()?;
                            Ok(Some((packet_id, inner.read_remaining_vec())))
                        })
                    }
                }
            } else {
                let mut inner = PacketReader::new(frame);
                inner
                    .read_varint()
                    .map(|packet_id| Some((packet_id, inner.read_remaining_vec())))
            }
        };

        src.advance(total_len);
        decoded
    }
}

/// Async framed, compressed, and encrypted Minecraft 1.8.9 stream over any `AsyncRead + AsyncWrite`.
pub struct MinecraftStream<S> {
    stream: S,
    codec: PacketCodec,
    read_buf: BytesMut,
    write_buf: BytesMut,
}

impl<S> MinecraftStream<S> {
    /// Wraps an underlying transport stream with a fresh [`PacketCodec`].
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            codec: PacketCodec::new(),
            read_buf: BytesMut::with_capacity(READ_BUF_IDLE_CAP),
            write_buf: BytesMut::new(),
        }
    }

    /// Consumes the [`MinecraftStream`] and returns the inner transport.
    pub fn into_inner(self) -> S {
        self.stream
    }

    /// Returns a shared reference to the inner transport.
    pub fn get_ref(&self) -> &S {
        &self.stream
    }

    /// Returns a mutable reference to the inner transport.
    pub fn get_mut(&mut self) -> &mut S {
        &mut self.stream
    }

    /// Returns a shared reference to the underlying [`PacketCodec`].
    pub fn codec(&self) -> &PacketCodec {
        &self.codec
    }

    /// Returns a mutable reference to the underlying [`PacketCodec`].
    pub fn codec_mut(&mut self) -> &mut PacketCodec {
        &mut self.codec
    }

    /// Returns `true` if there are unsent buffered encrypted wire bytes pending flush.
    pub fn has_pending_writes(&self) -> bool {
        !self.write_buf.is_empty()
    }

    /// Returns the number of buffered encrypted wire bytes currently waiting to be flushed.
    pub fn pending_write_bytes(&self) -> usize {
        self.write_buf.len()
    }

    /// Encodes and encrypts a raw `(packet_id, payload)` frame directly into `write_buf`
    /// without immediately flushing to the underlying transport.
    ///
    /// Call [`Self::flush_pending_writes`] afterwards to deliver buffered frames cleanly while
    /// preserving AES-128/CFB8 keystream synchronization across cancellations.
    pub fn buffer_raw_packet(
        &mut self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(), ProtocolError> {
        self.codec
            .encode_frame_into(packet_id, payload, &mut self.write_buf)
    }

    /// Appends an already-framed, unencrypted wire frame (such as one produced by
    /// [`preframe_packet`]) directly into `write_buf` and encrypts ONLY the newly appended
    /// slice in-place if AES-128/CFB8 encryption is enabled.
    ///
    /// Zero framing, zero zlib compression, and zero intermediate allocation per viewer.
    pub fn buffer_preframed(&mut self, unencrypted_frame: &[u8]) {
        if unencrypted_frame.is_empty() {
            return;
        }
        let start = self.write_buf.len();
        self.write_buf.extend_from_slice(unencrypted_frame);
        self.codec.encrypt_in_place(&mut self.write_buf[start..]);
    }

    /// Configures zlib compression threshold (`threshold >= 0` enables; `< 0` disables).
    pub fn set_compression(&mut self, threshold: i32) {
        self.codec.set_compression(threshold);
    }

    /// Overrides the maximum allowed inbound packet/decompressed size in bytes.
    pub fn set_max_inbound_packet_size(&mut self, max_size: usize) {
        self.codec.set_max_inbound_packet_size(max_size);
    }

    /// Overrides the maximum allowed outbound uncompressed packet size in bytes.
    pub fn set_max_outbound_packet_size(&mut self, max_size: usize) {
        self.codec.set_max_outbound_packet_size(max_size);
    }

    /// Enables AES-128/CFB8 encryption using `secret` as both key and IV (`1.8.9–26.3`).
    ///
    /// Any already-buffered unread bytes in the read buffer are decrypted immediately
    /// so pipelined encrypted packets arriving right after `EncryptionResponse` decode cleanly.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.enable_encryption_with_keys(secret, secret, secret, secret);
    }

    /// Enables AES-128/CFB8 encryption with distinct outbound (encrypt) and inbound (decrypt)
    /// keys and IVs (`26.4+` `SessionKeyExchange` + `StreamCryptoUtils$IVGenerator`).
    ///
    /// Any already-buffered unread bytes in the read buffer are decrypted immediately so
    /// pipelined encrypted packets arriving right after `OptionsApplied` decode cleanly.
    pub fn enable_encryption_with_keys(
        &mut self,
        encrypt_key: &[u8; 16],
        encrypt_iv: &[u8; 16],
        decrypt_key: &[u8; 16],
        decrypt_iv: &[u8; 16],
    ) {
        self.codec
            .enable_encryption_with_keys(encrypt_key, encrypt_iv, decrypt_key, decrypt_iv);
        if !self.read_buf.is_empty() {
            self.codec.decrypt_in_place(&mut self.read_buf);
        }
    }

    /// Enables ONLY inbound AES-128/CFB8 decryption, immediately decrypting any buffered read bytes.
    pub fn enable_inbound_encryption(&mut self, decrypt_key: &[u8; 16], decrypt_iv: &[u8; 16]) {
        self.codec.enable_inbound_encryption(decrypt_key, decrypt_iv);
        if !self.read_buf.is_empty() {
            self.codec.decrypt_in_place(&mut self.read_buf);
        }
    }

    /// Enables ONLY outbound AES-128/CFB8 encryption.
    pub fn enable_outbound_encryption(&mut self, encrypt_key: &[u8; 16], encrypt_iv: &[u8; 16]) {
        self.codec.enable_outbound_encryption(encrypt_key, encrypt_iv);
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> MinecraftStream<S> {
    /// Reads and decodes the next raw `(packet_id, payload)` from the stream.
    pub async fn read_raw_packet(&mut self) -> Result<(i32, Vec<u8>), ProtocolError> {
        loop {
            if let Some(pkt) = self.codec.try_decode_frame(&mut self.read_buf)? {
                if self.read_buf.is_empty() && self.read_buf.capacity() > READ_BUF_SHRINK_THRESHOLD
                {
                    self.read_buf = BytesMut::with_capacity(READ_BUF_IDLE_CAP);
                }
                return Ok(pkt);
            }
            let old_len = self.read_buf.len();
            let n = self.stream.read_buf(&mut self.read_buf).await?;
            if n == 0 {
                return Err(ProtocolError::UnexpectedEof);
            }
            self.codec
                .decrypt_in_place(&mut self.read_buf[old_len..old_len + n]);
        }
    }

    /// Flushes any buffered encrypted wire bytes remaining from an interrupted write.
    ///
    /// Cancel-safe: advances `write_buf` only by the exact number of bytes accepted by the
    /// underlying transport, preserving AES-128/CFB8 keystream synchronization across cancellations.
    pub async fn flush_pending_writes(&mut self) -> Result<(), ProtocolError> {
        while !self.write_buf.is_empty() {
            let n = self.stream.write_buf(&mut self.write_buf).await?;
            if n == 0 {
                return Err(ProtocolError::Io(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "failed to write buffered packet bytes to transport",
                )));
            }
        }
        if self.write_buf.is_empty() && self.write_buf.capacity() > WRITE_BUF_SHRINK_THRESHOLD {
            self.write_buf = BytesMut::with_capacity(WRITE_BUF_IDLE_CAP);
        }
        self.stream.flush().await?;
        Ok(())
    }

    /// Encodes and flushes a raw `(packet_id, payload)` onto the stream.
    ///
    /// Cancel-safe under AES-128/CFB8 encryption: any previously buffered bytes are flushed first,
    /// and the newly encoded frame is buffered in `write_buf` before writing so partial writes
    /// cannot drop ciphertext bytes or desync the CFB-8 keystream.
    pub async fn write_raw_packet(
        &mut self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(), ProtocolError> {
        if !self.write_buf.is_empty() {
            self.flush_pending_writes().await?;
        }
        self.codec
            .encode_frame_into(packet_id, payload, &mut self.write_buf)?;
        self.flush_pending_writes().await
    }

    /// Reads and decodes a typed packet `P` from the stream.
    pub async fn read_packet<P: PacketDecode>(&mut self) -> Result<P, ProtocolError> {
        let (packet_id, payload) = self.read_raw_packet().await?;
        let mut reader = PacketReader::new(&payload);
        P::decode(packet_id, &mut reader)
    }

    /// Encodes and flushes a typed packet `P` onto the stream.
    pub async fn write_packet<P: PacketEncode>(&mut self, packet: &P) -> Result<(), ProtocolError> {
        let payload = packet.encode_payload();
        self.write_raw_packet(packet.packet_id(), &payload).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::{LoginClientbound, PlayClientbound, PlayServerbound};
    use crate::varint::PacketWriter;
    use flate2::write::ZlibEncoder;
    use a05777mc_types::{offline_uuid, ChatComponent};
    use std::io::Write;

    #[test]
    fn codec_compression_below_and_above_threshold() {
        let mut enc = PacketCodec::new();
        let mut dec = PacketCodec::new();
        enc.set_compression(64);
        dec.set_compression(64);

        // Below threshold -> data_length == 0 (uncompressed)
        let small = vec![0x42; 10];
        let small_wire = enc.encode_frame(0x00, &small).unwrap();
        // Verify data_length byte after packet_length VarInt is 0x00
        let (_, len_bytes) = peek_varint(&small_wire).unwrap().unwrap();
        assert_eq!(small_wire[len_bytes], 0x00);

        let mut buf = BytesMut::from(&small_wire[..]);
        let (id, payload) = dec.try_decode_frame(&mut buf).unwrap().unwrap();
        assert_eq!(id, 0x00);
        assert_eq!(payload, small);
        assert!(buf.is_empty());

        // Above threshold -> data_length > 0 (zlib compressed)
        let large = vec![0xAA; 500];
        let large_wire = enc.encode_frame(0x21, &large).unwrap();
        assert!(large_wire.len() < large.len());
        let (_, len_bytes) = peek_varint(&large_wire).unwrap().unwrap();
        let (data_len, _) = peek_varint(&large_wire[len_bytes..]).unwrap().unwrap();
        assert_eq!(data_len, 1 + 500);

        let mut buf2 = BytesMut::from(&large_wire[..]);
        let (id2, payload2) = dec.try_decode_frame(&mut buf2).unwrap().unwrap();
        assert_eq!(id2, 0x21);
        assert_eq!(payload2, large);
        assert!(buf2.is_empty());
    }

    #[test]
    fn codec_zip_bomb_protection() {
        let mut enc = PacketCodec::new();
        enc.set_compression(0);
        let huge = vec![0u8; 4096];
        let wire = enc.encode_frame(0x00, &huge).unwrap();

        let mut dec = PacketCodec::new();
        dec.set_compression(0);
        dec.set_max_packet_size(1024);
        let mut buf = BytesMut::from(&wire[..]);
        assert!(matches!(
            dec.try_decode_frame(&mut buf),
            Err(ProtocolError::DecompressedTooLarge { .. })
        ));
    }

    #[test]
    fn codec_allows_up_to_8_mib_packet_size() {
        assert_eq!(MAX_PACKET_SIZE, 8 * 1024 * 1024);

        let mut enc = PacketCodec::new();
        let mut dec = PacketCodec::new();
        enc.set_compression(256);
        dec.set_compression(256);

        // 3 MiB payload (> legacy 2 MiB limit, < 8 MiB limit) succeeds.
        let payload = vec![0x5Au8; 3 * 1024 * 1024];
        let wire = enc.encode_frame(0x21, &payload).unwrap();
        let mut buf = BytesMut::from(&wire[..]);
        let (id, decoded) = dec.try_decode_frame(&mut buf).unwrap().unwrap();
        assert_eq!(id, 0x21);
        assert_eq!(decoded.len(), payload.len());
        assert!(buf.is_empty());

        // > 8 MiB payload is rejected.
        let too_large = vec![0u8; MAX_PACKET_SIZE];
        assert!(matches!(
            enc.encode_frame(0x21, &too_large),
            Err(ProtocolError::PacketTooLarge { .. })
        ));
    }

    #[test]
    fn codec_aes_cfb8_byte_by_byte_stream() {
        let secret = [0x13u8; 16];
        let mut enc = PacketCodec::new();
        let mut dec = PacketCodec::new();
        enc.enable_encryption(&secret);
        dec.enable_encryption(&secret);

        let mut wire_stream = Vec::new();
        wire_stream.extend_from_slice(&enc.encode_frame(0x01, b"hello").unwrap());
        wire_stream.extend_from_slice(&enc.encode_frame(0x02, b"world!").unwrap());

        // Feed 1 byte at a time to verify CFB-8 stream state continuity!
        let mut rx = BytesMut::new();
        let mut decoded = Vec::new();
        for &b in &wire_stream {
            let mut single = [b];
            dec.decrypt_in_place(&mut single);
            rx.extend_from_slice(&single);
            if let Some(pkt) = dec.try_decode_frame(&mut rx).unwrap() {
                decoded.push(pkt);
            }
        }
        assert_eq!(
            decoded,
            vec![(0x01, b"hello".to_vec()), (0x02, b"world!".to_vec())]
        );
    }

    #[test]
    fn codec_partial_frame_buffering() {
        let mut enc = PacketCodec::new();
        let mut dec = PacketCodec::new();
        let wire = enc.encode_frame(0x01, b"abcdef").unwrap();

        let mut rx = BytesMut::new();
        for &b in &wire[..wire.len() - 1] {
            rx.extend_from_slice(&[b]);
            assert_eq!(dec.try_decode_frame(&mut rx).unwrap(), None);
        }
        rx.extend_from_slice(&[wire[wire.len() - 1]]);
        let (id, payload) = dec.try_decode_frame(&mut rx).unwrap().unwrap();
        assert_eq!(id, 0x01);
        assert_eq!(payload, b"abcdef");
        assert!(rx.is_empty());
    }

    #[tokio::test]
    async fn minecraft_stream_duplex_plain_compressed_encrypted() {
        let (a, b) = tokio::io::duplex(8192);
        let mut server = MinecraftStream::new(a);
        let mut client = MinecraftStream::new(b);

        // 1. Plain Login packet
        let set_comp = LoginClientbound::SetCompression { threshold: 32 };
        server.write_packet(&set_comp).await.unwrap();
        let recv: LoginClientbound = client.read_packet().await.unwrap();
        assert_eq!(recv, set_comp);

        // Enable compression on both sides
        server.set_compression(32);
        client.set_compression(32);

        // 2. Compressed LoginSuccess
        let success = LoginClientbound::LoginSuccess {
            uuid: offline_uuid("Notch"),
            username: "Notch".to_string(),
        };
        server.write_packet(&success).await.unwrap();
        let recv_success: LoginClientbound = client.read_packet().await.unwrap();
        assert_eq!(recv_success, success);

        // Enable AES-128/CFB8 encryption on both sides
        let secret = *b"0123456789abcdef";
        server.enable_encryption(&secret);
        client.enable_encryption(&secret);

        // 3. Encrypted + Compressed Play packets in both directions
        let chat = PlayClientbound::ChatMessage {
            message: ChatComponent::text(
                "This message is definitely longer than 32 bytes so zlib triggers!",
            ),
            position: crate::packets::ChatPosition::Chat,
        };
        server.write_packet(&chat).await.unwrap();
        let recv_chat: PlayClientbound = client.read_packet().await.unwrap();
        assert_eq!(recv_chat, chat);

        let ka = PlayServerbound::KeepAlive { keep_alive_id: 987654 };
        client.write_packet(&ka).await.unwrap();
        let recv_ka: PlayServerbound = server.read_packet().await.unwrap();
        assert_eq!(recv_ka, ka);

        // Verify PacketWriter payload round-trip via raw
        let mut w = PacketWriter::new();
        w.write_varint(42);
        server.write_raw_packet(0x00, w.as_slice()).await.unwrap();
        let (id, raw) = client.read_raw_packet().await.unwrap();
        assert_eq!(id, 0x00);
        assert_eq!(raw, w.as_slice());
    }

    #[test]
    fn codec_enforces_21bit_wire_frame_limit_and_clamps_max_packet_size() {
        assert_eq!(MAX_WIRE_FRAME_SIZE, 2_097_151);

        let mut codec = PacketCodec::new();
        codec.set_max_packet_size(usize::MAX);
        assert_eq!(codec.max_inbound_packet_size, i32::MAX as usize);
        assert_eq!(codec.max_outbound_packet_size, i32::MAX as usize);

        // Uncompressed frame of exact MAX_WIRE_FRAME_SIZE bytes (1-byte id + 2_097_150 payload) succeeds
        let exact_payload = vec![0x42u8; MAX_WIRE_FRAME_SIZE - 1];
        let wire_vec = codec.encode_frame(0x01, &exact_payload).unwrap();
        let mut wire = BytesMut::from(wire_vec.as_slice());
        let (id, decoded) = codec.try_decode_frame(&mut wire).unwrap().unwrap();
        assert_eq!(id, 0x01);
        assert_eq!(decoded.len(), MAX_WIRE_FRAME_SIZE - 1);

        // Uncompressed frame exceeding MAX_WIRE_FRAME_SIZE by 1 byte is rejected on encode
        let oversize_payload = vec![0x42u8; MAX_WIRE_FRAME_SIZE];
        assert!(matches!(
            codec.encode_frame(0x01, &oversize_payload),
            Err(ProtocolError::PacketTooLarge {
                size,
                max: MAX_WIRE_FRAME_SIZE,
            }) if size == MAX_WIRE_FRAME_SIZE + 1
        ));

        // Wire frame with outer packet_length = MAX_WIRE_FRAME_SIZE + 1 is rejected on decode
        let mut bad_wire = BytesMut::new();
        write_varint(&mut bad_wire, (MAX_WIRE_FRAME_SIZE + 1) as i32);
        bad_wire.extend_from_slice(&[0u8; 16]);
        assert!(matches!(
            codec.try_decode_frame(&mut bad_wire),
            Err(ProtocolError::PacketTooLarge {
                size,
                max: MAX_WIRE_FRAME_SIZE,
            }) if size == MAX_WIRE_FRAME_SIZE + 1
        ));

        // Compressed payload > MAX_WIRE_FRAME_SIZE (e.g. 4 MiB of zeros) fits inside 21-bit wire limit
        let mut comp = PacketCodec::new();
        comp.set_compression(256);
        let big_compressible = vec![0u8; 4 * 1024 * 1024];
        let comp_wire_vec = comp.encode_frame(0x21, &big_compressible).unwrap();
        assert!(comp_wire_vec.len() < 100_000);
        let mut comp_wire = BytesMut::from(comp_wire_vec.as_slice());
        let (cid, cdec) = comp.try_decode_frame(&mut comp_wire).unwrap().unwrap();
        assert_eq!(cid, 0x21);
        assert_eq!(cdec.len(), 4 * 1024 * 1024);
    }

    #[test]
    fn codec_rejects_below_threshold_compressed_and_halts_zlib_bomb_at_expected_len_plus_1() {
        let mut codec = PacketCodec::new();
        codec.set_compression(256);

        // 1. Reject 0 < data_length < threshold (e.g. data_length = 100 < 256)
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&[0x01; 100]).unwrap();
        let compressed = encoder.finish().unwrap();

        let mut body = BytesMut::new();
        write_varint(&mut body, 100);
        body.extend_from_slice(&compressed);
        let mut frame = BytesMut::new();
        write_varint(&mut frame, body.len() as i32);
        frame.extend_from_slice(&body);
        assert!(matches!(
            codec.try_decode_frame(&mut frame),
            Err(ProtocolError::InvalidFrame(_))
        ));

        // 2. Zlib bomb claiming data_length = 256 while inflating 2 MiB of zeros must halt at 257 bytes!
        let mut bomb_enc = ZlibEncoder::new(Vec::new(), Compression::best());
        bomb_enc.write_all(&vec![0u8; 2 * 1024 * 1024]).unwrap();
        let bomb_compressed = bomb_enc.finish().unwrap();

        let mut bomb_body = BytesMut::new();
        write_varint(&mut bomb_body, 256);
        bomb_body.extend_from_slice(&bomb_compressed);
        let mut bomb_frame = BytesMut::new();
        write_varint(&mut bomb_frame, bomb_body.len() as i32);
        bomb_frame.extend_from_slice(&bomb_body);
        assert!(matches!(
            codec.try_decode_frame(&mut bomb_frame),
            Err(ProtocolError::InvalidFrame(_))
        ));
    }

    #[tokio::test]
    async fn minecraft_stream_aes_cfb8_write_is_cancel_safe_across_partial_writes() {
        use std::future::Future;
        use std::pin::Pin;
        use std::task::{Context, Poll};

        struct PausingWriter {
            written: Vec<u8>,
            limit_before_pause: Option<usize>,
        }

        impl AsyncRead for PausingWriter {
            fn poll_read(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                _buf: &mut tokio::io::ReadBuf<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        impl AsyncWrite for PausingWriter {
            fn poll_write(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                if let Some(rem) = self.limit_before_pause {
                    if rem == 0 {
                        return Poll::Pending;
                    }
                    let take = rem.min(buf.len());
                    self.written.extend_from_slice(&buf[..take]);
                    self.limit_before_pause = Some(rem - take);
                    Poll::Ready(Ok(take))
                } else {
                    self.written.extend_from_slice(buf);
                    Poll::Ready(Ok(buf.len()))
                }
            }

            fn poll_flush(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let secret = *b"0123456789abcdef";
        let mock = PausingWriter {
            written: Vec::new(),
            limit_before_pause: Some(3), // pause mid-frame after only 3 ciphertext bytes!
        };
        let mut stream = MinecraftStream::new(mock);
        stream.enable_encryption(&secret);

        // Poll write_raw_packet ONCE and cancel (drop) the future mid-write!
        {
            let fut = stream.write_raw_packet(0x01, b"first encrypted packet");
            tokio::pin!(fut);
            let waker = futures_noop_waker();
            let mut cx = Context::from_waker(&waker);
            assert!(matches!(fut.poll(&mut cx), Poll::Pending));
        }

        assert!(stream.has_pending_writes());
        assert_eq!(stream.get_ref().written.len(), 3);

        // Unpause writer and send a SECOND packet — must flush remaining bytes of packet 1 first!
        stream.get_mut().limit_before_pause = None;
        stream
            .write_raw_packet(0x02, b"second encrypted packet")
            .await
            .unwrap();
        assert!(!stream.has_pending_writes());

        // Receiver with identical AES-128/CFB8 key must decrypt BOTH packets with zero desync!
        let mut rx_codec = PacketCodec::new();
        rx_codec.enable_encryption(&secret);
        let mut wire = BytesMut::from(stream.get_ref().written.as_slice());
        rx_codec.decrypt_in_place(&mut wire);

        let (id1, p1) = rx_codec.try_decode_frame(&mut wire).unwrap().unwrap();
        let (id2, p2) = rx_codec.try_decode_frame(&mut wire).unwrap().unwrap();
        assert_eq!((id1, p1.as_slice()), (0x01, &b"first encrypted packet"[..]));
        assert_eq!((id2, p2.as_slice()), (0x02, &b"second encrypted packet"[..]));
        assert!(wire.is_empty());
    }

    #[test]
    fn pooled_zlib_reset_round_trip_across_varied_payloads() {
        let mut enc = PacketCodec::new();
        let mut dec = PacketCodec::new();
        enc.set_compression(64);
        dec.set_compression(64);

        // Mix below-threshold, exact-threshold, compressible, pseudo-random, and large (> 256 KiB
        // to exercise TLS scratch shrinking) payloads sequentially on the same thread.
        let mut prng = 0x1234_5678_9ABC_DEF0u64;
        let mut next_byte = || {
            prng ^= prng << 13;
            prng ^= prng >> 7;
            prng ^= prng << 17;
            (prng & 0xFF) as u8
        };
        let random_4k: Vec<u8> = (0..4096).map(|_| next_byte()).collect();
        let large_512k: Vec<u8> = (0..512 * 1024).map(|i| ((i * 31) & 0xFF) as u8).collect();
        let cases: Vec<(i32, Vec<u8>)> = vec![
            (0x00, vec![]),
            (0x01, vec![0x11; 10]),
            (0x02, vec![0x22; 63]),
            (0x03, vec![0x33; 64]),
            (0x21, vec![0xAB; 1024]),
            (0x22, random_4k),
            (0x23, large_512k),
            (0x04, b"small trailing packet after huge frame".to_vec()),
            (0x05, vec![0x7E; 2048]),
        ];

        for (id, payload) in &cases {
            let mut dst = BytesMut::new();
            enc.encode_frame_into(*id, payload, &mut dst).unwrap();
            let (dec_id, dec_payload) = dec.try_decode_frame(&mut dst).unwrap().unwrap();
            assert_eq!(dec_id, *id);
            assert_eq!(&dec_payload, payload);
            assert!(dst.is_empty());
        }
    }

    #[tokio::test]
    async fn preframe_packet_and_buffer_preframed_encrypted_compressed_multi_viewer_round_trip() {
        let secret_a = *b"0123456789abcdef";
        let secret_b = *b"fedcba9876543210";

        let (sa, ca) = tokio::io::duplex(64 * 1024);
        let (sb, cb) = tokio::io::duplex(64 * 1024);
        let mut server_a = MinecraftStream::new(sa);
        let mut client_a = MinecraftStream::new(ca);
        let mut server_b = MinecraftStream::new(sb);
        let mut client_b = MinecraftStream::new(cb);

        for s in [&mut server_a, &mut client_a, &mut server_b, &mut client_b] {
            s.set_compression(64);
        }
        server_a.enable_encryption(&secret_a);
        client_a.enable_encryption(&secret_a);
        server_b.enable_encryption(&secret_b);
        client_b.enable_encryption(&secret_b);

        let small_payload = b"short move".to_vec();
        let big_payload = vec![0x5Cu8; 1024]; // triggers zlib compression (>= 64)
        let pre_small = preframe_packet(64, 0x15, &small_payload);
        let pre_big = preframe_packet(64, 0x21, &big_payload);

        // Share identical preframed Bytes across two viewers with distinct AES-128/CFB8 keys,
        // interleaved with a direct buffer_raw_packet call.
        for s in [&mut server_a, &mut server_b] {
            s.buffer_preframed(&pre_small);
            s.buffer_raw_packet(0x00, b"direct-mid").unwrap();
            s.buffer_preframed(&pre_big);
            assert!(s.pending_write_bytes() > 0);
            s.flush_pending_writes().await.unwrap();
            assert_eq!(s.pending_write_bytes(), 0);
        }

        for c in [&mut client_a, &mut client_b] {
            assert_eq!(c.read_raw_packet().await.unwrap(), (0x15, small_payload.clone()));
            assert_eq!(c.read_raw_packet().await.unwrap(), (0x00, b"direct-mid".to_vec()));
            assert_eq!(c.read_raw_packet().await.unwrap(), (0x21, big_payload.clone()));
        }

        // Also verify uncompressed preframe_packet (threshold < 0)
        let plain_frame = preframe_packet(-1, 0x03, b"uncompressed");
        let mut plain_codec = PacketCodec::new();
        let mut buf = BytesMut::from(plain_frame.as_ref());
        assert_eq!(
            plain_codec.try_decode_frame(&mut buf).unwrap().unwrap(),
            (0x03, b"uncompressed".to_vec())
        );
    }

    #[tokio::test]
    async fn minecraft_stream_shrinks_oversized_idle_read_and_write_buffers() {
        let (a, b) = tokio::io::duplex(256 * 1024);
        let mut server = MinecraftStream::new(a);
        let mut client = MinecraftStream::new(b);

        // Send an uncompressed 64 KiB payload so BOTH write_buf (> 32 KiB) and read_buf (> 16 KiB) grow.
        let big = vec![0x3Du8; 64 * 1024];
        server.buffer_raw_packet(0x21, &big).unwrap();
        assert!(server.write_buf.capacity() > WRITE_BUF_SHRINK_THRESHOLD);
        server.flush_pending_writes().await.unwrap();
        assert!(server.write_buf.is_empty());
        assert!(
            server.write_buf.capacity() <= WRITE_BUF_IDLE_CAP,
            "expected write_buf to shrink to <= {WRITE_BUF_IDLE_CAP}, got {}",
            server.write_buf.capacity()
        );

        let (id, recv) = client.read_raw_packet().await.unwrap();
        assert_eq!(id, 0x21);
        assert_eq!(recv.len(), big.len());
        assert!(client.read_buf.is_empty());
        assert!(
            client.read_buf.capacity() <= READ_BUF_IDLE_CAP,
            "expected read_buf to shrink to <= {READ_BUF_IDLE_CAP}, got {}",
            client.read_buf.capacity()
        );
    }

    #[test]
    fn try_preframe_packet_with_limit_enforces_custom_outbound_cap() {
        let two_mib = 2 * 1024 * 1024;
        // 1-byte packet_id (0x3F) + payload = 2 MiB + 1 -> exceeds 2 MiB limit even when compressed.
        let oversized = vec![b'A'; two_mib];
        assert!(matches!(
            try_preframe_packet_with_limit(256, two_mib, 0x3F, &oversized),
            Err(ProtocolError::PacketTooLarge { size, max })
                if size == two_mib + 1 && max == two_mib
        ));
        // Leaves `dst` unmodified on error.
        let mut dst = BytesMut::from(&b"keep"[..]);
        assert!(matches!(
            try_preframe_packet_into_with_limit(256, two_mib, 0x3F, &oversized, &mut dst),
            Err(ProtocolError::PacketTooLarge { .. })
        ));
        assert_eq!(&dst[..], b"keep");

        // Exactly at limit (1-byte packet_id + (2 MiB - 1) payload == 2 MiB) succeeds compressed.
        let at_limit = vec![b'A'; two_mib - 1];
        let framed = try_preframe_packet_with_limit(256, two_mib, 0x3F, &at_limit).unwrap();
        let mut dec = PacketCodec::new();
        dec.set_compression(256);
        let mut buf = BytesMut::from(framed.as_ref());
        let (got_id, got_payload) = dec.try_decode_frame(&mut buf).unwrap().unwrap();
        assert_eq!(got_id, 0x3F);
        assert_eq!(got_payload.len(), at_limit.len());
        assert!(buf.is_empty());

        // Same oversized payload succeeds under 8 MiB MAX_PACKET_SIZE when compressed.
        let framed_8m = try_preframe_packet(256, 0x3F, &oversized).unwrap();
        assert!(!framed_8m.is_empty());
    }

    fn futures_noop_waker() -> std::task::Waker {
        use std::task::{RawWaker, RawWakerVTable, Waker};
        const VTABLE: RawWakerVTable = RawWakerVTable::new(
            |p| RawWaker::new(p, &VTABLE),
            |_| {},
            |_| {},
            |_| {},
        );
        unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
    }
}
