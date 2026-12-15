//! Reusable 3D procedural architecture primitives, orientation-aware [`LocalFrame`],
//! organic sculpted floating-island underside generators, and 1.8.9 block-entity helpers
//! for a05777MC's 100% original BedWars worlds.

use crate::block;
use crate::chunk::ChunkBlockEntity;
use crate::world::World;
use a05777mc_nbt::{NbtCompound, NbtTag};
use a05777mc_types::{BlockPos, BlockState, Direction};
use std::collections::{HashMap, HashSet};

/// Minecraft 1.8.9 biome ID constants used to tint grass, foliage, and sky authentically.
pub mod biome {
    pub const OCEAN: u8 = 0;
    pub const PLAINS: u8 = 1;
    pub const DESERT: u8 = 2;
    pub const EXTREME_HILLS: u8 = 3;
    pub const FOREST: u8 = 4;
    pub const TAIGA: u8 = 5;
    pub const ICE_PLAINS: u8 = 12;
    pub const JUNGLE: u8 = 21;
    pub const MESA: u8 = 37;
}

/// Buffered in-memory 3D world canvas enabling fast multi-pass sculpting, pre-flush
/// verification, and single-batch write into [`World`] with full lighting & biomes.
#[derive(Clone, Debug)]
pub struct MapCanvas {
    pub blocks: HashMap<BlockPos, BlockState>,
    pub block_entities: HashMap<BlockPos, ChunkBlockEntity>,
    pub biome_id: u8,
}

impl MapCanvas {
    pub fn new(biome_id: u8) -> Self {
        Self {
            blocks: HashMap::with_capacity(65_536),
            block_entities: HashMap::new(),
            biome_id,
        }
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: BlockState) {
        if !(0..256).contains(&y) {
            return;
        }
        let pos = BlockPos::new(x, y, z);
        // Always clear any existing block entity on clear OR overwrite to prevent orphaned TileEntities!
        self.block_entities.remove(&pos);
        if state.is_air() {
            self.blocks.remove(&pos);
        } else {
            self.blocks.insert(pos, state);
        }
    }

    #[inline]
    pub fn set_pos(&mut self, pos: BlockPos, state: BlockState) {
        self.set(pos.x, pos.y, pos.z, state);
    }

    #[inline]
    pub fn get(&self, x: i32, y: i32, z: i32) -> BlockState {
        self.blocks
            .get(&BlockPos::new(x, y, z))
            .copied()
            .unwrap_or(BlockState::AIR)
    }

    #[inline]
    pub fn get_pos(&self, pos: BlockPos) -> BlockState {
        self.blocks.get(&pos).copied().unwrap_or(BlockState::AIR)
    }

    #[inline]
    pub fn set_if_air(&mut self, x: i32, y: i32, z: i32, state: BlockState) {
        if self.get(x, y, z).is_air() {
            self.set(x, y, z, state);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill(
        &mut self,
        x0: i32,
        y0: i32,
        z0: i32,
        x1: i32,
        y1: i32,
        z1: i32,
        state: BlockState,
    ) {
        let (ax, bx) = (x0.min(x1), x0.max(x1));
        let (ay, by) = (y0.min(y1), y0.max(y1));
        let (az, bz) = (z0.min(z1), z0.max(z1));
        for x in ax..=bx {
            for y in ay..=by {
                for z in az..=bz {
                    self.set(x, y, z, state);
                }
            }
        }
    }

    pub fn clear_box(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        self.fill(x0, y0, z0, x1, y1, z1, BlockState::AIR);
    }

    /// Places a 2-block MC 1.8.9 Bed (`ID 26`) with proper foot (`meta = dir_bits`) and
    /// head (`meta = dir_bits | 0x08`) facing `facing`.
    pub fn place_bed(&mut self, foot: BlockPos, facing: Direction) -> BlockPos {
        let horiz = match facing {
            Direction::North | Direction::South | Direction::East | Direction::West => facing,
            _ => Direction::South,
        };
        let bits = block::bed_dir_bits(horiz);
        let head = foot.offset(horiz);
        self.set_pos(foot, BlockState::new(block::BED, bits));
        self.set_pos(head, BlockState::new(block::BED, bits | 0x08));
        head
    }

    /// Places a Chest (`54`) or Ender Chest (`130`) with valid facing metadata (`2..=5`) and
    /// ensures the block directly above it is open air so it opens smoothly.
    pub fn place_chest(&mut self, pos: BlockPos, facing: Direction, ender: bool) {
        let id = if ender {
            block::ENDER_CHEST
        } else {
            block::CHEST
        };
        self.set_pos(pos, BlockState::new(id, facing_meta_2_5(facing)));
        self.set(pos.x, pos.y + 1, pos.z, BlockState::AIR);
    }

    /// Places a 1.8.9 Flower Pot (`140:0`) with an authentic `FlowerPot` TileEntity.
    pub fn place_flower_pot(&mut self, pos: BlockPos, item: &str, data: i32) {
        self.set_pos(pos, BlockState::new(block::FLOWER_POT, 0));
        let mut root = NbtCompound::new();
        root.insert("id", "FlowerPot");
        root.insert("x", pos.x);
        root.insert("y", pos.y);
        root.insert("z", pos.z);
        root.insert("Item", item);
        root.insert("Data", data);
        if let Ok(nbt) = a05777mc_nbt::to_bytes("", &root) {
            self.block_entities.insert(
                pos,
                ChunkBlockEntity {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                    id: "FlowerPot".to_string(),
                    nbt,
                },
            );
        }
    }

    /// Places a floor-mounted 1.8.9 Skull (`144:1`) with an authentic `Skull` TileEntity.
    /// `skull_type`: `0 = Skeleton`, `1 = Wither Skeleton`, `2 = Zombie`, `4 = Creeper`.
    pub fn place_floor_skull(&mut self, pos: BlockPos, skull_type: i8, rot_0_15: i8) {
        self.set_pos(pos, BlockState::new(block::SKULL, 1));
        let mut root = NbtCompound::new();
        root.insert("id", "Skull");
        root.insert("x", pos.x);
        root.insert("y", pos.y);
        root.insert("z", pos.z);
        root.insert("SkullType", skull_type);
        root.insert("Rot", rot_0_15.rem_euclid(16));
        if let Ok(nbt) = a05777mc_nbt::to_bytes("", &root) {
            self.block_entities.insert(
                pos,
                ChunkBlockEntity {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                    id: "Skull".to_string(),
                    nbt,
                },
            );
        }
    }

    /// Places a standing Sign (`63`) with an authentic 1.8.9 `Sign` TileEntity.
    pub fn place_standing_sign(&mut self, pos: BlockPos, rot_0_15: u8, lines: [&str; 4]) {
        self.set_pos(pos, BlockState::new(block::STANDING_SIGN, rot_0_15 & 0x0F));
        self.insert_sign_entity(pos, lines);
    }

    /// Places a wall Sign (`68`) facing `facing` (`2..=5`) with an authentic 1.8.9 `Sign` TileEntity.
    pub fn place_wall_sign(&mut self, pos: BlockPos, facing: Direction, lines: [&str; 4]) {
        self.set_pos(pos, BlockState::new(block::WALL_SIGN, facing_meta_2_5(facing)));
        self.insert_sign_entity(pos, lines);
    }

    fn insert_sign_entity(&mut self, pos: BlockPos, lines: [&str; 4]) {
        let mut root = NbtCompound::new();
        root.insert("id", "Sign");
        root.insert("x", pos.x);
        root.insert("y", pos.y);
        root.insert("z", pos.z);
        for (idx, line) in lines.iter().enumerate() {
            let escaped = line.replace('\\', "\\\\").replace('"', "\\\"");
            root.insert(format!("Text{}", idx + 1), format!("\"{escaped}\""));
        }
        if let Ok(nbt) = a05777mc_nbt::to_bytes("", &root) {
            self.block_entities.insert(
                pos,
                ChunkBlockEntity {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                    id: "Sign".to_string(),
                    nbt,
                },
            );
        }
    }

    /// Places a standing Banner (`176`) with an authentic 1.8.9 `Banner` TileEntity.
    /// `wool_meta` is standard 1.8.9 wool metadata (`0..=15`) and is automatically inverted to
    /// 1.8.9 banner dye color (`15 - wool_meta`).
    pub fn place_standing_banner(
        &mut self,
        pos: BlockPos,
        rot_0_15: u8,
        wool_meta: u8,
        patterns: &[(&str, u8)],
    ) {
        self.set_pos(pos, BlockState::new(block::STANDING_BANNER, rot_0_15 & 0x0F));
        let mut root = NbtCompound::new();
        root.insert("id", "Banner");
        root.insert("x", pos.x);
        root.insert("y", pos.y);
        root.insert("z", pos.z);
        root.insert("Base", i32::from(15u8.saturating_sub(wool_meta & 0x0F)));
        let pat_list: Vec<NbtTag> = patterns
            .iter()
            .map(|(code, p_wool)| {
                let mut c = NbtCompound::new();
                c.insert("Pattern", *code);
                c.insert("Color", i32::from(15u8.saturating_sub(p_wool & 0x0F)));
                NbtTag::Compound(c)
            })
            .collect();
        root.insert("Patterns", NbtTag::List(pat_list));
        if let Ok(nbt) = a05777mc_nbt::to_bytes("", &root) {
            self.block_entities.insert(
                pos,
                ChunkBlockEntity {
                    x: pos.x,
                    y: pos.y,
                    z: pos.z,
                    id: "Banner".to_string(),
                    nbt,
                },
            );
        }
    }

    /// Places decorative lava completely sealed beneath stained glass and walled by solid
    /// `casing` blocks below and on any exposed side, guaranteeing zero burn hazard.
    pub fn place_sealed_lava(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        glass_meta: u8,
        casing: BlockState,
    ) {
        self.set(x, y, z, BlockState::new(block::LAVA, 0));
        self.set(x, y + 1, z, BlockState::new(block::STAINED_GLASS, glass_meta));
        if !block::is_solid(self.get(x, y - 1, z).block_id()) {
            self.set(x, y - 1, z, casing);
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            let nb = self.get(x + dx, y, z + dz).block_id();
            if nb != block::LAVA && !block::is_solid(nb) {
                self.set(x + dx, y, z + dz, casing);
            }
        }
    }

    /// Places a safe 1-block-deep decorative water block resting directly on a solid floor block.
    pub fn place_safe_water(&mut self, x: i32, y: i32, z: i32, floor_mat: BlockState) {
        self.set(x, y - 1, z, floor_mat);
        self.set(x, y, z, BlockState::new(block::WATER, 0));
    }

    /// Returns `(min_y, max_y)` across all non-air blocks currently in the canvas.
    pub fn y_bounds(&self) -> (i32, i32) {
        let mut min_y = 255;
        let mut max_y = 0;
        for pos in self.blocks.keys() {
            if pos.y < min_y {
                min_y = pos.y;
            }
            if pos.y > max_y {
                max_y = pos.y;
            }
        }
        (min_y, max_y)
    }

    /// Returns `(min_x, max_x, min_z, max_z)` across all non-air blocks currently in the canvas.
    pub fn xz_bounds(&self) -> (i32, i32, i32, i32) {
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        let mut min_z = i32::MAX;
        let mut max_z = i32::MIN;
        for pos in self.blocks.keys() {
            min_x = min_x.min(pos.x);
            max_x = max_x.max(pos.x);
            min_z = min_z.min(pos.z);
            max_z = max_z.max(pos.z);
        }
        (min_x, max_x, min_z, max_z)
    }

    /// Returns the set of unique non-air 1.8.9 block IDs in the canvas.
    pub fn unique_block_ids(&self) -> HashSet<u16> {
        self.blocks
            .values()
            .map(|s| s.block_id())
            .filter(|&id| id != block::AIR)
            .collect()
    }

    /// Writes all blocks, block entities, and themed biomes into `world`, then runs full lighting.
    pub fn flush_to_world(&self, world: &World) {
        let edits: Vec<(BlockPos, BlockState)> =
            self.blocks.iter().map(|(&p, &s)| (p, s)).collect();
        let bes: Vec<(BlockPos, Option<ChunkBlockEntity>)> = self
            .block_entities
            .iter()
            .map(|(&p, be)| (p, Some(be.clone())))
            .collect();
        world.set_blocks_and_entities_batch(&edits, &bes);
        world.fill_biome(self.biome_id);
        world.recalculate_all_lighting();
    }
}

/// Local horizontal direction relative to a [`LocalFrame`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LocalDir {
    Forward,
    Back,
    Right,
    Left,
}

/// Local orientation axis for logs, hay bales, and quartz pillars.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LocalAxis {
    Y,
    Forward,
    Side,
}

