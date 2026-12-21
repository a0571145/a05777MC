//! Password hashing (PBKDF2-HMAC-SHA256) and password strength validation for `a05777mc-auth`.
//!
//! Encoded password hash format:
//! `$pbkdf2-sha256$i=<iterations>$<base64url_nopad_salt_16b>$<base64url_nopad_dk_32b>`

use crate::config::AuthConfig;
use anyhow::bail;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{HmacReset, KeyInit, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use sha2::Sha256;
use std::fmt;
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

/// Random salt length in bytes (128 bits).
pub const SALT_LEN: usize = 16;

/// Derived key length in bytes (256 bits).
pub const DK_LEN: usize = 32;

/// Minimum PBKDF2 iteration count accepted during password hashing and verification.
///
/// Allows `1_000` iterations so automated tests can generate valid hashes quickly while rejecting
/// trivially weak hashes. Production configurations default to `120_000` (clamped `>= 10_000`).
pub const MIN_VERIFY_ITERATIONS: u32 = 1_000;

/// Maximum PBKDF2 iteration count accepted during verification to prevent CPU DoS from tampered
/// database entries.
pub const MAX_VERIFY_ITERATIONS: u32 = 2_000_000;

/// Maximum UTF-16 code units allowed in a password so `/register <pw> <pw>` and `/login <pw>`
/// always fit within Minecraft's 256 UTF-16 chat/command packet limit.
pub const MAX_PASSWORD_UTF16_UNITS: usize = 120;

const HASH_SCHEME: &str = "pbkdf2-sha256";
const HMAC_SHA256_LEN: usize = 32;
const MAX_ENCODED_HASH_LEN: usize = 128;
const EXPECTED_SALT_B64_LEN: usize = 22;
const EXPECTED_DK_B64_LEN: usize = 43;

/// Obvious weak passwords rejected when `AuthConfig::forbid_common_weak_passwords` is enabled.
const COMMON_WEAK_PASSWORDS: &[&str] = &[
    "123456",
    "1234567",
    "12345678",
    "123456789",
    "1234567890",
    "password",
    "password123",
    "qwerty",
    "qwerty123",
    "111111",
    "000000",
    "admin",
    "admin123",
    "minecraft",
    "abcdef",
    "654321",
    "888888",
    "123123",
    "abc123",
    "letmein",
    "welcome",
    "iloveyou",
];

type HmacSha256 = HmacReset<Sha256>;

/// Reasons a candidate password may be rejected by [`validate_password`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasswordValidationError {
    TooShort { min: usize },
    TooLong { max: usize },
    Utf16TooLong { max_utf16: usize },
    ContainsWhitespace,
    ContainsControlChar,
    ContainsIllegalChar,
    MatchesUsername,
    TooWeak,
}

impl fmt::Display for PasswordValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort { min } => write!(f, "password must be at least {min} characters"),
            Self::TooLong { max } => write!(f, "password must be at most {max} characters"),
            Self::Utf16TooLong { max_utf16 } => {
                write!(
                    f,
                    "password must be at most {max_utf16} UTF-16 code units"
                )
            }
            Self::ContainsWhitespace => write!(f, "password cannot contain whitespace"),
            Self::ContainsControlChar => write!(f, "password cannot contain control characters"),
            Self::ContainsIllegalChar => {
                write!(
                    f,
                    "password cannot contain section signs (§) or invisible format characters"
                )
            }
            Self::MatchesUsername => write!(f, "password cannot match username"),
            Self::TooWeak => write!(f, "password is too common or weak"),
        }
    }
}

impl std::error::Error for PasswordValidationError {}

