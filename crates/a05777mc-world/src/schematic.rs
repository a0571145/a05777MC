//! MCEdit `.schematic` (MC 1.8.9) and Sponge `.schem` v2 reader/writer and world paster.

use crate::block;
use crate::world::World;
use a05777mc_nbt::{
    from_bytes_with_budget, from_gzip_bytes_with_budget, from_zlib_bytes_with_budget,
    to_gzip_bytes, NbtBudget, NbtCompound, NbtError, DISK_NBT_BUDGET_BYTES,
};
use a05777mc_types::{BlockPos, BlockState};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Maximum schematic block count allowed during deserialization to prevent OOM DoS.
pub const MAX_SCHEMATIC_VOLUME: usize = 64 * 1024 * 1024;
/// Maximum decompressed NBT bytes accepted when loading a schematic from disk/bytes (`64 MiB`).
const MAX_SCHEMATIC_NBT_BYTES: usize = DISK_NBT_BUDGET_BYTES;

/// Errors returned while reading, writing, or parsing schematic files.
#[derive(Debug, thiserror::Error)]
pub enum SchematicError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("NBT error: {0}")]
    Nbt(#[from] NbtError),
    #[error("missing required schematic field `{0}`")]
    MissingField(&'static str),
    #[error("invalid schematic dimensions {width}x{height}x{length}")]
    InvalidDimensions { width: i16, height: i16, length: i16 },
    #[error("array length mismatch in `{field}`: expected {expected}, got {actual}")]
    LengthMismatch {
        field: &'static str,
        expected: usize,
        actual: usize,
    },
    #[error("invalid VarInt in Sponge .schem BlockData")]
    InvalidVarInt,
}

/// Decoded 3D block structure loaded from an MCEdit `.schematic` or Sponge `.schem` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schematic {
    pub width: u16,
    pub height: u16,
    pub length: u16,
    pub offset: BlockPos,
    /// Block states indexed by `(y * length + z) * width + x`.
    pub blocks: Vec<BlockState>,
}

impl Schematic {
    /// Creates an air-filled [`Schematic`] of dimensions `width x height x length`.
    ///
    /// # Panics
    /// Panics if `width * height * length` overflows or exceeds [`MAX_SCHEMATIC_VOLUME`].
    pub fn new(width: u16, height: u16, length: u16) -> Self {
        let total = (width as usize)
            .checked_mul(height as usize)
            .and_then(|v| v.checked_mul(length as usize))
            .filter(|&v| v <= MAX_SCHEMATIC_VOLUME)
            .unwrap_or_else(|| {
                panic!(
                    "schematic dimensions {width}x{height}x{length} exceed MAX_SCHEMATIC_VOLUME ({MAX_SCHEMATIC_VOLUME})"
                )
            });
        Self {
            width,
            height,
            length,
            offset: BlockPos::new(0, 0, 0),
            blocks: vec![BlockState::AIR; total],
        }
    }

    #[inline]
    pub fn index(&self, x: u16, y: u16, z: u16) -> usize {
        ((y as usize) * (self.length as usize) + (z as usize)) * (self.width as usize) + (x as usize)
    }

    /// Gets the [`BlockState`] at schematic-local `(x, y, z)`, or [`BlockState::AIR`] if out of bounds.
    pub fn get_block(&self, x: u16, y: u16, z: u16) -> BlockState {
        if x >= self.width || y >= self.height || z >= self.length {
            return BlockState::AIR;
        }
        self.blocks[self.index(x, y, z)]
    }

    /// Sets the [`BlockState`] at schematic-local `(x, y, z)`.
    pub fn set_block(&mut self, x: u16, y: u16, z: u16, state: BlockState) {
        if x < self.width && y < self.height && z < self.length {
            let idx = self.index(x, y, z);
            self.blocks[idx] = if state.is_air() {
                BlockState::AIR
            } else {
                state
            };
        }
    }

    /// Reads a `.schematic` or `.schem` file from disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, SchematicError> {
        let bytes = fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    /// Parses a `.schematic` or `.schem` payload from raw bytes (auto-detecting GZip, Zlib, or raw NBT).
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SchematicError> {
        let budget = NbtBudget::disk();
        let (_, root) = if bytes.len() >= 2 && bytes[0] == 0x1F && bytes[1] == 0x8B {
            from_gzip_bytes_with_budget(bytes, MAX_SCHEMATIC_NBT_BYTES, budget)?
        } else if bytes.len() >= 2
            && bytes[0] == 0x78
            && (((bytes[0] as u16) << 8) | (bytes[1] as u16)).is_multiple_of(31)
        {
            from_zlib_bytes_with_budget(bytes, MAX_SCHEMATIC_NBT_BYTES, budget)?
        } else {
            from_bytes_with_budget(bytes, budget)?
        };
        Self::from_nbt(&root)
    }

