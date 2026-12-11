//! Auto-generated Mojang block state lookup tables (`1.13` / `393` through `26.4+` / `778+`).
//!
//! Do not edit by hand; regenerate via `emit_rust_tables.py`.

use super::block_connections::reverse_connected_block_state;
use super::{epoch_index, EPOCH_COUNT};

/// Total canonical 1.8.9 `(id << 4) | meta` entries (`0..=197`, 16 metas each).
pub const LEGACY_BLOCK_STATE_COUNT: usize = 3168;

/// Packed little-endian `u16` forward lookup table: `[EPOCH_COUNT][LEGACY_BLOCK_STATE_COUNT]`.
static BLOCKS_FWD_BIN: &[u8] = include_bytes!("blocks_fwd.bin");

/// Packed little-endian `(wire_id: u16, legacy_raw: u16)` sorted reverse table per epoch.
static BLOCKS_REV_BIN: &[u8] = include_bytes!("blocks_rev.bin");

/// `(start_pair_idx, pair_count)` slice into `BLOCKS_REV_BIN` for each epoch.
const BLOCKS_REV_RANGES: [(usize, usize); EPOCH_COUNT] = [
    (0, 1319),
    (1319, 1320),
    (2639, 1320),
    (3959, 1320),
    (5279, 1320),
    (6599, 1320),
    (7919, 1320),
    (9239, 1320),
    (10559, 1320),
    (11879, 1320),
    (13199, 1320),
    (14519, 1320),
    (15839, 1320),
    (17159, 1320),
    (18479, 1320),
    (19799, 1320),
    (21119, 1320),
    (22439, 1320),
    (23759, 1320),
    (25079, 1320),
    (26399, 1320),
    (27719, 1320),
    (29039, 1320),
    (30359, 1320),
    (31679, 1320),
    (32999, 1320),
    (34319, 1320),
];

/// Maximum Mojang block state ID in each epoch (for direct palette bit-width calculations).
const MAX_BLOCK_STATE_IDS: [u32; EPOCH_COUNT] = [
    8581, 8598, 11270, 11336, 17103, 17111, 20341, 20341, 21447, 23231, 23724, 24134, 24275, 26643, 26683, 26683, 27317, 27865, 27913, 27945, 27945, 29670, 29670, 29872, 32365, 35722, 37839
];

/// Returns the maximum Mojang block state ID for `protocol` (`>= 393`).
pub const fn max_block_state_id(protocol: i32) -> u32 {
    MAX_BLOCK_STATE_IDS[epoch_index(protocol)]
}

/// O(1) lookup translating a canonical 1.8.9 `(id << 4) | meta` raw block state into
/// the exact Mojang numeric block state ID for `protocol` (`>= 393`).
pub const fn block_state_to_wire(protocol: i32, legacy_raw: u16) -> u32 {
    let idx = legacy_raw as usize;
    if idx >= LEGACY_BLOCK_STATE_COUNT {
        return 1; // stone fallback
    }
    let ep = epoch_index(protocol);
    let byte_off = (ep * LEGACY_BLOCK_STATE_COUNT + idx) * 2;
    u16::from_le_bytes([BLOCKS_FWD_BIN[byte_off], BLOCKS_FWD_BIN[byte_off + 1]]) as u32
}

/// O(log N) binary search translating a Mojang numeric block state ID for `protocol` (`>= 393`)
/// back into a canonical 1.8.9 `(id << 4) | meta` raw block state.
///
/// Falls back to neighbor-connected block range decoding before falling back to `stone` (`1 << 4`).
pub const fn wire_to_block_state(protocol: i32, wire_id: u32) -> u16 {
    if wire_id == 0 {
        return 0;
    }
    if wire_id > u16::MAX as u32 {
        return 1 << 4;
    }
    let target = wire_id as u16;
    let ep = epoch_index(protocol);
    let (start, count) = BLOCKS_REV_RANGES[ep];
    let mut lo = 0usize;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let off = (start + mid) * 4;
        let key = u16::from_le_bytes([BLOCKS_REV_BIN[off], BLOCKS_REV_BIN[off + 1]]);
        if key == target {
            return u16::from_le_bytes([BLOCKS_REV_BIN[off + 2], BLOCKS_REV_BIN[off + 3]]);
        } else if key < target {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if let Some(conn) = reverse_connected_block_state(ep, wire_id) {
        return conn;
    }
    1 << 4
}
