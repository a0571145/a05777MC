//! World collision abstraction (`BlockLookup`) and Minecraft 1.8.9 block property helpers.

use dashmap::DashMap;
use a05777mc_types::{BlockPos, BlockState};
use a05777mc_world::{block, World};
use std::collections::HashMap;
use std::sync::Arc;

/// Abstraction over world block queries and collision solidity for anticheat physics and raycasts.
pub trait BlockLookup: Send + Sync {
    /// Returns the [`BlockState`] at `pos` in `world`.
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState;

    /// Returns `true` if the chunk containing `pos` in `world` is currently loaded.
    /// Defaults to `true` for synthetic/test lookups.
    fn is_chunk_loaded(&self, _world: &str, _pos: BlockPos) -> bool {
        true
    }

    /// Returns `true` if the chunk containing `pos` in `world` is loaded on the server,
    /// even if it is still inside a freshly-streamed client chunk-grace window.
    /// Defaults to `is_chunk_loaded(world, pos)`.
    fn is_chunk_server_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.is_chunk_loaded(world, pos)
    }

    /// Returns `true` if `state` represents a solid block that impedes movement.
    fn is_solid(&self, state: BlockState) -> bool {
        block::is_solid(state.block_id())
    }

    /// Samples a 3D box `[min_x..min_x+dx) × [min_y..min_y+dy) × [min_z..min_z+dz)` into `out`
    /// in Y-Z-X layout (`out[(iy * dz + iz) * dx + ix]`).
    ///
    /// Implementations backed by [`World`] override this to lock each touched chunk at most once.
    #[allow(clippy::too_many_arguments)]
    fn sample_box(
        &self,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        let total = dx.saturating_mul(dy).saturating_mul(dz);
        debug_assert!(out.len() >= total);
        if total == 0 {
            return;
        }
        for iy in 0..dy {
            let Some(y) = min_y.checked_add(iy as i32) else {
                continue;
            };
            let y_off = iy * dz;
            for iz in 0..dz {
                let Some(z) = min_z.checked_add(iz as i32) else {
                    continue;
                };
                let row_off = (y_off + iz) * dx;
                for ix in 0..dx {
                    let Some(x) = min_x.checked_add(ix as i32) else {
                        continue;
                    };
                    out[row_off + ix] = self.get_block(world, BlockPos::new(x, y, z));
                }
            }
        }
    }
}

impl BlockLookup for World {
    fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
        World::get_block_if_loaded(self, pos).unwrap_or(BlockState::AIR)
    }

    fn is_chunk_loaded(&self, _world: &str, pos: BlockPos) -> bool {
        World::is_chunk_loaded_or_empty(self, pos.chunk_pos())
    }

    fn is_solid(&self, state: BlockState) -> bool {
        block::is_solid(state.block_id())
    }

    fn sample_box(
        &self,
        _world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        World::sample_block_box(self, min_x, min_y, min_z, dx, dy, dz, out);
    }
}

impl BlockLookup for Arc<World> {
    fn get_block(&self, _world: &str, pos: BlockPos) -> BlockState {
        World::get_block_if_loaded(self, pos).unwrap_or(BlockState::AIR)
    }

    fn is_chunk_loaded(&self, _world: &str, pos: BlockPos) -> bool {
        World::is_chunk_loaded_or_empty(self, pos.chunk_pos())
    }

    fn is_solid(&self, state: BlockState) -> bool {
        block::is_solid(state.block_id())
    }

    fn sample_box(
        &self,
        _world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        World::sample_block_box(self, min_x, min_y, min_z, dx, dy, dz, out);
    }
}

impl BlockLookup for HashMap<String, Arc<World>> {
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        self.get(world)
            .and_then(|w| World::get_block_if_loaded(w, pos))
            .unwrap_or(BlockState::AIR)
    }

    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        self.get(world)
            .is_some_and(|w| World::is_chunk_loaded_or_empty(w, pos.chunk_pos()))
    }

    fn sample_box(
        &self,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        if let Some(w) = self.get(world) {
            World::sample_block_box(w, min_x, min_y, min_z, dx, dy, dz, out);
        } else {
            let total = dx.saturating_mul(dy).saturating_mul(dz).min(out.len());
            out[..total].fill(BlockState::AIR);
        }
    }
}

impl BlockLookup for DashMap<String, Arc<World>> {
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        let w = self.get(world).map(|entry| Arc::clone(entry.value()));
        w.and_then(|w| World::get_block_if_loaded(&w, pos))
            .unwrap_or(BlockState::AIR)
    }

    fn is_chunk_loaded(&self, world: &str, pos: BlockPos) -> bool {
        let w = self.get(world).map(|entry| Arc::clone(entry.value()));
        w.is_some_and(|w| World::is_chunk_loaded_or_empty(&w, pos.chunk_pos()))
    }

    fn sample_box(
        &self,
        world: &str,
        min_x: i32,
        min_y: i32,
        min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        let w = self.get(world).map(|entry| Arc::clone(entry.value()));
        if let Some(w) = w {
            World::sample_block_box(&w, min_x, min_y, min_z, dx, dy, dz, out);
        } else {
            let total = dx.saturating_mul(dy).saturating_mul(dz).min(out.len());
            out[..total].fill(BlockState::AIR);
        }
    }
}

/// Adapter wrapping a closure `Fn(&str, BlockPos) -> BlockState` as a [`BlockLookup`].
pub struct ClosureBlockLookup<F>(pub F);

impl<F> BlockLookup for ClosureBlockLookup<F>
where
    F: Fn(&str, BlockPos) -> BlockState + Send + Sync,
{
    fn get_block(&self, world: &str, pos: BlockPos) -> BlockState {
        (self.0)(world, pos)
    }
}

/// Empty world [`BlockLookup`] returning [`BlockState::AIR`] everywhere.
#[derive(Copy, Clone, Debug, Default)]
pub struct EmptyBlockLookup;

impl BlockLookup for EmptyBlockLookup {
    fn get_block(&self, _world: &str, _pos: BlockPos) -> BlockState {
        BlockState::AIR
    }

    fn sample_box(
        &self,
        _world: &str,
        _min_x: i32,
        _min_y: i32,
        _min_z: i32,
        dx: usize,
        dy: usize,
        dz: usize,
        out: &mut [BlockState],
    ) {
        let total = dx.saturating_mul(dy).saturating_mul(dz).min(out.len());
        out[..total].fill(BlockState::AIR);
    }
}

/// Returns `true` if `state` is a climbable block (ladder or vine).
pub const fn is_climbable(state: BlockState) -> bool {
    matches!(state.block_id(), block::LADDER | block::VINE)
}

/// Returns `true` if the pre-fetched block `state` at `pos` in `world` is climbable for
/// `protocol_version` (ladders, vines, and on MC `1.9+` / protocol `>= 107` an open trapdoor
/// directly above a ladder), avoiding a redundant `lookup.get_block(world, pos)` query.
pub fn is_climbable_state_at(
    lookup: &dyn BlockLookup,
    world: &str,
    pos: BlockPos,
    state: BlockState,
    protocol_version: i32,
) -> bool {
    if is_climbable(state) {
        return true;
    }
    if protocol_version >= 107
        && matches!(state.block_id(), block::TRAPDOOR | block::IRON_TRAPDOOR)
        && (state.metadata() & 0x04) != 0
    {
        let below = lookup.get_block(world, BlockPos::new(pos.x, pos.y - 1, pos.z));
        return below.block_id() == block::LADDER;
    }
    false
}

/// Returns `true` if the block at `pos` in `world` is climbable for `protocol_version`
/// (ladders, vines, and on MC `1.9+` / protocol `>= 107` an open trapdoor directly above a ladder).
pub fn is_climbable_at(
    lookup: &dyn BlockLookup,
    world: &str,
    pos: BlockPos,
    protocol_version: i32,
) -> bool {
    let state = lookup.get_block(world, pos);
    is_climbable_state_at(lookup, world, pos, state, protocol_version)
}

/// Returns `true` if `state` is a liquid (water or lava).
pub const fn is_liquid(state: BlockState) -> bool {
    matches!(
        state.block_id(),
        block::FLOWING_WATER | block::WATER | block::FLOWING_LAVA | block::LAVA
    )
}

/// Returns `true` if `state` is a cobweb.
pub const fn is_web(state: BlockState) -> bool {
    state.block_id() == block::WEB
}

/// Returns `true` if `state` is slippery ice or packed ice.
pub const fn is_ice(state: BlockState) -> bool {
    matches!(state.block_id(), block::ICE | block::PACKED_ICE)
}

