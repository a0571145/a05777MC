//! Spatial coordinates, chunk coordinates, orientations, and bit-packed block positions
//! for Minecraft 1.8.9 (Protocol 47).

use serde::{Deserialize, Serialize};

/// Cardinal and vertical directions in Minecraft (matches protocol face indices 0..=5).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum Direction {
    /// -Y
    Down = 0,
    /// +Y
    Up = 1,
    /// -Z
    North = 2,
    /// +Z
    South = 3,
    /// -X
    West = 4,
    /// +X
    East = 5,
}

impl Direction {
    /// Converts a raw protocol face byte (`0..=5`) into a [`Direction`].
    pub const fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::Down),
            1 => Some(Self::Up),
            2 => Some(Self::North),
            3 => Some(Self::South),
            4 => Some(Self::West),
            5 => Some(Self::East),
            _ => None,
        }
    }

    /// Returns the protocol face byte (`0..=5`).
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Returns the unit `(dx, dy, dz)` offset for this direction.
    pub const fn offset(self) -> (i32, i32, i32) {
        match self {
            Self::Down => (0, -1, 0),
            Self::Up => (0, 1, 0),
            Self::North => (0, 0, -1),
            Self::South => (0, 0, 1),
            Self::West => (-1, 0, 0),
            Self::East => (1, 0, 0),
        }
    }

    /// Returns the opposite direction.
    pub const fn opposite(self) -> Self {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::North => Self::South,
            Self::South => Self::North,
            Self::West => Self::East,
            Self::East => Self::West,
        }
    }
}

/// Integer block coordinates in world space.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    /// Creates a new [`BlockPos`].
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Packs `(x, y, z)` into the Minecraft 1.8.9 (Protocol 47) 64-bit Position format:
    /// 26-bit signed X (`63..38`), 12-bit signed Y (`37..26`), 26-bit signed Z (`25..0`).
    pub const fn to_packed_i64(self) -> i64 {
        ((self.x as i64 & 0x3FFFFFF) << 38)
            | ((self.y as i64 & 0xFFF) << 26)
            | (self.z as i64 & 0x3FFFFFF)
    }

    /// Unpacks a Minecraft 1.8.9 64-bit Position into [`BlockPos`] with proper sign extension.
    pub const fn from_packed_i64(val: i64) -> Self {
        let x = (val >> 38) as i32;
        let y = ((val << 26) >> 52) as i32;
        let z = ((val << 38) >> 38) as i32;
        Self { x, y, z }
    }

    /// Returns a new [`BlockPos`] shifted by 1 block in the given [`Direction`] (saturating on overflow).
    pub const fn offset(self, dir: Direction) -> Self {
        let (dx, dy, dz) = dir.offset();
        Self {
            x: self.x.saturating_add(dx),
            y: self.y.saturating_add(dy),
            z: self.z.saturating_add(dz),
        }
    }

    /// Returns the [`ChunkPos`] containing this block.
    pub const fn chunk_pos(self) -> ChunkPos {
        ChunkPos::new(self.x >> 4, self.z >> 4)
    }

    /// Returns the 16-block vertical chunk section index (`0..=15` for `0 <= y <= 255`),
    /// clamped to `0..=15` for out-of-range coordinates.
    pub const fn section_y(self) -> usize {
        if self.y <= 0 {
            0
        } else if self.y >= 255 {
            15
        } else {
            (self.y as usize) >> 4
        }
    }

    /// Returns the unclamped signed 16-block vertical chunk section index (`y >> 4`).
    pub const fn signed_section_y(self) -> i32 {
        self.y >> 4
    }

    /// Returns `(local_x, local_y, local_z)` within a 16x16x16 chunk section (`0..16`).
    pub const fn local_coords(self) -> (usize, usize, usize) {
        (
            (self.x & 0xF) as usize,
            (self.y & 0xF) as usize,
            (self.z & 0xF) as usize,
        )
    }
}

/// Chunk column coordinates `(chunk_x, chunk_z)`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Ord, PartialOrd, Serialize, Deserialize)]
pub struct ChunkPos {
    pub x: i32,
    pub z: i32,
}

impl ChunkPos {
    /// Creates a new [`ChunkPos`].
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// Returns the world-space origin [`BlockPos`] `(x * 16, 0, z * 16)` of this chunk
    /// (saturating on overflow).
    pub const fn block_origin(self) -> BlockPos {
        BlockPos::new(self.x.saturating_mul(16), 0, self.z.saturating_mul(16))
    }

    /// Returns the Anvil region file coordinates `(region_x, region_z)`.
    pub const fn region_coords(self) -> (i32, i32) {
        (self.x >> 5, self.z >> 5)
    }

    /// Returns the Chebyshev distance (`max(|dx|, |dz|)`) to another chunk.
    pub const fn chebyshev_distance(self, other: ChunkPos) -> i32 {
        let dx = self.x.abs_diff(other.x);
        let dz = self.z.abs_diff(other.z);
        let max = if dx > dz { dx } else { dz };
        if max > i32::MAX as u32 {
            i32::MAX
        } else {
            max as i32
        }
    }
}

/// Continuous entity position and head/body orientation in world space.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Location {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
}

