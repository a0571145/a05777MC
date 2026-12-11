//! Minecraft `26.4+` (`protocol >= 778`) Login session encryption primitives.
//!
//! Pure-Rust, zero-C-dependency implementation matching Mojang's Java 25 classes byte-for-byte:
//! - `net.minecraft.util.crypto.SessionKeyExchange` (RFC 7748 X25519 + RFC 5869 HKDF-SHA256)
//! - `net.minecraft.util.crypto.SessionKeys` (`computeIntegrityDigest`, `computeKeysAuthenticationDigest`)
//! - `net.minecraft.util.crypto.StreamCryptoUtils$IVGenerator` (`Arrays.hashCode` + `java.util.Random`)

use crate::error::ProtocolError;

/// `ConnectionOptionsPacket.FLAG_ENCRYPTION` (`0x01`).
pub const LOGIN_OPTION_ENCRYPTION: u8 = 0x01;
/// `ConnectionOptionsPacket.FLAG_COMPRESSION` (`0x02`).
pub const LOGIN_OPTION_COMPRESSION: u8 = 0x02;
/// `LoginPacketTypes.CLIENTBOUND_APPLY_OPTIONS` (`0x06`).
pub const CLIENTBOUND_APPLY_OPTIONS_PACKET_ID: i32 = 0x06;
/// `LoginPacketTypes.SERVERBOUND_OPTIONS_APPLIED` (`0x05`).
pub const SERVERBOUND_OPTIONS_APPLIED_PACKET_ID: i32 = 0x05;
/// Vanilla server peer name (`ServerLoginPacketListenerImpl.SERVER_NAME = "server"`).
pub const DEFAULT_SERVER_NAME: &str = "server";
/// Maximum accepted wire byte length for `ByteBufCodecs.X509_XDH_PUBLIC_KEY` (`256 + 128`).
pub const MAX_X509_XDH_PUBLIC_KEY_LEN: usize = 384;

/// RFC 8410 SubjectPublicKeyInfo DER header for `id-X25519` (OID `1.3.101.110`), 12 bytes.
pub const X25519_SPKI_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];

/// Exact DER length of a standard X.509 X25519 `SubjectPublicKeyInfo` (`12 + 32 = 44` bytes).
pub const X25519_SPKI_LEN: usize = 44;

/// Fixed 24-byte HKDF salt suffix from `SessionKeyExchange.SALT`:
/// `Longs.toByteArray(3195254534265565831L) || Longs.toByteArray(8302438179253405948L) || Longs.toByteArray(6794457759077931664L)`.
const SESSION_KEY_EXCHANGE_SALT_WORDS: [i64; 3] = [
    3_195_254_534_265_565_831,
    8_302_438_179_253_405_948,
    6_794_457_759_077_931_664,
];

const DIGEST_SEPARATOR: u8 = b'+';

// ===========================================================================
// Constant-time helpers & FIPS 180-4 SHA-256 / RFC 2104 HMAC-SHA256 / RFC 5869 HKDF-SHA256
// ===========================================================================

/// Constant-time byte-slice equality.
#[inline]
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