/// Returns `true` if `state` is a bouncy slime block.
pub const fn is_slime(state: BlockState) -> bool {
    state.block_id() == block::SLIME
}

/// Returns `true` if `state` is a bouncy surface for the given client protocol version
/// (Slime blocks on all versions + Beds on MC `1.12+` / protocol `>= 335`).
pub const fn is_bouncy_surface(state: BlockState, protocol_version: i32) -> bool {
    state.block_id() == block::SLIME || (protocol_version >= 335 && state.block_id() == block::BED)
}

/// Returns `true` if `state` is any stairs block.
pub const fn is_stairs(state: BlockState) -> bool {
    matches!(
        state.block_id(),
        block::OAK_STAIRS
            | block::STONE_STAIRS
            | block::BRICK_STAIRS
            | block::STONE_BRICK_STAIRS
            | block::NETHER_BRICK_STAIRS
            | block::SANDSTONE_STAIRS
            | block::SPRUCE_STAIRS
            | block::BIRCH_STAIRS
            | block::JUNGLE_STAIRS
            | block::QUARTZ_STAIRS
            | 163 // acacia stairs
            | 164 // dark oak stairs
            | 180 // red sandstone stairs
    )
}

/// Returns `true` if `state` is an open fence gate (`meta & 0x04 != 0`), which has no collision box.
pub const fn is_open_fence_gate(state: BlockState) -> bool {
    matches!(state.block_id(), block::FENCE_GATE | 183..=187) && (state.metadata() & 0x04) != 0
}

/// Returns the exact MC 1.8.9 collision top height relative to the block's integer `y`,
/// or `None` if the block provides no vertical floor collision (air, liquids, climbables,
/// non-solid blocks, open fence gates, or 1-layer snow).
///
/// Note: Multi-shelf blocks (stairs, brewing stand, cauldron, hopper) return their upper
/// rim/top here; use [`block_collision_heights_for_protocol`] when validating all floor shelves
/// or protocol-dependent heights (e.g. `1.9+` lily pads).
pub const fn block_collision_top_y(state: BlockState) -> Option<f64> {
    block_collision_top_y_for_protocol(state, 47)
}

/// Returns the protocol-aware collision top height relative to the block's integer `y`
/// (e.g. Lily Pad is `0.015625` on 1.8.9 / protocol `47` and `0.09375` on `1.9+` / protocol `>= 107`).
pub const fn block_collision_top_y_for_protocol(
    state: BlockState,
    protocol_version: i32,
) -> Option<f64> {
    let id = state.block_id();
    let meta = state.metadata();
    match id {
        block::AIR
        | block::FLOWING_WATER
        | block::WATER
        | block::FLOWING_LAVA
        | block::LAVA
        | block::LADDER
        | block::VINE => None,
        block::SNOW_LAYER => {
            let layers = meta & 0x07;
            if layers == 0 {
                None
            } else {
                Some((layers as f64) * 0.125)
            }
        }
        block::FENCE_GATE | 183..=187 => {
            if (meta & 0x04) != 0 {
                None
            } else {
                Some(1.5)
            }
        }
        block::CARPET => Some(0.0625),
        block::WATERLILY => {
            if protocol_version >= 107 {
                Some(0.09375)
            } else {
                Some(0.015625)
            }
        }
        93 | 94 | 149 | 150 => Some(0.125),
        block::TRAPDOOR | block::IRON_TRAPDOOR => {
            if (meta & 0x04) != 0 || (meta & 0x08) != 0 {
                Some(1.0)
            } else {
                Some(0.1875)
            }
        }
        151 | 178 | block::FLOWER_POT => Some(0.375),
        block::STONE_SLAB | block::WOODEN_SLAB | 182 => {
            if (meta & 0x08) != 0 {
                Some(1.0)
            } else {
                Some(0.5)
            }
        }
        block::CAKE => Some(0.5),
        block::SKULL => {
            if matches!(meta & 0x07, 2..=5) {
                Some(0.75)
            } else {
                Some(0.5)
            }
        }
        block::BED => Some(0.5625),
        block::ENCHANTING_TABLE | block::COCOA => Some(0.75),
        block::END_PORTAL_FRAME => {
            if (meta & 0x04) != 0 {
                Some(1.0)
            } else {
                Some(0.8125)
            }
        }
        block::CHEST
        | block::TRAPPED_CHEST
        | block::ENDER_CHEST
        | block::SOUL_SAND
        | block::BREWING_STAND => Some(0.875),
        block::CACTUS => Some(0.9375),
        block::FARMLAND => {
            if protocol_version < 210 {
                Some(1.0)
            } else {
                Some(0.9375)
            }
        }
        block::PISTON | block::STICKY_PISTON => {
            if (meta & 0x08) != 0 && (meta & 0x07) == 1 {
                Some(0.75)
            } else {
                Some(1.0)
            }
        }
        block::PISTON_HEAD => Some(1.0),
        block::CAULDRON | block::HOPPER => Some(1.0),
        block::FENCE | block::COBBLESTONE_WALL | 113 | 188..=192 => Some(1.5),
        _ if is_stairs(state) => Some(1.0),
        _ if block::is_solid(id) => Some(1.0),
        _ => None,
    }
}

/// Returns up to two valid vertical standing heights relative to integer `y` for `state`
/// under `protocol_version`, covering multi-shelf partial blocks and cross-version height changes:
/// - Stairs: `0.5` step shelf + `1.0` top (upright), or `1.0` only (upside-down, `meta & 0x04 != 0`)
/// - Brewing Stand (`117`): `0.125` base + `0.875` rod
/// - Cauldron (`118`): `0.3125` (`< 1.13`) / `0.25` (`>= 1.13`) inner floor + `1.0` rim
/// - Hopper (`154`): `0.625` (`< 1.13`) / `0.6875` (`>= 1.13`) inner bowl + `1.0` rim
/// - Farmland (`60`): `1.0` (`< 1.10`), `[0.9375, 1.0]` (`1.10.x` proto `210`), `0.9375` (`> 1.10`)
/// - Piston Head (`34`): `[0.25, 1.0]` (down), `[0.625, 1.0]` (horizontal), `[1.0]` (up)
/// - 1-layer Snow (`78:0`): `[0.0]` tangible zero-height plane on `1.8.9` (`< 107`), `None` on `1.9+`
/// - Eyed End Portal Frame (`120`, `meta & 0x04 != 0`): `0.8125` rim + `1.0` eye
pub const fn block_collision_heights_for_protocol(
    state: BlockState,
    protocol_version: i32,
) -> [Option<f64>; 2] {
    match state.block_id() {
        block::BREWING_STAND => [Some(0.125), Some(0.875)],
        block::CAULDRON => {
            if protocol_version >= 393 {
                [Some(0.25), Some(1.0)]
            } else {
                [Some(0.3125), Some(1.0)]
            }
        }
        block::HOPPER => {
            if protocol_version >= 393 {
                [Some(0.6875), Some(1.0)]
            } else {
                [Some(0.625), Some(1.0)]
            }
        }
        block::FARMLAND => {
            if protocol_version < 210 {
                [Some(1.0), None]
            } else if protocol_version == 210 {
                // Protocol 210 covers both 1.10.0 (1.0) and 1.10.1/1.10.2 (0.9375)
                [Some(0.9375), Some(1.0)]
            } else {
                [Some(0.9375), None]
            }
        }
        block::PISTON_HEAD => match state.metadata() & 0x07 {
            1 => [Some(1.0), None],
            2..=5 => [Some(0.625), Some(1.0)],
            _ => [Some(0.25), Some(1.0)],
        },
        block::SNOW_LAYER if (state.metadata() & 0x07) == 0 && protocol_version < 107 => {
            // Vanilla 1.8.9 BlockSnow(LAYERS=1) returns a tangible 0-height collision plane at by + 0.0
            [Some(0.0), None]
        }
        block::END_PORTAL_FRAME if (state.metadata() & 0x04) != 0 => [Some(0.8125), Some(1.0)],
        _ if is_stairs(state) => {
            if (state.metadata() & 0x04) != 0 {
                [Some(1.0), None]
            } else {
                [Some(0.5), Some(1.0)]
            }
        }
        _ => [
            block_collision_top_y_for_protocol(state, protocol_version),
            None,
        ],
    }
}