/// Exact right-handed 90°-rotatable local coordinate frame for symmetrical bases and structures.
///
/// Maps local `(forward, dy, side)` -> world `(ox + fx*f + sx*s, oy + dy, oz + fz*f + sz*s)`
/// where `(sx, sz) = (-fz, fx)` points strictly to the right when facing `forward`.
#[derive(Copy, Clone, Debug)]
pub struct LocalFrame {
    pub ox: i32,
    pub oy: i32,
    pub oz: i32,
    pub forward: Direction,
    pub fx: i32,
    pub fz: i32,
    pub sx: i32,
    pub sz: i32,
}

impl LocalFrame {
    pub const fn new(ox: i32, oy: i32, oz: i32, forward: Direction) -> Self {
        let (fx, fz) = match forward {
            Direction::North => (0, -1),
            Direction::South => (0, 1),
            Direction::East => (1, 0),
            Direction::West => (-1, 0),
            _ => (0, 1),
        };
        Self {
            ox,
            oy,
            oz,
            forward,
            fx,
            fz,
            sx: -fz,
            sz: fx,
        }
    }

    #[inline]
    pub const fn pos(&self, f: i32, dy: i32, s: i32) -> BlockPos {
        BlockPos::new(
            self.ox + self.fx * f + self.sx * s,
            self.oy + dy,
            self.oz + self.fz * f + self.sz * s,
        )
    }

    /// World floating-point block-center coordinate `(x + 0.5, y, z + 0.5)` for entities/spawns.
    #[inline]
    pub fn entity_pos(&self, f: i32, dy: i32, s: i32) -> (f64, f64, f64) {
        let p = self.pos(f, dy, s);
        (f64::from(p.x) + 0.5, f64::from(p.y), f64::from(p.z) + 0.5)
    }

    /// Converts a [`LocalDir`] into the exact rotated world [`Direction`].
    pub const fn world_dir(&self, local: LocalDir) -> Direction {
        let (dx, dz) = match local {
            LocalDir::Forward => (self.fx, self.fz),
            LocalDir::Back => (-self.fx, -self.fz),
            LocalDir::Right => (self.sx, self.sz),
            LocalDir::Left => (-self.sx, -self.sz),
        };
        dir_from_xz(dx, dz)
    }

    /// Returns the world Minecraft yaw (`0=South, 90=West, 180=North, -90=East`) facing `local`.
    pub fn yaw_dir(&self, local: LocalDir) -> f32 {
        let d = self.world_dir(local);
        let (dx, _, dz) = d.offset();
        yaw_towards(0.0, 0.0, f64::from(dx), f64::from(dz))
    }

    /// Computes exact Minecraft yaw looking from local `(f1, s1)` toward `(f2, s2)`.
    pub fn yaw_between(&self, f1: i32, s1: i32, f2: i32, s2: i32) -> f32 {
        let (x1, _, z1) = self.entity_pos(f1, 0, s1);
        let (x2, _, z2) = self.entity_pos(f2, 0, s2);
        yaw_towards(x1, z1, x2, z2)
    }

    #[inline]
    pub fn set(&self, canvas: &mut MapCanvas, f: i32, dy: i32, s: i32, state: BlockState) {
        canvas.set_pos(self.pos(f, dy, s), state);
    }

    #[inline]
    pub fn get(&self, canvas: &MapCanvas, f: i32, dy: i32, s: i32) -> BlockState {
        canvas.get_pos(self.pos(f, dy, s))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill(
        &self,
        canvas: &mut MapCanvas,
        f0: i32,
        dy0: i32,
        s0: i32,
        f1: i32,
        dy1: i32,
        s1: i32,
        state: BlockState,
    ) {
        let (af, bf) = (f0.min(f1), f0.max(f1));
        let (ay, by) = (dy0.min(dy1), dy0.max(dy1));
        let (as_, bs) = (s0.min(s1), s0.max(s1));
        for f in af..=bf {
            for dy in ay..=by {
                for s in as_..=bs {
                    self.set(canvas, f, dy, s, state);
                }
            }
        }
    }

    /// Places a 1.8.9 stair block oriented so its high back faces `ascend_dir`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_stair(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        stair_block_id: u16,
        ascend_dir: LocalDir,
        upside_down: bool,
    ) {
        let meta = stair_meta(self.world_dir(ascend_dir), upside_down);
        self.set(canvas, f, dy, s, BlockState::new(stair_block_id, meta));
    }

    /// Places a 1.8.9 `LOG` (`17`) or `LOG2` (`162`) oriented along `axis`.
    #[allow(clippy::too_many_arguments)]
    pub fn set_log(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        log_block_id: u16,
        species_bits: u8,
        axis: LocalAxis,
    ) {
        let axis_bits = self.log_axis_bits(axis);
        self.set(
            canvas,
            f,
            dy,
            s,
            BlockState::new(log_block_id, (species_bits & 0x03) | axis_bits),
        );
    }

    /// Places a 1.8.9 Quartz Pillar (`155:2/3/4`) oriented along `axis`.
    pub fn set_quartz_pillar(&self, canvas: &mut MapCanvas, f: i32, dy: i32, s: i32, axis: LocalAxis) {
        let meta = match axis {
            LocalAxis::Y => 2,
            LocalAxis::Forward => {
                if self.fx != 0 {
                    3
                } else {
                    4
                }
            }
            LocalAxis::Side => {
                if self.fx != 0 {
                    4
                } else {
                    3
                }
            }
        };
        self.set(canvas, f, dy, s, BlockState::new(block::QUARTZ_BLOCK, meta));
    }

    /// Places a 1.8.9 Hay Block (`170`) oriented along `axis`.
    pub fn set_hay(&self, canvas: &mut MapCanvas, f: i32, dy: i32, s: i32, axis: LocalAxis) {
        let meta = self.log_axis_bits(axis);
        self.set(canvas, f, dy, s, BlockState::new(block::HAY_BLOCK, meta));
    }

    /// Places a block whose facing metadata is `2=N, 3=S, 4=W, 5=E` (chests, furnaces, ladders).
    pub fn set_facing_2_5(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        block_id: u16,
        facing: LocalDir,
    ) {
        let meta = facing_meta_2_5(self.world_dir(facing));
        self.set(canvas, f, dy, s, BlockState::new(block_id, meta));
    }

    pub fn place_chest(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        facing: LocalDir,
        ender: bool,
    ) {
        canvas.place_chest(self.pos(f, dy, s), self.world_dir(facing), ender);
    }

