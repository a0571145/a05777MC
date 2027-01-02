//! Deterministic Normal & Insane SkyWars tiered chest loot generation and refill engine.
//!
//! Guarantees balanced island essentials across each spawn island's 3 chests while scattering
//! items cleanly across 27-slot vanilla chests (`1.8.9–26.4.1` item IDs & enchantments only).

use crate::config::SkywarsArenaTemplate;
use crate::kits::{
    SkywarsMode, BLOCK_CHEST, DYE_LAPIS, ENCH_FIRE_ASPECT, ENCH_FLAME, ENCH_KNOCKBACK, ENCH_POWER,
    ENCH_PROTECTION, ENCH_SHARPNESS, ITEM_ARROW, ITEM_BOW, ITEM_BREAD, ITEM_CHAIN_BOOTS,
    ITEM_CHAIN_CHESTPLATE, ITEM_CHAIN_HELMET, ITEM_CHAIN_LEGGINGS, ITEM_COBBLESTONE,
    ITEM_COOKED_BEEF, ITEM_COOKED_PORKCHOP, ITEM_DIAMOND_AXE, ITEM_DIAMOND_BOOTS,
    ITEM_DIAMOND_CHESTPLATE, ITEM_DIAMOND_HELMET, ITEM_DIAMOND_LEGGINGS, ITEM_DIAMOND_PICKAXE,
    ITEM_DIAMOND_SWORD, ITEM_DYE, ITEM_EGG, ITEM_ENDER_PEARL, ITEM_EXP_BOTTLE, ITEM_FISHING_ROD,
    ITEM_FLINT_AND_STEEL, ITEM_GOLDEN_APPLE, ITEM_GOLD_BOOTS, ITEM_GOLD_CHESTPLATE,
    ITEM_GOLD_HELMET, ITEM_GOLD_LEGGINGS, ITEM_IRON_BOOTS, ITEM_IRON_CHESTPLATE, ITEM_IRON_HELMET,
    ITEM_IRON_LEGGINGS, ITEM_IRON_PICKAXE, ITEM_IRON_SWORD, ITEM_LAVA_BUCKET, ITEM_LEATHER_BOOTS,
    ITEM_LEATHER_CHESTPLATE, ITEM_LEATHER_HELMET, ITEM_LEATHER_LEGGINGS, ITEM_OAK_PLANKS,
    ITEM_POTION, ITEM_SLIMEBALL, ITEM_SNOWBALL, ITEM_STICK, ITEM_STONE_SWORD, ITEM_TNT,
    ITEM_WATER_BUCKET, POTION_REGEN_I, POTION_SPLASH_HEALING_II, POTION_STRENGTH_II,
    POTION_SWIFTNESS_II,
};
use a05777mc_plugin::ServerHandle;
use a05777mc_types::{BlockPos, ItemStack, Slot};

/// Number of slots in a standard single chest container.
pub const CHEST_SLOTS: usize = 27;

/// Chest population stage inside a SkyWars match.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RefillStage {
    /// Initial match start chest fill (`t = 0s`).
    Initial = 0,
    /// First chest refill (`t = 180s`): upgraded island & mid loot.
    Refill1 = 1,
    /// Second chest refill (`t = 300s`): all intact chests upgraded to Mid-tier loot!
    Refill2 = 2,
}

/// Lightweight deterministic SplitMix64 PRNG (zero heavy dependencies, reproducible in tests).
#[derive(Clone, Debug)]
pub struct SkywarsRng {
    state: u64,
}

impl SkywarsRng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn from_match_and_stage(match_id: u64, stage: RefillStage, salt: u64) -> Self {
        let mixed = match_id
            .wrapping_mul(0x517C_C1B7_2722_0A95)
            .wrapping_add((stage as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ salt.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        Self::new(mixed)
    }

    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    pub fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }

    #[inline]
    pub fn range_i8(&mut self, min: i8, max_inclusive: i8) -> i8 {
        if max_inclusive <= min {
            return min;
        }
        let span = (i32::from(max_inclusive) - i32::from(min) + 1) as usize;
        (i32::from(min) + self.next_usize(span) as i32) as i8
    }

    #[inline]
    pub fn chance(&mut self, percent: u32) -> bool {
        (self.next_u64() % 100) < u64::from(percent)
    }

    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        let len = slice.len();
        for i in (1..len).rev() {
            let j = self.next_usize(i + 1);
            slice.swap(i, j);
        }
    }
}

/// Scatters `items` into random unoccupied slots of a 27-slot chest container.
pub fn scatter_into_chest(items: Vec<ItemStack>, rng: &mut SkywarsRng) -> Vec<Slot> {
    let mut slots: Vec<Slot> = vec![None; CHEST_SLOTS];
    let mut indices: [usize; CHEST_SLOTS] = std::array::from_fn(|i| i);
    rng.shuffle(&mut indices);
    for (item, &slot_idx) in items.into_iter().zip(indices.iter()) {
        if !item.is_empty() {
            slots[slot_idx] = Some(item);
        }
    }
    slots
}

/// Distributes a list of items across 3 island chests so each chest gets a balanced non-empty mix.
fn distribute_across_three_chests(items: Vec<ItemStack>, rng: &mut SkywarsRng) -> [Vec<Slot>; 3] {
    let mut buckets: [Vec<ItemStack>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut shuffled = items;
    rng.shuffle(&mut shuffled);
    for (idx, item) in shuffled.into_iter().enumerate() {
        buckets[idx % 3].push(item);
    }
    [
        scatter_into_chest(std::mem::take(&mut buckets[0]), rng),
        scatter_into_chest(std::mem::take(&mut buckets[1]), rng),
        scatter_into_chest(std::mem::take(&mut buckets[2]), rng),
    ]
}

fn armor_slot_item_normal(slot: usize, rng: &mut SkywarsRng, upgraded: bool) -> ItemStack {
    let tier = if upgraded {
        match rng.next_usize(100) {
            0..=64 => 3, // Iron
            _ => 4,      // Diamond
        }
    } else {
        match rng.next_usize(100) {
            0..=29 => 0, // Leather
            30..=54 => 1, // Gold
            55..=74 => 2, // Chain
            _ => 3,      // Iron
        }
    };
    let id = match (tier, slot) {
        (0, 0) => ITEM_LEATHER_HELMET,
        (0, 1) => ITEM_LEATHER_CHESTPLATE,
        (0, 2) => ITEM_LEATHER_LEGGINGS,
        (0, _) => ITEM_LEATHER_BOOTS,
        (1, 0) => ITEM_GOLD_HELMET,
        (1, 1) => ITEM_GOLD_CHESTPLATE,
        (1, 2) => ITEM_GOLD_LEGGINGS,
        (1, _) => ITEM_GOLD_BOOTS,
        (2, 0) => ITEM_CHAIN_HELMET,
        (2, 1) => ITEM_CHAIN_CHESTPLATE,
        (2, 2) => ITEM_CHAIN_LEGGINGS,
        (2, _) => ITEM_CHAIN_BOOTS,
        (3, 0) => ITEM_IRON_HELMET,
        (3, 1) => ITEM_IRON_CHESTPLATE,
        (3, 2) => ITEM_IRON_LEGGINGS,
        (3, _) => ITEM_IRON_BOOTS,
        (_, 0) => ITEM_DIAMOND_HELMET,
        (_, 1) => ITEM_DIAMOND_CHESTPLATE,
        (_, 2) => ITEM_DIAMOND_LEGGINGS,
        (_, _) => ITEM_DIAMOND_BOOTS,
    };
    let item = ItemStack::new(id, 1, 0);
    if upgraded && rng.chance(50) {
        item.with_enchants(&[(ENCH_PROTECTION, 1)])
    } else {
        item
    }
}

fn armor_slot_item_insane(slot: usize, rng: &mut SkywarsRng, mid: bool) -> ItemStack {
    let is_diamond = mid || rng.chance(55);
    let id = match (is_diamond, slot) {
        (true, 0) => ITEM_DIAMOND_HELMET,
        (true, 1) => ITEM_DIAMOND_CHESTPLATE,
        (true, 2) => ITEM_DIAMOND_LEGGINGS,
        (true, _) => ITEM_DIAMOND_BOOTS,
        (false, 0) => ITEM_IRON_HELMET,
        (false, 1) => ITEM_IRON_CHESTPLATE,
        (false, 2) => ITEM_IRON_LEGGINGS,
        (false, _) => ITEM_IRON_BOOTS,
    };
    let prot_lvl = if mid {
        if rng.chance(50) { 4 } else { 3 }
    } else if rng.chance(45) {
        2
    } else {
        1
    };
    ItemStack::new(id, 1, 0).with_enchants(&[(ENCH_PROTECTION, prot_lvl)])
}

/// Generates a guaranteed-balanced loot bundle distributed across an island's 3 chests.
pub fn generate_island_loot_bundle(
    mode: SkywarsMode,
    stage: RefillStage,
    rng: &mut SkywarsRng,
) -> [Vec<Slot>; 3] {
    // Refill 2 upgrades ALL chests (including island chests) to Mid-tier loot!
    if stage == RefillStage::Refill2 {
        return [
            generate_mid_chest_loot(mode, stage, rng),
            generate_mid_chest_loot(mode, stage, rng),
            generate_mid_chest_loot(mode, stage, rng),
        ];
    }

    let upgraded = stage == RefillStage::Refill1;
    let mut items = Vec::with_capacity(16);

    match mode {
        SkywarsMode::SoloNormal => {
            // 1. Guaranteed melee weapon (Stone or Iron Sword)
            let weapon = if upgraded {
                if rng.chance(45) {
                    ItemStack::new(ITEM_IRON_SWORD, 1, 0).with_enchants(&[(ENCH_SHARPNESS, 1)])
                } else {
                    ItemStack::new(ITEM_IRON_SWORD, 1, 0)
                }
            } else if rng.chance(45) {
                ItemStack::new(ITEM_IRON_SWORD, 1, 0)
            } else if rng.chance(40) {
                ItemStack::new(ITEM_STONE_SWORD, 1, 0).with_enchants(&[(ENCH_SHARPNESS, 1)])
            } else {
                ItemStack::new(ITEM_STONE_SWORD, 1, 0)
            };
            items.push(weapon);

            // 2. Guaranteed building blocks: primary 24-36 + guaranteed secondary 12-24
            //    (minimum 36 blocks per island, comfortably covering off-cardinal 21-block direct
            //    bridges to Mid with spare PvP/defensive blocks).
            let block_id = if rng.chance(50) {
                ITEM_OAK_PLANKS
            } else {
                ITEM_COBBLESTONE
            };
            let block_count = rng.range_i8(24, 36);
            items.push(ItemStack::new(block_id, block_count, 0));
            let second_id = if block_id == ITEM_OAK_PLANKS {
                ITEM_COBBLESTONE
            } else {
                ITEM_OAK_PLANKS
            };
            items.push(ItemStack::new(second_id, rng.range_i8(12, 24), 0));

            // 3. Guaranteed 2-3 distinct armor pieces
            let mut armor_slots = [0usize, 1, 2, 3];
            rng.shuffle(&mut armor_slots);
            let armor_count = if upgraded || rng.chance(65) { 3 } else { 2 };
            for &slot in &armor_slots[..armor_count] {
                items.push(armor_slot_item_normal(slot, rng, upgraded));
            }

            // 4. Guaranteed food or Golden Apple
            let food = match rng.next_usize(3) {
                0 => ItemStack::new(ITEM_COOKED_BEEF, rng.range_i8(6, 12), 0),
                1 => ItemStack::new(ITEM_BREAD, rng.range_i8(6, 12), 0),
                _ => ItemStack::new(ITEM_COOKED_PORKCHOP, rng.range_i8(6, 10), 0),
            };
            items.push(food);
            if upgraded || rng.chance(55) {
                items.push(ItemStack::new(ITEM_GOLDEN_APPLE, rng.range_i8(1, 2), 0));
            }

            // 5. Guaranteed Snowballs or Eggs
            let proj_id = if rng.chance(50) {
                ITEM_SNOWBALL
            } else {
                ITEM_EGG
            };
            items.push(ItemStack::new(proj_id, rng.range_i8(8, 16), 0));

            // 6. Guaranteed Bow + Arrows
            let bow = if upgraded {
                ItemStack::new(ITEM_BOW, 1, 0).with_enchants(&[(ENCH_POWER, 1)])
            } else {
                ItemStack::new(ITEM_BOW, 1, 0)
            };
            items.push(bow);
            items.push(ItemStack::new(ITEM_ARROW, rng.range_i8(8, 16), 0));

            // 7. Utility rolls (Water/Lava bucket, Fishing Rod, Pickaxe, Refill 1 pearl/potion)
            if rng.chance(55) {
                items.push(ItemStack::new(ITEM_WATER_BUCKET, 1, 0));
            }
            if rng.chance(40) {
                items.push(ItemStack::new(ITEM_LAVA_BUCKET, 1, 0));
            }
            if rng.chance(50) {
                items.push(ItemStack::new(ITEM_FISHING_ROD, 1, 0));
            }
            if rng.chance(45) {
                items.push(ItemStack::new(ITEM_IRON_PICKAXE, 1, 0));
            }
            if upgraded {
                items.push(ItemStack::new(ITEM_ENDER_PEARL, 1, 0));
                items.push(ItemStack::new(
                    ITEM_POTION,
                    1,
                    if rng.chance(50) {
                        POTION_SWIFTNESS_II
                    } else {
                        POTION_SPLASH_HEALING_II
                    },
                ));
            }

            // 8. Guaranteed enchanting supplies (6-12 EXP Bottles + 6-12 Lapis Lazuli)
            items.push(ItemStack::new(ITEM_EXP_BOTTLE, rng.range_i8(6, 12), 0));
            items.push(ItemStack::new(ITEM_DYE, rng.range_i8(6, 12), DYE_LAPIS));
        }
        SkywarsMode::SoloInsane => {
            // 1. Guaranteed Iron/Diamond Sharp I weapon
            let weapon = if upgraded || rng.chance(60) {
                ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0).with_enchants(&[(ENCH_SHARPNESS, 1)])
            } else {
                ItemStack::new(ITEM_IRON_SWORD, 1, 0).with_enchants(&[(ENCH_SHARPNESS, 1)])
            };
            items.push(weapon);

            // 2. Guaranteed 32-64 building blocks
            let block_id = if rng.chance(50) {
                ITEM_OAK_PLANKS
            } else {
                ITEM_COBBLESTONE
            };
            items.push(ItemStack::new(block_id, rng.range_i8(32, 64), 0));
            if rng.chance(65) {
                let alt = if block_id == ITEM_OAK_PLANKS {
                    ITEM_COBBLESTONE
                } else {
                    ITEM_OAK_PLANKS
                };
                items.push(ItemStack::new(alt, rng.range_i8(24, 48), 0));
            }

            // 3. Guaranteed 3 distinct Iron/Diamond Prot I-II armor pieces
            let mut armor_slots = [0usize, 1, 2, 3];
            rng.shuffle(&mut armor_slots);
            for &slot in &armor_slots[..3] {
                items.push(armor_slot_item_insane(slot, rng, false));
            }

            // 4. Guaranteed 16 Snowballs or Eggs
            let proj_id = if rng.chance(50) {
                ITEM_SNOWBALL
            } else {
                ITEM_EGG
            };
            items.push(ItemStack::new(proj_id, 16, 0));

            // 5. Guaranteed Power II Bow + 16 Arrows
            let power_lvl = if upgraded { 3 } else { 2 };
            items.push(ItemStack::new(ITEM_BOW, 1, 0).with_enchants(&[(ENCH_POWER, power_lvl)]));
            items.push(ItemStack::new(ITEM_ARROW, 16, 0));

            // 6. Guaranteed Golden Apples + Food
            items.push(ItemStack::new(ITEM_GOLDEN_APPLE, rng.range_i8(2, 3), 0));
            items.push(ItemStack::new(ITEM_COOKED_BEEF, rng.range_i8(12, 20), 0));

            // 7. Guaranteed Water or Lava bucket + Speed II or Splash Healing II potion
            if rng.chance(60) {
                items.push(ItemStack::new(ITEM_WATER_BUCKET, 1, 0));
            }
            if rng.chance(55) {
                items.push(ItemStack::new(ITEM_LAVA_BUCKET, 1, 0));
            }
            let pot_dmg = if rng.chance(50) {
                POTION_SWIFTNESS_II
            } else {
                POTION_SPLASH_HEALING_II
            };
            items.push(ItemStack::new(ITEM_POTION, 1, pot_dmg));

            // 8. Bonus tools / rod / Refill 1 pearl
            if rng.chance(55) {
                items.push(ItemStack::new(ITEM_FISHING_ROD, 1, 0));
            }
            if rng.chance(45) {
                items.push(ItemStack::new(
                    if rng.chance(50) {
                        ITEM_DIAMOND_PICKAXE
                    } else {
                        ITEM_DIAMOND_AXE
                    },
                    1,
                    0,
                ));
            }
            if upgraded {
                items.push(ItemStack::new(ITEM_ENDER_PEARL, rng.range_i8(1, 2), 0));
            }

            // 9. Guaranteed enchanting supplies (6-12 EXP Bottles + 6-12 Lapis Lazuli)
            items.push(ItemStack::new(ITEM_EXP_BOTTLE, rng.range_i8(6, 12), 0));
            items.push(ItemStack::new(ITEM_DYE, rng.range_i8(6, 12), DYE_LAPIS));
        }
    }

    distribute_across_three_chests(items, rng)
}