#[inline]
fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, uniquely borrowed mutable reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Pure FIPS 180-4 SHA-256 digest.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0x00);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for chunk in padded.as_chunks::<64>().0 {
        for (i, word) in w.iter_mut().take(16).enumerate() {
            let b = &chunk[i * 4..i * 4 + 4];
            *word = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// RFC 2104 HMAC-SHA256.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha256(key);
        k_block[..32].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = Vec::with_capacity(64 + data.len());
    for &b in &k_block {
        inner.push(b ^ 0x36);
    }
    inner.extend_from_slice(data);
    let inner_hash = sha256(&inner);

    let mut outer = [0u8; 64 + 32];
    for (i, &b) in k_block.iter().enumerate() {
        outer[i] = b ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    sha256(&outer)
}

/// RFC 5869 `HKDF-Extract` with SHA-256.
pub fn hkdf_sha256_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    if salt.is_empty() {
        hmac_sha256(&[0u8; 32], ikm)
    } else {
        hmac_sha256(salt, ikm)
    }
}

/// RFC 5869 `HKDF-Expand` with SHA-256 into a fixed-length output array (`N <= 255 * 32`).
pub fn hkdf_sha256_expand<const N: usize>(prk: &[u8; 32], info: &[u8]) -> [u8; N] {
    assert!(N <= 255 * 32, "HKDF-SHA256 output length exceeds RFC 5869 maximum");
    let mut okm = [0u8; N];
    let mut written = 0usize;
    let mut prev = [0u8; 32];
    let mut prev_len = 0usize;
    let mut counter: u8 = 1;

    while written < N {
        let mut msg = Vec::with_capacity(prev_len + info.len() + 1);
        msg.extend_from_slice(&prev[..prev_len]);
        msg.extend_from_slice(info);
        msg.push(counter);
        prev = hmac_sha256(prk, &msg);
        prev_len = 32;

        let take = (N - written).min(32);
        okm[written..written + take].copy_from_slice(&prev[..take]);
        written += take;
        counter = counter.wrapping_add(1);
    }
    okm
}

// ===========================================================================
// Pure-Rust Constant-Time RFC 7748 X25519 (GF(2^255 - 19), 5 x 51-bit limbs)
// ===========================================================================

const MASK51: u64 = (1u64 << 51) - 1;

/// Field element modulo $p = 2^{255} - 19$ in radix-$2^{51}$ representation.
#[derive(Copy, Clone, Debug)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Self = Self([0, 0, 0, 0, 0]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    #[inline]
    fn from_bytes(bytes: &[u8; 32]) -> Self {
        let load64 = |off: usize| -> u64 {
            u64::from_le_bytes([
                bytes[off],
                bytes[off + 1],
                bytes[off + 2],
                bytes[off + 3],
                bytes[off + 4],
                bytes[off + 5],
                bytes[off + 6],
                bytes[off + 7],
            ])
        };
        // Mask top bit of u-coordinate per RFC 7748 Section 5.
        let l0 = load64(0) & MASK51;
        let l1 = (load64(6) >> 3) & MASK51;
        let l2 = (load64(12) >> 6) & MASK51;
        let l3 = (load64(19) >> 1) & MASK51;
        let l4 = (load64(24) >> 12) & MASK51;
        Self([l0, l1, l2, l3, l4])
    }

    #[inline]
    fn add(self, rhs: Self) -> Self {
        Self([
            self.0[0] + rhs.0[0],
            self.0[1] + rhs.0[1],
            self.0[2] + rhs.0[2],
            self.0[3] + rhs.0[3],
            self.0[4] + rhs.0[4],
        ])
    }

    #[inline]
    fn sub(self, rhs: Self) -> Self {
        // Add 4p = 4 * (2^255 - 19) so limbs remain non-negative even when rhs limbs reach ~2^52.
        const P4_0: u64 = 4 * ((1u64 << 51) - 19);
        const P4_N: u64 = 4 * ((1u64 << 51) - 1);
        Self([
            (self.0[0] + P4_0) - rhs.0[0],
            (self.0[1] + P4_N) - rhs.0[1],
            (self.0[2] + P4_N) - rhs.0[2],
            (self.0[3] + P4_N) - rhs.0[3],
            (self.0[4] + P4_N) - rhs.0[4],
        ])
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        let a = self.0;
        let b = rhs.0;

        let a0 = a[0] as u128;
        let a1 = a[1] as u128;
        let a2 = a[2] as u128;
        let a3 = a[3] as u128;
        let a4 = a[4] as u128;

        let b0 = b[0] as u128;
        let b1 = b[1] as u128;
        let b2 = b[2] as u128;
        let b3 = b[3] as u128;
        let b4 = b[4] as u128;

        let b1_19 = b1 * 19;
        let b2_19 = b2 * 19;
        let b3_19 = b3 * 19;
        let b4_19 = b4 * 19;

        let mut t0 = a0 * b0 + a1 * b4_19 + a2 * b3_19 + a3 * b2_19 + a4 * b1_19;
        let mut t1 = a0 * b1 + a1 * b0 + a2 * b4_19 + a3 * b3_19 + a4 * b2_19;
        let mut t2 = a0 * b2 + a1 * b1 + a2 * b0 + a3 * b4_19 + a4 * b3_19;
        let mut t3 = a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + a4 * b4_19;
        let mut t4 = a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0;

        let c0 = t0 >> 51;
        t0 &= MASK51 as u128;
        t1 += c0;
        let c1 = t1 >> 51;
        t1 &= MASK51 as u128;
        t2 += c1;
        let c2 = t2 >> 51;
        t2 &= MASK51 as u128;
        t3 += c2;
        let c3 = t3 >> 51;
        t3 &= MASK51 as u128;
        t4 += c3;
        let c4 = t4 >> 51;
        t4 &= MASK51 as u128;

        t0 += c4 * 19;
        let c0_2 = t0 >> 51;
        t0 &= MASK51 as u128;
        t1 += c0_2;

        Self([t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64])
    }

    #[inline]
    fn mul_a24(self) -> Self {
        const A24: u128 = 121_665;
        let mut t0 = (self.0[0] as u128) * A24;
        let mut t1 = (self.0[1] as u128) * A24;
        let mut t2 = (self.0[2] as u128) * A24;
        let mut t3 = (self.0[3] as u128) * A24;
        let mut t4 = (self.0[4] as u128) * A24;

        let c0 = t0 >> 51;
        t0 &= MASK51 as u128;
        t1 += c0;
        let c1 = t1 >> 51;
        t1 &= MASK51 as u128;
        t2 += c1;
        let c2 = t2 >> 51;
        t2 &= MASK51 as u128;
        t3 += c2;
        let c3 = t3 >> 51;
        t3 &= MASK51 as u128;
        t4 += c3;
        let c4 = t4 >> 51;
        t4 &= MASK51 as u128;

        t0 += c4 * 19;
        let c0_2 = t0 >> 51;
        t0 &= MASK51 as u128;
        t1 += c0_2;

        Self([t0 as u64, t1 as u64, t2 as u64, t3 as u64, t4 as u64])
    }

    #[inline]
    fn sq(self) -> Self {
        self.mul(self)
    }

    #[inline]
    fn pow2k(mut self, k: u32) -> Self {
        for _ in 0..k {
            self = self.sq();
        }
        self
    }

    /// Computes $z^{p-2} = z^{2^{255}-21} \bmod p$ via the standard Curve25519 addition chain.
    fn invert(self) -> Self {
        let z2 = self.sq();
        let z9 = z2.pow2k(2).mul(self);
        let z11 = z9.mul(z2);
        let z_5_0 = z11.sq().mul(z9);
        let z_10_0 = z_5_0.pow2k(5).mul(z_5_0);
        let z_20_0 = z_10_0.pow2k(10).mul(z_10_0);
        let z_40_0 = z_20_0.pow2k(20).mul(z_20_0);
        let z_50_0 = z_40_0.pow2k(10).mul(z_10_0);
        let z_100_0 = z_50_0.pow2k(50).mul(z_50_0);
        let z_200_0 = z_100_0.pow2k(100).mul(z_100_0);
        let z_250_0 = z_200_0.pow2k(50).mul(z_50_0);
        z_250_0.pow2k(5).mul(z11)
    }

    #[inline]
    fn cswap(swap: u64, a: &mut Self, b: &mut Self) {
        let mask = 0u64.wrapping_sub(swap & 1);
        for i in 0..5 {
            let x = mask & (a.0[i] ^ b.0[i]);
            a.0[i] ^= x;
            b.0[i] ^= x;
        }
    }

    fn to_bytes(self) -> [u8; 32] {
        let mut h = self.0;
        // Full carry reduction to ensure every limb < 2^51.
        for _ in 0..2 {
            let c0 = h[0] >> 51;
            h[0] &= MASK51;
            h[1] += c0;
            let c1 = h[1] >> 51;
            h[1] &= MASK51;
            h[2] += c1;
            let c2 = h[2] >> 51;
            h[2] &= MASK51;
            h[3] += c2;
            let c3 = h[3] >> 51;
            h[3] &= MASK51;
            h[4] += c3;
            let c4 = h[4] >> 51;
            h[4] &= MASK51;
            h[0] += c4 * 19;
        }

        // Compute q = 1 iff h >= p = 2^255 - 19, then add 19*q and drop 2^255 bit.
        let mut q = (h[0] + 19) >> 51;
        q = (h[1] + q) >> 51;
        q = (h[2] + q) >> 51;
        q = (h[3] + q) >> 51;
        q = (h[4] + q) >> 51;

        h[0] += 19 * q;
        let c0 = h[0] >> 51;
        h[0] &= MASK51;
        h[1] += c0;
        let c1 = h[1] >> 51;
        h[1] &= MASK51;
        h[2] += c1;
        let c2 = h[2] >> 51;
        h[2] &= MASK51;
        h[3] += c2;
        let c3 = h[3] >> 51;
        h[3] &= MASK51;
        h[4] = (h[4] + c3) & MASK51;

        // Pack 5 x 51-bit limbs into 32 little-endian bytes.
        let mut out = [0u8; 32];
        let mut bit_pos = 0usize;
        let mut acc: u128 = 0;
        let mut out_idx = 0usize;
        for &limb in &h {
            acc |= (limb as u128) << bit_pos;
            bit_pos += 51;
            while bit_pos >= 8 && out_idx < 32 {
                out[out_idx] = (acc & 0xFF) as u8;
                acc >>= 8;
                bit_pos -= 8;
                out_idx += 1;
            }
        }
        while out_idx < 32 {
            out[out_idx] = (acc & 0xFF) as u8;
            acc >>= 8;
            out_idx += 1;
        }
        out
    }
}

