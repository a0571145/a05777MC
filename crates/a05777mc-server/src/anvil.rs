//! Native vanilla 1.8.9–26.4+ Anvil (`ANVIL = 145`, `WINDOW_ID_ANVIL = 54`) engine:
//! - Item rename sanitization (`'§'` / control-char stripping, whitespace trimming, 35-char cap).
//! - Vanilla 1.8.9 tool, weapon, and armor max durabilities & repair materials.
//! - Vanilla enchantment caps, weights (gear vs enchanted book), applicability, and
//!   mutual-exclusion merging (reusing `crate::enchanting::enchants_conflict`).
//! - Deterministic `compute_anvil_outcome` supporting identical-item combines, enchanted books,
//!   partial-consumption material repairs, and standalone renames.

use crate::enchanting::{ench, enchants_conflict};
use a05777mc_nbt::{NbtCompound, NbtTag};
use a05777mc_types::{ItemStack, Slot};

/// Legacy 1.8.9 item ID for Enchanted Book (`minecraft:enchanted_book`).
pub const ITEM_ENCHANTED_BOOK: i16 = 403;

/// Maximum Unicode scalar values permitted in a sanitized anvil rename.
pub const MAX_RENAME_CHARS: usize = 35;

/// Vanilla Survival "Too Expensive!" XP level threshold (`>= 40` is blocked in Survival).
pub const TOO_EXPENSIVE_THRESHOLD: i16 = 40;

/// Result of computing a valid anvil combination, repair, or rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnvilOutcome {
    pub result: Slot,
    pub xp_cost: i16,
    pub right_consumed: u8,
}

/// Returns `true` if `xp_cost` meets or exceeds the vanilla Survival "Too Expensive!" threshold (`40`).
#[inline]
pub const fn is_too_expensive(xp_cost: i16) -> bool {
    xp_cost >= TOO_EXPENSIVE_THRESHOLD
}

/// Sanitizes an anvil rename string: strips `'§'` and Unicode control characters,
/// strips leading whitespace and JSON-component openers (`{`, `[`, `"`), trims trailing
/// whitespace, and truncates to at most 35 Unicode scalar values.
pub fn sanitize_rename(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .filter(|&c| c != '§' && !c.is_control())
        .collect();
    filtered
        .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '{' | '[' | '"'))
        .trim_end()
        .chars()
        .take(MAX_RENAME_CHARS)
        .collect()
}

/// Strips legacy `§<code?>` formatting sequences and control characters from an existing
/// item `display.Name` so client-echoed plain hover names do not trigger spurious renames.
fn strip_legacy_formatting(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            let _ = chars.next();
        } else if !c.is_control() {
            out.push(c);
        }
    }
    out.trim().chars().take(MAX_RENAME_CHARS).collect()
}

/// Returns vanilla Minecraft 1.8.9 maximum durability for supported damageable items.
#[inline]
pub const fn max_durability(item_id: i16) -> Option<i16> {
    match item_id {
        // Wood tools (sword, shovel, pickaxe, axe, hoe)
        268..=271 | 290 => Some(59),
        // Stone tools
        272..=275 | 291 => Some(131),
        // Iron tools (shovel, pickaxe, axe, sword, hoe)
        256..=258 | 267 | 292 => Some(250),
        // Gold tools
        283..=286 | 294 => Some(32),
        // Diamond tools
        276..=279 | 293 => Some(1561),
        // Bow
        261 => Some(384),
        // Fishing Rod
        346 => Some(64),
        // Flint & Steel
        259 => Some(64),
        // Shears
        359 => Some(238),
        // Leather armor (helmet, chestplate, leggings, boots)
        298 => Some(55),
        299 => Some(80),
        300 => Some(75),
        301 => Some(65),
        // Chainmail & Iron armor
        302 | 306 => Some(165),
        303 | 307 => Some(240),
        304 | 308 => Some(225),
        305 | 309 => Some(195),
        // Diamond armor
        310 => Some(363),
        311 => Some(528),
        312 => Some(495),
        313 => Some(429),
        // Gold armor
        314 => Some(77),
        315 => Some(112),
        316 => Some(105),
        317 => Some(91),
        _ => None,
    }
}

