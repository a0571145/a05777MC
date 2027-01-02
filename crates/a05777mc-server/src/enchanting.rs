//! Native vanilla 1.8.9–26.4+ enchanting engine:
//! - Vanilla 5×2×5 bookshelf ring scanner (`0..=15`) with intervening air-gap checks.
//! - Deterministic per-`(xp_seed, item_id)` offer generator with authentic level costs,
//!   material enchantabilities, weighted enchantment selection, and mutual-exclusion rules.
//! - 1.8.9 bit-packed clue helper (`legacy_id | (level << 8)`) compatible with
//!   `VersionTranslator`'s automatic `1.9–26.4.1+` split & `lunge` shift remapping.

use a05777mc_types::{BlockPos, Slot};
use a05777mc_world::{block, World};

/// Legacy 1.8.9 enchantment IDs supported across `1.8.9–26.4.1+`.
pub mod ench {
    pub const PROTECTION: i16 = 0;
    pub const FIRE_PROTECTION: i16 = 1;
    pub const FEATHER_FALLING: i16 = 2;
    pub const BLAST_PROTECTION: i16 = 3;
    pub const PROJECTILE_PROTECTION: i16 = 4;
    pub const RESPIRATION: i16 = 5;
    pub const AQUA_AFFINITY: i16 = 6;
    pub const THORNS: i16 = 7;
    pub const DEPTH_STRIDER: i16 = 8;
    pub const SHARPNESS: i16 = 16;
    pub const SMITE: i16 = 17;
    pub const BANE_OF_ARTHROPODS: i16 = 18;
    pub const KNOCKBACK: i16 = 19;
    pub const FIRE_ASPECT: i16 = 20;
    pub const LOOTING: i16 = 21;
    pub const EFFICIENCY: i16 = 32;
    pub const SILK_TOUCH: i16 = 33;
    pub const UNBREAKING: i16 = 34;
    pub const FORTUNE: i16 = 35;
    pub const POWER: i16 = 48;
    pub const PUNCH: i16 = 49;
    pub const FLAME: i16 = 50;
    pub const INFINITY: i16 = 51;
    pub const LUCK_OF_THE_SEA: i16 = 61;
    pub const LURE: i16 = 62;
}

/// Legacy 1.8.9 item ID / damage for Lapis Lazuli (`dye:4`).
pub const ITEM_LAPIS_ID: i16 = 351;
pub const ITEM_LAPIS_DAMAGE: i16 = 4;

/// A single enchanting table button offer (slot `0`, `1`, or `2`).
///
/// `enchants[0]` is guaranteed non-empty and serves as the visible clue `(legacy_id, level)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnchantOffer {
    pub cost: i16,
    pub enchants: Vec<(i16, i16)>,
}

/// Packs `(legacy_id, level)` into the 1.8.9 `WindowProperty` clue representation
/// `(legacy_id & 0xFF) | ((level & 0xFF) << 8)`, which `VersionTranslator` forwards directly
/// to 1.8.9 and automatically splits into `property 4..=6` (mapped ID) + `7..=9` (level)
/// across `1.9–26.4.1+`.
#[inline]
pub const fn packed_clue(legacy_id: i16, level: i16) -> i16 {
    (legacy_id & 0xFF) | ((level & 0xFF) << 8)
}

