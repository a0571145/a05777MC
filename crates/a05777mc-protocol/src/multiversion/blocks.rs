//! Bidirectional `1.8.9` `(id << 4 | meta)` <-> exact Mojang flattened block state ID translation
//! across all protocol versions (`47..=778+`), backed by authoritative generated tables covering
//! all 26 Mojang registry/block-state epochs (`1.13` / `393` through `26.3+` / `777+`).

use crate::multiversion::generated;
use crate::multiversion::version::ProtocolVersion;
use a05777mc_types::BlockState;

pub use crate::multiversion::generated::block_connections::{
    BedPart, ChestType, DoorHalf, DoorHinge, HorizontalFacing, HorizontalNeswStrides, StairHalf,
    StairShape, WallSide, WallStrides, WireConnection,
};

/// Translates a canonical 1.8.9 [`BlockState`] to the target protocol's exact Mojang numeric block state ID.
///
/// - For `1.8.9 – 1.12.2` (`< 393`), returns the `(id << 4) | meta` legacy value directly.
/// - For `1.13+` (`>= 393`), performs an O(1) lookup into the compiled Mojang block state table
///   for `version.protocol`.
pub fn translate_block_state(state: BlockState, version: ProtocolVersion) -> i32 {
    if !version.uses_flattened_blocks() {
        return state.0 as i32;
    }
    generated::block_state_to_wire(version.protocol, state.0) as i32
}

/// Translates a modern numeric block state ID back into canonical 1.8.9 [`BlockState`].
///
/// - For `< 393`, clamps and wraps the raw legacy value directly.
/// - For `>= 393`, performs an O(log N) lookup (including neighbor-connected block state decoding).
pub fn reverse_block_state(wire_id: i32, version: ProtocolVersion) -> BlockState {
    if !version.uses_flattened_blocks() {
        return BlockState(wire_id.clamp(0, u16::MAX as i32) as u16);
    }
    if wire_id < 0 {
        return BlockState::new(1, 0);
    }
    BlockState(generated::wire_to_block_state(version.protocol, wire_id as u32))
}