    pub fn place_bed(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        facing: LocalDir,
    ) -> (BlockPos, BlockPos) {
        let foot = self.pos(f, dy, s);
        let head = canvas.place_bed(foot, self.world_dir(facing));
        (foot, head)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn place_banner(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        facing: LocalDir,
        wool_meta: u8,
        patterns: &[(&str, u8)],
    ) {
        let rot = rot_0_15_for_dir(self.world_dir(facing));
        canvas.place_standing_banner(self.pos(f, dy, s), rot, wool_meta, patterns);
    }

    pub fn place_wall_sign(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        facing: LocalDir,
        lines: [&str; 4],
    ) {
        canvas.place_wall_sign(self.pos(f, dy, s), self.world_dir(facing), lines);
    }

    pub fn place_standing_sign(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        facing: LocalDir,
        lines: [&str; 4],
    ) {
        let rot = rot_0_15_for_dir(self.world_dir(facing));
        canvas.place_standing_sign(self.pos(f, dy, s), rot, lines);
    }

    pub fn place_flower_pot(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        item: &str,
        data: i32,
    ) {
        canvas.place_flower_pot(self.pos(f, dy, s), item, data);
    }

    pub fn place_floor_skull(
        &self,
        canvas: &mut MapCanvas,
        f: i32,
        dy: i32,
        s: i32,
        skull_type: i8,
        facing: LocalDir,
    ) {
        let rot = rot_0_15_for_dir(self.world_dir(facing)) as i8;
        canvas.place_floor_skull(self.pos(f, dy, s), skull_type, rot);
    }

    const fn log_axis_bits(&self, axis: LocalAxis) -> u8 {
        match axis {
            LocalAxis::Y => 0,
            LocalAxis::Forward => {
                if self.fx != 0 {
                    4
                } else {
                    8
                }
            }
            LocalAxis::Side => {
                if self.fx != 0 {
                    8
                } else {
                    4
                }
            }
        }
    }
}

/// Converts a cardinal `(dx, dz)` unit offset to a [`Direction`].
#[inline]
pub const fn dir_from_xz(dx: i32, dz: i32) -> Direction {
    match (dx, dz) {
        (1, 0) => Direction::East,
        (-1, 0) => Direction::West,
        (0, 1) => Direction::South,
        (0, -1) => Direction::North,
        _ => Direction::South,
    }
}

/// Exact MC 1.8.9 stair metadata (`0=East, 1=West, 2=South, 3=North`, `+4` upside-down).
#[inline]
pub const fn stair_meta(ascend_toward: Direction, upside_down: bool) -> u8 {
    let base = match ascend_toward {
        Direction::East => 0,
        Direction::West => 1,
        Direction::South => 2,
        Direction::North => 3,
        _ => 0,
    };
    if upside_down {
        base | 4
    } else {
        base
    }
}

/// Exact MC 1.8.9 facing metadata (`2=North, 3=South, 4=West, 5=East`) for chests/furnaces/signs.
#[inline]
pub const fn facing_meta_2_5(facing: Direction) -> u8 {
    match facing {
        Direction::North => 2,
        Direction::South => 3,
        Direction::West => 4,
        Direction::East => 5,
        _ => 2,
    }
}

/// Exact MC 1.8.9 16-way rotation (`0=South, 4=West, 8=North, 12=East`) for signs/banners/skulls.
#[inline]
pub const fn rot_0_15_for_dir(facing: Direction) -> u8 {
    match facing {
        Direction::South => 0,
        Direction::West => 4,
        Direction::North => 8,
        Direction::East => 12,
        _ => 0,
    }
}

/// Computes exact Minecraft yaw (in degrees, rounded to 0.1°) looking from `(x1, z1)` to `(x2, z2)`.
pub fn yaw_towards(x1: f64, z1: f64, x2: f64, z2: f64) -> f32 {
    let dx = x2 - x1;
    let dz = z2 - z1;
    if dx.abs() < 1e-9 && dz.abs() < 1e-9 {
        return 0.0;
    }
    let mut deg = (-dx).atan2(dz).to_degrees();
    deg = (deg * 10.0).round() / 10.0;
    if deg == -0.0 {
        deg = 0.0;
    }
    if (deg + 180.0).abs() < 0.05 {
        deg = 180.0;
    }
    deg as f32
}

/// Fast deterministic integer hash for organic rock textures & stalactite variation.
#[inline]
pub fn coord_hash(x: i32, y: i32, z: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(374_761_393)
        ^ (y as u32).wrapping_mul(668_265_263)
        ^ (z as u32).wrapping_mul(2_147_483_647)
        ^ seed.wrapping_mul(1_597_334_677);
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^ (h >> 16)
}

/// Smooth deterministic organic height modulation in `[-1.0, 1.0]`.
#[inline]
pub fn organic_noise(x: i32, z: i32, seed: u32) -> f64 {
    let s = f64::from(seed) * 0.137;
    let fx = f64::from(x);
    let fz = f64::from(z);
    let w1 = (fx * 0.27 + fz * 0.19 + s).sin();
    let w2 = (fx * 0.17 - fz * 0.31 + s * 1.7).cos();
    let w3 = ((fx + fz) * 0.43 + s * 0.5).sin() * 0.45;
    (w1 * 0.45 + w2 * 0.35 + w3 * 0.20).clamp(-1.0, 1.0)
}

/// Stratified material palette for sculpting organic 3D floating-island undersides.
#[derive(Copy, Clone, Debug)]
pub struct StrataPalette {
    pub sub_surface: BlockState,
    pub deep_primary: BlockState,
    pub deep_secondary: BlockState,
    pub accent: BlockState,
    pub tip: Option<BlockState>,
}

/// Sculpts an organic elliptical floating island centered at `(cx, deck_y, cz)` with radii `(rx, rz)`
/// and a tapered jagged 3D rock underside descending up to `max_depth` blocks beneath `deck_y`.
/// `floor_fn(dx, dz, norm_r)` supplies the top deck surface block at `y = deck_y`.
#[allow(clippy::too_many_arguments)]
pub fn sculpt_round_island<F>(
    canvas: &mut MapCanvas,
    cx: i32,
    deck_y: i32,
    cz: i32,
    rx: f64,
    rz: f64,
    max_depth: i32,
    seed: u32,
    strata: StrataPalette,
    mut floor_fn: F,
) where
    F: FnMut(i32, i32, f64) -> BlockState,
{
    let ix_max = rx.ceil() as i32;
    let iz_max = rz.ceil() as i32;
    for dx in -ix_max..=ix_max {
        for dz in -iz_max..=iz_max {
            let nx = f64::from(dx) / rx;
            let nz = f64::from(dz) / rz;
            let norm_r = (nx * nx + nz * nz).sqrt();
            if norm_r > 1.02 {
                continue;
            }
            let wx = cx + dx;
            let wz = cz + dz;
            let top = floor_fn(dx, dz, norm_r);
            canvas.set(wx, deck_y, wz, top);

            // Tapered cone + organic stalactite ridges beneath deck
            let radial = (1.0 - norm_r.min(1.0)).powf(0.72);
            let n = organic_noise(dx, dz, seed);
            let spike = if coord_hash(dx, 0, dz, seed ^ 0x5A5A).is_multiple_of(13) && norm_r < 0.72 {
                2.5
            } else {
                0.0
            };
            let depth = ((radial * f64::from(max_depth)) + n * 2.1 + spike)
                .round()
                .clamp(2.0, f64::from(max_depth + 2)) as i32;

            for dy in 1..depth {
                let y = deck_y - dy;
                let h = coord_hash(dx, y, dz, seed);
                let mat = if dy == depth - 1 {
                    strata.tip.unwrap_or(strata.deep_secondary)
                } else if dy <= 2 {
                    strata.sub_surface
                } else if h.is_multiple_of(9) {
                    strata.accent
                } else if h.is_multiple_of(3) {
                    strata.deep_secondary
                } else {
                    strata.deep_primary
                };
                canvas.set(wx, y, wz, mat);
            }
        }
    }
}

/// Sculpts a rotated chamfered-rectangle floating island in `frame` spanning `f_min..=f_max`,
/// `s_min..=s_max` with chamfer `corner_cut` and organic tapered underside descending `max_depth`.
#[allow(clippy::too_many_arguments)]
pub fn sculpt_rect_island<F>(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    f_min: i32,
    f_max: i32,
    s_min: i32,
    s_max: i32,
    corner_cut: i32,
    max_depth: i32,
    seed: u32,
    strata: StrataPalette,
    mut floor_fn: F,
) where
    F: FnMut(i32, i32) -> BlockState,
{
    let f_mid = f64::from(f_min + f_max) * 0.5;
    let s_mid = f64::from(s_min + s_max) * 0.5;
    let f_half = (f64::from(f_max - f_min) * 0.5).max(1.0);
    let s_half = (f64::from(s_max - s_min) * 0.5).max(1.0);

    for f in f_min..=f_max {
        for s in s_min..=s_max {
            let df_edge = (f - f_min).min(f_max - f);
            let ds_edge = (s - s_min).min(s_max - s);
            if df_edge + ds_edge < corner_cut {
                continue;
            }
            let top = floor_fn(f, s);
            frame.set(canvas, f, 0, s, top);

            let nf = ((f64::from(f) - f_mid) / f_half).abs();
            let ns = ((f64::from(s) - s_mid) / s_half).abs();
            let norm = (nf * nf * 0.55 + ns * ns * 0.55).sqrt().min(1.0);
            let edge_t = ((df_edge.min(ds_edge) as f64) / 4.0).clamp(0.0, 1.0);
            let radial = (1.0 - norm).powf(0.65) * 0.72 + edge_t * 0.28;
            let n = organic_noise(f, s, seed);
            let spike = if coord_hash(f, 0, s, seed ^ 0xA5A5).is_multiple_of(15) && norm < 0.75 {
                2.5
            } else {
                0.0
            };
            let depth = ((radial * f64::from(max_depth)) + n * 1.8 + spike)
                .round()
                .clamp(2.0, f64::from(max_depth + 2)) as i32;

            for dy in 1..depth {
                let h = coord_hash(f, -dy, s, seed);
                let mat = if dy == depth - 1 {
                    strata.tip.unwrap_or(strata.deep_secondary)
                } else if dy <= 2 {
                    strata.sub_surface
                } else if h.is_multiple_of(9) {
                    strata.accent
                } else if h.is_multiple_of(3) {
                    strata.deep_secondary
                } else {
                    strata.deep_primary
                };
                frame.set(canvas, f, -dy, s, mat);
            }
        }
    }
}

/// Sculpts a custom-shaped rotated floating island in `frame` using a boolean footprint mask
/// `in_shape(f, s)` so every themed map has a genuinely unique 2D island silhouette and tapered 3D underside.
#[allow(clippy::too_many_arguments)]
pub fn sculpt_framed_island<S, F>(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    f_min: i32,
    f_max: i32,
    s_min: i32,
    s_max: i32,
    max_depth: i32,
    seed: u32,
    strata: StrataPalette,
    mut in_shape: S,
    mut floor_fn: F,
) where
    S: FnMut(i32, i32) -> bool,
    F: FnMut(i32, i32) -> BlockState,
{
    let fw = (f_max - f_min + 1).max(1) as usize;
    let sw = (s_max - s_min + 1).max(1) as usize;
    let mut mask = vec![false; fw * sw];
    for f in f_min..=f_max {
        for s in s_min..=s_max {
            let fi = (f - f_min) as usize;
            let si = (s - s_min) as usize;
            mask[fi * sw + si] = in_shape(f, s);
        }
    }

    let f_mid = f64::from(f_min + f_max) * 0.5;
    let s_mid = f64::from(s_min + s_max) * 0.5;
    let f_half = (f64::from(f_max - f_min) * 0.5).max(1.0);
    let s_half = (f64::from(s_max - s_min) * 0.5).max(1.0);

    for f in f_min..=f_max {
        for s in s_min..=s_max {
            let fi = (f - f_min) as usize;
            let si = (s - s_min) as usize;
            if !mask[fi * sw + si] {
                continue;
            }
            let top = floor_fn(f, s);
            frame.set(canvas, f, 0, s, top);

            // Compute distance to nearest outside tile for crisp tapered undersides
            let mut min_edge = 4i32;
            for df in -3i32..=3 {
                for ds in -3i32..=3 {
                    let nf_i = f + df;
                    let ns_i = s + ds;
                    let inside = nf_i >= f_min
                        && nf_i <= f_max
                        && ns_i >= s_min
                        && ns_i <= s_max
                        && mask[(nf_i - f_min) as usize * sw + (ns_i - s_min) as usize];
                    if !inside {
                        min_edge = min_edge.min(df.abs() + ds.abs());
                    }
                }
            }

            let nf = ((f64::from(f) - f_mid) / f_half).abs();
            let ns = ((f64::from(s) - s_mid) / s_half).abs();
            let norm = (nf * nf * 0.52 + ns * ns * 0.52).sqrt().min(1.0);
            let edge_t = (f64::from(min_edge) / 4.0).clamp(0.0, 1.0);
            let radial = (1.0 - norm).powf(0.65) * 0.65 + edge_t * 0.35;
            let n = organic_noise(f, s, seed);
            let spike = if coord_hash(f, 0, s, seed ^ 0xA5A5).is_multiple_of(15) && norm < 0.72 {
                2.5
            } else {
                0.0
            };
            let depth = ((radial * f64::from(max_depth)) + n * 1.7 + spike)
                .round()
                .clamp(2.0, f64::from(max_depth + 2)) as i32;

            for dy in 1..depth {
                let h = coord_hash(f, -dy, s, seed);
                let mat = if dy == depth - 1 {
                    strata.tip.unwrap_or(strata.deep_secondary)
                } else if dy <= 2 {
                    strata.sub_surface
                } else if h.is_multiple_of(9) {
                    strata.accent
                } else if h.is_multiple_of(3) {
                    strata.deep_secondary
                } else {
                    strata.deep_primary
                };
                frame.set(canvas, f, -dy, s, mat);
            }
        }
    }
}

/// Ensures a column at `(x, deck_y, z)` has a solid non-liquid deck plinth and tapered rock underside.
pub fn ensure_column_foundation(
    canvas: &mut MapCanvas,
    x: i32,
    deck_y: i32,
    z: i32,
    plinth_mat: BlockState,
    strata: StrataPalette,
    depth: i32,
) {
    let cur = canvas.get(x, deck_y, z).block_id();
    if !is_full_standable_solid(cur) {
        canvas.set(x, deck_y, z, plinth_mat);
    }
    for dy in 1..=depth.max(2) {
        if !block::is_solid(canvas.get(x, deck_y - dy, z).block_id()) {
            let mat = if dy == 1 {
                strata.sub_surface
            } else if dy == depth {
                strata.tip.unwrap_or(strata.deep_secondary)
            } else {
                strata.deep_primary
            };
            canvas.set(x, deck_y - dy, z, mat);
        }
    }
}

/// Returns `true` if `block_id` at `deck_y + 1` represents a grounded architectural structure that
/// MUST rest on a solid non-liquid `deck_y` block with rock underside (excludes foliage/decor overhangs).
pub const fn requires_solid_deck_foundation(block_id: u16) -> bool {
    if block_id == block::AIR {
        return false;
    }
    !matches!(
        block_id,
        block::LEAVES
            | block::LEAVES2
            | block::VINE
            | block::SNOW_LAYER
            | block::WATER
            | block::FLOWING_WATER
            | block::LAVA
            | block::FLOWING_LAVA
    )
}

/// Guarantees that EVERY grounded architectural block placed at `dy = 1` inside `frame`'s
/// `(f_min..=f_max, s_min..=s_max)` rests on a real solid `dy = 0` deck plinth + tapered underside!
#[allow(clippy::too_many_arguments)]
pub fn support_base_foundations(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    f_min: i32,
    f_max: i32,
    s_min: i32,
    s_max: i32,
    plinth_mat: BlockState,
    strata: StrataPalette,
) {
    for f in f_min..=f_max {
        for s in s_min..=s_max {
            let above = frame.get(canvas, f, 1, s).block_id();
            if requires_solid_deck_foundation(above) {
                let p = frame.pos(f, 0, s);
                ensure_column_foundation(canvas, p.x, p.y, p.z, plinth_mat, strata, 3);
            }
        }
    }
}

/// Builds a classic pitched gable roof inside `frame` with properly oriented 1.8.9 stairs.
/// If `ridge_along_side` is true, the slopes face `Forward` and `Back` and the ridge runs along `s`.
/// Otherwise, the slopes face `Left` and `Right` and the ridge runs along `f`.
#[allow(clippy::too_many_arguments)]
pub fn build_pitched_roof(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    f0: i32,
    f1: i32,
    s0: i32,
    s1: i32,
    base_dy: i32,
    stair_id: u16,
    gable_mat: BlockState,
    ridge_mat: BlockState,
    ridge_along_side: bool,
) {
    if ridge_along_side {
        let span = (f1 - f0).max(0);
        let steps = span / 2;
        for step in 0..=steps {
            let dy = base_dy + step;
            let f_lo = f0 + step;
            let f_hi = f1 - step;
            for s in s0..=s1 {
                if f_lo == f_hi {
                    frame.set(canvas, f_lo, dy, s, ridge_mat);
                } else {
                    frame.set_stair(canvas, f_lo, dy, s, stair_id, LocalDir::Forward, false);
                    frame.set_stair(canvas, f_hi, dy, s, stair_id, LocalDir::Back, false);
                    if s == s0 || s == s1 {
                        for fm in (f_lo + 1)..f_hi {
                            frame.set(canvas, fm, dy, s, gable_mat);
                        }
                    }
                }
            }
        }
        if span % 2 == 1 {
            let dy = base_dy + steps + 1;
            for s in s0..=s1 {
                frame.set(canvas, f0 + steps, dy, s, ridge_mat);
                frame.set(canvas, f1 - steps, dy, s, ridge_mat);
            }
        }
    } else {
        let span = (s1 - s0).max(0);
        let steps = span / 2;
        for step in 0..=steps {
            let dy = base_dy + step;
            let s_lo = s0 + step;
            let s_hi = s1 - step;
            for f in f0..=f1 {
                if s_lo == s_hi {
                    frame.set(canvas, f, dy, s_lo, ridge_mat);
                } else {
                    frame.set_stair(canvas, f, dy, s_lo, stair_id, LocalDir::Right, false);
                    frame.set_stair(canvas, f, dy, s_hi, stair_id, LocalDir::Left, false);
                    if f == f0 || f == f1 {
                        for sm in (s_lo + 1)..s_hi {
                            frame.set(canvas, f, dy, sm, gable_mat);
                        }
                    }
                }
            }
        }
        if span % 2 == 1 {
            let dy = base_dy + steps + 1;
            for f in f0..=f1 {
                frame.set(canvas, f, dy, s0 + steps, ridge_mat);
                frame.set(canvas, f, dy, s1 - steps, ridge_mat);
            }
        }
    }
}

/// Builds an upturned East Asian curved pagoda roof centered at `(cx, base_y, cz)`.
#[allow(clippy::too_many_arguments)]
pub fn build_pagoda_roof(
    canvas: &mut MapCanvas,
    cx: i32,
    base_y: i32,
    cz: i32,
    half_r: i32,
    stair_id: u16,
    roof_mat: BlockState,
    eave_slab: BlockState,
    corner_tip: BlockState,
) {
    // Lower wide eave rim with upturned corners
    for dx in -half_r..=half_r {
        for dz in -half_r..=half_r {
            let ax = dx.abs();
            let az = dz.abs();
            let on_outer = ax == half_r || az == half_r;
            let is_corner = ax >= half_r - 1 && az >= half_r - 1;
            if is_corner && ax == half_r && az == half_r {
                canvas.set(cx + dx, base_y + 1, cz + dz, corner_tip);
                canvas.set(cx + dx, base_y, cz + dz, roof_mat);
            } else if on_outer {
                let st = if ax == half_r && az < half_r {
                    BlockState::new(
                        stair_id,
                        stair_meta(if dx > 0 { Direction::West } else { Direction::East }, false),
                    )
                } else if az == half_r && ax < half_r {
                    BlockState::new(
                        stair_id,
                        stair_meta(
                            if dz > 0 {
                                Direction::North
                            } else {
                                Direction::South
                            },
                            false,
                        ),
                    )
                } else {
                    eave_slab
                };
                canvas.set(cx + dx, base_y, cz + dz, st);
            }
        }
    }
    // Stepped upper tiers
    let mut r = half_r - 1;
    let mut y = base_y + 1;
    while r >= 1 {
        for dx in -r..=r {
            for dz in -r..=r {
                let ax = dx.abs();
                let az = dz.abs();
                if ax == r || az == r {
                    let mat = if ax == r && az == r {
                        eave_slab
                    } else if ax == r {
                        BlockState::new(
                            stair_id,
                            stair_meta(
                                if dx > 0 { Direction::West } else { Direction::East },
                                false,
                            ),
                        )
                    } else {
                        BlockState::new(
                            stair_id,
                            stair_meta(
                                if dz > 0 {
                                    Direction::North
                                } else {
                                    Direction::South
                                },
                                false,
                            ),
                        )
                    };
                    canvas.set(cx + dx, y, cz + dz, mat);
                } else if r == 1 {
                    canvas.set(cx + dx, y, cz + dz, roof_mat);
                }
            }
        }
        r -= 1;
        y += 1;
    }
    canvas.set(cx, y, cz, corner_tip);
}

/// Builds a ribbed architectural dome centered at `(cx, base_y, cz)` with outer radius `radius`
/// and vertical height `height`.
#[allow(clippy::too_many_arguments)]
pub fn build_dome(
    canvas: &mut MapCanvas,
    cx: i32,
    base_y: i32,
    cz: i32,
    radius: f64,
    height: f64,
    shell_mat: BlockState,
    rib_mat: BlockState,
    crown_mat: BlockState,
) {
    let ir = radius.ceil() as i32;
    let ih = height.ceil() as i32;
    for dy in 0..=ih {
        for dx in -ir..=ir {
            for dz in -ir..=ir {
                let hr = (f64::from(dx * dx + dz * dz)).sqrt() / radius;
                let vr = f64::from(dy) / height;
                let d = (hr * hr + vr * vr).sqrt();
                if (0.86..=1.06).contains(&d) {
                    let is_rib = dx == 0 || dz == 0 || dx.abs() == dz.abs();
                    let mat = if dy >= ih - 1 {
                        crown_mat
                    } else if is_rib {
                        rib_mat
                    } else {
                        shell_mat
                    };
                    canvas.set(cx + dx, base_y + dy, cz + dz, mat);
                }
            }
        }
    }
}

/// Builds a sweeping parabolic arch or flying buttress from radius `start_r` at `base_y`
/// curving inward to `end_r` at `base_y + peak_h` along direction `(ux, uz)`.
#[allow(clippy::too_many_arguments)]
pub fn build_sweeping_buttress(
    canvas: &mut MapCanvas,
    cx: i32,
    base_y: i32,
    cz: i32,
    ux: f64,
    uz: f64,
    start_r: f64,
    end_r: f64,
    peak_h: f64,
    mat: BlockState,
    trim: BlockState,
) {
    let steps = 40;
    for i in 0..=steps {
        let t = f64::from(i) / f64::from(steps);
        let r = start_r + (end_r - start_r) * t;
        // Smooth concave upward arch curve
        let h = peak_h * (1.0 - (1.0 - t).powf(1.8));
        let wx = cx + (ux * r).round() as i32;
        let wz = cz + (uz * r).round() as i32;
        let wy = base_y + h.round() as i32;
        canvas.set(wx, wy, wz, mat);
        canvas.set(wx, wy + 1, wz, trim);
    }
}

/// Builds a framed arch along the `side` axis at local `f` spanning `-half_span..=half_span`.
#[allow(clippy::too_many_arguments)]
pub fn build_frame_arch(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    f: i32,
    base_dy: i32,
    half_span: i32,
    pillar_h: i32,
    pillar_mat: BlockState,
    arch_mat: BlockState,
    stair_id: u16,
) {
    for &s in &[-half_span, half_span] {
        for dy in 0..pillar_h {
            frame.set(canvas, f, base_dy + dy, s, pillar_mat);
        }
    }
    let top_y = base_dy + pillar_h;
    for s in -half_span..=half_span {
        let dist = s.abs();
        let rise = ((half_span - dist) / 2).min(2);
        frame.set(canvas, f, top_y + rise, s, arch_mat);
        if dist == half_span - 1 && half_span >= 2 {
            let dir = if s < 0 { LocalDir::Left } else { LocalDir::Right };
            frame.set_stair(canvas, f, top_y - 1, s, stair_id, dir, true);
        }
    }
}

/// Builds an authentic sculpted desert palm tree with curved jungle trunk and drooping fronds.
pub fn build_palm_tree(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    lean_x: i32,
    lean_z: i32,
) {
    let trunk = BlockState::new(block::LOG, 3); // Jungle log vertical
    let leaves = BlockState::new(block::LEAVES, 7); // Jungle leaves no-decay
    let mut tx = x;
    let mut tz = z;
    for i in 0..height {
        if i == height / 2 || i == height - 1 {
            tx += lean_x.signum();
            tz += lean_z.signum();
        }
        canvas.set(tx, base_y + i, tz, trunk);
    }
    let top = base_y + height;
    canvas.set(tx, top, tz, leaves);
    for (dx, dz) in [
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (-1, 1),
        (1, -1),
        (-1, -1),
    ] {
        let is_diag = dx != 0 && dz != 0;
        let reach = if is_diag { 2 } else { 3 };
        for step in 1..=reach {
            let droop = if step == reach { -1 } else { 0 };
            canvas.set_if_air(tx + dx * step, top + droop, tz + dz * step, leaves);
        }
    }
}

/// Builds a sculpted cherry-blossom tree (dark-oak trunk + pink/magenta wool, clay & glass canopy).
pub fn build_cherry_tree(canvas: &mut MapCanvas, x: i32, base_y: i32, z: i32, height: i32, seed: u32) {
    let trunk = BlockState::new(block::LOG2, 1); // Dark Oak log
    let pink_wool = BlockState::new(block::WOOL, 6);
    let pink_glass = BlockState::new(block::STAINED_GLASS, 6);
    let mag_wool = BlockState::new(block::WOOL, 2);
    let pink_clay = BlockState::new(block::STAINED_HARDENED_CLAY, 6);

    for dy in 0..height {
        canvas.set(x, base_y + dy, z, trunk);
    }
    // Diagonal upper branches
    let branch_y = base_y + height - 2;
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        canvas.set(x + dx, branch_y, z + dz, trunk);
    }
    let crown_y = base_y + height;
    for dy in -1i32..=2 {
        let r: i32 = match dy {
            -1 => 2,
            0 => 3,
            1 => 2,
            _ => 1,
        };
        for dx in -r..=r {
            for dz in -r..=r {
                let d2 = dx * dx + dz * dz;
                if d2 > r * r + 1 {
                    continue;
                }
                let h = coord_hash(x + dx, crown_y + dy, z + dz, seed);
                if dy == -1 && d2 == r * r + 1 && h.is_multiple_of(2) {
                    continue;
                }
                let blossom = match h % 7 {
                    0 | 1 => pink_glass,
                    2 => mag_wool,
                    3 => pink_clay,
                    _ => pink_wool,
                };
                canvas.set_if_air(x + dx, crown_y + dy, z + dz, blossom);
            }
        }
    }
    // Delicate hanging petal drips
    for (dx, dz) in [(2, 1), (-2, -1), (1, -2), (-1, 2)] {
        canvas.set_if_air(x + dx, crown_y - 2, z + dz, pink_glass);
    }
}