/// Computes RFC 7748 `X25519(scalar, u_coord)` in constant time.
///
/// Returns `None` if the resulting shared secret is the all-zero low-order point (RFC 7748 §6.1).
pub fn x25519(scalar: &[u8; 32], u_coord: &[u8; 32]) -> Option<[u8; 32]> {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;

    let x_1 = Fe::from_bytes(u_coord);
    let mut x_2 = Fe::ONE;
    let mut z_2 = Fe::ZERO;
    let mut x_3 = x_1;
    let mut z_3 = Fe::ONE;
    let mut swap = 0u64;

    for t in (0..255).rev() {
        let k_t = ((k[t >> 3] >> (t & 7)) & 1) as u64;
        swap ^= k_t;
        Fe::cswap(swap, &mut x_2, &mut x_3);
        Fe::cswap(swap, &mut z_2, &mut z_3);
        swap = k_t;

        let a = x_2.add(z_2);
        let aa = a.sq();
        let b = x_2.sub(z_2);
        let bb = b.sq();
        let e = aa.sub(bb);
        let c = x_3.add(z_3);
        let d = x_3.sub(z_3);
        let da = d.mul(a);
        let cb = c.mul(b);
        x_3 = da.add(cb).sq();
        z_3 = x_1.mul(da.sub(cb).sq());
        x_2 = aa.mul(bb);
        z_2 = e.mul(aa.add(e.mul_a24()));
    }

    Fe::cswap(swap, &mut x_2, &mut x_3);
    Fe::cswap(swap, &mut z_2, &mut z_3);

    let res = x_2.mul(z_2.invert()).to_bytes();
    let mut or_acc = 0u8;
    for &b in &res {
        or_acc |= b;
    }
    if or_acc == 0 {
        None
    } else {
        Some(res)
    }
}