    /// Parses either an MCEdit `.schematic` NBT compound or a Sponge `.schem` v2 NBT compound.
    pub fn from_nbt(root: &NbtCompound) -> Result<Self, SchematicError> {
        let width = root
            .get_short("Width")
            .ok_or(SchematicError::MissingField("Width"))?;
        let height = root
            .get_short("Height")
            .ok_or(SchematicError::MissingField("Height"))?;
        let length = root
            .get_short("Length")
            .ok_or(SchematicError::MissingField("Length"))?;

        if width <= 0 || height <= 0 || length <= 0 {
            return Err(SchematicError::InvalidDimensions {
                width,
                height,
                length,
            });
        }

        let (w, h, l) = (width as u16, height as u16, length as u16);
        let volume = (w as usize)
            .checked_mul(h as usize)
            .and_then(|v| v.checked_mul(l as usize))
            .filter(|&v| v <= MAX_SCHEMATIC_VOLUME)
            .ok_or(SchematicError::InvalidDimensions {
                width,
                height,
                length,
            })?;

        if root.contains_key("Blocks") {
            let blocks_lo = root
                .get_u8_array("Blocks")
                .ok_or(SchematicError::MissingField("Blocks"))?;
            if blocks_lo.len() != volume {
                return Err(SchematicError::LengthMismatch {
                    field: "Blocks",
                    expected: volume,
                    actual: blocks_lo.len(),
                });
            }

            let data = root
                .get_u8_array("Data")
                .ok_or(SchematicError::MissingField("Data"))?;
            if data.len() != volume {
                return Err(SchematicError::LengthMismatch {
                    field: "Data",
                    expected: volume,
                    actual: data.len(),
                });
            }

            let add_blocks = if root.contains_key("AddBlocks") {
                let add = root
                    .get_u8_array("AddBlocks")
                    .ok_or(SchematicError::MissingField("AddBlocks"))?;
                let expected_add = volume.div_ceil(2);
                if add.len() < expected_add {
                    return Err(SchematicError::LengthMismatch {
                        field: "AddBlocks",
                        expected: expected_add,
                        actual: add.len(),
                    });
                }
                Some(add)
            } else {
                None
            };

            let mut blocks = Vec::with_capacity(volume);
            for i in 0..volume {
                let lo = blocks_lo[i] as u16;
                let hi = match &add_blocks {
                    Some(add) => {
                        let byte_idx = i >> 1;
                        let nibble = if (i & 1) == 0 {
                            (add[byte_idx] >> 4) & 0x0F
                        } else {
                            add[byte_idx] & 0x0F
                        };
                        nibble as u16
                    }
                    None => 0,
                };
                let block_id = lo | (hi << 8);
                let meta = data[i] & 0x0F;
                let state = if block_id == 0 {
                    BlockState::AIR
                } else {
                    BlockState::new(block_id, meta)
                };
                blocks.push(state);
            }

            let offset = BlockPos::new(
                root.get_int("WEOffsetX").unwrap_or(0),
                root.get_int("WEOffsetY").unwrap_or(0),
                root.get_int("WEOffsetZ").unwrap_or(0),
            );

            return Ok(Self {
                width: w,
                height: h,
                length: l,
                offset,
                blocks,
            });
        }

        // Fallback: Sponge .schem v2 (`Palette` + VarInt `BlockData`)
        let palette_nbt = root
            .get_compound("Palette")
            .ok_or(SchematicError::MissingField("Blocks / Palette"))?;
        let block_data = root
            .get_u8_array("BlockData")
            .ok_or(SchematicError::MissingField("BlockData"))?;
        if block_data.len() < volume {
            return Err(SchematicError::LengthMismatch {
                field: "BlockData",
                expected: volume,
                actual: block_data.len(),
            });
        }

        let mut id_map: HashMap<i32, BlockState> = HashMap::new();
        for (state_str, tag) in palette_nbt.iter() {
            if let Some(pid) = tag.as_int() {
                id_map.insert(pid, parse_sponge_block_state(state_str));
            }
        }

        let mut blocks = Vec::with_capacity(volume);
        let mut cursor = 0usize;
        while blocks.len() < volume {
            let (pid, next) = read_varint(&block_data, cursor)?;
            cursor = next;
            blocks.push(id_map.get(&pid).copied().unwrap_or(BlockState::AIR));
        }

        let offset = if let Some(arr) = root.get_int_array("Offset") {
            if arr.len() >= 3 {
                BlockPos::new(arr[0], arr[1], arr[2])
            } else {
                BlockPos::new(0, 0, 0)
            }
        } else {
            BlockPos::new(0, 0, 0)
        };

        Ok(Self {
            width: w,
            height: h,
            length: l,
            offset,
            blocks,
        })
    }