/// Returns `true` if `state` represents a solid block or 1.8 fence/wall that requires a deeper support probe.
pub const fn is_tall_fence_like(state: BlockState) -> bool {
    if is_open_fence_gate(state) {
        return false;
    }
    matches!(
        state.block_id(),
        block::FENCE | block::FENCE_GATE | block::COBBLESTONE_WALL | 113 | 183..=192
    )
}

/// Returns `true` if `state` can be clicked/placed against (solid blocks + non-solid attachables like signs, vines, torches, snow layers).
pub fn is_placeable_against(lookup: &dyn BlockLookup, state: BlockState) -> bool {
    let id = state.block_id();
    if id == block::AIR || is_liquid(state) || id == block::FIRE {
        return false;
    }
    lookup.is_solid(state)
        || matches!(
            id,
            block::VINE
                | block::WEB
                | block::SNOW_LAYER
                | block::TORCH
                | block::UNLIT_REDSTONE_TORCH
                | block::REDSTONE_TORCH
                | block::REDSTONE_WIRE
                | block::STANDING_SIGN
                | block::WALL_SIGN
                | block::LEVER
                | block::STONE_BUTTON
                | block::STONE_PRESSURE_PLATE
                | block::WOODEN_PRESSURE_PLATE
                | block::RAIL
                | block::GOLDEN_RAIL
                | block::DETECTOR_RAIL
                | block::ACTIVATOR_RAIL
                | block::CARPET
                | block::YELLOW_FLOWER
                | block::RED_FLOWER
                | block::DOUBLE_PLANT
                | block::TALLGRASS
                | block::DEADBUSH
                | block::SAPLING
                | block::REEDS
                | block::WHEAT
                | block::CARROTS
                | block::POTATOES
                | block::NETHER_WART
                | block::PUMPKIN_STEM
                | block::MELON_STEM
                | block::TRIPWIRE_HOOK
                | block::TRIPWIRE
                | block::BROWN_MUSHROOM
                | block::RED_MUSHROOM
                | 143 // wooden button
                | 147 // light weighted pressure plate
                | 148 // heavy weighted pressure plate
                | 176 // standing banner
                | 177 // wall banner
        )
}

/// Returns `true` if `state` occupies a full 1x1x1 solid collision cube (used for `Phase`).
///
/// Partial blocks (slabs, stairs, fences, doors, trapdoors, beds, chests, glass panes, carpets,
/// soul sand, lily pads, extended pistons, etc.) return `false` so movement checks do not false-positive.
/// Solid full-cube glass (`20` / `95`) and ice (`79` / `174`) ARE full cubes.
pub fn is_full_cube(lookup: &dyn BlockLookup, state: BlockState) -> bool {
    let id = state.block_id();
    if !lookup.is_solid(state) || !block::is_solid(id) {
        return false;
    }
    if matches!(id, block::PISTON | block::STICKY_PISTON) && (state.metadata() & 0x08) != 0 {
        return false;
    }
    !matches!(
        id,
        block::BED
            | block::PISTON_HEAD
            | block::GLASS_PANE
            | block::STAINED_GLASS_PANE
            | block::IRON_BARS
            | block::STONE_SLAB
            | block::WOODEN_SLAB
            | 182 // red sandstone slab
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
            | 163 // acacia stairs
            | 164 // dark oak stairs
            | 180 // red sandstone stairs
            | block::CHEST
            | block::TRAPPED_CHEST
            | block::ENDER_CHEST
            | block::WOODEN_DOOR
            | block::IRON_DOOR
            | 193..=197 // spruce..dark_oak doors
            | block::TRAPDOOR
            | block::IRON_TRAPDOOR
            | block::FENCE
            | block::FENCE_GATE
            | block::COBBLESTONE_WALL
            | 113 // nether brick fence
            | 183..=192 // variant fence gates and fences
            | block::CARPET
            | block::SNOW_LAYER
            | block::CAKE
            | block::ANVIL
            | block::HOPPER
            | block::LADDER
            | block::ENCHANTING_TABLE
            | block::BREWING_STAND
            | block::CAULDRON
            | block::END_PORTAL_FRAME
            | block::DRAGON_EGG
            | block::CACTUS
            | block::FARMLAND
            | block::SOUL_SAND
            | block::WATERLILY
            | 93 | 94 | 149 | 150 // repeaters & comparators
            | 127 // cocoa
            | 140 // flower pot
            | 144 // skull
            | 151 | 178 // daylight detectors
            | 176 | 177 // banners
            | 36 // piston extension (moving piston)
            | 104 | 105 // pumpkin & melon stems
            | 115 // nether wart
            | 131 | 132 // tripwire hook & tripwire
            | 141 | 142 // carrots & potatoes
            | 143 // wooden button
            | 147 | 148 // light & heavy weighted pressure plates
            | 157 // activator rail
    )
}

/// Returns `true` if `state` blocks voxel line-of-sight rays for `BedFucker` and `KillAura`.
///
/// Full solid cubes (including `GLASS` / `STAINED_GLASS` / `ICE` / `SLIME`) block rays;
/// partial-hitbox blocks (slabs, stairs, chests, doors, panes, fences, etc.) do not so
/// legitimate corner peeks are never false-flagged.
pub fn is_occluding_for_raycast(lookup: &dyn BlockLookup, state: BlockState) -> bool {
    is_full_cube(lookup, state)
}