/// Returns the `(item_id, optional_damage)` material used to repair `item_id` in an anvil,
/// or `None` if `item_id` only supports same-item combines (e.g. Bow, Fishing Rod, Shears).
#[inline]
pub const fn repair_material(item_id: i16) -> Option<(i16, Option<i16>)> {
    match item_id {
        // Wood tools -> Planks (any wood variant metadata)
        268..=271 | 290 => Some((5, None)),
        // Stone tools -> Cobblestone
        272..=275 | 291 => Some((4, Some(0))),
        // Iron tools, Chainmail armor, Iron armor -> Iron Ingot
        256..=258 | 267 | 292 | 302..=309 => Some((265, Some(0))),
        // Gold tools, Gold armor -> Gold Ingot
        283..=286 | 294 | 314..=317 => Some((266, Some(0))),
        // Diamond tools, Diamond armor -> Diamond
        276..=279 | 293 | 310..=313 => Some((264, Some(0))),
        // Leather armor -> Leather
        298..=301 => Some((334, Some(0))),
        _ => None,
    }
}

#[inline]
fn matches_repair_material(item: &ItemStack, material: (i16, Option<i16>)) -> bool {
    item.item_id == material.0 && material.1.is_none_or(|dmg| item.damage == dmg)
}

/// Returns vanilla Minecraft 1.8.9 maximum enchantment level for legacy enchantment ID `id`.
#[inline]
pub const fn max_enchant_level(id: i16) -> i16 {
    match id {
        ench::PROTECTION
        | ench::FIRE_PROTECTION
        | ench::FEATHER_FALLING
        | ench::BLAST_PROTECTION
        | ench::PROJECTILE_PROTECTION => 4,
        ench::RESPIRATION
        | ench::THORNS
        | ench::DEPTH_STRIDER
        | ench::LOOTING
        | ench::UNBREAKING
        | ench::FORTUNE
        | ench::LUCK_OF_THE_SEA
        | ench::LURE => 3,
        ench::AQUA_AFFINITY | ench::SILK_TOUCH | ench::FLAME | ench::INFINITY => 1,
        ench::SHARPNESS
        | ench::SMITE
        | ench::BANE_OF_ARTHROPODS
        | ench::EFFICIENCY
        | ench::POWER => 5,
        ench::KNOCKBACK | ench::FIRE_ASPECT | ench::PUNCH => 2,
        _ => 1,
    }
}

/// Returns vanilla Minecraft 1.8.9 anvil XP multiplier per level for enchantment `id`
/// (`from_book == true` halves non-common weights, matching `ContainerRepair`).
#[inline]
pub const fn enchant_weight(id: i16, from_book: bool) -> i16 {
    match id {
        // Common (weight 10)
        ench::PROTECTION | ench::SHARPNESS | ench::EFFICIENCY | ench::POWER => 1,
        // Uncommon (weight 5)
        ench::FIRE_PROTECTION
        | ench::FEATHER_FALLING
        | ench::PROJECTILE_PROTECTION
        | ench::SMITE
        | ench::BANE_OF_ARTHROPODS
        | ench::KNOCKBACK
        | ench::UNBREAKING => {
            if from_book {
                1
            } else {
                2
            }
        }
        // Rare (weight 2)
        ench::BLAST_PROTECTION
        | ench::RESPIRATION
        | ench::AQUA_AFFINITY
        | ench::DEPTH_STRIDER
        | ench::FIRE_ASPECT
        | ench::LOOTING
        | ench::FORTUNE
        | ench::PUNCH
        | ench::FLAME
        | ench::LUCK_OF_THE_SEA
        | ench::LURE => {
            if from_book {
                2
            } else {
                4
            }
        }
        // Very rare (weight 1)
        ench::THORNS | ench::SILK_TOUCH | ench::INFINITY => {
            if from_book {
                4
            } else {
                8
            }
        }
        _ => {
            if from_book {
                1
            } else {
                2
            }
        }
    }
}