    /// Encodes this [`Schematic`] into an MCEdit `.schematic` [`NbtCompound`].
    ///
    /// Dimensions larger than `i16::MAX` are clamped to `i16::MAX` to avoid negative wraparound,
    /// and serialized block arrays are guaranteed to match `Width * Height * Length` (clamping to
    /// `0x0x0` if the clamped volume would exceed [`MAX_SCHEMATIC_VOLUME`]).
    pub fn to_nbt(&self) -> NbtCompound {
        let mut clamped_w = self.width.min(i16::MAX as u16);
        let mut clamped_h = self.height.min(i16::MAX as u16);
        let mut clamped_l = self.length.min(i16::MAX as u16);
        let volume = match (clamped_w as usize)
            .checked_mul(clamped_h as usize)
            .and_then(|v| v.checked_mul(clamped_l as usize))
            .filter(|&v| v <= MAX_SCHEMATIC_VOLUME)
        {
            Some(v) => v,
            None => {
                clamped_w = 0;
                clamped_h = 0;
                clamped_l = 0;
                0
            }
        };
        let mut blocks_lo = vec![0u8; volume];
        let mut data = vec![0u8; volume];
        let mut add_blocks = vec![0u8; volume.div_ceil(2)];
        let mut has_add = false;

        let mut encode_at = |i: usize, state: BlockState| {
            let id = state.block_id();
            blocks_lo[i] = (id & 0xFF) as u8;
            data[i] = if id == 0 { 0 } else { state.metadata() & 0x0F };
            let hi = ((id >> 8) & 0x0F) as u8;
            if hi != 0 {
                has_add = true;
                let byte_idx = i >> 1;
                if (i & 1) == 0 {
                    add_blocks[byte_idx] |= hi << 4;
                } else {
                    add_blocks[byte_idx] |= hi;
                }
            }
        };

        if clamped_w == self.width
            && clamped_h == self.height
            && clamped_l == self.length
            && self.blocks.len() == volume
        {
            for (i, &state) in self.blocks.iter().enumerate() {
                encode_at(i, state);
            }
        } else if volume > 0 {
            let mut out_idx = 0usize;
            for y in 0..clamped_h {
                for z in 0..clamped_l {
                    for x in 0..clamped_w {
                        let state = self
                            .blocks
                            .get(self.index(x, y, z))
                            .copied()
                            .unwrap_or(BlockState::AIR);
                        encode_at(out_idx, state);
                        out_idx += 1;
                    }
                }
            }
        }

        let mut root = NbtCompound::new();
        root.insert("Width", clamped_w as i16);
        root.insert("Height", clamped_h as i16);
        root.insert("Length", clamped_l as i16);
        root.insert("Materials", "Alpha");
        root.insert("WEOffsetX", self.offset.x);
        root.insert("WEOffsetY", self.offset.y);
        root.insert("WEOffsetZ", self.offset.z);
        root.insert_u8_array("Blocks", &blocks_lo);
        root.insert_u8_array("Data", &data);
        if has_add {
            root.insert_u8_array("AddBlocks", &add_blocks);
        }
        root
    }

    /// Serializes this [`Schematic`] into GZip-compressed MCEdit `.schematic` bytes,
    /// rejecting dimensions that are `0` or exceed `i16::MAX`.
    pub fn to_gzip_bytes(&self) -> Result<Vec<u8>, SchematicError> {
        let max_dim = i16::MAX as u16;
        if self.width == 0
            || self.height == 0
            || self.length == 0
            || self.width > max_dim
            || self.height > max_dim
            || self.length > max_dim
        {
            return Err(SchematicError::InvalidDimensions {
                width: self.width as i16,
                height: self.height as i16,
                length: self.length as i16,
            });
        }
        let nbt = self.to_nbt();
        Ok(to_gzip_bytes("Schematic", &nbt)?)
    }