/// Returns the exact Minecraft 1.8.9 block hardness (`-1.0` for survival-unbreakable blocks
/// such as bedrock, barrier, portals, liquids, and moving piston extensions).
pub const fn block_hardness(block_id: u16) -> f64 {
    match block_id {
        block::BEDROCK
        | block::FLOWING_WATER
        | block::WATER
        | block::FLOWING_LAVA
        | block::LAVA
        | block::PISTON_EXTENSION
        | block::PORTAL
        | block::END_PORTAL
        | block::END_PORTAL_FRAME
        | block::COMMAND_BLOCK
        | block::BARRIER => -1.0,
        // Instant-break blocks (hardness 0.0)
        block::AIR
        | block::SAPLING
        | block::TALLGRASS
        | block::DEADBUSH
        | block::YELLOW_FLOWER
        | block::RED_FLOWER
        | block::BROWN_MUSHROOM
        | block::RED_MUSHROOM
        | block::TNT
        | block::TORCH
        | block::FIRE
        | block::REDSTONE_WIRE
        | block::WHEAT
        | block::UNLIT_REDSTONE_TORCH
        | block::REDSTONE_TORCH
        | block::REEDS
        | block::UNPOWERED_REPEATER
        | block::POWERED_REPEATER
        | block::PUMPKIN_STEM
        | block::MELON_STEM
        | block::WATERLILY
        | block::NETHER_WART
        | block::TRIPWIRE_HOOK
        | block::TRIPWIRE
        | block::FLOWER_POT
        | block::CARROTS
        | block::POTATOES
        | block::UNPOWERED_COMPARATOR
        | block::POWERED_COMPARATOR
        | block::SLIME
        | block::DOUBLE_PLANT => 0.0,
        // Very soft blocks (0.1 — not 0-hardness instant break by hand)
        block::SNOW_LAYER | block::CARPET => 0.1,
        // Soft blocks (0.2)
        block::LEAVES
        | block::BED
        | block::SNOW_BLOCK
        | block::BROWN_MUSHROOM_BLOCK
        | block::RED_MUSHROOM_BLOCK
        | block::VINE
        | block::COCOA
        | block::DAYLIGHT_DETECTOR
        | block::LEAVES2
        | block::DAYLIGHT_DETECTOR_INVERTED => 0.2,
        block::GLASS
        | block::STAINED_GLASS
        | block::GLASS_PANE
        | block::STAINED_GLASS_PANE
        | block::GLOWSTONE
        | block::REDSTONE_LAMP
        | block::LIT_REDSTONE_LAMP
        | block::SEA_LANTERN => 0.3,
        block::NETHERRACK | block::LADDER | block::CACTUS => 0.4,
        block::DIRT
        | block::SAND
        | block::GRAVEL
        | block::GRASS
        | block::SOUL_SAND
        | block::MYCELIUM
        | block::FARMLAND
        | block::HAY_BLOCK
        | block::ICE
        | block::PACKED_ICE
        | block::STICKY_PISTON
        | block::PISTON
        | block::PISTON_HEAD
        | block::LEVER
        | block::STONE_PRESSURE_PLATE
        | block::WOODEN_PRESSURE_PLATE
        | block::STONE_BUTTON
        | block::WOODEN_BUTTON
        | block::LIGHT_WEIGHTED_PRESSURE_PLATE
        | block::HEAVY_WEIGHTED_PRESSURE_PLATE
        | block::CAKE
        | block::BREWING_STAND => 0.5,
        block::CLAY | block::SPONGE => 0.6,
        block::GOLDEN_RAIL | block::DETECTOR_RAIL | block::RAIL | block::ACTIVATOR_RAIL => 0.7,
        block::MONSTER_EGG => 0.75,
        block::WOOL
        | block::NOTEBLOCK
        | block::SANDSTONE
        | block::RED_SANDSTONE
        | block::QUARTZ_BLOCK
        | block::SANDSTONE_STAIRS
        | block::QUARTZ_STAIRS
        | block::RED_SANDSTONE_STAIRS => 0.8,
        block::STANDING_SIGN
        | block::WALL_SIGN
        | block::PUMPKIN
        | block::LIT_PUMPKIN
        | block::MELON_BLOCK
        | block::SKULL
        | block::STANDING_BANNER
        | block::WALL_BANNER => 1.0,
        block::HARDENED_CLAY | block::STAINED_HARDENED_CLAY => 1.25,
        // Medium/hard blocks
        block::STONE
        | block::BOOKSHELF
        | block::STONE_BRICK
        | block::PRISMARINE
        | block::STONE_STAIRS
        | block::STONE_BRICK_STAIRS => 1.5,
        block::COBBLESTONE
        | block::PLANKS
        | block::LOG
        | block::LOG2
        | block::BRICK
        | block::MOSSY_COBBLESTONE
        | block::CHEST
        | block::TRAPPED_CHEST
        | block::CRAFTING_TABLE
        | block::JUKEBOX
        | block::NETHER_BRICK
        | block::NETHER_BRICK_FENCE
        | block::FENCE
        | block::FENCE_GATE
        | block::COBBLESTONE_WALL
        | block::STONE_SLAB
        | block::DOUBLE_STONE_SLAB
        | block::DOUBLE_STONE_SLAB2
        | block::STONE_SLAB2
        | block::WOODEN_SLAB
        | block::DOUBLE_WOODEN_SLAB
        | block::OAK_STAIRS
        | block::BRICK_STAIRS
        | block::NETHER_BRICK_STAIRS
        | block::SPRUCE_STAIRS
        | block::BIRCH_STAIRS
        | block::JUNGLE_STAIRS
        | block::ACACIA_STAIRS
        | block::DARK_OAK_STAIRS
        | 183..=192
        | block::CAULDRON => 2.0,
        block::END_STONE
        | block::GOLD_ORE
        | block::IRON_ORE
        | block::COAL_ORE
        | block::LAPIS_ORE
        | block::DIAMOND_ORE
        | block::EMERALD_ORE
        | block::REDSTONE_ORE
        | block::LIT_REDSTONE_ORE
        | block::QUARTZ_ORE
        | block::GOLD_BLOCK
        | block::LAPIS_BLOCK
        | block::DRAGON_EGG
        | block::BEACON
        | block::HOPPER
        | block::WOODEN_DOOR
        | block::TRAPDOOR
        | 193..=197 => 3.0,
        block::FURNACE | block::LIT_FURNACE | block::DISPENSER | block::DROPPER => 3.5,
        block::WEB => 4.0,
        block::IRON_BLOCK
        | block::MOB_SPAWNER
        | block::DIAMOND_BLOCK
        | block::EMERALD_BLOCK
        | block::REDSTONE_BLOCK
        | block::COAL_BLOCK
        | block::ANVIL
        | block::ENCHANTING_TABLE
        | block::IRON_DOOR
        | block::IRON_TRAPDOOR
        | block::IRON_BARS => 5.0,
        block::ENDER_CHEST => 22.5,
        block::OBSIDIAN => 50.0,
        _ => 1.0,
    }
}

/// Returns a conservative tool-blind lower bound (in milliseconds) for the fastest legitimate
/// MC 1.8.9 survival break time without Haste (accounting for Gold tools `12.0` speed, Diamond
/// tools `8.0`, Shears, and Efficiency V, with lag margin).
///
/// Blocks that can be legitimately instant-mined in 0ms without Haste (`WOOL` with Shears+Eff V,
/// `SANDSTONE`/`QUARTZ_BLOCK` with Diamond/Gold+Eff V, `HARDENED_CLAY` with Gold+Eff V) return `0`;
/// use [`expected_break_time_ms`] when the player's actual held tool and Efficiency level are known.
pub const fn min_break_time_ms(block_id: u16) -> u64 {
    match block_id {
        block::OBSIDIAN => 1200,
        block::ENDER_CHEST => 600,
        block::IRON_BLOCK
        | block::MOB_SPAWNER
        | block::DIAMOND_BLOCK
        | block::EMERALD_BLOCK
        | block::ANVIL
        | block::ENCHANTING_TABLE
        | block::IRON_DOOR
        | block::IRON_TRAPDOOR
        | block::IRON_BARS => 110,
        block::END_STONE
        | block::GOLD_BLOCK
        | block::COAL_BLOCK
        | block::REDSTONE_BLOCK
        | block::LAPIS_BLOCK
        | block::FURNACE
        | block::LIT_FURNACE
        | block::DISPENSER
        | block::DROPPER
        | block::WEB
        | block::BEACON => 70,
        block::COBBLESTONE
        | block::MOSSY_COBBLESTONE
        | block::PLANKS
        | block::LOG
        | block::LOG2
        | block::BRICK
        | block::NETHER_BRICK
        | block::STONE_BRICK
        | block::STONE
        | block::PRISMARINE
        | block::STONE_SLAB
        | block::DOUBLE_STONE_SLAB
        | block::DOUBLE_STONE_SLAB2
        | block::WOODEN_SLAB
        | block::DOUBLE_WOODEN_SLAB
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
        | 163
        | 164
        | 180
        | 182..=197
        | block::CHEST
        | block::TRAPPED_CHEST
        | block::CRAFTING_TABLE
        | block::JUKEBOX
        | block::BOOKSHELF
        | block::FENCE
        | block::FENCE_GATE
        | block::COBBLESTONE_WALL
        | block::NETHER_BRICK_FENCE
        | block::HOPPER
        | block::CAULDRON
        | block::WOODEN_DOOR
        | block::TRAPDOOR => 35,
        // Instant-minable in MC 1.8.9 with Shears+Eff V (wool) or Gold/Diamond Pickaxe+Eff V
        block::WOOL
        | block::HARDENED_CLAY
        | block::STAINED_HARDENED_CLAY
        | block::SANDSTONE
        | block::RED_SANDSTONE
        | block::QUARTZ_BLOCK => 0,
        block::BED => 60,
        _ => 0,
    }
}

/// Tool material classes for MC 1.8.9+ break-speed calculation.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum BlockToolClass {
    Pickaxe,
    Axe,
    Shovel,
    Hoe,
    ShearsWool,
    ShearsLeaves,
    Vine,
    Web,
    Other,
}