/// Returns the canonical Minecraft namespaced block ID (`"minecraft:..."`) for a 1.8.9 [`BlockState`].
///
/// Uses modern `1.14+` canonical names (e.g. `"minecraft:red_wool"`, `"minecraft:yellow_terracotta"`,
/// `"minecraft:short_grass"`, `"minecraft:oak_sign"`). For version-exact names accounting for
/// `1.13`/`1.16`/`1.20.2` renames, see [`modern_block_name_for_version`].
pub const fn modern_block_name(state: BlockState) -> &'static str {
    let id = state.block_id();
    let meta = state.metadata();
    match id {
        0 => "minecraft:air",
        1 => match meta {
            1 => "minecraft:granite",
            2 => "minecraft:polished_granite",
            3 => "minecraft:diorite",
            4 => "minecraft:polished_diorite",
            5 => "minecraft:andesite",
            6 => "minecraft:polished_andesite",
            _ => "minecraft:stone",
        },
        2 => "minecraft:grass_block",
        3 => match meta {
            1 => "minecraft:coarse_dirt",
            2 => "minecraft:podzol",
            _ => "minecraft:dirt",
        },
        4 => "minecraft:cobblestone",
        5 => match meta {
            1 => "minecraft:spruce_planks",
            2 => "minecraft:birch_planks",
            3 => "minecraft:jungle_planks",
            4 => "minecraft:acacia_planks",
            5 => "minecraft:dark_oak_planks",
            _ => "minecraft:oak_planks",
        },
        6 => match meta & 0x07 {
            1 => "minecraft:spruce_sapling",
            2 => "minecraft:birch_sapling",
            3 => "minecraft:jungle_sapling",
            4 => "minecraft:acacia_sapling",
            5 => "minecraft:dark_oak_sapling",
            _ => "minecraft:oak_sapling",
        },
        7 => "minecraft:bedrock",
        8 | 9 => "minecraft:water",
        10 | 11 => "minecraft:lava",
        12 => if meta == 1 { "minecraft:red_sand" } else { "minecraft:sand" },
        13 => "minecraft:gravel",
        14 => "minecraft:gold_ore",
        15 => "minecraft:iron_ore",
        16 => "minecraft:coal_ore",
        17 => {
            let is_bark = ((meta >> 2) & 0x03) == 3;
            match (meta & 0x03, is_bark) {
                (0, false) => "minecraft:oak_log",
                (1, false) => "minecraft:spruce_log",
                (2, false) => "minecraft:birch_log",
                (_, false) => "minecraft:jungle_log",
                (0, true) => "minecraft:oak_wood",
                (1, true) => "minecraft:spruce_wood",
                (2, true) => "minecraft:birch_wood",
                (_, true) => "minecraft:jungle_wood",
            }
        }
        18 => match meta & 0x03 {
            1 => "minecraft:spruce_leaves",
            2 => "minecraft:birch_leaves",
            3 => "minecraft:jungle_leaves",
            _ => "minecraft:oak_leaves",
        },
        19 => if meta == 1 { "minecraft:wet_sponge" } else { "minecraft:sponge" },
        20 => "minecraft:glass",
        21 => "minecraft:lapis_ore",
        22 => "minecraft:lapis_block",
        23 => "minecraft:dispenser",
        24 => match meta {
            1 => "minecraft:chiseled_sandstone",
            2 => "minecraft:cut_sandstone",
            _ => "minecraft:sandstone",
        },
        25 => "minecraft:note_block",
        26 => "minecraft:red_bed",
        27 => "minecraft:powered_rail",
        28 => "minecraft:detector_rail",
        29 => "minecraft:sticky_piston",
        30 => "minecraft:cobweb",
        31 => match meta {
            1 => "minecraft:short_grass",
            2 => "minecraft:fern",
            _ => "minecraft:dead_bush",
        },
        32 => "minecraft:dead_bush",
        33 => "minecraft:piston",
        34 => "minecraft:piston_head",
        35 => wool_block_name(meta),
        36 => "minecraft:moving_piston",
        37 => "minecraft:dandelion",
        38 => match meta {
            1 => "minecraft:blue_orchid",
            2 => "minecraft:allium",
            3 => "minecraft:azure_bluet",
            4 => "minecraft:red_tulip",
            5 => "minecraft:orange_tulip",
            6 => "minecraft:white_tulip",
            7 => "minecraft:pink_tulip",
            8 => "minecraft:oxeye_daisy",
            _ => "minecraft:poppy",
        },
        39 => "minecraft:brown_mushroom",
        40 => "minecraft:red_mushroom",
        41 => "minecraft:gold_block",
        42 => "minecraft:iron_block",
        43 => match meta {
            8 => "minecraft:smooth_stone",
            9 => "minecraft:smooth_sandstone",
            15 => "minecraft:smooth_quartz",
            m => stone_slab_block_name(m & 0x07),
        },
        44 => stone_slab_block_name(meta & 0x07),
        45 => "minecraft:bricks",
        46 => "minecraft:tnt",
        47 => "minecraft:bookshelf",
        48 => "minecraft:mossy_cobblestone",
        49 => "minecraft:obsidian",
        50 => match meta {
            1..=4 => "minecraft:wall_torch",
            _ => "minecraft:torch",
        },
        51 => "minecraft:fire",
        52 => "minecraft:spawner",
        53 => "minecraft:oak_stairs",
        54 => "minecraft:chest",
        55 => "minecraft:redstone_wire",
        56 => "minecraft:diamond_ore",
        57 => "minecraft:diamond_block",
        58 => "minecraft:crafting_table",
        59 => "minecraft:wheat",
        60 => "minecraft:farmland",
        61 | 62 => "minecraft:furnace",
        63 => "minecraft:oak_sign",
        64 => "minecraft:oak_door",
        65 => "minecraft:ladder",
        66 => "minecraft:rail",
        67 => "minecraft:cobblestone_stairs",
        68 => "minecraft:oak_wall_sign",
        69 => "minecraft:lever",
        70 => "minecraft:stone_pressure_plate",
        71 => "minecraft:iron_door",
        72 => "minecraft:oak_pressure_plate",
        73 | 74 => "minecraft:redstone_ore",
        75 | 76 => match meta {
            1..=4 => "minecraft:redstone_wall_torch",
            _ => "minecraft:redstone_torch",
        },
        77 => "minecraft:stone_button",
        78 => "minecraft:snow",
        79 => "minecraft:ice",
        80 => "minecraft:snow_block",
        81 => "minecraft:cactus",
        82 => "minecraft:clay",
        83 => "minecraft:sugar_cane",
        84 => "minecraft:jukebox",
        85 => "minecraft:oak_fence",
        86 => if meta < 4 { "minecraft:carved_pumpkin" } else { "minecraft:pumpkin" },
        87 => "minecraft:netherrack",
        88 => "minecraft:soul_sand",
        89 => "minecraft:glowstone",
        90 => "minecraft:nether_portal",
        91 => "minecraft:jack_o_lantern",
        92 => "minecraft:cake",
        93 | 94 => "minecraft:repeater",
        95 => stained_glass_block_name(meta),
        96 => "minecraft:oak_trapdoor",
        97 => match meta {
            1 => "minecraft:infested_cobblestone",
            2 => "minecraft:infested_stone_bricks",
            3 => "minecraft:infested_mossy_stone_bricks",
            4 => "minecraft:infested_cracked_stone_bricks",
            5 => "minecraft:infested_chiseled_stone_bricks",
            _ => "minecraft:infested_stone",
        },
        98 => match meta {
            1 => "minecraft:mossy_stone_bricks",
            2 => "minecraft:cracked_stone_bricks",
            3 => "minecraft:chiseled_stone_bricks",
            _ => "minecraft:stone_bricks",
        },
        99 => if meta == 10 || meta == 15 {
            "minecraft:mushroom_stem"
        } else {
            "minecraft:brown_mushroom_block"
        },
        100 => if meta == 10 || meta == 15 {
            "minecraft:mushroom_stem"
        } else {
            "minecraft:red_mushroom_block"
        },
        101 => "minecraft:iron_bars",
        102 => "minecraft:glass_pane",
        103 => "minecraft:melon",
        104 => "minecraft:pumpkin_stem",
        105 => "minecraft:melon_stem",
        106 => "minecraft:vine",
        107 => "minecraft:oak_fence_gate",
        108 => "minecraft:brick_stairs",
        109 => "minecraft:stone_brick_stairs",
        110 => "minecraft:mycelium",
        111 => "minecraft:lily_pad",
        112 => "minecraft:nether_bricks",
        113 => "minecraft:nether_brick_fence",
        114 => "minecraft:nether_brick_stairs",
        115 => "minecraft:nether_wart",
        116 => "minecraft:enchanting_table",
        117 => "minecraft:brewing_stand",
        118 => if meta == 0 { "minecraft:cauldron" } else { "minecraft:water_cauldron" },
        119 => "minecraft:end_portal",
        120 => "minecraft:end_portal_frame",
        121 => "minecraft:end_stone",
        122 => "minecraft:dragon_egg",
        123 | 124 => "minecraft:redstone_lamp",
        125 | 126 => match meta & 0x07 {
            1 => "minecraft:spruce_slab",
            2 => "minecraft:birch_slab",
            3 => "minecraft:jungle_slab",
            4 => "minecraft:acacia_slab",
            5 => "minecraft:dark_oak_slab",
            _ => "minecraft:oak_slab",
        },
        127 => "minecraft:cocoa",
        128 => "minecraft:sandstone_stairs",
        129 => "minecraft:emerald_ore",
        130 => "minecraft:ender_chest",
        131 => "minecraft:tripwire_hook",
        132 => "minecraft:tripwire",
        133 => "minecraft:emerald_block",
        134 => "minecraft:spruce_stairs",
        135 => "minecraft:birch_stairs",
        136 => "minecraft:jungle_stairs",
        137 => "minecraft:command_block",
        138 => "minecraft:beacon",
        139 => if meta == 1 { "minecraft:mossy_cobblestone_wall" } else { "minecraft:cobblestone_wall" },
        140 => "minecraft:flower_pot",
        141 => "minecraft:carrots",
        142 => "minecraft:potatoes",
        143 => "minecraft:oak_button",
        144 => match meta & 0x07 {
            2..=5 => "minecraft:skeleton_wall_skull",
            _ => "minecraft:skeleton_skull",
        },
        145 => match (meta >> 2) & 0x03 {
            1 => "minecraft:chipped_anvil",
            2 => "minecraft:damaged_anvil",
            _ => "minecraft:anvil",
        },
        146 => "minecraft:trapped_chest",
        147 => "minecraft:light_weighted_pressure_plate",
        148 => "minecraft:heavy_weighted_pressure_plate",
        149 | 150 => "minecraft:comparator",
        151 | 178 => "minecraft:daylight_detector",
        152 => "minecraft:redstone_block",
        153 => "minecraft:nether_quartz_ore",
        154 => "minecraft:hopper",
        155 => match meta {
            1 => "minecraft:chiseled_quartz_block",
            2..=4 => "minecraft:quartz_pillar",
            _ => "minecraft:quartz_block",
        },
        156 => "minecraft:quartz_stairs",
        157 => "minecraft:activator_rail",
        158 => "minecraft:dropper",
        159 => terracotta_block_name(meta),
        160 => stained_glass_pane_block_name(meta),
        161 => if (meta & 0x01) == 1 { "minecraft:dark_oak_leaves" } else { "minecraft:acacia_leaves" },
        162 => {
            let is_bark = ((meta >> 2) & 0x03) == 3;
            match (meta & 0x01, is_bark) {
                (0, false) => "minecraft:acacia_log",
                (_, false) => "minecraft:dark_oak_log",
                (0, true) => "minecraft:acacia_wood",
                (_, true) => "minecraft:dark_oak_wood",
            }
        }
        163 => "minecraft:acacia_stairs",
        164 => "minecraft:dark_oak_stairs",
        165 => "minecraft:slime_block",
        166 => "minecraft:barrier",
        167 => "minecraft:iron_trapdoor",
        168 => match meta {
            1 => "minecraft:prismarine_bricks",
            2 => "minecraft:dark_prismarine",
            _ => "minecraft:prismarine",
        },
        169 => "minecraft:sea_lantern",
        170 => "minecraft:hay_block",
        171 => carpet_block_name(meta),
        172 => "minecraft:terracotta",
        173 => "minecraft:coal_block",
        174 => "minecraft:packed_ice",
        175 => match meta {
            1 => "minecraft:lilac",
            2 => "minecraft:tall_grass",
            3 => "minecraft:large_fern",
            4 => "minecraft:rose_bush",
            5 | 8..=15 => "minecraft:peony",
            _ => "minecraft:sunflower",
        },
        176 => "minecraft:white_banner",
        177 => "minecraft:white_wall_banner",
        179 => match meta {
            1 => "minecraft:chiseled_red_sandstone",
            2 => "minecraft:cut_red_sandstone",
            _ => "minecraft:red_sandstone",
        },
        180 => "minecraft:red_sandstone_stairs",
        181 => if meta == 8 { "minecraft:smooth_red_sandstone" } else { "minecraft:red_sandstone_slab" },
        182 => "minecraft:red_sandstone_slab",
        183 => "minecraft:spruce_fence_gate",
        184 => "minecraft:birch_fence_gate",
        185 => "minecraft:jungle_fence_gate",
        186 => "minecraft:dark_oak_fence_gate",
        187 => "minecraft:acacia_fence_gate",
        188 => "minecraft:spruce_fence",
        189 => "minecraft:birch_fence",
        190 => "minecraft:jungle_fence",
        191 => "minecraft:dark_oak_fence",
        192 => "minecraft:acacia_fence",
        193 => "minecraft:spruce_door",
        194 => "minecraft:birch_door",
        195 => "minecraft:jungle_door",
        196 => "minecraft:acacia_door",
        197 => "minecraft:dark_oak_door",
        _ => "minecraft:stone",
    }
}