/// Scans the vanilla `5×2×5` bookshelf ring around `table_pos` (`dx ∈ -2..=2`, `dz ∈ -2..=2`,
/// `|dx| == 2 || |dz| == 2`, `dy ∈ 0..=1`), counting `block::BOOKSHELF (47)` ONLY when the
/// intervening block at `(table_pos.x + dx.clamp(-1, 1), table_pos.y + dy, table_pos.z + dz.clamp(-1, 1))`
/// (equivalently `(dx/2, dy, dz/2)` for diagonal corners) is air (`block_id == 0`). Capped at `15`.
pub fn count_bookshelves_with<F>(mut block_at: F, table_pos: BlockPos) -> u8
where
    F: FnMut(BlockPos) -> u16,
{
    let mut count: u8 = 0;
    for dy in 0..=1 {
        let y = table_pos.y + dy;
        if !(0..256).contains(&y) {
            continue;
        }
        for dx in -2..=2_i32 {
            for dz in -2..=2_i32 {
                if dx.abs() != 2 && dz.abs() != 2 {
                    continue;
                }
                let shelf_pos = BlockPos::new(table_pos.x + dx, y, table_pos.z + dz);
                if block_at(shelf_pos) != block::BOOKSHELF {
                    continue;
                }
                let ix = if dx.abs() == 2 && dz.abs() == 2 {
                    dx / 2
                } else {
                    dx.clamp(-1, 1)
                };
                let iz = if dx.abs() == 2 && dz.abs() == 2 {
                    dz / 2
                } else {
                    dz.clamp(-1, 1)
                };
                let intervening = BlockPos::new(table_pos.x + ix, y, table_pos.z + iz);
                if block_at(intervening) == block::AIR {
                    count = count.saturating_add(1);
                    if count >= 15 {
                        return 15;
                    }
                }
            }
        }
    }
    count
}