/// Derives the 32-byte X25519 public key for `private_key` using the Curve25519 basepoint `u = 9`.
pub fn x25519_public_key(private_key: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(private_key, &base).expect("X25519 basepoint scalar multiplication is never zero")
}

/// Encodes a 32-byte raw X25519 public key into a 44-byte RFC 8410 X.509 `SubjectPublicKeyInfo`.
pub fn encode_x25519_spki(raw_public_key: &[u8; 32]) -> [u8; X25519_SPKI_LEN] {
    let mut out = [0u8; X25519_SPKI_LEN];
    out[..12].copy_from_slice(&X25519_SPKI_PREFIX);
    out[12..].copy_from_slice(raw_public_key);
    out
}

/// Validates and decodes an RFC 8410 X.509 X25519 `SubjectPublicKeyInfo` into its 32-byte raw key.
pub fn decode_x25519_spki(spki: &[u8]) -> Result<[u8; 32], ProtocolError> {
    if spki.len() != X25519_SPKI_LEN || spki[..12] != X25519_SPKI_PREFIX {
        return Err(ProtocolError::InvalidFrame(format!(
            "invalid X.509 X25519 SubjectPublicKeyInfo (len={})",
            spki.len()
        )));
    }
    let mut raw = [0u8; 32];
    raw.copy_from_slice(&spki[12..]);
    Ok(raw)
}

// ===========================================================================
// RFC 4648 Extended Hex Base32 (`org.apache.commons.codec.binary.Base32` hex table)
// ===========================================================================

fn encode_base32_hex_25(input: &[u8; 25]) -> String {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTUV";
    let mut out = String::with_capacity(40);
    for chunk in input.as_chunks::<5>().0 {
        let bits: u64 = ((chunk[0] as u64) << 32)
            | ((chunk[1] as u64) << 24)
            | ((chunk[2] as u64) << 16)
            | ((chunk[3] as u64) << 8)
            | (chunk[4] as u64);
        for shift in (0..40).step_by(5).rev() {
            let idx = ((bits >> shift) & 0x1F) as usize;
            out.push(ALPHABET[idx] as char);
        }
    }
    out
}

// ===========================================================================
// Mojang 26.4 `StreamCryptoUtils$IVGenerator` (`Arrays.hashCode` + `java.util.Random`)
// ===========================================================================

/// Exact Java `java.util.Arrays.hashCode(byte[])`.
#[inline]
fn java_arrays_hash_code(bytes: &[u8]) -> i32 {
    let mut result: i32 = 1;
    for &b in bytes {
        result = result.wrapping_mul(31).wrapping_add(i32::from(b as i8));
    }
    result
}

/// Exact `java.util.Random` 48-bit LCG implementing `new Random(long)` and `nextBytes(byte[16])`.
struct JavaRandom {
    seed: u64,
}

impl JavaRandom {
    const MULTIPLIER: u64 = 0x5DEECE66D;
    const ADDEND: u64 = 0xB;
    const MASK: u64 = (1u64 << 48) - 1;

    #[inline]
    fn new(seed: i64) -> Self {
        Self {
            seed: ((seed as u64) ^ Self::MULTIPLIER) & Self::MASK,
        }
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        self.seed = (self.seed.wrapping_mul(Self::MULTIPLIER).wrapping_add(Self::ADDEND)) & Self::MASK;
        (self.seed >> 16) as u32
    }

    fn next_bytes_16(&mut self) -> [u8; 16] {
        let mut out = [0u8; 16];
        for chunk in out.as_chunks_mut::<4>().0 {
            let mut rnd = self.next_u32();
            for b in chunk.iter_mut() {
                *b = (rnd & 0xFF) as u8;
                rnd >>= 8;
            }
        }
        out
    }
}

/// Matching pair of 16-byte AES-128-CFB8 IVs derived via `StreamCryptoUtils$IVGenerator`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct IvPair {
    /// Server outbound (encrypt) / Client inbound (decrypt) IV.
    pub server_to_client: [u8; 16],
    /// Client outbound (encrypt) / Server inbound (decrypt) IV.
    pub client_to_server: [u8; 16],
}

impl IvPair {
    /// Derives `(server_to_client, client_to_server)` IVs from `integrity_digest` using Mojang's
    /// exact `StreamCryptoUtils$IVGenerator(digest).generatePair()` algorithm.
    pub fn from_integrity_digest(integrity_digest: &[u8]) -> Self {
        let seed = i64::from(java_arrays_hash_code(integrity_digest));
        let mut rng = JavaRandom::new(seed);
        let server_to_client = rng.next_bytes_16();
        let client_to_server = rng.next_bytes_16();
        Self {
            server_to_client,
            client_to_server,
        }
    }

    /// Returns the inbound (decryption) IV for `side`.
    #[inline]
    pub const fn inbound_iv(&self, side: SessionSide) -> [u8; 16] {
        match side {
            SessionSide::Server => self.client_to_server,
            SessionSide::Client => self.server_to_client,
        }
    }