/// Returns the version-exact Mojang namespaced block ID (`"minecraft:..."`) for `state` on `version`,
/// handling Mojang's historical block renames (`grass` vs `short_grass`, `sign` vs `oak_sign`,
/// `stone_slab` vs `smooth_stone_slab`, `cauldron` vs `water_cauldron`).
pub const fn modern_block_name_for_version(
    state: BlockState,
    version: ProtocolVersion,
) -> &'static str {
    let canonical = modern_block_name(state);
    let id = state.block_id();
    let meta = state.metadata();
    if version.protocol < 477 {
        match id {
            63 => return "minecraft:sign",
            68 => return "minecraft:wall_sign",
            43 if meta != 8 && meta != 9 && meta != 15 && (meta & 0x07) == 0 => {
                return "minecraft:stone_slab";
            }
            44 if (meta & 0x07) == 0 => return "minecraft:stone_slab",
            _ => {}
        }
    }
    if version.protocol < 755 && id == 118 {
        return "minecraft:cauldron";
    }
    if version.protocol < 765 && id == 31 && meta == 1 {
        return "minecraft:grass";
    }
    canonical
}

const fn stone_slab_block_name(kind: u8) -> &'static str {
    match kind {
        0 => "minecraft:smooth_stone_slab",
        1 => "minecraft:sandstone_slab",
        2 => "minecraft:petrified_oak_slab",
        3 => "minecraft:cobblestone_slab",
        4 => "minecraft:brick_slab",
        5 => "minecraft:stone_brick_slab",
        6 => "minecraft:nether_brick_slab",
        _ => "minecraft:quartz_slab",
    }
}

const fn wool_block_name(color: u8) -> &'static str {
    match color & 0x0F {
        0 => "minecraft:white_wool",
        1 => "minecraft:orange_wool",
        2 => "minecraft:magenta_wool",
        3 => "minecraft:light_blue_wool",
        4 => "minecraft:yellow_wool",
        5 => "minecraft:lime_wool",
        6 => "minecraft:pink_wool",
        7 => "minecraft:gray_wool",
        8 => "minecraft:light_gray_wool",
        9 => "minecraft:cyan_wool",
        10 => "minecraft:purple_wool",
        11 => "minecraft:blue_wool",
        12 => "minecraft:brown_wool",
        13 => "minecraft:green_wool",
        14 => "minecraft:red_wool",
        _ => "minecraft:black_wool",
    }
}

