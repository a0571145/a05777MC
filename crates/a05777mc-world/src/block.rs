//! Minecraft 1.8.9 block ID constants, material properties, and name lookup helpers.

use crate::world::World;
use a05777mc_types::{BlockPos, BlockState, Direction};

pub const AIR: u16 = 0;
pub const STONE: u16 = 1;
pub const GRASS: u16 = 2;
pub const DIRT: u16 = 3;
pub const COBBLESTONE: u16 = 4;
pub const PLANKS: u16 = 5;
pub const SAPLING: u16 = 6;
pub const BEDROCK: u16 = 7;
pub const FLOWING_WATER: u16 = 8;
pub const WATER: u16 = 9;
pub const FLOWING_LAVA: u16 = 10;
pub const LAVA: u16 = 11;
pub const SAND: u16 = 12;
pub const GRAVEL: u16 = 13;
pub const GOLD_ORE: u16 = 14;
pub const IRON_ORE: u16 = 15;
pub const COAL_ORE: u16 = 16;
pub const LOG: u16 = 17;
pub const LEAVES: u16 = 18;
pub const SPONGE: u16 = 19;
pub const GLASS: u16 = 20;
pub const LAPIS_ORE: u16 = 21;
pub const LAPIS_BLOCK: u16 = 22;
pub const DISPENSER: u16 = 23;
pub const SANDSTONE: u16 = 24;
pub const NOTEBLOCK: u16 = 25;
pub const BED: u16 = 26;
pub const GOLDEN_RAIL: u16 = 27;
pub const DETECTOR_RAIL: u16 = 28;
pub const STICKY_PISTON: u16 = 29;
pub const WEB: u16 = 30;
pub const TALLGRASS: u16 = 31;
pub const DEADBUSH: u16 = 32;
pub const PISTON: u16 = 33;
pub const PISTON_HEAD: u16 = 34;
pub const WOOL: u16 = 35;
pub const PISTON_EXTENSION: u16 = 36;
pub const YELLOW_FLOWER: u16 = 37;
pub const RED_FLOWER: u16 = 38;
pub const BROWN_MUSHROOM: u16 = 39;
pub const RED_MUSHROOM: u16 = 40;
pub const GOLD_BLOCK: u16 = 41;
pub const IRON_BLOCK: u16 = 42;
pub const DOUBLE_STONE_SLAB: u16 = 43;
pub const STONE_SLAB: u16 = 44;
pub const BRICK: u16 = 45;
pub const TNT: u16 = 46;
pub const BOOKSHELF: u16 = 47;
pub const MOSSY_COBBLESTONE: u16 = 48;
pub const OBSIDIAN: u16 = 49;
pub const TORCH: u16 = 50;
pub const FIRE: u16 = 51;
pub const MOB_SPAWNER: u16 = 52;
pub const OAK_STAIRS: u16 = 53;
pub const CHEST: u16 = 54;
pub const REDSTONE_WIRE: u16 = 55;
pub const DIAMOND_ORE: u16 = 56;
pub const DIAMOND_BLOCK: u16 = 57;
pub const CRAFTING_TABLE: u16 = 58;
pub const WHEAT: u16 = 59;
pub const FARMLAND: u16 = 60;
pub const FURNACE: u16 = 61;
pub const LIT_FURNACE: u16 = 62;
pub const STANDING_SIGN: u16 = 63;
pub const WOODEN_DOOR: u16 = 64;
pub const LADDER: u16 = 65;
pub const RAIL: u16 = 66;
pub const STONE_STAIRS: u16 = 67;
pub const WALL_SIGN: u16 = 68;
pub const LEVER: u16 = 69;
pub const STONE_PRESSURE_PLATE: u16 = 70;
pub const IRON_DOOR: u16 = 71;
pub const WOODEN_PRESSURE_PLATE: u16 = 72;
pub const REDSTONE_ORE: u16 = 73;
pub const LIT_REDSTONE_ORE: u16 = 74;
pub const UNLIT_REDSTONE_TORCH: u16 = 75;
pub const REDSTONE_TORCH: u16 = 76;
pub const STONE_BUTTON: u16 = 77;
pub const SNOW_LAYER: u16 = 78;
pub const ICE: u16 = 79;
pub const SNOW_BLOCK: u16 = 80;
pub const CACTUS: u16 = 81;
pub const CLAY: u16 = 82;
pub const REEDS: u16 = 83;
pub const JUKEBOX: u16 = 84;
pub const FENCE: u16 = 85;
pub const PUMPKIN: u16 = 86;
pub const NETHERRACK: u16 = 87;
pub const SOUL_SAND: u16 = 88;
pub const GLOWSTONE: u16 = 89;
pub const PORTAL: u16 = 90;
pub const LIT_PUMPKIN: u16 = 91;
pub const CAKE: u16 = 92;
pub const UNPOWERED_REPEATER: u16 = 93;
pub const POWERED_REPEATER: u16 = 94;
pub const STAINED_GLASS: u16 = 95;
pub const TRAPDOOR: u16 = 96;
pub const MONSTER_EGG: u16 = 97;
pub const STONE_BRICK: u16 = 98;
pub const BROWN_MUSHROOM_BLOCK: u16 = 99;
pub const RED_MUSHROOM_BLOCK: u16 = 100;
pub const IRON_BARS: u16 = 101;
pub const GLASS_PANE: u16 = 102;
pub const MELON_BLOCK: u16 = 103;
pub const PUMPKIN_STEM: u16 = 104;
pub const MELON_STEM: u16 = 105;
pub const VINE: u16 = 106;
pub const FENCE_GATE: u16 = 107;
pub const BRICK_STAIRS: u16 = 108;
pub const STONE_BRICK_STAIRS: u16 = 109;
pub const MYCELIUM: u16 = 110;
pub const WATERLILY: u16 = 111;
pub const NETHER_BRICK: u16 = 112;
pub const NETHER_BRICK_FENCE: u16 = 113;
pub const NETHER_BRICK_STAIRS: u16 = 114;
pub const NETHER_WART: u16 = 115;
pub const ENCHANTING_TABLE: u16 = 116;
pub const BREWING_STAND: u16 = 117;
pub const CAULDRON: u16 = 118;
pub const END_PORTAL: u16 = 119;
pub const END_PORTAL_FRAME: u16 = 120;
pub const END_STONE: u16 = 121;
pub const DRAGON_EGG: u16 = 122;
pub const REDSTONE_LAMP: u16 = 123;
pub const LIT_REDSTONE_LAMP: u16 = 124;
pub const DOUBLE_WOODEN_SLAB: u16 = 125;
pub const WOODEN_SLAB: u16 = 126;
pub const COCOA: u16 = 127;
pub const SANDSTONE_STAIRS: u16 = 128;
pub const EMERALD_ORE: u16 = 129;
pub const ENDER_CHEST: u16 = 130;
pub const TRIPWIRE_HOOK: u16 = 131;
pub const TRIPWIRE: u16 = 132;
pub const EMERALD_BLOCK: u16 = 133;
pub const SPRUCE_STAIRS: u16 = 134;
pub const BIRCH_STAIRS: u16 = 135;
pub const JUNGLE_STAIRS: u16 = 136;
pub const COMMAND_BLOCK: u16 = 137;
pub const BEACON: u16 = 138;
pub const COBBLESTONE_WALL: u16 = 139;
pub const FLOWER_POT: u16 = 140;
pub const CARROTS: u16 = 141;
pub const POTATOES: u16 = 142;
pub const WOODEN_BUTTON: u16 = 143;
pub const SKULL: u16 = 144;
pub const ANVIL: u16 = 145;
pub const TRAPPED_CHEST: u16 = 146;
pub const LIGHT_WEIGHTED_PRESSURE_PLATE: u16 = 147;
pub const HEAVY_WEIGHTED_PRESSURE_PLATE: u16 = 148;
pub const UNPOWERED_COMPARATOR: u16 = 149;
pub const POWERED_COMPARATOR: u16 = 150;
pub const DAYLIGHT_DETECTOR: u16 = 151;
pub const REDSTONE_BLOCK: u16 = 152;
pub const QUARTZ_ORE: u16 = 153;
pub const HOPPER: u16 = 154;
pub const QUARTZ_BLOCK: u16 = 155;
pub const QUARTZ_STAIRS: u16 = 156;
pub const ACTIVATOR_RAIL: u16 = 157;
pub const DROPPER: u16 = 158;
pub const STAINED_HARDENED_CLAY: u16 = 159;
pub const STAINED_GLASS_PANE: u16 = 160;
pub const LEAVES2: u16 = 161;
pub const LOG2: u16 = 162;
pub const ACACIA_STAIRS: u16 = 163;
pub const DARK_OAK_STAIRS: u16 = 164;
pub const SLIME: u16 = 165;
pub const SLIME_BLOCK: u16 = SLIME;
pub const BARRIER: u16 = 166;
pub const IRON_TRAPDOOR: u16 = 167;
pub const PRISMARINE: u16 = 168;
pub const SEA_LANTERN: u16 = 169;
pub const HAY_BLOCK: u16 = 170;
pub const CARPET: u16 = 171;
pub const HARDENED_CLAY: u16 = 172;
pub const COAL_BLOCK: u16 = 173;
pub const PACKED_ICE: u16 = 174;
pub const DOUBLE_PLANT: u16 = 175;
pub const STANDING_BANNER: u16 = 176;
pub const WALL_BANNER: u16 = 177;
pub const DAYLIGHT_DETECTOR_INVERTED: u16 = 178;
pub const RED_SANDSTONE: u16 = 179;
pub const RED_SANDSTONE_STAIRS: u16 = 180;
pub const DOUBLE_STONE_SLAB2: u16 = 181;
pub const STONE_SLAB2: u16 = 182;
pub const SPRUCE_FENCE_GATE: u16 = 183;
pub const BIRCH_FENCE_GATE: u16 = 184;
pub const JUNGLE_FENCE_GATE: u16 = 185;
pub const DARK_OAK_FENCE_GATE: u16 = 186;
pub const ACACIA_FENCE_GATE: u16 = 187;
pub const SPRUCE_FENCE: u16 = 188;
pub const BIRCH_FENCE: u16 = 189;
pub const JUNGLE_FENCE: u16 = 190;
pub const DARK_OAK_FENCE: u16 = 191;
pub const ACACIA_FENCE: u16 = 192;
pub const SPRUCE_DOOR: u16 = 193;
pub const BIRCH_DOOR: u16 = 194;
pub const JUNGLE_DOOR: u16 = 195;
pub const ACACIA_DOOR: u16 = 196;
pub const DARK_OAK_DOOR: u16 = 197;