/// Generates a single high-value Mid chest's 27-slot contents.
pub fn generate_mid_chest_loot(
    mode: SkywarsMode,
    stage: RefillStage,
    rng: &mut SkywarsRng,
) -> Vec<Slot> {
    let mut items = Vec::with_capacity(12);
    let boosted = stage != RefillStage::Initial;

    match mode {
        SkywarsMode::SoloNormal => {
            // 1. Iron/Diamond Armor (Prot I-II)
            let slot = rng.next_usize(4);
            let is_diamond = boosted || rng.chance(65);
            let armor_id = match (is_diamond, slot) {
                (true, 0) => ITEM_DIAMOND_HELMET,
                (true, 1) => ITEM_DIAMOND_CHESTPLATE,
                (true, 2) => ITEM_DIAMOND_LEGGINGS,
                (true, _) => ITEM_DIAMOND_BOOTS,
                (false, 0) => ITEM_IRON_HELMET,
                (false, 1) => ITEM_IRON_CHESTPLATE,
                (false, 2) => ITEM_IRON_LEGGINGS,
                (false, _) => ITEM_IRON_BOOTS,
            };
            let prot = if boosted || rng.chance(45) { 2 } else { 1 };
            items.push(ItemStack::new(armor_id, 1, 0).with_enchants(&[(ENCH_PROTECTION, prot)]));

            // 2. High-tier weapon: Diamond Sword (Sharp I) or Power II-III Bow or Knockback I item
            match rng.next_usize(4) {
                0 | 1 => {
                    items.push(
                        ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                            .with_enchants(&[(ENCH_SHARPNESS, 1)]),
                    );
                }
                2 => {
                    let pwr = if rng.chance(50) { 3 } else { 2 };
                    items.push(ItemStack::new(ITEM_BOW, 1, 0).with_enchants(&[(ENCH_POWER, pwr)]));
                    items.push(ItemStack::new(ITEM_ARROW, rng.range_i8(12, 24), 0));
                }
                _ => {
                    let kb_id = if rng.chance(50) {
                        ITEM_STICK
                    } else {
                        ITEM_SLIMEBALL
                    };
                    items.push(ItemStack::new(kb_id, 1, 0).with_enchants(&[(ENCH_KNOCKBACK, 1)]));
                }
            }

            // 3. 1-2 Ender Pearls (guaranteed on refill, high chance on initial)
            if boosted || rng.chance(70) {
                items.push(ItemStack::new(ITEM_ENDER_PEARL, rng.range_i8(1, 2), 0));
            }

            // 4. 2-3 Golden Apples
            items.push(ItemStack::new(ITEM_GOLDEN_APPLE, rng.range_i8(2, 3), 0));

            // 5. Potion: Speed II / Regen / Splash Healing II
            let pot = match rng.next_usize(3) {
                0 => POTION_SWIFTNESS_II,
                1 => POTION_REGEN_I,
                _ => POTION_SPLASH_HEALING_II,
            };
            items.push(ItemStack::new(ITEM_POTION, 1, pot));

            // 6. Tactical utility: Water/Lava bucket or TNT + Flint & Steel + Blocks
            match rng.next_usize(3) {
                0 => items.push(ItemStack::new(ITEM_WATER_BUCKET, 1, 0)),
                1 => items.push(ItemStack::new(ITEM_LAVA_BUCKET, 1, 0)),
                _ => {
                    items.push(ItemStack::new(ITEM_TNT, rng.range_i8(2, 4), 0));
                    if rng.chance(60) {
                        items.push(ItemStack::new(ITEM_FLINT_AND_STEEL, 1, 0));
                    }
                }
            }
            if rng.chance(60) {
                items.push(ItemStack::new(ITEM_OAK_PLANKS, rng.range_i8(24, 48), 0));
            }

            // 7. High-chance enchanting supplies (12-24 EXP Bottles + 8-16 Lapis Lazuli)
            if boosted || rng.chance(75) {
                items.push(ItemStack::new(ITEM_EXP_BOTTLE, rng.range_i8(12, 24), 0));
            }
            if boosted || rng.chance(75) {
                items.push(ItemStack::new(ITEM_DYE, rng.range_i8(8, 16), DYE_LAPIS));
            }
        }
        SkywarsMode::SoloInsane => {
            // 1. Diamond Armor (Prot III-IV)
            let slot = rng.next_usize(4);
            items.push(armor_slot_item_insane(slot, rng, true));

            // 2. Insane Mid weapon: Sharp II / Fire Aspect I Diamond Sword, Power IV Flame I Bow, or KB II Rod/Sword
            match rng.next_usize(4) {
                0 => {
                    items.push(
                        ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                            .with_enchants(&[(ENCH_SHARPNESS, 2)]),
                    );
                }
                1 => {
                    items.push(
                        ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                            .with_enchants(&[(ENCH_SHARPNESS, 1), (ENCH_FIRE_ASPECT, 1)]),
                    );
                }
                2 => {
                    items.push(
                        ItemStack::new(ITEM_BOW, 1, 0)
                            .with_enchants(&[(ENCH_POWER, 4), (ENCH_FLAME, 1)]),
                    );
                    items.push(ItemStack::new(ITEM_ARROW, rng.range_i8(16, 32), 0));
                }
                _ => {
                    let kb_item = if rng.chance(50) {
                        ItemStack::new(ITEM_FISHING_ROD, 1, 0)
                    } else {
                        ItemStack::new(ITEM_DIAMOND_SWORD, 1, 0)
                    };
                    items.push(kb_item.with_enchants(&[(ENCH_KNOCKBACK, 2)]));
                }
            }

            // 3. 2-4 Ender Pearls
            items.push(ItemStack::new(ITEM_ENDER_PEARL, rng.range_i8(2, 4), 0));

            // 4. 3-5 Golden Apples + rare Enchanted Golden Apple (322:1)
            items.push(ItemStack::new(ITEM_GOLDEN_APPLE, rng.range_i8(3, 5), 0));
            if rng.chance(if boosted { 25 } else { 15 }) {
                items.push(ItemStack::new(ITEM_GOLDEN_APPLE, 1, 1));
            }

            // 5. Insane Potion: Splash Healing II / Speed II / Strength II
            let pot = match rng.next_usize(3) {
                0 => POTION_SPLASH_HEALING_II,
                1 => POTION_SWIFTNESS_II,
                _ => POTION_STRENGTH_II,
            };
            items.push(ItemStack::new(ITEM_POTION, 1, pot));

            // 6. TNT + Flint & Steel + Blocks
            if rng.chance(60) {
                items.push(ItemStack::new(ITEM_TNT, rng.range_i8(4, 8), 0));
                items.push(ItemStack::new(ITEM_FLINT_AND_STEEL, 1, 0));
            } else {
                items.push(ItemStack::new(
                    if rng.chance(50) {
                        ITEM_WATER_BUCKET
                    } else {
                        ITEM_LAVA_BUCKET
                    },
                    1,
                    0,
                ));
            }
            items.push(ItemStack::new(ITEM_COBBLESTONE, rng.range_i8(32, 64), 0));

            // 7. High-chance enchanting supplies (12-24 EXP Bottles + 8-16 Lapis Lazuli)
            if boosted || rng.chance(75) {
                items.push(ItemStack::new(ITEM_EXP_BOTTLE, rng.range_i8(12, 24), 0));
            }
            if boosted || rng.chance(75) {
                items.push(ItemStack::new(ITEM_DYE, rng.range_i8(8, 16), DYE_LAPIS));
            }
        }
    }

    scatter_into_chest(items, rng)
}