/// Builds a Nordic tiered spruce pine tree with optional snow caps (two-pass so zero snow layers
/// ever stack on other snow layers or melt on light-emitting blocks).
pub fn build_pine_tree(canvas: &mut MapCanvas, x: i32, base_y: i32, z: i32, height: i32, snowy: bool) {
    let trunk = BlockState::new(block::LOG, 1); // Spruce log
    let leaves = BlockState::new(block::LEAVES, 5); // Spruce leaves no-decay
    let snow = BlockState::new(block::SNOW_LAYER, 0);

    for dy in 0..height {
        canvas.set(x, base_y + dy, z, trunk);
    }
    // Pass 1: place all leaf rings cleanly
    let mut leaf_coords = Vec::new();
    for dy in 2..=height + 1 {
        let from_top = (height + 1) - dy;
        let r: i32 = if from_top == 0 {
            0
        } else if from_top <= 2 {
            1
        } else if from_top % 2 == 1 {
            2
        } else {
            1
        };
        for dx in -r..=r {
            for dz in -r..=r {
                if dx.abs() + dz.abs() > r + 1 {
                    continue;
                }
                let wx = x + dx;
                let wy = base_y + dy;
                let wz = z + dz;
                canvas.set_if_air(wx, wy, wz, leaves);
                if snowy && (from_top == 0 || dx.abs() == r || dz.abs() == r) {
                    leaf_coords.push((wx, wy, wz));
                }
            }
        }
    }
    // Pass 2: place snow caps ONLY on exposed top leaf blocks with pure air above!
    if snowy {
        for (wx, wy, wz) in leaf_coords {
            let below = canvas.get(wx, wy, wz).block_id();
            if below == block::LEAVES && canvas.get(wx, wy + 1, wz).is_air() {
                canvas.set(wx, wy + 1, wz, snow);
            }
        }
    }
}