impl Location {
    /// Creates a new [`Location`].
    pub const fn new(x: f64, y: f64, z: f64, yaw: f32, pitch: f32, on_ground: bool) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch,
            on_ground,
        }
    }

    /// Returns the containing [`BlockPos`] by flooring each coordinate.
    pub fn block_pos(&self) -> BlockPos {
        BlockPos::new(
            self.x.floor() as i32,
            self.y.floor() as i32,
            self.z.floor() as i32,
        )
    }

    /// Returns the containing [`ChunkPos`].
    pub fn chunk_pos(&self) -> ChunkPos {
        self.block_pos().chunk_pos()
    }

    /// Converts `(x, y, z)` to MC 1.8.9 fixed-point integer coordinates (`floor(coord * 32.0)`).
    pub fn fixed_point_xyz(&self) -> (i32, i32, i32) {
        (
            (self.x * 32.0).floor() as i32,
            (self.y * 32.0).floor() as i32,
            (self.z * 32.0).floor() as i32,
        )
    }

    /// Encodes `yaw` in degrees as a signed protocol angle byte (`1/256` of a full circle).
    pub fn yaw_byte(&self) -> i8 {
        ((self.yaw * 256.0 / 360.0).floor().rem_euclid(256.0) as u8) as i8
    }

    /// Encodes `pitch` in degrees as a signed protocol angle byte (`1/256` of a full circle).
    pub fn pitch_byte(&self) -> i8 {
        ((self.pitch * 256.0 / 360.0).floor().rem_euclid(256.0) as u8) as i8
    }

    /// Returns the squared Euclidean distance between two locations.
    pub fn distance_squared(&self, other: &Location) -> f64 {
        let dx = self.x - other.x;
        let dy = self.y - other.y;
        let dz = self.z - other.z;
        dx * dx + dy * dy + dz * dz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_pos_pack_unpack_positive() {
        let pos = BlockPos::new(100, 64, 250);
        let packed = pos.to_packed_i64();
        assert_eq!(BlockPos::from_packed_i64(packed), pos);
    }

    #[test]
    fn block_pos_pack_unpack_negative() {
        let cases = [
            BlockPos::new(-1, -1, -1),
            BlockPos::new(-100, 64, -200),
            BlockPos::new(-33_554_432, -2048, -33_554_432),
            BlockPos::new(33_554_431, 2047, 33_554_431),
            BlockPos::new(-12345, 0, 98765),
            BlockPos::new(12345, -512, -98765),
        ];
        for pos in cases {
            let packed = pos.to_packed_i64();
            assert_eq!(
                BlockPos::from_packed_i64(packed),
                pos,
                "round-trip failed for {:?}",
                pos
            );
        }
    }

    #[test]
    fn block_pos_helpers() {
        let pos = BlockPos::new(-1, 65, 16);
        assert_eq!(pos.chunk_pos(), ChunkPos::new(-1, 1));
        assert_eq!(pos.section_y(), 4);
        assert_eq!(pos.local_coords(), (15, 1, 0));
        assert_eq!(pos.offset(Direction::Up), BlockPos::new(-1, 66, 16));
        assert_eq!(pos.offset(Direction::North), BlockPos::new(-1, 65, 15));
        assert_eq!(pos.offset(Direction::East), BlockPos::new(0, 65, 16));
        assert_eq!(BlockPos::new(0, -1, 0).section_y(), 0);
        assert_eq!(BlockPos::new(0, 256, 0).section_y(), 15);
        assert_eq!(BlockPos::new(0, -64, 0).signed_section_y(), -4);
        assert_eq!(BlockPos::new(0, 319, 0).signed_section_y(), 19);
    }

    #[test]
    fn direction_round_trip() {
        for i in 0..=5 {
            let d = Direction::from_u8(i).unwrap();
            assert_eq!(d.to_u8(), i);
        }
        assert_eq!(Direction::from_u8(6), None);
    }

    #[test]
    fn location_encoding() {
        let loc = Location::new(-1.25, 64.5, 10.75, -90.0, 45.0, true);
        assert_eq!(loc.block_pos(), BlockPos::new(-2, 64, 10));
        assert_eq!(loc.chunk_pos(), ChunkPos::new(-1, 0));
        assert_eq!(loc.fixed_point_xyz(), (-40, 2064, 344));
        assert_eq!(loc.yaw_byte(), -64);
        assert_eq!(loc.pitch_byte(), 32);

        let other = Location::new(-1.25, 67.5, 14.75, 0.0, 0.0, false);
        assert!((loc.distance_squared(&other) - 25.0).abs() < 1e-9);
    }

    #[test]
    fn chunk_chebyshev_distance_no_overflow() {
        assert_eq!(
            ChunkPos::new(-5, 10).chebyshev_distance(ChunkPos::new(3, 2)),
            8
        );
        assert_eq!(
            ChunkPos::new(i32::MIN, 0).chebyshev_distance(ChunkPos::new(i32::MAX, 0)),
            i32::MAX
        );
        assert_eq!(
            ChunkPos::new(0, i32::MIN).chebyshev_distance(ChunkPos::new(0, 0)),
            i32::MAX
        );
    }

    #[test]
    fn block_pos_offset_and_chunk_origin_saturate_at_extremes() {
        let max_pos = BlockPos::new(i32::MAX, i32::MAX, i32::MAX);
        assert_eq!(max_pos.offset(Direction::East), max_pos);
        assert_eq!(max_pos.offset(Direction::Up), max_pos);
        assert_eq!(max_pos.offset(Direction::South), max_pos);

        let min_pos = BlockPos::new(i32::MIN, i32::MIN, i32::MIN);
        assert_eq!(min_pos.offset(Direction::West), min_pos);
        assert_eq!(min_pos.offset(Direction::Down), min_pos);
        assert_eq!(min_pos.offset(Direction::North), min_pos);

        assert_eq!(ChunkPos::new(-2, 3).block_origin(), BlockPos::new(-32, 0, 48));
        assert_eq!(
            ChunkPos::new(i32::MAX, i32::MIN).block_origin(),
            BlockPos::new(i32::MAX, 0, i32::MIN)
        );
        assert_eq!(
            ChunkPos::new(i32::MAX / 16 + 1, i32::MIN / 16 - 1).block_origin(),
            BlockPos::new(i32::MAX, 0, i32::MIN)
        );
    }
}