/// Scans loaded blocks in `world` around `table_pos` for valid bookshelves (capped at `15`).
pub fn count_bookshelves(world: &World, table_pos: BlockPos) -> u8 {
    count_bookshelves_with(
        |pos| {
            if (0..256).contains(&pos.y) {
                world.get_block_if_loaded(pos).map_or(0, |s| s.block_id())
            } else {
                0
            }
        },
        table_pos,
    )
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum EnchantCategory {
    Sword,
    Bow,
    Helmet,
    Chestplate,
    Leggings,
    Boots,
    Tool,
    FishingRod,
}

impl EnchantCategory {
    #[inline]
    fn from_item_id(item_id: i16) -> Option<Self> {
        match item_id {
            // Swords: wood, stone, iron, gold, diamond
            268 | 272 | 267 | 283 | 276 => Some(Self::Sword),
            // Bow
            261 => Some(Self::Bow),
            // Armor (298..=317): leather, chain, iron, diamond, gold (helmet, chest, legs, boots)
            298..=317 => match (item_id - 298) % 4 {
                0 => Some(Self::Helmet),
                1 => Some(Self::Chestplate),
                2 => Some(Self::Leggings),
                _ => Some(Self::Boots),
            },
            // Pickaxes, Axes, Shovels: wood, stone, iron, gold, diamond
            270 | 274 | 257 | 285 | 278 | 271 | 275 | 258 | 286 | 279 | 269 | 273 | 256 | 284
            | 277 => Some(Self::Tool),
            // Fishing Rod
            346 => Some(Self::FishingRod),
            _ => None,
        }
    }
}

/// Returns vanilla Minecraft 1.8.9 enchantability for supported enchantable items.
#[inline]
pub const fn item_enchantability(item_id: i16) -> u8 {
    match item_id {
        // Wood tools/sword
        268..=271 => 15,
        // Stone tools/sword
        272..=275 => 5,
        // Iron tools/sword
        256..=258 | 267 => 14,
        // Gold tools/sword
        283..=286 => 22,
        // Diamond tools/sword
        276..=279 => 10,
        // Leather armor
        298..=301 => 15,
        // Chainmail armor
        302..=305 => 12,
        // Iron armor
        306..=309 => 9,
        // Diamond armor
        310..=313 => 10,
        // Gold armor
        314..=317 => 25,
        // Bow & Fishing Rod
        261 | 346 => 1,
        _ => 0,
    }
}

/// Returns `true` if `stack` is a single unenchanted item eligible for the enchanting table.
pub fn is_enchantable(stack: &Slot) -> bool {
    let Some(item) = stack.as_ref() else {
        return false;
    };
    !item.is_empty()
        && item.count == 1
        && item.enchants().is_empty()
        && EnchantCategory::from_item_id(item.item_id).is_some()
}

/// Returns `true` if legacy enchantment IDs `a` and `b` cannot coexist on the same item.
#[inline]
pub const fn enchants_conflict(a: i16, b: i16) -> bool {
    if a == b {
        return true;
    }
    let prot_a = matches!(
        a,
        ench::PROTECTION
            | ench::FIRE_PROTECTION
            | ench::BLAST_PROTECTION
            | ench::PROJECTILE_PROTECTION
    );
    let prot_b = matches!(
        b,
        ench::PROTECTION
            | ench::FIRE_PROTECTION
            | ench::BLAST_PROTECTION
            | ench::PROJECTILE_PROTECTION
    );
    if prot_a && prot_b {
        return true;
    }
    let dmg_a = matches!(
        a,
        ench::SHARPNESS | ench::SMITE | ench::BANE_OF_ARTHROPODS
    );
    let dmg_b = matches!(
        b,
        ench::SHARPNESS | ench::SMITE | ench::BANE_OF_ARTHROPODS
    );
    if dmg_a && dmg_b {
        return true;
    }
    matches!(
        (a, b),
        (ench::SILK_TOUCH, ench::FORTUNE) | (ench::FORTUNE, ench::SILK_TOUCH)
    )
}

#[derive(Copy, Clone)]
struct EnchantSpec {
    id: i16,
    max_level: i16,
    weight: u32,
    min_base: i32,
    min_step: i32,
    span: i32,
}

impl EnchantSpec {
    #[inline]
    const fn min_power(self, level: i16) -> i32 {
        self.min_base + (level as i32 - 1) * self.min_step
    }

    #[inline]
    const fn max_power(self, level: i16) -> i32 {
        self.min_power(level) + self.span
    }

    fn highest_matching_level(self, power: i32) -> Option<i16> {
        (1..=self.max_level)
            .rev()
            .find(|&lvl| power >= self.min_power(lvl) && power <= self.max_power(lvl))
    }
}

const SPEC_PROTECTION: EnchantSpec = EnchantSpec {
    id: ench::PROTECTION,
    max_level: 4,
    weight: 10,
    min_base: 1,
    min_step: 11,
    span: 20,
};
const SPEC_FIRE_PROTECTION: EnchantSpec = EnchantSpec {
    id: ench::FIRE_PROTECTION,
    max_level: 4,
    weight: 5,
    min_base: 10,
    min_step: 8,
    span: 12,
};
const SPEC_FEATHER_FALLING: EnchantSpec = EnchantSpec {
    id: ench::FEATHER_FALLING,
    max_level: 4,
    weight: 5,
    min_base: 5,
    min_step: 6,
    span: 10,
};
const SPEC_BLAST_PROTECTION: EnchantSpec = EnchantSpec {
    id: ench::BLAST_PROTECTION,
    max_level: 4,
    weight: 2,
    min_base: 5,
    min_step: 8,
    span: 12,
};
const SPEC_PROJECTILE_PROTECTION: EnchantSpec = EnchantSpec {
    id: ench::PROJECTILE_PROTECTION,
    max_level: 4,
    weight: 5,
    min_base: 3,
    min_step: 6,
    span: 15,
};
const SPEC_RESPIRATION: EnchantSpec = EnchantSpec {
    id: ench::RESPIRATION,
    max_level: 3,
    weight: 2,
    min_base: 10,
    min_step: 10,
    span: 30,
};
const SPEC_AQUA_AFFINITY: EnchantSpec = EnchantSpec {
    id: ench::AQUA_AFFINITY,
    max_level: 1,
    weight: 2,
    min_base: 1,
    min_step: 0,
    span: 40,
};
const SPEC_THORNS: EnchantSpec = EnchantSpec {
    id: ench::THORNS,
    max_level: 3,
    weight: 1,
    min_base: 10,
    min_step: 20,
    span: 50,
};
const SPEC_DEPTH_STRIDER: EnchantSpec = EnchantSpec {
    id: ench::DEPTH_STRIDER,
    max_level: 3,
    weight: 2,
    min_base: 10,
    min_step: 10,
    span: 15,
};
const SPEC_SHARPNESS: EnchantSpec = EnchantSpec {
    id: ench::SHARPNESS,
    max_level: 5,
    weight: 10,
    min_base: 1,
    min_step: 11,
    span: 20,
};
const SPEC_SMITE: EnchantSpec = EnchantSpec {
    id: ench::SMITE,
    max_level: 5,
    weight: 5,
    min_base: 5,
    min_step: 8,
    span: 20,
};
const SPEC_BANE_OF_ARTHROPODS: EnchantSpec = EnchantSpec {
    id: ench::BANE_OF_ARTHROPODS,
    max_level: 5,
    weight: 5,
    min_base: 5,
    min_step: 8,
    span: 20,
};
const SPEC_KNOCKBACK: EnchantSpec = EnchantSpec {
    id: ench::KNOCKBACK,
    max_level: 2,
    weight: 5,
    min_base: 5,
    min_step: 20,
    span: 50,
};
const SPEC_FIRE_ASPECT: EnchantSpec = EnchantSpec {
    id: ench::FIRE_ASPECT,
    max_level: 2,
    weight: 2,
    min_base: 10,
    min_step: 20,
    span: 50,
};
const SPEC_LOOTING: EnchantSpec = EnchantSpec {
    id: ench::LOOTING,
    max_level: 3,
    weight: 2,
    min_base: 15,
    min_step: 9,
    span: 50,
};
const SPEC_EFFICIENCY: EnchantSpec = EnchantSpec {
    id: ench::EFFICIENCY,
    max_level: 5,
    weight: 10,
    min_base: 1,
    min_step: 10,
    span: 50,
};
const SPEC_SILK_TOUCH: EnchantSpec = EnchantSpec {
    id: ench::SILK_TOUCH,
    max_level: 1,
    weight: 1,
    min_base: 15,
    min_step: 0,
    span: 50,
};
const SPEC_UNBREAKING: EnchantSpec = EnchantSpec {
    id: ench::UNBREAKING,
    max_level: 3,
    weight: 5,
    min_base: 5,
    min_step: 8,
    span: 50,
};
const SPEC_FORTUNE: EnchantSpec = EnchantSpec {
    id: ench::FORTUNE,
    max_level: 3,
    weight: 2,
    min_base: 15,
    min_step: 9,
    span: 50,
};
const SPEC_POWER: EnchantSpec = EnchantSpec {
    id: ench::POWER,
    max_level: 5,
    weight: 10,
    min_base: 1,
    min_step: 10,
    span: 15,
};
const SPEC_PUNCH: EnchantSpec = EnchantSpec {
    id: ench::PUNCH,
    max_level: 2,
    weight: 2,
    min_base: 12,
    min_step: 20,
    span: 25,
};
const SPEC_FLAME: EnchantSpec = EnchantSpec {
    id: ench::FLAME,
    max_level: 1,
    weight: 2,
    min_base: 20,
    min_step: 0,
    span: 30,
};
const SPEC_INFINITY: EnchantSpec = EnchantSpec {
    id: ench::INFINITY,
    max_level: 1,
    weight: 1,
    min_base: 20,
    min_step: 0,
    span: 30,
};
const SPEC_LUCK_OF_THE_SEA: EnchantSpec = EnchantSpec {
    id: ench::LUCK_OF_THE_SEA,
    max_level: 3,
    weight: 2,
    min_base: 15,
    min_step: 9,
    span: 50,
};
const SPEC_LURE: EnchantSpec = EnchantSpec {
    id: ench::LURE,
    max_level: 3,
    weight: 2,
    min_base: 15,
    min_step: 9,
    span: 50,
};

fn specs_for_category(cat: EnchantCategory) -> &'static [EnchantSpec] {
    match cat {
        EnchantCategory::Sword => &[
            SPEC_SHARPNESS,
            SPEC_SMITE,
            SPEC_BANE_OF_ARTHROPODS,
            SPEC_KNOCKBACK,
            SPEC_FIRE_ASPECT,
            SPEC_LOOTING,
            SPEC_UNBREAKING,
        ],
        EnchantCategory::Bow => &[
            SPEC_POWER,
            SPEC_PUNCH,
            SPEC_FLAME,
            SPEC_INFINITY,
            SPEC_UNBREAKING,
        ],
        EnchantCategory::Helmet => &[
            SPEC_PROTECTION,
            SPEC_FIRE_PROTECTION,
            SPEC_BLAST_PROTECTION,
            SPEC_PROJECTILE_PROTECTION,
            SPEC_RESPIRATION,
            SPEC_AQUA_AFFINITY,
            SPEC_UNBREAKING,
        ],
        EnchantCategory::Chestplate => &[
            SPEC_PROTECTION,
            SPEC_FIRE_PROTECTION,
            SPEC_BLAST_PROTECTION,
            SPEC_PROJECTILE_PROTECTION,
            SPEC_THORNS,
            SPEC_UNBREAKING,
        ],
        EnchantCategory::Leggings => &[
            SPEC_PROTECTION,
            SPEC_FIRE_PROTECTION,
            SPEC_BLAST_PROTECTION,
            SPEC_PROJECTILE_PROTECTION,
            SPEC_UNBREAKING,
        ],
        EnchantCategory::Boots => &[
            SPEC_PROTECTION,
            SPEC_FIRE_PROTECTION,
            SPEC_FEATHER_FALLING,
            SPEC_BLAST_PROTECTION,
            SPEC_PROJECTILE_PROTECTION,
            SPEC_DEPTH_STRIDER,
            SPEC_UNBREAKING,
        ],
        EnchantCategory::Tool => &[
            SPEC_EFFICIENCY,
            SPEC_SILK_TOUCH,
            SPEC_UNBREAKING,
            SPEC_FORTUNE,
        ],
        EnchantCategory::FishingRod => &[SPEC_LUCK_OF_THE_SEA, SPEC_LURE, SPEC_UNBREAKING],
    }
}