/// Derives key material into `out` using PBKDF2-HMAC-SHA256 (RFC 2898 / RFC 8018).
///
/// Reuses a single keyed HMAC-SHA256 instance via `finalize_reset()` so the inner loop avoids
/// per-iteration clones/drops while `mac` still automatically zeroizes on drop (`hmac` `zeroize`
/// feature) and intermediate PRF buffers are zeroized after every output block. If
/// `iterations == 0` or `out` is empty, `out` is zeroed and returned immediately.
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    if out.is_empty() || iterations == 0 {
        out.fill(0);
        return;
    }

    let mut mac = HmacSha256::new_from_slice(password)
        .expect("HMAC-SHA256 accepts keys of arbitrary length");

    let mut u_prev = [0u8; HMAC_SHA256_LEN];
    let mut block = [0u8; HMAC_SHA256_LEN];

    for (idx, chunk) in out.chunks_mut(HMAC_SHA256_LEN).enumerate() {
        let block_index =
            u32::try_from(idx + 1).expect("PBKDF2 output length exceeds RFC 2898 limit");

        mac.update(salt);
        mac.update(&block_index.to_be_bytes());
        let mut digest_bytes = mac.finalize_reset().into_bytes();
        u_prev.copy_from_slice(&digest_bytes);
        block.copy_from_slice(&u_prev);
        digest_bytes.as_mut_slice().zeroize();

        for _ in 1..iterations {
            mac.update(&u_prev);
            let mut next_bytes = mac.finalize_reset().into_bytes();
            u_prev.copy_from_slice(&next_bytes);
            next_bytes.as_mut_slice().zeroize();
            for (acc, byte) in block.iter_mut().zip(u_prev.iter()) {
                *acc ^= *byte;
            }
        }

        chunk.copy_from_slice(&block[..chunk.len()]);
        u_prev.zeroize();
        block.zeroize();
    }
}

/// Hashes `password` with a fresh 16-byte CSPRNG salt using PBKDF2-HMAC-SHA256 and returns the
/// encoded hash string `$pbkdf2-sha256$i=<iterations>$<b64_salt>$<b64_dk>`.
///
/// Rejects iteration counts outside `MIN_VERIFY_ITERATIONS..=MAX_VERIFY_ITERATIONS`.
pub fn hash_password(password: &str, iterations: u32) -> anyhow::Result<String> {
    hash_password_with_iterations(password, iterations)
}

/// Explicit helper allowing callers (including unit and integration tests) to select any valid
/// iteration count in `MIN_VERIFY_ITERATIONS..=MAX_VERIFY_ITERATIONS`.
pub fn hash_password_with_iterations(password: &str, iterations: u32) -> anyhow::Result<String> {
    if !(MIN_VERIFY_ITERATIONS..=MAX_VERIFY_ITERATIONS).contains(&iterations) {
        bail!(
            "PBKDF2 iteration count {iterations} out of allowed range \
             ({MIN_VERIFY_ITERATIONS}..={MAX_VERIFY_ITERATIONS})"
        );
    }

    let mut salt = [0u8; SALT_LEN];
    OsRng.fill_bytes(&mut salt);

    let encoded = encode_password_with_salt(password, &salt, iterations);
    salt.zeroize();
    Ok(encoded)
}

fn encode_password_with_salt(password: &str, salt: &[u8; SALT_LEN], iterations: u32) -> String {
    let mut dk = [0u8; DK_LEN];
    pbkdf2_hmac_sha256(password.as_bytes(), salt, iterations, &mut dk);
    let salt_b64 = URL_SAFE_NO_PAD.encode(salt);
    let dk_b64 = URL_SAFE_NO_PAD.encode(dk);
    dk.zeroize();
    format!("${HASH_SCHEME}$i={iterations}${salt_b64}${dk_b64}")
}

/// Strictly parses `$pbkdf2-sha256$i=<iterations>$<b64_salt_16b>$<b64_dk_32b>`.
fn parse_encoded_hash(encoded: &str) -> Option<(u32, [u8; SALT_LEN], [u8; DK_LEN])> {
    if encoded.len() > MAX_ENCODED_HASH_LEN {
        return None;
    }

    let mut parts = encoded.split('$');
    if !parts.next()?.is_empty() {
        return None;
    }
    if parts.next()? != HASH_SCHEME {
        return None;
    }
    let iter_part = parts.next()?;
    let salt_b64 = parts.next()?;
    let dk_b64 = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    if salt_b64.len() != EXPECTED_SALT_B64_LEN || dk_b64.len() != EXPECTED_DK_B64_LEN {
        return None;
    }

    let iter_digits = iter_part.strip_prefix("i=")?;
    if iter_digits.is_empty() || !iter_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let iterations: u32 = iter_digits.parse().ok()?;
    if !(MIN_VERIFY_ITERATIONS..=MAX_VERIFY_ITERATIONS).contains(&iterations) {
        return None;
    }

    let mut salt_vec = URL_SAFE_NO_PAD.decode(salt_b64).ok()?;
    if salt_vec.len() != SALT_LEN {
        salt_vec.zeroize();
        return None;
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&salt_vec);
    salt_vec.zeroize();

    let mut dk_vec = URL_SAFE_NO_PAD.decode(dk_b64).ok()?;
    if dk_vec.len() != DK_LEN {
        dk_vec.zeroize();
        salt.zeroize();
        return None;
    }
    let mut dk = [0u8; DK_LEN];
    dk.copy_from_slice(&dk_vec);
    dk_vec.zeroize();

    Some((iterations, salt, dk))
}

