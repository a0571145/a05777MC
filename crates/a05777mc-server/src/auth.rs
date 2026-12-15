//! Authentication, Notchian Mojang SHA-1 server hash, RSA-1024 keypair generation,
//! and pluggable [`SessionVerifier`] trait.

use anyhow::{anyhow, Context};
use async_trait::async_trait;
use num_bigint::BigInt;
use rand::rngs::OsRng;
use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Sign, PrivateKey, PublicKey};
use a05777mc_types::{parse_uuid_flexible, GameProfile, NetworkConfig, ProfileProperty, ServerConfig, ServerLanguage};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use std::io::Read;
use std::net::IpAddr;
use std::time::Duration;

/// Adapter bridging `rand 0.8`'s [`OsRng`] to `rsa 0.10`'s [`rsa::rand_core::TryCryptoRng`].
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RsaOsRng;

impl rsa::rand_core::TryRng for RsaOsRng {
    type Error = rand::Error;

    fn try_next_u32(&mut self) -> Result<u32, Self::Error> {
        let mut buf = [0u8; 4];
        rand::RngCore::try_fill_bytes(&mut OsRng, &mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn try_next_u64(&mut self) -> Result<u64, Self::Error> {
        let mut buf = [0u8; 8];
        rand::RngCore::try_fill_bytes(&mut OsRng, &mut buf)?;
        Ok(u64::from_le_bytes(buf))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Self::Error> {
        rand::RngCore::try_fill_bytes(&mut OsRng, dst)
    }
}

impl rsa::rand_core::TryCryptoRng for RsaOsRng {}

/// Default official Mojang session verification (`hasJoined`) endpoint.
pub const DEFAULT_MOJANG_HAS_JOINED_URL: &str =
    "https://sessionserver.mojang.com/session/minecraft/hasJoined";

/// Maximum accepted response payload size from a `hasJoined` session endpoint (64 KiB).
const MAX_HAS_JOINED_RESPONSE_BYTES: u64 = 64 * 1024;

/// RFC 8017 Section 9.2 ASN.1 DER `DigestInfo` prefix for SHA-1 (`1.3.14.3.2.26`).
pub(crate) const SHA1_PKCS1_PREFIX: &[u8] = &[
    0x30, 0x21, 0x30, 0x09, 0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a, 0x05, 0x00, 0x04, 0x14,
];

/// Official Mojang `playerCertificateKeys` (RSA-4096 SubjectPublicKeyInfo DER, Base64)
/// published at `https://api.minecraftservices.com/publickeys` for `1.19–1.19.2` `ProfilePublicKey`
/// certificate validation.
const MOJANG_PLAYER_CERTIFICATE_KEYS_B64: &[&str] = &[
    "MIICIjANBgkqhkiG9w0BAQEFAAOCAg8AMIICCgKCAgEAylB4B6m5lz7jwrcFz6Fd/fnfUhcvlxsTSn5kIK/2aGG1C3kMy4VjhwlxF6BFUSnfxhNswPjh3ZitkBxEAFY25uzkJFRwHwVA9mdwjashXILtR6OqdLXXFVyUPIURLOSWqGNBtb08EN5fMnG8iFLgEJIBMxs9BvF3s3/FhuHyPKiVTZmXY0WY4ZyYqvoKR+XjaTRPPvBsDa4WI2u1zxXMeHlodT3lnCzVvyOYBLXL6CJgByuOxccJ8hnXfF9yY4F0aeL080Jz/3+EBNG8RO4ByhtBf4Ny8NQ6stWsjfeUIvH7bU/4zCYcYOq4WrInXHqS8qruDmIl7P5XXGcabuzQstPf/h2CRAUpP/PlHXcMlvewjmGU6MfDK+lifScNYwjPxRo4nKTGFZf/0aqHCh/EAsQyLKrOIYRE0lDG3bzBh8ogIMLAugsAfBb6M3mqCqKaTMAf/VAjh5FFJnjS+7bE+bZEV0qwax1CEoPPJL1fIQjOS8zj086gjpGRCtSy9+bTPTfTR/SJ+VUB5G2IeCItkNHpJX2ygojFZ9n5Fnj7R9ZnOM+L8nyIjPu3aePvtcrXlyLhH/hvOfIOjPxOlqW+O5QwSFP4OEcyLAUgDdUgyW36Z5mB285uKW/ighzZsOTevVUG2QwDItObIV6i8RCxFbN2oDHyPaO5j1tTaBNyVt8CAwEAAQ==",
    "MIICIjANBgkqhkiG9w0BAQEFAAOCAg8AMIICCgKCAgEAt4t9NPuu7cktclnaH7eZj0omkLcJHeLz5MKsyJEntHZ0INtuBjSSul3Pp3pBeJN8k3ADdcdBLUN90bcAi7WsQqTx3Ft363q3W7TbM8j2iTEdp/0uVspoRt/DP1tkaWFs/w2WwUv9jbVoBUzfUc4pSTIxRwdjmqjZQfvjwKNDbOx3IhP2H0WXodbISejPi1wBZqNW4m1rnZAXp/EpUguxA8mobCa4vUCBkyFDyXdl69/wUSJHyCPmgcMJ364OlAhIqtwVPShBZObvrK/f0BYk6ShJD3N7TFDatSYsIIdcTKRknaIm91s+EsMrdB9U4Yw+ZJ/pyCB4S3vk8zfDCnb0DWIxYH3/EMzaxl77djmTmMzi/JDITup5z3jfWtRZmrAhU2/+W5IO5hEpo3/bCS9PXIY5xb41Lmp2ZO8dXKtyD66Chchy0W129n8vPl2GIruOdrxsjZAHnneyAb9jm0uaGaphwnEnuecX/qgHY6ZMtayvLLsPst8PO6R1vufMy8WqjK+j7LnC1krL7CPDg0NEhyQTmw5l+NCNjSlvB1juM9V4PARg0bYCOkGXm7ydRCjSSH8CJXZpwnd5cBB5WKAX3KPzutRgMi/LFwNSMZzFuUyXaYOZPpD259yqph1LmGqegEdDriACVU+dVEONFMm8eIuBofe7ljmsAFKW9BINwK0CAwEAAQ==",
];

/// RFC 8017 Section 9.2 ASN.1 DER `DigestInfo` prefix for SHA-256 (`2.16.840.1.101.3.4.2.1`).
pub(crate) const SHA256_PKCS1_PREFIX: &[u8] = &[
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// Pure FIPS 180-4 SHA-256 digest (used for `1.19–1.19.2` PKCS#1 v1.5 RSA signature verification).
pub(crate) fn sha256(data: &[u8]) -> [u8; 32] {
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

/// Volatile-zeroizes a byte slice so secret key material is cleared from stack/heap memory.
#[inline]
fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, uniquely borrowed mutable reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// RFC 2104 HMAC-SHA256 keyed with a fixed 32-byte key (zeroizes intermediate pads/digests).
fn hmac_sha256_32(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut inner = Vec::with_capacity(64 + msg.len());
    for &kb in key {
        inner.push(kb ^ 0x36);
    }
    inner.resize(64, 0x36);
    inner.extend_from_slice(msg);
    let mut inner_hash = sha256(&inner);
    zeroize_bytes(&mut inner);

    let mut outer = [0x5cu8; 64 + 32];
    for (dst, &kb) in outer[..32].iter_mut().zip(key.iter()) {
        *dst = kb ^ 0x5c;
    }
    outer[64..].copy_from_slice(&inner_hash);
    let out = sha256(&outer);
    zeroize_bytes(&mut inner_hash);
    zeroize_bytes(&mut outer);
    out
}

/// Maximum accepted DER-encoded `SubjectPublicKeyInfo` length for `1.19–1.19.2` `ProfilePublicKey`
/// RSA public keys (sufficient for 4096-bit keys ~550 bytes, rejecting oversized DoS payloads).
pub const MAX_PROFILE_RSA_KEY_DER_LEN: usize = 600;

/// Maximum accepted RSA key bit-length for `1.19–1.19.2` `ProfilePublicKey` verification.
pub const MAX_PROFILE_RSA_KEY_BITS: usize = 4096;

/// Verifies an `RSASSA-PKCS1-v1_5` SHA-256 signature against a SubjectPublicKeyInfo ASN.1 DER
/// RSA public key (used for `1.19–1.19.2` `EncryptionVerifyChallenge::SignedSalt`).
pub fn verify_pkcs1v15_sha256_der(der_pubkey: &[u8], message: &[u8], signature: &[u8]) -> bool {
    if der_pubkey.is_empty()
        || der_pubkey.len() > MAX_PROFILE_RSA_KEY_DER_LEN
        || signature.is_empty()
        || signature.len() > 512
    {
        return false;
    }
    let Ok(pub_key) = PublicKey::from_public_key_der(der_pubkey) else {
        return false;
    };
    let key_bits = pub_key.size().saturating_mul(8);
    if !(1024..=MAX_PROFILE_RSA_KEY_BITS).contains(&key_bits) {
        return false;
    }
    let digest = sha256(message);
    let scheme = Pkcs1v15Sign {
        hash_len: Some(32),
        prefix: SHA256_PKCS1_PREFIX.to_vec().into_boxed_slice(),
    };
    pub_key.verify(scheme, &digest, signature).is_ok()
}

/// Computes the exact Notchian Mojang SHA-1 signed hexadecimal server hash used during
/// online-mode authentication (`sessionserver.mojang.com/session/minecraft/hasJoined`).
///
/// Interprets the 160-bit SHA-1 digest of `server_id || shared_secret || public_key_der`
/// as a big-endian two's complement signed integer formatted in lowercase base-16 without
/// leading zeros (and prefixed with `'-'` when negative).
pub fn mojang_server_hash(server_id: &str, shared_secret: &[u8], public_key_der: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(server_id.as_bytes());
    hasher.update(shared_secret);
    hasher.update(public_key_der);
    let digest = hasher.finalize();
    BigInt::from_signed_bytes_be(&digest).to_str_radix(16)
}

/// RSA-1024 keypair used for the Minecraft 1.8.9–26.3 `EncryptionRequest` / `EncryptionResponse` handshake.
#[derive(Clone)]
pub struct RsaKeyPair {
    private_key: PrivateKey,
    public_key: PublicKey,
    public_key_der: Vec<u8>,
    /// Per-keypair secret PRF key used for deterministic PKCS#1 v1.5 implicit rejection
    /// (`HMAC-SHA256(fallback_prf_key, ciphertext)[..16]`). Zeroized on [`Drop`].
    fallback_prf_key: [u8; 32],
}

impl Drop for RsaKeyPair {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.fallback_prf_key);
    }
}

impl RsaKeyPair {
    /// Generates a fresh 1024-bit RSA keypair and encodes its public key as SubjectPublicKeyInfo DER.
    pub fn generate() -> anyhow::Result<Self> {
        let mut rng = RsaOsRng;
        let private_key =
            PrivateKey::new(&mut rng, 1024).context("failed to generate RSA-1024 keypair")?;
        let public_key = private_key.to_public_key();
        let public_key_der = public_key
            .to_public_key_der()
            .map_err(|e| anyhow!("failed to encode RSA public key DER: {e}"))?
            .into_vec();
        let mut fallback_prf_key = [0u8; 32];
        rand::RngCore::try_fill_bytes(&mut OsRng, &mut fallback_prf_key)
            .map_err(|e| anyhow!("failed to generate RSA implicit-rejection PRF key: {e}"))?;
        Ok(Self {
            private_key,
            public_key,
            public_key_der,
            fallback_prf_key,
        })
    }

    /// Returns the SubjectPublicKeyInfo ASN.1 DER bytes sent in `EncryptionRequest`.
    pub fn public_key_der(&self) -> &[u8] {
        &self.public_key_der
    }

    /// Decrypts a PKCS#1 v1.5 encrypted payload from `EncryptionResponse` using `rsa 0.10`'s
    /// blinded constant-time implementation (`draft-irtf-cfrg-rsa-guidance-10 §7.2` implicit rejection).
    ///
    /// Note: Invalid PKCS#1 v1.5 padding returns a deterministic synthetic plaintext rather than
    /// an error; callers must authenticate the returned bytes without branching on padding state.
    pub fn decrypt_pkcs1(&self, ciphertext: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.private_key
            .pkcs1v15_decrypt(ciphertext)
            .map_err(|e| anyhow!("RSA PKCS#1 v1.5 decryption failed: {e}"))
    }

    /// Decrypts an RSA-1024 PKCS#1 v1.5 `shared_secret` using deterministic implicit rejection
    /// (`draft-irtf-cfrg-rsa-guidance-10 §7.2`):
    ///
    /// Always returns a 16-byte AES-128-CFB8 key without exposing padding validity or length.
    /// When decryption fails or yields length != 16, substitutes deterministic
    /// `HMAC-SHA256(self.fallback_prf_key, ciphertext)[..16]` via branchless constant-time
    /// byte selection, ensuring identical ciphertexts always yield identical keys across
    /// connections (eliminating 2-query Bleichenbacher replay distinguishers when AES-CFB8
    /// has no server nonce).
    pub fn decrypt_pkcs1_implicit_reject(&self, ciphertext: &[u8]) -> [u8; 16] {
        let mut fallback = hmac_sha256_32(&self.fallback_prf_key, ciphertext);
        let mut out = [0u8; 16];
        out.copy_from_slice(&fallback[..16]);

        if let Ok(mut plain) = self.private_key.pkcs1v15_decrypt(ciphertext) {
            let len_eq = plain.len() == 16;
            let mask = 0u8.wrapping_sub(u8::from(std::hint::black_box(len_eq)));
            for (i, (dst, &fb)) in out.iter_mut().zip(fallback[..16].iter()).enumerate() {
                let p_byte = plain.get(i).copied().unwrap_or(0);
                *dst = (p_byte & mask) | (fb & !mask);
            }
            zeroize_bytes(&mut plain);
        }

        zeroize_bytes(&mut fallback);
        out
    }

    /// Encrypts a plaintext payload with PKCS#1 v1.5 padding using the public key.
    pub fn encrypt_pkcs1(&self, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.public_key
            .pkcs1v15_encrypt(plaintext)
            .map_err(|e| anyhow!("RSA PKCS#1 v1.5 encryption failed: {e}"))
    }
}

/// Pluggable session verification hook invoked after encryption handshake (or for custom auth).
#[async_trait]
pub trait SessionVerifier: Send + Sync {
    /// Returns whether `1.20.5+` (`>= 766`) clients should authenticate with Mojang's
    /// `sessionserver/join` endpoint (`EncryptionRequest.should_authenticate`).
    ///
    /// Online-mode verifiers default to `true`; [`OfflineSessionVerifier`] returns `false`.
    fn should_authenticate(&self) -> bool {
        true
    }

    /// Verifies a `1.19–1.19.2` [`a05777mc_protocol::ProfilePublicKey`] certificate signature
    /// against Mojang's Yggdrasil root key (or custom auth provider policy).
    ///
    /// Defaults to fail-closed (`false`) so self-signed throwaway keys cannot pass `SignedSalt`
    /// verification unless the configured [`SessionVerifier`] validates `pk.signature`.
    fn verify_profile_public_key(
        &self,
        _protocol_version: i32,
        _client_uuid: Option<uuid::Uuid>,
        _pk: &a05777mc_protocol::ProfilePublicKey,
    ) -> bool {
        false
    }

    /// Verifies a player session given their claimed `username`, Mojang `server_hash`, and IP.
    ///
    /// # Security Requirement
    ///
    /// Online-mode implementations MUST cryptographically authenticate `server_hash` (e.g., via
    /// Mojang's `hasJoined` endpoint) before returning `Ok`. Because
    /// [`RsaKeyPair::decrypt_pkcs1_implicit_reject`] implements deterministic implicit rejection
    /// without signaling padding or length errors, a verifier that ignores `server_hash` would
    /// accept sessions encrypted under a synthetic fallback key unknown to the client.
    /// [`UnconfiguredOnlineSessionVerifier`] fails closed by default.
    async fn verify_session(
        &self,
        username: &str,
        server_hash: &str,
        client_ip: Option<IpAddr>,
    ) -> anyhow::Result<GameProfile>;
}

/// Fail-closed [`SessionVerifier`] installed automatically when `online_mode = true` is configured
/// without an explicit `.with_auth_provider(...)` so logins are never silently downgraded to
/// offline UUIDs.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredOnlineSessionVerifier;

#[async_trait]
impl SessionVerifier for UnconfiguredOnlineSessionVerifier {
    fn should_authenticate(&self) -> bool {
        true
    }

    async fn verify_session(
        &self,
        _username: &str,
        _server_hash: &str,
        _client_ip: Option<IpAddr>,
    ) -> anyhow::Result<GameProfile> {
        Err(anyhow!(
            "online_mode = true requires an online SessionVerifier; configure .with_auth_provider(...) or set online_mode = false / enable BungeeCord"
        ))
    }
}

/// Default offline [`SessionVerifier`] that constructs an offline-mode [`GameProfile`]
/// without contacting external Mojang session servers.
#[derive(Debug, Default, Clone, Copy)]
pub struct OfflineSessionVerifier;

#[async_trait]
impl SessionVerifier for OfflineSessionVerifier {
    fn should_authenticate(&self) -> bool {
        false
    }

    async fn verify_session(
        &self,
        username: &str,
        _server_hash: &str,
        _client_ip: Option<IpAddr>,
    ) -> anyhow::Result<GameProfile> {
        Ok(GameProfile::offline(username))
    }
}

/// Verifies an `RSASSA-PKCS1-v1_5` SHA-1 signature against an already-decoded [`PublicKey`].
fn verify_pkcs1v15_sha1_key(pub_key: &PublicKey, message: &[u8], signature: &[u8]) -> bool {
    if signature.is_empty() || signature.len() > 512 {
        return false;
    }
    let digest = Sha1::digest(message);
    let scheme = Pkcs1v15Sign {
        hash_len: Some(20),
        prefix: SHA1_PKCS1_PREFIX.to_vec().into_boxed_slice(),
    };
    pub_key.verify(scheme, &digest, signature).is_ok()
}

fn base64_decode(input: &str) -> Result<Vec<u8>, &'static str> {
    let mut vals = Vec::with_capacity(input.len());
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            continue;
        }
        if pad > 0 {
            return Err("invalid base64 padding");
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid base64 character"),
        };
        vals.push(v);
    }
    if pad > 2 || !(vals.len() + pad).is_multiple_of(4) {
        return Err("invalid base64 length");
    }
    let mut out = Vec::with_capacity((vals.len() * 3) / 4);
    let mut i = 0;
    while i + 4 <= vals.len() {
        let n = ((vals[i] as u32) << 18)
            | ((vals[i + 1] as u32) << 12)
            | ((vals[i + 2] as u32) << 6)
            | (vals[i + 3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
        i += 4;
    }
    let rem = vals.len() - i;
    if rem == 2 {
        let n = ((vals[i] as u32) << 18) | ((vals[i + 1] as u32) << 12);
        out.push(((n >> 16) & 0xFF) as u8);
    } else if rem == 3 {
        let n = ((vals[i] as u32) << 18)
            | ((vals[i + 1] as u32) << 12)
            | ((vals[i + 2] as u32) << 6);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
    } else if rem != 0 {
        return Err("invalid base64 remainder");
    }
    Ok(out)
}

pub(crate) fn base64_encode_mime_76(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut raw = Vec::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i] as u32;
        let b1 = if i + 1 < bytes.len() {
            bytes[i + 1] as u32
        } else {
            0
        };
        let b2 = if i + 2 < bytes.len() {
            bytes[i + 2] as u32
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        raw.push(TABLE[((n >> 18) & 0x3F) as usize]);
        raw.push(TABLE[((n >> 12) & 0x3F) as usize]);
        if i + 1 < bytes.len() {
            raw.push(TABLE[((n >> 6) & 0x3F) as usize]);
        } else {
            raw.push(b'=');
        }
        if i + 2 < bytes.len() {
            raw.push(TABLE[(n & 0x3F) as usize]);
        } else {
            raw.push(b'=');
        }
        i += 3;
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 76);
    for (idx, chunk) in raw.chunks(76).enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    out
}

fn percent_encode_query_value(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn default_mojang_certificate_keys() -> Vec<PublicKey> {
    MOJANG_PLAYER_CERTIFICATE_KEYS_B64
        .iter()
        .filter_map(|b64| base64_decode(b64).ok())
        .filter_map(|der| PublicKey::from_public_key_der(&der).ok())
        .collect()
}

#[derive(Debug, Deserialize)]
struct HasJoinedResponse {
    id: String,
    name: String,
    #[serde(default)]
    properties: Vec<HasJoinedProperty>,
}

#[derive(Debug, Deserialize)]
struct HasJoinedProperty {
    name: String,
    value: String,
    #[serde(default)]
    signature: Option<String>,
}

/// Official Mojang (or compatible Yggdrasil) online-mode [`SessionVerifier`].
///
/// Queries `https://sessionserver.mojang.com/session/minecraft/hasJoined` (or a configured
/// custom Yggdrasil `hasJoined` endpoint) over TLS via `ureq` inside `tokio::task::spawn_blocking`
/// and validates `1.19–1.19.2` `ProfilePublicKey` certificates against Mojang's Yggdrasil
/// `playerCertificateKeys`.
#[derive(Clone)]
pub struct MojangSessionVerifier {
    has_joined_url: String,
    prevent_proxy_connections: bool,
    agent: ureq::Agent,
    certificate_keys: Vec<PublicKey>,
    language: ServerLanguage,
}

impl std::fmt::Debug for MojangSessionVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MojangSessionVerifier")
            .field("has_joined_url", &self.has_joined_url)
            .field("prevent_proxy_connections", &self.prevent_proxy_connections)
            .field("certificate_keys_count", &self.certificate_keys.len())
            .finish()
    }
}