/// Compact deterministic SplitMix64 PRNG so offers depend solely on `(xp_seed, item_id, slot)`.
#[derive(Clone, Copy)]
struct DetRng {
    state: u64,
}

impl DetRng {
    fn from_seed(xp_seed: i32, item_id: i16, salt: u64) -> Self {
        let mut s = ((xp_seed as u32 as u64) << 32)
            ^ ((item_id as u16 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
            ^ salt.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        if s == 0 {
            s = 0x517C_C1B7_2722_0A95;
        }
        Self { state: s }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    #[inline]
    fn next_int(&mut self, bound: i32) -> i32 {
        debug_assert!(bound > 0);
        (self.next_u64() % (bound as u64)) as i32
    }

    #[inline]
    fn next_u32(&mut self, bound: u32) -> u32 {
        debug_assert!(bound > 0);
        (self.next_u64() % u64::from(bound)) as u32
    }

    #[inline]
    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32)
    }
}

fn pick_weighted(rng: &mut DetRng, candidates: &[(i16, i16, u32)]) -> Option<(i16, i16)> {
    let total: u32 = candidates.iter().map(|c| c.2).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.next_u32(total);
    for &(id, lvl, weight) in candidates {
        if roll < weight {
            return Some((id, lvl));
        }
        roll -= weight;
    }
    candidates.last().map(|&(id, lvl, _)| (id, lvl))
}

/// Computes the 3 deterministic enchanting table offers for `item` given live `bookshelves`
/// (`0..=15`) and the player's current `xp_seed`.
pub fn compute_offers(item: &Slot, bookshelves: u8, xp_seed: i32) -> [Option<EnchantOffer>; 3] {
    if !is_enchantable(item) {
        return [None, None, None];
    }
    let stack = item.as_ref().expect("checked enchantable");
    let Some(cat) = EnchantCategory::from_item_id(stack.item_id) else {
        return [None, None, None];
    };
    let enchantability = i32::from(item_enchantability(stack.item_id));
    if enchantability == 0 {
        return [None, None, None];
    }

    let shelves = i32::from(bookshelves.min(15));
    let mut cost_rng = DetRng::from_seed(xp_seed, stack.item_id, 0xA1);
    let mut costs = [0_i16; 3];
    for (slot_idx, cost_out) in costs.iter_mut().enumerate() {
        let base = cost_rng.next_int(8) + 1 + (shelves / 2) + cost_rng.next_int(shelves + 1);
        let raw = match slot_idx {
            0 => (base / 3).max(1),
            1 => (base * 2) / 3 + 1,
            _ => base.max(shelves * 2),
        };
        *cost_out = raw.clamp(1, 30) as i16;
    }
    // Preserve vanilla non-decreasing progression across low -> mid -> high slots.
    if costs[1] < costs[0] {
        costs[1] = costs[0];
    }
    if costs[2] < costs[1] {
        costs[2] = costs[1];
    }

    let specs = specs_for_category(cat);
    let mut offers: [Option<EnchantOffer>; 3] = [None, None, None];

    for (slot_idx, &cost) in costs.iter().enumerate() {
        let mut rng = DetRng::from_seed(
            xp_seed.wrapping_add(slot_idx as i32),
            stack.item_id,
            0xB0 + slot_idx as u64,
        );
        // Authentic vanilla modified enchanting power calculation.
        let half = (enchantability / 4) + 1;
        let mut power = i32::from(cost) + 1 + rng.next_int(half) + rng.next_int(half);
        let bonus = (rng.next_f32() + rng.next_f32() - 1.0) * 0.15;
        power = ((power as f32) * (1.0 + bonus) + 0.5) as i32;
        if power < 1 {
            power = 1;
        }

        let mut candidates: Vec<(i16, i16, u32)> = specs
            .iter()
            .filter_map(|spec| {
                spec.highest_matching_level(power)
                    .map(|lvl| (spec.id, lvl, spec.weight))
            })
            .collect();

        // Fallback for Fishing Rod at very low modified power (< 5) so every valid slot yields a clue.
        if candidates.is_empty() && cat == EnchantCategory::FishingRod {
            candidates.push((SPEC_UNBREAKING.id, 1, SPEC_UNBREAKING.weight));
        }

        let Some(first) = pick_weighted(&mut rng, &candidates) else {
            continue;
        };

        let mut selected = vec![first];
        let mut remaining_power = power;
        while rng.next_int(50) <= remaining_power {
            candidates.retain(|&(cand_id, _, _)| {
                selected
                    .iter()
                    .all(|&(sel_id, _)| !enchants_conflict(cand_id, sel_id))
            });
            let Some(extra) = pick_weighted(&mut rng, &candidates) else {
                break;
            };
            selected.push(extra);
            remaining_power /= 2;
        }

        offers[slot_idx] = Some(EnchantOffer {
            cost,
            enchants: selected,
        });
    }

    offers
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::ItemStack;
    use std::collections::HashMap;

    #[test]
    fn bookshelf_scanner_counts_ring_and_respects_air_gap_and_cap() {
        let table = BlockPos::new(10, 64, 10);
        let mut blocks: HashMap<BlockPos, u16> = HashMap::new();
        fn count_map(map: &HashMap<BlockPos, u16>, table: BlockPos) -> u8 {
            count_bookshelves_with(|pos| map.get(&pos).copied().unwrap_or(block::AIR), table)
        }

        assert_eq!(count_map(&blocks, table), 0);

        // Place 1 bookshelf at (+2, 0, 0) with clear air at (+1, 0, 0) -> 1.
        blocks.insert(BlockPos::new(12, 64, 10), block::BOOKSHELF);
        assert_eq!(count_map(&blocks, table), 1);

        // Block intervening air gap (+1, 0, 0) with torch/stone -> must be ignored (0).
        blocks.insert(BlockPos::new(11, 64, 10), block::TORCH);
        assert_eq!(count_map(&blocks, table), 0);
        blocks.remove(&BlockPos::new(11, 64, 10));
        assert_eq!(count_map(&blocks, table), 1);

        // Diagonal corner (+2, +1, +2) checked via intervening (+1, +1, +1).
        blocks.insert(BlockPos::new(12, 65, 12), block::BOOKSHELF);
        assert_eq!(count_map(&blocks, table), 2);
        blocks.insert(BlockPos::new(11, 65, 11), block::STONE);
        assert_eq!(count_map(&blocks, table), 1);
        blocks.remove(&BlockPos::new(11, 65, 11));
        assert_eq!(count_map(&blocks, table), 2);

        // Non-ring inner/outer/too-high bookshelves must not count.
        blocks.insert(BlockPos::new(11, 64, 10), block::BOOKSHELF); // too close (blocks (+2,0,0) too!)
        assert_eq!(count_map(&blocks, table), 1);
        blocks.remove(&BlockPos::new(11, 64, 10));
        blocks.insert(BlockPos::new(13, 64, 10), block::BOOKSHELF); // dx=3 too far
        blocks.insert(BlockPos::new(12, 66, 10), block::BOOKSHELF); // dy=2 too high
        assert_eq!(count_map(&blocks, table), 2);

        // Fill full 5x2x5 ring (32 shelves) -> capped strictly at 15.
        blocks.clear();
        for dy in 0..=1 {
            for dx in -2..=2_i32 {
                for dz in -2..=2_i32 {
                    if dx.abs() == 2 || dz.abs() == 2 {
                        blocks.insert(BlockPos::new(table.x + dx, table.y + dy, table.z + dz), block::BOOKSHELF);
                    }
                }
            }
        }
        assert_eq!(count_map(&blocks, table), 15);
    }

    #[test]
    fn is_enchantable_rejects_empty_stacked_enchanted_and_non_gear() {
        assert!(!is_enchantable(&None));
        assert!(!is_enchantable(&Some(ItemStack::new(276, 0, 0))));
        assert!(!is_enchantable(&Some(ItemStack::new(276, 2, 0))));
        assert!(!is_enchantable(&Some(
            ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)])
        )));
        assert!(!is_enchantable(&Some(ItemStack::new(1, 1, 0)))); // stone
        assert!(!is_enchantable(&Some(ItemStack::new(351, 1, 4)))); // lapis
        assert!(!is_enchantable(&Some(ItemStack::new(384, 1, 0)))); // exp bottle

        // All supported gear classes accepted.
        for id in [
            268, 272, 267, 283, 276, // swords
            261, // bow
            298, 299, 300, 301, 302, 306, 310, 311, 312, 313, 314, 317, // armor
            270, 274, 257, 285, 278, // pickaxes
            271, 275, 258, 286, 279, // axes
            269, 273, 256, 284, 277, // shovels
            346, // fishing rod
        ] {
            assert!(
                is_enchantable(&Some(ItemStack::new(id, 1, 0))),
                "item {id} must be enchantable"
            );
        }
    }

    #[test]
    fn offers_scale_with_bookshelves_are_deterministic_and_respect_exclusions() {
        let sword = Some(ItemStack::new(276, 1, 0));
        let seed = 0x1234_5670_i32;

        // Determinism: identical inputs produce identical offers.
        let low_a = compute_offers(&sword, 0, seed);
        let low_b = compute_offers(&sword, 0, seed);
        assert_eq!(low_a, low_b);

        for o in &low_a {
            let offer = o.as_ref().expect("sword must always get 3 offers");
            assert!((1..=8).contains(&offer.cost), "0-shelf cost out of range: {}", offer.cost);
            assert!(!offer.enchants.is_empty());
        }
        assert!(low_a[0].as_ref().unwrap().cost <= low_a[1].as_ref().unwrap().cost);
        assert!(low_a[1].as_ref().unwrap().cost <= low_a[2].as_ref().unwrap().cost);

        let max_offers = compute_offers(&sword, 15, seed);
        assert_eq!(max_offers[2].as_ref().unwrap().cost, 30);
        assert!(max_offers[2].as_ref().unwrap().cost > low_a[2].as_ref().unwrap().cost);

        // Non-enchantable or already-enchanted item yields [None, None, None].
        assert_eq!(compute_offers(&Some(ItemStack::new(1, 1, 0)), 15, seed), [None, None, None]);
        assert_eq!(
            compute_offers(
                &Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)])),
                15,
                seed
            ),
            [None, None, None]
        );

        // Stress-test mutual exclusions and armor-slot restrictions across 500 seeds.
        let items = [
            276, // diamond sword
            283, // gold sword (high enchantability -> frequent multi-enchants)
            278, // diamond pickaxe
            285, // gold pickaxe
            310, // diamond helmet
            311, // diamond chestplate
            312, // diamond leggings
            313, // diamond boots
            317, // gold boots
            261, // bow
            346, // fishing rod
        ];
        let mut saw_feather_falling_on_boots = false;
        for &item_id in &items {
            let slot = Some(ItemStack::new(item_id, 1, 0));
            for i in 0..500_i32 {
                let s = seed.wrapping_add(i.wrapping_mul(0x1357_2460));
                for offer in compute_offers(&slot, 15, s).into_iter().flatten() {
                    assert!(!offer.enchants.is_empty());
                    for (idx_a, &(id_a, lvl_a)) in offer.enchants.iter().enumerate() {
                        assert!(lvl_a >= 1);
                        // Feather Falling (2) & Depth Strider (8) strictly boots-only.
                        if matches!(id_a, ench::FEATHER_FALLING | ench::DEPTH_STRIDER) {
                            assert!(
                                matches!(item_id, 301 | 305 | 309 | 313 | 317),
                                "boots-only enchant {id_a} rolled on item {item_id}"
                            );
                            if id_a == ench::FEATHER_FALLING {
                                saw_feather_falling_on_boots = true;
                            }
                        }
                        // Respiration (5) & Aqua Affinity (6) strictly helmets-only.
                        if matches!(id_a, ench::RESPIRATION | ench::AQUA_AFFINITY) {
                            assert!(matches!(item_id, 298 | 302 | 306 | 310 | 314));
                        }
                        // Thorns (7) strictly chestplates-only.
                        if id_a == ench::THORNS {
                            assert!(matches!(item_id, 299 | 303 | 307 | 311 | 315));
                        }
                        for &(id_b, _) in offer.enchants.iter().skip(idx_a + 1) {
                            assert!(
                                !enchants_conflict(id_a, id_b),
                                "conflicting enchants ({id_a}, {id_b}) rolled on item {item_id}"
                            );
                        }
                    }
                }
            }
        }
        assert!(saw_feather_falling_on_boots, "boots should roll Feather Falling across seeds");
    }

    #[test]
    fn packed_clue_encodes_id_and_level() {
        assert_eq!(packed_clue(ench::PROTECTION, 1), 1 << 8);
        assert_eq!(packed_clue(ench::SHARPNESS, 4), 16 | (4 << 8));
        assert_eq!(packed_clue(ench::LURE, 3), 62 | (3 << 8));
    }
}