/// Returns `true` if the block ID represents a solid block that impedes movement.
pub const fn is_solid(block_id: u16) -> bool {
    !matches!(
        block_id,
        AIR | SAPLING
            | FLOWING_WATER
            | WATER
            | FLOWING_LAVA
            | LAVA
            | GOLDEN_RAIL
            | DETECTOR_RAIL
            | WEB
            | TALLGRASS
            | DEADBUSH
            | PISTON_EXTENSION
            | YELLOW_FLOWER
            | RED_FLOWER
            | BROWN_MUSHROOM
            | RED_MUSHROOM
            | TORCH
            | FIRE
            | REDSTONE_WIRE
            | WHEAT
            | STANDING_SIGN
            | RAIL
            | WALL_SIGN
            | LEVER
            | STONE_PRESSURE_PLATE
            | WOODEN_PRESSURE_PLATE
            | UNLIT_REDSTONE_TORCH
            | REDSTONE_TORCH
            | STONE_BUTTON
            | SNOW_LAYER
            | REEDS
            | PORTAL
            | PUMPKIN_STEM
            | MELON_STEM
            | VINE
            | NETHER_WART
            | END_PORTAL
            | TRIPWIRE_HOOK
            | TRIPWIRE
            | CARROTS
            | POTATOES
            | WOODEN_BUTTON
            | LIGHT_WEIGHTED_PRESSURE_PLATE
            | HEAVY_WEIGHTED_PRESSURE_PLATE
            | ACTIVATOR_RAIL
            | DOUBLE_PLANT
            | STANDING_BANNER
            | WALL_BANNER
    )
}