    /// Returns the outbound (encryption) IV for `side`.
    #[inline]
    pub const fn outbound_iv(&self, side: SessionSide) -> [u8; 16] {
        match side {
            SessionSide::Server => self.server_to_client,
            SessionSide::Client => self.client_to_server,
        }
    }
}

// ===========================================================================
// Mojang 26.4 `SessionKeyExchange` & `SessionKeys`
// ===========================================================================

/// Role in Mojang's 26.4 `SessionKeyExchange` (`Server == Side.A`, `Client == Side.B`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum SessionSide {
    /// `SessionKeyExchange.DEFAULT_SERVER_SIDE` (`Side.A`).
    Server,
    /// `SessionKeyExchange.DEFAULT_CLIENT_SIDE` (`Side.B`).
    Client,
}

/// Shared session parameters bound into HKDF and the integrity HMAC (`SessionCommonInfo`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SessionCommonInfo {
    pub protocol_version: i32,
    pub salt: i64,
    pub authentication_requested: bool,
}

/// Ephemeral X25519 keypair for a single 26.4 Login key exchange.
#[derive(Clone)]
pub struct X25519KeyPair {
    private_key: [u8; 32],
    public_spki: [u8; X25519_SPKI_LEN],
}

impl X25519KeyPair {
    /// Constructs a keypair from a 32-byte random private scalar.
    pub fn from_private_bytes(private_key: [u8; 32]) -> Self {
        let raw_pub = x25519_public_key(&private_key);
        let public_spki = encode_x25519_spki(&raw_pub);
        Self {
            private_key,
            public_spki,
        }
    }

    /// Returns the 44-byte RFC 8410 X.509 `SubjectPublicKeyInfo` DER bytes.
    #[inline]
    pub fn public_key_spki(&self) -> &[u8; X25519_SPKI_LEN] {
        &self.public_spki
    }

    /// Returns the 32-byte raw private scalar.
    #[inline]
    pub fn private_key_bytes(&self) -> &[u8; 32] {
        &self.private_key
    }
}

impl Drop for X25519KeyPair {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.private_key);
    }
}

/// Derived 26.4 session keys matching `net.minecraft.util.crypto.SessionKeys`.
#[derive(Clone, Eq, PartialEq)]
pub struct SessionKeys {
    pub common_info: SessionCommonInfo,
    pub server_name: String,
    pub server_spki: [u8; X25519_SPKI_LEN],
    pub client_name: String,
    pub client_spki: [u8; X25519_SPKI_LEN],
    /// Server-to-client (`a_to_b`) 16-byte AES-128 key.
    pub stream_a_to_b: [u8; 16],
    /// Client-to-server (`b_to_a`) 16-byte AES-128 key.
    pub stream_b_to_a: [u8; 16],
    /// 32-byte HMAC-SHA256 key for `computeKeysAuthenticationDigest`.
    pub auth_signature: [u8; 32],
    /// 32-byte HMAC-SHA256 key for `computeIntegrityDigest`.
    pub integrity_signature: [u8; 32],
}

impl std::fmt::Debug for SessionKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionKeys")
            .field("common_info", &self.common_info)
            .field("server_name", &self.server_name)
            .field("client_name", &self.client_name)
            .field("stream_a_to_b", &"<redacted>")
            .field("stream_b_to_a", &"<redacted>")
            .field("auth_signature", &"<redacted>")
            .field("integrity_signature", &"<redacted>")
            .finish()
    }
}

impl Drop for SessionKeys {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.stream_a_to_b);
        zeroize_bytes(&mut self.stream_b_to_a);
        zeroize_bytes(&mut self.auth_signature);
        zeroize_bytes(&mut self.integrity_signature);
    }
}

impl SessionKeys {
    /// Performs the full 26.4 X25519 + HKDF-SHA256 session key derivation for `side`.
    pub fn derive(
        side: SessionSide,
        own_keypair: &X25519KeyPair,
        own_name: &str,
        peer_spki_bytes: &[u8],
        peer_name: &str,
        common_info: SessionCommonInfo,
    ) -> Result<Self, ProtocolError> {
        let peer_raw_pub = decode_x25519_spki(peer_spki_bytes)?;
        let peer_spki = encode_x25519_spki(&peer_raw_pub);

        let shared_secret = x25519(own_keypair.private_key_bytes(), &peer_raw_pub).ok_or_else(
            || {
                ProtocolError::InvalidFrame(
                    "X25519 key agreement produced all-zero low-order shared secret".to_string(),
                )
            },
        )?;

        let (server_name, server_spki, client_name, client_spki) = match side {
            SessionSide::Server => (
                own_name.to_string(),
                *own_keypair.public_key_spki(),
                peer_name.to_string(),
                peer_spki,
            ),
            SessionSide::Client => (
                peer_name.to_string(),
                peer_spki,
                own_name.to_string(),
                *own_keypair.public_key_spki(),
            ),
        };

        let mut salt = [0u8; 32];
        salt[..8].copy_from_slice(&common_info.salt.to_be_bytes());
        salt[8..16].copy_from_slice(&SESSION_KEY_EXCHANGE_SALT_WORDS[0].to_be_bytes());
        salt[16..24].copy_from_slice(&SESSION_KEY_EXCHANGE_SALT_WORDS[1].to_be_bytes());
        salt[24..32].copy_from_slice(&SESSION_KEY_EXCHANGE_SALT_WORDS[2].to_be_bytes());

        let prk = hkdf_sha256_extract(&salt, &shared_secret);

        let conn_params = format!(
            "a={server_name};b={client_name};protocol={}",
            common_info.protocol_version
        );
        let auth_params = format!("a={server_name};b={client_name}");

        let info_a_to_b = format!("a_to_b;{conn_params}");
        let info_b_to_a = format!("b_to_a;{conn_params}");
        let info_auth = format!("authenticate;{auth_params}");
        let info_verify = format!("verify;{auth_params}");

        let stream_a_to_b: [u8; 16] = hkdf_sha256_expand(&prk, info_a_to_b.as_bytes());
        let stream_b_to_a: [u8; 16] = hkdf_sha256_expand(&prk, info_b_to_a.as_bytes());
        let auth_signature: [u8; 32] = hkdf_sha256_expand(&prk, info_auth.as_bytes());
        let integrity_signature: [u8; 32] = hkdf_sha256_expand(&prk, info_verify.as_bytes());

        Ok(Self {
            common_info,
            server_name,
            server_spki,
            client_name,
            client_spki,
            stream_a_to_b,
            stream_b_to_a,
            auth_signature,
            integrity_signature,
        })
    }