const fn stained_glass_block_name(color: u8) -> &'static str {
    match color & 0x0F {
        0 => "minecraft:white_stained_glass",
        1 => "minecraft:orange_stained_glass",
        2 => "minecraft:magenta_stained_glass",
        3 => "minecraft:light_blue_stained_glass",
        4 => "minecraft:yellow_stained_glass",
        5 => "minecraft:lime_stained_glass",
        6 => "minecraft:pink_stained_glass",
        7 => "minecraft:gray_stained_glass",
        8 => "minecraft:light_gray_stained_glass",
        9 => "minecraft:cyan_stained_glass",
        10 => "minecraft:purple_stained_glass",
        11 => "minecraft:blue_stained_glass",
        12 => "minecraft:brown_stained_glass",
        13 => "minecraft:green_stained_glass",
        14 => "minecraft:red_stained_glass",
        _ => "minecraft:black_stained_glass",
    }
}

const fn terracotta_block_name(color: u8) -> &'static str {
    match color & 0x0F {
        0 => "minecraft:white_terracotta",
        1 => "minecraft:orange_terracotta",
        2 => "minecraft:magenta_terracotta",
        3 => "minecraft:light_blue_terracotta",
        4 => "minecraft:yellow_terracotta",
        5 => "minecraft:lime_terracotta",
        6 => "minecraft:pink_terracotta",
        7 => "minecraft:gray_terracotta",
        8 => "minecraft:light_gray_terracotta",
        9 => "minecraft:cyan_terracotta",
        10 => "minecraft:purple_terracotta",
        11 => "minecraft:blue_terracotta",
        12 => "minecraft:brown_terracotta",
        13 => "minecraft:green_terracotta",
        14 => "minecraft:red_terracotta",
        _ => "minecraft:black_terracotta",
    }
}

const fn stained_glass_pane_block_name(color: u8) -> &'static str {
    match color & 0x0F {
        0 => "minecraft:white_stained_glass_pane",
        1 => "minecraft:orange_stained_glass_pane",
        2 => "minecraft:magenta_stained_glass_pane",
        3 => "minecraft:light_blue_stained_glass_pane",
        4 => "minecraft:yellow_stained_glass_pane",
        5 => "minecraft:lime_stained_glass_pane",
        6 => "minecraft:pink_stained_glass_pane",
        7 => "minecraft:gray_stained_glass_pane",
        8 => "minecraft:light_gray_stained_glass_pane",
        9 => "minecraft:cyan_stained_glass_pane",
        10 => "minecraft:purple_stained_glass_pane",
        11 => "minecraft:blue_stained_glass_pane",
        12 => "minecraft:brown_stained_glass_pane",
        13 => "minecraft:green_stained_glass_pane",
        14 => "minecraft:red_stained_glass_pane",
        _ => "minecraft:black_stained_glass_pane",
    }
}

const fn carpet_block_name(color: u8) -> &'static str {
    match color & 0x0F {
        0 => "minecraft:white_carpet",
        1 => "minecraft:orange_carpet",
        2 => "minecraft:magenta_carpet",
        3 => "minecraft:light_blue_carpet",
        4 => "minecraft:yellow_carpet",
        5 => "minecraft:lime_carpet",
        6 => "minecraft:pink_carpet",
        7 => "minecraft:gray_carpet",
        8 => "minecraft:light_gray_carpet",
        9 => "minecraft:cyan_carpet",
        10 => "minecraft:purple_carpet",
        11 => "minecraft:blue_carpet",
        12 => "minecraft:brown_carpet",
        13 => "minecraft:green_carpet",
        14 => "minecraft:red_carpet",
        _ => "minecraft:black_carpet",
    }
}

// ===========================================================================
// Neighbor-Connection Resolution Helpers (for `chunk_translator.rs`)
// ===========================================================================

/// Returns `true` if `block_id` is a 1.8.9 fence, iron bars, glass pane, or stained glass pane.
pub const fn is_horizontal_connectable(block_id: u16) -> bool {
    matches!(block_id, 85 | 101 | 102 | 113 | 160 | 188..=192)
}

/// Returns `true` if `block_id` is a 1.8.9 cobblestone / mossy cobblestone wall (`139`).
pub const fn is_wall(block_id: u16) -> bool {
    block_id == 139
}

/// Returns `true` if `block_id` is any 1.8.9 door (`64, 71, 193..=197`).
pub const fn is_door(block_id: u16) -> bool {
    matches!(block_id, 64 | 71 | 193..=197)
}

/// Returns `true` if `block_id` is a 1.8.9 chest (`54`) or trapped chest (`146`).
pub const fn is_chest(block_id: u16) -> bool {
    matches!(block_id, 54 | 146)
}

/// Returns `true` if `block_id` is any 1.8.9 stairs block.
pub const fn is_stairs(block_id: u16) -> bool {
    matches!(
        block_id,
        53 | 67 | 108 | 109 | 114 | 128 | 134..=136 | 156 | 163 | 164 | 180
    )
}

/// Returns `true` if `block_id` is any 1.8.9 fence gate (`107, 183..=187`).
pub const fn is_fence_gate(block_id: u16) -> bool {
    matches!(block_id, 107 | 183..=187)
}