/// Returns `true` if light can pass through the block (either fully or partially).
pub const fn is_transparent(block_id: u16) -> bool {
    matches!(
        block_id,
        AIR | SAPLING
            | FLOWING_WATER
            | WATER
            | FLOWING_LAVA
            | LAVA
            | LEAVES
            | LEAVES2
            | GLASS
            | BED
            | GOLDEN_RAIL
            | DETECTOR_RAIL
            | WEB
            | TALLGRASS
            | DEADBUSH
            | PISTON_HEAD
            | PISTON_EXTENSION
            | YELLOW_FLOWER
            | RED_FLOWER
            | BROWN_MUSHROOM
            | RED_MUSHROOM
            | STONE_SLAB
            | WOODEN_SLAB
            | STONE_SLAB2
            | TORCH
            | FIRE
            | MOB_SPAWNER
            | OAK_STAIRS
            | STONE_STAIRS
            | BRICK_STAIRS
            | STONE_BRICK_STAIRS
            | NETHER_BRICK_STAIRS
            | SANDSTONE_STAIRS
            | SPRUCE_STAIRS
            | BIRCH_STAIRS
            | JUNGLE_STAIRS
            | QUARTZ_STAIRS
            | ACACIA_STAIRS
            | DARK_OAK_STAIRS
            | RED_SANDSTONE_STAIRS
            | CHEST
            | TRAPPED_CHEST
            | ENDER_CHEST
            | REDSTONE_WIRE
            | UNPOWERED_REPEATER
            | POWERED_REPEATER
            | UNPOWERED_COMPARATOR
            | POWERED_COMPARATOR
            | DAYLIGHT_DETECTOR
            | DAYLIGHT_DETECTOR_INVERTED
            | WHEAT
            | FARMLAND
            | STANDING_SIGN
            | WOODEN_DOOR
            | LADDER
            | RAIL
            | ACTIVATOR_RAIL
            | WALL_SIGN
            | LEVER
            | STONE_PRESSURE_PLATE
            | IRON_DOOR
            | WOODEN_PRESSURE_PLATE
            | LIGHT_WEIGHTED_PRESSURE_PLATE
            | HEAVY_WEIGHTED_PRESSURE_PLATE
            | UNLIT_REDSTONE_TORCH
            | REDSTONE_TORCH
            | STONE_BUTTON
            | WOODEN_BUTTON
            | SNOW_LAYER
            | ICE
            | CACTUS
            | REEDS
            | FENCE
            | NETHER_BRICK_FENCE
            | FENCE_GATE
            | COBBLESTONE_WALL
            | PORTAL
            | CAKE
            | STAINED_GLASS
            | TRAPDOOR
            | IRON_TRAPDOOR
            | IRON_BARS
            | GLASS_PANE
            | STAINED_GLASS_PANE
            | PUMPKIN_STEM
            | MELON_STEM
            | VINE
            | WATERLILY
            | NETHER_WART
            | ENCHANTING_TABLE
            | BREWING_STAND
            | CAULDRON
            | END_PORTAL
            | END_PORTAL_FRAME
            | DRAGON_EGG
            | COCOA
            | TRIPWIRE_HOOK
            | TRIPWIRE
            | BEACON
            | FLOWER_POT
            | CARROTS
            | POTATOES
            | SKULL
            | ANVIL
            | HOPPER
            | SLIME
            | BARRIER
            | CARPET
            | DOUBLE_PLANT
            | STANDING_BANNER
            | WALL_BANNER
            | SPRUCE_FENCE_GATE..=DARK_OAK_DOOR
    )
}

/// Returns the skylight attenuation (`0..=15`) of a block.
pub const fn light_opacity(block_id: u16) -> u8 {
    match block_id {
        AIR | SAPLING | GOLDEN_RAIL | DETECTOR_RAIL | ACTIVATOR_RAIL | TALLGRASS | DEADBUSH
        | PISTON_EXTENSION | YELLOW_FLOWER | RED_FLOWER | BROWN_MUSHROOM | RED_MUSHROOM
        | TORCH | FIRE | REDSTONE_WIRE | UNPOWERED_REPEATER | POWERED_REPEATER | WHEAT
        | STANDING_SIGN | LADDER | RAIL | WALL_SIGN | LEVER | STONE_PRESSURE_PLATE
        | WOODEN_PRESSURE_PLATE | LIGHT_WEIGHTED_PRESSURE_PLATE
        | HEAVY_WEIGHTED_PRESSURE_PLATE | UNLIT_REDSTONE_TORCH | REDSTONE_TORCH | STONE_BUTTON
        | WOODEN_BUTTON | SNOW_LAYER | REEDS | PORTAL | PUMPKIN_STEM | MELON_STEM | VINE
        | NETHER_WART | COCOA | TRIPWIRE_HOOK | TRIPWIRE | FLOWER_POT | CARROTS | POTATOES
        | SKULL | UNPOWERED_COMPARATOR | POWERED_COMPARATOR | DAYLIGHT_DETECTOR
        | DAYLIGHT_DETECTOR_INVERTED | GLASS | STAINED_GLASS | GLASS_PANE | STAINED_GLASS_PANE
        | IRON_BARS | BARRIER | CARPET | DOUBLE_PLANT | STANDING_BANNER | WALL_BANNER | FENCE
        | NETHER_BRICK_FENCE | FENCE_GATE | SPRUCE_FENCE_GATE..=ACACIA_FENCE | BEACON => 0,
        LEAVES | LEAVES2 | WEB => 1,
        FLOWING_WATER | WATER | ICE => 3,
        FLOWING_LAVA | LAVA => 15,
        _ if is_transparent(block_id) => 1,
        _ => 15,
    }
}

/// Returns the block-light emission level (`0..=15`) for MC 1.8.9 blocks.
pub const fn light_emission(block_id: u16) -> u8 {
    match block_id {
        FLOWING_LAVA | LAVA | FIRE | GLOWSTONE | LIT_PUMPKIN | LIT_REDSTONE_LAMP | BEACON
        | SEA_LANTERN | END_PORTAL => 15,
        TORCH => 14,
        LIT_FURNACE => 13,
        PORTAL => 11,
        LIT_REDSTONE_ORE => 9,
        REDSTONE_TORCH | ENDER_CHEST => 7,
        BROWN_MUSHROOM | BREWING_STAND | DRAGON_EGG | END_PORTAL_FRAME => 1,
        _ => 0,
    }
}