/// Builds a lush Mesoamerican jungle tree draped with strictly block-attached 1.8.9 vines
/// (every vine's face bitmask `1=South(+Z), 2=West(-X), 4=North(-Z), 8=East(+X)` points directly
/// into an existing adjacent solid trunk or leaf block — zero floating vines!).
pub fn build_jungle_tree(canvas: &mut MapCanvas, x: i32, base_y: i32, z: i32, height: i32, seed: u32) {
    let trunk = BlockState::new(block::LOG, 3);
    let leaves = BlockState::new(block::LEAVES, 7);
    for dy in 0..height {
        canvas.set(x, base_y + dy, z, trunk);
    }
    let top = base_y + height;
    for dy in -1i32..=1 {
        let r: i32 = if dy == 0 { 3 } else { 2 };
        for dx in -r..=r {
            for dz in -r..=r {
                if dx * dx + dz * dz <= r * r + 1 {
                    canvas.set_if_air(x + dx, top + dy, z + dz, leaves);
                }
            }
        }
    }
    // Trunk-clinging vines (every vine block directly touches the solid trunk on its bitmask face!)
    // bitmask: 1=South(+Z), 2=West(-X), 4=North(-Z), 8=East(+X)
    for &(dx, dz, vmeta) in &[(1, 0, 2u8), (-1, 0, 8u8), (0, 1, 4u8), (0, -1, 1u8)] {
        let start_dy = 1 + (coord_hash(x + dx, base_y, z + dz, seed) % 2) as i32;
        for dy in start_dy..(height - 1) {
            if canvas.get(x, base_y + dy, z).block_id() == block::LOG {
                canvas.set_if_air(x + dx, base_y + dy, z + dz, BlockState::new(block::VINE, vmeta));
            }
        }
    }
    // Canopy-edge vines clinging directly to the outer faces of `top` and `top - 1` leaves!
    for &(dx, dz, sdx, sdz, vmeta) in &[
        (3, 0, 2, 0, 2u8),
        (-3, 0, -2, 0, 8u8),
        (0, 3, 0, 2, 4u8),
        (0, -3, 0, -2, 1u8),
        (4, 0, 3, 0, 2u8),
        (-4, 0, -3, 0, 8u8),
        (0, 4, 0, 3, 4u8),
        (0, -4, 0, -3, 1u8),
    ] {
        for vy in [top - 1, top] {
            let support = canvas.get(x + sdx, vy, z + sdz).block_id();
            if support == block::LEAVES {
                canvas.set_if_air(x + dx, vy, z + dz, BlockState::new(block::VINE, vmeta));
            }
        }
    }
}