/// Returns `true` if legacy enchantment `id` can be applied to `item_id` in a vanilla 1.8.9 anvil.
#[inline]
pub const fn enchant_applies_to(id: i16, item_id: i16) -> bool {
    let is_armor = matches!(item_id, 298..=317);
    let is_helmet = matches!(item_id, 298 | 302 | 306 | 310 | 314);
    let is_boots = matches!(item_id, 301 | 305 | 309 | 313 | 317);
    let is_sword = matches!(item_id, 268 | 272 | 267 | 283 | 276);
    let is_axe = matches!(item_id, 271 | 275 | 258 | 286 | 279);
    let is_digging_tool = matches!(
        item_id,
        270 | 274 | 257 | 285 | 278 // pickaxes
            | 269 | 273 | 256 | 284 | 277 // shovels
            | 271 | 275 | 258 | 286 | 279 // axes
    );
    let is_shears = item_id == 359;
    let is_bow = item_id == 261;
    let is_fishing_rod = item_id == 346;

    match id {
        ench::PROTECTION
        | ench::FIRE_PROTECTION
        | ench::BLAST_PROTECTION
        | ench::PROJECTILE_PROTECTION
        | ench::THORNS => is_armor,
        ench::RESPIRATION | ench::AQUA_AFFINITY => is_helmet,
        ench::FEATHER_FALLING | ench::DEPTH_STRIDER => is_boots,
        ench::SHARPNESS | ench::SMITE | ench::BANE_OF_ARTHROPODS => is_sword || is_axe,
        ench::KNOCKBACK | ench::FIRE_ASPECT | ench::LOOTING => is_sword,
        ench::EFFICIENCY | ench::SILK_TOUCH => is_digging_tool || is_shears,
        ench::FORTUNE => is_digging_tool,
        ench::UNBREAKING => max_durability(item_id).is_some(),
        ench::POWER | ench::PUNCH | ench::FLAME | ench::INFINITY => is_bow,
        ench::LUCK_OF_THE_SEA | ench::LURE => is_fishing_rod,
        _ => false,
    }
}

fn extract_enchant_list(list: &[NbtTag]) -> Vec<(i16, i16)> {
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        if let Some(c) = entry.as_compound() {
            let id = c
                .get_short("id")
                .or_else(|| c.get_int("id").map(|i| i as i16));
            let lvl = c
                .get_short("lvl")
                .or_else(|| c.get_int("lvl").map(|i| i as i16))
                .or_else(|| c.get_byte("lvl").map(i16::from))
                .unwrap_or(1);
            if let Some(eid) = id {
                out.push((eid, lvl));
            }
        }
    }
    out
}

fn encode_enchant_list(enchants: &[(i16, i16)]) -> NbtTag {
    let entries = enchants
        .iter()
        .map(|&(id, lvl)| {
            let mut c = NbtCompound::new();
            c.insert("id", NbtTag::Short(id));
            c.insert("lvl", NbtTag::Short(lvl));
            NbtTag::Compound(c)
        })
        .collect();
    NbtTag::List(entries)
}

fn has_stored_enchants_tag(item: &ItemStack) -> bool {
    item.item_id == ITEM_ENCHANTED_BOOK
        && item
            .nbt_compound()
            .and_then(|root| root.get_list("StoredEnchantments").map(|l| !l.is_empty()))
            .unwrap_or(false)
}

/// Reads enchantments from `item`. For Enchanted Books (`403`), prefers canonical
/// `StoredEnchantments` NBT and falls back to `ench` for programmatically constructed books.
pub fn read_item_enchants(item: &ItemStack) -> Vec<(i16, i16)> {
    if item.item_id == ITEM_ENCHANTED_BOOK {
        if let Some(root) = item.nbt_compound() {
            if let Some(list) = root.get_list("StoredEnchantments") {
                let stored = extract_enchant_list(list);
                if !stored.is_empty() {
                    return stored;
                }
            }
        }
    }
    item.enchants()
}

/// Attaches canonical `StoredEnchantments` NBT onto an Enchanted Book (`403`) item stack,
/// removing any legacy `ench` or modern `Enchantments` tags to prevent duplicate enchant tags.
pub fn with_stored_enchants(mut item: ItemStack, enchants: &[(i16, i16)]) -> ItemStack {
    item.edit_nbt(|root| {
        root.remove("ench");
        root.remove("Enchantments");
        if enchants.is_empty() {
            root.remove("StoredEnchantments");
        } else {
            root.insert("StoredEnchantments", encode_enchant_list(enchants));
        }
    });
    item
}

fn write_item_enchants(
    item: ItemStack,
    enchants: &[(i16, i16)],
    use_stored_tag: bool,
) -> ItemStack {
    if item.item_id == ITEM_ENCHANTED_BOOK && use_stored_tag {
        with_stored_enchants(item, enchants)
    } else {
        item.with_enchants(enchants)
    }
}

struct MergeSummary {
    merged: Vec<(i16, i16)>,
    xp_cost: i16,
    enchants_changed: bool,
    any_compatible: bool,
}