/// Returns the canonical Minecraft 1.8.9 registry name (e.g. `"minecraft:stone"`) for a block ID.
pub const fn block_name(block_id: u16) -> Option<&'static str> {
    match block_id {
        AIR => Some("minecraft:air"),
        STONE => Some("minecraft:stone"),
        GRASS => Some("minecraft:grass"),
        DIRT => Some("minecraft:dirt"),
        COBBLESTONE => Some("minecraft:cobblestone"),
        PLANKS => Some("minecraft:planks"),
        SAPLING => Some("minecraft:sapling"),
        BEDROCK => Some("minecraft:bedrock"),
        FLOWING_WATER => Some("minecraft:flowing_water"),
        WATER => Some("minecraft:water"),
        FLOWING_LAVA => Some("minecraft:flowing_lava"),
        LAVA => Some("minecraft:lava"),
        SAND => Some("minecraft:sand"),
        GRAVEL => Some("minecraft:gravel"),
        GOLD_ORE => Some("minecraft:gold_ore"),
        IRON_ORE => Some("minecraft:iron_ore"),
        COAL_ORE => Some("minecraft:coal_ore"),
        LOG => Some("minecraft:log"),
        LEAVES => Some("minecraft:leaves"),
        SPONGE => Some("minecraft:sponge"),
        GLASS => Some("minecraft:glass"),
        LAPIS_ORE => Some("minecraft:lapis_ore"),
        LAPIS_BLOCK => Some("minecraft:lapis_block"),
        DISPENSER => Some("minecraft:dispenser"),
        SANDSTONE => Some("minecraft:sandstone"),
        NOTEBLOCK => Some("minecraft:noteblock"),
        BED => Some("minecraft:bed"),
        GOLDEN_RAIL => Some("minecraft:golden_rail"),
        DETECTOR_RAIL => Some("minecraft:detector_rail"),
        STICKY_PISTON => Some("minecraft:sticky_piston"),
        WEB => Some("minecraft:web"),
        TALLGRASS => Some("minecraft:tallgrass"),
        DEADBUSH => Some("minecraft:deadbush"),
        PISTON => Some("minecraft:piston"),
        PISTON_HEAD => Some("minecraft:piston_head"),
        WOOL => Some("minecraft:wool"),
        PISTON_EXTENSION => Some("minecraft:piston_extension"),
        YELLOW_FLOWER => Some("minecraft:yellow_flower"),
        RED_FLOWER => Some("minecraft:red_flower"),
        BROWN_MUSHROOM => Some("minecraft:brown_mushroom"),
        RED_MUSHROOM => Some("minecraft:red_mushroom"),
        GOLD_BLOCK => Some("minecraft:gold_block"),
        IRON_BLOCK => Some("minecraft:iron_block"),
        DOUBLE_STONE_SLAB => Some("minecraft:double_stone_slab"),
        STONE_SLAB => Some("minecraft:stone_slab"),
        BRICK => Some("minecraft:brick_block"),
        TNT => Some("minecraft:tnt"),
        BOOKSHELF => Some("minecraft:bookshelf"),
        MOSSY_COBBLESTONE => Some("minecraft:mossy_cobblestone"),
        OBSIDIAN => Some("minecraft:obsidian"),
        TORCH => Some("minecraft:torch"),
        FIRE => Some("minecraft:fire"),
        MOB_SPAWNER => Some("minecraft:mob_spawner"),
        OAK_STAIRS => Some("minecraft:oak_stairs"),
        CHEST => Some("minecraft:chest"),
        REDSTONE_WIRE => Some("minecraft:redstone_wire"),
        DIAMOND_ORE => Some("minecraft:diamond_ore"),
        DIAMOND_BLOCK => Some("minecraft:diamond_block"),
        CRAFTING_TABLE => Some("minecraft:crafting_table"),
        WHEAT => Some("minecraft:wheat"),
        FARMLAND => Some("minecraft:farmland"),
        FURNACE => Some("minecraft:furnace"),
        LIT_FURNACE => Some("minecraft:lit_furnace"),
        STANDING_SIGN => Some("minecraft:standing_sign"),
        WOODEN_DOOR => Some("minecraft:wooden_door"),
        LADDER => Some("minecraft:ladder"),
        RAIL => Some("minecraft:rail"),
        STONE_STAIRS => Some("minecraft:stone_stairs"),
        WALL_SIGN => Some("minecraft:wall_sign"),
        LEVER => Some("minecraft:lever"),
        STONE_PRESSURE_PLATE => Some("minecraft:stone_pressure_plate"),
        IRON_DOOR => Some("minecraft:iron_door"),
        WOODEN_PRESSURE_PLATE => Some("minecraft:wooden_pressure_plate"),
        REDSTONE_ORE => Some("minecraft:redstone_ore"),
        LIT_REDSTONE_ORE => Some("minecraft:lit_redstone_ore"),
        UNLIT_REDSTONE_TORCH => Some("minecraft:unlit_redstone_torch"),
        REDSTONE_TORCH => Some("minecraft:redstone_torch"),
        STONE_BUTTON => Some("minecraft:stone_button"),
        SNOW_LAYER => Some("minecraft:snow_layer"),
        ICE => Some("minecraft:ice"),
        SNOW_BLOCK => Some("minecraft:snow"),
        CACTUS => Some("minecraft:cactus"),
        CLAY => Some("minecraft:clay"),
        REEDS => Some("minecraft:reeds"),
        JUKEBOX => Some("minecraft:jukebox"),
        FENCE => Some("minecraft:fence"),
        PUMPKIN => Some("minecraft:pumpkin"),
        NETHERRACK => Some("minecraft:netherrack"),
        SOUL_SAND => Some("minecraft:soul_sand"),
        GLOWSTONE => Some("minecraft:glowstone"),
        PORTAL => Some("minecraft:portal"),
        LIT_PUMPKIN => Some("minecraft:lit_pumpkin"),
        CAKE => Some("minecraft:cake"),
        UNPOWERED_REPEATER => Some("minecraft:unpowered_repeater"),
        POWERED_REPEATER => Some("minecraft:powered_repeater"),
        STAINED_GLASS => Some("minecraft:stained_glass"),
        TRAPDOOR => Some("minecraft:trapdoor"),
        MONSTER_EGG => Some("minecraft:monster_egg"),
        STONE_BRICK => Some("minecraft:stonebrick"),
        BROWN_MUSHROOM_BLOCK => Some("minecraft:brown_mushroom_block"),
        RED_MUSHROOM_BLOCK => Some("minecraft:red_mushroom_block"),
        IRON_BARS => Some("minecraft:iron_bars"),
        GLASS_PANE => Some("minecraft:glass_pane"),
        MELON_BLOCK => Some("minecraft:melon_block"),
        PUMPKIN_STEM => Some("minecraft:pumpkin_stem"),
        MELON_STEM => Some("minecraft:melon_stem"),
        VINE => Some("minecraft:vine"),
        FENCE_GATE => Some("minecraft:fence_gate"),
        BRICK_STAIRS => Some("minecraft:brick_stairs"),
        STONE_BRICK_STAIRS => Some("minecraft:stone_brick_stairs"),
        MYCELIUM => Some("minecraft:mycelium"),
        WATERLILY => Some("minecraft:waterlily"),
        NETHER_BRICK => Some("minecraft:nether_brick"),
        NETHER_BRICK_FENCE => Some("minecraft:nether_brick_fence"),
        NETHER_BRICK_STAIRS => Some("minecraft:nether_brick_stairs"),
        NETHER_WART => Some("minecraft:nether_wart"),
        ENCHANTING_TABLE => Some("minecraft:enchanting_table"),
        BREWING_STAND => Some("minecraft:brewing_stand"),
        CAULDRON => Some("minecraft:cauldron"),
        END_PORTAL => Some("minecraft:end_portal"),
        END_PORTAL_FRAME => Some("minecraft:end_portal_frame"),
        END_STONE => Some("minecraft:end_stone"),
        DRAGON_EGG => Some("minecraft:dragon_egg"),
        REDSTONE_LAMP => Some("minecraft:redstone_lamp"),
        LIT_REDSTONE_LAMP => Some("minecraft:lit_redstone_lamp"),
        DOUBLE_WOODEN_SLAB => Some("minecraft:double_wooden_slab"),
        WOODEN_SLAB => Some("minecraft:wooden_slab"),
        COCOA => Some("minecraft:cocoa"),
        SANDSTONE_STAIRS => Some("minecraft:sandstone_stairs"),
        EMERALD_ORE => Some("minecraft:emerald_ore"),
        ENDER_CHEST => Some("minecraft:ender_chest"),
        TRIPWIRE_HOOK => Some("minecraft:tripwire_hook"),
        TRIPWIRE => Some("minecraft:tripwire"),
        EMERALD_BLOCK => Some("minecraft:emerald_block"),
        SPRUCE_STAIRS => Some("minecraft:spruce_stairs"),
        BIRCH_STAIRS => Some("minecraft:birch_stairs"),
        JUNGLE_STAIRS => Some("minecraft:jungle_stairs"),
        COMMAND_BLOCK => Some("minecraft:command_block"),
        BEACON => Some("minecraft:beacon"),
        COBBLESTONE_WALL => Some("minecraft:cobblestone_wall"),
        FLOWER_POT => Some("minecraft:flower_pot"),
        CARROTS => Some("minecraft:carrots"),
        POTATOES => Some("minecraft:potatoes"),
        WOODEN_BUTTON => Some("minecraft:wooden_button"),
        SKULL => Some("minecraft:skull"),
        ANVIL => Some("minecraft:anvil"),
        TRAPPED_CHEST => Some("minecraft:trapped_chest"),
        LIGHT_WEIGHTED_PRESSURE_PLATE => Some("minecraft:light_weighted_pressure_plate"),
        HEAVY_WEIGHTED_PRESSURE_PLATE => Some("minecraft:heavy_weighted_pressure_plate"),
        UNPOWERED_COMPARATOR => Some("minecraft:unpowered_comparator"),
        POWERED_COMPARATOR => Some("minecraft:powered_comparator"),
        DAYLIGHT_DETECTOR => Some("minecraft:daylight_detector"),
        REDSTONE_BLOCK => Some("minecraft:redstone_block"),
        QUARTZ_ORE => Some("minecraft:quartz_ore"),
        HOPPER => Some("minecraft:hopper"),
        QUARTZ_BLOCK => Some("minecraft:quartz_block"),
        QUARTZ_STAIRS => Some("minecraft:quartz_stairs"),
        ACTIVATOR_RAIL => Some("minecraft:activator_rail"),
        DROPPER => Some("minecraft:dropper"),
        STAINED_HARDENED_CLAY => Some("minecraft:stained_hardened_clay"),
        STAINED_GLASS_PANE => Some("minecraft:stained_glass_pane"),
        LEAVES2 => Some("minecraft:leaves2"),
        LOG2 => Some("minecraft:log2"),
        ACACIA_STAIRS => Some("minecraft:acacia_stairs"),
        DARK_OAK_STAIRS => Some("minecraft:dark_oak_stairs"),
        SLIME => Some("minecraft:slime"),
        BARRIER => Some("minecraft:barrier"),
        IRON_TRAPDOOR => Some("minecraft:iron_trapdoor"),
        PRISMARINE => Some("minecraft:prismarine"),
        SEA_LANTERN => Some("minecraft:sea_lantern"),
        HAY_BLOCK => Some("minecraft:hay_block"),
        CARPET => Some("minecraft:carpet"),
        HARDENED_CLAY => Some("minecraft:hardened_clay"),
        COAL_BLOCK => Some("minecraft:coal_block"),
        PACKED_ICE => Some("minecraft:packed_ice"),
        DOUBLE_PLANT => Some("minecraft:double_plant"),
        STANDING_BANNER => Some("minecraft:standing_banner"),
        WALL_BANNER => Some("minecraft:wall_banner"),
        DAYLIGHT_DETECTOR_INVERTED => Some("minecraft:daylight_detector_inverted"),
        RED_SANDSTONE => Some("minecraft:red_sandstone"),
        RED_SANDSTONE_STAIRS => Some("minecraft:red_sandstone_stairs"),
        DOUBLE_STONE_SLAB2 => Some("minecraft:double_stone_slab2"),
        STONE_SLAB2 => Some("minecraft:stone_slab2"),
        SPRUCE_FENCE_GATE => Some("minecraft:spruce_fence_gate"),
        BIRCH_FENCE_GATE => Some("minecraft:birch_fence_gate"),
        JUNGLE_FENCE_GATE => Some("minecraft:jungle_fence_gate"),
        DARK_OAK_FENCE_GATE => Some("minecraft:dark_oak_fence_gate"),
        ACACIA_FENCE_GATE => Some("minecraft:acacia_fence_gate"),
        SPRUCE_FENCE => Some("minecraft:spruce_fence"),
        BIRCH_FENCE => Some("minecraft:birch_fence"),
        JUNGLE_FENCE => Some("minecraft:jungle_fence"),
        DARK_OAK_FENCE => Some("minecraft:dark_oak_fence"),
        ACACIA_FENCE => Some("minecraft:acacia_fence"),
        SPRUCE_DOOR => Some("minecraft:spruce_door"),
        BIRCH_DOOR => Some("minecraft:birch_door"),
        JUNGLE_DOOR => Some("minecraft:jungle_door"),
        ACACIA_DOOR => Some("minecraft:acacia_door"),
        DARK_OAK_DOOR => Some("minecraft:dark_oak_door"),
        _ => None,
    }
}