    /// Pastes every block (including air) from this schematic into `world` anchored at `origin`.
    pub fn paste_into_world(&self, world: &World, origin: BlockPos) {
        self.paste_with_options(world, origin, false);
    }

    /// Pastes only non-air blocks from this schematic into `world` anchored at `origin`.
    pub fn paste_non_air_into_world(&self, world: &World, origin: BlockPos) {
        self.paste_with_options(world, origin, true);
    }

    fn paste_with_options(&self, world: &World, origin: BlockPos, skip_air: bool) {
        let mut edits = Vec::new();
        for y in 0..self.height {
            let Some(wy) = origin.y.checked_add(y as i32) else {
                continue;
            };
            if !(0..256).contains(&wy) {
                continue;
            }
            for z in 0..self.length {
                let Some(wz) = origin.z.checked_add(z as i32) else {
                    continue;
                };
                for x in 0..self.width {
                    let state = self.get_block(x, y, z);
                    if skip_air && state.is_air() {
                        continue;
                    }
                    let Some(wx) = origin.x.checked_add(x as i32) else {
                        continue;
                    };
                    edits.push((BlockPos::new(wx, wy, wz), state));
                }
            }
        }
        world.set_blocks_batch(&edits);
    }
}

fn read_varint(data: &[u8], mut cursor: usize) -> Result<(i32, usize), SchematicError> {
    let mut num_read = 0u32;
    let mut result = 0u32;
    loop {
        if cursor >= data.len() {
            return Err(SchematicError::InvalidVarInt);
        }
        let read = data[cursor];
        cursor += 1;
        // Validate BEFORE shifting to prevent shift-left overflow panics on >= 5-byte VarInts.
        if num_read >= 5 || (num_read == 4 && (read & 0xF0) != 0) {
            return Err(SchematicError::InvalidVarInt);
        }
        let value = (read & 0x7F) as u32;
        result |= value << (7 * num_read);
        num_read += 1;
        if (read & 0x80) == 0 {
            break;
        }
    }
    Ok((result as i32, cursor))
}

