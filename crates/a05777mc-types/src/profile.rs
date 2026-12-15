//! Player identity profiles, Mojang signed properties, and UUID utilities.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A Mojang/BungeeCord profile property (typically `"textures"` with base64 value + signature).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

/// Authenticated or offline player identity profile.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GameProfile {
    pub uuid: Uuid,
    pub name: String,
    #[serde(default)]
    pub properties: Vec<ProfileProperty>,
}

impl GameProfile {
    /// Creates a new [`GameProfile`] with no properties.
    pub fn new(uuid: Uuid, name: impl Into<String>) -> Self {
        Self {
            uuid,
            name: name.into(),
            properties: Vec::new(),
        }
    }

    /// Creates an offline-mode [`GameProfile`] using the Notchian `OfflinePlayer:` UUID.
    pub fn offline(name: impl Into<String>) -> Self {
        let name = name.into();
        let uuid = offline_uuid(&name);
        Self {
            uuid,
            name,
            properties: Vec::new(),
        }
    }
}

/// Computes the exact Notchian offline-mode player UUID:
/// `UUID.nameUUIDFromBytes(("OfflinePlayer:" + username).getBytes(UTF_8))`.
///
/// Uses raw MD5 over `"OfflinePlayer:<username>"` with UUID version 3 and RFC 4122 variant bits.
pub fn offline_uuid(username: &str) -> Uuid {
    let mut input = Vec::with_capacity("OfflinePlayer:".len() + username.len());
    input.extend_from_slice(b"OfflinePlayer:");
    input.extend_from_slice(username.as_bytes());

    let mut digest = md5_digest(&input);
    digest[6] = (digest[6] & 0x0f) | 0x30;
    digest[8] = (digest[8] & 0x3f) | 0x80;
    Uuid::from_bytes(digest)
}

/// Parses a UUID from either a 32-character undashed BungeeCord string or a 36-character
/// standard hyphenated string.
pub fn parse_uuid_flexible(s: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(s.trim())
}

/// Formats a UUID in standard lowercase hyphenated form (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
pub fn format_uuid_hyphenated(uuid: &Uuid) -> String {
    uuid.hyphenated().to_string()
}

/// Formats a UUID in 32-character lowercase undashed form (used in Mojang/BungeeCord APIs).
pub fn format_uuid_undashed(uuid: &Uuid) -> String {
    uuid.simple().to_string()
}

/// Pure-Rust RFC 1321 MD5 digest for Notchian `UUID.nameUUIDFromBytes` compatibility.
fn md5_digest(input: &[u8]) -> [u8; 16] {
    const SHIFTS: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee,
        0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
        0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa,
        0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
        0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05,
        0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039,
        0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
        0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = input.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    for chunk in padded.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let off = i * 4;
            *word = u32::from_le_bytes([
                chunk[off],
                chunk[off + 1],
                chunk[off + 2],
                chunk[off + 3],
            ]);
        }

        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(SHIFTS[i]));
            a = temp;
        }

        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_uuid_notchian_vectors() {
        assert_eq!(
            format_uuid_hyphenated(&offline_uuid("Notch")),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
        assert_eq!(
            format_uuid_hyphenated(&offline_uuid("Steve")),
            "5627dd98-e6be-3c21-b8a8-e92344183641"
        );
        assert_eq!(
            format_uuid_hyphenated(&offline_uuid("jeb_")),
            "a762f560-4fce-3236-812a-b80efff0b62b"
        );
    }

    #[test]
    fn uuid_flexible_parsing_and_formatting() {
        let dashed = "b50ad385-829d-3141-a216-7e7d7539ba7f";
        let undashed = "b50ad385829d3141a2167e7d7539ba7f";

        let u1 = parse_uuid_flexible(dashed).unwrap();
        let u2 = parse_uuid_flexible(undashed).unwrap();
        assert_eq!(u1, u2);
        assert_eq!(format_uuid_hyphenated(&u1), dashed);
        assert_eq!(format_uuid_undashed(&u1), undashed);
        assert!(parse_uuid_flexible("not-a-uuid").is_err());
    }
}