/// Resolves a block ID from a name such as `"stone"` or `"minecraft:stone"`.
pub fn block_id_by_name(name: &str) -> Option<u16> {
    let trimmed = name.trim().to_ascii_lowercase();
    let short = trimmed.strip_prefix("minecraft:").unwrap_or(&trimmed);
    match short {
        "air" => Some(AIR),
        "stone" => Some(STONE),
        "grass" => Some(GRASS),
        "dirt" => Some(DIRT),
        "cobblestone" => Some(COBBLESTONE),
        "planks" => Some(PLANKS),
        "sapling" => Some(SAPLING),
        "bedrock" => Some(BEDROCK),
        "flowing_water" => Some(FLOWING_WATER),
        "water" => Some(WATER),
        "flowing_lava" => Some(FLOWING_LAVA),
        "lava" => Some(LAVA),
        "sand" => Some(SAND),
        "gravel" => Some(GRAVEL),
        "gold_ore" => Some(GOLD_ORE),
        "iron_ore" => Some(IRON_ORE),
        "coal_ore" => Some(COAL_ORE),
        "log" => Some(LOG),
        "leaves" => Some(LEAVES),
        "sponge" => Some(SPONGE),
        "glass" => Some(GLASS),
        "lapis_ore" => Some(LAPIS_ORE),
        "lapis_block" => Some(LAPIS_BLOCK),
        "dispenser" => Some(DISPENSER),
        "sandstone" => Some(SANDSTONE),
        "noteblock" => Some(NOTEBLOCK),
        "bed" => Some(BED),
        "golden_rail" => Some(GOLDEN_RAIL),
        "detector_rail" => Some(DETECTOR_RAIL),
        "sticky_piston" => Some(STICKY_PISTON),
        "web" => Some(WEB),
        "tallgrass" => Some(TALLGRASS),
        "deadbush" => Some(DEADBUSH),
        "piston" => Some(PISTON),
        "piston_head" => Some(PISTON_HEAD),
        "wool" => Some(WOOL),
        "piston_extension" => Some(PISTON_EXTENSION),
        "yellow_flower" => Some(YELLOW_FLOWER),
        "red_flower" => Some(RED_FLOWER),
        "brown_mushroom" => Some(BROWN_MUSHROOM),
        "red_mushroom" => Some(RED_MUSHROOM),
        "gold_block" => Some(GOLD_BLOCK),
        "iron_block" => Some(IRON_BLOCK),
        "double_stone_slab" => Some(DOUBLE_STONE_SLAB),
        "stone_slab" => Some(STONE_SLAB),
        "brick_block" | "brick" => Some(BRICK),
        "tnt" => Some(TNT),
        "bookshelf" => Some(BOOKSHELF),
        "mossy_cobblestone" => Some(MOSSY_COBBLESTONE),
        "obsidian" => Some(OBSIDIAN),
        "torch" => Some(TORCH),
        "fire" => Some(FIRE),
        "mob_spawner" => Some(MOB_SPAWNER),
        "oak_stairs" => Some(OAK_STAIRS),
        "chest" => Some(CHEST),
        "redstone_wire" => Some(REDSTONE_WIRE),
        "diamond_ore" => Some(DIAMOND_ORE),
        "diamond_block" => Some(DIAMOND_BLOCK),
        "crafting_table" => Some(CRAFTING_TABLE),
        "wheat" => Some(WHEAT),
        "farmland" => Some(FARMLAND),
        "furnace" => Some(FURNACE),
        "lit_furnace" => Some(LIT_FURNACE),
        "standing_sign" => Some(STANDING_SIGN),
        "wooden_door" => Some(WOODEN_DOOR),
        "ladder" => Some(LADDER),
        "rail" => Some(RAIL),
        "stone_stairs" => Some(STONE_STAIRS),
        "wall_sign" => Some(WALL_SIGN),
        "lever" => Some(LEVER),
        "stone_pressure_plate" => Some(STONE_PRESSURE_PLATE),
        "iron_door" => Some(IRON_DOOR),
        "wooden_pressure_plate" => Some(WOODEN_PRESSURE_PLATE),
        "redstone_ore" => Some(REDSTONE_ORE),
        "lit_redstone_ore" => Some(LIT_REDSTONE_ORE),
        "unlit_redstone_torch" => Some(UNLIT_REDSTONE_TORCH),
        "redstone_torch" => Some(REDSTONE_TORCH),
        "stone_button" => Some(STONE_BUTTON),
        "snow_layer" => Some(SNOW_LAYER),
        "ice" => Some(ICE),
        "snow" | "snow_block" => Some(SNOW_BLOCK),
        "cactus" => Some(CACTUS),
        "clay" => Some(CLAY),
        "reeds" => Some(REEDS),
        "jukebox" => Some(JUKEBOX),
        "fence" => Some(FENCE),
        "pumpkin" => Some(PUMPKIN),
        "netherrack" => Some(NETHERRACK),
        "soul_sand" => Some(SOUL_SAND),
        "glowstone" => Some(GLOWSTONE),
        "portal" => Some(PORTAL),
        "lit_pumpkin" => Some(LIT_PUMPKIN),
        "cake" => Some(CAKE),
        "unpowered_repeater" => Some(UNPOWERED_REPEATER),
        "powered_repeater" => Some(POWERED_REPEATER),
        "stained_glass" => Some(STAINED_GLASS),
        "trapdoor" => Some(TRAPDOOR),
        "monster_egg" => Some(MONSTER_EGG),
        "stonebrick" | "stone_brick" => Some(STONE_BRICK),
        "brown_mushroom_block" => Some(BROWN_MUSHROOM_BLOCK),
        "red_mushroom_block" => Some(RED_MUSHROOM_BLOCK),
        "iron_bars" => Some(IRON_BARS),
        "glass_pane" => Some(GLASS_PANE),
        "melon_block" => Some(MELON_BLOCK),
        "pumpkin_stem" => Some(PUMPKIN_STEM),
        "melon_stem" => Some(MELON_STEM),
        "vine" => Some(VINE),
        "fence_gate" => Some(FENCE_GATE),
        "brick_stairs" => Some(BRICK_STAIRS),
        "stone_brick_stairs" => Some(STONE_BRICK_STAIRS),
        "mycelium" => Some(MYCELIUM),
        "waterlily" => Some(WATERLILY),
        "nether_brick" => Some(NETHER_BRICK),
        "nether_brick_fence" => Some(NETHER_BRICK_FENCE),
        "nether_brick_stairs" => Some(NETHER_BRICK_STAIRS),
        "nether_wart" => Some(NETHER_WART),
        "enchanting_table" => Some(ENCHANTING_TABLE),
        "brewing_stand" => Some(BREWING_STAND),
        "cauldron" => Some(CAULDRON),
        "end_portal" => Some(END_PORTAL),
        "end_portal_frame" => Some(END_PORTAL_FRAME),
        "end_stone" => Some(END_STONE),
        "dragon_egg" => Some(DRAGON_EGG),
        "redstone_lamp" => Some(REDSTONE_LAMP),
        "lit_redstone_lamp" => Some(LIT_REDSTONE_LAMP),
        "double_wooden_slab" => Some(DOUBLE_WOODEN_SLAB),
        "wooden_slab" => Some(WOODEN_SLAB),
        "cocoa" => Some(COCOA),
        "sandstone_stairs" => Some(SANDSTONE_STAIRS),
        "emerald_ore" => Some(EMERALD_ORE),
        "ender_chest" => Some(ENDER_CHEST),
        "tripwire_hook" => Some(TRIPWIRE_HOOK),
        "tripwire" => Some(TRIPWIRE),
        "emerald_block" => Some(EMERALD_BLOCK),
        "spruce_stairs" => Some(SPRUCE_STAIRS),
        "birch_stairs" => Some(BIRCH_STAIRS),
        "jungle_stairs" => Some(JUNGLE_STAIRS),
        "command_block" => Some(COMMAND_BLOCK),
        "beacon" => Some(BEACON),
        "cobblestone_wall" => Some(COBBLESTONE_WALL),
        "flower_pot" => Some(FLOWER_POT),
        "carrots" => Some(CARROTS),
        "potatoes" => Some(POTATOES),
        "wooden_button" => Some(WOODEN_BUTTON),
        "skull" => Some(SKULL),
        "anvil" => Some(ANVIL),
        "trapped_chest" => Some(TRAPPED_CHEST),
        "light_weighted_pressure_plate" => Some(LIGHT_WEIGHTED_PRESSURE_PLATE),
        "heavy_weighted_pressure_plate" => Some(HEAVY_WEIGHTED_PRESSURE_PLATE),
        "unpowered_comparator" => Some(UNPOWERED_COMPARATOR),
        "powered_comparator" => Some(POWERED_COMPARATOR),
        "daylight_detector" => Some(DAYLIGHT_DETECTOR),
        "redstone_block" => Some(REDSTONE_BLOCK),
        "quartz_ore" => Some(QUARTZ_ORE),
        "hopper" => Some(HOPPER),
        "quartz_block" => Some(QUARTZ_BLOCK),
        "quartz_stairs" => Some(QUARTZ_STAIRS),
        "activator_rail" => Some(ACTIVATOR_RAIL),
        "dropper" => Some(DROPPER),
        "stained_hardened_clay" => Some(STAINED_HARDENED_CLAY),
        "stained_glass_pane" => Some(STAINED_GLASS_PANE),
        "leaves2" => Some(LEAVES2),
        "log2" => Some(LOG2),
        "acacia_stairs" => Some(ACACIA_STAIRS),
        "dark_oak_stairs" => Some(DARK_OAK_STAIRS),
        "slime" | "slime_block" => Some(SLIME),
        "barrier" => Some(BARRIER),
        "iron_trapdoor" => Some(IRON_TRAPDOOR),
        "prismarine" => Some(PRISMARINE),
        "sea_lantern" => Some(SEA_LANTERN),
        "hay_block" => Some(HAY_BLOCK),
        "carpet" => Some(CARPET),
        "hardened_clay" | "terracotta" => Some(HARDENED_CLAY),
        "coal_block" => Some(COAL_BLOCK),
        "packed_ice" => Some(PACKED_ICE),
        "double_plant" => Some(DOUBLE_PLANT),
        "standing_banner" => Some(STANDING_BANNER),
        "wall_banner" => Some(WALL_BANNER),
        "daylight_detector_inverted" => Some(DAYLIGHT_DETECTOR_INVERTED),
        "red_sandstone" => Some(RED_SANDSTONE),
        "red_sandstone_stairs" => Some(RED_SANDSTONE_STAIRS),
        "double_stone_slab2" => Some(DOUBLE_STONE_SLAB2),
        "stone_slab2" => Some(STONE_SLAB2),
        "spruce_fence_gate" => Some(SPRUCE_FENCE_GATE),
        "birch_fence_gate" => Some(BIRCH_FENCE_GATE),
        "jungle_fence_gate" => Some(JUNGLE_FENCE_GATE),
        "dark_oak_fence_gate" => Some(DARK_OAK_FENCE_GATE),
        "acacia_fence_gate" => Some(ACACIA_FENCE_GATE),
        "spruce_fence" => Some(SPRUCE_FENCE),
        "birch_fence" => Some(BIRCH_FENCE),
        "jungle_fence" => Some(JUNGLE_FENCE),
        "dark_oak_fence" => Some(DARK_OAK_FENCE),
        "acacia_fence" => Some(ACACIA_FENCE),
        "spruce_door" => Some(SPRUCE_DOOR),
        "birch_door" => Some(BIRCH_DOOR),
        "jungle_door" => Some(JUNGLE_DOOR),
        "acacia_door" => Some(ACACIA_DOOR),
        "dark_oak_door" => Some(DARK_OAK_DOOR),
        _ => None,
    }
}

