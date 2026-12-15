//! Item stack and inventory slot representations for Minecraft 1.8.9,
//! together with non-destructive Named NBT metadata builders (`display.Name`,
//! `display.Lore`, `display.color`, `ench`, `HideFlags`, `Unbreakable`,
//! and `CustomPotionEffects`).

use a05777mc_nbt::{
    read_named_tag_with_budget, read_network_tag_with_budget, to_bytes, NbtBudget, NbtCompound,
    NbtTag,
};
use serde::{Deserialize, Serialize};

/// Minecraft `HideFlags` bitmask constants (`1.8.9`–`26.4+`).
pub mod hide_flags {
    /// Hide enchantments tooltip section (`0x01`).
    pub const ENCHANTS: i32 = 0x01;
    /// Hide attribute modifiers tooltip section (`0x02`).
    pub const ATTRIBUTES: i32 = 0x02;
    /// Hide `Unbreakable` tooltip line (`0x04`).
    pub const UNBREAKABLE: i32 = 0x04;
    /// Hide `CanDestroy` block list (`0x08`).
    pub const DESTROYS: i32 = 0x08;
    /// Hide `CanPlaceOn` block list (`0x10`).
    pub const PLACED_ON: i32 = 0x10;
    /// Hide potion effects / stored enchantments / additional tooltip info (`0x20`).
    pub const POTION_EFFECTS: i32 = 0x20;
    /// Hide leather armor dyed color tooltip line (`0x40`).
    pub const DYE: i32 = 0x40;
    /// Hide all standard tooltip sections (`0x7F`).
    pub const ALL: i32 = 0x7F;
}

/// A custom potion status effect stored inside canonical 1.8.9 `CustomPotionEffects` NBT.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CustomPotionEffect {
    /// Minecraft 1.8.9 1-based status effect ID (`1` = Speed, `8` = Jump Boost, `14` = Invisibility, ...).
    pub id: i8,
    /// 0-based amplifier (`0` = Level I, `1` = Level II, `4` = Level V).
    pub amplifier: i8,
    /// Duration in game ticks (`20` ticks = `1` second).
    pub duration: i32,
    /// Whether this effect originates from an ambient source (e.g. Beacon).
    pub ambient: bool,
    /// Whether particles are rendered for this effect.
    pub show_particles: bool,
}

impl CustomPotionEffect {
    /// Constructs a standard non-ambient custom potion effect with visible particles.
    pub const fn new(id: i8, amplifier: i8, duration: i32) -> Self {
        Self {
            id,
            amplifier,
            duration,
            ambient: false,
            show_particles: true,
        }
    }
}

/// An item stack held in an inventory slot or dropped in the world.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ItemStack {
    /// Numeric Minecraft 1.8.9 item or block ID.
    pub item_id: i16,
    /// Stack size (`1..=64` typically).
    pub count: i8,
    /// Item damage / metadata value.
    pub damage: i16,
    /// Optional raw binary Named Root `TAG_Compound` NBT payload (`0x0A 0x00 0x00 ... 0x00`).
    pub nbt_bytes: Option<Vec<u8>>,
}

impl ItemStack {
    /// Creates a new [`ItemStack`] without NBT data.
    pub const fn new(item_id: i16, count: i8, damage: i16) -> Self {
        Self {
            item_id,
            count,
            damage,
            nbt_bytes: None,
        }
    }

    /// Attaches raw NBT tag bytes to this item stack.
    pub fn with_nbt(mut self, nbt_bytes: Vec<u8>) -> Self {
        self.nbt_bytes = Some(nbt_bytes);
        self
    }