/// Best-effort conversion from a Sponge `.schem` v2 block state string (e.g.
/// `"minecraft:red_wool"` or `"minecraft:stone_bricks"`) into a MC 1.8.9 [`BlockState`].
fn parse_sponge_block_state(state_str: &str) -> BlockState {
    let base = state_str.split('[').next().unwrap_or(state_str).trim();
    let short = base
        .strip_prefix("minecraft:")
        .unwrap_or(base)
        .to_ascii_lowercase();

    let is_double_slab = state_str.contains("type=double");
    let is_top_slab = state_str.contains("type=top");
    let slab_meta = |base_meta: u8| -> u8 {
        if is_top_slab {
            base_meta | 8
        } else {
            base_meta
        }
    };

    // Common flattened 1.13+ names -> 1.8.9 (id, meta)
    match short.as_str() {
        "air" | "cave_air" | "void_air" => return BlockState::AIR,
        // Planks
        "oak_planks" => return BlockState::new(block::PLANKS, 0),
        "spruce_planks" => return BlockState::new(block::PLANKS, 1),
        "birch_planks" => return BlockState::new(block::PLANKS, 2),
        "jungle_planks" => return BlockState::new(block::PLANKS, 3),
        "acacia_planks" => return BlockState::new(block::PLANKS, 4),
        "dark_oak_planks" => return BlockState::new(block::PLANKS, 5),
        // Logs / Wood
        "oak_log" | "oak_wood" | "stripped_oak_log" | "stripped_oak_wood" => {
            return BlockState::new(block::LOG, 0);
        }
        "spruce_log" | "spruce_wood" | "stripped_spruce_log" | "stripped_spruce_wood" => {
            return BlockState::new(block::LOG, 1);
        }
        "birch_log" | "birch_wood" | "stripped_birch_log" | "stripped_birch_wood" => {
            return BlockState::new(block::LOG, 2);
        }
        "jungle_log" | "jungle_wood" | "stripped_jungle_log" | "stripped_jungle_wood" => {
            return BlockState::new(block::LOG, 3);
        }
        "acacia_log" | "acacia_wood" | "stripped_acacia_log" | "stripped_acacia_wood" => {
            return BlockState::new(block::LOG2, 0);
        }
        "dark_oak_log" | "dark_oak_wood" | "stripped_dark_oak_log" | "stripped_dark_oak_wood" => {
            return BlockState::new(block::LOG2, 1);
        }
        // Leaves
        "oak_leaves" => return BlockState::new(block::LEAVES, 0),
        "spruce_leaves" => return BlockState::new(block::LEAVES, 1),
        "birch_leaves" => return BlockState::new(block::LEAVES, 2),
        "jungle_leaves" => return BlockState::new(block::LEAVES, 3),
        "acacia_leaves" => return BlockState::new(block::LEAVES2, 0),
        "dark_oak_leaves" => return BlockState::new(block::LEAVES2, 1),
        // Wooden slabs
        "oak_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_WOODEN_SLAB } else { block::WOODEN_SLAB },
                if is_double_slab { 0 } else { slab_meta(0) },
            );
        }
        "spruce_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_WOODEN_SLAB } else { block::WOODEN_SLAB },
                if is_double_slab { 1 } else { slab_meta(1) },
            );
        }
        "birch_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_WOODEN_SLAB } else { block::WOODEN_SLAB },
                if is_double_slab { 2 } else { slab_meta(2) },
            );
        }
        "jungle_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_WOODEN_SLAB } else { block::WOODEN_SLAB },
                if is_double_slab { 3 } else { slab_meta(3) },
            );
        }
        "acacia_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_WOODEN_SLAB } else { block::WOODEN_SLAB },
                if is_double_slab { 4 } else { slab_meta(4) },
            );
        }
        "dark_oak_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_WOODEN_SLAB } else { block::WOODEN_SLAB },
                if is_double_slab { 5 } else { slab_meta(5) },
            );
        }
        // Stone / Mineral slabs
        "stone_slab" | "smooth_stone_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 0 } else { slab_meta(0) },
            );
        }
        "sandstone_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 1 } else { slab_meta(1) },
            );
        }
        "petrified_oak_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 2 } else { slab_meta(2) },
            );
        }
        "cobblestone_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 3 } else { slab_meta(3) },
            );
        }
        "brick_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 4 } else { slab_meta(4) },
            );
        }
        "stone_brick_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 5 } else { slab_meta(5) },
            );
        }
        "nether_brick_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 6 } else { slab_meta(6) },
            );
        }
        "quartz_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB } else { block::STONE_SLAB },
                if is_double_slab { 7 } else { slab_meta(7) },
            );
        }
        "red_sandstone_slab" => {
            return BlockState::new(
                if is_double_slab { block::DOUBLE_STONE_SLAB2 } else { block::STONE_SLAB2 },
                if is_double_slab { 0 } else { slab_meta(0) },
            );
        }
        // Doors / Trapdoors / Fences / Fence gates
        "oak_door" => return BlockState::new(block::WOODEN_DOOR, 0),
        "spruce_door" => return BlockState::new(block::SPRUCE_DOOR, 0),
        "birch_door" => return BlockState::new(block::BIRCH_DOOR, 0),
        "jungle_door" => return BlockState::new(block::JUNGLE_DOOR, 0),
        "acacia_door" => return BlockState::new(block::ACACIA_DOOR, 0),
        "dark_oak_door" => return BlockState::new(block::DARK_OAK_DOOR, 0),
        "iron_door" => return BlockState::new(block::IRON_DOOR, 0),
        "oak_trapdoor" | "spruce_trapdoor" | "birch_trapdoor" | "jungle_trapdoor"
        | "acacia_trapdoor" | "dark_oak_trapdoor" => return BlockState::new(block::TRAPDOOR, 0),
        "iron_trapdoor" => return BlockState::new(block::IRON_TRAPDOOR, 0),
        "oak_fence" => return BlockState::new(block::FENCE, 0),
        "oak_fence_gate" => return BlockState::new(block::FENCE_GATE, 0),
        "spruce_fence_gate" => return BlockState::new(block::SPRUCE_FENCE_GATE, 0),
        "birch_fence_gate" => return BlockState::new(block::BIRCH_FENCE_GATE, 0),
        "jungle_fence_gate" => return BlockState::new(block::JUNGLE_FENCE_GATE, 0),
        "dark_oak_fence_gate" => return BlockState::new(block::DARK_OAK_FENCE_GATE, 0),
        "acacia_fence_gate" => return BlockState::new(block::ACACIA_FENCE_GATE, 0),
        // Common renamed 1.13+ blocks
        "stone_bricks" => return BlockState::new(block::STONE_BRICK, 0),
        "mossy_stone_bricks" => return BlockState::new(block::STONE_BRICK, 1),
        "cracked_stone_bricks" => return BlockState::new(block::STONE_BRICK, 2),
        "chiseled_stone_bricks" => return BlockState::new(block::STONE_BRICK, 3),
        "bricks" => return BlockState::new(block::BRICK, 0),
        "nether_bricks" => return BlockState::new(block::NETHER_BRICK, 0),
        "cobblestone_stairs" => return BlockState::new(block::STONE_STAIRS, 0),
        "grass_block" => return BlockState::new(block::GRASS, 0),
        "terracotta" => return BlockState::new(block::HARDENED_CLAY, 0),
        "granite" => return BlockState::new(block::STONE, 1),
        "polished_granite" => return BlockState::new(block::STONE, 2),
        "diorite" => return BlockState::new(block::STONE, 3),
        "polished_diorite" => return BlockState::new(block::STONE, 4),
        "andesite" => return BlockState::new(block::STONE, 5),
        "polished_andesite" => return BlockState::new(block::STONE, 6),
        "coarse_dirt" => return BlockState::new(block::DIRT, 1),
        "podzol" => return BlockState::new(block::DIRT, 2),
        "red_sand" => return BlockState::new(block::SAND, 1),
        "chiseled_sandstone" => return BlockState::new(block::SANDSTONE, 1),
        "cut_sandstone" | "smooth_sandstone" => return BlockState::new(block::SANDSTONE, 2),
        "prismarine_bricks" => return BlockState::new(block::PRISMARINE, 1),
        "dark_prismarine" => return BlockState::new(block::PRISMARINE, 2),
        "oak_pressure_plate" => return BlockState::new(block::WOODEN_PRESSURE_PLATE, 0),
        "oak_button" => return BlockState::new(block::WOODEN_BUTTON, 0),
        "oak_sign" => return BlockState::new(block::STANDING_SIGN, 0),
        "oak_wall_sign" => return BlockState::new(block::WALL_SIGN, 0),
        "wall_torch" => return BlockState::new(block::TORCH, 0),
        "cobweb" => return BlockState::new(block::WEB, 0),
        "sugar_cane" => return BlockState::new(block::REEDS, 0),
        "lily_pad" => return BlockState::new(block::WATERLILY, 0),
        "dandelion" => return BlockState::new(block::YELLOW_FLOWER, 0),
        "poppy" => return BlockState::new(block::RED_FLOWER, 0),
        "snow" => return BlockState::new(block::SNOW_LAYER, 0),
        _ => {}
    }

    if let Some(color) = short.strip_suffix("_wool") {
        return BlockState::new(block::WOOL, block::wool_meta_for_color(color));
    }
    if let Some(color) = short.strip_suffix("_stained_glass_pane") {
        return BlockState::new(
            block::STAINED_GLASS_PANE,
            block::wool_meta_for_color(color),
        );
    }
    if let Some(color) = short.strip_suffix("_stained_glass") {
        return BlockState::new(block::STAINED_GLASS, block::wool_meta_for_color(color));
    }
    // Check `*_glazed_terracotta` BEFORE `*_terracotta` so color does not retain `_glazed`.
    if let Some(color) = short.strip_suffix("_glazed_terracotta") {
        return BlockState::new(
            block::STAINED_HARDENED_CLAY,
            block::wool_meta_for_color(color),
        );
    }
    if let Some(color) = short.strip_suffix("_terracotta") {
        return BlockState::new(
            block::STAINED_HARDENED_CLAY,
            block::wool_meta_for_color(color),
        );
    }
    if let Some(color) = short.strip_suffix("_carpet") {
        return BlockState::new(block::CARPET, block::wool_meta_for_color(color));
    }
    if short.ends_with("_bed") {
        let is_head = state_str.contains("part=head");
        let dir = if state_str.contains("facing=west") {
            1
        } else if state_str.contains("facing=north") {
            2
        } else if state_str.contains("facing=east") {
            3
        } else {
            0
        };
        return BlockState::new(block::BED, dir | if is_head { 0x08 } else { 0 });
    }

    block::block_id_by_name(base)
        .map(|id| BlockState::new(id, 0))
        .unwrap_or(BlockState::AIR)
}
