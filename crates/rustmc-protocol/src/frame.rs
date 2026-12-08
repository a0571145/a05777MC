//! Minecraft 1.8.9 packet framing, zlib threshold compression, AES-128/CFB8 stream
//! encryption, and async [`MinecraftStream`] wrapper.

use crate::error::ProtocolError;
use crate::packets::{PacketDecode, PacketEncode};
use crate::varint::{peek_varint, varint_len, write_varint, PacketReader};
use aes::Aes128;
use bytes::{Buf, BytesMut};
use cipher::generic_array::GenericArray;
use cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::{Read, Write};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Maximum uncompressed or decompressed packet size (8 MiB, matching vanilla 1.17.1+
/// `CompressionDecoder.MAXIMUM_UNCOMPRESSED_LENGTH`).
pub const MAX_PACKET_SIZE: usize = 8 * 1024 * 1024;

/// Maximum outer wire frame size (`2^21 - 1 = 2_097_151` bytes, matching Minecraft's 3-byte
/// `VarInt21FrameDecoder` wire limit).
pub const MAX_WIRE_FRAME_SIZE: usize = 2_097_151;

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

    /// Enables AES-128/CFB8 stream encryption using `secret` as both key and IV.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.encryptor = Some(Aes128Cfb8Enc::new(secret.into(), secret.into()));
        self.decryptor = Some(Aes128Cfb8Dec::new(secret.into(), secret.into()));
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

    /// Encodes `(packet_id, payload)` into a framed (optionally compressed & encrypted) wire buffer.
    pub fn encode_frame(
        &mut self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<Vec<u8>, ProtocolError> {
        let id_len = varint_len(packet_id);
        let raw_len = id_len
            .checked_add(payload.len())
            .ok_or(ProtocolError::PacketTooLarge {
                size: usize::MAX,
                max: self.max_outbound_packet_size,
            })?;
        if raw_len > self.max_outbound_packet_size {
            return Err(ProtocolError::PacketTooLarge {
                size: raw_len,
                max: self.max_outbound_packet_size,
            });
        }

        let mut inner = Vec::with_capacity(raw_len);
        write_varint(&mut inner, packet_id);
        inner.extend_from_slice(payload);

        let body = if let Some(threshold) = self.compression_threshold {
            if raw_len >= threshold as usize {
                let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(&inner)?;
                let compressed = encoder.finish()?;
                let data_len = i32::try_from(raw_len).map_err(|_| ProtocolError::PacketTooLarge {
                    size: raw_len,
                    max: self.max_outbound_packet_size,
                })?;
                let mut frame_body = Vec::with_capacity(varint_len(data_len) + compressed.len());
                write_varint(&mut frame_body, data_len);
                frame_body.extend_from_slice(&compressed);
                frame_body
            } else {
                let mut frame_body = Vec::with_capacity(1 + inner.len());
                write_varint(&mut frame_body, 0);
                frame_body.extend_from_slice(&inner);
                frame_body
            }
        } else {
            inner
        };

        let max_wire_size = self.max_outbound_packet_size.min(MAX_WIRE_FRAME_SIZE);
        if body.len() > max_wire_size {
            return Err(ProtocolError::PacketTooLarge {
                size: body.len(),
                max: max_wire_size,
            });
        }

        let body_len = body.len() as i32;
        let mut wire = Vec::with_capacity(varint_len(body_len) + body.len());
        write_varint(&mut wire, body_len);
        wire.extend_from_slice(&body);

        self.encrypt_in_place(&mut wire);
        Ok(wire)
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

        src.advance(len_bytes);
        let frame = src.split_to(packet_length);

        if let Some(threshold) = self.compression_threshold {
            let mut frame_reader = PacketReader::new(&frame);
            let data_length = frame_reader.read_varint()?;
            if data_length < 0 {
                return Err(ProtocolError::NegativeLength(data_length));
            }
            if data_length == 0 {
                let mut inner = PacketReader::new(frame_reader.as_slice());
                let packet_id = inner.read_varint()?;
                Ok(Some((packet_id, inner.read_remaining_vec())))
            } else {
                if data_length < threshold {
                    return Err(ProtocolError::InvalidFrame(format!(
                        "compressed packet data_length {data_length} is below compression threshold {threshold}"
                    )));
                }
                let expected_len = data_length as usize;
                if expected_len > self.max_inbound_packet_size {
                    return Err(ProtocolError::DecompressedTooLarge {
                        size: expected_len,
                        max: self.max_inbound_packet_size,
                    });
                }
                let mut decoder = ZlibDecoder::new(frame_reader.as_slice())
                    .take((expected_len as u64).saturating_add(1));
                let mut decompressed = Vec::with_capacity(expected_len.min(65_536));
                decoder.read_to_end(&mut decompressed)?;
                if decompressed.len() > self.max_inbound_packet_size {
                    return Err(ProtocolError::DecompressedTooLarge {
                        size: decompressed.len(),
                        max: self.max_inbound_packet_size,
                    });
                }
                if decompressed.len() != expected_len {
                    return Err(ProtocolError::InvalidFrame(format!(
                        "decompressed length {} does not match header data_length {}",
                        decompressed.len(),
                        expected_len
                    )));
                }
                let mut inner = PacketReader::new(&decompressed);
                let packet_id = inner.read_varint()?;
                Ok(Some((packet_id, inner.read_remaining_vec())))
            }
        } else {
            let mut inner = PacketReader::new(&frame);
            let packet_id = inner.read_varint()?;
            Ok(Some((packet_id, inner.read_remaining_vec())))
        }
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
            read_buf: BytesMut::with_capacity(4096),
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

    /// Encodes and encrypts a raw `(packet_id, payload)` frame into the internal `write_buf`
    /// without immediately flushing to the underlying transport.
    ///
    /// Call [`Self::flush_pending_writes`] afterwards to deliver buffered frames cleanly while
    /// preserving AES-128/CFB8 keystream synchronization across cancellations.
    pub fn buffer_raw_packet(
        &mut self,
        packet_id: i32,
        payload: &[u8],
    ) -> Result<(), ProtocolError> {
        let wire = self.codec.encode_frame(packet_id, payload)?;
        self.write_buf.extend_from_slice(&wire);
        Ok(())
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

    /// Enables AES-128/CFB8 encryption using `secret` as both key and IV.
    ///
    /// Any already-buffered unread bytes in the read buffer are decrypted immediately
    /// so pipelined encrypted packets arriving right after `EncryptionResponse` decode cleanly.
    pub fn enable_encryption(&mut self, secret: &[u8; 16]) {
        self.codec.enable_encryption(secret);
        if !self.read_buf.is_empty() {
            self.codec.decrypt_in_place(&mut self.read_buf);
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> MinecraftStream<S> {
    /// Reads and decodes the next raw `(packet_id, payload)` from the stream.
    pub async fn read_raw_packet(&mut self) -> Result<(i32, Vec<u8>), ProtocolError> {
        loop {
            if let Some(pkt) = self.codec.try_decode_frame(&mut self.read_buf)? {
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
        let wire = self.codec.encode_frame(packet_id, payload)?;
        self.write_buf.extend_from_slice(&wire);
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
    use rustmc_types::{offline_uuid, ChatComponent};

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