impl Default for MojangSessionVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl MojangSessionVerifier {
    /// Creates a [`MojangSessionVerifier`] targeting Mojang's official `hasJoined` endpoint
    /// with `prevent_proxy_connections = false`.
    pub fn new() -> Self {
        Self::with_endpoint(DEFAULT_MOJANG_HAS_JOINED_URL, false)
    }

    /// Creates a [`MojangSessionVerifier`] from [`NetworkConfig`].
    pub fn from_network_config(cfg: &NetworkConfig) -> Self {
        let url = cfg
            .session_server_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_MOJANG_HAS_JOINED_URL);
        Self::with_endpoint(url, cfg.prevent_proxy_connections)
    }

    /// Creates a [`MojangSessionVerifier`] from [`ServerConfig`], inheriting `cfg.language`.
    pub fn from_config(cfg: &ServerConfig) -> Self {
        Self::from_network_config(&cfg.network).with_language(cfg.language)
    }

    /// Sets the [`ServerLanguage`] used for online-mode authentication error messages.
    pub fn with_language(mut self, language: ServerLanguage) -> Self {
        self.language = language;
        self
    }

    /// Creates a [`MojangSessionVerifier`] targeting a custom `hasJoined` URL.
    pub fn with_endpoint(
        has_joined_url: impl Into<String>,
        prevent_proxy_connections: bool,
    ) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(8))
            .user_agent("a05777MC/0.1.0")
            .build();
        Self {
            has_joined_url: has_joined_url.into(),
            prevent_proxy_connections,
            agent,
            certificate_keys: default_mojang_certificate_keys(),
            language: ServerLanguage::Zh,
        }
    }

    /// Overrides the Yggdrasil root certificate keys used to validate `1.19–1.19.2`
    /// `ProfilePublicKey` signatures (useful for custom Yggdrasil providers and tests).
    pub fn with_certificate_keys(mut self, keys: Vec<PublicKey>) -> Self {
        self.certificate_keys = keys;
        self
    }

    /// Returns the configured `hasJoined` endpoint URL.
    pub fn has_joined_url(&self) -> &str {
        &self.has_joined_url
    }

    /// Returns whether client IP verification (`&ip=...`) is appended to `hasJoined` queries.
    pub fn prevent_proxy_connections(&self) -> bool {
        self.prevent_proxy_connections
    }

    fn build_request_url(
        &self,
        username: &str,
        server_hash: &str,
        client_ip: Option<IpAddr>,
    ) -> String {
        let sep = if self.has_joined_url.contains('?') {
            '&'
        } else {
            '?'
        };
        let mut url = format!(
            "{}{sep}username={}&serverId={}",
            self.has_joined_url,
            percent_encode_query_value(username),
            percent_encode_query_value(server_hash)
        );
        if self.prevent_proxy_connections {
            if let Some(raw_ip) = client_ip {
                let ip = match raw_ip {
                    IpAddr::V6(v6) => v6
                        .to_ipv4_mapped()
                        .map(IpAddr::V4)
                        .unwrap_or(IpAddr::V6(v6)),
                    other => other,
                };
                if !ip.is_unspecified() {
                    url.push_str("&ip=");
                    url.push_str(&percent_encode_query_value(&ip.to_string()));
                }
            }
        }
        url
    }
}