const fn block_tool_class(block_id: u16) -> BlockToolClass {
    match block_id {
        block::STONE
        | block::COBBLESTONE
        | block::MOSSY_COBBLESTONE
        | block::OBSIDIAN
        | block::ENDER_CHEST
        | block::END_STONE
        | block::SANDSTONE
        | block::RED_SANDSTONE
        | block::QUARTZ_BLOCK
        | block::HARDENED_CLAY
        | block::STAINED_HARDENED_CLAY
        | block::BRICK
        | block::NETHER_BRICK
        | block::STONE_BRICK
        | block::PRISMARINE
        | block::STONE_SLAB
        | block::DOUBLE_STONE_SLAB
        | block::DOUBLE_STONE_SLAB2
        | block::STONE_SLAB2
        | block::STONE_STAIRS
        | block::BRICK_STAIRS
        | block::STONE_BRICK_STAIRS
        | block::NETHER_BRICK_STAIRS
        | block::SANDSTONE_STAIRS
        | block::QUARTZ_STAIRS
        | block::RED_SANDSTONE_STAIRS
        | block::COBBLESTONE_WALL
        | block::NETHER_BRICK_FENCE
        | block::GOLD_ORE
        | block::IRON_ORE
        | block::COAL_ORE
        | block::LAPIS_ORE
        | block::DIAMOND_ORE
        | block::EMERALD_ORE
        | block::REDSTONE_ORE
        | block::LIT_REDSTONE_ORE
        | block::QUARTZ_ORE
        | block::GOLD_BLOCK
        | block::IRON_BLOCK
        | block::DIAMOND_BLOCK
        | block::EMERALD_BLOCK
        | block::REDSTONE_BLOCK
        | block::COAL_BLOCK
        | block::LAPIS_BLOCK
        | block::MOB_SPAWNER
        | block::FURNACE
        | block::LIT_FURNACE
        | block::DISPENSER
        | block::DROPPER
        | block::HOPPER
        | block::CAULDRON
        | block::ANVIL
        | block::ENCHANTING_TABLE
        | block::BREWING_STAND
        | block::IRON_DOOR
        | block::IRON_TRAPDOOR
        | block::IRON_BARS
        | block::NETHERRACK
        | block::ICE
        | block::PACKED_ICE
        | block::RAIL
        | block::GOLDEN_RAIL
        | block::DETECTOR_RAIL
        | block::ACTIVATOR_RAIL
        | block::STONE_PRESSURE_PLATE
        | block::LIGHT_WEIGHTED_PRESSURE_PLATE
        | block::HEAVY_WEIGHTED_PRESSURE_PLATE
        | block::STONE_BUTTON
        | block::STICKY_PISTON
        | block::PISTON
        | block::PISTON_HEAD
        | block::MONSTER_EGG => BlockToolClass::Pickaxe,
        block::PLANKS
        | block::LOG
        | block::LOG2
        | block::BOOKSHELF
        | block::CHEST
        | block::TRAPPED_CHEST
        | block::CRAFTING_TABLE
        | block::NOTEBLOCK
        | block::JUKEBOX
        | block::STANDING_SIGN
        | block::WALL_SIGN
        | block::STANDING_BANNER
        | block::WALL_BANNER
        | block::DAYLIGHT_DETECTOR
        | block::DAYLIGHT_DETECTOR_INVERTED
        | block::COCOA
        | block::BROWN_MUSHROOM_BLOCK
        | block::RED_MUSHROOM_BLOCK
        | block::WOODEN_PRESSURE_PLATE
        | block::FENCE
        | block::FENCE_GATE
        | 183..=197
        | block::WOODEN_SLAB
        | block::DOUBLE_WOODEN_SLAB
        | block::OAK_STAIRS
        | block::SPRUCE_STAIRS
        | block::BIRCH_STAIRS
        | block::JUNGLE_STAIRS
        | block::ACACIA_STAIRS
        | block::DARK_OAK_STAIRS
        | block::WOODEN_DOOR
        | block::TRAPDOOR
        | block::PUMPKIN
        | block::LIT_PUMPKIN
        | block::MELON_BLOCK
        | block::LADDER
        | block::WOODEN_BUTTON => BlockToolClass::Axe,
        block::DIRT
        | block::GRASS
        | block::SAND
        | block::GRAVEL
        | block::SOUL_SAND
        | block::MYCELIUM
        | block::FARMLAND
        | block::CLAY
        | block::SNOW_BLOCK
        | block::SNOW_LAYER => BlockToolClass::Shovel,
        block::SPONGE | block::HAY_BLOCK => BlockToolClass::Hoe,
        block::WOOL => BlockToolClass::ShearsWool,
        block::LEAVES | block::LEAVES2 => BlockToolClass::ShearsLeaves,
        block::VINE => BlockToolClass::Vine,
        block::WEB => BlockToolClass::Web,
        _ => BlockToolClass::Other,
    }
}

/// Returns `(base_speed, is_effective_tool, can_harvest)` for a MC 1.8.9 `item_id` against `block_id`.
const fn tool_speed_for_block(block_id: u16, item_id: i16) -> (f64, bool, bool) {
    let class = block_tool_class(block_id);
    // Pickaxes: Wood=270 (2), Stone=274 (4), Iron=257 (6), Diamond=278 (8), Gold=285 (12)
    let pick_speed: Option<(f64, u8)> = match item_id {
        270 => Some((2.0, 0)),
        274 => Some((4.0, 1)),
        257 => Some((6.0, 2)),
        278 => Some((8.0, 3)),
        285 => Some((12.0, 0)),
        _ => None,
    };
    // Axes: Wood=271 (2), Stone=275 (4), Iron=258 (6), Diamond=279 (8), Gold=286 (12)
    let axe_speed: Option<f64> = match item_id {
        271 => Some(2.0),
        275 => Some(4.0),
        258 => Some(6.0),
        279 => Some(8.0),
        286 => Some(12.0),
        _ => None,
    };
    // Shovels: Wood=269 (2), Stone=273 (4), Iron=256 (6), Diamond=277 (8), Gold=284 (12)
    let shovel_speed: Option<f64> = match item_id {
        269 => Some(2.0),
        273 => Some(4.0),
        256 => Some(6.0),
        277 => Some(8.0),
        284 => Some(12.0),
        _ => None,
    };
    // Hoes: Wood=290 (2), Stone=291 (4), Iron=292 (6), Diamond=293 (8), Gold=294 (12)
    // (effective on sponge, hay blocks, and leaves on MC 1.16+ clients)
    let hoe_speed: Option<f64> = match item_id {
        290 => Some(2.0),
        291 => Some(4.0),
        292 => Some(6.0),
        293 => Some(8.0),
        294 => Some(12.0),
        _ => None,
    };
    let is_sword = matches!(item_id, 267 | 268 | 272 | 276 | 283);
    let is_shears = item_id == 359;

    match class {
        BlockToolClass::Pickaxe => {
            if let Some((spd, tier)) = pick_speed {
                let harvest_ok = match block_id {
                    block::OBSIDIAN => tier >= 3,
                    block::DIAMOND_BLOCK
                    | block::DIAMOND_ORE
                    | block::EMERALD_BLOCK
                    | block::EMERALD_ORE
                    | block::GOLD_BLOCK
                    | block::GOLD_ORE
                    | block::REDSTONE_ORE
                    | block::LIT_REDSTONE_ORE => tier >= 2,
                    block::IRON_BLOCK | block::IRON_ORE | block::LAPIS_BLOCK | block::LAPIS_ORE => {
                        tier >= 1
                    }
                    _ => true,
                };
                (spd, true, harvest_ok)
            } else {
                let requires_pick = matches!(
                    block_id,
                    block::OBSIDIAN
                        | block::ENDER_CHEST
                        | block::STONE
                        | block::COBBLESTONE
                        | block::MOSSY_COBBLESTONE
                        | block::END_STONE
                        | block::IRON_BLOCK
                        | block::DIAMOND_BLOCK
                        | block::EMERALD_BLOCK
                        | block::GOLD_BLOCK
                        | block::LAPIS_BLOCK
                        | block::REDSTONE_BLOCK
                        | block::COAL_BLOCK
                        | block::HARDENED_CLAY
                        | block::STAINED_HARDENED_CLAY
                        | block::SANDSTONE
                        | block::RED_SANDSTONE
                        | block::BRICK
                        | block::NETHER_BRICK
                        | block::NETHER_BRICK_FENCE
                        | block::STONE_BRICK
                        | block::STONE_SLAB
                        | block::DOUBLE_STONE_SLAB
                        | block::STONE_SLAB2
                        | block::DOUBLE_STONE_SLAB2
                        | block::STONE_STAIRS
                        | block::BRICK_STAIRS
                        | block::STONE_BRICK_STAIRS
                        | block::NETHER_BRICK_STAIRS
                        | block::SANDSTONE_STAIRS
                        | block::RED_SANDSTONE_STAIRS
                        | block::QUARTZ_BLOCK
                        | block::QUARTZ_STAIRS
                        | block::PRISMARINE
                        | block::FURNACE
                        | block::LIT_FURNACE
                        | block::DISPENSER
                        | block::DROPPER
                        | block::HOPPER
                        | block::ANVIL
                        | block::ENCHANTING_TABLE
                        | block::BREWING_STAND
                        | block::CAULDRON
                        | block::IRON_DOOR
                        | block::IRON_TRAPDOOR
                        | block::IRON_BARS
                        | block::COBBLESTONE_WALL
                        | block::MOB_SPAWNER
                        | block::COAL_ORE
                        | block::IRON_ORE
                        | block::GOLD_ORE
                        | block::DIAMOND_ORE
                        | block::EMERALD_ORE
                        | block::LAPIS_ORE
                        | block::REDSTONE_ORE
                        | block::LIT_REDSTONE_ORE
                        | block::QUARTZ_ORE
                        | block::NETHERRACK
                        | block::STONE_PRESSURE_PLATE
                        | block::LIGHT_WEIGHTED_PRESSURE_PLATE
                        | block::HEAVY_WEIGHTED_PRESSURE_PLATE
                );
                // MC 1.8.9 ItemSword only gives 1.5x on plants/leaves/vines/gourds, NOT stone/metal.
                (1.0, false, !requires_pick)
            }
        }
        BlockToolClass::Axe => {
            if let Some(spd) = axe_speed {
                (spd, true, true)
            } else if is_sword
                && matches!(
                    block_id,
                    block::PUMPKIN | block::LIT_PUMPKIN | block::MELON_BLOCK | block::COCOA
                )
            {
                (1.5, false, true)
            } else {
                (1.0, false, true)
            }
        }
        BlockToolClass::Shovel => {
            if let Some(spd) = shovel_speed {
                (spd, true, true)
            } else {
                (1.0, false, true)
            }
        }
        BlockToolClass::Hoe => {
            if let Some(spd) = hoe_speed {
                (spd, true, true)
            } else {
                (1.0, false, true)
            }
        }
        BlockToolClass::ShearsWool => {
            if is_shears {
                (5.0, true, true)
            } else {
                (1.0, false, true)
            }
        }
        BlockToolClass::ShearsLeaves => {
            if is_shears {
                (15.0, true, true)
            } else if let Some(spd) = hoe_speed {
                (spd, true, true)
            } else if is_sword {
                (1.5, false, true)
            } else {
                (1.0, false, true)
            }
        }
        BlockToolClass::Vine => {
            if is_shears {
                (5.0, true, true)
            } else if let Some(spd) = axe_speed {
                (spd, true, true)
            } else if is_sword {
                (1.5, false, true)
            } else {
                (1.0, false, true)
            }
        }
        BlockToolClass::Web => {
            if is_shears || is_sword {
                (15.0, true, true)
            } else {
                (1.0, false, false)
            }
        }
        BlockToolClass::Other => {
            if is_sword
                && matches!(
                    block_id,
                    block::PUMPKIN | block::LIT_PUMPKIN | block::MELON_BLOCK | block::COCOA
                )
            {
                (1.5, false, true)
            } else {
                (1.0, false, true)
            }
        }
    }
}