/// Returns `true` if `encoded` is a valid PBKDF2-HMAC-SHA256 hash string with an in-range
/// iteration count, 16-byte salt, and 32-byte derived key.
pub fn is_valid_hash_format(encoded: &str) -> bool {
    let Some((_, mut salt, mut dk)) = parse_encoded_hash(encoded) else {
        return false;
    };
    salt.zeroize();
    dk.zeroize();
    true
}

/// Verifies `password` against an encoded PBKDF2-HMAC-SHA256 hash using constant-time comparison.
///
/// Returns `false` if the hash string is malformed, has out-of-range iterations, or does not match.
pub fn verify_password(password: &str, encoded: &str) -> bool {
    let Some((iterations, mut salt, mut expected_dk)) = parse_encoded_hash(encoded) else {
        return false;
    };

    let mut derived_dk = [0u8; DK_LEN];
    pbkdf2_hmac_sha256(password.as_bytes(), &salt, iterations, &mut derived_dk);
    let matched = bool::from(derived_dk.ct_eq(&expected_dk));

    salt.zeroize();
    expected_dk.zeroize();
    derived_dk.zeroize();
    matched
}

/// Returns `true` if `encoded` is a valid hash whose iteration count is lower than
/// `target_iterations`, allowing transparent upgrades on login.
pub fn needs_rehash(encoded: &str, target_iterations: u32) -> bool {
    let Some((iterations, mut salt, mut dk)) = parse_encoded_hash(encoded) else {
        return false;
    };
    salt.zeroize();
    dk.zeroize();
    iterations < target_iterations
}

/// Returns `true` for Minecraft's section sign (`§`) and invisible / zero-width / BiDi format
/// characters that can make passwords un-enterable in game chat or visually spoofable.
fn is_illegal_password_char(c: char) -> bool {
    matches!(
        c,
        '\u{00A7}'
            | '\u{00AD}'
            | '\u{034F}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
            | '\u{FFA0}'
    )
}

fn is_single_repeated_char(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    chars.all(|c| c == first)
}