#[async_trait]
impl SessionVerifier for MojangSessionVerifier {
    fn should_authenticate(&self) -> bool {
        true
    }

    fn verify_profile_public_key(
        &self,
        protocol_version: i32,
        client_uuid: Option<uuid::Uuid>,
        pk: &a05777mc_protocol::ProfilePublicKey,
    ) -> bool {
        if self.certificate_keys.is_empty()
            || pk.public_key.is_empty()
            || pk.public_key.len() > MAX_PROFILE_RSA_KEY_DER_LEN
            || pk.signature.is_empty()
            || pk.signature.len() > 512
        {
            return false;
        }

        let signed_payload = if protocol_version == 759 {
            // Minecraft 1.19.0 (V1): UTF-8 "{timestamp}-----BEGIN RSA PUBLIC KEY-----\n{mime76}\n-----END RSA PUBLIC KEY-----\n"
            let pem = format!(
                "{}-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
                pk.timestamp,
                base64_encode_mime_76(&pk.public_key)
            );
            pem.into_bytes()
        } else if protocol_version >= 760 {
            // Minecraft 1.19.1 - 1.19.2 (V2): uuid(16 BE) || timestamp(8 BE) || public_key_der
            let Some(uuid) = client_uuid else {
                return false;
            };
            let mut buf = Vec::with_capacity(16 + 8 + pk.public_key.len());
            buf.extend_from_slice(uuid.as_bytes());
            buf.extend_from_slice(&pk.timestamp.to_be_bytes());
            buf.extend_from_slice(&pk.public_key);
            buf
        } else {
            return false;
        };

        self.certificate_keys
            .iter()
            .any(|root_key| verify_pkcs1v15_sha1_key(root_key, &signed_payload, &pk.signature))
    }