/// Resolves the exact modern connected block state for fences, iron bars, glass panes, and
/// stained glass panes (`waterlogged=false`).
pub fn translate_connected_horizontal_block(
    state: BlockState,
    north: bool,
    east: bool,
    south: bool,
    west: bool,
    version: ProtocolVersion,
) -> Option<i32> {
    if !is_horizontal_connectable(state.block_id()) {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    generated::horizontal_nesw_state(
        version.protocol,
        state.block_id(),
        state.metadata(),
        north,
        east,
        south,
        west,
    )
    .map(|id| id as i32)
}

/// Resolves the exact modern connected block state for a cobblestone or mossy cobblestone wall (`139`).
///
/// Automatically uses boolean NESW properties for `1.13–1.15.2` and `none/low/tall` for `1.16+`.
pub fn translate_connected_wall(
    state: BlockState,
    north: WallSide,
    east: WallSide,
    south: WallSide,
    west: WallSide,
    up: bool,
    version: ProtocolVersion,
) -> Option<i32> {
    if !is_wall(state.block_id()) {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    Some(generated::wall_state(
        version.protocol,
        state.metadata(),
        north,
        east,
        south,
        west,
        up,
    ) as i32)
}

/// Merges 1.8.9 lower-half (`meta < 8`) and upper-half (`meta >= 8`) door metadata into the
/// exact modern door wire state ID for either half (`is_upper`).
pub fn translate_door_pair(
    block_id: u16,
    lower_meta: u8,
    upper_meta: u8,
    is_upper: bool,
    version: ProtocolVersion,
) -> Option<i32> {
    if !is_door(block_id) {
        return None;
    }
    if !version.uses_flattened_blocks() {
        let meta = if is_upper { upper_meta } else { lower_meta };
        return Some(BlockState::new(block_id, meta).0 as i32);
    }
    let facing = match lower_meta & 0x03 {
        0 => HorizontalFacing::East,
        1 => HorizontalFacing::South,
        2 => HorizontalFacing::West,
        _ => HorizontalFacing::North,
    };
    let open = (lower_meta & 0x04) != 0;
    let hinge = if (upper_meta & 0x01) != 0 {
        DoorHinge::Right
    } else {
        DoorHinge::Left
    };
    let powered = (upper_meta & 0x02) != 0;
    let half = if is_upper {
        DoorHalf::Upper
    } else {
        DoorHalf::Lower
    };
    generated::door_state(version.protocol, block_id, facing, half, hinge, open, powered)
        .map(|id| id as i32)
}

/// Resolves the exact modern block state for a chest (`54`) or trapped chest (`146`) with `chest_type`.
pub fn translate_connected_chest(
    state: BlockState,
    chest_type: ChestType,
    version: ProtocolVersion,
) -> Option<i32> {
    if !is_chest(state.block_id()) {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    let facing = match state.metadata() {
        3 => HorizontalFacing::South,
        4 => HorizontalFacing::West,
        5 => HorizontalFacing::East,
        _ => HorizontalFacing::North,
    };
    generated::chest_state(version.protocol, state.block_id(), facing, chest_type)
        .map(|id| id as i32)
}

/// Resolves the exact modern block state for any 1.8.9 stairs block with resolved corner `shape`.
pub fn translate_connected_stairs(
    state: BlockState,
    shape: StairShape,
    version: ProtocolVersion,
) -> Option<i32> {
    if !is_stairs(state.block_id()) {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    let meta = state.metadata();
    let facing = match meta & 0x03 {
        0 => HorizontalFacing::East,
        1 => HorizontalFacing::West,
        2 => HorizontalFacing::South,
        _ => HorizontalFacing::North,
    };
    let half = if (meta & 0x04) != 0 {
        StairHalf::Top
    } else {
        StairHalf::Bottom
    };
    generated::stair_state(version.protocol, state.block_id(), facing, half, shape)
        .map(|id| id as i32)
}

/// Resolves the exact modern block state for any 1.8.9 fence gate with resolved `in_wall` flag.
pub fn translate_connected_fence_gate(
    state: BlockState,
    in_wall: bool,
    version: ProtocolVersion,
) -> Option<i32> {
    if !is_fence_gate(state.block_id()) {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    let meta = state.metadata();
    let facing = match meta & 0x03 {
        0 => HorizontalFacing::South,
        1 => HorizontalFacing::West,
        2 => HorizontalFacing::North,
        _ => HorizontalFacing::East,
    };
    let open = (meta & 0x04) != 0;
    let powered = (meta & 0x08) != 0;
    generated::fence_gate_state(
        version.protocol,
        state.block_id(),
        facing,
        in_wall,
        open,
        powered,
    )
    .map(|id| id as i32)
}

/// Resolves the exact modern block state for a vine (`106`) with resolved `up` ceiling connection.
pub fn translate_connected_vine(
    state: BlockState,
    up: bool,
    version: ProtocolVersion,
) -> Option<i32> {
    if state.block_id() != 106 {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    let meta = state.metadata();
    Some(generated::vine_state(
        version.protocol,
        (meta & 0x04) != 0,
        (meta & 0x08) != 0,
        (meta & 0x01) != 0,
        (meta & 0x02) != 0,
        up,
    ) as i32)
}

/// Resolves the exact modern block state for `grass_block` (`2`), `podzol` (`3:2`), or `mycelium` (`110`)
/// with resolved `snowy` flag.
pub fn translate_connected_snowy(
    state: BlockState,
    snowy: bool,
    version: ProtocolVersion,
) -> Option<i32> {
    let is_snowy_block = matches!(state.block_id(), 2 | 110)
        || (state.block_id() == 3 && state.metadata() == 2);
    if !is_snowy_block {
        return None;
    }
    if !version.uses_flattened_blocks() {
        return Some(state.0 as i32);
    }
    generated::snowy_state(version.protocol, state.block_id(), state.metadata(), snowy)
        .map(|id| id as i32)
}

/// Resolves the exact modern block state for a colored bed (`color` in `0..=15`; `14` = red).
pub fn translate_colored_bed(color: u8, meta: u8, version: ProtocolVersion) -> i32 {
    if !version.uses_flattened_blocks() {
        return BlockState::new(26, meta).0 as i32;
    }
    let facing = match meta & 0x03 {
        0 => HorizontalFacing::South,
        1 => HorizontalFacing::West,
        2 => HorizontalFacing::North,
        _ => HorizontalFacing::East,
    };
    let occupied = (meta & 0x04) != 0;
    let part = if (meta & 0x08) != 0 {
        BedPart::Head
    } else {
        BedPart::Foot
    };
    generated::bed_state(version.protocol, color, facing, occupied, part) as i32
}

/// Resolves the exact modern block state for a standing (`176`) or wall (`177`) banner
/// given a modern `1.13+` dye color (`0 = white ..= 15 = black`) and 1.8.9 block metadata.
pub fn translate_colored_banner(
    block_id: u16,
    meta: u8,
    modern_color: u8,
    version: ProtocolVersion,
) -> i32 {
    if !version.uses_flattened_blocks() {
        return BlockState::new(block_id, meta).0 as i32;
    }
    let c = (modern_color & 0x0F) as i32;
    match block_id {
        176 => translate_block_state(BlockState::new(176, meta), version) + c * 16,
        177 => translate_block_state(BlockState::new(177, meta), version) + c * 4,
        _ => translate_block_state(BlockState::new(block_id, meta), version),
    }
}

/// Resolves the exact modern block state for a 1.8.9 Skull (`144`) given block metadata
/// (`1` = floor, `2..=5` = wall N/S/W/E), 1.8.9 `SkullType` (`0..=5`), and floor `Rot` (`0..=15`).
pub fn translate_skull_state(
    meta: u8,
    skull_type: u8,
    rot: u8,
    version: ProtocolVersion,
) -> i32 {
    if !version.uses_flattened_blocks() {
        return BlockState::new(144, meta).0 as i32;
    }
    // Mojang `Blocks.java` registers skull/head blocks in `SkullBlock.Types` order:
    // 0=skeleton, 1=wither_skeleton, 2=zombie, 3=player, 4=creeper, 5=dragon.
    // On `1.13–1.20.1` each type occupies 20 states (16 floor + 4 wall); on `1.20.2+` (`>= 764`)
    // the `powered` property doubles each type to 40 states (32 floor + 8 wall).
    let stype = skull_type.min(5) as i32;
    let stride = if version.protocol >= 764 { 40 } else { 20 };
    let facing_meta = meta & 0x07;
    if matches!(facing_meta, 2..=5) {
        translate_block_state(BlockState::new(144, facing_meta), version) + stype * stride
    } else {
        translate_block_state(BlockState::new(144, 1), version)
            + stype * stride
            + (rot & 0x0F) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_mojang_block_states_across_all_epochs() {
        struct GoldenBlockRow {
            ver: ProtocolVersion,
            bedrock: i32,
            oak_log_y: i32,
            oak_log_x: i32,
            oak_bark: i32,
            bed_foot: i32,
            bed_head: i32,
            red_wool: i32,
            obsidian: i32,
            torch: i32,
            wall_torch_e: i32,
            end_stone: i32,
        }

        // Exact Mojang blocks.json state IDs verified across 1.13 through 26.3!
        let cases = [
            GoldenBlockRow { ver: ProtocolVersion::V1_13, bedrock: 33, oak_log_y: 73, oak_log_x: 72, oak_bark: 109, bed_foot: 979, bed_head: 978, red_wool: 1097, obsidian: 1129, torch: 1130, wall_torch_e: 1134, end_stone: 4634 },
            GoldenBlockRow { ver: ProtocolVersion::V1_14, bedrock: 33, oak_log_y: 73, oak_log_x: 72, oak_bark: 109, bed_foot: 1279, bed_head: 1278, red_wool: 1397, obsidian: 1433, torch: 1434, wall_torch_e: 1438, end_stone: 5138 },
            GoldenBlockRow { ver: ProtocolVersion::V1_16_4, bedrock: 33, oak_log_y: 74, oak_log_x: 73, oak_bark: 110, bed_foot: 1280, bed_head: 1279, red_wool: 1398, obsidian: 1434, torch: 1435, wall_torch_e: 1439, end_stone: 5158 },
            GoldenBlockRow { ver: ProtocolVersion::V1_19, bedrock: 74, oak_log_y: 118, oak_log_x: 117, oak_bark: 165, bed_foot: 1510, bed_head: 1509, red_wool: 1652, obsidian: 1688, torch: 1689, wall_torch_e: 1693, end_stone: 5745 },
            GoldenBlockRow { ver: ProtocolVersion::V1_20, bedrock: 79, oak_log_y: 131, oak_log_x: 130, oak_bark: 190, bed_foot: 1919, bed_head: 1918, red_wool: 2061, obsidian: 2354, torch: 2355, wall_torch_e: 2359, end_stone: 7415 },
            GoldenBlockRow { ver: ProtocolVersion::V1_20_2, bedrock: 79, oak_log_y: 131, oak_log_x: 130, oak_bark: 190, bed_foot: 1919, bed_head: 1918, red_wool: 2061, obsidian: 2354, torch: 2355, wall_torch_e: 2359, end_stone: 7415 },
            GoldenBlockRow { ver: ProtocolVersion::V1_20_6, bedrock: 79, oak_log_y: 131, oak_log_x: 130, oak_bark: 190, bed_foot: 1919, bed_head: 1918, red_wool: 2061, obsidian: 2354, torch: 2355, wall_torch_e: 2359, end_stone: 7415 },
            GoldenBlockRow { ver: ProtocolVersion::V1_21_4, bedrock: 85, oak_log_y: 137, oak_log_x: 136, oak_bark: 202, bed_foot: 1962, bed_head: 1961, red_wool: 2104, obsidian: 2397, torch: 2398, wall_torch_e: 2402, end_stone: 8189 },
            GoldenBlockRow { ver: ProtocolVersion::V1_21_5, bedrock: 85, oak_log_y: 137, oak_log_x: 136, oak_bark: 202, bed_foot: 1962, bed_head: 1961, red_wool: 2107, obsidian: 2400, torch: 2401, wall_torch_e: 2405, end_stone: 8199 },
            GoldenBlockRow { ver: ProtocolVersion::V1_21_11, bedrock: 85, oak_log_y: 137, oak_log_x: 136, oak_bark: 202, bed_foot: 1962, bed_head: 1961, red_wool: 2107, obsidian: 3168, torch: 3169, wall_torch_e: 3173, end_stone: 9276 },
            GoldenBlockRow { ver: ProtocolVersion::V26_1, bedrock: 85, oak_log_y: 137, oak_log_x: 136, oak_bark: 202, bed_foot: 2162, bed_head: 2161, red_wool: 2307, obsidian: 3369, torch: 3370, wall_torch_e: 3374, end_stone: 9477 },
            GoldenBlockRow { ver: ProtocolVersion::V26_2, bedrock: 85, oak_log_y: 137, oak_log_x: 136, oak_bark: 202, bed_foot: 2162, bed_head: 2161, red_wool: 2307, obsidian: 3369, torch: 3370, wall_torch_e: 3374, end_stone: 9477 },
            GoldenBlockRow { ver: ProtocolVersion::V26_3, bedrock: 88, oak_log_y: 140, oak_log_x: 139, oak_bark: 211, bed_foot: 2261, bed_head: 2260, red_wool: 2423, obsidian: 4925, torch: 4926, wall_torch_e: 4930, end_stone: 11211 },
        ];

        for row in &cases {
            let ver = row.ver;
            assert_eq!(translate_block_state(BlockState::AIR, ver), 0, "air {ver}");
            assert_eq!(translate_block_state(BlockState::new(1, 0), ver), 1, "stone {ver}");
            assert_eq!(translate_block_state(BlockState::new(7, 0), ver), row.bedrock, "bedrock {ver}");
            assert_eq!(translate_block_state(BlockState::new(17, 0), ver), row.oak_log_y, "oak_log_y {ver}");
            assert_eq!(translate_block_state(BlockState::new(17, 4), ver), row.oak_log_x, "oak_log_x {ver}");
            assert_eq!(translate_block_state(BlockState::new(17, 12), ver), row.oak_bark, "oak_bark {ver}");
            assert_eq!(translate_block_state(BlockState::new(26, 0), ver), row.bed_foot, "red_bed foot {ver}");
            assert_eq!(translate_block_state(BlockState::new(26, 8), ver), row.bed_head, "red_bed head {ver}");
            assert_eq!(translate_block_state(BlockState::new(35, 14), ver), row.red_wool, "red_wool {ver}");
            assert_eq!(translate_block_state(BlockState::new(49, 0), ver), row.obsidian, "obsidian {ver}");
            assert_eq!(translate_block_state(BlockState::new(50, 5), ver), row.torch, "torch {ver}");
            assert_eq!(translate_block_state(BlockState::new(50, 1), ver), row.wall_torch_e, "wall_torch {ver}");
            assert_eq!(translate_block_state(BlockState::new(121, 0), ver), row.end_stone, "end_stone {ver}");
        }
    }

    #[test]
    fn block_mapping_round_trip_across_versions() {
        let samples = [
            BlockState::AIR,
            BlockState::new(1, 0),
            BlockState::new(2, 0),
            BlockState::new(4, 0),
            BlockState::new(5, 3),
            BlockState::new(7, 0),
            BlockState::new(12, 1),
            BlockState::new(20, 0),
            BlockState::new(26, 2),
            BlockState::new(26, 10),
            BlockState::new(35, 14),
            BlockState::new(49, 0),
            BlockState::new(50, 5),
            BlockState::new(50, 1),
            BlockState::new(57, 0),
            BlockState::new(95, 11),
            BlockState::new(121, 0),
            BlockState::new(133, 0),
            BlockState::new(159, 4),
            BlockState::new(166, 0),
            BlockState::new(167, 5),
            BlockState::new(169, 0),
            BlockState::new(171, 5),
            BlockState::new(69, 5),
            BlockState::new(77, 1),
            BlockState::new(139, 1),
        ];

        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_2,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            for &s in &samples {
                let wire = translate_block_state(s, ver);
                let rev = reverse_block_state(wire, ver);
                assert_eq!(rev, s, "mismatch for {s:?} on {ver}");
            }
        }
    }

    #[test]
    fn previously_missing_1_8_9_blocks_round_trip_without_stone_fallback() {
        let mut blocks = vec![
            BlockState::new(29, 0),
            BlockState::new(29, 9),
            BlockState::new(33, 0),
            BlockState::new(33, 8),
            BlockState::new(34, 0),
            BlockState::new(34, 10),
            BlockState::new(36, 0),
            BlockState::new(39, 0),
            BlockState::new(40, 0),
            BlockState::new(55, 0),
            BlockState::new(55, 15),
            BlockState::new(59, 0),
            BlockState::new(59, 7),
            BlockState::new(60, 0),
            BlockState::new(60, 7),
            BlockState::new(93, 0),
            BlockState::new(93, 12),
            BlockState::new(94, 4),
            BlockState::new(99, 14),
            BlockState::new(100, 15),
            BlockState::new(103, 0),
            BlockState::new(104, 5),
            BlockState::new(105, 7),
            BlockState::new(127, 8),
            BlockState::new(131, 4),
            BlockState::new(132, 1),
            BlockState::new(134, 3),
            BlockState::new(135, 5),
            BlockState::new(136, 7),
            BlockState::new(137, 0),
            BlockState::new(141, 7),
            BlockState::new(142, 3),
            BlockState::new(149, 4),
            BlockState::new(150, 8),
            BlockState::new(151, 15),
            BlockState::new(158, 9),
            BlockState::new(163, 2),
            BlockState::new(164, 6),
            BlockState::new(176, 8),
            BlockState::new(177, 5),
            BlockState::new(178, 3),
            BlockState::new(180, 4),
            BlockState::new(181, 0),
            BlockState::new(182, 8),
            BlockState::new(183, 0),
            BlockState::new(184, 4),
            BlockState::new(185, 2),
            BlockState::new(186, 6),
            BlockState::new(187, 3),
            BlockState::new(188, 0),
            BlockState::new(189, 0),
            BlockState::new(190, 0),
            BlockState::new(191, 0),
            BlockState::new(192, 0),
            BlockState::new(193, 9),
            BlockState::new(194, 2),
            BlockState::new(195, 8),
            BlockState::new(196, 4),
            BlockState::new(197, 11),
        ];
        for meta in 0..=6 {
            blocks.push(BlockState::new(92, meta));
        }
        for meta in 0..=5 {
            blocks.push(BlockState::new(97, meta));
            blocks.push(BlockState::new(125, meta));
        }
        for meta in 0..=3 {
            blocks.push(BlockState::new(115, meta));
        }
        for meta in 0..=2 {
            blocks.push(BlockState::new(179, meta));
        }

        for &s in &blocks {
            assert_ne!(
                modern_block_name(s),
                "minecraft:stone",
                "missing modern_block_name for {s:?}"
            );
            for ver in [
                ProtocolVersion::V1_13_2,
                ProtocolVersion::V1_16_4,
                ProtocolVersion::V1_20_4,
                ProtocolVersion::V1_21_4,
                ProtocolVersion::V26_3,
            ] {
                let wire = translate_block_state(s, ver);
                let rev = reverse_block_state(wire, ver);
                assert_eq!(rev, s, "round-trip failed for {s:?} on {ver}");
            }
        }
    }

    #[test]
    fn modern_block_names_are_valid_mojang_identifiers() {
        assert_eq!(modern_block_name(BlockState::new(35, 14)), "minecraft:red_wool");
        assert_eq!(modern_block_name(BlockState::new(95, 11)), "minecraft:blue_stained_glass");
        assert_eq!(modern_block_name(BlockState::new(159, 4)), "minecraft:yellow_terracotta");
        assert_eq!(modern_block_name(BlockState::new(160, 0)), "minecraft:white_stained_glass_pane");
        assert_eq!(modern_block_name(BlockState::new(171, 5)), "minecraft:lime_carpet");
        assert_eq!(modern_block_name(BlockState::new(36, 0)), "minecraft:moving_piston");
        assert_eq!(modern_block_name(BlockState::new(39, 0)), "minecraft:brown_mushroom");
        assert_eq!(modern_block_name(BlockState::new(40, 0)), "minecraft:red_mushroom");
        assert_eq!(modern_block_name(BlockState::new(137, 0)), "minecraft:command_block");
        assert_eq!(modern_block_name(BlockState::new(183, 0)), "minecraft:spruce_fence_gate");
        assert_eq!(modern_block_name(BlockState::new(187, 0)), "minecraft:acacia_fence_gate");
        assert_eq!(modern_block_name(BlockState::new(166, 0)), "minecraft:barrier");

        // Version-aware renames
        assert_eq!(
            modern_block_name_for_version(BlockState::new(31, 1), ProtocolVersion::V1_20_2),
            "minecraft:grass"
        );
        assert_eq!(
            modern_block_name_for_version(BlockState::new(31, 1), ProtocolVersion::V1_20_4),
            "minecraft:short_grass"
        );
        assert_eq!(
            modern_block_name_for_version(BlockState::new(63, 0), ProtocolVersion::V1_13),
            "minecraft:sign"
        );
        assert_eq!(
            modern_block_name_for_version(BlockState::new(63, 0), ProtocolVersion::V1_14),
            "minecraft:oak_sign"
        );
    }

    #[test]
    fn neighbor_connected_states_and_reverse_decoding() {
        for ver in [
            ProtocolVersion::V1_13,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V26_3,
        ] {
            // Unconnected fence matches direct table lookup
            let unconn = translate_connected_horizontal_block(
                BlockState::new(85, 0),
                false,
                false,
                false,
                false,
                ver,
            )
            .unwrap();
            assert_eq!(unconn, translate_block_state(BlockState::new(85, 0), ver));

            // Connected fence is distinct and still reverse-maps cleanly to oak_fence!
            let conn = translate_connected_horizontal_block(
                BlockState::new(85, 0),
                true,
                true,
                false,
                false,
                ver,
            )
            .unwrap();
            assert_ne!(conn, unconn);
            assert_eq!(reverse_block_state(conn, ver), BlockState::new(85, 0));

            // Wall connected states reverse-map cleanly for both 1.13 bool and 1.16+ enum
            let wall_conn = translate_connected_wall(
                BlockState::new(139, 1),
                WallSide::Low,
                WallSide::Tall,
                WallSide::None,
                WallSide::Low,
                true,
                ver,
            )
            .unwrap();
            assert_eq!(reverse_block_state(wall_conn, ver), BlockState::new(139, 1));

            // Door pair merging lower + upper halves
            let lower = translate_door_pair(64, 1 | 4, 8 | 1 | 2, false, ver).unwrap();
            let upper = translate_door_pair(64, 1 | 4, 8 | 1 | 2, true, ver).unwrap();
            assert_ne!(lower, upper);
            assert_eq!(reverse_block_state(lower, ver), BlockState::new(64, 5));
            assert_eq!(reverse_block_state(upper, ver), BlockState::new(64, 11));

            // Double chest & corner stairs
            let chest_l = translate_connected_chest(BlockState::new(54, 3), ChestType::Left, ver).unwrap();
            assert_eq!(reverse_block_state(chest_l, ver), BlockState::new(54, 3));

            let stair_in =
                translate_connected_stairs(BlockState::new(53, 5), StairShape::InnerLeft, ver)
                    .unwrap();
            assert_eq!(reverse_block_state(stair_in, ver), BlockState::new(53, 5));
        }
    }

    #[test]
    fn snowy_guard_on_legacy_and_banner_and_skull_state_strides() {
        // translate_connected_snowy must return None for non-snowy blocks even on 1.8.9!
        assert_eq!(
            translate_connected_snowy(BlockState::new(1, 0), true, ProtocolVersion::V1_8_9),
            None
        );
        assert_eq!(
            translate_connected_snowy(BlockState::new(3, 0), true, ProtocolVersion::V1_8_9),
            None
        );
        assert_eq!(
            translate_connected_snowy(BlockState::new(2, 0), true, ProtocolVersion::V1_8_9),
            Some(BlockState::new(2, 0).0 as i32)
        );
        assert_eq!(
            translate_connected_snowy(BlockState::new(3, 2), true, ProtocolVersion::V1_8_9),
            Some(BlockState::new(3, 2).0 as i32)
        );

        // Colored banners & skull types produce distinct non-default states across all epochs
        for ver in [
            ProtocolVersion::V1_13,
            ProtocolVersion::V1_14,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
            ProtocolVersion::V26_4_1,
        ] {
            let white_standing = translate_block_state(BlockState::new(176, 4), ver);
            let red_standing = translate_colored_banner(176, 4, 14, ver);
            assert_eq!(red_standing - white_standing, 14 * 16);

            let white_wall = translate_block_state(BlockState::new(177, 2), ver);
            let blue_wall = translate_colored_banner(177, 2, 11, ver);
            assert_eq!(blue_wall - white_wall, 11 * 4);

            let stride = if ver.protocol >= 764 { 40 } else { 20 };
            let skel_floor = translate_block_state(BlockState::new(144, 1), ver);
            let player_floor_rot5 = translate_skull_state(1, 3, 5, ver);
            assert_eq!(player_floor_rot5 - skel_floor, 3 * stride + 5);

            let skel_wall_n = translate_block_state(BlockState::new(144, 2), ver);
            let wither_wall_n = translate_skull_state(2, 1, 0, ver);
            assert_eq!(wither_wall_n - skel_wall_n, stride);
        }

        // Exact Mojang 26.4 / 26.4.1 block state IDs (shifted by +2117 states vs 26.3)
        for ver in [ProtocolVersion::V26_4, ProtocolVersion::V26_4_1] {
            assert_eq!(
                translate_block_state(BlockState::new(121, 0), ver),
                11624,
                "{ver} end_stone state ID"
            );
            assert_eq!(
                translate_block_state(BlockState::new(159, 0), ver),
                13624,
                "{ver} white_terracotta state ID"
            );
            assert_eq!(
                reverse_block_state(11624, ver),
                BlockState::new(121, 0)
            );
            assert_eq!(
                reverse_block_state(13624, ver),
                BlockState::new(159, 0)
            );
        }
    }
}
