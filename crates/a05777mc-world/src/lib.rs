//! Minecraft 1.8.9 block registry, chunk engine, world generators, Anvil `.mca` storage,
//! and player/entity state.

pub mod anvil;
pub mod bedwars_lobby_builder;
pub mod block;
pub mod chunk;
pub mod duels_lobby_builder;
pub mod duels_maps;
pub mod entity;
pub mod generator;
pub mod hypixel_importer;
pub mod lobby_builder;
pub mod manager;
pub mod map_builder;
pub mod original_maps;
pub mod schematic;
pub mod skywars_lobby_builder;
pub mod skywars_maps;
pub mod world;

pub use anvil::{chunk_from_nbt, chunk_to_nbt, AnvilError, AnvilStorage};
pub use chunk::{
    monotonic_ms, section_index, Chunk, ChunkBlockEntity, ChunkSection, NibbleArray, CHUNK_HEIGHT,
    NIBBLE_BYTES, NUM_SECTIONS, SECTION_SIZE, SECTION_VOLUME,
};
pub use entity::{EntityIdAllocator, PlayerInventory, PlayerState, PLAYER_INVENTORY_SLOTS};
pub use generator::{
    create_generator, create_generator_with_structures, EmptyGenerator, FlatGenerator,
    TerrainGenerator, VoidGenerator, WorldGenerator, SEA_LEVEL,
};
pub use manager::{ArenaChangeTracker, WorldManager};
pub use schematic::{Schematic, SchematicError};
pub use world::World;

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::{
        BlockPos, BlockState, ChunkPos, Difficulty, Dimension, GameMode, GameProfile, ItemStack,
        Location,
    };
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::Arc;

    #[test]
    fn block_registry_helpers() {
        assert_eq!(block::AIR, 0);
        assert_eq!(block::STONE, 1);
        assert_eq!(block::EMERALD_BLOCK, 133);

        assert!(block::is_solid(block::STONE));
        assert!(!block::is_solid(block::AIR));
        assert!(!block::is_solid(block::WATER));
        assert!(!block::is_solid(block::TORCH));

        assert!(!block::is_transparent(block::STONE));
        assert!(block::is_transparent(block::AIR));
        assert!(block::is_transparent(block::GLASS));
        assert!(block::is_transparent(block::LEAVES));

        assert_eq!(block::light_emission(block::GLOWSTONE), 15);
        assert_eq!(block::light_emission(block::TORCH), 14);
        assert_eq!(block::light_emission(block::STONE), 0);

        assert_eq!(block::block_name(block::STONE), Some("minecraft:stone"));
        assert_eq!(block::block_id_by_name("stone"), Some(block::STONE));
        assert_eq!(
            block::block_id_by_name("minecraft:stone"),
            Some(block::STONE)
        );
        assert_eq!(
            block::block_id_by_name("MINECRAFT:EMERALD_BLOCK"),
            Some(block::EMERALD_BLOCK)
        );
    }

    #[test]
    fn nibble_array_even_odd_indexing() {
        let mut arr = NibbleArray::new();
        arr.set(0, 0x05);
        arr.set(1, 0x0A);
        assert_eq!(arr.data[0], 0xA5);
        assert_eq!(arr.get(0), 0x05);
        assert_eq!(arr.get(1), 0x0A);

        arr.set(4095, 0x0F);
        assert_eq!(arr.get(4095), 0x0F);
        assert_eq!(arr.data[2047], 0xF0);
    }

    #[test]
    fn chunk_section_indexing_and_highest_solid() {
        let mut chunk = Chunk::new(ChunkPos::new(0, 0));
        let stone = BlockState::new(block::STONE, 0);
        let wool_red = BlockState::new(block::WOOL, 14);
        let torch = BlockState::new(block::TORCH, 5);

        assert_eq!(chunk.set_block(3, 18, 7, wool_red), BlockState::AIR);
        assert_eq!(chunk.get_block(3, 18, 7), wool_red);
        assert!(chunk.dirty);

        // Section 1 (y = 16..31), local y = 2 -> index (2 << 8) | (7 << 4) | 3
        let sec1 = chunk.sections[1].as_ref().unwrap();
        assert_eq!(sec1.non_air_count, 1);
        assert_eq!(sec1.blocks[(2 << 8) | (7 << 4) | 3], (35 << 4) | 14);

        // Place stone at y=64 and non-solid torch at y=65 -> highest_solid_y must be 64.
        chunk.set_block(5, 64, 9, stone);
        chunk.set_block(5, 65, 9, torch);
        assert_eq!(chunk.highest_solid_y(5, 9), Some(64));

        // Clearing the only block in section 1 drops the section cleanly.
        assert_eq!(chunk.set_block(3, 18, 7, BlockState::AIR), wool_red);
        assert!(chunk.sections[1].is_none());
    }

    #[test]
    fn exact_1_8_9_chunk_data_layout() {
        let mut chunk = Chunk::new(ChunkPos::new(2, -3));
        // Populate section 0 and section 4 (sparse bitmask: 0b0001_0001 = 0x0011).
        let bedrock = BlockState::new(block::BEDROCK, 0); // (7 << 4) | 0 = 0x0070
        let wool_blue = BlockState::new(block::WOOL, 11); // (35 << 4) | 11 = 0x023B

        chunk.set_block(1, 2, 3, bedrock); // section 0, idx = (2 << 8) | (3 << 4) | 1 = 561
        chunk.set_block(4, 65, 5, wool_blue); // section 4 (y=64+1), idx = (1 << 8) | (5 << 4) | 4 = 340
        chunk.set_biome(7, 9, 4); // Forest biome at z*16 + x = 9*16 + 7 = 151

        // Give distinct recognizable light values in section 0 and section 4.
        chunk.sections[0].as_mut().unwrap().block_light.set(561, 0x09);
        chunk.sections[4].as_mut().unwrap().block_light.set(340, 0x0C);
        chunk.sections[0].as_mut().unwrap().sky_light.set(561, 0x03);
        chunk.sections[4].as_mut().unwrap().sky_light.set(340, 0x0E);

        let (mask, payload) = chunk.encode_1_8_9_chunk_data(true, true);
        assert_eq!(mask, (1 << 0) | (1 << 4));

        // 2 present sections:
        // Block data: 2 * 8192 = 16384 bytes (0..16384)
        // Block light: 2 * 2048 = 4096 bytes (16384..20480)
        // Sky light: 2 * 2048 = 4096 bytes (20480..24576)
        // Biomes: 256 bytes (24576..24832)
        assert_eq!(payload.len(), 2 * (8192 + 2048 + 2048) + 256);

        // Verify section 0 block at index 561 -> byte offset 561 * 2 = 1122 (little-endian!)
        assert_eq!(
            u16::from_le_bytes([payload[561 * 2], payload[561 * 2 + 1]]),
            bedrock.0
        );

        // Verify section 4 block at index 340 -> byte offset 8192 + 340 * 2 (little-endian!)
        let sec4_block_off = 8192 + 340 * 2;
        assert_eq!(
            u16::from_le_bytes([payload[sec4_block_off], payload[sec4_block_off + 1]]),
            wool_blue.0
        );

        // Verify non-interleaved block light AFTER ALL block data:
        let sec0_bl_off = 16384 + (561 >> 1);
        assert_eq!((payload[sec0_bl_off] >> 4) & 0x0F, 0x09); // index 561 is odd -> high nibble

        let sec4_bl_off = 16384 + 2048 + (340 >> 1);
        assert_eq!(payload[sec4_bl_off] & 0x0F, 0x0C); // index 340 is even -> low nibble

        // Verify sky light AFTER ALL block light:
        let sec0_sl_off = 20480 + (561 >> 1);
        assert_eq!((payload[sec0_sl_off] >> 4) & 0x0F, 0x03);

        let sec4_sl_off = 20480 + 2048 + (340 >> 1);
        assert_eq!(payload[sec4_sl_off] & 0x0F, 0x0E);

        // Verify biome at the very end:
        assert_eq!(payload[24576 + 151], 4);

        // Verify Nether/End (sky_light = false) and non-continuous (biomes omitted):
        let (mask2, no_sky_no_biomes) = chunk.encode_1_8_9_chunk_data(false, false);
        assert_eq!(mask2, mask);
        assert_eq!(no_sky_no_biomes.len(), 2 * (8192 + 2048));

        // Verify chunk unload encoding:
        assert_eq!(Chunk::encode_1_8_9_unload(), (0, Vec::new()));
    }

    #[test]
    fn anvil_round_trip_and_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AnvilStorage::new(dir.path());

        let pos = ChunkPos::new(-1, -33);
        assert!(storage.load_chunk(pos).unwrap().is_none());

        let mut chunk = Chunk::new(pos);
        chunk.inhabited_time = 12345;
        chunk.set_biome(4, 8, 27);
        chunk.set_block(0, 0, 0, BlockState::new(block::BEDROCK, 0));
        chunk.set_block(5, 70, 6, BlockState::new(block::WOOL, 14));
        // Also test Add nibble support for a block ID > 255.
        chunk.set_block(7, 80, 9, BlockState::new(0x1AB, 3));
        chunk.recalculate_skylight();

        storage.save_chunk(&chunk).unwrap();

        let loaded = storage.load_chunk(pos).unwrap().expect("chunk should exist");
        assert_eq!(loaded.pos, pos);
        assert_eq!(loaded.inhabited_time, 12345);
        assert_eq!(loaded.get_biome(4, 8), 27);
        assert_eq!(loaded.get_block(0, 0, 0), BlockState::new(block::BEDROCK, 0));
        assert_eq!(loaded.get_block(5, 70, 6), BlockState::new(block::WOOL, 14));
        assert_eq!(loaded.get_block(7, 80, 9), BlockState::new(0x1AB, 3));
        assert!(!loaded.dirty);

        // Overwrite with more data across multiple sections and reload.
        let mut updated = loaded;
        for y in 16..64 {
            updated.set_block(y % 16, y, (y * 3) % 16, BlockState::new(block::STONE, 0));
        }
        storage.save_chunk(&updated).unwrap();

        let reloaded = storage.load_chunk(pos).unwrap().unwrap();
        for y in 16..64 {
            assert_eq!(
                reloaded.get_block(y % 16, y, (y * 3) % 16),
                BlockState::new(block::STONE, 0)
            );
        }
    }

    #[test]
    fn generators_are_deterministic_and_valid() {
        let flat = create_generator("flat", 0);
        assert_eq!(flat.level_type(), "flat");
        assert_eq!(flat.spawn_location(), Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true));
        let fc = flat.generate_chunk(ChunkPos::new(0, 0));
        assert_eq!(fc.get_block(3, 0, 4).block_id(), block::BEDROCK);
        assert_eq!(fc.get_block(3, 1, 4).block_id(), block::DIRT);
        assert_eq!(fc.get_block(3, 2, 4).block_id(), block::DIRT);
        assert_eq!(fc.get_block(3, 3, 4).block_id(), block::GRASS);
        assert_eq!(fc.get_block(3, 4, 4), BlockState::AIR);

        let void_gen = create_generator("void", 0);
        assert_eq!(void_gen.level_type(), "default");
        assert_eq!(
            void_gen.spawn_location(),
            Location::new(0.5, 64.0, 0.5, 0.0, 0.0, true)
        );
        // 3x3 pad at x=-1..=1, z=-1..=1 spans chunks (0,0), (-1,0), (0,-1), (-1,-1).
        assert_eq!(
            void_gen
                .generate_chunk(ChunkPos::new(0, 0))
                .get_block(0, 63, 0)
                .block_id(),
            block::STONE
        );
        assert_eq!(
            void_gen
                .generate_chunk(ChunkPos::new(-1, -1))
                .get_block(15, 63, 15)
                .block_id(),
            block::STONE
        );

        let t1 = create_generator("default", 42);
        let t2 = create_generator("terrain", 42);
        let c1 = t1.generate_chunk(ChunkPos::new(3, -2));
        let c2 = t2.generate_chunk(ChunkPos::new(3, -2));
        assert_eq!(c1, c2);
        assert_eq!(c1.get_block(0, 0, 0).block_id(), block::BEDROCK);
    }

    #[test]
    fn world_block_ops_dirty_save_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AnvilStorage::new(dir.path());
        let gen = create_generator("flat", 0);
        let world = World::new(
            "world",
            gen,
            Some(storage),
            Difficulty::Normal,
            Dimension::Overworld,
        );

        assert_eq!(world.level_type(), "flat");
        assert_eq!(world.difficulty(), Difficulty::Normal);
        assert_eq!(world.dimension(), Dimension::Overworld);
        assert_eq!(world.loaded_chunk_count(), 0);

        let pos = BlockPos::new(-5, 4, 18);
        assert_eq!(world.get_block(pos), BlockState::AIR);
        assert_eq!(world.loaded_chunk_count(), 1);

        let prev = world.set_block(pos, BlockState::new(block::DIAMOND_BLOCK, 0));
        assert_eq!(prev, BlockState::AIR);
        assert_eq!(world.get_block(pos), BlockState::new(block::DIAMOND_BLOCK, 0));

        // Save all dirty chunks and unload.
        assert_eq!(world.save_all_dirty().unwrap(), 1);
        assert_eq!(world.save_all_dirty().unwrap(), 0);
        assert!(world.unload_chunk(pos.chunk_pos()).unwrap());
        assert_eq!(world.loaded_chunk_count(), 0);

        // Recreate world backed by same Anvil dir -> modified block persists!
        let world2 = World::new(
            "world",
            create_generator("flat", 0),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Hard,
            Dimension::Overworld,
        );
        assert_eq!(world2.get_block(pos), BlockState::new(block::DIAMOND_BLOCK, 0));

        let (mask, data) = world2.get_or_load_chunk_payload_1_8_9(pos.chunk_pos(), true);
        assert_ne!(mask, 0);
        assert!(!data.is_empty());

        world2.set_time_of_day(23999);
        world2.tick_time();
        assert_eq!(world2.world_age(), 1);
        assert_eq!(world2.time_of_day(), 0);
    }

    #[test]
    fn entity_id_inventory_and_player_state() {
        let alloc = EntityIdAllocator::new();
        assert_eq!(alloc.allocate().0, 1);
        assert_eq!(alloc.allocate().0, 2);

        let mut inv = PlayerInventory::new();
        assert!(inv.give_item(ItemStack::new(1, 50, 0)));
        // Stacks up to 64 in hotbar slot 0 (window slot 36), remainder (6) goes to slot 37.
        assert!(inv.give_item(ItemStack::new(1, 20, 0)));
        assert_eq!(inv.get_slot(36).as_ref().unwrap().count, 64);
        assert_eq!(inv.get_slot(37).as_ref().unwrap().count, 6);
        assert_eq!(inv.held_item().as_ref().unwrap().count, 64);

        inv.set_held_slot(1);
        assert_eq!(inv.held_item().as_ref().unwrap().count, 6);
        assert!(inv.get_slot(999).is_none());

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25565);
        let player = PlayerState::new(
            alloc.allocate(),
            GameProfile::offline("Steve"),
            Location::new(0.5, 4.0, 0.5, 0.0, 0.0, true),
            GameMode::Creative,
            addr,
        );
        assert_eq!(player.entity_id.0, 3);
        assert!(player.abilities.allow_flying);
        assert_eq!(player.health, 20.0);
        assert_eq!(player.inventory.slots().len(), 45);
    }

    #[test]
    fn bedwars_block_helpers_and_place_bed() {
        assert!(block::is_bed(block::BED));
        assert!(!block::is_bed(block::WOOL));
        assert!(block::is_climbable(block::LADDER));
        assert!(block::is_climbable(block::VINE));
        assert!(block::is_liquid(block::WATER));
        assert!(block::is_liquid(block::LAVA));
        assert_eq!(block::block_hardness_ms(block::BEDROCK), u64::MAX);
        assert!(block::block_hardness_ms(block::OBSIDIAN) > block::block_hardness_ms(block::END_STONE));
        assert_eq!(block::wool_meta_for_color("red"), 14);
        assert_eq!(block::wool_meta_for_color("Blue"), 11);
        assert_eq!(block::wool_meta_for_color("green"), 5);
        assert_eq!(block::wool_meta_for_color("yellow"), 4);
        assert_eq!(block::wool_meta_for_color("aqua"), 3);
        assert_eq!(block::wool_meta_for_color("white"), 0);
        assert_eq!(block::wool_meta_for_color("pink"), 6);
        assert_eq!(block::wool_meta_for_color("gray"), 7);

        let world = World::new(
            "bed_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let foot = BlockPos::new(10, 65, 20);
        block::place_bed_blocks(&world, foot, a05777mc_types::Direction::North);
        let foot_state = world.get_block(foot);
        let head_state = world.get_block(BlockPos::new(10, 65, 19));
        assert_eq!(foot_state.block_id(), block::BED);
        assert_eq!(head_state.block_id(), block::BED);
        assert_eq!(foot_state.metadata() & 0x08, 0);
        assert_eq!(head_state.metadata() & 0x08, 0x08);
    }

    #[test]
    fn schematic_round_trip_and_sponge_import() {
        let mut schem = Schematic::new(4, 3, 2);
        schem.set_block(0, 0, 0, BlockState::new(block::STONE, 0));
        schem.set_block(1, 1, 1, BlockState::new(block::WOOL, 14));
        schem.set_block(3, 2, 1, BlockState::new(0x1AB, 5)); // tests AddBlocks (>255)

        let bytes = schem.to_gzip_bytes().unwrap();
        let decoded = Schematic::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, schem);

        let world = World::new(
            "schem_world",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        decoded.paste_into_world(&world, BlockPos::new(100, 70, -20));
        assert_eq!(
            world.get_block(BlockPos::new(100, 70, -20)),
            BlockState::new(block::STONE, 0)
        );
        assert_eq!(
            world.get_block(BlockPos::new(101, 71, -19)),
            BlockState::new(block::WOOL, 14)
        );
        assert_eq!(
            world.get_block(BlockPos::new(103, 72, -19)),
            BlockState::new(0x1AB, 5)
        );

        // Sponge .schem v2 import
        let mut palette = a05777mc_nbt::NbtCompound::new();
        palette.insert("minecraft:air", 0i32);
        palette.insert("minecraft:red_wool", 1i32);
        palette.insert("minecraft:end_stone", 2i32);
        let mut sponge = a05777mc_nbt::NbtCompound::new();
        sponge.insert("Width", 2i16);
        sponge.insert("Height", 1i16);
        sponge.insert("Length", 2i16);
        sponge.insert("Palette", palette);
        sponge.insert_u8_array("BlockData", &[0, 1, 2, 1]);
        let parsed_sponge = Schematic::from_nbt(&sponge).unwrap();
        assert_eq!(parsed_sponge.get_block(0, 0, 0), BlockState::AIR);
        assert_eq!(parsed_sponge.get_block(1, 0, 0), BlockState::new(block::WOOL, 14));
        assert_eq!(parsed_sponge.get_block(0, 0, 1), BlockState::new(block::END_STONE, 0));
    }

    #[test]
    fn world_manager_and_arena_change_tracker_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let manager = WorldManager::new();
        let arena = manager
            .load_anvil_world(
                "arena_test",
                dir.path(),
                create_generator("flat", 0),
                Difficulty::Normal,
                Dimension::Overworld,
            )
            .unwrap();

        assert_eq!(manager.world_names(), vec!["arena_test".to_string()]);
        assert!(manager.get_world("arena_test").is_some());

        let mut tracker = ArenaChangeTracker::new();
        let p_placed = BlockPos::new(5, 4, 5);
        let p_broken = BlockPos::new(5, 3, 5); // original grass

        // Player places wool at p_placed, then breaks grass at p_broken, then places stone on p_broken.
        let orig_placed = arena.set_block(p_placed, BlockState::new(block::WOOL, 14));
        tracker.record_change(p_placed, orig_placed, true);
        assert!(tracker.is_player_placed(p_placed));

        let orig_broken = arena.set_block(p_broken, BlockState::AIR);
        tracker.record_change(p_broken, orig_broken, false);
        assert!(!tracker.is_player_placed(p_broken));

        let mid_edit = arena.set_block(p_broken, BlockState::new(block::STONE, 0));
        tracker.record_change(p_broken, mid_edit, true);

        assert_eq!(tracker.changed_count(), 2);
        let restored = tracker.rollback(&arena);
        assert_eq!(restored.len(), 2);
        assert_eq!(arena.get_block(p_placed), BlockState::AIR);
        assert_eq!(arena.get_block(p_broken), BlockState::new(block::GRASS, 0));
        assert_eq!(tracker.changed_count(), 0);
        assert!(!tracker.is_player_placed(p_placed));

        manager.tick_all();
        assert_eq!(arena.world_age(), 1);
        assert!(manager.save_all().unwrap() >= 1);
        assert!(manager.unload_world("arena_test").unwrap());
        assert!(manager.get_world("arena_test").is_none());
    }

    #[test]
    fn lighting_propagates_across_empty_sections_and_lava_is_opaque() {
        assert_eq!(block::light_opacity(block::LAVA), 15);
        assert_eq!(block::light_opacity(block::FLOWING_LAVA), 15);

        let mut chunk = Chunk::new(ChunkPos::new(0, 0));
        // Ground in section 0 (y=0), empty section 1 (y=16..31 is None), roof overhang in section 2 (y=32)
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, 0, z, BlockState::new(block::STONE, 0));
            }
        }
        // Roof covers x=0..=4, z=0..=4 at y=32 (leaves sy=1 as None)
        for x in 0..=4 {
            for z in 0..=4 {
                chunk.set_block(x, 32, z, BlockState::new(block::STONE, 0));
            }
        }
        assert!(chunk.sections[1].is_none());
        chunk.recalculate_skylight();

        // At x=4, z=4, y=1 (directly under roof edge, separated by empty sy=1), light must
        // propagate sideways from open sky at x=5 through sy=1 down to y=1!
        let sec0 = chunk.sections[0].as_ref().unwrap();
        assert!(
            sec0.sky_light.get(section_index(4, 1, 4)) > 0,
            "skylight should propagate across empty section 1 under overhang"
        );

        // Emissive block at y=15 in sy=0 next to wall at x=5,y=15 with sy=1 empty -> light crosses sy=1
        chunk.set_block(4, 15, 5, BlockState::new(block::GLOWSTONE, 0));
        chunk.set_block(5, 15, 5, BlockState::new(block::STONE, 0));
        chunk.set_block(6, 15, 5, BlockState::new(block::STONE, 0));
        chunk.recalculate_blocklight();
        // (4,15,5)=15 -> (4,16,5)=14 -> (5,16,5)=13 -> (6,16,5)=12 -> (6,15,5) glass => 11
        chunk.set_block(6, 15, 5, BlockState::new(block::GLASS, 0));
        chunk.recalculate_blocklight();
        let light_at_glass = chunk.sections[0]
            .as_ref()
            .unwrap()
            .block_light
            .get(section_index(6, 15, 5));
        assert!(
            light_at_glass > 0,
            "block light should cross over wall via empty section 1"
        );
    }

    #[test]
    fn schematic_rejects_oom_dimensions_and_anvil_validates_off_by_4_and_preserves_tiles() {
        // W-03: OOM dimension guard
        let mut huge = a05777mc_nbt::NbtCompound::new();
        huge.insert("Width", 32767i16);
        huge.insert("Height", 32767i16);
        huge.insert("Length", 32767i16);
        let mut palette = a05777mc_nbt::NbtCompound::new();
        palette.insert("minecraft:air", 0i32);
        huge.insert("Palette", palette);
        huge.insert_u8_array("BlockData", &[0]);
        assert!(matches!(
            Schematic::from_nbt(&huge),
            Err(SchematicError::InvalidDimensions { .. })
        ));

        // W-04: Preserve TileEntities across Anvil chunk_from_nbt / chunk_to_nbt round-trip
        let mut level = a05777mc_nbt::NbtCompound::new();
        level.insert("xPos", 0i32);
        level.insert("zPos", 0i32);
        let mut sign = a05777mc_nbt::NbtCompound::new();
        sign.insert("id", "Sign");
        sign.insert("x", 1i32);
        level.insert(
            "TileEntities",
            a05777mc_nbt::NbtTag::List(vec![a05777mc_nbt::NbtTag::Compound(sign)]),
        );
        level.insert("Sections", a05777mc_nbt::NbtTag::List(Vec::new()));
        let mut root = a05777mc_nbt::NbtCompound::new();
        root.insert("Level", level);

        let chunk = chunk_from_nbt(ChunkPos::new(0, 0), &root).unwrap();
        let saved_root = chunk_to_nbt(&chunk);
        let saved_level = saved_root.get_compound("Level").unwrap();
        assert_eq!(saved_level.get_list("TileEntities").unwrap().len(), 1);

        // W-04: Off-by-4 sector length validation in AnvilStorage::load_chunk
        let dir = tempfile::tempdir().unwrap();
        let storage = AnvilStorage::new(dir.path());
        std::fs::create_dir_all(storage.region_dir()).unwrap();
        let mca_path = storage.region_dir().join("r.0.0.mca");
        let mut raw = vec![0u8; 4096 * 3];
        // Slot 0 points to sector 2, count 1
        raw[0..4].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
        // Sector 2 claims length = 4096 (overflows 1 sector because 4-byte length prefix uses 4 bytes!)
        raw[8192..8196].copy_from_slice(&4096u32.to_be_bytes());
        raw[8196] = 2;
        std::fs::write(&mca_path, &raw).unwrap();
        assert!(matches!(
            storage.load_chunk(ChunkPos::new(0, 0)),
            Err(AnvilError::CorruptRegion(_))
        ));
    }

    #[test]
    fn empty_void_chunk_encodes_explicit_air_section_not_unload() {
        let mut chunk = Chunk::new(ChunkPos::new(5, -7));
        chunk.biomes.fill(2);

        let (mask, payload) = chunk.encode_1_8_9_chunk_data(true, true);
        assert_eq!(mask, 0x0001);
        assert_eq!(payload.len(), 8192 + 2048 + 2048 + 256);
        assert!(payload[..8192 + 2048].iter().all(|&b| b == 0));
        assert!(payload[8192 + 2048..8192 + 2048 + 2048]
            .iter()
            .all(|&b| b == 0xFF));
        assert_eq!(&payload[8192 + 2048 + 2048..], &chunk.biomes);

        let (mask_no_sky, payload_no_sky) = chunk.encode_1_8_9_chunk_data(true, false);
        assert_eq!(mask_no_sky, 0x0001);
        assert_eq!(payload_no_sky.len(), 8192 + 2048 + 256);
        assert!(payload_no_sky[..8192 + 2048].iter().all(|&b| b == 0));
        assert_eq!(&payload_no_sky[8192 + 2048..], &chunk.biomes);

        assert_eq!(Chunk::encode_1_8_9_unload(), (0, Vec::new()));
    }

    #[test]
    fn readonly_world_does_not_persist_and_unbacked_world_unloads_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let pos = BlockPos::new(4, 64, 4);
        let cpos = pos.chunk_pos();

        // Seed an initial saved block on disk via a writable world.
        {
            let writable = World::new(
                "template",
                Arc::new(EmptyGenerator::new()),
                Some(AnvilStorage::new(dir.path())),
                Difficulty::Normal,
                Dimension::Overworld,
            );
            writable.set_block(pos, BlockState::new(block::OBSIDIAN, 0));
            assert_eq!(writable.save_all_dirty().unwrap(), 1);
        }

        // Load read-only via World::new_readonly and mutate in memory.
        let ro_world = World::new_readonly(
            "template_ro",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        assert!(ro_world.is_read_only());
        ro_world.set_block(pos, BlockState::new(block::WOOL, 14));
        ro_world.set_block(BlockPos::new(100, 64, 100), BlockState::new(block::STONE, 0));

        // save_all_dirty and unload_chunk must NOT write to disk.
        assert_eq!(ro_world.save_all_dirty().unwrap(), 0);
        assert!(ro_world.unload_chunk(cpos).unwrap());
        assert!(ro_world.unload_chunk(BlockPos::new(100, 64, 100).chunk_pos()).unwrap());
        assert_eq!(ro_world.loaded_chunk_count(), 0);

        // Disk contents remain untouched.
        let verify_storage = AnvilStorage::new(dir.path());
        let on_disk = verify_storage.load_chunk(cpos).unwrap().unwrap();
        assert_eq!(on_disk.get_block(4, 64, 4), BlockState::new(block::OBSIDIAN, 0));
        assert!(verify_storage
            .load_chunk(BlockPos::new(100, 64, 100).chunk_pos())
            .unwrap()
            .is_none());

        // World with storage = None must unload dirty chunks cleanly without leaking memory.
        let mem_world = World::new(
            "mem_only",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        mem_world.set_block(pos, BlockState::new(block::STONE, 0));
        assert_eq!(mem_world.loaded_chunk_count(), 1);
        assert!(mem_world.unload_chunk(cpos).unwrap());
        assert_eq!(mem_world.loaded_chunk_count(), 0);

        // WorldManager::load_anvil_world_readonly + empty-chunk recalculate_all_lighting check.
        let manager = WorldManager::new();
        let mgr_ro = manager
            .load_anvil_world_readonly(
                "arena_ro",
                dir.path(),
                Arc::new(EmptyGenerator::new()),
                Difficulty::Normal,
                Dimension::Overworld,
            )
            .unwrap();
        assert!(mgr_ro.is_read_only());
        mgr_ro.ensure_chunk_loaded(ChunkPos::new(9, 9));
        mgr_ro.recalculate_all_lighting();
        assert_eq!(mgr_ro.save_all_dirty().unwrap(), 0);
        assert!(manager.unload_world("arena_ro").unwrap());
    }

    #[test]
    fn air_metadata_normalization_and_skylight_under_roof_and_none_sections() {
        let mut sec = ChunkSection::new();
        sec.set_block(1, 2, 3, BlockState::new(0, 9));
        assert_eq!(sec.blocks[section_index(1, 2, 3)], 0);
        assert_eq!(sec.non_air_count, 0);

        // Placing a block in a lower section when a higher opaque roof exists must recompute
        // skylight for all 256 columns in the newly allocated lower section.
        let mut chunk = Chunk::new(ChunkPos::new(0, 0));
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, 32, z, BlockState::new(block::STONE, 0));
            }
        }
        assert!(chunk.sections[0].is_none());
        chunk.set_block(1, 1, 1, BlockState::new(block::STONE, 0));
        let sec0 = chunk.sections[0].as_ref().unwrap();
        assert_eq!(sec0.sky_light.get(section_index(8, 5, 8)), 0);

        // Incremental update_lighting_at must not leak stale dy==-1 or assume None=>15 under roof.
        let mut enclosed = Chunk::new(ChunkPos::new(1, 1));
        for x in 0..16 {
            for z in 0..16 {
                enclosed.set_block(x, 32, z, BlockState::new(block::STONE, 0));
            }
        }
        // Build stone enclosure at sy=0 (y=12..=15) leaving center (1, 13..=15, 1) open inside,
        // with empty None section sy=1 above it and solid roof at y=32.
        for x in 0..=2 {
            for z in 0..=2 {
                for y in 12..=15 {
                    if !(x == 1 && z == 1 && y >= 13) {
                        enclosed.set_block(x, y, z, BlockState::new(block::STONE, 0));
                    }
                }
            }
        }
        enclosed.recalculate_skylight();
        assert_eq!(
            enclosed.sections[0]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(1, 15, 1)),
            0
        );
        // Set (1, 15, 1) to STONE then back to AIR to force prev_op != next_op:
        // None section sy=1 above is shaded by y=32 roof, so (1, 15, 1) must stay 0!
        let stone = BlockState::new(block::STONE, 0);
        let prev = enclosed.set_block(1, 15, 1, stone);
        enclosed.update_lighting_at(1, 15, 1, prev, stone);
        let prev2 = enclosed.set_block(1, 15, 1, BlockState::AIR);
        enclosed.update_lighting_at(1, 15, 1, prev2, BlockState::AIR);
        assert_eq!(
            enclosed.sections[0]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(1, 15, 1)),
            0
        );

        // Also verify placing a roof at y=15 with stale 15 skylight below does not leak dy==-1.
        {
            let sec0_mut = enclosed.sections[0].as_mut().unwrap();
            sec0_mut.sky_light.set(section_index(1, 14, 1), 15);
            sec0_mut.sky_light.set(section_index(1, 13, 1), 15);
        }
        let prev3 = enclosed.set_block(1, 15, 1, stone);
        enclosed.update_lighting_at(1, 15, 1, prev3, stone);
        assert_eq!(
            enclosed.sections[0]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(1, 14, 1)),
            0
        );
        assert_eq!(
            enclosed.sections[0]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(1, 13, 1)),
            0
        );
    }

    #[test]
    fn non_solid_and_partial_block_properties() {
        for non_solid_id in [
            36u16, 104, 105, 115, 131, 132, 141, 142, 143, 147, 148, 157, 176, 177,
        ] {
            assert!(
                !block::is_solid(non_solid_id),
                "block id {non_solid_id} must not be solid"
            );
            assert!(
                block::is_transparent(non_solid_id),
                "block id {non_solid_id} must be transparent"
            );
            assert_eq!(
                block::light_opacity(non_solid_id),
                0,
                "block id {non_solid_id} must have 0 light opacity"
            );
        }

        for zero_op_partial in [93u16, 94, 113, 127, 140, 144, 149, 150, 151, 178] {
            assert!(block::is_transparent(zero_op_partial));
            assert_eq!(block::light_opacity(zero_op_partial), 0);
        }
        for id in 183u16..=192 {
            assert!(block::is_transparent(id));
            assert_eq!(block::light_opacity(id), 0);
        }
        for id in [163u16, 164, 180, 182] {
            assert!(block::is_transparent(id));
        }
        for id in 193u16..=197 {
            assert!(block::is_transparent(id));
        }
    }

    #[test]
    fn inventory_detailed_atomic_and_stack_limits() {
        let mut inv = PlayerInventory::new();
        // Fill 35 of 36 slots (hotbar 36..45 + main 9..35 except slot 35) with non-stacking swords.
        for idx in (entity::HOTBAR_START..PLAYER_INVENTORY_SLOTS)
            .chain(entity::MAIN_INVENTORY_START..entity::HOTBAR_START - 1)
        {
            inv.set_slot(idx, Some(ItemStack::new(276, 1, 0)));
        }
        // Only slot 35 has room for 14 more stone.
        inv.set_slot(35, Some(ItemStack::new(1, 50, 0)));
        // Attempting to give 20 atomically must fail and leave slot 35 at 50!
        assert!(!inv.give_item(ItemStack::new(1, 20, 0)));
        assert_eq!(inv.get_slot(35).as_ref().unwrap().count, 50);
        assert!(inv
            .give_item_all_or_nothing_slots(ItemStack::new(1, 20, 0))
            .is_none());
        assert_eq!(inv.get_slot(35).as_ref().unwrap().count, 50);

        // Detailed insert puts 14 into slot 35 and returns remainder 6.
        let (changed, rem) = inv.give_item_detailed(ItemStack::new(1, 20, 0));
        assert_eq!(changed, vec![35]);
        assert_eq!(inv.get_slot(35).as_ref().unwrap().count, 64);
        assert_eq!(rem.unwrap().count, 6);

        // Non-stackable diamond swords (max_stack_size = 1) never stack together.
        let mut sword_inv = PlayerInventory::new();
        assert_eq!(
            sword_inv.give_item_all_or_nothing_slots(ItemStack::new(276, 1, 0)),
            Some(vec![36])
        );
        assert_eq!(
            sword_inv.give_item_all_or_nothing_slots(ItemStack::new(276, 1, 0)),
            Some(vec![37])
        );
    }

    #[test]
    fn anvil_tile_entities_world_api_and_map_builder_chest_facings() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AnvilStorage::new(dir.path());
        let world = World::new(
            "be_world",
            create_generator("flat", 0),
            Some(storage),
            Difficulty::Normal,
            Dimension::Overworld,
        );

        let pos = BlockPos::new(5, 4, -7);
        world.set_block(pos, BlockState::new(block::SKULL, 1));
        let mut comp = a05777mc_nbt::NbtCompound::new();
        comp.insert("id", a05777mc_nbt::NbtTag::String("Skull".to_string()));
        comp.insert("x", a05777mc_nbt::NbtTag::Int(pos.x));
        comp.insert("y", a05777mc_nbt::NbtTag::Int(pos.y));
        comp.insert("z", a05777mc_nbt::NbtTag::Int(pos.z));
        comp.insert("SkullType", a05777mc_nbt::NbtTag::Byte(3));
        let nbt = a05777mc_nbt::to_bytes("", &comp).unwrap();
        world.set_block_entity(ChunkBlockEntity {
            x: pos.x,
            y: pos.y,
            z: pos.z,
            id: "Skull".to_string(),
            nbt,
        });

        assert_eq!(
            world.get_block_entity(pos).map(|b| b.id),
            Some("Skull".to_string())
        );
        assert_eq!(world.get_chunk_block_entities(pos.chunk_pos()).len(), 1);

        // Save to Anvil and reload in a fresh World instance!
        assert_eq!(world.save_all_dirty().unwrap(), 1);
        let world2 = World::new(
            "be_world",
            create_generator("flat", 0),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let reloaded = world2
            .get_block_entity(pos)
            .expect("TileEntity must persist through Anvil round-trip");
        assert_eq!(reloaded.id, "Skull");
        assert_eq!((reloaded.x, reloaded.y, reloaded.z), (pos.x, pos.y, pos.z));
        assert!(!reloaded.nbt.is_empty());

        // Breaking the block removes the stale block entity automatically!
        world2.set_block(pos, BlockState::AIR);
        assert!(world2.get_block_entity(pos).is_none());
        assert!(world2.get_chunk_block_entities(pos.chunk_pos()).is_empty());

        // Verify map_builder chest / ender_chest facing metadata is valid (2..=5, never 0!)
        let lobby_dir = tempfile::tempdir().unwrap();
        map_builder::build_bw_lobby(lobby_dir.path()).unwrap();
        let lobby = World::new(
            "bw_lobby",
            create_generator("void", 0),
            Some(AnvilStorage::new(lobby_dir.path())),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        let ec = lobby.get_block(BlockPos::new(-21, 65, 0));
        assert_eq!(ec.block_id(), block::ENDER_CHEST);
        assert!(
            (2..=5).contains(&ec.metadata()),
            "bw_lobby ender_chest must have valid facing 2..=5, got {}",
            ec.metadata()
        );

        let inv_dir = tempfile::tempdir().unwrap();
        map_builder::build_invasion_arena(inv_dir.path()).unwrap();
        let inv_storage = AnvilStorage::new(inv_dir.path());
        let mut found_chests = 0usize;
        for cx in -5..=5 {
            for cz in -5..=5 {
                if let Some(chunk) = inv_storage.load_chunk(ChunkPos::new(cx, cz)).ok().flatten() {
                    for y in 60..=75 {
                        for z in 0..16 {
                            for x in 0..16 {
                                let st = chunk.get_block(x, y, z);
                                if matches!(st.block_id(), block::CHEST | block::ENDER_CHEST) {
                                    assert!(
                                        (2..=5).contains(&st.metadata()),
                                        "invasion chest/ender_chest at ({},{},{}) has invalid meta {}",
                                        cx * 16 + x as i32,
                                        y,
                                        cz * 16 + z as i32,
                                        st.metadata()
                                    );
                                    found_chests += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(found_chests, 8, "expected 4 chests + 4 ender chests in invasion");
    }

    #[test]
    fn get_block_if_loaded_never_generates_and_anvil_striped_locks_do_not_leak() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AnvilStorage::new(dir.path());

        // Probing thousands of distant regions returns Ok(None) without unbounded lock growth.
        for i in 0..2048 {
            let pos = ChunkPos::new(i * 32, -i * 32);
            assert!(storage.load_chunk(pos).unwrap().is_none());
        }

        let world = World::new(
            "non_gen",
            create_generator("flat", 0),
            Some(storage),
            Difficulty::Normal,
            Dimension::Overworld,
        );

        for i in 0..1000 {
            let pos = BlockPos::new(i * 64 + 3, 3, -i * 48 - 7);
            assert!(!world.is_chunk_loaded(pos.chunk_pos()));
            assert_eq!(world.get_block_if_loaded(pos), None);
        }
        assert_eq!(world.loaded_chunk_count(), 0);

        // Once loaded, is_chunk_loaded and get_block_if_loaded reflect exact chunk contents.
        let loaded_pos = BlockPos::new(5, 3, 7);
        world.ensure_chunk_loaded(loaded_pos.chunk_pos());
        assert!(world.is_chunk_loaded(loaded_pos.chunk_pos()));
        assert_eq!(
            world.get_block_if_loaded(loaded_pos),
            Some(BlockState::new(block::GRASS, 0))
        );
        assert_eq!(
            world.get_block_if_loaded(BlockPos::new(5, 300, 7)),
            Some(BlockState::AIR)
        );
        assert_eq!(world.loaded_chunk_count(), 1);
    }

    #[test]
    fn schematic_varint_overflow_addblocks_and_1_13_mappings() {
        // 1. 6-byte Sponge VarInt must return Err(InvalidVarInt), never shift-overflow panic!
        let mut palette = a05777mc_nbt::NbtCompound::new();
        palette.insert("minecraft:stone", 0i32);
        let mut bad_6byte = a05777mc_nbt::NbtCompound::new();
        bad_6byte.insert("Width", 1i16);
        bad_6byte.insert("Height", 1i16);
        bad_6byte.insert("Length", 1i16);
        bad_6byte.insert("Palette", palette.clone());
        bad_6byte.insert_u8_array("BlockData", &[0x80, 0x80, 0x80, 0x80, 0x80, 0x00]);
        assert!(matches!(
            Schematic::from_nbt(&bad_6byte),
            Err(SchematicError::InvalidVarInt)
        ));

        // 2. 5-byte Sponge VarInt with upper bits (0x10) set must also return Err(InvalidVarInt).
        let mut bad_5byte = a05777mc_nbt::NbtCompound::new();
        bad_5byte.insert("Width", 1i16);
        bad_5byte.insert("Height", 1i16);
        bad_5byte.insert("Length", 1i16);
        bad_5byte.insert("Palette", palette.clone());
        bad_5byte.insert_u8_array("BlockData", &[0x80, 0x80, 0x80, 0x80, 0x10]);
        assert!(matches!(
            Schematic::from_nbt(&bad_5byte),
            Err(SchematicError::InvalidVarInt)
        ));

        // 3. Valid 5-byte VarInt (-1 = [0xFF, 0xFF, 0xFF, 0xFF, 0x0F]) parses without panic.
        let mut neg_palette = a05777mc_nbt::NbtCompound::new();
        neg_palette.insert("minecraft:stone", -1i32);
        let mut valid_5byte = a05777mc_nbt::NbtCompound::new();
        valid_5byte.insert("Width", 1i16);
        valid_5byte.insert("Height", 1i16);
        valid_5byte.insert("Length", 1i16);
        valid_5byte.insert("Palette", neg_palette);
        valid_5byte.insert_u8_array("BlockData", &[0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        let parsed_5 = Schematic::from_nbt(&valid_5byte).unwrap();
        assert_eq!(parsed_5.get_block(0, 0, 0), BlockState::new(block::STONE, 0));

        // 4. Short AddBlocks in MCEdit schematic returns LengthMismatch.
        let mut short_add = a05777mc_nbt::NbtCompound::new();
        short_add.insert("Width", 2i16);
        short_add.insert("Height", 2i16);
        short_add.insert("Length", 1i16);
        short_add.insert_u8_array("Blocks", &[1, 1, 1, 1]);
        short_add.insert_u8_array("Data", &[0, 0, 0, 0]);
        short_add.insert_u8_array("AddBlocks", &[0]); // volume=4 needs div_ceil(2) = 2 bytes!
        assert!(matches!(
            Schematic::from_nbt(&short_add),
            Err(SchematicError::LengthMismatch { field: "AddBlocks", expected: 2, actual: 1 })
        ));

        // 5. Air metadata normalization in MCEdit schematic (block_id == 0 with data == 7 => AIR).
        let mut air_meta = a05777mc_nbt::NbtCompound::new();
        air_meta.insert("Width", 2i16);
        air_meta.insert("Height", 1i16);
        air_meta.insert("Length", 1i16);
        air_meta.insert_u8_array("Blocks", &[0, 35]);
        air_meta.insert_u8_array("Data", &[7, 14]);
        let parsed_air = Schematic::from_nbt(&air_meta).unwrap();
        assert_eq!(parsed_air.get_block(0, 0, 0), BlockState::AIR);
        assert_eq!(parsed_air.get_block(1, 0, 0), BlockState::new(block::WOOL, 14));

        // 6. Dimensions > i16::MAX rejected in to_gzip_bytes and clamped in to_nbt.
        let huge_dim = Schematic {
            width: 40_000,
            height: 1,
            length: 1,
            offset: BlockPos::new(0, 0, 0),
            blocks: Vec::new(),
        };
        assert!(matches!(
            huge_dim.to_gzip_bytes(),
            Err(SchematicError::InvalidDimensions { .. })
        ));
        assert_eq!(huge_dim.to_nbt().get_short("Width"), Some(i16::MAX));

        // 7. paste_with_options uses checked_add near i32::MAX without overflow panic.
        let mut small = Schematic::new(2, 1, 2);
        small.set_block(0, 0, 0, BlockState::new(block::STONE, 0));
        small.set_block(1, 0, 1, BlockState::new(block::GOLD_BLOCK, 0));
        let world = World::new(
            "schem_ovf",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        small.paste_into_world(&world, BlockPos::new(i32::MAX, 64, i32::MAX));
        assert_eq!(
            world.get_block(BlockPos::new(i32::MAX, 64, i32::MAX)),
            BlockState::new(block::STONE, 0)
        );

        // 8. Sponge 1.13+ mappings (glazed terracotta, stained glass pane, logs/leaves, slabs, doors/trapdoors/gates).
        let mut pal2 = a05777mc_nbt::NbtCompound::new();
        pal2.insert("minecraft:red_glazed_terracotta", 0i32);
        pal2.insert("minecraft:blue_stained_glass_pane", 1i32);
        pal2.insert("minecraft:spruce_log[axis=y]", 2i32);
        pal2.insert("minecraft:acacia_leaves[persistent=true]", 3i32);
        pal2.insert("minecraft:oak_slab[type=top]", 4i32);
        pal2.insert("minecraft:stone_brick_slab[type=double]", 5i32);
        pal2.insert("minecraft:birch_door[half=lower]", 6i32);
        pal2.insert("minecraft:oak_trapdoor[open=false]", 7i32);
        pal2.insert("minecraft:dark_oak_fence_gate[open=false]", 8i32);
        let mut sponge2 = a05777mc_nbt::NbtCompound::new();
        sponge2.insert("Width", 9i16);
        sponge2.insert("Height", 1i16);
        sponge2.insert("Length", 1i16);
        sponge2.insert("Palette", pal2);
        sponge2.insert_u8_array("BlockData", &[0, 1, 2, 3, 4, 5, 6, 7, 8]);
        let s2 = Schematic::from_nbt(&sponge2).unwrap();
        assert_eq!(s2.get_block(0, 0, 0), BlockState::new(block::STAINED_HARDENED_CLAY, 14));
        assert_eq!(s2.get_block(1, 0, 0), BlockState::new(block::STAINED_GLASS_PANE, 11));
        assert_eq!(s2.get_block(2, 0, 0), BlockState::new(block::LOG, 1));
        assert_eq!(s2.get_block(3, 0, 0), BlockState::new(block::LEAVES2, 0));
        assert_eq!(s2.get_block(4, 0, 0), BlockState::new(block::WOODEN_SLAB, 8));
        assert_eq!(s2.get_block(5, 0, 0), BlockState::new(block::DOUBLE_STONE_SLAB, 5));
        assert_eq!(s2.get_block(6, 0, 0), BlockState::new(block::BIRCH_DOOR, 0));
        assert_eq!(s2.get_block(7, 0, 0), BlockState::new(block::TRAPDOOR, 0));
        assert_eq!(s2.get_block(8, 0, 0), BlockState::new(block::DARK_OAK_FENCE_GATE, 0));
    }

    #[test]
    fn anvil_cow_save_deleted_tile_entities_truncated_mca_bad_nibbles_and_xpos_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let storage = AnvilStorage::new(dir.path());
        let pos = ChunkPos::new(0, 0);

        // 1. Copy-on-Write sector save: second save allocates fresh sector (3), third reuses freed sector (2).
        let mut chunk = Chunk::new(pos);
        chunk.set_block(1, 64, 1, BlockState::new(block::STONE, 0));
        storage.save_chunk(&chunk).unwrap();
        let mca_path = storage.region_dir().join("r.0.0.mca");
        let read_slot0_offset = || -> u32 {
            let raw = std::fs::read(&mca_path).unwrap();
            u32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]) >> 8
        };
        assert_eq!(read_slot0_offset(), 2);

        chunk.set_block(1, 64, 1, BlockState::new(block::GOLD_BLOCK, 0));
        storage.save_chunk(&chunk).unwrap();
        assert_eq!(
            read_slot0_offset(),
            3,
            "CoW save must NOT overwrite live sector 2 in place"
        );

        chunk.set_block(1, 64, 1, BlockState::new(block::DIAMOND_BLOCK, 0));
        storage.save_chunk(&chunk).unwrap();
        assert_eq!(
            read_slot0_offset(),
            2,
            "freed sector 2 should be reclaimed on next CoW save"
        );
        assert_eq!(
            storage.load_chunk(pos).unwrap().unwrap().get_block(1, 64, 1),
            BlockState::new(block::DIAMOND_BLOCK, 0)
        );

        // 2. Deleted TileEntities must NEVER resurrect after save / dirty=false while Entities persist.
        let mut level = a05777mc_nbt::NbtCompound::new();
        level.insert("xPos", 0i32);
        level.insert("zPos", 0i32);
        let mut sign = a05777mc_nbt::NbtCompound::new();
        sign.insert("id", "Sign");
        sign.insert("x", 2i32);
        sign.insert("y", 64i32);
        sign.insert("z", 2i32);
        level.insert(
            "TileEntities",
            a05777mc_nbt::NbtTag::List(vec![a05777mc_nbt::NbtTag::Compound(sign)]),
        );
        let mut ent = a05777mc_nbt::NbtCompound::new();
        ent.insert("id", "ArmorStand");
        level.insert(
            "Entities",
            a05777mc_nbt::NbtTag::List(vec![a05777mc_nbt::NbtTag::Compound(ent)]),
        );
        level.insert("Sections", a05777mc_nbt::NbtTag::List(Vec::new()));
        let mut root = a05777mc_nbt::NbtCompound::new();
        root.insert("Level", level);

        let mut loaded = chunk_from_nbt(pos, &root).unwrap();
        assert_eq!(loaded.block_entities.len(), 1);
        loaded.block_entities.clear();
        loaded.dirty = false; // Simulate post-save clean state!
        let re_encoded = chunk_to_nbt(&loaded);
        let re_level = re_encoded.get_compound("Level").unwrap();
        assert!(
            re_level.get_list("TileEntities").unwrap().is_empty(),
            "deleted TileEntities must never resurrect when chunk.dirty == false"
        );
        assert_eq!(
            re_level.get_list("Entities").unwrap().len(),
            1,
            "regular Entities should still be preserved"
        );

        // 3. Truncated .mca header (0 < len < 8192) returns Err(CorruptRegion).
        let trunc_dir = tempfile::tempdir().unwrap();
        let trunc_storage = AnvilStorage::new(trunc_dir.path());
        std::fs::create_dir_all(trunc_storage.region_dir()).unwrap();
        std::fs::write(trunc_storage.region_dir().join("r.0.0.mca"), vec![0u8; 100]).unwrap();
        assert!(matches!(
            trunc_storage.load_chunk(ChunkPos::new(0, 0)),
            Err(AnvilError::CorruptRegion(_))
        ));
        // list_existing_chunks safely skips directories, truncated files, and overflow filenames.
        std::fs::create_dir_all(trunc_storage.region_dir().join("r.1.1.mca")).unwrap();
        std::fs::write(
            trunc_storage.region_dir().join("r.2147483647.0.mca"),
            vec![0xFFu8; 8192],
        )
        .unwrap();
        assert!(trunc_storage.list_existing_chunks().unwrap().is_empty());

        // 4. chunk_from_nbt rejects bad nibble array lengths, xPos/zPos mismatch, and normalizes air meta.
        let make_sec_root = |x_pos: i32, z_pos: i32, field: Option<(&str, usize)>, air_meta: u8| {
            let mut sec = a05777mc_nbt::NbtCompound::new();
            sec.insert("Y", 0i8);
            sec.insert_u8_array("Blocks", &vec![0u8; SECTION_VOLUME]);
            let mut data_bytes = vec![0u8; NIBBLE_BYTES];
            data_bytes[0] = air_meta;
            sec.insert_u8_array("Data", &data_bytes);
            sec.insert_u8_array("BlockLight", &vec![0u8; NIBBLE_BYTES]);
            sec.insert_u8_array("SkyLight", &vec![0xFFu8; NIBBLE_BYTES]);
            if let Some((f, bad_len)) = field {
                sec.insert_u8_array(f, &vec![0u8; bad_len]);
            }
            let mut lvl = a05777mc_nbt::NbtCompound::new();
            lvl.insert("xPos", x_pos);
            lvl.insert("zPos", z_pos);
            lvl.insert("Sections", a05777mc_nbt::NbtTag::List(vec![a05777mc_nbt::NbtTag::Compound(sec)]));
            let mut r = a05777mc_nbt::NbtCompound::new();
            r.insert("Level", lvl);
            r
        };

        for bad_field in ["Add", "Data", "BlockLight", "SkyLight"] {
            let bad_root = make_sec_root(0, 0, Some((bad_field, 100)), 0);
            assert!(
                matches!(
                    chunk_from_nbt(ChunkPos::new(0, 0), &bad_root),
                    Err(AnvilError::CorruptRegion(_))
                ),
                "bad {bad_field} length must error"
            );
        }

        let mismatch_x = make_sec_root(5, 0, None, 0);
        assert!(matches!(
            chunk_from_nbt(ChunkPos::new(0, 0), &mismatch_x),
            Err(AnvilError::CorruptRegion(_))
        ));
        let mismatch_z = make_sec_root(0, -3, None, 0);
        assert!(matches!(
            chunk_from_nbt(ChunkPos::new(0, 0), &mismatch_z),
            Err(AnvilError::CorruptRegion(_))
        ));

        // Air block ID 0 with meta 9 in Data must normalize to AIR (0) so section stays empty.
        let air_norm = make_sec_root(0, 0, None, 0x99);
        let parsed_air = chunk_from_nbt(ChunkPos::new(0, 0), &air_norm).unwrap();
        assert_eq!(parsed_air.get_block(0, 0, 0), BlockState::AIR);
        assert!(parsed_air.sections[0].is_none());
    }

    #[test]
    fn world_manager_concurrent_lazy_load_replace_and_non_short_circuit_save_all() {
        let dir_shared = tempfile::tempdir().unwrap();
        let dir_ro = tempfile::tempdir().unwrap();
        let manager = Arc::new(WorldManager::new());

        // 1. Concurrent get_or_load_anvil_world & readonly return identical Arc<World> instances.
        let mut handles = Vec::new();
        for _ in 0..8 {
            let mgr = Arc::clone(&manager);
            let p1 = dir_shared.path().to_path_buf();
            let p2 = dir_ro.path().to_path_buf();
            handles.push(std::thread::spawn(move || {
                let w1 = mgr.get_or_load_anvil_world(
                    "shared_arena",
                    &p1,
                    create_generator("flat", 0),
                    Difficulty::Normal,
                    Dimension::Overworld,
                );
                let w2 = mgr.get_or_load_anvil_world_readonly(
                    "shared_ro",
                    &p2,
                    create_generator("flat", 0),
                    Difficulty::Normal,
                    Dimension::Overworld,
                );
                (w1, w2)
            }));
        }
        let pairs: Vec<(Arc<World>, Arc<World>)> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();
        for (w1, w2) in &pairs[1..] {
            assert!(Arc::ptr_eq(&pairs[0].0, w1));
            assert!(Arc::ptr_eq(&pairs[0].1, w2));
            assert!(w2.is_read_only());
        }

        // 2. Replacing an existing dirty world flushes it BEFORE publishing the replacement.
        let marker = BlockPos::new(3, 5, 3);
        pairs[0].0.set_block(marker, BlockState::new(block::EMERALD_BLOCK, 0));
        let replaced = manager
            .load_anvil_world(
                "shared_arena",
                dir_shared.path(),
                create_generator("flat", 0),
                Difficulty::Normal,
                Dimension::Overworld,
            )
            .unwrap();
        assert!(!Arc::ptr_eq(&pairs[0].0, &replaced));
        assert_eq!(
            replaced.get_block(marker),
            BlockState::new(block::EMERALD_BLOCK, 0),
            "replacement world must observe flushed chunks from previous world"
        );

        // 3. save_all continues saving healthy worlds even when another world fails I/O.
        let broken_dir = tempfile::tempdir().unwrap();
        // Place a regular file at `<broken_dir>/region` so create_dir_all fails with Io error.
        std::fs::write(broken_dir.path().join("region"), b"not_a_dir").unwrap();
        let healthy_dir = tempfile::tempdir().unwrap();

        let broken_world = manager
            .load_anvil_world(
                "aa_broken",
                broken_dir.path(),
                create_generator("flat", 0),
                Difficulty::Normal,
                Dimension::Overworld,
            )
            .unwrap();
        let healthy_world = manager
            .load_anvil_world(
                "zz_healthy",
                healthy_dir.path(),
                create_generator("flat", 0),
                Difficulty::Normal,
                Dimension::Overworld,
            )
            .unwrap();
        broken_world.set_block(BlockPos::new(1, 5, 1), BlockState::new(block::GOLD_BLOCK, 0));
        healthy_world.set_block(BlockPos::new(2, 5, 2), BlockState::new(block::DIAMOND_BLOCK, 0));

        assert!(manager.save_all().is_err());
        let verify_healthy = AnvilStorage::new(healthy_dir.path())
            .load_chunk(ChunkPos::new(0, 0))
            .unwrap()
            .expect("healthy world must still be saved when sibling world fails");
        assert_eq!(
            verify_healthy.get_block(2, 5, 2),
            BlockState::new(block::DIAMOND_BLOCK, 0)
        );

        // Replacing a dirty broken world fails and keeps it registered instead of swallowing the error.
        assert!(manager
            .load_anvil_world(
                "aa_broken",
                healthy_dir.path(),
                create_generator("flat", 0),
                Difficulty::Normal,
                Dimension::Overworld,
            )
            .is_err());
        assert!(Arc::ptr_eq(
            &manager.get_world("aa_broken").unwrap(),
            &broken_world
        ));

        // 4. World::save_all_dirty continues saving healthy chunks when one region file is corrupt.
        let mixed_dir = tempfile::tempdir().unwrap();
        let mixed_world = World::new(
            "mixed",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(mixed_dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        // Dirty chunk in healthy region r.0.0.mca AND dirty chunk in region r.1.0.mca
        mixed_world.set_block(BlockPos::new(4, 10, 4), BlockState::new(block::OBSIDIAN, 0));
        mixed_world.set_block(
            BlockPos::new(32 * 16 + 4, 10, 4),
            BlockState::new(block::STONE, 0),
        );
        // Now corrupt r.1.0.mca with a truncated 64-byte header before save_all_dirty runs.
        std::fs::create_dir_all(mixed_dir.path().join("region")).unwrap();
        std::fs::write(mixed_dir.path().join("region/r.1.0.mca"), vec![0u8; 64]).unwrap();
        assert!(mixed_world.save_all_dirty().is_err());
        let ok_chunk = AnvilStorage::new(mixed_dir.path())
            .load_chunk(ChunkPos::new(0, 0))
            .unwrap()
            .expect("healthy chunk in r.0.0.mca must still be saved");
        assert_eq!(
            ok_chunk.get_block(4, 10, 4),
            BlockState::new(block::OBSIDIAN, 0)
        );
    }

    #[test]
    fn lighting_room_sealing_roof_opening_leaf_decay_and_blocklight_sections() {
        // 1. Floating leaf canopy downward skylight decay (< 15 attenuates by 1 per air block).
        let mut leaf_chunk = Chunk::new(ChunkPos::new(0, 0));
        for x in 0..16 {
            for z in 0..16 {
                leaf_chunk.set_block(x, 70, z, BlockState::new(block::LEAVES, 0));
                leaf_chunk.set_block(x, 55, z, BlockState::new(block::STONE, 0));
            }
        }
        leaf_chunk.recalculate_skylight();
        assert_eq!(
            leaf_chunk.sections[4]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(8, 70 & 0x0F, 8)),
            14
        );
        assert_eq!(
            leaf_chunk.sections[4]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(8, 69 & 0x0F, 8)),
            13
        );
        assert_eq!(
            leaf_chunk.sections[4]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(8, 68 & 0x0F, 8)),
            12
        );
        assert_eq!(
            leaf_chunk.sections[4]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(8, 64 & 0x0F, 8)),
            8
        );
        assert_eq!(
            leaf_chunk.sections[3]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(8, 56 & 0x0F, 8)),
            0,
            "skylight under wide leaf canopy must decay to 0 after 14 air blocks"
        );

        // 2. Room sealing drops indoor skylight to 0 & breaking roof hole relights indoor air.
        let mut room = Chunk::new(ChunkPos::new(0, 0));
        let stone = BlockState::new(block::STONE, 0);
        for x in 3..=11 {
            for z in 3..=11 {
                room.set_block(x, 64, z, stone);
                if !(x == 7 && z == 7) {
                    room.set_block(x, 68, z, stone);
                }
                if x == 3 || x == 11 || z == 3 || z == 11 {
                    for y in 65..=67 {
                        room.set_block(x, y, z, stone);
                    }
                }
            }
        }
        room.recalculate_skylight();
        let sky_at = |c: &Chunk, x: usize, y: usize, z: usize| -> u8 {
            c.sections[y >> 4]
                .as_ref()
                .unwrap()
                .sky_light
                .get(section_index(x, y & 0x0F, z))
        };
        assert_eq!(sky_at(&room, 7, 66, 7), 15);
        assert_eq!(sky_at(&room, 6, 66, 7), 14);
        assert_eq!(sky_at(&room, 5, 66, 7), 13);

        // Seal roof hole at (7, 68, 7) via incremental update_lighting_at.
        let prev = room.set_block(7, 68, 7, stone);
        room.update_lighting_at(7, 68, 7, prev, stone);
        for x in 4..=10 {
            for z in 4..=10 {
                for y in 65..=67 {
                    assert_eq!(
                        sky_at(&room, x, y, z),
                        0,
                        "sealed room cell ({x},{y},{z}) must drop to 0"
                    );
                }
            }
        }

        // Break roof hole at (7, 68, 7) -> indoor air re-illuminates horizontally!
        let prev2 = room.set_block(7, 68, 7, BlockState::AIR);
        room.update_lighting_at(7, 68, 7, prev2, BlockState::AIR);
        assert_eq!(sky_at(&room, 7, 66, 7), 15);
        assert_eq!(sky_at(&room, 6, 66, 7), 14);
        assert_eq!(sky_at(&room, 5, 66, 7), 13);

        // Cap the roof hole with LEAVES via incremental update_lighting_at -> decays downward!
        let leaves = BlockState::new(block::LEAVES, 0);
        let prev_l = room.set_block(7, 68, 7, leaves);
        room.update_lighting_at(7, 68, 7, prev_l, leaves);
        assert_eq!(sky_at(&room, 7, 68, 7), 14);
        assert_eq!(sky_at(&room, 7, 67, 7), 13);
        assert_eq!(sky_at(&room, 7, 66, 7), 12);
        assert_eq!(sky_at(&room, 6, 66, 7), 11);

        // 3. Glowstone at y=15 allocates & retains sy=1 carrying block light, then prunes on removal.
        let mut bl_chunk = Chunk::new(ChunkPos::new(0, 0));
        let glow = BlockState::new(block::GLOWSTONE, 0);
        let p = bl_chunk.set_block(4, 15, 5, glow);
        bl_chunk.update_lighting_at(4, 15, 5, p, glow);
        assert!(
            bl_chunk.sections[1].is_some(),
            "sy=1 carrying non-zero block light must be allocated and retained"
        );
        assert_eq!(
            bl_chunk.sections[1]
                .as_ref()
                .unwrap()
                .block_light
                .get(section_index(4, 0, 5)),
            14
        );
        let (mask, _) = bl_chunk.encode_1_8_9_chunk_data(true, true);
        assert_ne!(mask & (1 << 1), 0, "sy=1 with block light must be encoded");

        // Anvil round-trip preserves block-light-only section sy=1.
        let nbt = chunk_to_nbt(&bl_chunk);
        let round = chunk_from_nbt(ChunkPos::new(0, 0), &nbt).unwrap();
        assert_eq!(
            round.sections[1]
                .as_ref()
                .unwrap()
                .block_light
                .get(section_index(4, 0, 5)),
            14
        );

        // Removing glowstone clears block light and prunes empty air section sy=1.
        let p2 = bl_chunk.set_block(4, 15, 5, BlockState::AIR);
        bl_chunk.update_lighting_at(4, 15, 5, p2, BlockState::AIR);
        assert!(bl_chunk.sections[1].is_none());
        assert!(bl_chunk.sections[0].is_none());

        // 4. Overlapping light sources: removing glowstone preserves adjacent torch & redstone torch.
        let mut overlap = Chunk::new(ChunkPos::new(0, 0));
        let torch = BlockState::new(block::TORCH, 5);
        let rtorch = BlockState::new(block::REDSTONE_TORCH, 5);
        let a = overlap.set_block(5, 10, 5, glow);
        overlap.update_lighting_at(5, 10, 5, a, glow);
        let b = overlap.set_block(6, 10, 5, torch);
        overlap.update_lighting_at(6, 10, 5, b, torch);
        let c = overlap.set_block(8, 10, 5, rtorch);
        overlap.update_lighting_at(8, 10, 5, c, rtorch);

        let bl_at = |ch: &Chunk, x: usize, y: usize, z: usize| -> u8 {
            ch.sections[y >> 4]
                .as_ref()
                .map_or(0, |s| s.block_light.get(section_index(x, y & 0x0F, z)))
        };
        let rem_g = overlap.set_block(5, 10, 5, BlockState::AIR);
        overlap.update_lighting_at(5, 10, 5, rem_g, BlockState::AIR);
        assert_eq!(bl_at(&overlap, 6, 10, 5), 14);
        assert_eq!(bl_at(&overlap, 5, 10, 5), 13);
        assert_eq!(bl_at(&overlap, 8, 10, 5), 12);

        let rem_t = overlap.set_block(6, 10, 5, BlockState::AIR);
        overlap.update_lighting_at(6, 10, 5, rem_t, BlockState::AIR);
        assert_eq!(bl_at(&overlap, 8, 10, 5), 7);
        assert_eq!(bl_at(&overlap, 7, 10, 5), 6);
        assert_eq!(bl_at(&overlap, 5, 10, 5), 4);
    }

    #[test]
    fn arena_change_tracker_rolls_back_block_entities_and_uses_batch_updates() {
        let world = World::new(
            "be_rollback",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let p_skull = BlockPos::new(4, 65, 4);
        let p_chest = BlockPos::new(6, 65, 6);

        world.set_block(p_skull, BlockState::new(block::SKULL, 1));
        let mut skull_comp = a05777mc_nbt::NbtCompound::new();
        skull_comp.insert("id", "Skull");
        skull_comp.insert("x", p_skull.x);
        skull_comp.insert("y", p_skull.y);
        skull_comp.insert("z", p_skull.z);
        skull_comp.insert("SkullType", 3i8);
        let orig_be = ChunkBlockEntity {
            x: p_skull.x,
            y: p_skull.y,
            z: p_skull.z,
            id: "Skull".to_string(),
            nbt: a05777mc_nbt::to_bytes("", &skull_comp).unwrap(),
        };
        world.set_block_entity(orig_be.clone());

        let mut tracker = ArenaChangeTracker::new();
        // Break skull, then place stone on same spot (first snapshot must be preserved!).
        tracker.record_change_in_world(&world, p_skull, false);
        world.set_block(p_skull, BlockState::AIR);
        assert!(world.get_block_entity(p_skull).is_none());
        tracker.record_change_in_world(&world, p_skull, true);
        world.set_block(p_skull, BlockState::new(block::STONE, 0));

        // Player places chest + tile entity on previously empty air position.
        tracker.record_change_in_world(&world, p_chest, true);
        world.set_block(p_chest, BlockState::new(block::CHEST, 2));
        world.set_block_entity(ChunkBlockEntity {
            x: p_chest.x,
            y: p_chest.y,
            z: p_chest.z,
            id: "Chest".to_string(),
            nbt: Vec::new(),
        });
        assert!(world.get_block_entity(p_chest).is_some());

        let restored = tracker.rollback(&world);
        assert_eq!(restored.len(), 2);
        assert_eq!(world.get_block(p_skull), BlockState::new(block::SKULL, 1));
        assert_eq!(world.get_block_entity(p_skull), Some(orig_be));
        assert_eq!(world.get_block(p_chest), BlockState::AIR);
        assert!(world.get_block_entity(p_chest).is_none());
    }

    #[test]
    fn visit_non_air_blocks_reentrant_set_block_and_single_flight_chunk_load() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        struct CountingGenerator {
            calls: AtomicUsize,
        }
        impl WorldGenerator for CountingGenerator {
            fn generate_chunk(&self, pos: ChunkPos) -> Chunk {
                self.calls.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(25));
                let mut c = Chunk::new(pos);
                c.set_block(0, 64, 0, BlockState::new(block::STONE, 0));
                c.dirty = false;
                c
            }
            fn level_type(&self) -> &'static str {
                "default"
            }
            fn spawn_location(&self) -> Location {
                Location::new(0.5, 65.0, 0.5, 0.0, 0.0, true)
            }
        }

        let gen = Arc::new(CountingGenerator {
            calls: AtomicUsize::new(0),
        });
        let world = Arc::new(World::new(
            "single_flight",
            gen.clone(),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        ));

        // 8 threads concurrently requesting the exact same unloaded chunk must only generate ONCE!
        let mut threads = Vec::new();
        for _ in 0..8 {
            let w = Arc::clone(&world);
            threads.push(std::thread::spawn(move || {
                w.get_block(BlockPos::new(16 * 5, 64, -16 * 3))
            }));
        }
        for t in threads {
            assert_eq!(t.join().unwrap(), BlockState::new(block::STONE, 0));
        }
        assert_eq!(
            gen.calls.load(Ordering::SeqCst),
            1,
            "single-flight chunk lock must prevent duplicate generation stampede"
        );

        // Calling world.set_block inside visit_non_air_blocks must NOT self-deadlock!
        let mut visited = 0usize;
        world.visit_non_air_blocks(|pos, state| {
            assert_eq!(state, BlockState::new(block::STONE, 0));
            world.set_block(pos, BlockState::new(block::GOLD_BLOCK, 0));
            visited += 1;
        });
        assert_eq!(visited, 1);
        assert_eq!(
            world.get_block(BlockPos::new(16 * 5, 64, -16 * 3)),
            BlockState::new(block::GOLD_BLOCK, 0)
        );
    }

    #[test]
    fn entity_id_wraparound_tick_time_overflow_generators_path_traversal_and_block_fixes() {
        // 1. EntityIdAllocator wraps at i32::MAX -> 1 and never emits <= 0.
        let alloc_max = EntityIdAllocator::starting_at(i32::MAX);
        assert_eq!(alloc_max.allocate().0, i32::MAX);
        assert_eq!(alloc_max.allocate().0, 1);
        assert_eq!(alloc_max.allocate().0, 2);

        let alloc_neg = EntityIdAllocator::starting_at(-50);
        assert_eq!(alloc_neg.allocate().0, 1);
        assert_eq!(alloc_neg.allocate().0, 2);

        let alloc_zero = EntityIdAllocator::starting_at(0);
        assert_eq!(alloc_zero.allocate().0, 1);

        // 2. World::tick_time preserves negative frozen time and handles i64::MAX without overflow.
        let w = World::new(
            "time_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        w.set_time_of_day(-6000);
        w.tick_time();
        assert_eq!(w.world_age(), 1);
        assert_eq!(w.time_of_day(), -6000);

        w.set_time_of_day(i64::MAX);
        w.tick_time();
        assert_eq!(w.world_age(), 2);
        assert_eq!(w.time_of_day(), (i64::MAX.rem_euclid(24_000) + 1) % 24_000);

        // 3. create_generator("empty", 0) returns EmptyGenerator (all air), distinct from "void".
        let empty_gen = create_generator("empty", 0);
        assert_eq!(
            empty_gen.generate_chunk(ChunkPos::new(0, 0)).get_block(0, 63, 0),
            BlockState::AIR
        );
        let void_gen = create_generator("void", 0);
        assert_eq!(
            void_gen.generate_chunk(ChunkPos::new(0, 0)).get_block(0, 63, 0).block_id(),
            block::STONE
        );

        // 4. TerrainGenerator & VoidGenerator survive i32::MIN/16 and extreme ChunkPos without panic.
        let terrain = TerrainGenerator::new(42);
        let c_min = terrain.generate_chunk(ChunkPos::new(i32::MIN / 16, i32::MIN / 16));
        assert_eq!(c_min.get_block(0, 0, 0).block_id(), block::BEDROCK);
        let _ = terrain.generate_chunk(ChunkPos::new(i32::MIN, i32::MAX));
        let _ = void_gen.generate_chunk(ChunkPos::new(i32::MIN, i32::MAX));

        // TerrainGenerator::spawn_location sets on_ground = raw_surface >= SEA_LEVEL.
        for seed in 0i64..20 {
            let tg = TerrainGenerator::new(seed);
            let expected_ground = tg.surface_height(0, 0) >= SEA_LEVEL;
            assert_eq!(tg.spawn_location().on_ground, expected_ground);
        }

        // 5. AnvilStorage::new_under rejects path traversal & absolute paths.
        let base = std::path::Path::new("/tmp/a05777mc_worlds");
        assert!(AnvilStorage::new_under(base, std::path::Path::new("../escape")).is_err());
        assert!(AnvilStorage::new_under(base, std::path::Path::new("/etc/passwd")).is_err());
        assert!(AnvilStorage::new_under(base, std::path::Path::new("a/../../b")).is_err());
        assert!(AnvilStorage::new_under(base, std::path::Path::new("")).is_err());
        let ok_storage =
            AnvilStorage::new_under(base, std::path::Path::new("arenas/lighthouse")).unwrap();
        assert_eq!(
            ok_storage.region_dir(),
            base.join("arenas/lighthouse/region")
        );

        // 6. map_builder: build_bw_lobby preserves colonnade sea_lantern pillar caps, and
        //    import_and_enrich_lighthouse does not wipe out_dir on missing source.
        let lobby_dir = tempfile::tempdir().unwrap();
        map_builder::build_bw_lobby(lobby_dir.path()).unwrap();
        let lobby = World::new(
            "bw_lobby_check",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(lobby_dir.path())),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        for x in -12i32..=12 {
            let expected_id = if x.rem_euclid(4) == 0 {
                block::SEA_LANTERN
            } else {
                block::QUARTZ_BLOCK
            };
            assert_eq!(
                lobby.get_block(BlockPos::new(x, 72, -17)).block_id(),
                expected_id,
                "bw_lobby colonnade top at x={x} mismatch"
            );
        }

        let lh_out = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(lh_out.path().join("region")).unwrap();
        let sentinel = lh_out.path().join("region/r.0.0.mca");
        std::fs::write(&sentinel, vec![0x55u8; 8192]).unwrap();
        assert!(map_builder::import_and_enrich_lighthouse(
            lh_out.path().join("does_not_exist"),
            lh_out.path(),
        )
        .is_err());
        assert!(
            sentinel.exists(),
            "import_and_enrich_lighthouse must not clear out_dir when source is missing"
        );

        // 7. block.rs: terracotta -> HARDENED_CLAY, liquid/instant/soft hardness, bed vertical clamp.
        assert_eq!(
            block::block_id_by_name("terracotta"),
            Some(block::HARDENED_CLAY)
        );
        assert_eq!(block::block_hardness_ms(block::WATER), u64::MAX);
        assert_eq!(block::block_hardness_ms(block::FLOWING_WATER), u64::MAX);
        assert_eq!(block::block_hardness_ms(block::LAVA), u64::MAX);
        assert_eq!(block::block_hardness_ms(block::FLOWING_LAVA), u64::MAX);
        assert_eq!(block::block_hardness_ms(block::CARROTS), 0);
        assert_eq!(block::block_hardness_ms(block::POTATOES), 0);
        assert_eq!(block::block_hardness_ms(block::TRIPWIRE), 0);
        assert_eq!(block::block_hardness_ms(block::FLOWER_POT), 0);
        assert_eq!(block::block_hardness_ms(block::UNPOWERED_REPEATER), 0);
        assert_eq!(block::block_hardness_ms(block::LEVER), 750);
        assert_eq!(block::block_hardness_ms(block::RAIL), 1050);
        assert_eq!(block::block_hardness_ms(block::NETHERRACK), 600);

        let bed_world = World::new(
            "bed_clamp",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let foot = BlockPos::new(2, 65, 2);
        block::place_bed_blocks(&bed_world, foot, a05777mc_types::Direction::Up);
        assert_eq!(bed_world.get_block(foot), BlockState::new(block::BED, 0));
        assert_eq!(
            bed_world.get_block(BlockPos::new(2, 65, 3)),
            BlockState::new(block::BED, 0x08)
        );
        assert_eq!(
            bed_world.get_block(BlockPos::new(2, 66, 2)),
            BlockState::AIR,
            "Direction::Up must clamp to South, never placing bed head vertically"
        );
    }

    #[test]
    fn anvil_new_under_rejects_dot_world_remove_block_entity_loads_chunk_and_schematic_to_nbt_matches_dims()
    {
        // 1. AnvilStorage::new_under rejects "." and "./." after stripping CurDir
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        assert!(AnvilStorage::new_under(base, std::path::Path::new(".")).is_err());
        assert!(AnvilStorage::new_under(base, std::path::Path::new("./.")).is_err());
        let ok = AnvilStorage::new_under(base, std::path::Path::new("./subworld")).unwrap();
        assert_eq!(ok.region_dir(), base.join("subworld/region"));

        // 2. World::remove_block_entity loads an unloaded chunk from Anvil storage consistently
        //    with get_block_entity / set_block_entity.
        let world_dir = tempfile::tempdir().unwrap();
        let world = World::new(
            "be_remove_test",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(world_dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let pos = BlockPos::new(3, 65, 4);
        let cpos = pos.chunk_pos();
        let be = ChunkBlockEntity {
            x: pos.x,
            y: pos.y,
            z: pos.z,
            id: "Chest".to_string(),
            nbt: Vec::new(),
        };
        world.set_block_entity(be.clone());
        assert!(world.unload_chunk(cpos).unwrap());
        assert!(!world.is_chunk_loaded(cpos));

        let removed = world.remove_block_entity(pos);
        assert_eq!(
            removed.as_ref().map(|e| (e.x, e.y, e.z, e.id.as_str())),
            Some((pos.x, pos.y, pos.z, "Chest"))
        );
        assert!(world.unload_chunk(cpos).unwrap());
        assert!(world.get_block_entity(pos).is_none());

        // 3. Schematic::to_nbt produces slice lengths matching clamped dimensions and never OOMs
        let mut wide = Schematic::new(40_000, 1, 1);
        wide.set_block(0, 0, 0, BlockState::new(block::STONE, 0));
        wide.set_block(32_766, 0, 0, BlockState::new(block::GOLD_BLOCK, 0));
        let wide_nbt = wide.to_nbt();
        assert_eq!(wide_nbt.get_short("Width"), Some(i16::MAX));
        assert_eq!(
            wide_nbt.get_u8_array("Blocks").unwrap().len(),
            i16::MAX as usize
        );
        let reparsed = Schematic::from_nbt(&wide_nbt).unwrap();
        assert_eq!(reparsed.width, i16::MAX as u16);
        assert_eq!(reparsed.get_block(0, 0, 0), BlockState::new(block::STONE, 0));
        assert_eq!(
            reparsed.get_block(32_766, 0, 0),
            BlockState::new(block::GOLD_BLOCK, 0)
        );

        let corrupt_huge = Schematic {
            width: u16::MAX,
            height: u16::MAX,
            length: u16::MAX,
            offset: BlockPos::new(0, 0, 0),
            blocks: Vec::new(),
        };
        let safe_nbt = corrupt_huge.to_nbt();
        assert_eq!(safe_nbt.get_short("Width"), Some(0));
        assert!(safe_nbt.get_u8_array("Blocks").unwrap().is_empty());
    }

    #[test]
    #[should_panic(expected = "MAX_SCHEMATIC_VOLUME")]
    fn schematic_new_guards_against_oom_volume() {
        let _ = Schematic::new(1000, 1000, 1000);
    }

    #[test]
    fn bw_lobby_east_parkour_is_physically_reachable_in_builder_and_disk_assets() {
        use crate::map_builder::{
            ParkourPad, BW_LOBBY_PARKOUR_PADS, BW_LOBBY_PARKOUR_SLIME_CUSHION,
            BW_LOBBY_PARKOUR_TAKEOFF,
        };
        use std::path::PathBuf;

        fn assert_parkour_reachable(world: &World, label: &str) {
            assert_eq!(
                BW_LOBBY_PARKOUR_PADS.len(),
                11,
                "{label}: expected 11 elevated parkour steps (y=65..=75)"
            );
            let summit = BW_LOBBY_PARKOUR_PADS.last().copied().unwrap();
            assert_eq!(
                (summit.size_x, summit.size_z, summit.y),
                (3, 3, 75),
                "{label}: summit reward viewing deck must be 3x3 at y=75"
            );

            // Known NPC pedestal footprints from config/lobby.toml & build_bw_lobby (must never collide)
            let npc_pedestals: [(i32, i32); 7] = [
                (-10, -11),
                (-6, -13),
                (-2, -14),
                (2, -14),
                (6, -13),
                (10, -11),
                (0, -6),
            ];

            // Ensure elevated pads never overlap each other in XZ
            for (i, a) in BW_LOBBY_PARKOUR_PADS.iter().enumerate() {
                for (j, b) in BW_LOBBY_PARKOUR_PADS.iter().enumerate().skip(i + 1) {
                    let x_overlap = a.min_x < b.max_x_exclusive() && b.min_x < a.max_x_exclusive();
                    let z_overlap = a.min_z < b.max_z_exclusive() && b.min_z < a.max_z_exclusive();
                    assert!(
                        !(x_overlap && z_overlap),
                        "{label}: parkour step {} and step {} overlap in XZ",
                        i + 1,
                        j + 1
                    );
                }
            }

            let mut route: Vec<ParkourPad> = Vec::with_capacity(1 + BW_LOBBY_PARKOUR_PADS.len());
            route.push(BW_LOBBY_PARKOUR_TAKEOFF);
            route.extend_from_slice(&BW_LOBBY_PARKOUR_PADS);

            // 1. Validate every pad's blocks, solid non-slime footing, island bounds, NPC separation, and 4-block headroom.
            for (step_idx, pad) in route.iter().enumerate() {
                for x in pad.min_x..pad.max_x_exclusive() {
                    for z in pad.min_z..pad.max_z_exclusive() {
                        let dist = (x as f64 + 0.5).hypot(z as f64 + 0.5);
                        assert!(
                            dist <= 34.0,
                            "{label}: step {step_idx} block ({x}, {}, {z}) outside island radius (dist={dist:.2})",
                            pad.y
                        );
                        assert!(
                            x.abs() > 4 || z.abs() > 4,
                            "{label}: step {step_idx} overlaps central spawn mosaic at ({x}, {z})"
                        );
                        for &(nx, nz) in &npc_pedestals {
                            assert!(
                                (x - nx).abs() > 1 || (z - nz).abs() > 1,
                                "{label}: step {step_idx} collides with NPC pedestal ({nx}, {nz})"
                            );
                        }

                        let floor = world.get_block(BlockPos::new(x, pad.y, z));
                        assert!(
                            block::is_solid(floor.block_id()),
                            "{label}: step {step_idx} block ({x}, {}, {z}) must be solid, found {floor:?}",
                            pad.y
                        );
                        assert_ne!(
                            floor.block_id(),
                            block::SLIME_BLOCK,
                            "{label}: step {step_idx} climbing pad ({x}, {}, {z}) must not be SLIME_BLOCK",
                            pad.y
                        );

                        for clear_y in (pad.y + 1)..=(pad.y + 4) {
                            let above = world.get_block(BlockPos::new(x, clear_y, z));
                            assert!(
                                above.is_air(),
                                "{label}: step {step_idx} headroom ({x}, {clear_y}, {z}) must be AIR, found {above:?}"
                            );
                        }
                    }
                }
            }

            // 2. Verify summit 3×3 reward viewing deck decorative composition (diamond center, sea lantern corners, gold edges).
            for dx in 0..3 {
                for dz in 0..3 {
                    let pos = BlockPos::new(summit.min_x + dx, summit.y, summit.min_z + dz);
                    let expected_id = if dx == 1 && dz == 1 {
                        block::DIAMOND_BLOCK
                    } else if dx != 1 && dz != 1 {
                        block::SEA_LANTERN
                    } else {
                        block::GOLD_BLOCK
                    };
                    assert_eq!(
                        world.get_block(pos).block_id(),
                        expected_id,
                        "{label}: summit viewing deck block at {pos:?} mismatch"
                    );
                }
            }

            // 3. Verify decorative ground-level slime safety cushion beneath summit deck.
            for x in BW_LOBBY_PARKOUR_SLIME_CUSHION.min_x
                ..BW_LOBBY_PARKOUR_SLIME_CUSHION.max_x_exclusive()
            {
                for z in BW_LOBBY_PARKOUR_SLIME_CUSHION.min_z
                    ..BW_LOBBY_PARKOUR_SLIME_CUSHION.max_z_exclusive()
                {
                    assert_eq!(
                        world
                            .get_block(BlockPos::new(x, BW_LOBBY_PARKOUR_SLIME_CUSHION.y, z))
                            .block_id(),
                        block::SLIME_BLOCK,
                        "{label}: slime safety cushion missing at ({x}, {}, {z})",
                        BW_LOBBY_PARKOUR_SLIME_CUSHION.y
                    );
                    for clear_y in (BW_LOBBY_PARKOUR_SLIME_CUSHION.y + 1)..summit.y {
                        assert!(
                            world.get_block(BlockPos::new(x, clear_y, z)).is_air(),
                            "{label}: drop shaft above slime cushion at ({x}, {clear_y}, {z}) must be AIR"
                        );
                    }
                }
            }

            // 4. Verify every consecutive jump satisfies vanilla Minecraft physics (0 <= Δy <= 1, reachable edge gap,
            //    and completely unobstructed 3D jump corridor).
            for (idx, pair) in route.windows(2).enumerate() {
                let prev = pair[0];
                let next = pair[1];
                let dy = next.y - prev.y;
                let edge_gap = prev.horizontal_edge_gap(next);

                assert!(
                    (0..=1).contains(&dy),
                    "{label}: jump {idx} -> {} has impossible Δy = {dy} (vanilla limit is +1)",
                    idx + 1
                );
                let max_gap = if dy == 1 { 2.2 } else { 2.8 };
                assert!(
                    edge_gap <= max_gap,
                    "{label}: jump {idx} -> {} edge_gap = {edge_gap:.3} exceeds vanilla Δy={dy} limit ({max_gap})",
                    idx + 1
                );
                if idx >= 1 && dy == 1 {
                    assert!(
                        (1.0..=2.0).contains(&edge_gap),
                        "{label}: elevated jump {idx} -> {} edge_gap = {edge_gap:.3} should stay within comfortable 1.0..=2.0 range",
                        idx + 1
                    );
                }

                // Entire 3D corridor bounding prev & next from prev.y+1..=next.y+4 must be air except next itself.
                let min_x = prev.min_x.min(next.min_x);
                let max_x = prev.max_x_exclusive().max(next.max_x_exclusive());
                let min_z = prev.min_z.min(next.min_z);
                let max_z = prev.max_z_exclusive().max(next.max_z_exclusive());
                for x in min_x..max_x {
                    for z in min_z..max_z {
                        for y in (prev.y + 1)..=(next.y + 4) {
                            let st = world.get_block(BlockPos::new(x, y, z));
                            if y == next.y && next.contains_xz(x, z) {
                                assert!(
                                    block::is_solid(st.block_id()),
                                    "{label}: landing pad {idx} -> {} at ({x}, {y}, {z}) must be solid",
                                    idx + 1
                                );
                            } else {
                                assert!(
                                    st.is_air(),
                                    "{label}: jump {idx} -> {} corridor obstructed at ({x}, {y}, {z}) by {st:?}",
                                    idx + 1
                                );
                            }
                        }
                    }
                }
            }
        }

        // A. Verify freshly built bw_lobby from map_builder::build_bw_lobby (Anvil round-trip)
        let built_dir = tempfile::tempdir().unwrap();
        map_builder::build_bw_lobby(built_dir.path()).unwrap();
        let (built_chunks, built_ids) = map_builder::inspect_world_stats(built_dir.path()).unwrap();
        assert!(built_chunks >= 24, "built bw_lobby chunks regressed: {built_chunks}");
        assert!(
            built_ids.len() >= 22,
            "built bw_lobby block variety regressed: {}",
            built_ids.len()
        );
        assert!(
            built_ids.contains(&block::SLIME_BLOCK),
            "built bw_lobby should retain decorative SLIME_BLOCK"
        );
        let built_world = World::new(
            "bw_lobby_built",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(built_dir.path())),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        built_world.prewarm_existing_chunks().unwrap();
        assert_parkour_reachable(&built_world, "build_bw_lobby");

        // B. Verify on-disk maps/bw_lobby asset directory matches identical reachability guarantees
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf();
        let disk_dir = repo_root.join("maps/bw_lobby");
        let (disk_chunks, disk_ids) = map_builder::inspect_world_stats(&disk_dir).unwrap();
        assert!(disk_chunks >= 24, "disk maps/bw_lobby chunks regressed: {disk_chunks}");
        assert!(
            disk_ids.len() >= 22,
            "disk maps/bw_lobby block variety regressed: {}",
            disk_ids.len()
        );
        assert!(
            disk_ids.contains(&block::SLIME_BLOCK),
            "disk maps/bw_lobby should retain decorative SLIME_BLOCK"
        );
        let disk_world = World::new(
            "bw_lobby_disk",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(&disk_dir)),
            Difficulty::Peaceful,
            Dimension::Overworld,
        );
        disk_world.prewarm_existing_chunks().unwrap();
        assert_parkour_reachable(&disk_world, "maps/bw_lobby");
    }

    #[test]
    fn chunk_revision_sample_block_box_empty_void_fast_path_and_skybridge_lighting() {
        // 1. Chunk revision is globally monotonic (>= 1) and increments on block, biome, block-entity, and lighting ops.
        let mut chunk = Chunk::new(ChunkPos::new(0, 0));
        let initial_rev = chunk.revision();
        assert!(initial_rev >= 1);
        chunk.set_block(1, 64, 1, BlockState::new(block::STONE, 0));
        let rev_after_block = chunk.revision();
        assert!(rev_after_block > initial_rev);
        chunk.set_biome(1, 1, 2);
        let rev_after_biome = chunk.revision();
        assert!(rev_after_biome > rev_after_block);
        chunk.set_block_entity(ChunkBlockEntity {
            x: 1,
            y: 64,
            z: 1,
            id: "Sign".to_string(),
            nbt: Vec::new(),
        });
        let rev_after_be = chunk.revision();
        assert!(rev_after_be > rev_after_biome);
        assert!(chunk.remove_block_entity(BlockPos::new(1, 64, 1)).is_some());
        let rev_after_rm = chunk.revision();
        assert!(rev_after_rm > rev_after_be);
        chunk.recalculate_skylight();
        assert!(chunk.revision() > rev_after_rm);

        // 2. Empty-void fast path: read-only queries & chunk payload streaming do NOT cache empty chunks!
        let dir = tempfile::tempdir().unwrap();
        let void_world = World::new(
            "empty_void_fast",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let empty_cpos = ChunkPos::new(12, -8);
        assert_eq!(void_world.get_chunk_revision(empty_cpos), None);
        assert_eq!(void_world.get_block(BlockPos::new(192, 64, -128)), BlockState::AIR);
        assert!(void_world.get_chunk_block_entities(empty_cpos).is_empty());
        let (mask, payload) = void_world.get_or_load_chunk_payload_1_8_9(empty_cpos, true);
        assert_eq!(mask, 0x0001);
        assert_eq!(payload.len(), 8192 + 2048 + 2048 + 256);
        assert_eq!(void_world.loaded_chunk_count(), 0);
        assert!(!void_world.is_chunk_loaded(empty_cpos));

        // Bridging into void with set_block creates and caches the chunk on demand.
        let bridge_pos = BlockPos::new(192, 64, -128);
        void_world.set_block(bridge_pos, BlockState::new(block::WOOL, 14));
        assert_eq!(void_world.loaded_chunk_count(), 1);
        assert!(void_world.is_chunk_loaded(empty_cpos));
        assert!(void_world.get_chunk_revision(empty_cpos).unwrap() > 1);
        assert_eq!(void_world.get_block(bridge_pos), BlockState::new(block::WOOL, 14));

        // 3. sample_block_box matches get_block_if_loaded across chunk boundaries, negative coords, and OOB Y.
        let sample_world = World::new(
            "sample_box",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let p_neg = BlockPos::new(-1, 0, -1);
        let p_pos = BlockPos::new(0, 1, 0);
        let p_mid = BlockPos::new(1, 2, -2);
        sample_world.set_block(p_neg, BlockState::new(block::STONE, 0));
        sample_world.set_block(p_pos, BlockState::new(block::WOOL, 11));
        sample_world.set_block(p_mid, BlockState::new(block::GLASS, 0));
        let (min_x, min_y, min_z) = (-2, -1, -2);
        let (dx, dy, dz) = (4, 5, 4);
        let mut out = vec![BlockState::new(block::BEDROCK, 0); dx * dy * dz];
        sample_world.sample_block_box(min_x, min_y, min_z, dx, dy, dz, &mut out);
        for iy in 0..dy {
            for iz in 0..dz {
                for ix in 0..dx {
                    let pos = BlockPos::new(min_x + ix as i32, min_y + iy as i32, min_z + iz as i32);
                    let expected = sample_world.get_block_if_loaded(pos).unwrap_or(BlockState::AIR);
                    assert_eq!(out[(iy * dz + iz) * dx + ix], expected, "mismatch at {pos:?}");
                }
            }
        }

        // 4. Incremental skybridge placement above empty sections matches full recalculate_skylight.
        let mut inc_chunk = Chunk::new(ChunkPos::new(0, 0));
        let mut full_chunk = Chunk::new(ChunkPos::new(0, 0));
        let stone = BlockState::new(block::STONE, 0);
        for x in 0..16 {
            for z in 0..16 {
                inc_chunk.set_block(x, 0, z, stone);
                full_chunk.set_block(x, 0, z, stone);
            }
        }
        inc_chunk.recalculate_skylight();
        let wool = BlockState::new(block::WOOL, 0);
        for x in 4..10 {
            let prev = inc_chunk.set_block(x, 64, 7, wool);
            inc_chunk.update_lighting_at(x, 64, 7, prev, wool);
            full_chunk.set_block(x, 64, 7, wool);
        }
        full_chunk.recalculate_skylight();
        assert_eq!(
            inc_chunk.sections[0].as_ref().unwrap().sky_light,
            full_chunk.sections[0].as_ref().unwrap().sky_light
        );
        assert_eq!(
            inc_chunk.sections[4].as_ref().unwrap().sky_light,
            full_chunk.sections[4].as_ref().unwrap().sky_light
        );

        // 5. ArenaChangeTracker shrinks capacity cleanly after rollback > 256 entries.
        let mut tracker = ArenaChangeTracker::new();
        for i in 0..400 {
            let pos = BlockPos::new(i, 64, 0);
            tracker.record_change(pos, BlockState::AIR, true);
        }
        let _ = tracker.rollback(&sample_world);
        assert_eq!(tracker.changed_count(), 0);
        assert_eq!(tracker.player_placed_count(), 0);
    }

    #[test]
    fn unload_chunk_if_idle_saves_dirty_protects_unbacked_and_respects_recency() {
        let dir = tempfile::tempdir().unwrap();
        let disk_world = World::new(
            "idle_disk",
            Arc::new(FlatGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );

        let dirty_block = BlockPos::new(5, 10, 5);
        let dirty_cpos = dirty_block.chunk_pos();
        let clean_cpos = ChunkPos::new(3, -2);
        let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);

        // 1. Dirty chunk on writable disk-backed world:
        //    recently accessed -> rejected; idle -> saved to Anvil, unloaded, and reloads exact block.
        let before_access = monotonic_ms();
        disk_world.set_block(dirty_block, diamond);
        disk_world.ensure_chunk_loaded(clean_cpos);
        assert_eq!(disk_world.loaded_chunk_count(), 2);

        let positions = disk_world.loaded_chunk_positions();
        assert_eq!(positions.len(), 2);
        assert!(positions.contains(&dirty_cpos));
        assert!(positions.contains(&clean_cpos));

        // Cutoff strictly before creation timestamp -> neither chunk is idle.
        let past_cutoff = before_access.saturating_sub(1);
        assert!(disk_world
            .loaded_chunk_candidates_for_unload(past_cutoff, false)
            .is_empty());
        assert!(!disk_world
            .unload_chunk_if_idle(dirty_cpos, past_cutoff, false)
            .unwrap());
        assert!(!disk_world
            .unload_chunk_if_idle(clean_cpos, past_cutoff, false)
            .unwrap());
        assert_eq!(disk_world.loaded_chunk_count(), 2);

        // Cutoff >= now -> both clean and writable dirty chunks are candidates and unload cleanly.
        let future_cutoff = monotonic_ms().saturating_add(1);
        let candidates = disk_world.loaded_chunk_candidates_for_unload(future_cutoff, false);
        assert_eq!(candidates.len(), 2);
        assert!(candidates.contains(&dirty_cpos));
        assert!(candidates.contains(&clean_cpos));

        assert!(disk_world
            .unload_chunk_if_idle(clean_cpos, future_cutoff, false)
            .unwrap());
        assert_eq!(disk_world.loaded_chunk_count(), 1);
        assert!(!disk_world.is_chunk_loaded(clean_cpos));

        assert!(disk_world
            .unload_chunk_if_idle(dirty_cpos, future_cutoff, false)
            .unwrap());
        assert_eq!(disk_world.loaded_chunk_count(), 0);
        assert!(!disk_world.is_chunk_loaded(dirty_cpos));

        // Unloading an already-unloaded chunk returns Ok(false).
        assert!(!disk_world
            .unload_chunk_if_idle(dirty_cpos, future_cutoff, false)
            .unwrap());

        // Reloading from Anvil restores the exact persisted block data.
        assert_eq!(disk_world.get_block(dirty_block), diamond);
        assert_eq!(disk_world.loaded_chunk_count(), 1);

        // 2. Read-only world: dirty chunk is PROTECTED when allow_discard_dirty == false,
        //    while clean chunk unloads cleanly.
        let ro_world = World::new_readonly(
            "idle_ro",
            Arc::new(FlatGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let edited = BlockState::new(block::EMERALD_BLOCK, 0);
        ro_world.set_block(dirty_block, edited);
        ro_world.ensure_chunk_loaded(clean_cpos);

        let cutoff = monotonic_ms().saturating_add(1);
        let ro_candidates = ro_world.loaded_chunk_candidates_for_unload(cutoff, false);
        assert_eq!(ro_candidates, vec![clean_cpos]);

        assert!(!ro_world
            .unload_chunk_if_idle(dirty_cpos, cutoff, false)
            .unwrap());
        assert!(ro_world.is_chunk_loaded(dirty_cpos));
        assert_eq!(ro_world.get_block_if_loaded(dirty_block), Some(edited));

        // Clean chunk in read-only world still unloads cleanly.
        assert!(ro_world
            .unload_chunk_if_idle(clean_cpos, cutoff, false)
            .unwrap());
        assert!(!ro_world.is_chunk_loaded(clean_cpos));
        assert_eq!(ro_world.loaded_chunk_count(), 1);

        // Explicit allow_discard_dirty = true discards without writing to disk.
        let cutoff2 = monotonic_ms().saturating_add(1);
        assert!(ro_world
            .unload_chunk_if_idle(dirty_cpos, cutoff2, true)
            .unwrap());
        assert_eq!(ro_world.loaded_chunk_count(), 0);
        assert_eq!(ro_world.get_block(dirty_block), diamond);

        // 3. Storage-less world (storage = None): dirty chunk is PROTECTED when allow_discard_dirty == false,
        //    clean chunk unloads cleanly.
        let mem_world = World::new(
            "idle_mem",
            Arc::new(FlatGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let gold = BlockState::new(block::GOLD_BLOCK, 0);
        mem_world.set_block(dirty_block, gold);
        mem_world.ensure_chunk_loaded(clean_cpos);

        let mem_cutoff = monotonic_ms().saturating_add(1);
        let mem_candidates = mem_world.loaded_chunk_candidates_for_unload(mem_cutoff, false);
        assert_eq!(mem_candidates, vec![clean_cpos]);

        assert!(!mem_world
            .unload_chunk_if_idle(dirty_cpos, mem_cutoff, false)
            .unwrap());
        assert!(mem_world.is_chunk_loaded(dirty_cpos));
        assert_eq!(mem_world.get_block_if_loaded(dirty_block), Some(gold));

        assert!(mem_world
            .unload_chunk_if_idle(clean_cpos, mem_cutoff, false)
            .unwrap());
        assert_eq!(mem_world.loaded_chunk_count(), 1);

        // 4. touch_chunk unconditionally refreshes timestamp so a chunk accessed after cutoff aborts unload.
        let touch_cpos = ChunkPos::new(7, 7);
        mem_world.ensure_chunk_loaded(touch_cpos);
        let before_touch = monotonic_ms();
        std::thread::sleep(std::time::Duration::from_millis(5));
        mem_world.touch_chunk(touch_cpos);
        assert!(!mem_world
            .unload_chunk_if_idle(touch_cpos, before_touch, false)
            .unwrap());
        assert!(mem_world.is_chunk_loaded(touch_cpos));

        let after_touch = monotonic_ms().saturating_add(1);
        assert!(mem_world
            .unload_chunk_if_idle(touch_cpos, after_touch, false)
            .unwrap());
        assert!(!mem_world.is_chunk_loaded(touch_cpos));
    }

    #[test]
    fn known_empty_void_chunks_world_id_and_probe_for_wire() {
        let flat_world = World::new(
            "flat_id",
            Arc::new(FlatGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        let mem_void = World::new(
            "mem_void",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        assert!(flat_world.id() >= 1);
        assert!(mem_void.id() > flat_world.id());
        assert!(!flat_world.is_empty_void());
        assert!(mem_void.is_empty_void());

        // 1. Pure EmptyGenerator without storage: every unloaded chunk is known-empty (AIR)
        //    without allocating it, until `set_block` promotes it into `chunks`.
        let cpos = ChunkPos::new(4, -3);
        let bpos = BlockPos::new(cpos.x * 16 + 2, 64, cpos.z * 16 + 5);
        assert!(!mem_void.is_chunk_loaded(cpos));
        assert!(mem_void.is_chunk_known_empty(cpos));
        assert!(mem_void.is_chunk_loaded_or_empty(cpos));
        assert_eq!(mem_void.get_block_if_loaded(bpos), None);
        assert_eq!(mem_void.get_block_if_loaded_or_empty(bpos), Some(BlockState::AIR));
        assert_eq!(mem_void.loaded_chunk_count(), 0);
        assert!(!flat_world.is_chunk_known_empty(cpos));
        assert_eq!(flat_world.get_block_if_loaded_or_empty(bpos), None);

        let stone = BlockState::new(block::STONE, 0);
        mem_void.set_block(bpos, stone);
        assert!(mem_void.is_chunk_loaded(cpos));
        assert!(!mem_void.is_chunk_known_empty(cpos));
        assert!(mem_void.is_chunk_loaded_or_empty(cpos));
        assert_eq!(mem_void.get_block_if_loaded_or_empty(bpos), Some(stone));
        assert_eq!(
            mem_void.get_block_if_loaded_or_empty(BlockPos::new(bpos.x, 300, bpos.z)),
            Some(BlockState::AIR)
        );

        // 2. Disk-backed EmptyGenerator with AnvilStorage: unprobed chunks return false/None,
        //    probing distinguishes missing (Ok(false) -> known-empty) from existing (Ok(true))
        //    and never caches corrupt reads (Err) as empty.
        let dir = tempfile::tempdir().unwrap();
        let existing_pos = BlockPos::new(3, 65, 7);
        let existing_cpos = existing_pos.chunk_pos();
        let missing_pos = BlockPos::new(32 + 1, 64, -16 + 2);
        let missing_cpos = missing_pos.chunk_pos();
        let diamond = BlockState::new(block::DIAMOND_BLOCK, 0);
        {
            let seed = World::new(
                "seed_void",
                Arc::new(EmptyGenerator::new()),
                Some(AnvilStorage::new(dir.path())),
                Difficulty::Normal,
                Dimension::Overworld,
            );
            seed.set_block(existing_pos, diamond);
            assert_eq!(seed.save_all_dirty().unwrap(), 1);
        }

        // Write a corrupt chunk header in region r.1.0.mca slot (0, 0) -> ChunkPos(32, 0).
        let corrupt_cpos = ChunkPos::new(32, 0);
        let raw_storage = AnvilStorage::new(dir.path());
        std::fs::create_dir_all(raw_storage.region_dir()).unwrap();
        let mut raw = vec![0u8; 4096 * 3];
        raw[0..4].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
        raw[8192..8196].copy_from_slice(&4096u32.to_be_bytes());
        raw[8196] = 2;
        std::fs::write(raw_storage.region_dir().join("r.1.0.mca"), &raw).unwrap();

        let disk_void = World::new_readonly(
            "disk_void",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        assert!(disk_void.id() > mem_void.id());

        // Before probing, neither missing nor existing chunks are reported known-empty.
        assert!(!disk_void.is_chunk_known_empty(missing_cpos));
        assert!(!disk_void.is_chunk_loaded_or_empty(missing_cpos));
        assert_eq!(disk_void.get_block_if_loaded_or_empty(missing_pos), None);
        assert!(!disk_void.is_chunk_known_empty(existing_cpos));
        assert!(!disk_void.is_chunk_loaded_or_empty(existing_cpos));
        assert_eq!(disk_void.get_block_if_loaded_or_empty(existing_pos), None);

        // Probing missing chunk marks it known-empty without loading it into `chunks`.
        assert!(!disk_void.probe_chunk_for_wire(missing_cpos).unwrap());
        assert!(!disk_void.is_chunk_loaded(missing_cpos));
        assert!(disk_void.is_chunk_known_empty(missing_cpos));
        assert!(disk_void.is_chunk_loaded_or_empty(missing_cpos));
        assert_eq!(
            disk_void.get_block_if_loaded_or_empty(missing_pos),
            Some(BlockState::AIR)
        );
        assert_eq!(disk_void.loaded_chunk_count(), 0);

        // Probing existing chunk loads it and returns its real block.
        assert!(disk_void.probe_chunk_for_wire(existing_cpos).unwrap());
        assert!(disk_void.is_chunk_loaded(existing_cpos));
        assert!(!disk_void.is_chunk_known_empty(existing_cpos));
        assert_eq!(
            disk_void.get_block_if_loaded_or_empty(existing_pos),
            Some(diamond)
        );

        // Probing a corrupt chunk returns Err without poisoning `known_empty_chunks`.
        assert!(matches!(
            disk_void.probe_chunk_for_wire(corrupt_cpos),
            Err(AnvilError::CorruptRegion(_))
        ));
        assert!(!disk_void.is_chunk_loaded(corrupt_cpos));
        assert!(!disk_void.is_chunk_known_empty(corrupt_cpos));
        assert_eq!(
            disk_void.get_block_if_loaded_or_empty(BlockPos::new(32 * 16, 64, 0)),
            None
        );

        // Editing a previously known-empty chunk promotes it; unloading does not re-mark it empty.
        let wool = BlockState::new(block::WOOL, 14);
        disk_void.set_block(missing_pos, wool);
        assert!(disk_void.is_chunk_loaded(missing_cpos));
        assert!(!disk_void.is_chunk_known_empty(missing_cpos));
        assert_eq!(disk_void.get_block_if_loaded_or_empty(missing_pos), Some(wool));
        assert!(disk_void.unload_chunk(missing_cpos).unwrap());
        assert!(!disk_void.is_chunk_loaded(missing_cpos));
        assert!(!disk_void.is_chunk_known_empty(missing_cpos));

        // Also verify writable disk-backed worlds still re-probe after unloading.
        let rw_void = World::new(
            "rw_void",
            Arc::new(EmptyGenerator::new()),
            Some(AnvilStorage::new(dir.path())),
            Difficulty::Normal,
            Dimension::Overworld,
        );
        assert!(!rw_void.probe_chunk_for_wire(missing_cpos).unwrap());
        assert!(rw_void.is_chunk_known_empty(missing_cpos));
        rw_void.set_block(missing_pos, wool);
        assert!(rw_void.unload_chunk(missing_cpos).unwrap());
        assert!(!rw_void.is_chunk_known_empty(missing_cpos));
        assert!(rw_void.probe_chunk_for_wire(missing_cpos).unwrap());
        assert_eq!(rw_void.get_block_if_loaded_or_empty(missing_pos), Some(wool));
    }
}