/// Builds a sculpted oak or birch tree (`species`: `0 = Oak`, `2 = Birch`).
pub fn build_leafy_tree(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    height: i32,
    species: u8,
    seed: u32,
) {
    let trunk = BlockState::new(block::LOG, species & 0x03);
    let leaves = BlockState::new(block::LEAVES, (species & 0x03) | 4);
    for dy in 0..height {
        canvas.set(x, base_y + dy, z, trunk);
    }
    let top = base_y + height;
    for dy in -1i32..=1 {
        let r: i32 = if dy <= 0 { 2 } else { 1 };
        for dx in -r..=r {
            for dz in -r..=r {
                let h = coord_hash(x + dx, top + dy, z + dz, seed);
                if dx.abs() == r && dz.abs() == r && (dy == 1 || h.is_multiple_of(2)) {
                    continue;
                }
                canvas.set_if_air(x + dx, top + dy, z + dz, leaves);
            }
        }
    }
}

/// Builds a classic vermilion Torii Gate inside `frame` at local `f`.
pub fn build_torii_gate(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    f: i32,
    base_dy: i32,
    half_span: i32,
    height: i32,
) {
    let vermilion = BlockState::new(block::STAINED_HARDENED_CLAY, 14);
    let base_stone = BlockState::new(block::STONE_BRICK, 0);
    let dark_cap = BlockState::new(block::STAINED_HARDENED_CLAY, 15);
    let dark_slab = BlockState::new(block::WOODEN_SLAB, 5); // Dark oak slab

    for &s in &[-half_span, half_span] {
        frame.set(canvas, f, base_dy, s, base_stone);
        for dy in 1..height {
            frame.set(canvas, f, base_dy + dy, s, vermilion);
        }
    }
    // Lower tie beam (nuki)
    for s in -(half_span + 1)..=(half_span + 1) {
        frame.set(canvas, f, base_dy + height - 2, s, vermilion);
    }
    // Center strut (gakuzuka)
    frame.set(canvas, f, base_dy + height - 1, 0, dark_cap);
    // Upper curved lintel (kasagi) with upturned wing tips
    for s in -(half_span + 2)..=(half_span + 2) {
        let upturn = if s.abs() == half_span + 2 { 1 } else { 0 };
        frame.set(canvas, f, base_dy + height + upturn, s, dark_cap);
        if s.abs() <= half_span + 1 {
            frame.set(canvas, f, base_dy + height - 1, s, vermilion);
        }
        if s.abs() == half_span + 2 {
            frame.set(canvas, f, base_dy + height + 1, s, dark_slab);
        }
    }
}

/// Builds a glowing stone lantern post at `(x, base_y, z)`.
pub fn build_stone_lantern(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    post: BlockState,
    light: BlockState,
    cap: BlockState,
) {
    canvas.set(x, base_y, z, post);
    canvas.set(x, base_y + 1, z, post);
    canvas.set(x, base_y + 2, z, light);
    canvas.set(x, base_y + 3, z, cap);
}

/// Builds a dramatic pastoral wooden windmill tower with 4 open walkable ground arches
/// (straddling a central diamond pad cleanly with bright interior ceiling lantern — zero dark cavities!)
/// and 4 angled wool-and-fence sails facing `facing` (`North`/`South`/`East`/`West`).
pub fn build_windmill_tower(
    canvas: &mut MapCanvas,
    cx: i32,
    base_y: i32,
    cz: i32,
    facing: Direction,
) {
    let frame = LocalFrame::new(cx, base_y, cz, facing);
    let cobble = BlockState::new(block::COBBLESTONE, 0);
    let oak_log = BlockState::new(block::LOG, 0);
    let oak_planks = BlockState::new(block::PLANKS, 0);
    let spruce_planks = BlockState::new(block::PLANKS, 1);
    let white_wool = BlockState::new(block::WOOL, 0);
    let fence = BlockState::new(block::FENCE, 0);
    let glass_pane = BlockState::new(block::GLASS_PANE, 0);
    let glow = BlockState::new(block::GLOWSTONE, 0);

    // Lower vaulted stone & oak-timber archway base: dy=0..=4 radius 3 (open 3-wide arches on all 4 sides!)
    for dy in 0i32..=4 {
        for f in -3i32..=3 {
            for s in -3i32..=3 {
                let on_edge = f.abs() == 3 || s.abs() == 3;
                if !on_edge {
                    continue;
                }
                // Wide 3-wide x 3-tall open arches on all 4 sides so players walk right through!
                if dy <= 2 && (f.abs() <= 1 || s.abs() <= 1) {
                    continue;
                }
                let mat = if f.abs() == 3 && s.abs() == 3 {
                    oak_log
                } else if dy == 4 {
                    oak_planks
                } else if dy == 3 && (f == 0 || s == 0) {
                    glow
                } else {
                    cobble
                };
                frame.set(canvas, f, dy, s, mat);
            }
        }
    }
    // Ceiling deck at dy = 4 with warm central glowstone chandelier & bright interior!
    for f in -2i32..=2 {
        for s in -2i32..=2 {
            let mat = if (f == 0 && s == 0) || (f.abs() == 2 && s.abs() == 2) {
                glow
            } else {
                oak_planks
            };
            frame.set(canvas, f, 4, s, mat);
        }
    }
    // Tapered solid-core upper timber shaft (dy = 5..=12, radius 2->1) — solid interior = zero dark cavities!
    for dy in 5i32..=8 {
        for f in -2i32..=2 {
            for s in -2i32..=2 {
                let mat = if f.abs() == 2 && s.abs() == 2 {
                    oak_log
                } else if dy == 6 && (f == 0 || s == 0) && (f.abs() == 2 || s.abs() == 2) {
                    glass_pane
                } else if dy == 6 && f == 0 && s == 0 {
                    glow
                } else {
                    oak_planks
                };
                frame.set(canvas, f, dy, s, mat);
            }
        }
    }
    for dy in 9i32..=12 {
        for f in -1i32..=1 {
            for s in -1i32..=1 {
                let mat = if f.abs() == 1 && s.abs() == 1 {
                    oak_log
                } else if dy == 10 && f == 0 && s == 0 {
                    glow
                } else {
                    oak_planks
                };
                frame.set(canvas, f, dy, s, mat);
            }
        }
    }
    // Conical spruce roof cap (dy = 13..=16)
    for f in -2i32..=2 {
        for s in -2i32..=2 {
            if f.abs() + s.abs() <= 3 {
                frame.set(canvas, f, 13, s, spruce_planks);
            }
        }
    }
    for f in -1i32..=1 {
        for s in -1i32..=1 {
            frame.set(canvas, f, 14, s, spruce_planks);
        }
    }
    frame.set(canvas, 0, 15, 0, fence);
    frame.set(canvas, 0, 16, 0, glow);

    // Hub axle sticking forward at f = +2, dy = 11, s = 0
    frame.set_log(canvas, 2, 11, 0, block::LOG, 0, LocalAxis::Forward);
    // 4 diagonal angled sails in the plane f = +2 (forming an iconic X silhouette!)
    for &(ds, ddy, sail_s, sail_dy) in &[
        (1, 1, 0, 1),
        (-1, 1, -1, 0),
        (-1, -1, 0, -1),
        (1, -1, 1, 0),
    ] {
        for step in 1i32..=5 {
            let s = ds * step;
            let dy = 11 + ddy * step;
            frame.set(canvas, 2, dy, s, fence);
            if step >= 2 {
                frame.set(canvas, 2, dy + sail_dy, s + sail_s, white_wool);
            }
        }
    }
}

/// Builds a horizontal steampunk cogwheel centered at `(cx, y, cz)`.
#[allow(clippy::too_many_arguments)]
pub fn build_cogwheel_horizontal(
    canvas: &mut MapCanvas,
    cx: i32,
    y: i32,
    cz: i32,
    radius: i32,
    rim_mat: BlockState,
    spoke_mat: BlockState,
    hub_mat: BlockState,
) {
    let r_f = f64::from(radius);
    for dx in -(radius + 1)..=(radius + 1) {
        for dz in -(radius + 1)..=(radius + 1) {
            let d = f64::from(dx * dx + dz * dz).sqrt();
            if d <= 1.5 {
                canvas.set(cx + dx, y, cz + dz, hub_mat);
            } else if (r_f - 0.65..=r_f + 0.55).contains(&d) {
                canvas.set(cx + dx, y, cz + dz, rim_mat);
            } else if d < r_f - 0.65 && (dx == 0 || dz == 0 || dx.abs() == dz.abs()) {
                canvas.set(cx + dx, y, cz + dz, spoke_mat);
            }
        }
    }
    // 8 protruding gear teeth around perimeter
    let t = radius + 1;
    let td = ((f64::from(t) * 0.72).round()) as i32;
    for (tx, tz) in [
        (t, 0),
        (-t, 0),
        (0, t),
        (0, -t),
        (td, td),
        (-td, td),
        (td, -td),
        (-td, -td),
    ] {
        canvas.set(cx + tx, y, cz + tz, rim_mat);
    }
}

/// Builds a vertical steampunk cogwheel centered at `(cx, cy, cz)` lying in the XY plane (`along_x = true`)
/// or YZ plane (`along_x = false`).
#[allow(clippy::too_many_arguments)]
pub fn build_cogwheel_vertical(
    canvas: &mut MapCanvas,
    cx: i32,
    cy: i32,
    cz: i32,
    radius: i32,
    along_x: bool,
    rim_mat: BlockState,
    spoke_mat: BlockState,
    hub_mat: BlockState,
) {
    let r_f = f64::from(radius);
    let mut put = |u: i32, v: i32, mat: BlockState| {
        if along_x {
            canvas.set(cx + u, cy + v, cz, mat);
        } else {
            canvas.set(cx, cy + v, cz + u, mat);
        }
    };
    for u in -radius..=radius {
        for v in -radius..=radius {
            let d = f64::from(u * u + v * v).sqrt();
            if d <= 1.4 {
                put(u, v, hub_mat);
            } else if (r_f - 0.65..=r_f + 0.5).contains(&d) {
                put(u, v, rim_mat);
            } else if d < r_f - 0.65 && (u == 0 || v == 0) {
                put(u, v, spoke_mat);
            }
        }
    }
    let t = radius + 1;
    let td = ((f64::from(t) * 0.72).round()) as i32;
    for (u, v) in [
        (t, 0),
        (-t, 0),
        (0, t),
        (0, -t),
        (td, td),
        (-td, td),
        (td, -td),
        (-td, -td),
    ] {
        put(u, v, rim_mat);
    }
}