    /// Parses the stack's existing `nbt_bytes` into an [`NbtCompound`], accepting either
    /// canonical Named NBT (`0x0A 0x00 0x00 ...`) or Network NBT (`0x0A ...`) with strict
    /// exact-length validation and [`NbtBudget::network()`] bounds.
    ///
    /// Both empty Named (`[0x0A, 0x00, 0x00, 0x00]`) and empty Network (`[0x0A, 0x00]`)
    /// compounds return `Some(NbtCompound::new())`. Trailing garbage, malformed payloads,
    /// and over-budget payloads return `None`.
    pub fn nbt_compound(&self) -> Option<NbtCompound> {
        let bytes = self.nbt_bytes.as_deref()?;
        if bytes.is_empty() {
            return None;
        }
        let mut cursor = std::io::Cursor::new(bytes);
        let mut named_budget = NbtBudget::network();
        if let Ok((_, c)) = read_named_tag_with_budget(&mut cursor, &mut named_budget) {
            if cursor.position() as usize == bytes.len() {
                return Some(c);
            }
        }
        let mut net_cursor = std::io::Cursor::new(bytes);
        let mut net_budget = NbtBudget::network();
        if let Ok(c) = read_network_tag_with_budget(&mut net_cursor, &mut net_budget) {
            if net_cursor.position() as usize == bytes.len() {
                return Some(c);
            }
        }
        None
    }

    /// Normalizes NBT bytes into semantic equality form:
    /// - `Ok(None)` for absent, empty slice, or empty compound (Named or Network)
    /// - `Ok(Some(compound))` for a valid non-empty compound
    /// - `Err(())` for non-empty malformed or over-budget NBT bytes
    fn semantic_nbt(&self) -> Result<Option<NbtCompound>, ()> {
        match self.nbt_bytes.as_deref() {
            None | Some([]) => Ok(None),
            Some(_) => match self.nbt_compound() {
                Some(c) if c.is_empty() => Ok(None),
                Some(c) => Ok(Some(c)),
                None => Err(()),
            },
        }
    }

    /// Mutates the item stack's root [`NbtCompound`] in place, preserving all untouched tags
    /// and re-encoding as a deterministic Named Root `TAG_Compound` (`0x0A 0x00 0x00 ... 0x00`).
    pub fn edit_nbt(&mut self, f: impl FnOnce(&mut NbtCompound)) {
        let mut root = self.nbt_compound().unwrap_or_default();
        f(&mut root);
        if root.is_empty() {
            self.nbt_bytes = None;
        } else if let Ok(bytes) = to_bytes("", &root) {
            self.nbt_bytes = Some(bytes);
        }
    }

    /// Sets `display.Name` (legacy `§`-formatted string) while preserving all other NBT tags.
    pub fn with_display_name(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        self.edit_nbt(|root| {
            let disp = ensure_display_compound(root);
            disp.insert("Name", NbtTag::String(name));
        });
        self
    }

    /// Sets `display.Lore` (list of legacy `§`-formatted lines) while preserving all other NBT tags.
    pub fn with_lore<I, S>(mut self, lines: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let tags: Vec<NbtTag> = lines
            .into_iter()
            .map(|line| NbtTag::String(line.into()))
            .collect();
        self.edit_nbt(|root| {
            let disp = ensure_display_compound(root);
            if tags.is_empty() {
                disp.remove("Lore");
            } else {
                disp.insert("Lore", NbtTag::List(tags));
            }
            prune_empty_display(root);
        });
        self
    }

    /// Sets both `display.Name` and `display.Lore` in a single NBT update while preserving
    /// enchantments, dye colors, `HideFlags`, `Unbreakable`, and custom tags.
    pub fn with_display<I, S>(mut self, name: impl Into<String>, lore: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let name = name.into();
        let tags: Vec<NbtTag> = lore
            .into_iter()
            .map(|line| NbtTag::String(line.into()))
            .collect();
        self.edit_nbt(|root| {
            let disp = ensure_display_compound(root);
            disp.insert("Name", NbtTag::String(name));
            if tags.is_empty() {
                disp.remove("Lore");
            } else {
                disp.insert("Lore", NbtTag::List(tags));
            }
        });
        self
    }

    /// Sets `display.color` (24-bit RGB integer) for leather armor dyeing while preserving other NBT.
    pub fn with_leather_color(mut self, rgb: i32) -> Self {
        self.edit_nbt(|root| {
            let disp = ensure_display_compound(root);
            disp.insert("color", NbtTag::Int(rgb & 0x00FF_FFFF));
        });
        self
    }

    /// Replaces the item's `ench` enchantment list while preserving `display` and all other NBT tags.
    pub fn with_enchants(mut self, enchants: &[(i16, i16)]) -> Self {
        self.edit_nbt(|root| {
            if enchants.is_empty() {
                root.remove("ench");
            } else {
                root.insert("ench", encode_ench_list_tag(enchants));
            }
        });
        self
    }