/// Validates a plaintext password against the configured length, UTF-16 packet limit, character,
/// username, and weak password rules.
pub fn validate_password(
    password: &str,
    username: &str,
    cfg: &AuthConfig,
) -> Result<(), PasswordValidationError> {
    if password.chars().any(char::is_whitespace) {
        return Err(PasswordValidationError::ContainsWhitespace);
    }
    if password.chars().any(char::is_control) {
        return Err(PasswordValidationError::ContainsControlChar);
    }
    if password.chars().any(is_illegal_password_char) {
        return Err(PasswordValidationError::ContainsIllegalChar);
    }

    let char_len = password.chars().count();
    if char_len < cfg.min_password_length {
        return Err(PasswordValidationError::TooShort {
            min: cfg.min_password_length,
        });
    }
    if char_len > cfg.max_password_length {
        return Err(PasswordValidationError::TooLong {
            max: cfg.max_password_length,
        });
    }
    if password.encode_utf16().count() > MAX_PASSWORD_UTF16_UNITS {
        return Err(PasswordValidationError::Utf16TooLong {
            max_utf16: MAX_PASSWORD_UTF16_UNITS,
        });
    }

    if cfg.forbid_username_as_password
        && !username.is_empty()
        && password.eq_ignore_ascii_case(username)
    {
        return Err(PasswordValidationError::MatchesUsername);
    }

    if cfg.forbid_common_weak_passwords {
        let lower = password.to_ascii_lowercase();
        if COMMON_WEAK_PASSWORDS.contains(&lower.as_str()) || is_single_repeated_char(password) {
            return Err(PasswordValidationError::TooWeak);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            use std::fmt::Write;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }

    #[test]
    fn pbkdf2_hmac_sha256_matches_standard_test_vectors() {
        // Standard PBKDF2-HMAC-SHA256 vectors (RFC 7914 / Python hashlib / OpenSSL verified).
        let mut dk = [0u8; 32];

        pbkdf2_hmac_sha256(b"password", b"salt", 1, &mut dk);
        assert_eq!(
            to_hex(&dk),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );

        pbkdf2_hmac_sha256(b"password", b"salt", 2, &mut dk);
        assert_eq!(
            to_hex(&dk),
            "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43"
        );

        pbkdf2_hmac_sha256(b"password", b"salt", 4096, &mut dk);
        assert_eq!(
            to_hex(&dk),
            "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a"
        );

        // Multi-block (40-byte) output test vector to verify block_index > 1 handling.
        let mut dk40 = [0u8; 40];
        pbkdf2_hmac_sha256(
            b"passwordPASSWORDpassword",
            b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
            4096,
            &mut dk40,
        );
        assert_eq!(
            to_hex(&dk40),
            "348c89dbcbd32b2f32d814b8116e84cf2b17347ebc1800181c4e2a1fb8dd53e1c635518c7dac47e9"
        );

        // Multi-block with iterations == 1 verifies finalize_reset() cleans MAC state across blocks.
        let mut dk40_one = [0u8; 40];
        pbkdf2_hmac_sha256(b"password", b"salt", 1, &mut dk40_one);
        assert_eq!(
            to_hex(&dk40_one[..32]),
            "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b"
        );
        let mut expected_b2 = HmacSha256::new_from_slice(b"password").unwrap();
        expected_b2.update(b"salt");
        expected_b2.update(&2u32.to_be_bytes());
        let b2_bytes = expected_b2.finalize().into_bytes();
        assert_eq!(&dk40_one[32..], &b2_bytes[..8]);

        // Zero iterations zeros output cleanly without panicking.
        dk.fill(0xAA);
        pbkdf2_hmac_sha256(b"password", b"salt", 0, &mut dk);
        assert_eq!(dk, [0u8; 32]);
    }

    #[test]
    fn hash_and_verify_round_trip_and_unique_salts() {
        let h1 = hash_password("MyStrongP@ss99", 1_000).unwrap();
        let h2 = hash_password_with_iterations("MyStrongP@ss99", 1_000).unwrap();

        assert!(h1.starts_with("$pbkdf2-sha256$i=1000$"));
        assert_ne!(h1, h2, "each hash must use a unique random salt");

        assert!(verify_password("MyStrongP@ss99", &h1));
        assert!(verify_password("MyStrongP@ss99", &h2));
        assert!(!verify_password("MyStrongP@ss98", &h1));
        assert!(!verify_password("mystrongp@ss99", &h1));
        assert!(!verify_password("", &h1));
    }

    #[test]
    fn rejects_invalid_iterations_and_malformed_hashes() {
        assert!(hash_password("ValidPass99", MIN_VERIFY_ITERATIONS - 1).is_err());
        assert!(hash_password("ValidPass99", MAX_VERIFY_ITERATIONS + 1).is_err());

        let valid = hash_password("ValidPass99", 2_000).unwrap();
        let parts: Vec<&str> = valid.split('$').collect();
        assert_eq!(parts.len(), 5);
        let salt_b64 = parts[3];
        let dk_b64 = parts[4];

        let malformed_cases = [
            "",
            "plain_password",
            "$bcrypt$i=2000$aaa$bbb",
            &format!("$pbkdf2-sha256$i=999${salt_b64}${dk_b64}"),
            &format!("$pbkdf2-sha256$i=2000001${salt_b64}${dk_b64}"),
            &format!("$pbkdf2-sha256$i=+2000${salt_b64}${dk_b64}"),
            &format!("$pbkdf2-sha256$2000${salt_b64}${dk_b64}"),
            &format!("$pbkdf2-sha256$i=2000${salt_b64}"),
            &format!("$pbkdf2-sha256$i=2000${salt_b64}${dk_b64}$extra"),
            &format!("pbkdf2-sha256$i=2000${salt_b64}${dk_b64}"),
            // Truncated salt / DK
            &format!("$pbkdf2-sha256$i=2000$AAAA${dk_b64}"),
            &format!("$pbkdf2-sha256$i=2000${salt_b64}$AAAA"),
            // Invalid base64
            &format!("$pbkdf2-sha256$i=2000$***invalid***${dk_b64}"),
        ];

        for bad in malformed_cases {
            assert!(
                !verify_password("ValidPass99", bad),
                "malformed hash must not verify: {bad}"
            );
            assert!(
                !needs_rehash(bad, 120_000),
                "malformed hash must return false for needs_rehash: {bad}"
            );
        }
    }

    #[test]
    fn needs_rehash_detects_lower_iteration_counts() {
        let h_low = hash_password("SecurePass42!", 2_000).unwrap();
        assert!(needs_rehash(&h_low, 120_000));
        assert!(needs_rehash(&h_low, 2_001));
        assert!(!needs_rehash(&h_low, 2_000));
        assert!(!needs_rehash(&h_low, 1_000));
    }

    #[test]
    fn validate_password_checks_all_policy_rules() {
        let cfg = AuthConfig::default();

        assert_eq!(
            validate_password("12345", "Steve", &cfg),
            Err(PasswordValidationError::TooShort { min: 6 })
        );
        assert_eq!(
            validate_password(&"a".repeat(65), "Steve", &cfg),
            Err(PasswordValidationError::TooLong { max: 64 })
        );
        assert_eq!(
            validate_password("pass word", "Steve", &cfg),
            Err(PasswordValidationError::ContainsWhitespace)
        );
        assert_eq!(
            validate_password("pass\tword", "Steve", &cfg),
            Err(PasswordValidationError::ContainsWhitespace)
        );
        assert_eq!(
            validate_password("pass\x07word", "Steve", &cfg),
            Err(PasswordValidationError::ContainsControlChar)
        );
        assert_eq!(
            validate_password("Steve99", "steve99", &cfg),
            Err(PasswordValidationError::MatchesUsername)
        );
        for weak in [
            "123456",
            "12345678",
            "password",
            "PASSWORD",
            "qwerty",
            "111111",
            "000000",
            "minecraft",
            "abcdef",
            "654321",
            "888888",
            "password123",
        ] {
            assert_eq!(
                validate_password(weak, "PlayerOne", &cfg),
                Err(PasswordValidationError::TooWeak),
                "weak password must be rejected: {weak}"
            );
        }

        // Valid strong passwords (ASCII and UTF-8) pass.
        assert_eq!(validate_password("S3cur3!Pass", "Steve", &cfg), Ok(()));
        assert_eq!(validate_password("密码测试1234", "Steve", &cfg), Ok(()));

        // Disabling username & weak password checks allows them.
        let relaxed = AuthConfig {
            min_password_length: 4,
            forbid_username_as_password: false,
            forbid_common_weak_passwords: false,
            ..AuthConfig::default()
        };
        assert_eq!(validate_password("Steve", "steve", &relaxed), Ok(()));
        assert_eq!(validate_password("123456", "Steve", &relaxed), Ok(()));
        assert_eq!(validate_password("admin", "Steve", &relaxed), Ok(()));
        assert_eq!(validate_password("222222", "Steve", &relaxed), Ok(()));
        assert_eq!(validate_password("aaaaaa", "Steve", &relaxed), Ok(()));
    }

    #[test]
    fn parse_encoded_hash_rejects_oversized_10mb_salt_in_under_1ms() {
        let valid = hash_password("ValidPass99", 2_000).unwrap();
        assert!(is_valid_hash_format(&valid));
        assert!(!is_valid_hash_format("plain_password"));
        assert!(!is_valid_hash_format("$pbkdf2-sha256$i=2000$short$short"));

        let parts: Vec<&str> = valid.split('$').collect();
        let dk_b64 = parts[4];
        let huge_salt = "A".repeat(10 * 1024 * 1024);
        let huge_encoded = format!("$pbkdf2-sha256$i=2000${huge_salt}${dk_b64}");

        let started = std::time::Instant::now();
        assert!(!is_valid_hash_format(&huge_encoded));
        assert!(!verify_password("ValidPass99", &huge_encoded));
        assert!(!needs_rehash(&huge_encoded, 120_000));
        let elapsed = started.elapsed();
        assert!(
            elapsed < std::time::Duration::from_millis(1),
            "10 MB malformed hash should reject in O(1) without decoding, took {elapsed:?}"
        );

        // Wrong salt/dk base64 length under 128 total bytes also rejected before decoding.
        let padded_salt = format!("$pbkdf2-sha256$i=2000${}==${dk_b64}", parts[3]);
        assert!(padded_salt.len() <= MAX_ENCODED_HASH_LEN);
        assert!(!is_valid_hash_format(&padded_salt));
        assert!(!verify_password("ValidPass99", &padded_salt));
    }

    #[test]
    fn validate_password_rejects_section_sign_invisible_bidi_utf16_and_repeated_chars() {
        let cfg = AuthConfig::default();

        // Section sign (§) and invisible / zero-width / BiDi format chars rejected.
        for bad_char in [
            '\u{00A7}', // §
            '\u{00AD}', // soft hyphen
            '\u{034F}', // combining grapheme joiner
            '\u{061C}', // Arabic letter mark
            '\u{115F}', // Hangul choseong filler
            '\u{1160}', // Hangul jungseong filler
            '\u{17B4}', // Khmer vowel inherent aq
            '\u{17B5}', // Khmer vowel inherent aa
            '\u{180E}', // Mongolian vowel separator
            '\u{200B}', // zero-width space
            '\u{200F}', // right-to-left mark
            '\u{202A}', // LRE
            '\u{202E}', // RLO (BiDi override)
            '\u{2060}', // word joiner
            '\u{2066}', // LRI
            '\u{206F}', // nominal digit shapes
            '\u{3164}', // Hangul filler
            '\u{FEFF}', // BOM / ZWNBSP
            '\u{FFA0}', // halfwidth Hangul filler
        ] {
            let candidate = format!("Good{bad_char}Pass9");
            assert_eq!(
                validate_password(&candidate, "Steve", &cfg),
                Err(PasswordValidationError::ContainsIllegalChar),
                "illegal char U+{:04X} must be rejected",
                bad_char as u32
            );
        }

        // 64 supplementary-plane emoji (64 chars <= max_password_length=64, but 128 UTF-16 units > 120).
        let emojis_64 = "😀😎".repeat(32);
        assert_eq!(emojis_64.chars().count(), 64);
        assert_eq!(emojis_64.encode_utf16().count(), 128);
        assert_eq!(
            validate_password(&emojis_64, "Steve", &cfg),
            Err(PasswordValidationError::Utf16TooLong {
                max_utf16: MAX_PASSWORD_UTF16_UNITS,
            })
        );

        // 60 emoji (120 UTF-16 units == limit) passes cleanly.
        let emojis_60 = "😀😎".repeat(30);
        assert_eq!(emojis_60.encode_utf16().count(), MAX_PASSWORD_UTF16_UNITS);
        assert_eq!(validate_password(&emojis_60, "Steve", &cfg), Ok(()));

        // 61 emoji (122 UTF-16 units > 120) rejected by UTF-16 cap.
        let emojis_61 = format!("{emojis_60}😀");
        assert_eq!(emojis_61.encode_utf16().count(), 122);
        assert_eq!(
            validate_password(&emojis_61, "Steve", &cfg),
            Err(PasswordValidationError::Utf16TooLong {
                max_utf16: MAX_PASSWORD_UTF16_UNITS,
            })
        );

        // Single repeated character weak passwords rejected when weak-password check is enabled.
        for repeated in ["222222", "666666", "aaaaaa", "AAAAAA", "1111111", "!!!!!!!"] {
            assert_eq!(
                validate_password(repeated, "PlayerOne", &cfg),
                Err(PasswordValidationError::TooWeak),
                "single-char repeated password must be rejected: {repeated}"
            );
        }

        // Mixed characters of similar length are accepted.
        assert_eq!(validate_password("aaaaab", "PlayerOne", &cfg), Ok(()));
    }
}