/// Computes the exact vanilla MC 1.8.9 minimum survival break time (in milliseconds) for `block_id`
/// given the player's actual held tool (`held_item_id`, where `None` falls back to tool-blind
/// [`min_break_time_ms`] and `Some(0)` means bare hand), Efficiency level, Haste level (`0` = none),
/// and Mining Fatigue level (`0` = none), with tight lag tolerance (`* 0.75`, min 1-tick slack).
pub fn expected_break_time_ms(
    block_id: u16,
    held_item_id: Option<i16>,
    efficiency_level: u8,
    haste_amplifier: u8,
    mining_fatigue_amplifier: u8,
) -> u64 {
    let hardness = block_hardness(block_id);
    if hardness < 0.0 {
        return u64::MAX;
    }
    if hardness == 0.0 {
        return 0;
    }

    let Some(item_id) = held_item_id else {
        let base_min_ms = min_break_time_ms(block_id);
        if base_min_ms == 0 {
            return 0;
        }
        // Gold/Diamond Pickaxe + Efficiency V + Haste I/II can legitimately instant-mine hardness 1.5 stone
        if mining_fatigue_amplifier == 0
            && haste_amplifier >= 1
            && matches!(
                block_id,
                block::STONE
                    | block::STONE_BRICK
                    | block::PRISMARINE
                    | block::STONE_STAIRS
                    | block::STONE_BRICK_STAIRS
            )
        {
            return 0;
        }
        let mut adjusted = base_min_ms as f64;
        if haste_amplifier > 0 {
            adjusted /= 1.0 + 0.2 * f64::from(haste_amplifier);
        }
        if mining_fatigue_amplifier > 0 {
            // Vanilla Mining Fatigue speed multiplier is 0.3^min(level, 4) (level 1..4+ -> 0.3..0.00081).
            let fatigue_mult = match mining_fatigue_amplifier {
                1 => 0.3_f64,
                2 => 0.09_f64,
                3 => 0.0027_f64,
                _ => 0.00081_f64,
            };
            adjusted /= fatigue_mult;
        }
        return adjusted.floor().max(0.0) as u64;
    };

    let (base_speed, is_effective, can_harvest) = tool_speed_for_block(block_id, item_id);
    let mut speed = if is_effective && efficiency_level > 0 {
        let eff = f64::from(efficiency_level);
        base_speed + eff * eff + 1.0
    } else {
        base_speed
    };

    if haste_amplifier > 0 {
        speed *= 1.0 + 0.2 * f64::from(haste_amplifier);
    }
    match mining_fatigue_amplifier {
        0 => {}
        1 => speed *= 0.3,
        2 => speed *= 0.09,
        3 => speed *= 0.0027,
        _ => speed *= 0.00081,
    }

    let divisor = if can_harvest { 30.0 } else { 100.0 };
    let damage_per_tick = speed / (hardness * divisor);
    if damage_per_tick >= 1.0 {
        return 0;
    }
    let ticks = (1.0 / damage_per_tick).ceil() as u64;
    let raw_ms = ticks.saturating_sub(1).saturating_mul(50);
    let tolerated = ((raw_ms as f64) * 0.75).floor() as u64;
    tolerated.min(raw_ms.saturating_sub(50))
}

/// Returns `true` ONLY when vanilla Minecraft breaks `block_id` in a single tick on dig start:
/// either `hardness == 0.0` (non-negative) or `damage_per_tick >= 1.0` after applying tool speed,
/// Efficiency, Haste, Mining Fatigue, and the `0.2x` airborne / `0.2x` underwater penalties.
///
/// Unlike [`expected_break_time_ms`] (which includes lag slack and returns `0` for 2-tick blocks),
/// this helper never misclassifies 2-tick blocks as instant-break.
/// `haste_amp` and `mining_fatigue_amp` use raw 0-indexed Minecraft potion amplifiers
/// (`None` = inactive, `Some(0)` = level I, `Some(1)` = level II, etc.).
pub fn is_vanilla_instant_break(
    block_id: u16,
    held_item_id: i16,
    efficiency_level: u8,
    haste_amp: Option<u8>,
    mining_fatigue_amp: Option<u8>,
    on_ground: bool,
    in_water: bool,
) -> bool {
    let hardness = block_hardness(block_id);
    if hardness < 0.0 {
        return false;
    }
    if hardness == 0.0 {
        return true;
    }

    let (base_speed, is_effective, can_harvest) = tool_speed_for_block(block_id, held_item_id);
    let mut speed = if is_effective && efficiency_level > 0 {
        let eff = f64::from(efficiency_level);
        base_speed + eff * eff + 1.0
    } else {
        base_speed
    };

    if let Some(amp) = haste_amp {
        speed *= 1.0 + 0.2 * f64::from(amp.saturating_add(1));
    }
    if let Some(amp) = mining_fatigue_amp {
        speed *= match amp {
            0 => 0.3,
            1 => 0.09,
            2 => 0.0027,
            _ => 0.00081,
        };
    }
    if in_water {
        speed *= 0.2;
    }
    if !on_ground {
        speed *= 0.2;
    }

    let divisor = if can_harvest { 30.0 } else { 100.0 };
    let damage_per_tick = speed / (hardness * divisor);
    damage_per_tick >= 1.0
}