    /// Merges `enchants` into the item's `ench` list (updating matching enchantment IDs in place
    /// and appending new ones) while preserving all other enchantments and NBT tags.
    pub fn with_merged_enchants(mut self, enchants: &[(i16, i16)]) -> Self {
        if enchants.is_empty() {
            return self;
        }
        self.edit_nbt(|root| {
            let mut merged = extract_enchants_from_compound(root);
            for &(id, lvl) in enchants {
                if let Some(existing) = merged.iter_mut().find(|(eid, _)| *eid == id) {
                    existing.1 = lvl;
                } else {
                    merged.push((id, lvl));
                }
            }
            root.insert("ench", encode_ench_list_tag(&merged));
        });
        self
    }

    /// Sets the `HideFlags` bitmask (see [`hide_flags`]) while preserving all other NBT tags.
    pub fn with_hide_flags(mut self, flags: i32) -> Self {
        self.edit_nbt(|root| {
            if flags == 0 {
                root.remove("HideFlags");
            } else {
                root.insert("HideFlags", NbtTag::Int(flags));
            }
        });
        self
    }

    /// ORs `flags` into any existing `HideFlags` bitmask while preserving all other NBT tags.
    pub fn add_hide_flags(mut self, flags: i32) -> Self {
        if flags == 0 {
            return self;
        }
        self.edit_nbt(|root| {
            let prev = root
                .get_int("HideFlags")
                .or_else(|| root.get_byte("HideFlags").map(i32::from))
                .unwrap_or(0);
            root.insert("HideFlags", NbtTag::Int(prev | flags));
        });
        self
    }

    /// Sets or clears the `Unbreakable` flag (`1b`) while preserving all other NBT tags.
    pub fn with_unbreakable(mut self, unbreakable: bool) -> Self {
        self.edit_nbt(|root| {
            if unbreakable {
                root.insert("Unbreakable", NbtTag::Byte(1));
            } else {
                root.remove("Unbreakable");
            }
        });
        self
    }

    /// Sets canonical 1.8.9 `CustomPotionEffects` NBT entries while preserving all other NBT tags.
    pub fn with_custom_potion_effects(mut self, effects: &[CustomPotionEffect]) -> Self {
        self.edit_nbt(|root| {
            if effects.is_empty() {
                root.remove("CustomPotionEffects");
            } else {
                let list: Vec<NbtTag> = effects
                    .iter()
                    .map(|eff| {
                        let mut c = NbtCompound::new();
                        c.insert("Id", NbtTag::Byte(eff.id));
                        c.insert("Amplifier", NbtTag::Byte(eff.amplifier));
                        c.insert("Duration", NbtTag::Int(eff.duration));
                        c.insert("Ambient", NbtTag::Byte(i8::from(eff.ambient)));
                        c.insert("ShowParticles", NbtTag::Byte(i8::from(eff.show_particles)));
                        NbtTag::Compound(c)
                    })
                    .collect();
                root.insert("CustomPotionEffects", NbtTag::List(list));
            }
        });
        self
    }

    /// Returns the item's `display.Name` string, if present.
    pub fn display_name(&self) -> Option<String> {
        self.nbt_compound()?
            .get_compound("display")?
            .get_str("Name")
            .map(str::to_owned)
    }

    /// Returns the item's `display.Lore` lines (empty if absent).
    pub fn lore(&self) -> Vec<String> {
        let Some(root) = self.nbt_compound() else {
            return Vec::new();
        };
        let Some(disp) = root.get_compound("display") else {
            return Vec::new();
        };
        let Some(list) = disp.get_list("Lore") else {
            return Vec::new();
        };
        list.iter()
            .filter_map(|tag| tag.as_str().map(str::to_owned))
            .collect()
    }

    /// Returns the item's `display.color` leather dye RGB value, if present.
    pub fn leather_color(&self) -> Option<i32> {
        self.nbt_compound()?
            .get_compound("display")?
            .get_int("color")
    }

    /// Returns all `(id, lvl)` enchantments stored under `ench`.
    pub fn enchants(&self) -> Vec<(i16, i16)> {
        self.nbt_compound()
            .as_ref()
            .map(extract_enchants_from_compound)
            .unwrap_or_default()
    }

