//! Authentication, Notchian Mojang SHA-1 server hash, RSA-1024 keypair generation,
//! and pluggable [`SessionVerifier`] trait.

use anyhow::{anyhow, Context};
use async_trait::async_trait;
use num_bigint::BigInt;
use rand::rngs::OsRng;
use rsa::pkcs8::{DecodePublicKey, EncodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::{Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use rustmc_types::GameProfile;
use sha1::{Digest, Sha1};
use std::net::IpAddr;

/// RFC 8017 Section 9.2 ASN.1 DER `DigestInfo` prefix for SHA-256 (`2.16.840.1.101.3.4.2.1`).
const SHA256_PKCS1_PREFIX: &[u8] = &[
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
    let Ok(pub_key) = RsaPublicKey::from_public_key_der(der_pubkey) else {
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

/// RSA-1024 keypair used for the Minecraft 1.8.9 `EncryptionRequest` / `EncryptionResponse` handshake.
#[derive(Clone)]
pub struct RsaKeyPair {
    private_key: RsaPrivateKey,
    public_key: RsaPublicKey,
    public_key_der: Vec<u8>,
}

impl RsaKeyPair {
    /// Generates a fresh 1024-bit RSA keypair and encodes its public key as SubjectPublicKeyInfo DER.
    pub fn generate() -> anyhow::Result<Self> {
        let mut rng = OsRng;
        let private_key =
            RsaPrivateKey::new(&mut rng, 1024).context("failed to generate RSA-1024 keypair")?;
        let public_key = RsaPublicKey::from(&private_key);
        let public_key_der = public_key
            .to_public_key_der()
            .map_err(|e| anyhow!("failed to encode RSA public key DER: {e}"))?
            .into_vec();
        Ok(Self {
            private_key,
            public_key,
            public_key_der,
        })
    }

    /// Returns the SubjectPublicKeyInfo ASN.1 DER bytes sent in `EncryptionRequest`.
    pub fn public_key_der(&self) -> &[u8] {
        &self.public_key_der
    }

    /// Decrypts a PKCS#1 v1.5 encrypted payload from `EncryptionResponse`.
    pub fn decrypt_pkcs1(&self, ciphertext: &[u8]) -> anyhow::Result<Vec<u8>> {
        self.private_key
            .decrypt(Pkcs1v15Encrypt, ciphertext)
            .map_err(|e| anyhow!("RSA PKCS#1 v1.5 decryption failed: {e}"))
    }

    /// Encrypts a plaintext payload with PKCS#1 v1.5 padding using the public key.
    pub fn encrypt_pkcs1(&self, plaintext: &[u8]) -> anyhow::Result<Vec<u8>> {
        let mut rng = OsRng;
        self.public_key
            .encrypt(&mut rng, Pkcs1v15Encrypt, plaintext)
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

    /// Verifies a `1.19–1.19.2` [`rustmc_protocol::ProfilePublicKey`] certificate signature
    /// against Mojang's Yggdrasil root key (or custom auth provider policy).
    ///
    /// Defaults to fail-closed (`false`) so self-signed throwaway keys cannot pass `SignedSalt`
    /// verification unless the configured [`SessionVerifier`] validates `pk.signature`.
    fn verify_profile_public_key(
        &self,
        _protocol_version: i32,
        _client_uuid: Option<uuid::Uuid>,
        _pk: &rustmc_protocol::ProfilePublicKey,
    ) -> bool {
        false
    }

    /// Verifies a player session given their claimed `username`, Mojang `server_hash`, and IP.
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

        let decoded_pub = RsaPublicKey::from_public_key_der(der).unwrap();
        let mut rng = OsRng;
        let secret = [0x42u8; 16];
        let ciphertext = decoded_pub
            .encrypt(&mut rng, Pkcs1v15Encrypt, &secret)
            .unwrap();
        let decrypted = kp.decrypt_pkcs1(&ciphertext).unwrap();
        assert_eq!(decrypted.as_slice(), &secret);

        let token = [0xAA, 0xBB, 0xCC, 0xDD];
        let enc_token = kp.encrypt_pkcs1(&token).unwrap();
        assert_eq!(kp.decrypt_pkcs1(&enc_token).unwrap().as_slice(), &token);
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
}