/// Builds a glowing diagonal bioluminescent crystal spire extending along vector `(vx, vy, vz)`.
#[allow(clippy::too_many_arguments)]
pub fn build_crystal_spire(
    canvas: &mut MapCanvas,
    x: i32,
    base_y: i32,
    z: i32,
    vx: f64,
    vy: f64,
    vz: f64,
    length: i32,
    outer_glass: BlockState,
    inner_glass: BlockState,
    core_light: BlockState,
) {
    for step in 0..=length {
        let t = f64::from(step);
        let px = x + (vx * t).round() as i32;
        let py = base_y + (vy * t).round() as i32;
        let pz = z + (vz * t).round() as i32;
        let mat = if step <= 1 {
            core_light
        } else if step % 2 == 0 {
            outer_glass
        } else {
            inner_glass
        };
        canvas.set(px, py, pz, mat);
        // Strictly symmetric cross-section around crystal axis (zero directional bias under rotation!)
        if step < length / 2 {
            for (ox, oz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                canvas.set_if_air(px + ox, py, pz + oz, outer_glass);
            }
        }
    }
}

/// Builds a clean themed glass-walled sky Waiting Lobby centered at `(0, floor_y, 0)` with
/// solid quartz spawn pad at `(0, floor_y, 0)`, sea-lantern corners, and carpet ring.
pub fn build_waiting_lobby(
    canvas: &mut MapCanvas,
    floor_y: i32,
    half_size: i32,
    primary_glass_meta: u8,
    accent_glass_meta: u8,
    trim_mat: BlockState,
) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass_main = BlockState::new(block::STAINED_GLASS, primary_glass_meta);
    let glass_accent = BlockState::new(block::STAINED_GLASS, accent_glass_meta);
    let carpet = BlockState::new(block::CARPET, accent_glass_meta);

    for dx in -half_size..=half_size {
        for dz in -half_size..=half_size {
            let on_edge = dx.abs() == half_size || dz.abs() == half_size;
            let is_corner = dx.abs() == half_size && dz.abs() == half_size;
            let floor_mat = if is_corner {
                sea_lantern
            } else if on_edge {
                trim_mat
            } else if (dx.abs() <= 1 && dz.abs() <= 1) || (dx + dz).rem_euclid(4) == 0 {
                quartz
            } else if (dx - dz).rem_euclid(5) == 0 {
                glass_accent
            } else {
                glass_main
            };
            canvas.set(dx, floor_y, dz, floor_mat);
            for dy in 1i32..=4 {
                if on_edge {
                    let wall_mat = if is_corner {
                        sea_lantern
                    } else if dy == 4 {
                        trim_mat
                    } else if (dx + dz + dy).rem_euclid(3) == 0 {
                        glass_accent
                    } else {
                        glass_main
                    };
                    canvas.set(dx, floor_y + dy, dz, wall_mat);
                } else {
                    canvas.set(dx, floor_y + dy, dz, BlockState::AIR);
                }
            }
        }
    }
    // Decorative carpet ring at radius 3 around spawn (keeping center 3x3 completely open!)
    for dx in -3i32..=3 {
        for dz in -3i32..=3 {
            if (dx.abs() == 3 || dz.abs() == 3) && !(dx.abs() == 3 && dz.abs() == 3) {
                canvas.set(dx, floor_y + 1, dz, carpet);
            }
        }
    }
    canvas.set(0, floor_y, 0, quartz);
    canvas.set(0, floor_y + 1, 0, BlockState::AIR);
    canvas.set(0, floor_y + 2, 0, BlockState::AIR);
    canvas.set(0, floor_y + 3, 0, BlockState::AIR);
}

/// Complete built coordinates for a single team inside an original BedWars arena.
#[derive(Clone, Debug)]
pub struct BuiltTeam {
    pub color: &'static str,
    pub spawn: (f64, f64, f64, f32),
    pub bed_foot: BlockPos,
    pub bed_head: BlockPos,
    pub forge: (f64, f64, f64),
    pub shop_npc: (f64, f64, f64, f32),
    pub upgrade_npc: (f64, f64, f64, f32),
    /// Center of the base deck (used for symmetry auditing).
    pub base_center: (i32, i32),
    /// Front-most edge distance from center along inward axis (for bridge-distance auditing).
    pub front_edge: BlockPos,
    /// Exact local coordinate frame of this team base (used for symmetry, Rush margin, and 3D IoU auditing).
    pub frame: LocalFrame,
}

/// Standard local coordinates for team gameplay essentials inside a [`LocalFrame`].
#[derive(Copy, Clone, Debug)]
pub struct TeamEssentialsLayout {
    pub forge_f: i32,
    pub spawn_f: i32,
    pub npc_f: i32,
    pub npc_s: i32,
    pub chest_f: i32,
    pub chest_s: i32,
    pub bed_f: i32,
    pub front_edge_f: i32,
}

impl TeamEssentialsLayout {
    /// Layout for paired side-rush / 4-team / 2-team rectangular bases (`f ∈ [-9, +8], s ∈ [-7, +7]` or wider).
    pub const STANDARD_RECT: Self = Self {
        forge_f: -7,
        spawn_f: -3,
        npc_f: -4,
        npc_s: 5,
        chest_f: -6,
        chest_s: 3,
        bed_f: 3,
        front_edge_f: 8,
    };

    /// Rush-ready layout (`bed_f = 3`, Layer-3 glass at `f = 7`, walkable front apron at `f = 8..=9`,
    /// guaranteeing `front_margin >= 2` blocks in front of Rush 3-layer bed wrap!).
    pub const RUSH_RECT: Self = Self {
        forge_f: -7,
        spawn_f: -3,
        npc_f: -4,
        npc_s: 5,
        chest_f: -6,
        chest_s: 3,
        bed_f: 3,
        front_edge_f: 9,
    };

    /// Layout for circular octagonal bases (`R_CARD = 68`, `radius = 8.8`) preserving chunk-border beds (`64 -> 63`).
    pub const OCTAGONAL_ROUND: Self = Self {
        forge_f: -6,
        spawn_f: -3,
        npc_f: -4,
        npc_s: 4,
        chest_f: -5,
        chest_s: 3,
        bed_f: 4,
        front_edge_f: 8,
    };
}

/// Stamps guaranteed-playable team essentials onto a themed base in `frame`:
/// - Solid forge basin, spawn pad, shop & upgrade NPC pedestals (with `>= 3` air above)
/// - Team Chest (`CHEST`) and Ender Chest (`ENDER_CHEST`) facing inward with open air above
/// - Open bed courtyard (`±3` clear air around bed for clean Rush 3-layer bed auto-wrap!)
/// - Real 2-block `BED` (`foot` + `head`) facing forward
/// - Mathematically computed yaw for `spawn`, `shop_npc`, and `upgrade_npc`!
pub fn stamp_team_essentials(
    canvas: &mut MapCanvas,
    frame: &LocalFrame,
    color: &'static str,
    layout: TeamEssentialsLayout,
    courtyard_floor: BlockState,
    npc_pedestal: BlockState,
) -> BuiltTeam {
    let wool_meta = block::wool_meta_for_color(color);
    let team_wool = BlockState::new(block::WOOL, wool_meta);
    let iron = BlockState::new(block::IRON_BLOCK, 0);
    let gold = BlockState::new(block::GOLD_BLOCK, 0);

    // 1. Ensure solid floor & clean air around forge, spawn, and both NPCs
    for &(f, s) in &[
        (layout.forge_f, 0),
        (layout.spawn_f, 0),
        (layout.npc_f, -layout.npc_s),
        (layout.npc_f, layout.npc_s),
        (layout.chest_f, -layout.chest_s),
        (layout.chest_f, layout.chest_s),
    ] {
        for df in -1i32..=1 {
            for ds in -1i32..=1 {
                let cur = frame.get(canvas, f + df, 0, s + ds);
                if !is_full_standable_solid(cur.block_id()) {
                    frame.set(canvas, f + df, 0, s + ds, courtyard_floor);
                }
            }
        }
        for dy in 1i32..=3 {
            frame.set(canvas, f, dy, s, BlockState::AIR);
        }
    }

    // Forge iron/gold floor accent
    frame.set(canvas, layout.forge_f, 0, 0, iron);
    frame.set(canvas, layout.forge_f, 0, -1, gold);
    frame.set(canvas, layout.forge_f, 0, 1, gold);
    // Clear 3x3 walk zone around spawn & forge
    for f in layout.forge_f..=layout.spawn_f + 1 {
        for s in -2i32..=2 {
            for dy in 1i32..=3 {
                frame.set(canvas, f, dy, s, BlockState::AIR);
            }
        }
    }

    // NPC pedestals (flush solid floor block at dy = 0, NPC stands at dy = +1)
    frame.set(canvas, layout.npc_f, 0, -layout.npc_s, npc_pedestal);
    frame.set(canvas, layout.npc_f, 0, layout.npc_s, npc_pedestal);
    for &ns in &[-layout.npc_s, layout.npc_s] {
        for df in -1i32..=1 {
            for dy in 1i32..=3 {
                frame.set(canvas, layout.npc_f + df, dy, ns, BlockState::AIR);
            }
        }
    }

    // Team Chest (left) & Ender Chest (right) flanking forge, facing Forward toward spawn
    frame.place_chest(
        canvas,
        layout.chest_f,
        1,
        -layout.chest_s,
        LocalDir::Forward,
        false,
    );
    frame.place_chest(
        canvas,
        layout.chest_f,
        1,
        layout.chest_s,
        LocalDir::Forward,
        true,
    );
    // Guarantee open air in front of both chests so players access them effortlessly
    for &cs in &[-layout.chest_s, layout.chest_s] {
        frame.set(canvas, layout.chest_f + 1, 1, cs, BlockState::AIR);
        frame.set(canvas, layout.chest_f + 1, 2, cs, BlockState::AIR);
        frame.set(canvas, layout.chest_f, 2, cs, BlockState::AIR);
        frame.set(canvas, layout.chest_f, 3, cs, BlockState::AIR);
    }

    // 2. Open bed courtyard with full ±3 Manhattan Rush-wrap clearance!
    for f in (layout.bed_f - 3)..=(layout.bed_f + 4) {
        for s in -3i32..=3 {
            let cur = frame.get(canvas, f, 0, s);
            if !is_full_standable_solid(cur.block_id()) {
                frame.set(canvas, f, 0, s, courtyard_floor);
                if !block::is_solid(frame.get(canvas, f, -1, s).block_id()) {
                    frame.set(canvas, f, -1, s, courtyard_floor);
                }
            }
            for dy in 1i32..=5 {
                frame.set(canvas, f, dy, s, BlockState::AIR);
            }
        }
    }
    // Ensure clear walkable front bridging apron in front of Rush Layer-3 wrap (up to front_edge_f)
    if layout.front_edge_f > layout.bed_f + 4 {
        for f in (layout.bed_f + 5)..=layout.front_edge_f {
            for s in -2i32..=2 {
                let cur = frame.get(canvas, f, 0, s);
                if !is_full_standable_solid(cur.block_id()) {
                    frame.set(canvas, f, 0, s, courtyard_floor);
                    if !block::is_solid(frame.get(canvas, f, -1, s).block_id()) {
                        frame.set(canvas, f, -1, s, courtyard_floor);
                    }
                }
                for dy in 1i32..=3 {
                    frame.set(canvas, f, dy, s, BlockState::AIR);
                }
            }
        }
    }
    // Team color runner beneath & around the bed
    for f in (layout.bed_f - 1)..=(layout.bed_f + 2) {
        for s in -1i32..=1 {
            frame.set(canvas, f, 0, s, team_wool);
        }
    }
    let (bed_foot, bed_head) = frame.place_bed(canvas, layout.bed_f, 1, 0, LocalDir::Forward);

    // 3. Compute exact coordinates and facing yaw angles!
    let (sx, sy, sz) = frame.entity_pos(layout.spawn_f, 1, 0);
    let spawn_yaw = frame.yaw_dir(LocalDir::Forward);
    let forge = frame.entity_pos(layout.forge_f, 1, 0);
    let (shop_x, shop_y, shop_z) = frame.entity_pos(layout.npc_f, 1, -layout.npc_s);
    let (upg_x, upg_y, upg_z) = frame.entity_pos(layout.npc_f, 1, layout.npc_s);
    // NPCs look directly toward the spawn / central walkway slightly ahead of spawn!
    let shop_yaw = frame.yaw_between(layout.npc_f, -layout.npc_s, layout.spawn_f + 1, 0);
    let upg_yaw = frame.yaw_between(layout.npc_f, layout.npc_s, layout.spawn_f + 1, 0);

    BuiltTeam {
        color,
        spawn: (sx, sy, sz, spawn_yaw),
        bed_foot,
        bed_head,
        forge,
        shop_npc: (shop_x, shop_y, shop_z, shop_yaw),
        upgrade_npc: (upg_x, upg_y, upg_z, upg_yaw),
        base_center: (frame.ox, frame.oz),
        front_edge: frame.pos(layout.front_edge_f, 0, 0),
        frame: *frame,
    }
}