    /// Returns the `HideFlags` bitmask if set.
    pub fn hide_flags(&self) -> Option<i32> {
        let root = self.nbt_compound()?;
        root.get_int("HideFlags")
            .or_else(|| root.get_byte("HideFlags").map(i32::from))
    }

    /// Returns `true` if `Unbreakable` is set to a non-zero value.
    pub fn is_unbreakable(&self) -> bool {
        let Some(root) = self.nbt_compound() else {
            return false;
        };
        root.get_byte("Unbreakable").is_some_and(|b| b != 0)
            || root.get_int("Unbreakable").is_some_and(|i| i != 0)
    }

    /// Returns `true` if the item ID or count is non-positive.
    pub const fn is_empty(&self) -> bool {
        self.item_id <= 0 || self.count <= 0
    }

    /// Returns the Minecraft 1.8.9 maximum stack size (`1`, `16`, or `64`) for this item.
    pub const fn max_stack_size(&self) -> i8 {
        match self.item_id {
            // Shovels/picks/axes/flint_and_steel, bow, swords/tools, mushroom_stew, gold tools, hoes
            256..=259
            | 261
            | 267..=279
            | 282
            | 283..=286
            | 290..=294
            // Armor
            | 298..=317
            // Liquid/milk buckets, minecarts, saddle, boat
            | 326..=329
            | 333
            | 335
            | 342
            | 343
            // Fishing rod, cake, bed, shears, potion, writable_book, carrot_on_a_stick,
            // enchanted_book, TNT/hopper/command_block minecart, rabbit_stew, horse armor
            | 346
            | 354
            | 355
            | 359
            | 373
            | 386
            | 398
            | 403
            | 407
            | 408
            | 413
            | 417..=419
            | 422
            // Music discs
            | 2256..=2267 => 1,
            // Sign, empty bucket, snowball, egg, ender_pearl, written_book, armor_stand, banner
            323 | 325 | 332 | 344 | 368 | 387 | 416 | 425 => 16,
            _ => 64,
        }
    }

    /// Returns `true` if `self` and `other` can stack together (non-empty, matching ID, damage,
    /// and semantically equal NBT treating `None`, empty slice, and empty compound as equivalent).
    pub fn can_stack_with(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return false;
        }
        if self.item_id != other.item_id || self.damage != other.damage {
            return false;
        }
        let lhs_nbt = self.nbt_bytes.as_deref().unwrap_or(&[]);
        let rhs_nbt = other.nbt_bytes.as_deref().unwrap_or(&[]);
        if lhs_nbt == rhs_nbt {
            return true;
        }
        match (self.semantic_nbt(), other.semantic_nbt()) {
            (Ok(lhs), Ok(rhs)) => lhs == rhs,
            _ => false,
        }
    }
}

fn ensure_display_compound(root: &mut NbtCompound) -> &mut NbtCompound {
    if !root.get_compound("display").is_some() {
        root.insert("display", NbtTag::Compound(NbtCompound::new()));
    }
    root.get_compound_mut("display")
        .expect("display compound just inserted")
}

fn prune_empty_display(root: &mut NbtCompound) {
    if root.get_compound("display").is_some_and(NbtCompound::is_empty) {
        root.remove("display");
    }
}