/// Returns `true` if `block_id` is a Minecraft bed (`ID 26`).
pub const fn is_bed(block_id: u16) -> bool {
    block_id == BED
}

/// Returns `true` if `block_id` is climbable (ladder or vine).
pub const fn is_climbable(block_id: u16) -> bool {
    matches!(block_id, LADDER | VINE)
}

/// Returns `true` if `block_id` is a liquid (water or lava).
pub const fn is_liquid(block_id: u16) -> bool {
    matches!(block_id, FLOWING_WATER | WATER | FLOWING_LAVA | LAVA)
}

/// Returns `true` if right-clicking `block_id` triggers an interactive block action
/// in Minecraft 1.8.9 (chests, beds, workstations, wooden doors/trapdoors/fence gates,
/// and redstone switches/music blocks).
pub const fn is_interactable(block_id: u16) -> bool {
    matches!(
        block_id,
        CHEST
            | ENDER_CHEST
            | TRAPPED_CHEST
            | BED
            | DISPENSER
            | CRAFTING_TABLE
            | FURNACE
            | LIT_FURNACE
            | ENCHANTING_TABLE
            | BREWING_STAND
            | BEACON
            | ANVIL
            | HOPPER
            | DROPPER
            | WOODEN_DOOR
            | TRAPDOOR
            | FENCE_GATE
            | SPRUCE_FENCE_GATE..=ACACIA_FENCE_GATE
            | SPRUCE_DOOR..=DARK_OAK_DOOR
            | NOTEBLOCK
            | LEVER
            | STONE_BUTTON
            | JUKEBOX
            | UNPOWERED_REPEATER
            | POWERED_REPEATER
            | WOODEN_BUTTON
            | UNPOWERED_COMPARATOR
            | POWERED_COMPARATOR
            | DAYLIGHT_DETECTOR
            | DAYLIGHT_DETECTOR_INVERTED
    )
}