    async fn verify_session(
        &self,
        username: &str,
        server_hash: &str,
        client_ip: Option<IpAddr>,
    ) -> anyhow::Result<GameProfile> {
        let url = self.build_request_url(username, server_hash, client_ip);
        let expected_username = username.to_string();
        let agent = self.agent.clone();
        let lang = self.language;

        tokio::task::spawn_blocking(move || -> anyhow::Result<GameProfile> {
            let response = match agent.get(&url).call() {
                Ok(resp) => resp,
                Err(ureq::Error::Status(204, _)) => {
                    return Err(anyhow!(lang.tr(
                        "未通过 Mojang 正版会话校验（请确认使用正版账号登录）",
                        "Failed to verify Mojang session (please log in with a valid Minecraft account)",
                    )));
                }
                Err(ureq::Error::Status(code, _)) => {
                    return Err(anyhow!(if lang.is_en() {
                        format!("Mojang session server returned unexpected HTTP status {code}")
                    } else {
                        format!("Mojang 会话服务器返回异常状态码 HTTP {code}")
                    }));
                }
                Err(ureq::Error::Transport(err)) => {
                    return Err(anyhow!(if lang.is_en() {
                        format!("Could not reach Mojang session server: {err}")
                    } else {
                        format!("无法连接 Mojang 会话服务器：{err}")
                    }));
                }
            };

            let status = response.status();
            if status == 204 {
                return Err(anyhow!(lang.tr(
                    "未通过 Mojang 正版会话校验（请确认使用正版账号登录）",
                    "Failed to verify Mojang session (please log in with a valid Minecraft account)",
                )));
            }
            if status != 200 {
                return Err(anyhow!(if lang.is_en() {
                    format!("Mojang session server returned unexpected HTTP status {status}")
                } else {
                    format!("Mojang 会话服务器返回异常状态码 HTTP {status}")
                }));
            }

            let mut body = Vec::new();
            response
                .into_reader()
                .take(MAX_HAS_JOINED_RESPONSE_BYTES + 1)
                .read_to_end(&mut body)
                .context(lang.tr(
                    "读取 Mojang 会话响应失败",
                    "Failed to read Mojang session response",
                ))?;
            if (body.len() as u64) > MAX_HAS_JOINED_RESPONSE_BYTES {
                return Err(anyhow!(lang.tr(
                    "Mojang 会话响应体过大",
                    "Mojang session response body is too large",
                )));
            }

            let parsed: HasJoinedResponse = serde_json::from_slice(&body).context(lang.tr(
                "解析 Mojang 会话响应 JSON 失败",
                "Failed to parse Mojang session response JSON",
            ))?;
            let uuid = parse_uuid_flexible(&parsed.id).map_err(|e| {
                anyhow!(if lang.is_en() {
                    format!("Mojang returned an invalid player UUID: {e}")
                } else {
                    format!("Mojang 返回的玩家 UUID 无效：{e}")
                })
            })?;

            if parsed.name.is_empty()
                || parsed.name.len() > 16
                || !parsed
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err(anyhow!(lang.tr(
                    "Mojang 返回的玩家用户名格式无效",
                    "Mojang returned an invalid player username",
                )));
            }
            if !parsed.name.eq_ignore_ascii_case(&expected_username) {
                return Err(anyhow!(lang.tr(
                    "Mojang 返回的用户名与登录请求不匹配",
                    "Mojang returned a username that does not match the login request",
                )));
            }

            let properties = parsed
                .properties
                .into_iter()
                .map(|p| ProfileProperty {
                    name: p.name,
                    value: p.value,
                    signature: p.signature,
                })
                .collect();

            Ok(GameProfile {
                uuid,
                name: parsed.name,
                properties,
            })
        })
        .await
        .map_err(|e| {
            anyhow!(if lang.is_en() {
                format!("Session verification task aborted unexpectedly: {e}")
            } else {
                format!("会话验证任务异常中断：{e}")
            })
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_lower(bytes: &[u8]) -> String {
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    }

    #[test]
    fn mojang_server_hash_official_notchian_vectors() {
        // Official Minecraft Wiki Protocol Encryption test vectors:
        // sha1("Notch") ->  4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48
        // sha1("jeb_")  -> -7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1
        // sha1("simon") ->  88e16a1019277b15d58faf0541e11910eb756f6 (leading zero stripped)
        assert_eq!(
            mojang_server_hash("Notch", &[], &[]),
            "4ed1f46bbe04bc756bcb17c0c7ce3e4632f06a48"
        );
        assert_eq!(
            mojang_server_hash("jeb_", &[], &[]),
            "-7c9d5b0044c130109a5d7b5fb5c317c02b4e28c1"
        );
        assert_eq!(
            mojang_server_hash("simon", &[], &[]),
            "88e16a1019277b15d58faf0541e11910eb756f6"
        );
    }

    #[test]
    fn sha256_nist_vectors() {
        assert_eq!(
            hex_lower(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex_lower(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex_lower(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn rsa_pkcs1v15_sha256_signature_verification_and_should_authenticate() {
        let kp = RsaKeyPair::generate().unwrap();
        let verify_token = [0x11u8, 0x22, 0x33, 0x44];
        let salt: i64 = 0x0102_0304_0506_0708;
        let mut msg = Vec::with_capacity(12);
        msg.extend_from_slice(&verify_token);
        msg.extend_from_slice(&salt.to_be_bytes());

        let digest = sha256(&msg);
        let scheme = Pkcs1v15Sign {
            hash_len: Some(32),
            prefix: SHA256_PKCS1_PREFIX.to_vec().into_boxed_slice(),
        };
        let sig = kp.private_key.sign(scheme, &digest).unwrap();

        assert!(verify_pkcs1v15_sha256_der(kp.public_key_der(), &msg, &sig));

        let mut tampered_msg = msg.clone();
        tampered_msg[0] ^= 0xFF;
        assert!(!verify_pkcs1v15_sha256_der(
            kp.public_key_der(),
            &tampered_msg,
            &sig
        ));

        let mut tampered_sig = sig.clone();
        tampered_sig[0] ^= 0x01;
        assert!(!verify_pkcs1v15_sha256_der(
            kp.public_key_der(),
            &msg,
            &tampered_sig
        ));
        assert!(!verify_pkcs1v15_sha256_der(b"not-a-der-key", &msg, &sig));

        struct OnlineMockVerifier;
        #[async_trait]
        impl SessionVerifier for OnlineMockVerifier {
            async fn verify_session(
                &self,
                username: &str,
                _server_hash: &str,
                _client_ip: Option<IpAddr>,
            ) -> anyhow::Result<GameProfile> {
                Ok(GameProfile::offline(username))
            }
        }
        assert!(OnlineMockVerifier.should_authenticate());
        assert!(!OfflineSessionVerifier.should_authenticate());
    }

    #[test]
    fn rsa_1024_der_and_pkcs1_round_trip() {
        let kp = RsaKeyPair::generate().unwrap();
        let der = kp.public_key_der();
        assert!(!der.is_empty());
        // SubjectPublicKeyInfo ASN.1 SEQUENCE tag
        assert_eq!(der[0], 0x30);

        let decoded_pub = PublicKey::from_public_key_der(der).unwrap();
        let secret = [0x42u8; 16];
        let ciphertext = decoded_pub.pkcs1v15_encrypt(&secret).unwrap();
        let decrypted = kp.decrypt_pkcs1(&ciphertext).unwrap();
        assert_eq!(decrypted.as_slice(), &secret);

        let token = [0xAA, 0xBB, 0xCC, 0xDD];
        let enc_token = kp.encrypt_pkcs1(&token).unwrap();
        assert_eq!(kp.decrypt_pkcs1(&enc_token).unwrap().as_slice(), &token);
    }

    #[test]
    fn decrypt_pkcs1_implicit_reject_constant_time_fallback() {
        let kp = RsaKeyPair::generate().unwrap();
        let kp2 = RsaKeyPair::generate().unwrap();

        // 1. Valid 16-byte plaintext decrypts to exact 16-byte secret deterministically
        let secret = [0x42u8; 16];
        let ct_valid = kp.encrypt_pkcs1(&secret).unwrap();
        assert_eq!(kp.decrypt_pkcs1_implicit_reject(&ct_valid), secret);
        assert_eq!(kp.decrypt_pkcs1_implicit_reject(&ct_valid), secret);

        // 2. Valid PKCS#1 padding with wrong length (15 bytes and 32 bytes) yields deterministic
        //    per-keypair PRF fallback keys
        let ct_15 = kp.encrypt_pkcs1(&[0x11u8; 15]).unwrap();
        let out_15_a = kp.decrypt_pkcs1_implicit_reject(&ct_15);
        let out_15_b = kp.decrypt_pkcs1_implicit_reject(&ct_15);
        assert_eq!(out_15_a, out_15_b, "valid-len-15 fallback must be deterministic");
        assert_ne!(out_15_a, secret);

        let ct_32 = kp.encrypt_pkcs1(&[0x22u8; 32]).unwrap();
        let out_32_a = kp.decrypt_pkcs1_implicit_reject(&ct_32);
        let out_32_b = kp.decrypt_pkcs1_implicit_reject(&ct_32);
        assert_eq!(out_32_a, out_32_b, "valid-len-32 fallback must be deterministic");
        assert_ne!(out_32_a, secret);
        assert_ne!(
            out_32_a, out_15_a,
            "distinct wrong-length ciphertexts must yield distinct fallback keys"
        );

        // 3. Invalid ciphertext lengths (empty, 64B, 129B) are deterministic and distinct
        let out_empty_a = kp.decrypt_pkcs1_implicit_reject(&[]);
        let out_empty_b = kp.decrypt_pkcs1_implicit_reject(&[]);
        assert_eq!(out_empty_a, out_empty_b);

        let ct_short = [0x55u8; 64];
        let out_short_a = kp.decrypt_pkcs1_implicit_reject(&ct_short);
        let out_short_b = kp.decrypt_pkcs1_implicit_reject(&ct_short);
        assert_eq!(
            out_short_a, out_short_b,
            "short 64B ciphertext fallback must be deterministic"
        );
        assert_ne!(out_short_a, out_empty_a);
        assert_ne!(out_short_a, out_15_a);

        let ct_long = [0x55u8; 129];
        let out_long_a = kp.decrypt_pkcs1_implicit_reject(&ct_long);
        let out_long_b = kp.decrypt_pkcs1_implicit_reject(&ct_long);
        assert_eq!(out_long_a, out_long_b);
        assert_ne!(out_long_a, out_short_a);

        // 4. Corrupted 128-byte ciphertext (c < n, bad PKCS#1 v1.5 padding) is deterministic
        //    and never returns the real secret
        let mut ct_bad = ct_valid.clone();
        ct_bad[0] &= 0x7F;
        ct_bad[127] ^= 0xFF;
        let out_bad_a = kp.decrypt_pkcs1_implicit_reject(&ct_bad);
        let out_bad_b = kp.decrypt_pkcs1_implicit_reject(&ct_bad);
        assert_eq!(
            out_bad_a, out_bad_b,
            "corrupted 128B ciphertext must be deterministic across calls"
        );
        assert_ne!(out_bad_a, secret);
        assert_ne!(out_bad_a, out_15_a);
        assert_ne!(out_bad_a, out_32_a);
        assert_ne!(out_bad_a, out_short_a);

        // 5. Two independent RsaKeyPairs derive distinct outputs for identical bad ciphertexts
        assert_ne!(
            kp.decrypt_pkcs1_implicit_reject(&ct_short),
            kp2.decrypt_pkcs1_implicit_reject(&ct_short),
            "different RsaKeyPairs must have independent fallback_prf_key"
        );
        assert_ne!(
            kp.decrypt_pkcs1_implicit_reject(&ct_bad),
            kp2.decrypt_pkcs1_implicit_reject(&ct_bad),
            "different RsaKeyPairs must derive distinct outputs for corrupted 128B ciphertext"
        );

        // 6. Verify local hmac_sha256_32 matches a05777mc_protocol's RFC 2104 HMAC-SHA256
        let prf_key = [0xA5u8; 32];
        assert_eq!(
            hmac_sha256_32(&prf_key, b"pkcs1-v15-implicit-rejection"),
            a05777mc_protocol::multiversion::session_crypto::hmac_sha256(
                &prf_key,
                b"pkcs1-v15-implicit-rejection"
            ),
        );
    }

    #[tokio::test]
    async fn unconfigured_online_verifier_fails_closed_and_oversized_der_rejected() {
        let verifier = UnconfiguredOnlineSessionVerifier;
        assert!(
            verifier.should_authenticate(),
            "UnconfiguredOnlineSessionVerifier must advertise should_authenticate=true"
        );
        let err = verifier
            .verify_session("Notch", "deadbeef", None)
            .await
            .expect_err("UnconfiguredOnlineSessionVerifier must fail closed");
        assert!(err.to_string().contains("online_mode = true"));

        // Oversized DER (> 600 bytes) and oversized signature (> 512 bytes) rejected immediately
        let huge_der = vec![0x30u8; MAX_PROFILE_RSA_KEY_DER_LEN + 1];
        assert!(!verify_pkcs1v15_sha256_der(&huge_der, b"msg", &[0u8; 128]));
        let kp = RsaKeyPair::generate().unwrap();
        let huge_sig = vec![0u8; 513];
        assert!(!verify_pkcs1v15_sha256_der(
            kp.public_key_der(),
            b"msg",
            &huge_sig
        ));
    }

    #[test]
    fn mojang_bundled_certificate_keys_and_1_19_v1_v2_verification() {
        let default_verifier = MojangSessionVerifier::new();
        assert_eq!(default_verifier.has_joined_url(), DEFAULT_MOJANG_HAS_JOINED_URL);
        assert!(!default_verifier.prevent_proxy_connections());
        assert!(default_verifier.should_authenticate());
        assert_eq!(
            default_verifier.certificate_keys.len(),
            2,
            "both official Mojang playerCertificateKeys must decode cleanly"
        );
        for k in &default_verifier.certificate_keys {
            assert_eq!(k.size() * 8, 4096);
        }

        // Test V1 (1.19.0 / 759) and V2 (1.19.1-1.19.2 / 760) ProfilePublicKey signature verification
        let root_kp = RsaKeyPair::generate().unwrap();
        let player_kp = RsaKeyPair::generate().unwrap();
        let verifier =
            MojangSessionVerifier::new().with_certificate_keys(vec![root_kp.public_key.clone()]);
        let timestamp: i64 = 1_800_000_000_000;
        let scheme = || Pkcs1v15Sign {
            hash_len: Some(20),
            prefix: SHA1_PKCS1_PREFIX.to_vec().into_boxed_slice(),
        };

        // V1 (protocol 759)
        let v1_msg = format!(
            "{}-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
            timestamp,
            base64_encode_mime_76(player_kp.public_key_der())
        );
        let v1_sig = root_kp
            .private_key
            .sign(scheme(), &Sha1::digest(v1_msg.as_bytes()))
            .unwrap();
        let pk_v1 = a05777mc_protocol::ProfilePublicKey {
            timestamp,
            public_key: player_kp.public_key_der().to_vec(),
            signature: v1_sig,
        };
        assert!(verifier.verify_profile_public_key(759, None, &pk_v1));
        let mut tampered_v1 = pk_v1.clone();
        tampered_v1.timestamp += 1;
        assert!(!verifier.verify_profile_public_key(759, None, &tampered_v1));

        // V2 (protocol 760)
        let player_uuid = uuid::Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap();
        let mut v2_msg = Vec::new();
        v2_msg.extend_from_slice(player_uuid.as_bytes());
        v2_msg.extend_from_slice(&timestamp.to_be_bytes());
        v2_msg.extend_from_slice(player_kp.public_key_der());
        let v2_sig = root_kp
            .private_key
            .sign(scheme(), &Sha1::digest(&v2_msg))
            .unwrap();
        let pk_v2 = a05777mc_protocol::ProfilePublicKey {
            timestamp,
            public_key: player_kp.public_key_der().to_vec(),
            signature: v2_sig,
        };
        assert!(verifier.verify_profile_public_key(760, Some(player_uuid), &pk_v2));
        assert!(!verifier.verify_profile_public_key(760, None, &pk_v2));
        let other_uuid = uuid::Uuid::new_v4();
        assert!(!verifier.verify_profile_public_key(760, Some(other_uuid), &pk_v2));
    }

    #[tokio::test]
    async fn mojang_session_verifier_http_has_joined_cases() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_bg = Arc::clone(&captured_paths);

        let handle = std::thread::spawn(move || {
            for _ in 0..5 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                let _ = reader.read_line(&mut req_line);
                // Drain headers
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) <= 2 {
                        break;
                    }
                }
                let path = req_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                captured_bg.lock().unwrap().push(path.clone());

                let (status, body) = if path.contains("username=notch") && path.contains("serverId=-abc123") {
                    (
                        "200 OK",
                        r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch","properties":[{"name":"textures","value":"dGVzdA==","signature":"c2ln"}]}"#,
                    )
                } else if path.contains("username=SpoofMe") {
                    (
                        "200 OK",
                        r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"SomeoneElse","properties":[]}"#,
                    )
                } else if path.contains("username=ServerErr") {
                    ("503 Service Unavailable", r#"{"error":"maintenance"}"#)
                } else {
                    ("204 No Content", "")
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let endpoint = format!("http://{addr}/session/minecraft/hasJoined");

        // 1. Valid 200 OK (case-insensitive username canonicalized, textures preserved, no &ip= when disabled)
        let verifier = MojangSessionVerifier::with_endpoint(endpoint.clone(), false);
        let prof = verifier
            .verify_session("notch", "-abc123", Some("203.0.113.9".parse().unwrap()))
            .await
            .expect("valid hasJoined response must succeed");
        assert_eq!(prof.name, "Notch");
        assert_eq!(
            prof.uuid,
            uuid::Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap()
        );
        assert_eq!(prof.properties.len(), 1);
        assert_eq!(prof.properties[0].name, "textures");
        assert_eq!(prof.properties[0].value, "dGVzdA==");
        assert_eq!(prof.properties[0].signature.as_deref(), Some("c2ln"));

        // 2. prevent_proxy_connections = true appends &ip=
        let strict_verifier = MojangSessionVerifier::with_endpoint(endpoint.clone(), true);
        let prof2 = strict_verifier
            .verify_session("notch", "-abc123", Some("203.0.113.9".parse().unwrap()))
            .await
            .expect("valid hasJoined with ip must succeed");
        assert_eq!(prof2.name, "Notch");

        // 3. HTTP 204 No Content -> rejected
        let err_204 = verifier
            .verify_session("CrackedPlayer", "badhash", None)
            .await
            .expect_err("HTTP 204 must reject login");
        assert!(err_204.to_string().contains("正版会话校验"));

        // 4. Mismatched username in response -> rejected
        let err_mismatch = verifier
            .verify_session("SpoofMe", "any", None)
            .await
            .expect_err("mismatched username must be rejected");
        assert!(err_mismatch.to_string().contains("不匹配"));

        // 5. HTTP 503 -> rejected with status code
        let err_503 = verifier
            .verify_session("ServerErr", "any", None)
            .await
            .expect_err("HTTP 503 must be rejected");
        assert!(err_503.to_string().contains("503"));

        handle.join().unwrap();

        let paths = captured_paths.lock().unwrap();
        assert!(!paths[0].contains("&ip="), "prevent_proxy_connections=false must omit ip: {}", paths[0]);
        assert!(paths[1].contains("&ip=203.0.113.9"), "prevent_proxy_connections=true must include ip: {}", paths[1]);
    }
}