/// Computes the exact vanilla Minecraft `Block::getPlayerRelativeBlockHardness`
/// per-tick mining damage applied to `block_id`.
///
/// - Returns `0.0` for survival-unbreakable blocks (`hardness < 0.0`: bedrock, barrier, portals, liquids, etc.).
/// - Returns `f64::INFINITY` for zero-hardness instant-break blocks (`hardness == 0.0`: TNT, torch, tall grass, flowers, fire, etc.).
/// - `held_item_id`: MC 1.8.9 item ID (`None` or `Some(0)` represents bare hand).
/// - `efficiency_level`: Efficiency enchantment level (`0` = none). Applied only when base `dig_speed > 1.0`.
/// - `haste_amplifier`: 1-indexed Haste level (`0` = none, `1` = Haste I / `1.2x`, `2` = Haste II / `1.4x`, ...).
/// - `fatigue_amplifier`: 1-indexed Mining Fatigue level (`0` = none, `1` = `0.3x`, `2` = `0.09x`, `3` = `0.0027x`, `4+` = `0.00081x`).
/// - `on_ground`: whether the player is grounded (`!on_ground` applies the `0.2x` airborne penalty).
/// - `in_water`: whether the player is submerged in water (`in_water && !has_aqua_affinity` applies the `0.2x` underwater penalty).
/// - `has_aqua_affinity`: whether the player has the Aqua Affinity enchantment (negates the underwater `0.2x` penalty).
#[allow(clippy::too_many_arguments)]
pub fn vanilla_break_damage_per_tick(
    block_id: u16,
    held_item_id: Option<i16>,
    efficiency_level: u8,
    haste_amplifier: u8,
    fatigue_amplifier: u8,
    on_ground: bool,
    in_water: bool,
    has_aqua_affinity: bool,
) -> f64 {
    const FATIGUE_MULTIPLIERS: [f64; 4] = [0.3, 0.09, 0.0027, 0.00081];

    let hardness = block_hardness(block_id);
    if hardness < 0.0 {
        return 0.0;
    }
    if hardness == 0.0 {
        return f64::INFINITY;
    }

    let item_id = held_item_id.unwrap_or(0);
    let (base_speed, _is_effective, can_harvest) = tool_speed_for_block(block_id, item_id);
    let mut dig_speed = base_speed;

    if dig_speed > 1.0 && efficiency_level > 0 {
        let eff = f64::from(efficiency_level);
        dig_speed += eff * eff + 1.0;
    }
    if haste_amplifier > 0 {
        dig_speed *= 1.0 + 0.2 * f64::from(haste_amplifier);
    }
    if fatigue_amplifier > 0 {
        let idx = usize::from(fatigue_amplifier.min(4) - 1);
        dig_speed *= FATIGUE_MULTIPLIERS[idx];
    }
    if in_water && !has_aqua_affinity {
        dig_speed *= 0.2;
    }
    if !on_ground {
        dig_speed *= 0.2;
    }

    let divisor = if can_harvest { 30.0 } else { 100.0 };
    dig_speed / hardness / divisor
}