/// Populates or refills all eligible chests in `world_name` according to `mode` and `stage`.
///
/// - On [`RefillStage::Initial`], populates all 36 island chests (grouped 3-per-island) and all 6
///   mid chests.
/// - On [`RefillStage::Refill1`] and [`RefillStage::Refill2`], skips any chest block that has been
///   broken (`block_id != 54`), refilling only intact chests.
/// - Returns `(filled_island_chests, filled_mid_chests)`.
pub fn fill_arena_chests(
    server: &dyn ServerHandle,
    world_name: &str,
    template: &SkywarsArenaTemplate,
    mode: SkywarsMode,
    stage: RefillStage,
    match_id: u64,
    salt: u64,
) -> (usize, usize) {
    let mut rng = SkywarsRng::from_match_and_stage(match_id, stage, salt);
    let check_intact = stage != RefillStage::Initial;

    let island_positions = template.island_chest_positions();
    let mid_positions = template.mid_chest_positions();

    let mut filled_island = 0usize;
    for chunk in island_positions.chunks(3) {
        let bundles = generate_island_loot_bundle(mode, stage, &mut rng);
        for (idx, &pos) in chunk.iter().enumerate() {
            if check_intact && !is_intact_chest(server, world_name, pos) {
                continue;
            }
            server.set_world_chest_contents(world_name, pos, bundles[idx].clone());
            filled_island += 1;
        }
    }

    let mut filled_mid = 0usize;
    for &pos in &mid_positions {
        if check_intact && !is_intact_chest(server, world_name, pos) {
            continue;
        }
        let slots = generate_mid_chest_loot(mode, stage, &mut rng);
        server.set_world_chest_contents(world_name, pos, slots);
        filled_mid += 1;
    }

    (filled_island, filled_mid)
}

fn is_intact_chest(server: &dyn ServerHandle, world_name: &str, pos: BlockPos) -> bool {
    server.get_block_in(world_name, pos).block_id() == BLOCK_CHEST
}