/// Returns the base Minecraft 1.8.9 break time in milliseconds (`hardness * 1500 ms`;
/// `u64::MAX` for unbreakable blocks and liquids like Bedrock, Barrier, Water, and Lava).
pub const fn block_hardness_ms(block_id: u16) -> u64 {
    match block_id {
        AIR | SAPLING | TALLGRASS | DEADBUSH | YELLOW_FLOWER | RED_FLOWER | BROWN_MUSHROOM
        | RED_MUSHROOM | TNT | TORCH | FIRE | REDSTONE_WIRE | WHEAT | REDSTONE_TORCH
        | UNLIT_REDSTONE_TORCH | REEDS | WATERLILY | SLIME | DOUBLE_PLANT | CARROTS | POTATOES
        | PUMPKIN_STEM | MELON_STEM | NETHER_WART | TRIPWIRE | TRIPWIRE_HOOK
        | UNPOWERED_REPEATER | POWERED_REPEATER | UNPOWERED_COMPARATOR | POWERED_COMPARATOR
        | FLOWER_POT => 0,
        SNOW_LAYER | CARPET => 150,
        BED | LEAVES | LEAVES2 | VINE | COCOA | BROWN_MUSHROOM_BLOCK | RED_MUSHROOM_BLOCK
        | DAYLIGHT_DETECTOR | DAYLIGHT_DETECTOR_INVERTED => 300,
        GLASS | STAINED_GLASS | GLASS_PANE | STAINED_GLASS_PANE | GLOWSTONE | SEA_LANTERN
        | REDSTONE_LAMP | LIT_REDSTONE_LAMP => 450,
        LADDER | CACTUS | NETHERRACK => 600,
        DIRT | GRASS | SAND | GRAVEL | SOUL_SAND | CLAY | SPONGE | FARMLAND | ICE
        | SNOW_BLOCK | PACKED_ICE | MYCELIUM | HAY_BLOCK | LEVER | STONE_BUTTON
        | WOODEN_BUTTON | STONE_PRESSURE_PLATE | WOODEN_PRESSURE_PLATE
        | LIGHT_WEIGHTED_PRESSURE_PLATE | HEAVY_WEIGHTED_PRESSURE_PLATE | CAKE | BREWING_STAND
        | PISTON | STICKY_PISTON | PISTON_HEAD => 750,
        RAIL | GOLDEN_RAIL | DETECTOR_RAIL | ACTIVATOR_RAIL => 1050,
        MONSTER_EGG => 1125,
        WOOL | SANDSTONE | RED_SANDSTONE | NOTEBLOCK => 1200,
        STANDING_SIGN | WALL_SIGN | STANDING_BANNER | WALL_BANNER | SKULL | PUMPKIN
        | LIT_PUMPKIN | MELON_BLOCK => 1500,
        HARDENED_CLAY | STAINED_HARDENED_CLAY | QUARTZ_BLOCK | QUARTZ_STAIRS | PRISMARINE => 1875,
        STONE | STONE_SLAB | DOUBLE_STONE_SLAB | STONE_SLAB2 | DOUBLE_STONE_SLAB2 | STONE_BRICK
        | STONE_BRICK_STAIRS | SANDSTONE_STAIRS | RED_SANDSTONE_STAIRS | BOOKSHELF => 2250,
        COBBLESTONE | MOSSY_COBBLESTONE | COBBLESTONE_WALL | BRICK | BRICK_STAIRS
        | NETHER_BRICK | NETHER_BRICK_FENCE | NETHER_BRICK_STAIRS | PLANKS | LOG | LOG2 | FENCE
        | FENCE_GATE | SPRUCE_FENCE_GATE..=ACACIA_FENCE | WOODEN_SLAB | DOUBLE_WOODEN_SLAB
        | OAK_STAIRS | STONE_STAIRS | SPRUCE_STAIRS | BIRCH_STAIRS | JUNGLE_STAIRS
        | ACACIA_STAIRS | DARK_OAK_STAIRS | CHEST | TRAPPED_CHEST | CRAFTING_TABLE | JUKEBOX
        | CAULDRON => 3000,
        END_STONE | GOLD_ORE | IRON_ORE | COAL_ORE | LAPIS_ORE | DIAMOND_ORE | EMERALD_ORE
        | REDSTONE_ORE | LIT_REDSTONE_ORE | QUARTZ_ORE | GOLD_BLOCK | EMERALD_BLOCK
        | LAPIS_BLOCK | BEACON | HOPPER | WEB | WOODEN_DOOR | SPRUCE_DOOR..=DARK_OAK_DOOR
        | TRAPDOOR | DRAGON_EGG => 4500,
        FURNACE | LIT_FURNACE | DISPENSER | DROPPER => 5250,
        IRON_BLOCK | DIAMOND_BLOCK | REDSTONE_BLOCK | COAL_BLOCK | ANVIL | ENCHANTING_TABLE
        | IRON_DOOR | IRON_TRAPDOOR | IRON_BARS | MOB_SPAWNER => 7500,
        ENDER_CHEST => 33_750,
        OBSIDIAN => 75_000,
        BEDROCK | BARRIER | END_PORTAL | END_PORTAL_FRAME | PORTAL | COMMAND_BLOCK
        | PISTON_EXTENSION | FLOWING_WATER | WATER | FLOWING_LAVA | LAVA => u64::MAX,
        _ => 2250,
    }
}