    /// Returns the inbound (decryption) 16-byte AES-128 stream key for `side`.
    #[inline]
    pub const fn inbound_stream_key(&self, side: SessionSide) -> [u8; 16] {
        match side {
            SessionSide::Server => self.stream_b_to_a,
            SessionSide::Client => self.stream_a_to_b,
        }
    }

    /// Returns the outbound (encryption) 16-byte AES-128 stream key for `side`.
    #[inline]
    pub const fn outbound_stream_key(&self, side: SessionSide) -> [u8; 16] {
        match side {
            SessionSide::Server => self.stream_a_to_b,
            SessionSide::Client => self.stream_b_to_a,
        }
    }

    /// Computes the 32-byte integrity HMAC (`SessionKeys.computeIntegrityDigest`) sent in
    /// `ServerboundKeyPacket.signature` and used to seed `IvPair`.
    pub fn compute_integrity_digest(&self) -> [u8; 32] {
        let mut msg = Vec::with_capacity(
            4 + 1 + 8 + 1 + 1 + 1 + self.server_name.len() + 1 + 44 + 1 + self.client_name.len()
                + 1
                + 44,
        );
        // SessionCommonInfo.addToDigest
        msg.extend_from_slice(&self.common_info.protocol_version.to_be_bytes());
        msg.push(DIGEST_SEPARATOR);
        msg.extend_from_slice(&self.common_info.salt.to_be_bytes());
        msg.push(DIGEST_SEPARATOR);
        msg.push(if self.common_info.authentication_requested {
            1
        } else {
            2
        });
        msg.push(DIGEST_SEPARATOR);
        // peerInfoA.addToDigest (server)
        msg.extend_from_slice(self.server_name.as_bytes());
        msg.push(DIGEST_SEPARATOR);
        msg.extend_from_slice(&self.server_spki);
        msg.push(DIGEST_SEPARATOR);
        // peerInfoB.addToDigest (client)
        msg.extend_from_slice(self.client_name.as_bytes());
        msg.push(DIGEST_SEPARATOR);
        msg.extend_from_slice(&self.client_spki);

        hmac_sha256(&self.integrity_signature, &msg)
    }

    /// Verifies a client-supplied 32-byte integrity signature in constant time.
    #[inline]
    pub fn verify_integrity_digest(&self, candidate: &[u8; 32]) -> bool {
        let expected = self.compute_integrity_digest();
        ct_eq(&expected, candidate)
    }

    /// Computes the 40-character RFC 4648 Base32hex Mojang `hasJoined` `serverId`
    /// (`SessionKeys.computeKeysAuthenticationDigest`).
    pub fn compute_keys_authentication_digest(&self) -> String {
        let mut msg = [0u8; X25519_SPKI_LEN + 1 + X25519_SPKI_LEN];
        msg[..X25519_SPKI_LEN].copy_from_slice(&self.server_spki);
        msg[X25519_SPKI_LEN] = DIGEST_SEPARATOR;
        msg[X25519_SPKI_LEN + 1..].copy_from_slice(&self.client_spki);

        let full = hmac_sha256(&self.auth_signature, &msg);
        let mut prefix25 = [0u8; 25];
        prefix25.copy_from_slice(&full[..25]);
        encode_base32_hex_25(&prefix25)
    }