/// Computes the exact vanilla Minecraft number of ticks needed to break `block_id`.
///
/// - Returns `0` when `damage >= 1.0` (instant break on tick 0 / `START`).
/// - Returns `u32::MAX` when `damage <= 0.0` (unbreakable).
/// - Otherwise returns `ceil(1.0 / damage)` with a tiny relative IEEE-754 rounding
///   guard (`1e-12`) so exact rational break times (e.g. `45.0` ticks) never round up by 1 tick.
#[allow(clippy::too_many_arguments)]
pub fn expected_break_ticks(
    block_id: u16,
    held_item_id: Option<i16>,
    efficiency_level: u8,
    haste_amplifier: u8,
    fatigue_amplifier: u8,
    on_ground: bool,
    in_water: bool,
    has_aqua_affinity: bool,
) -> u32 {
    let damage = vanilla_break_damage_per_tick(
        block_id,
        held_item_id,
        efficiency_level,
        haste_amplifier,
        fatigue_amplifier,
        on_ground,
        in_water,
        has_aqua_affinity,
    );
    if damage >= 1.0 - 1e-12 {
        return 0;
    }
    if damage <= 0.0 || !damage.is_finite() {
        return u32::MAX;
    }
    let raw_ticks = (1.0 / damage) * (1.0 - 1e-12);
    let ceil_ticks = raw_ticks.ceil();
    if ceil_ticks >= f64::from(u32::MAX) {
        u32::MAX
    } else {
        ceil_ticks as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WOOD_PICKAXE: i16 = 270;
    const STONE_PICKAXE: i16 = 274;
    const IRON_PICKAXE: i16 = 257;
    const DIAMOND_PICKAXE: i16 = 278;
    const GOLD_PICKAXE: i16 = 285;
    const SHEARS: i16 = 359;
    const DIAMOND_SWORD: i16 = 276;

    #[test]
    fn pickaxe_tiers_vs_bare_hand_on_stone_end_stone_and_obsidian() {
        // Stone (hardness 1.5): bare hand cannot harvest (/100), all pickaxes harvest (/30)
        assert_eq!(
            expected_break_ticks(block::STONE, None, 0, 0, 0, true, false, false),
            150
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(0), 0, 0, 0, true, false, false),
            150
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(WOOD_PICKAXE), 0, 0, 0, true, false, false),
            23
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(STONE_PICKAXE), 0, 0, 0, true, false, false),
            12
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(IRON_PICKAXE), 0, 0, 0, true, false, false),
            8
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(DIAMOND_PICKAXE), 0, 0, 0, true, false, false),
            6
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(GOLD_PICKAXE), 0, 0, 0, true, false, false),
            4
        );

        // End Stone (hardness 3.0): bare hand cannot harvest (/100), all pickaxes harvest (/30)
        assert_eq!(
            expected_break_ticks(block::END_STONE, None, 0, 0, 0, true, false, false),
            300
        );
        assert_eq!(
            expected_break_ticks(block::END_STONE, Some(WOOD_PICKAXE), 0, 0, 0, true, false, false),
            45
        );
        assert_eq!(
            expected_break_ticks(block::END_STONE, Some(STONE_PICKAXE), 0, 0, 0, true, false, false),
            23
        );
        assert_eq!(
            expected_break_ticks(block::END_STONE, Some(IRON_PICKAXE), 0, 0, 0, true, false, false),
            15
        );
        assert_eq!(
            expected_break_ticks(block::END_STONE, Some(DIAMOND_PICKAXE), 0, 0, 0, true, false, false),
            12
        );
        assert_eq!(
            expected_break_ticks(block::END_STONE, Some(GOLD_PICKAXE), 0, 0, 0, true, false, false),
            8
        );

        // Obsidian (hardness 50.0): only Diamond pickaxe (tier 3) harvests (/30); all others /100
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, None, 0, 0, 0, true, false, false),
            5000
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(WOOD_PICKAXE), 0, 0, 0, true, false, false),
            2500
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(STONE_PICKAXE), 0, 0, 0, true, false, false),
            1250
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(IRON_PICKAXE), 0, 0, 0, true, false, false),
            834
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(GOLD_PICKAXE), 0, 0, 0, true, false, false),
            417
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 0, true, false, false),
            188
        );
    }

    #[test]
    fn shears_efficiency_on_wool_and_instant_eff5() {
        // Wool (hardness 0.8, divisor 30 -> denom 24)
        // Bare hand: 1 / 24 -> 24 ticks
        assert_eq!(
            expected_break_ticks(block::WOOL, None, 0, 0, 0, true, false, false),
            24
        );
        // Unenchanted shears: 5 / 24 -> ceil(4.8) = 5 ticks
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 0, 0, 0, true, false, false),
            5
        );
        // Shears + Eff I: (5 + 1^2 + 1) / 24 = 7 / 24 -> ceil(3.4286) = 4 ticks
        let dmg_eff1 = vanilla_break_damage_per_tick(block::WOOL, Some(SHEARS), 1, 0, 0, true, false, false);
        assert!((dmg_eff1 - 7.0 / 24.0).abs() < 1e-12);
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 1, 0, 0, true, false, false),
            4
        );
        // Shears + Eff IV: (5 + 17) / 24 = 22 / 24 < 1.0 -> 2 ticks (NOT instant)
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 4, 0, 0, true, false, false),
            2
        );
        // Shears + Eff V: (5 + 26) / 24 = 31 / 24 >= 1.0 -> 0 ticks (instant break!)
        let dmg_eff5 = vanilla_break_damage_per_tick(block::WOOL, Some(SHEARS), 5, 0, 0, true, false, false);
        assert!(dmg_eff5 >= 1.0);
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 5, 0, 0, true, false, false),
            0
        );
        // Airborne or underwater breaks Shears + Eff V instant-mine: 6.2 / 24 -> 4 ticks
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 5, 0, 0, false, false, false),
            4
        );
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 5, 0, 0, true, true, false),
            4
        );
        // Aqua Affinity restores instant-mine underwater while grounded
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(SHEARS), 5, 0, 0, true, true, true),
            0
        );
        // Efficiency on wrong tool (Eff V diamond pickaxe on wool) does NOT apply (dig_speed == 1.0)
        assert_eq!(
            expected_break_ticks(block::WOOL, Some(DIAMOND_PICKAXE), 5, 0, 0, true, false, false),
            24
        );
        // Shears on leaves (instant) and cobweb (15 / 120 = 8 ticks); sword on cobweb (8 ticks) vs bare hand (400 ticks)
        assert_eq!(
            expected_break_ticks(block::LEAVES, Some(SHEARS), 0, 0, 0, true, false, false),
            0
        );
        assert_eq!(
            expected_break_ticks(block::WEB, Some(SHEARS), 0, 0, 0, true, false, false),
            8
        );
        assert_eq!(
            expected_break_ticks(block::WEB, Some(DIAMOND_SWORD), 0, 0, 0, true, false, false),
            8
        );
        assert_eq!(
            expected_break_ticks(block::WEB, None, 0, 0, 0, true, false, false),
            400
        );
    }

    #[test]
    fn airborne_and_underwater_exact_5x_penalty_and_aqua_affinity() {
        // Exact integer ground ticks verify exact 5x airborne, 5x underwater, and 25x combined penalties
        let cases: &[(u16, Option<i16>, u32)] = &[
            (block::STONE, None, 150),
            (block::END_STONE, None, 300),
            (block::END_STONE, Some(WOOD_PICKAXE), 45),
            (block::END_STONE, Some(IRON_PICKAXE), 15),
            (block::BED, None, 6),
            (block::WOOL, None, 24),
            (block::OBSIDIAN, None, 5000),
            (block::BOOKSHELF, None, 45),
        ];

        for &(block_id, tool, ground_ticks) in cases {
            let dmg_ground = vanilla_break_damage_per_tick(block_id, tool, 0, 0, 0, true, false, false);
            let dmg_air = vanilla_break_damage_per_tick(block_id, tool, 0, 0, 0, false, false, false);
            let dmg_water = vanilla_break_damage_per_tick(block_id, tool, 0, 0, 0, true, true, false);
            let dmg_water_aqua = vanilla_break_damage_per_tick(block_id, tool, 0, 0, 0, true, true, true);
            let dmg_air_water = vanilla_break_damage_per_tick(block_id, tool, 0, 0, 0, false, true, false);
            let dmg_air_water_aqua = vanilla_break_damage_per_tick(block_id, tool, 0, 0, 0, false, true, true);

            assert!((dmg_air - dmg_ground * 0.2).abs() < 1e-15);
            assert!((dmg_water - dmg_ground * 0.2).abs() < 1e-15);
            assert!((dmg_water_aqua - dmg_ground).abs() < 1e-15);
            assert!((dmg_air_water - dmg_ground * 0.04).abs() < 1e-15);
            assert!((dmg_air_water_aqua - dmg_ground * 0.2).abs() < 1e-15);

            assert_eq!(expected_break_ticks(block_id, tool, 0, 0, 0, true, false, false), ground_ticks);
            assert_eq!(expected_break_ticks(block_id, tool, 0, 0, 0, false, false, false), ground_ticks * 5);
            assert_eq!(expected_break_ticks(block_id, tool, 0, 0, 0, true, true, false), ground_ticks * 5);
            assert_eq!(expected_break_ticks(block_id, tool, 0, 0, 0, true, true, true), ground_ticks);
            assert_eq!(expected_break_ticks(block_id, tool, 0, 0, 0, false, true, false), ground_ticks * 25);
            assert_eq!(expected_break_ticks(block_id, tool, 0, 0, 0, false, true, true), ground_ticks * 5);
        }
    }

    #[test]
    fn haste2_eff3_diamond_pickaxe_on_end_stone_bedwars_staple() {
        // End Stone (hardness 3.0, divisor 30 -> denom 90)
        // Diamond pickaxe (8) + Eff III (3^2 + 1 = 10) = 18.0
        // Haste II (* 1.4) = 25.2 -> damage = 25.2 / 90.0 = 0.28 -> ceil(1 / 0.28) = 4 ticks
        let damage = vanilla_break_damage_per_tick(
            block::END_STONE,
            Some(DIAMOND_PICKAXE),
            3,
            2,
            0,
            true,
            false,
            false,
        );
        assert!((damage - 0.28).abs() < 1e-12);
        assert_eq!(
            expected_break_ticks(
                block::END_STONE,
                Some(DIAMOND_PICKAXE),
                3,
                2,
                0,
                true,
                false,
                false,
            ),
            4
        );
        // Airborne same setup: damage = 0.056 -> ceil(1 / 0.056) = 18 ticks
        assert_eq!(
            expected_break_ticks(
                block::END_STONE,
                Some(DIAMOND_PICKAXE),
                3,
                2,
                0,
                false,
                false,
                false,
            ),
            18
        );
        // Stone + Diamond Pickaxe + Eff V: Haste I = 2 ticks, Haste II = 0 ticks (instant)
        assert_eq!(
            expected_break_ticks(block::STONE, Some(DIAMOND_PICKAXE), 5, 1, 0, true, false, false),
            2
        );
        assert_eq!(
            expected_break_ticks(block::STONE, Some(DIAMOND_PICKAXE), 5, 2, 0, true, false, false),
            0
        );
    }

    #[test]
    fn mining_fatigue_exact_slowdown_on_bed_and_obsidian() {
        // Bed (hardness 0.2, bare hand, divisor 30 -> denom 6):
        // Base = 1/6 (6 ticks), Fatigue I = 0.3/6 = 0.05 (20 ticks), Fatigue II = 0.09/6 = 0.015 (67 ticks)
        let bed_base = vanilla_break_damage_per_tick(block::BED, None, 0, 0, 0, true, false, false);
        let bed_fat1 = vanilla_break_damage_per_tick(block::BED, None, 0, 0, 1, true, false, false);
        let bed_fat2 = vanilla_break_damage_per_tick(block::BED, None, 0, 0, 2, true, false, false);
        assert!((bed_fat1 - bed_base * 0.3).abs() < 1e-15);
        assert!((bed_fat2 - bed_base * 0.09).abs() < 1e-15);
        assert_eq!(expected_break_ticks(block::BED, None, 0, 0, 0, true, false, false), 6);
        assert_eq!(expected_break_ticks(block::BED, None, 0, 0, 1, true, false, false), 20);
        assert_eq!(expected_break_ticks(block::BED, None, 0, 0, 2, true, false, false), 67);
        assert_eq!(expected_break_ticks(block::BED, None, 0, 0, 3, true, false, false), 2223);
        assert_eq!(expected_break_ticks(block::BED, None, 0, 0, 4, true, false, false), 7408);
        // Amplifier > 4 clamps cleanly to level 4 (0.00081x) without panic
        assert_eq!(expected_break_ticks(block::BED, None, 0, 0, 255, true, false, false), 7408);

        // Obsidian (hardness 50.0, Diamond Pickaxe, divisor 30 -> denom 1500):
        // Base = 8/1500 (188 ticks), Fatigue I = 2.4/1500 = 0.0016 (625 ticks), Fatigue II = 0.72/1500 (2084 ticks)
        let obs_base = vanilla_break_damage_per_tick(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 0, true, false, false);
        let obs_fat1 = vanilla_break_damage_per_tick(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 1, true, false, false);
        let obs_fat2 = vanilla_break_damage_per_tick(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 2, true, false, false);
        assert!((obs_fat1 - obs_base * 0.3).abs() < 1e-15);
        assert!((obs_fat2 - obs_base * 0.09).abs() < 1e-15);
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 0, true, false, false),
            188
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 1, true, false, false),
            625
        );
        assert_eq!(
            expected_break_ticks(block::OBSIDIAN, Some(DIAMOND_PICKAXE), 0, 0, 2, true, false, false),
            2084
        );
    }

    #[test]
    fn instant_break_and_unbreakable_blocks() {
        // Instant-break blocks (hardness 0.0) always return +inf damage and 0 ticks,
        // even airborne, underwater, and under Mining Fatigue IV
        for block_id in [block::TNT, block::TORCH, block::TALLGRASS, block::YELLOW_FLOWER, block::FIRE, block::SLIME] {
            let dmg = vanilla_break_damage_per_tick(block_id, None, 0, 0, 4, false, true, false);
            assert!(dmg.is_infinite() && dmg.is_sign_positive());
            assert_eq!(
                expected_break_ticks(block_id, None, 0, 0, 4, false, true, false),
                0
            );
        }

        // Unbreakable blocks (hardness < 0.0) always return 0.0 damage and u32::MAX ticks,
        // even with Diamond Pickaxe + Eff V + Haste II
        for block_id in [
            block::BEDROCK,
            block::BARRIER,
            block::END_PORTAL,
            block::END_PORTAL_FRAME,
            block::WATER,
            block::LAVA,
        ] {
            let dmg = vanilla_break_damage_per_tick(block_id, Some(DIAMOND_PICKAXE), 5, 2, 0, true, false, false);
            assert_eq!(dmg, 0.0);
            assert_eq!(
                expected_break_ticks(block_id, Some(DIAMOND_PICKAXE), 5, 2, 0, true, false, false),
                u32::MAX
            );
        }
    }
}