fn merge_enchants(
    left_item_id: i16,
    left_enchants: &[(i16, i16)],
    right_enchants: &[(i16, i16)],
    from_book: bool,
) -> MergeSummary {
    let mut merged: Vec<(i16, i16)> = left_enchants.to_vec();
    let mut xp_cost: i16 = 0;
    let mut enchants_changed = false;
    let mut any_compatible = false;

    for &(eid, r_lvl) in right_enchants {
        if r_lvl <= 0 {
            continue;
        }
        let applies = left_item_id == ITEM_ENCHANTED_BOOK || enchant_applies_to(eid, left_item_id);
        if !applies {
            continue;
        }
        // `enchants_conflict(a, b)` returns `true` when `a == b`, so exclude same-ID upgrades.
        let conflicts = merged
            .iter()
            .any(|&(existing_id, _)| existing_id != eid && enchants_conflict(existing_id, eid));
        if conflicts {
            xp_cost = xp_cost.saturating_add(1);
            continue;
        }

        any_compatible = true;
        let max_lvl = max_enchant_level(eid);
        let new_lvl = if let Some(existing) = merged.iter_mut().find(|(id, _)| *id == eid) {
            let l1 = existing.1;
            let l2 = r_lvl;
            let combined = if l1 == l2 && l1 < max_lvl {
                l1.saturating_add(1)
            } else {
                l1.max(l2)
            };
            if combined > l1 {
                existing.1 = combined;
                enchants_changed = true;
            }
            combined
        } else {
            merged.push((eid, r_lvl));
            enchants_changed = true;
            r_lvl
        };

        let weight = enchant_weight(eid, from_book);
        xp_cost = xp_cost.saturating_add(new_lvl.saturating_mul(weight));
    }

    MergeSummary {
        merged,
        xp_cost,
        enchants_changed,
        any_compatible,
    }
}