    /// Derives the AES-128-CFB8 `(server_to_client, client_to_server)` IV pair from
    /// [`Self::compute_integrity_digest`].
    pub fn derive_iv_pair(&self) -> IvPair {
        IvPair::from_integrity_digest(&self.compute_integrity_digest())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::PacketCodec;

    fn hex_decode<const N: usize>(s: &str) -> [u8; N] {
        assert_eq!(s.len(), N * 2);
        let mut out = [0u8; N];
        for i in 0..N {
            out[i] = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }

    fn hex_encode(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn rfc7748_x25519_test_vectors_and_low_order_rejection() {
        // RFC 7748 Section 5.2 scalar-multiplication vectors
        let scalar1 = hex_decode::<32>(
            "a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4",
        );
        let u1 = hex_decode::<32>(
            "e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c",
        );
        let out1 = x25519(&scalar1, &u1).unwrap();
        assert_eq!(
            hex_encode(&out1),
            "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552"
        );

        let scalar2 = hex_decode::<32>(
            "4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d",
        );
        let u2 = hex_decode::<32>(
            "e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493",
        );
        let out2 = x25519(&scalar2, &u2).unwrap();
        assert_eq!(
            hex_encode(&out2),
            "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957"
        );

        // RFC 7748 Section 6.1 Diffie-Hellman Alice & Bob
        let alice_priv = hex_decode::<32>(
            "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
        );
        let bob_priv = hex_decode::<32>(
            "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb",
        );
        let alice_pub = x25519_public_key(&alice_priv);
        let bob_pub = x25519_public_key(&bob_priv);
        assert_eq!(
            hex_encode(&alice_pub),
            "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );
        assert_eq!(
            hex_encode(&bob_pub),
            "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        );
        let shared_a = x25519(&alice_priv, &bob_pub).unwrap();
        let shared_b = x25519(&bob_priv, &alice_pub).unwrap();
        assert_eq!(shared_a, shared_b);
        assert_eq!(
            hex_encode(&shared_a),
            "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742"
        );

        // Low-order all-zero public key must be rejected per RFC 7748 Section 6.1
        assert!(x25519(&alice_priv, &[0u8; 32]).is_none());
    }

    #[test]
    fn rfc5869_hkdf_sha256_test_case_1() {
        let ikm = [0x0bu8; 22];
        let salt = hex_decode::<13>("000102030405060708090a0b0c");
        let info = hex_decode::<10>("f0f1f2f3f4f5f6f7f8f9");
        let prk = hkdf_sha256_extract(&salt, &ikm);
        assert_eq!(
            hex_encode(&prk),
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5"
        );
        let okm: [u8; 42] = hkdf_sha256_expand(&prk, &info);
        assert_eq!(
            hex_encode(&okm),
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
        );
    }

    #[test]
    fn java25_minecraft_26_4_official_client_jar_crypto_vectors() {
        // Authoritative vectors generated directly by Mojang's official 26.4 `client.jar`
        // (`SessionKeyExchange`, `SessionKeys`, `StreamCryptoUtils$IVGenerator`, `StreamCryptoUtils.getCipher`).
        let server_kp = X25519KeyPair::from_private_bytes(hex_decode::<32>(
            "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a",
        ));
        let client_kp = X25519KeyPair::from_private_bytes(hex_decode::<32>(
            "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb",
        ));

        assert_eq!(
            hex_encode(server_kp.public_key_spki()),
            "302a300506032b656e0321008520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"
        );
        assert_eq!(
            hex_encode(client_kp.public_key_spki()),
            "302a300506032b656e032100de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f"
        );

        let cases = [
            (
                true,
                "8f48d9d145de9e70f81197b8d1a60f4ec2b361d52785728ca1cac5cce6ba86f3",
                "7a2328ab0d04a9e7ab0f092841ffddc7",
                "fd52fe5ad51a3ee0ec5916727030bec2",
                "28e9a1bc28ba774f4d51b5d109e5da635990ce6f54e00618bb743e1f549f75a547e25a0db8271d71f66639d89a4bfde73e12b4c5a8",
            ),
            (
                false,
                "3d6e9a57539dc333b55a798ca9f555577d340438ddb59cc972974595e2131fe9",
                "e73e833feb1c49efd922edc9fa5f1b87",
                "3e63ffd54b58b25bcd5f64cb6974c9cc",
                "9d1b5c42cf074cbcd535fdb126cf9aabe5568007cbbb5df854a52ec591589367f7d84c9886e5cca09db78a5bcaf800228609c12cdc",
            ),
        ];

        for (auth_req, exp_integrity, exp_iv_s2c, exp_iv_c2s, exp_ct_s2c) in cases {
            let common = SessionCommonInfo {
                protocol_version: 778,
                salt: 0x1122_3344_5566_7788,
                authentication_requested: auth_req,
            };
            let srv = SessionKeys::derive(
                SessionSide::Server,
                &server_kp,
                DEFAULT_SERVER_NAME,
                client_kp.public_key_spki(),
                "Test264",
                common,
            )
            .unwrap();
            let cli = SessionKeys::derive(
                SessionSide::Client,
                &client_kp,
                "Test264",
                server_kp.public_key_spki(),
                DEFAULT_SERVER_NAME,
                common,
            )
            .unwrap();
            assert_eq!(srv, cli);

            assert_eq!(hex_encode(&srv.stream_a_to_b), "4e0597138a15336cea1fc6b121017258");
            assert_eq!(hex_encode(&srv.stream_b_to_a), "8f867ed84bfc9b675e4ddf4c90cc3018");
            assert_eq!(
                hex_encode(&srv.auth_signature),
                "f07f40a4fb44d8421177f178cf767173fff3bf58aa88e4f85c4b380e682b228c"
            );
            assert_eq!(
                hex_encode(&srv.integrity_signature),
                "e24b245d8c258d0e5ee9b210e0b98ace4e7104da5030fb40d2d956dcc172b69e"
            );

            let integrity = srv.compute_integrity_digest();
            assert_eq!(hex_encode(&integrity), exp_integrity);
            assert!(srv.verify_integrity_digest(&integrity));
            let mut tampered = integrity;
            tampered[0] ^= 0x01;
            assert!(!srv.verify_integrity_digest(&tampered));

            assert_eq!(
                srv.compute_keys_authentication_digest(),
                "Q7DR9H12UP7KO8JA54LRSK3VG36JMLC9BF9UMQU4"
            );

            let ivs = srv.derive_iv_pair();
            assert_eq!(hex_encode(&ivs.server_to_client), exp_iv_s2c);
            assert_eq!(hex_encode(&ivs.client_to_server), exp_iv_c2s);

            // Verify AES-128-CFB8 separate key + IV ciphertext matches Java StreamCryptoUtils bit-for-bit!
            let mut srv_codec = PacketCodec::new();
            srv_codec.enable_encryption_with_keys(
                &srv.outbound_stream_key(SessionSide::Server),
                &ivs.outbound_iv(SessionSide::Server),
                &srv.inbound_stream_key(SessionSide::Server),
                &ivs.inbound_iv(SessionSide::Server),
            );
            let mut cli_codec = PacketCodec::new();
            cli_codec.enable_encryption_with_keys(
                &cli.outbound_stream_key(SessionSide::Client),
                &ivs.outbound_iv(SessionSide::Client),
                &cli.inbound_stream_key(SessionSide::Client),
                &ivs.inbound_iv(SessionSide::Client),
            );

            let plain = b"Hello Minecraft 26.4 X25519+HKDF-SHA256 AES-128-CFB8!";
            let mut buf = plain.to_vec();
            srv_codec.encrypt_in_place(&mut buf);
            assert_eq!(hex_encode(&buf), exp_ct_s2c);
            cli_codec.decrypt_in_place(&mut buf);
            assert_eq!(buf.as_slice(), plain);

            // Reverse direction (C -> S uses distinct key streamBToA & IV clientToServer!)
            let mut rev = b"Client to server message on distinct key+IV!".to_vec();
            let rev_plain = rev.clone();
            cli_codec.encrypt_in_place(&mut rev);
            assert_ne!(rev, rev_plain);
            srv_codec.decrypt_in_place(&mut rev);
            assert_eq!(rev, rev_plain);
        }

        // Negative salt vector verified against Java 25 `client.jar`
        let mut s_priv = [0u8; 32];
        let mut c_priv = [0u8; 32];
        for i in 0..32 {
            s_priv[i] = (i + 1) as u8;
            c_priv[i] = (200 - i) as u8;
        }
        let s_kp = X25519KeyPair::from_private_bytes(s_priv);
        let c_kp = X25519KeyPair::from_private_bytes(c_priv);
        let neg_keys = SessionKeys::derive(
            SessionSide::Server,
            &s_kp,
            DEFAULT_SERVER_NAME,
            c_kp.public_key_spki(),
            "Steve_99",
            SessionCommonInfo {
                protocol_version: 778,
                salt: -9_123_456_789_012_345_678,
                authentication_requested: true,
            },
        )
        .unwrap();
        assert_eq!(
            hex_encode(&neg_keys.compute_integrity_digest()),
            "a8bc2c0f6f97ece08a88af97936ec83b79fdccca4511fb0a8eb50ed290c34468"
        );
        assert_eq!(
            neg_keys.compute_keys_authentication_digest(),
            "0SKADNN1K1HTODU5JFL5KBIUFOBFHPP55777B7BG"
        );
        let neg_ivs = neg_keys.derive_iv_pair();
        assert_eq!(
            hex_encode(&neg_ivs.server_to_client),
            "6bc7876ef145f81671c8d983c2eeaf6b"
        );
        assert_eq!(
            hex_encode(&neg_ivs.client_to_server),
            "f79cb711892f27a71236c2c684510d68"
        );

        // Negative `Arrays.hashCode` (-69) sign-extension vector verified against Java 25 `IVGenerator`
        let neg_hc_ivs = IvPair::from_integrity_digest(&[(-100i8) as u8]);
        assert_eq!(java_arrays_hash_code(&[(-100i8) as u8]), -69);
        assert_eq!(
            hex_encode(&neg_hc_ivs.server_to_client),
            "a0a36846450c3725f356b67b67a7d712"
        );
        assert_eq!(
            hex_encode(&neg_hc_ivs.client_to_server),
            "c090c1e1dc6af8267263ad380b0b828d"
        );
    }

    #[test]
    fn decode_x25519_spki_rejects_malformed_inputs() {
        assert!(decode_x25519_spki(&[]).is_err());
        assert!(decode_x25519_spki(&[0u8; 44]).is_err());
        let mut wrong_oid = encode_x25519_spki(&[1u8; 32]);
        wrong_oid[8] = 0x6f; // X448 OID instead of X25519
        assert!(decode_x25519_spki(&wrong_oid).is_err());
    }
}