/// Stamps a solid generator pedestal at `(x, deck_y, z)` with `block_id` (`DIAMOND_BLOCK` or
/// `EMERALD_BLOCK`), surrounding `3×3` solid apron, and `>= 3` open air blocks above.
/// Returns the exact standing generator coordinate `(x + 0.5, deck_y + 1.0, z + 0.5)`.
pub fn stamp_generator_pad(
    canvas: &mut MapCanvas,
    x: i32,
    deck_y: i32,
    z: i32,
    gen_block: BlockState,
    ring_block: BlockState,
) -> (f64, f64, f64) {
    for dx in -1i32..=1 {
        for dz in -1i32..=1 {
            canvas.set(
                x + dx,
                deck_y,
                z + dz,
                if dx == 0 && dz == 0 {
                    gen_block
                } else {
                    ring_block
                },
            );
            for dy in 1i32..=3 {
                canvas.set(x + dx, deck_y + dy, z + dz, BlockState::AIR);
            }
        }
    }
    (f64::from(x) + 0.5, f64::from(deck_y + 1), f64::from(z) + 0.5)
}

/// Returns `true` if `block_id` is a full-height solid walkable block (excludes stairs, slabs,
/// fences, walls, panes, carpets, liquids, and non-solid decor).
pub const fn is_full_standable_solid(block_id: u16) -> bool {
    block::is_solid(block_id)
        && !matches!(
            block_id,
            block::STONE_SLAB
                | block::WOODEN_SLAB
                | block::STONE_SLAB2
                | block::OAK_STAIRS
                | block::STONE_STAIRS
                | block::BRICK_STAIRS
                | block::STONE_BRICK_STAIRS
                | block::NETHER_BRICK_STAIRS
                | block::SANDSTONE_STAIRS
                | block::SPRUCE_STAIRS
                | block::BIRCH_STAIRS
                | block::JUNGLE_STAIRS
                | block::QUARTZ_STAIRS
                | block::ACACIA_STAIRS
                | block::DARK_OAK_STAIRS
                | block::RED_SANDSTONE_STAIRS
                | block::FENCE
                | block::NETHER_BRICK_FENCE
                | block::SPRUCE_FENCE
                | block::BIRCH_FENCE
                | block::JUNGLE_FENCE
                | block::DARK_OAK_FENCE
                | block::ACACIA_FENCE
                | block::COBBLESTONE_WALL
                | block::IRON_BARS
                | block::GLASS_PANE
                | block::STAINED_GLASS_PANE
                | block::CARPET
                | block::BED
                | block::CHEST
                | block::ENDER_CHEST
                | block::FLOWER_POT
                | block::SKULL
                | block::ANVIL
        )
}

/// Returns the 8 canonical paired side-rush team frames (`color, LocalFrame`) around a square
/// with base distance `r_base` and pair half-offset `pair_offset`.
pub fn paired_eight_team_frames(
    deck_y: i32,
    r_base: i32,
    pair_offset: i32,
) -> [(&'static str, LocalFrame); 8] {
    [
        ("red", LocalFrame::new(-pair_offset, deck_y, -r_base, Direction::South)),
        ("blue", LocalFrame::new(pair_offset, deck_y, -r_base, Direction::South)),
        ("green", LocalFrame::new(r_base, deck_y, -pair_offset, Direction::West)),
        ("yellow", LocalFrame::new(r_base, deck_y, pair_offset, Direction::West)),
        ("aqua", LocalFrame::new(pair_offset, deck_y, r_base, Direction::North)),
        ("white", LocalFrame::new(-pair_offset, deck_y, r_base, Direction::North)),
        ("pink", LocalFrame::new(-r_base, deck_y, pair_offset, Direction::East)),
        ("gray", LocalFrame::new(-r_base, deck_y, -pair_offset, Direction::East)),
    ]
}

/// Returns the 4 cardinal Diamond Island centers at radius `d` for paired side-rush 8-team arenas
/// (exact 0.00 spread, fast Base -> Diamond -> Mid flow with Dia<->Mid ~ 24..30 blocks!).
pub const fn paired_cardinal_diamond_centers(d: i32) -> [(i32, i32); 4] {
    [(0, -d), (d, 0), (0, d), (-d, 0)]
}

/// Returns the 8 octagonal diagonal-balanced team frames (`r_card = 68, r_diag = 48`, max-min
/// edge spread `<= 0.3` blocks across all 8 teams, with chunk-border beds `64 -> 63` on South & East!).
pub fn octagonal_eight_team_frames(deck_y: i32) -> [(&'static str, LocalFrame); 8] {
    const R_CARD: i32 = 68;
    const R_DIAG: i32 = 48;
    [
        ("red", LocalFrame::new(0, deck_y, -R_CARD, Direction::South)),
        ("blue", LocalFrame::new(R_DIAG, deck_y, -R_DIAG, Direction::West)),
        ("green", LocalFrame::new(R_CARD, deck_y, 0, Direction::West)),
        ("yellow", LocalFrame::new(R_DIAG, deck_y, R_DIAG, Direction::North)),
        ("aqua", LocalFrame::new(0, deck_y, R_CARD, Direction::North)),
        ("white", LocalFrame::new(-R_DIAG, deck_y, R_DIAG, Direction::East)),
        ("pink", LocalFrame::new(-R_CARD, deck_y, 0, Direction::East)),
        ("gray", LocalFrame::new(-R_DIAG, deck_y, -R_DIAG, Direction::South)),
    ]
}

/// Returns the 4 balanced inner-flank Diamond Island centers for octagonal 8-team arenas
/// (`Dia<->Mid ~ 21` blocks, `Team<->Dia` spread `<= 0.4` blocks!).
pub const OCTAGONAL_DIAMOND_CENTERS: [(i32, i32); 4] = [(41, 17), (-17, 41), (-41, -17), (17, -41)];

/// Returns the 4 balanced Emerald Generator offsets for octagonal 8-team arenas (`spread <= 0.5` blocks!).
pub const OCTAGONAL_EMERALD_OFFSETS: [(i32, i32); 4] = [(12, 5), (-5, 12), (-12, -5), (5, -12)];

/// Returns the 4 cardinal team frames for 4-team Trios/Quads/Rush arenas.
pub fn four_team_frames(deck_y: i32, r_base: i32) -> [(&'static str, LocalFrame); 4] {
    [
        ("red", LocalFrame::new(0, deck_y, -r_base, Direction::South)),
        ("blue", LocalFrame::new(r_base, deck_y, 0, Direction::West)),
        ("green", LocalFrame::new(0, deck_y, r_base, Direction::North)),
        ("yellow", LocalFrame::new(-r_base, deck_y, 0, Direction::East)),
    ]
}

/// Returns the 2 opposing 180°-rotational team frames for 2-team 4v4 arenas.
pub fn two_team_frames(deck_y: i32, r_base: i32) -> [(&'static str, LocalFrame); 2] {
    [
        ("red", LocalFrame::new(0, deck_y, -r_base, Direction::South)),
        ("blue", LocalFrame::new(0, deck_y, r_base, Direction::North)),
    ]
}

/// Returns the 2 side-by-side X-mirrored team frames facing South toward a southern Mid island (classic 4v4).
pub fn two_team_side_by_side_frames(
    deck_y: i32,
    half_x: i32,
    base_z: i32,
) -> [(&'static str, LocalFrame); 2] {
    [
        ("red", LocalFrame::new(-half_x, deck_y, base_z, Direction::South)),
        ("blue", LocalFrame::new(half_x, deck_y, base_z, Direction::South)),
    ]
}