/// Computes the authoritative anvil output, XP level cost, and number of items consumed from
/// `right` (`slot 1`), or `None` when the combination/repair/rename is invalid or a no-op.
pub fn compute_anvil_outcome(
    left: &Slot,
    right: &Slot,
    rename_text: &str,
) -> Option<AnvilOutcome> {
    let left_item = left.as_ref().filter(|it| !it.is_empty())?;
    let right_item = right.as_ref().filter(|it| !it.is_empty());

    let clean_name = sanitize_rename(rename_text);
    let left_existing_name_stripped = left_item
        .display_name()
        .map(|n| strip_legacy_formatting(&n))
        .filter(|s| !s.is_empty());
    let rename_changed = !clean_name.is_empty()
        && left_existing_name_stripped.as_deref() != Some(clean_name.as_str());

    // Case D — Rename Only (`right` is empty).
    let Some(right_item) = right_item else {
        if !rename_changed {
            return None;
        }
        let result = left_item.clone().with_display_name(clean_name);
        return Some(AnvilOutcome {
            result: Some(result),
            xp_cost: 1,
            right_consumed: 0,
        });
    };

    // Case A — Identical Item Combine (damageable gear + identical gear, or Enchanted Book + Enchanted Book).
    if right_item.item_id == left_item.item_id
        && left_item.count == 1
        && right_item.count == 1
        && (max_durability(left_item.item_id).is_some()
            || left_item.item_id == ITEM_ENCHANTED_BOOK)
    {
        let mut result = left_item.clone();
        let mut xp_cost: i16 = 0;
        let mut repaired = false;

        if let Some(max_dur) = max_durability(left_item.item_id) {
            if left_item.damage > 0 {
                let max_d = i32::from(max_dur);
                let left_dmg = i32::from(left_item.damage).clamp(0, max_d);
                let right_dmg = i32::from(right_item.damage).clamp(0, max_d);
                let rem_left = max_d - left_dmg;
                let rem_right = max_d - right_dmg;
                let bonus = max_d * 12 / 100;
                let new_rem = (rem_left + rem_right + bonus).min(max_d);
                let new_dmg = (max_d - new_rem).clamp(0, max_d) as i16;
                if new_dmg < left_item.damage {
                    result.damage = new_dmg;
                    repaired = true;
                    xp_cost = xp_cost.saturating_add(2);
                }
            }
        }

        let left_enchants = read_item_enchants(left_item);
        let right_enchants = read_item_enchants(right_item);
        let from_book = right_item.item_id == ITEM_ENCHANTED_BOOK;
        let summary = merge_enchants(left_item.item_id, &left_enchants, &right_enchants, from_book);
        xp_cost = xp_cost.saturating_add(summary.xp_cost);

        // If right carried enchantments and NONE were compatible (only conflicts/inapplicable) and
        // no durability repair happened, do not destroy right for a standalone rename.
        if !repaired && !right_enchants.is_empty() && !summary.any_compatible {
            return None;
        }
        if !repaired && !summary.enchants_changed && !rename_changed {
            return None;
        }

        if summary.enchants_changed {
            let use_stored = has_stored_enchants_tag(left_item) || has_stored_enchants_tag(right_item);
            result = write_item_enchants(result, &summary.merged, use_stored);
        }
        if rename_changed {
            result = result.with_display_name(clean_name);
            xp_cost = xp_cost.saturating_add(1);
        }

        return Some(AnvilOutcome {
            result: Some(result),
            xp_cost: xp_cost.max(1),
            right_consumed: 1,
        });
    }

    // Case B — Enchanted Book (`403`) onto Gear (`left.item_id != 403`).
    if right_item.item_id == ITEM_ENCHANTED_BOOK && left_item.count == 1 && right_item.count == 1 {
        let right_enchants = read_item_enchants(right_item);
        if right_enchants.is_empty() {
            return None;
        }
        let left_enchants = read_item_enchants(left_item);
        let summary = merge_enchants(left_item.item_id, &left_enchants, &right_enchants, true);
        if !summary.any_compatible || (!summary.enchants_changed && !rename_changed) {
            return None;
        }
        let mut result = left_item.clone();
        let mut xp_cost = summary.xp_cost;
        if summary.enchants_changed {
            result = result.with_enchants(&summary.merged);
        }
        if rename_changed {
            result = result.with_display_name(clean_name);
            xp_cost = xp_cost.saturating_add(1);
        }
        return Some(AnvilOutcome {
            result: Some(result),
            xp_cost: xp_cost.max(1),
            right_consumed: 1,
        });
    }

    // Case C — Material Repair.
    if left_item.count == 1 && left_item.damage > 0 {
        if let (Some(max_dur), Some(mat)) = (
            max_durability(left_item.item_id),
            repair_material(left_item.item_id),
        ) {
            if matches_repair_material(right_item, mat) {
                let max_d = i32::from(max_dur);
                let repair_per_unit = (max_d / 4).max(1);
                let mut cur_dmg = i32::from(left_item.damage).clamp(0, max_d);
                let max_units = right_item.count.max(0) as u8;
                let mut used: u8 = 0;
                while cur_dmg > 0 && used < max_units {
                    cur_dmg = (cur_dmg - repair_per_unit).max(0);
                    used += 1;
                }
                if used == 0 {
                    return None;
                }
                let mut result = left_item.clone();
                result.damage = cur_dmg as i16;
                let mut xp_cost = i16::from(used);
                if rename_changed {
                    result = result.with_display_name(clean_name);
                    xp_cost = xp_cost.saturating_add(1);
                }
                return Some(AnvilOutcome {
                    result: Some(result),
                    xp_cost: xp_cost.max(1),
                    right_consumed: used,
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharpness_one_plus_sharpness_one_produces_sharpness_two() {
        let s1 = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)]));
        let s2 = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)]));
        let out = compute_anvil_outcome(&s1, &s2, "").expect("must combine");
        let res = out.result.expect("result stack");
        assert_eq!(res.item_id, 276);
        assert_eq!(res.damage, 0);
        assert_eq!(res.enchants(), vec![(ench::SHARPNESS, 2)]);
        assert_eq!(out.xp_cost, 2);
        assert_eq!(out.right_consumed, 1);

        // Max level cap: Sharpness V + Sharpness V without damage/rename yields None.
        let max_s = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 5)]));
        assert_eq!(compute_anvil_outcome(&max_s, &max_s, ""), None);
    }

    #[test]
    fn protection_two_plus_protection_two_produces_protection_three() {
        let c1 = Some(ItemStack::new(311, 1, 0).with_enchants(&[(ench::PROTECTION, 2)]));
        let c2 = Some(ItemStack::new(311, 1, 0).with_enchants(&[(ench::PROTECTION, 2)]));
        let out = compute_anvil_outcome(&c1, &c2, "").expect("must combine armor");
        let res = out.result.expect("result stack");
        assert_eq!(res.item_id, 311);
        assert_eq!(res.enchants(), vec![(ench::PROTECTION, 3)]);
        assert_eq!(out.xp_cost, 3);
        assert_eq!(out.right_consumed, 1);
    }

    #[test]
    fn incompatible_sharpness_and_smite_conflict_handling() {
        // Undamaged Sharpness I + Smite I (no other upgrade) -> None (cannot burn right sword).
        let sharp = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SHARPNESS, 1)]));
        let smite = Some(ItemStack::new(276, 1, 0).with_enchants(&[(ench::SMITE, 1)]));
        assert_eq!(compute_anvil_outcome(&sharp, &smite, ""), None);
        assert_eq!(compute_anvil_outcome(&sharp, &smite, "Still Blocked"), None);

        // Damaged Sharpness I + Smite I -> repairs durability (+2) + conflict penalty (+1) = 3 XP, keeps Sharpness only.
        let damaged_sharp =
            Some(ItemStack::new(276, 1, 200).with_enchants(&[(ench::SHARPNESS, 1)]));
        let out = compute_anvil_outcome(&damaged_sharp, &smite, "").expect("must repair");
        let res = out.result.unwrap();
        assert_eq!(res.damage, 0);
        assert_eq!(res.enchants(), vec![(ench::SHARPNESS, 1)]);
        assert_eq!(out.xp_cost, 3);
        assert_eq!(out.right_consumed, 1);

        // Sharpness I + (Smite I + Unbreaking II) -> skips Smite (+1 penalty), applies Unbreaking II (+2*2 = +4) -> 5 XP.
        let smite_unb = Some(
            ItemStack::new(276, 1, 0).with_enchants(&[(ench::SMITE, 1), (ench::UNBREAKING, 2)]),
        );
        let out2 = compute_anvil_outcome(&sharp, &smite_unb, "").expect("must apply compatible");
        let res2 = out2.result.unwrap();
        assert_eq!(
            res2.enchants(),
            vec![(ench::SHARPNESS, 1), (ench::UNBREAKING, 2)]
        );
        assert_eq!(out2.xp_cost, 5);
        assert_eq!(out2.right_consumed, 1);
    }

    #[test]
    fn diamond_sword_material_repair_consumes_only_needed_diamonds() {
        // Diamond sword max durability = 1561 -> each Diamond restores 1561 / 4 = 390.
        // Damage 400 needs 2 diamonds (390 + 390 >= 400), NOT all 10!
        let sword = Some(ItemStack::new(276, 1, 400));
        let diamonds = Some(ItemStack::new(264, 10, 0));
        let out = compute_anvil_outcome(&sword, &diamonds, "").expect("must repair");
        let res = out.result.unwrap();
        assert_eq!(res.damage, 0);
        assert_eq!(out.right_consumed, 2);
        assert_eq!(out.xp_cost, 2);

        // Partial repair when only 1 diamond is supplied (1000 - 390 = 610 damage left).
        let heavy_dmg = Some(ItemStack::new(276, 1, 1000));
        let one_diamond = Some(ItemStack::new(264, 1, 0));
        let out2 = compute_anvil_outcome(&heavy_dmg, &one_diamond, "Reforged").expect("partial repair");
        let res2 = out2.result.unwrap();
        assert_eq!(res2.damage, 610);
        assert_eq!(res2.display_name().as_deref(), Some("Reforged"));
        assert_eq!(out2.right_consumed, 1);
        assert_eq!(out2.xp_cost, 2); // 1 material + 1 rename

        // Undamaged sword + diamonds -> None.
        assert_eq!(
            compute_anvil_outcome(&Some(ItemStack::new(276, 1, 0)), &diamonds, ""),
            None
        );

        // Wood tool accepts any plank variant metadata (e.g. birch planks 5:2).
        let wood_sword = Some(ItemStack::new(268, 1, 30));
        let birch_planks = Some(ItemStack::new(5, 8, 2));
        let out3 = compute_anvil_outcome(&wood_sword, &birch_planks, "").expect("wood repair");
        assert_eq!(out3.result.unwrap().damage, 0);
        assert_eq!(out3.right_consumed, 3); // 59 / 4 = 14 per plank -> 3 planks heal 42 >= 30
        assert_eq!(out3.xp_cost, 3);
    }

    #[test]
    fn enchanted_book_onto_sword_and_armor_and_book_combine() {
        // Canonical `StoredEnchantments` book onto Diamond Sword (uses book weights).
        let sword = Some(ItemStack::new(276, 1, 0));
        let book = Some(with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[(ench::SHARPNESS, 2), (ench::FIRE_ASPECT, 1)],
        ));
        let out = compute_anvil_outcome(&sword, &book, "").expect("book onto sword");
        let res = out.result.unwrap();
        assert_eq!(
            res.enchants(),
            vec![(ench::SHARPNESS, 2), (ench::FIRE_ASPECT, 1)]
        );
        // Sharpness II book weight = 2*1 = 2; Fire Aspect I book weight = 1*2 = 2 -> total 4.
        assert_eq!(out.xp_cost, 4);
        assert_eq!(out.right_consumed, 1);

        // Incompatible book (Protection IV onto Sword) -> None even if renamed.
        let prot_book = Some(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0).with_enchants(&[(ench::PROTECTION, 4)]),
        );
        assert_eq!(compute_anvil_outcome(&sword, &prot_book, ""), None);
        assert_eq!(compute_anvil_outcome(&sword, &prot_book, "Nope"), None);

        // Compatible book onto Diamond Chestplate (Protection IV + Thorns II).
        let chest = Some(ItemStack::new(311, 1, 0));
        let armor_book = Some(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0)
                .with_enchants(&[(ench::PROTECTION, 4), (ench::THORNS, 2)]),
        );
        let out_armor = compute_anvil_outcome(&chest, &armor_book, "").expect("book onto armor");
        assert_eq!(
            out_armor.result.unwrap().enchants(),
            vec![(ench::PROTECTION, 4), (ench::THORNS, 2)]
        );
        // Protection IV book = 4*1 = 4; Thorns II book = 2*4 = 8 -> total 12.
        assert_eq!(out_armor.xp_cost, 12);

        // Combining two Enchanted Books (`403 + 403`) merges into `StoredEnchantments`.
        let b1 = Some(with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[(ench::POWER, 3)],
        ));
        let b2 = Some(with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[(ench::POWER, 3)],
        ));
        let out_book = compute_anvil_outcome(&b1, &b2, "").expect("book + book");
        let merged_book = out_book.result.unwrap();
        assert_eq!(read_item_enchants(&merged_book), vec![(ench::POWER, 4)]);
        assert_eq!(out_book.xp_cost, 4);
    }

    #[test]
    fn rename_sanitization_truncation_and_existing_name_noop() {
        assert_eq!(
            sanitize_rename("  §c§lHello\x00\n\tWorld\x7f  "),
            "clHelloWorld"
        );
        let long_ascii = "a".repeat(50);
        assert_eq!(sanitize_rename(&long_ascii).chars().count(), 35);
        let long_cjk = "剑".repeat(45);
        assert_eq!(sanitize_rename(&long_cjk).chars().count(), 35);
        assert_eq!(sanitize_rename("  §\x07\n  "), "");

        // Rename stacked item preserves full stack count & costs 1 XP.
        let blocks = Some(ItemStack::new(4, 32, 0));
        let out = compute_anvil_outcome(&blocks, &None, "  §bBridge Blocks  ").expect("rename");
        let res = out.result.unwrap();
        assert_eq!(res.count, 32);
        assert_eq!(res.display_name().as_deref(), Some("bBridge Blocks"));
        assert_eq!(out.xp_cost, 1);
        assert_eq!(out.right_consumed, 0);

        // Already-named SkyWars kit item with empty rename_text or matching stripped text -> None!
        let kit_sword = Some(ItemStack::new(276, 1, 0).with_display_name("§b§lMid Slayer"));
        assert_eq!(compute_anvil_outcome(&kit_sword, &None, ""), None);
        assert_eq!(compute_anvil_outcome(&kit_sword, &None, "Mid Slayer"), None);
        // Changing to a genuinely different name DOES rename for 1 XP.
        let renamed = compute_anvil_outcome(&kit_sword, &None, "Sky Blade").expect("actual rename");
        assert_eq!(
            renamed.result.unwrap().display_name().as_deref(),
            Some("Sky Blade")
        );
        assert_eq!(renamed.xp_cost, 1);
    }

    #[test]
    fn too_expensive_threshold_gating() {
        // Combining a damaged, heavily-enchanted Diamond Chestplate with another carrying
        // Thorns III (3*8=24) + Protection IV (4*1=4) + Unbreaking III (3*2=6) + repair (+2)
        // + rename (+1) = 37 (< 40), whereas adding a high-level / multi-rare book combine
        // reaches >= 40 and trips `is_too_expensive`.
        let left_book = Some(with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[(ench::THORNS, 2)],
        ));
        let right_book = Some(with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[
                (ench::THORNS, 2),      // -> Thorns III (3*4=12)
                (ench::SILK_TOUCH, 1),  // 1*4=4
                (ench::INFINITY, 1),    // 1*4=4
                (ench::LOOTING, 3),     // 3*2=6
                (ench::FORTUNE, 3),     // conflicts with Silk Touch? Wait: Silk+Fortune conflict (+1)
                (ench::FIRE_ASPECT, 2), // 2*2=4
                (ench::LUCK_OF_THE_SEA, 3), // 3*2=6
                (ench::LURE, 3),        // 3*2=6
            ],
        ));
        // 12 + 4 + 4 + 6 + 1 + 4 + 6 + 6 = 43 >= 40!
        let out = compute_anvil_outcome(&left_book, &right_book, "").expect("outcome computed");
        assert!(
            out.xp_cost >= TOO_EXPENSIVE_THRESHOLD,
            "expected xp_cost >= 40, got {}",
            out.xp_cost
        );
        assert!(is_too_expensive(out.xp_cost));
        assert!(!is_too_expensive(39));
        assert!(is_too_expensive(40));
    }

    #[test]
    fn sanitize_rename_neutralizes_json_component_injection() {
        for raw in [
            r#"{"text":"OP","color":"dark_red"}"#,
            r#"  {"text":"OP","color":"dark_red"}  "#,
            r#"["a"]"#,
            r#""\u00a7cAdmin""#,
            "\"§cAdmin\"",
            r#"  {[ " {"text":"nested"}"#,
        ] {
            let cleaned = sanitize_rename(raw);
            assert!(
                !cleaned.is_empty(),
                "expected non-empty fallback for {raw:?}"
            );
            assert!(
                !cleaned.starts_with('{')
                    && !cleaned.starts_with('[')
                    && !cleaned.starts_with('"'),
                "sanitized rename must never start with JSON component opener: {raw:?} -> {cleaned:?}"
            );
        }
        assert_eq!(sanitize_rename(r#"  { [ "  "#), "");
        assert_eq!(
            sanitize_rename(r#"{"text":"OP","color":"dark_red"}"#),
            r#"text":"OP","color":"dark_red"}"#
        );
        assert_eq!(sanitize_rename(r#"["a"]"#), r#"a"]"#);
        assert_eq!(sanitize_rename(r#""\u00a7cAdmin""#), r#"\u00a7cAdmin""#);

        // End-to-end rename via `compute_anvil_outcome` also produces a safe display name.
        let sword = Some(ItemStack::new(276, 1, 0));
        let out = compute_anvil_outcome(&sword, &None, r#"{"text":"OP","color":"dark_red"}"#)
            .expect("rename outcome");
        let name = out.result.unwrap().display_name().unwrap();
        assert!(!name.starts_with('{') && !name.starts_with('[') && !name.starts_with('"'));
    }

    #[test]
    fn combining_ench_book_and_stored_enchants_book_strips_stale_ench_tags() {
        // Left book uses legacy `ench` tag (plus stray `Enchantments` tag);
        // right book uses canonical `StoredEnchantments`.
        let mut left_book =
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0).with_enchants(&[(ench::SHARPNESS, 2)]);
        left_book.edit_nbt(|root| {
            root.insert(
                "Enchantments",
                encode_enchant_list(&[(ench::SHARPNESS, 2)]),
            );
        });
        let right_book = with_stored_enchants(
            ItemStack::new(ITEM_ENCHANTED_BOOK, 1, 0),
            &[(ench::SHARPNESS, 2), (ench::UNBREAKING, 3)],
        );

        let out = compute_anvil_outcome(&Some(left_book), &Some(right_book), "")
            .expect("ench book + StoredEnchantments book must combine");
        let merged = out.result.expect("merged book");
        assert_eq!(
            read_item_enchants(&merged),
            vec![(ench::SHARPNESS, 3), (ench::UNBREAKING, 3)]
        );
        let root = merged.nbt_compound().expect("merged book NBT");
        assert!(
            root.get_list("StoredEnchantments").is_some(),
            "merged book must carry StoredEnchantments"
        );
        assert!(
            root.get("ench").is_none(),
            "merged book must not retain residual `ench` tag"
        );
        assert!(
            root.get("Enchantments").is_none(),
            "merged book must not retain residual `Enchantments` tag"
        );
    }
}