/// Maps a BedWars/Minecraft color name (case-insensitive) to its MC 1.8.9 wool metadata (`0..=15`).
pub fn wool_meta_for_color(color_name: &str) -> u8 {
    match color_name.trim().to_ascii_lowercase().as_str() {
        "white" => 0,
        "orange" => 1,
        "magenta" => 2,
        "aqua" | "light_blue" | "lightblue" => 3,
        "yellow" => 4,
        "green" | "lime" => 5,
        "pink" => 6,
        "gray" | "grey" => 7,
        "light_gray" | "lightgray" | "silver" => 8,
        "cyan" => 9,
        "purple" => 10,
        "blue" => 11,
        "brown" => 12,
        "dark_green" | "darkgreen" => 13,
        "red" => 14,
        "black" => 15,
        _ => 0,
    }
}

/// Returns the MC 1.8.9 bed direction bits (`0..=3`) for a horizontal [`Direction`].
pub const fn bed_dir_bits(facing: Direction) -> u8 {
    match facing {
        Direction::South => 0,
        Direction::West => 1,
        Direction::North => 2,
        Direction::East => 3,
        Direction::Down | Direction::Up => 0,
    }
}

/// Places a 2-block Minecraft 1.8.9 Bed (`ID 26`) in `world`: foot at `foot_pos` (`meta = dir_bits`)
/// and head at `foot_pos.offset(horizontal_facing)` (`meta = dir_bits | 0x08`).
///
/// Vertical facings (`Direction::Up` / `Direction::Down`) are clamped to [`Direction::South`]
/// so the head position always matches `bed_dir_bits`.
pub fn place_bed_blocks(world: &World, foot_pos: BlockPos, facing: Direction) {
    let horizontal = match facing {
        Direction::North | Direction::South | Direction::East | Direction::West => facing,
        Direction::Down | Direction::Up => Direction::South,
    };
    let dir_bits = bed_dir_bits(horizontal);
    let head_pos = foot_pos.offset(horizontal);
    world.set_block(foot_pos, BlockState::new(BED, dir_bits));
    world.set_block(head_pos, BlockState::new(BED, dir_bits | 0x08));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tnt_slime_and_carpet_break_timings_match_1_8_9() {
        assert_eq!(block_hardness_ms(TNT), 0);
        assert_eq!(block_hardness_ms(46), 0);
        assert_eq!(block_hardness_ms(SLIME), 0);
        assert_eq!(block_hardness_ms(SLIME_BLOCK), 0);
        assert_eq!(block_hardness_ms(165), 0);
        assert_eq!(block_hardness_ms(CARPET), 150);
        assert_eq!(block_hardness_ms(171), 150);
        assert_eq!(block_hardness_ms(FURNACE), 5250);
        assert_eq!(block_hardness_ms(OBSIDIAN), 75_000);
        assert_eq!(block_hardness_ms(BEDROCK), u64::MAX);
    }

    #[test]
    fn is_interactable_covers_exact_1_8_9_blocks() {
        let expected_interactable: &[u16] = &[
            // Chests / EnderChest
            54, 130, 146,
            // Bed
            26,
            // Workstations / Containers
            23, 58, 61, 62, 116, 117, 138, 145, 154, 158,
            // Doors / Trapdoors / FenceGates
            64, 96, 107, 183, 184, 185, 186, 187, 193, 194, 195, 196, 197,
            // Redstone / Switches / Music
            25, 69, 77, 84, 93, 94, 143, 149, 150, 151, 178,
        ];

        for id in 0u16..=255 {
            let should_be = expected_interactable.contains(&id);
            assert_eq!(
                is_interactable(id),
                should_be,
                "is_interactable({id}) mismatch: expected {should_be}"
            );
        }

        // Spot-check common non-interactable blocks (including iron door/trapdoor)
        for non_interactive in [
            AIR,
            STONE,
            WOOL,
            END_STONE,
            OBSIDIAN,
            TNT,
            SLIME,
            CARPET,
            LADDER,
            GLASS,
            IRON_DOOR,
            IRON_TRAPDOOR,
        ] {
            assert!(!is_interactable(non_interactive));
        }
    }
}