fn encode_ench_list_tag(enchants: &[(i16, i16)]) -> NbtTag {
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

fn extract_enchants_from_compound(root: &NbtCompound) -> Vec<(i16, i16)> {
    let Some(list) = root.get_list("ench") else {
        return Vec::new();
    };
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

/// An inventory slot, which is either empty (`None`) or contains an [`ItemStack`].
pub type Slot = Option<ItemStack>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn item_stack_helpers() {
        let valid_empty_named_nbt = vec![0x0a, 0x00, 0x00, 0x00];
        let sword = ItemStack::new(276, 1, 0).with_nbt(valid_empty_named_nbt.clone());
        assert!(!sword.is_empty());
        assert_eq!(sword.item_id, 276);
        assert_eq!(
            sword.nbt_bytes.as_deref(),
            Some(valid_empty_named_nbt.as_slice())
        );
        assert_eq!(sword.max_stack_size(), 1);

        let empty = ItemStack::new(0, 0, 0);
        assert!(empty.is_empty());
        let slot: Slot = Some(sword);
        assert!(slot.is_some());
    }

    #[test]
    fn item_stack_nbt_builders_merge_non_destructively() {
        let item = ItemStack::new(298, 1, 0)
            .with_display_name("§c§l红队头盔")
            .with_lore(["§7团队护甲", "§e无法破坏"])
            .with_leather_color(0xE53935)
            .with_enchants(&[(0, 1)])
            .with_merged_enchants(&[(0, 2), (34, 3)])
            .with_hide_flags(hide_flags::ATTRIBUTES)
            .add_hide_flags(hide_flags::UNBREAKABLE)
            .with_unbreakable(true);

        let raw = item.nbt_bytes.as_deref().expect("must emit Named NBT");
        assert_eq!(&raw[..3], &[0x0A, 0x00, 0x00], "must be Named root compound");
        assert_eq!(item.display_name().as_deref(), Some("§c§l红队头盔"));
        assert_eq!(item.lore(), vec!["§7团队护甲", "§e无法破坏"]);
        assert_eq!(item.leather_color(), Some(0xE53935));
        assert_eq!(item.enchants(), vec![(0, 2), (34, 3)]);
        assert_eq!(
            item.hide_flags(),
            Some(hide_flags::ATTRIBUTES | hide_flags::UNBREAKABLE)
        );
        assert!(item.is_unbreakable());
    }

    #[test]
    fn custom_potion_effects_builder_round_trip() {
        let pot = ItemStack::new(373, 1, 8226)
            .with_display("§b速度 II 药水（45秒）", ["§7饮用后获得 45 秒速度 II"])
            .with_custom_potion_effects(&[CustomPotionEffect::new(1, 1, 900)])
            .with_hide_flags(hide_flags::POTION_EFFECTS);

        let root = pot.nbt_compound().unwrap();
        let effs = root.get_list("CustomPotionEffects").unwrap();
        assert_eq!(effs.len(), 1);
        let eff0 = effs[0].as_compound().unwrap();
        assert_eq!(eff0.get_byte("Id"), Some(1));
        assert_eq!(eff0.get_byte("Amplifier"), Some(1));
        assert_eq!(eff0.get_int("Duration"), Some(900));
        assert_eq!(pot.display_name().as_deref(), Some("§b速度 II 药水（45秒）"));
    }

    #[test]
    fn max_stack_sizes_mc_1_8_9() {
        for id in [
            256, 259, 261, 267, 276, 279, 282, 283, 286, 290, 294, 298, 317, 326, 327, 328, 329,
            333, 335, 342, 343, 346, 354, 355, 359, 373, 386, 398, 403, 407, 408, 413, 417, 419,
            422, 2256, 2267,
        ] {
            assert_eq!(ItemStack::new(id, 1, 0).max_stack_size(), 1, "id {id}");
        }
        for id in [323, 325, 332, 344, 368, 387, 416, 425] {
            assert_eq!(ItemStack::new(id, 1, 0).max_stack_size(), 16, "id {id}");
        }
        for id in [1, 35, 262, 264, 265, 266, 322, 385, 388] {
            assert_eq!(ItemStack::new(id, 1, 0).max_stack_size(), 64, "id {id}");
        }
    }

    #[test]
    fn can_stack_with_normalizes_empty_nbt_and_rejects_empty() {
        let plain = ItemStack::new(265, 10, 0);
        let empty_nbt = ItemStack::new(265, 5, 0).with_nbt(Vec::new());
        assert!(plain.can_stack_with(&empty_nbt));
        assert!(empty_nbt.can_stack_with(&plain));

        let with_nbt = ItemStack::new(265, 5, 0).with_display_name("§e特殊铁锭");
        assert!(!plain.can_stack_with(&with_nbt));
        assert!(with_nbt.can_stack_with(&ItemStack::new(265, 3, 0).with_display_name("§e特殊铁锭")));
        assert!(!plain.can_stack_with(&ItemStack::new(265, 5, 1)));
        assert!(!plain.can_stack_with(&ItemStack::new(266, 5, 0)));
        assert!(!plain.can_stack_with(&ItemStack::new(265, 0, 0)));
        assert!(!ItemStack::new(0, 1, 0).can_stack_with(&ItemStack::new(0, 1, 0)));
    }

    #[test]
    fn nbt_compound_strict_trailing_garbage_empty_consistency_and_budget() {
        // Both empty Named and empty Network compounds decode consistently to Some(empty)
        let empty_named = ItemStack::new(265, 1, 0).with_nbt(vec![0x0A, 0x00, 0x00, 0x00]);
        let empty_net = ItemStack::new(265, 1, 0).with_nbt(vec![0x0A, 0x00]);
        assert_eq!(empty_named.nbt_compound(), Some(NbtCompound::new()));
        assert_eq!(empty_net.nbt_compound(), Some(NbtCompound::new()));

        // Trailing garbage after valid Named or Network NBT MUST be rejected (None)
        let mut valid_named = ItemStack::new(265, 1, 0)
            .with_display_name("Blade")
            .nbt_bytes
            .unwrap();
        valid_named.push(0xDE);
        valid_named.push(0xAD);
        assert!(ItemStack::new(265, 1, 0).with_nbt(valid_named).nbt_compound().is_none());

        assert!(ItemStack::new(265, 1, 0)
            .with_nbt(vec![0x0A, 0x00, 0x00, 0x00, 0x99])
            .nbt_compound()
            .is_none());
        assert!(ItemStack::new(265, 1, 0)
            .with_nbt(vec![0x0A, 0x00, 0x99])
            .nbt_compound()
            .is_none());

        // Memory-amplification payload (1M empty compounds) is rejected by NbtBudget::network()
        let count: i32 = 1_000_000;
        let mut bomb = Vec::with_capacity(16 + count as usize);
        bomb.extend_from_slice(&[10, 0, 0, 9, 0, 1, b'a', 10]);
        bomb.extend_from_slice(&count.to_be_bytes());
        bomb.resize(bomb.len() + count as usize, 0);
        bomb.push(0);
        assert!(ItemStack::new(265, 1, 0).with_nbt(bomb).nbt_compound().is_none());
    }

    #[test]
    fn can_stack_with_semantic_nbt_reordered_keys_and_empty_compounds() {
        // Reordered keys in raw wire Named NBT: {a:1b, b:2b} vs {b:2b, a:1b}
        let ab = vec![
            10, 0, 0, // root compound ""
            1, 0, 1, b'a', 1, // a: 1b
            1, 0, 1, b'b', 2, // b: 2b
            0,
        ];
        let ba = vec![
            10, 0, 0, // root compound ""
            1, 0, 1, b'b', 2, // b: 2b
            1, 0, 1, b'a', 1, // a: 1b
            0,
        ];
        let item_ab = ItemStack::new(265, 1, 0).with_nbt(ab);
        let item_ba = ItemStack::new(265, 1, 0).with_nbt(ba);
        assert!(item_ab.can_stack_with(&item_ba));

        // Named vs Network encoding of same compound
        let net_ab = vec![
            10, // nameless root compound
            1, 0, 1, b'a', 1, 1, 0, 1, b'b', 2, 0,
        ];
        assert!(item_ab.can_stack_with(&ItemStack::new(265, 1, 0).with_nbt(net_ab)));

        // None vs empty Named vs empty Network compounds all stack together
        let plain = ItemStack::new(265, 1, 0);
        let empty_named = ItemStack::new(265, 1, 0).with_nbt(vec![0x0A, 0x00, 0x00, 0x00]);
        let empty_net = ItemStack::new(265, 1, 0).with_nbt(vec![0x0A, 0x00]);
        assert!(plain.can_stack_with(&empty_named));
        assert!(plain.can_stack_with(&empty_net));
        assert!(empty_named.can_stack_with(&empty_net));

        // Corrupt/invalid NBT must NOT stack with plain or differently-corrupt stacks
        let corrupt1 = ItemStack::new(265, 1, 0).with_nbt(vec![0xFF, 0x01]);
        let corrupt2 = ItemStack::new(265, 1, 0).with_nbt(vec![0xFF, 0x02]);
        assert!(!plain.can_stack_with(&corrupt1));
        assert!(!corrupt1.can_stack_with(&plain));
        assert!(!corrupt1.can_stack_with(&corrupt2));

        // Specific fixed max stack sizes
        assert_eq!(ItemStack::new(387, 1, 0).max_stack_size(), 16); // written_book
        assert_eq!(ItemStack::new(422, 1, 0).max_stack_size(), 1); // command_block_minecart
    }
}
