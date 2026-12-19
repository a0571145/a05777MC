//! Bidirectional `1.8.9` item ID/damage <-> exact Mojang item ID translation and
//! era-aware `Slot` codecs (`1.8.9`, `1.9–1.12.2`, `1.13–1.20.4` translated NBT,
//! and `1.20.5–26.4+` Data Components + `1.21.5+` Untrusted Delimited Slots).

use crate::error::ProtocolError;
use crate::multiversion::generated;
use crate::multiversion::nbt_text::{
    decode_chat_component_nbt_with_budget, encode_chat_component_nbt_for_version,
    read_compound_entries, read_compound_entries_with_budget, NbtBudget, NbtValue,
};
use crate::multiversion::version::ProtocolVersion;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::{ChatColor, ChatComponent, ItemStack, Slot};
use std::collections::HashSet;
use uuid::Uuid;

const MAX_COMPONENT_RECURSION: usize = 16;
const MAX_ARRAY_LEN: usize = 4096;

/// Translates a 1.8.9 `(item_id, damage)` into the target protocol's exact Mojang numeric item ID.
///
/// - For `1.8.9` (`< 107`): returns `id_1_8` unchanged.
/// - For `1.9 – 1.12.2` (`107..=340`): maps splash potion (`373` with bit `0x4000`) to `438`.
/// - For `1.13+` (`>= 393`): looks up the exact per-epoch Mojang `minecraft:item` ID across all 623 variants.
pub const fn translate_item_id(id_1_8: i16, damage: i16, version: ProtocolVersion) -> i32 {
    if version.protocol < 107 {
        return id_1_8 as i32;
    }
    if !version.uses_flattened_blocks() {
        if id_1_8 == 373 && (damage & 0x4000) != 0 {
            return 438; // 1.9-1.12.2 splash_potion
        }
        return id_1_8 as i32;
    }
    generated::item_to_wire(version.protocol, id_1_8, damage)
}

/// Translates a target protocol's numeric item ID back into canonical 1.8.9 `(item_id, damage)`.
pub const fn reverse_item_id(wire_id: i32, version: ProtocolVersion) -> (i16, i16) {
    if version.protocol < 107 {
        return (wire_id as i16, 0);
    }
    if !version.uses_flattened_blocks() {
        if wire_id == 438 {
            return (373, 0x4000);
        }
        return (wire_id as i16, 0);
    }
    generated::wire_to_item(version.protocol, wire_id)
}

/// Encodes a canonical 1.8.9 [`Slot`] into `writer` for `version`.
pub fn encode_slot(writer: &mut PacketWriter, slot: &Slot, version: ProtocolVersion) {
    let valid = match slot {
        Some(item) if item.item_id > 0 && item.count > 0 => Some(item),
        _ => None,
    };

    if version.protocol < 107 {
        // Native 1.8.9 (write_slot filters air/zero-count, clamps bed damage, maps iron golem egg, guards NBT)
        writer.write_slot(slot);
    } else if version.protocol < 393 {
        // 1.9 - 1.12.2: potion 373 -> 373/438 + Potion NBT; spawn egg 383 -> EntityTag NBT
        match valid {
            None => writer.write_i16(-1),
            Some(item) => encode_slot_1_9_to_1_12(writer, item, version),
        }
    } else if version.protocol <= 401 {
        // 1.13 - 1.13.1: item_id i16, count i8, Named NBT (no damage field)
        match valid {
            None => writer.write_i16(-1),
            Some(item) => {
                writer.write_i16(translate_item_id(item.item_id, item.damage, version) as i16);
                writer.write_i8(item.count);
                let translated = translate_nbt_1_13_to_1_20_4(item, version);
                write_legacy_nbt_for_slot(writer, translated.as_deref(), false);
            }
        }
    } else if !version.uses_data_components() {
        // 1.13.2 - 1.20.4: bool present, VarInt item_id, i8 count, Named/Network NBT
        match valid {
            None => writer.write_bool(false),
            Some(item) => {
                writer.write_bool(true);
                writer.write_varint(translate_item_id(item.item_id, item.damage, version));
                writer.write_i8(item.count);
                let translated = translate_nbt_1_13_to_1_20_4(item, version);
                write_legacy_nbt_for_slot(
                    writer,
                    translated.as_deref(),
                    version.uses_network_nbt(),
                );
            }
        }
    } else {
        // 1.20.5 - 26.4+: Structured Data Components
        match valid {
            None => writer.write_varint(0),
            Some(item) => {
                writer.write_varint(item.count as i32);
                writer.write_varint(translate_item_id(item.item_id, item.damage, version));
                let encoded_comps = encode_1_20_5_components(item, version);
                writer.write_varint(encoded_comps.len() as i32);
                writer.write_varint(0);
                for (comp_id, payload) in encoded_comps {
                    writer.write_varint(comp_id);
                    writer.write_bytes(&payload);
                }
            }
        }
    }
}

/// Decodes a [`Slot`] from `reader` in `version`'s wire format back to canonical 1.8.9 [`Slot`].
pub fn decode_slot(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
) -> Result<Slot, ProtocolError> {
    let mut budget = NbtBudget::default();
    decode_slot_with_budget(reader, version, &mut budget)
}

/// Decodes a [`Slot`] from `reader` in `version`'s wire format back to canonical 1.8.9 [`Slot`],
/// charging all parsed NBT bytes, tag nodes, chat components, and data components against a
/// shared packet-wide [`NbtBudget`].
pub fn decode_slot_with_budget(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
    budget: &mut NbtBudget,
) -> Result<Slot, ProtocolError> {
    if version.protocol < 107 {
        let before = reader.remaining();
        let slot = reader.read_slot()?;
        if let Some(ref item) = slot {
            if let Some(ref nbt) = item.nbt_bytes {
                budget.charge_bytes(nbt.len())?;
            }
        } else {
            let consumed = before.saturating_sub(reader.remaining());
            if consumed > 6 {
                budget.charge_bytes(consumed - 5)?;
            }
        }
        return Ok(slot);
    }
    if version.protocol < 393 {
        let before = reader.remaining();
        let Some(mut item) = reader.read_slot()? else {
            let consumed = before.saturating_sub(reader.remaining());
            if consumed > 6 {
                budget.charge_bytes(consumed - 5)?;
            }
            return Ok(None);
        };
        if let Some(ref nbt) = item.nbt_bytes {
            budget.charge_bytes(nbt.len())?;
        }
        if item.item_id <= 0 || item.count <= 0 {
            return Ok(None);
        }
        reverse_slot_1_9_to_1_12(&mut item, version);
        return Ok(Some(item));
    }
    if version.protocol <= 401 {
        let raw_id = reader.read_i16()?;
        if raw_id < 0 {
            return Ok(None);
        }
        let count = reader.read_i8()?;
        let nbt_bytes = read_slot_nbt(reader, false, budget)?;
        let (item_id, damage) = reverse_item_id(raw_id as i32, version);
        if raw_id <= 0 || item_id <= 0 || count <= 0 {
            return Ok(None);
        }
        return Ok(Some(reverse_nbt_1_13_to_1_20_4(
            item_id, count, damage, nbt_bytes, version,
        )));
    }
    if !version.uses_data_components() {
        let present = reader.read_bool()?;
        if !present {
            return Ok(None);
        }
        let raw_id = reader.read_varint()?;
        let count = reader.read_i8()?;
        let nbt_bytes = read_slot_nbt(reader, version.uses_network_nbt(), budget)?;
        let (item_id, damage) = reverse_item_id(raw_id, version);
        if raw_id <= 0 || item_id <= 0 || count <= 0 {
            return Ok(None);
        }
        return Ok(Some(reverse_nbt_1_13_to_1_20_4(
            item_id, count, damage, nbt_bytes, version,
        )));
    }

    decode_1_20_5_slot_inner(reader, version, false, 0, budget)
}

/// Decodes an untrusted `SetCreativeModeSlot` [`Slot`] for `1.21.5+` (`>= 770`, `DELIMITED_STREAM_CODEC`),
/// where each added data component payload is length-prefixed with a `VarInt` byte count so unknown
/// or future components can be skipped safely without failing deserialization.
///
/// For versions `< 770`, delegates directly to [`decode_slot`].
pub fn decode_untrusted_slot(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
) -> Result<Option<ItemStack>, ProtocolError> {
    let mut budget = NbtBudget::default();
    decode_untrusted_slot_with_budget(reader, version, &mut budget)
}

/// Decodes an untrusted `SetCreativeModeSlot` [`Slot`] for `1.21.5+` (`>= 770`, `DELIMITED_STREAM_CODEC`),
/// charging all parsed NBT bytes, tag nodes, chat components, and delimited data component payloads
/// against a shared packet-wide [`NbtBudget`].
///
/// For versions `< 770`, delegates directly to [`decode_slot_with_budget`].
pub fn decode_untrusted_slot_with_budget(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
    budget: &mut NbtBudget,
) -> Result<Option<ItemStack>, ProtocolError> {
    if version.protocol < 770 {
        return decode_slot_with_budget(reader, version, budget);
    }
    decode_1_20_5_slot_inner(reader, version, true, 0, budget)
}

// ===========================================================================
// 1.9 – 1.12.2 Legacy Slot & NBT Translation
// ===========================================================================

fn encode_slot_1_9_to_1_12(
    writer: &mut PacketWriter,
    item: &ItemStack,
    version: ProtocolVersion,
) {
    let mut wire_id = item.item_id;
    let mut wire_damage = item.damage;
    let mut modified_nbt: Option<Vec<u8>> = None;

    if item.item_id == 355 {
        if version.protocol < 335 {
            // Colored beds did not exist until 1.12 (335); non-zero damage renders missing texture.
            wire_damage = 0;
        } else if item.damage == 0 {
            // Canonical 1.8.9 bed (355:0) is red; in 1.12–1.12.2 damage 0 is white and 14 is red.
            wire_damage = 14;
        }
    } else if item.item_id == 373 {
        if (item.damage & 0x4000) != 0 {
            wire_id = 438; // splash_potion
        }
        wire_damage = 0;
        let mut entries = item
            .nbt_bytes
            .as_deref()
            .and_then(parse_named_root_compound)
            .unwrap_or_default();
        if !entries.iter().any(|(k, _)| k == "Potion") {
            let pot_name = generated::potion_legacy_damage_to_name(item.damage).unwrap_or("water");
            entries.push((
                "Potion".to_string(),
                NbtValue::String(format!("minecraft:{pot_name}")),
            ));
        }
        modified_nbt = Some(NbtValue::encode_named_compound("", &entries));
    } else if item.item_id == 383 && item.damage > 0 {
        wire_damage = 0;
        let mut entries = item
            .nbt_bytes
            .as_deref()
            .and_then(parse_named_root_compound)
            .unwrap_or_default();
        if !entries.iter().any(|(k, _)| k == "EntityTag") {
            if let Some(ent_id) = spawn_egg_entity_id_1_9_to_1_12(item.damage, version.protocol) {
                entries.push((
                    "EntityTag".to_string(),
                    NbtValue::Compound(vec![(
                        "id".to_string(),
                        NbtValue::String(ent_id.to_string()),
                    )]),
                ));
            }
        }
        if !entries.is_empty() {
            modified_nbt = Some(NbtValue::encode_named_compound("", &entries));
        }
    }

    writer.write_i16(wire_id);
    writer.write_i8(item.count);
    writer.write_i16(wire_damage);
    let nbt_slice = modified_nbt.as_deref().or(item.nbt_bytes.as_deref());
    write_legacy_nbt_for_slot(writer, nbt_slice, false);
}

fn reverse_slot_1_9_to_1_12(item: &mut ItemStack, version: ProtocolVersion) {
    if item.item_id == 355 && item.damage == 14 && (335..=340).contains(&version.protocol) {
        // Canonical 1.8.9 red bed is (355, 0); 1.12–1.12.2 sends red bed as (355, 14).
        item.damage = 0;
    }
    let is_splash = item.item_id == 438;
    if is_splash {
        item.item_id = 373;
    }
    if item.item_id == 373 {
        if let Some(entries) = item.nbt_bytes.as_deref().and_then(parse_named_root_compound) {
            let mut rest = Vec::with_capacity(entries.len());
            let mut matched_potion = false;
            for (k, v) in entries {
                if k == "Potion" {
                    if let NbtValue::String(ref pname) = v {
                        if let Some(base_dmg) = generated::potion_name_to_legacy_damage(pname) {
                            item.damage = apply_splash_bit(base_dmg, is_splash);
                            matched_potion = true;
                            continue;
                        }
                    }
                    rest.push((k, v));
                } else {
                    rest.push((k, v));
                }
            }
            if !matched_potion && is_splash {
                item.damage |= 0x4000;
            }
            item.nbt_bytes = if rest.is_empty() {
                None
            } else {
                Some(NbtValue::encode_named_compound("", &rest))
            };
        } else if is_splash {
            item.damage |= 0x4000;
        }
    } else if item.item_id == 383 {
        if let Some(entries) = item.nbt_bytes.as_deref().and_then(parse_named_root_compound) {
            let mut rest = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                if k == "EntityTag" {
                    if let NbtValue::Compound(ent_fields) = v {
                        let mut ent_rest = Vec::with_capacity(ent_fields.len());
                        let mut matched_id = false;
                        for (ek, ev) in ent_fields {
                            if ek == "id" {
                                if let NbtValue::String(ref eid) = ev {
                                    if let Some(mob_id) = spawn_egg_entity_id_to_legacy(eid) {
                                        item.damage = mob_id;
                                        matched_id = true;
                                        continue;
                                    }
                                }
                            }
                            ent_rest.push((ek, ev));
                        }
                        if !matched_id || !ent_rest.is_empty() {
                            rest.push(("EntityTag".to_string(), NbtValue::Compound(ent_rest)));
                        }
                    } else {
                        rest.push((k, v));
                    }
                } else {
                    rest.push((k, v));
                }
            }
            item.nbt_bytes = if rest.is_empty() {
                None
            } else {
                Some(NbtValue::encode_named_compound("", &rest))
            };
        }
    }
}

fn spawn_egg_entity_id_1_9_to_1_12(mob_id: i16, protocol: i32) -> Option<&'static str> {
    if protocol >= 315 {
        // 1.11 - 1.12.2 namespaced snake_case IDs
        match mob_id {
            50 => Some("minecraft:creeper"),
            51 => Some("minecraft:skeleton"),
            52 => Some("minecraft:spider"),
            54 => Some("minecraft:zombie"),
            55 => Some("minecraft:slime"),
            56 => Some("minecraft:ghast"),
            57 => Some("minecraft:zombie_pigman"),
            58 => Some("minecraft:enderman"),
            59 => Some("minecraft:cave_spider"),
            60 => Some("minecraft:silverfish"),
            61 => Some("minecraft:blaze"),
            62 => Some("minecraft:magma_cube"),
            65 => Some("minecraft:bat"),
            66 => Some("minecraft:witch"),
            67 => Some("minecraft:endermite"),
            68 => Some("minecraft:guardian"),
            90 => Some("minecraft:pig"),
            91 => Some("minecraft:sheep"),
            92 => Some("minecraft:cow"),
            93 => Some("minecraft:chicken"),
            94 => Some("minecraft:squid"),
            95 => Some("minecraft:wolf"),
            96 => Some("minecraft:mooshroom"),
            97 => Some("minecraft:snowman"),
            98 => Some("minecraft:ocelot"),
            // Iron Golem had no spawn egg colors in 1.9–1.12.2; map to spotted white/gray Ghast egg.
            99 => Some("minecraft:ghast"),
            100 => Some("minecraft:horse"),
            101 => Some("minecraft:rabbit"),
            120 => Some("minecraft:villager"),
            _ => None,
        }
    } else {
        // 1.9 - 1.10.2 PascalCase IDs
        match mob_id {
            50 => Some("Creeper"),
            51 => Some("Skeleton"),
            52 => Some("Spider"),
            54 => Some("Zombie"),
            55 => Some("Slime"),
            56 => Some("Ghast"),
            57 => Some("PigZombie"),
            58 => Some("Enderman"),
            59 => Some("CaveSpider"),
            60 => Some("Silverfish"),
            61 => Some("Blaze"),
            62 => Some("LavaSlime"),
            65 => Some("Bat"),
            66 => Some("Witch"),
            67 => Some("Endermite"),
            68 => Some("Guardian"),
            90 => Some("Pig"),
            91 => Some("Sheep"),
            92 => Some("Cow"),
            93 => Some("Chicken"),
            94 => Some("Squid"),
            95 => Some("Wolf"),
            96 => Some("MushroomCow"),
            97 => Some("SnowMan"),
            98 => Some("Ozelot"),
            // Iron Golem had no spawn egg colors in 1.9–1.12.2; map to spotted white/gray Ghast egg.
            99 => Some("Ghast"),
            100 => Some("EntityHorse"),
            101 => Some("Rabbit"),
            120 => Some("Villager"),
            _ => None,
        }
    }
}

fn spawn_egg_entity_id_to_legacy(ent_id: &str) -> Option<i16> {
    let clean = ent_id.strip_prefix("minecraft:").unwrap_or(ent_id);
    match clean {
        "creeper" | "Creeper" => Some(50),
        "skeleton" | "Skeleton" => Some(51),
        "spider" | "Spider" => Some(52),
        "zombie" | "Zombie" => Some(54),
        "slime" | "Slime" => Some(55),
        "ghast" | "Ghast" => Some(56),
        "zombie_pigman" | "PigZombie" => Some(57),
        "enderman" | "Enderman" => Some(58),
        "cave_spider" | "CaveSpider" => Some(59),
        "silverfish" | "Silverfish" => Some(60),
        "blaze" | "Blaze" => Some(61),
        "magma_cube" | "LavaSlime" => Some(62),
        "bat" | "Bat" => Some(65),
        "witch" | "Witch" => Some(66),
        "endermite" | "Endermite" => Some(67),
        "guardian" | "Guardian" => Some(68),
        "pig" | "Pig" => Some(90),
        "sheep" | "Sheep" => Some(91),
        "cow" | "Cow" => Some(92),
        "chicken" | "Chicken" => Some(93),
        "squid" | "Squid" => Some(94),
        "wolf" | "Wolf" => Some(95),
        "mooshroom" | "MushroomCow" => Some(96),
        "snowman" | "SnowMan" => Some(97),
        "ocelot" | "Ozelot" => Some(98),
        "villager_golem" | "VillagerGolem" | "iron_golem" => Some(99),
        "horse" | "EntityHorse" => Some(100),
        "rabbit" | "Rabbit" => Some(101),
        "villager" | "Villager" => Some(120),
        _ => None,
    }
}

// ===========================================================================
// 1.13 – 1.20.4 Legacy NBT Translation
// ===========================================================================

fn translate_nbt_1_13_to_1_20_4(item: &ItemStack, version: ProtocolVersion) -> Option<Vec<u8>> {
    let orig_entries = item
        .nbt_bytes
        .as_deref()
        .and_then(parse_named_root_compound);

    let needs_damage = item.damage > 0 && is_damageable_legacy_item(item.item_id);
    let needs_potion = item.item_id == 373;
    let needs_map = item.item_id == 358 && item.damage >= 0;

    if orig_entries.is_none() && !needs_damage && !needs_potion && !needs_map {
        return None;
    }

    let mut out: Vec<(String, NbtValue)> = Vec::new();
    let mut has_damage = false;
    let mut has_potion = false;
    let mut has_map = false;

    if let Some(entries) = orig_entries {
        for (k, v) in entries {
            match (k.as_str(), v) {
                ("ench", NbtValue::List(list)) => {
                    let converted = convert_legacy_ench_list_to_modern(list);
                    out.push(("Enchantments".to_string(), NbtValue::List(converted)));
                }
                ("StoredEnchantments", NbtValue::List(list)) => {
                    let converted = convert_legacy_ench_list_to_modern(list);
                    out.push(("StoredEnchantments".to_string(), NbtValue::List(converted)));
                }
                ("Damage", val) => {
                    has_damage = true;
                    out.push(("Damage".to_string(), val));
                }
                ("Potion", val) => {
                    has_potion = true;
                    out.push(("Potion".to_string(), val));
                }
                ("map", val) => {
                    has_map = true;
                    out.push(("map".to_string(), val));
                }
                ("CustomPotionEffects", NbtValue::List(list)) if version.protocol >= 764 => {
                    let converted = list
                        .iter()
                        .filter_map(parse_potion_effect_nbt)
                        .filter_map(|eff| {
                            let name = mob_effect_legacy_to_name(eff.legacy_id)?;
                            Some(NbtValue::Compound(vec![
                                ("id".to_string(), NbtValue::String(format!("minecraft:{name}"))),
                                (
                                    "amplifier".to_string(),
                                    NbtValue::Byte(eff.amplifier.clamp(0, i8::MAX as i32) as i8),
                                ),
                                ("duration".to_string(), NbtValue::Int(eff.duration)),
                                ("ambient".to_string(), NbtValue::Byte(i8::from(eff.ambient))),
                                (
                                    "show_particles".to_string(),
                                    NbtValue::Byte(i8::from(eff.show_particles)),
                                ),
                                (
                                    "show_icon".to_string(),
                                    NbtValue::Byte(i8::from(eff.show_icon)),
                                ),
                            ]))
                        })
                        .collect();
                    out.push(("custom_potion_effects".to_string(), NbtValue::List(converted)));
                }
                ("display", NbtValue::Compound(disp)) => {
                    let mut new_disp = Vec::with_capacity(disp.len());
                    for (dk, dv) in disp {
                        match (dk.as_str(), dv) {
                            ("Name", NbtValue::String(name)) => {
                                let json = legacy_item_display_to_json(&name, version);
                                new_disp.push(("Name".to_string(), NbtValue::String(json)));
                            }
                            ("Lore", NbtValue::List(lines)) if version.protocol >= 477 => {
                                let new_lines = lines
                                    .into_iter()
                                    .map(|entry| match entry {
                                        NbtValue::String(line) => NbtValue::String(
                                            legacy_item_display_to_json(&line, version),
                                        ),
                                        other => other,
                                    })
                                    .collect();
                                new_disp.push(("Lore".to_string(), NbtValue::List(new_lines)));
                            }
                            (other_k, other_v) => new_disp.push((other_k.to_string(), other_v)),
                        }
                    }
                    out.push(("display".to_string(), NbtValue::Compound(new_disp)));
                }
                ("SkullOwner", NbtValue::Compound(fields)) if version.protocol >= 735 => {
                    let mut new_fields = Vec::with_capacity(fields.len());
                    for (sk, sv) in fields {
                        if sk == "Id" {
                            if let NbtValue::String(ref s) = sv {
                                if let Some(ints) =
                                    crate::multiversion::chunk_translator::parse_uuid_to_int_array(s)
                                {
                                    new_fields.push(("Id".to_string(), NbtValue::IntArray(ints)));
                                    continue;
                                }
                            }
                        }
                        new_fields.push((sk, sv));
                    }
                    out.push(("SkullOwner".to_string(), NbtValue::Compound(new_fields)));
                }
                ("BlockEntityTag", NbtValue::Compound(be)) if item.item_id == 425 => {
                    let mut new_be = Vec::with_capacity(be.len());
                    for (bk, bv) in be {
                        match (bk.as_str(), bv) {
                            ("Base", NbtValue::Int(c)) => {
                                new_be.push(("Base".to_string(), NbtValue::Int(15 - c.clamp(0, 15))));
                            }
                            ("Base", NbtValue::Short(c)) => {
                                new_be.push((
                                    "Base".to_string(),
                                    NbtValue::Int(15 - i32::from(c).clamp(0, 15)),
                                ));
                            }
                            ("Base", NbtValue::Byte(c)) => {
                                new_be.push((
                                    "Base".to_string(),
                                    NbtValue::Int(15 - i32::from(c).clamp(0, 15)),
                                ));
                            }
                            ("Patterns", NbtValue::List(patterns)) => {
                                let converted = patterns
                                    .into_iter()
                                    .map(|entry| match entry {
                                        NbtValue::Compound(pfields) => {
                                            let mapped = pfields
                                                .into_iter()
                                                .map(|(pk, pv)| match (pk.as_str(), pv) {
                                                    ("Color", NbtValue::Int(c)) => (
                                                        "Color".to_string(),
                                                        NbtValue::Int(15 - c.clamp(0, 15)),
                                                    ),
                                                    ("Color", NbtValue::Byte(c)) => (
                                                        "Color".to_string(),
                                                        NbtValue::Int(15 - (c as i32).clamp(0, 15)),
                                                    ),
                                                    ("Color", NbtValue::Short(c)) => (
                                                        "Color".to_string(),
                                                        NbtValue::Int(15 - (c as i32).clamp(0, 15)),
                                                    ),
                                                    (other_k, other_v) => (other_k.to_string(), other_v),
                                                })
                                                .collect();
                                            NbtValue::Compound(mapped)
                                        }
                                        other => other,
                                    })
                                    .collect();
                                new_be.push(("Patterns".to_string(), NbtValue::List(converted)));
                            }
                            (other_k, other_v) => new_be.push((other_k.to_string(), other_v)),
                        }
                    }
                    out.push(("BlockEntityTag".to_string(), NbtValue::Compound(new_be)));
                }
                (other_k, other_v) => out.push((other_k.to_string(), other_v)),
            }
        }
    }

    if needs_damage && !has_damage {
        out.push(("Damage".to_string(), NbtValue::Int(item.damage as i32)));
    }
    if needs_potion && !has_potion {
        if let Some(pname) = generated::potion_legacy_damage_to_name(item.damage) {
            out.push((
                "Potion".to_string(),
                NbtValue::String(format!("minecraft:{pname}")),
            ));
        }
    }
    if needs_map && !has_map {
        out.push(("map".to_string(), NbtValue::Int(item.damage as i32)));
    }

    if out.is_empty() {
        None
    } else {
        Some(NbtValue::encode_named_compound("", &out))
    }
}

fn reverse_nbt_1_13_to_1_20_4(
    item_id: i16,
    count: i8,
    mut damage: i16,
    nbt_bytes: Option<Vec<u8>>,
    version: ProtocolVersion,
) -> ItemStack {
    let Some(raw) = nbt_bytes else {
        return ItemStack {
            item_id,
            count,
            damage,
            nbt_bytes: None,
        };
    };
    let Some(entries) = parse_named_root_compound(&raw) else {
        return ItemStack {
            item_id,
            count,
            damage,
            nbt_bytes: Some(raw),
        };
    };

    let is_splash = item_id == 373 && (damage & 0x4000) != 0;
    let mut out: Vec<(String, NbtValue)> = Vec::with_capacity(entries.len());

    for (k, v) in entries {
        match (k.as_str(), v) {
            ("Damage", NbtValue::Int(d)) if is_damageable_legacy_item(item_id) => {
                damage = d.clamp(0, i16::MAX as i32) as i16;
            }
            ("map", NbtValue::Int(m)) if item_id == 358 => {
                damage = m.clamp(0, i16::MAX as i32) as i16;
            }
            ("Potion", NbtValue::String(pname)) if item_id == 373 => {
                if let Some(base) = generated::potion_name_to_legacy_damage(&pname) {
                    damage = apply_splash_bit(base, is_splash);
                } else {
                    out.push(("Potion".to_string(), NbtValue::String(pname)));
                }
            }
            ("custom_potion_effects", NbtValue::List(list)) => {
                let converted = list
                    .iter()
                    .filter_map(parse_potion_effect_nbt)
                    .map(potion_effect_to_legacy_nbt)
                    .collect();
                out.push(("CustomPotionEffects".to_string(), NbtValue::List(converted)));
            }
            ("Enchantments", NbtValue::List(list)) => {
                let converted = convert_modern_ench_list_to_legacy(list);
                out.push(("ench".to_string(), NbtValue::List(converted)));
            }
            ("StoredEnchantments", NbtValue::List(list)) => {
                let converted = convert_modern_ench_list_to_legacy(list);
                out.push(("StoredEnchantments".to_string(), NbtValue::List(converted)));
            }
            ("display", NbtValue::Compound(disp)) => {
                let mut new_disp = Vec::with_capacity(disp.len());
                for (dk, dv) in disp {
                    match (dk.as_str(), dv) {
                        ("Name", NbtValue::String(s)) => {
                            new_disp.push(("Name".to_string(), NbtValue::String(json_to_legacy_text(&s))));
                        }
                        ("Lore", NbtValue::List(lines)) if version.protocol >= 477 => {
                            let new_lines = lines
                                .into_iter()
                                .map(|entry| match entry {
                                    NbtValue::String(s) => NbtValue::String(json_to_legacy_text(&s)),
                                    other => other,
                                })
                                .collect();
                            new_disp.push(("Lore".to_string(), NbtValue::List(new_lines)));
                        }
                        (other_k, other_v) => new_disp.push((other_k.to_string(), other_v)),
                    }
                }
                out.push(("display".to_string(), NbtValue::Compound(new_disp)));
            }
            ("SkullOwner", NbtValue::Compound(skull)) => {
                let mut new_skull = Vec::with_capacity(skull.len());
                for (sk, sv) in skull {
                    match (sk.as_str(), sv) {
                        ("Id", NbtValue::IntArray(ints)) if ints.len() == 4 => {
                            let mut bytes = [0u8; 16];
                            for (i, &w) in ints.iter().enumerate() {
                                bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
                            }
                            let dashed = Uuid::from_bytes(bytes).hyphenated().to_string();
                            new_skull.push(("Id".to_string(), NbtValue::String(dashed)));
                        }
                        (other_k, other_v) => new_skull.push((other_k.to_string(), other_v)),
                    }
                }
                out.push(("SkullOwner".to_string(), NbtValue::Compound(new_skull)));
            }
            ("BlockEntityTag", NbtValue::Compound(be)) if item_id == 425 => {
                let mut new_be = Vec::with_capacity(be.len());
                for (bk, bv) in be {
                    match (bk.as_str(), bv) {
                        ("Base", NbtValue::Int(b)) => {
                            new_be.push((
                                "Base".to_string(),
                                NbtValue::Int(15i32.saturating_sub(b.clamp(0, 15))),
                            ));
                        }
                        ("Base", NbtValue::Short(b)) => {
                            new_be.push((
                                "Base".to_string(),
                                NbtValue::Int(15i32.saturating_sub((b as i32).clamp(0, 15))),
                            ));
                        }
                        ("Base", NbtValue::Byte(b)) => {
                            new_be.push((
                                "Base".to_string(),
                                NbtValue::Int(15i32.saturating_sub((b as i32).clamp(0, 15))),
                            ));
                        }
                        ("Patterns", NbtValue::List(list)) => {
                            let mut new_pats = Vec::with_capacity(list.len());
                            for entry in list {
                                if let NbtValue::Compound(pfields) = entry {
                                    let mut np = Vec::with_capacity(pfields.len());
                                    for (pk, pv) in pfields {
                                        match (pk.as_str(), pv) {
                                            ("Color", NbtValue::Int(c)) => {
                                                np.push((
                                                    "Color".to_string(),
                                                    NbtValue::Int(15i32.saturating_sub(c.clamp(0, 15))),
                                                ));
                                            }
                                            ("Color", NbtValue::Short(c)) => {
                                                np.push((
                                                    "Color".to_string(),
                                                    NbtValue::Int(
                                                        15i32.saturating_sub((c as i32).clamp(0, 15)),
                                                    ),
                                                ));
                                            }
                                            ("Color", NbtValue::Byte(c)) => {
                                                np.push((
                                                    "Color".to_string(),
                                                    NbtValue::Int(
                                                        15i32.saturating_sub((c as i32).clamp(0, 15)),
                                                    ),
                                                ));
                                            }
                                            ("Pattern", NbtValue::String(s)) => {
                                                np.push((
                                                    "Pattern".to_string(),
                                                    NbtValue::String(
                                                        banner_pattern_modern_to_code(&s).to_string(),
                                                    ),
                                                ));
                                            }
                                            (ok, ov) => np.push((ok.to_string(), ov)),
                                        }
                                    }
                                    new_pats.push(NbtValue::Compound(np));
                                }
                            }
                            new_be.push(("Patterns".to_string(), NbtValue::List(new_pats)));
                        }
                        (other_k, other_v) => new_be.push((other_k.to_string(), other_v)),
                    }
                }
                out.push(("BlockEntityTag".to_string(), NbtValue::Compound(new_be)));
            }
            (other_k, other_v) => out.push((other_k.to_string(), other_v)),
        }
    }

    let nbt_bytes = if out.is_empty() {
        None
    } else {
        Some(NbtValue::encode_named_compound("", &out))
    };
    ItemStack {
        item_id,
        count,
        damage,
        nbt_bytes,
    }
}

fn convert_legacy_ench_list_to_modern(list: Vec<NbtValue>) -> Vec<NbtValue> {
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        if let NbtValue::Compound(fields) = entry {
            let mut id_str: Option<String> = None;
            let mut lvl: i16 = 1;
            for (fk, fv) in fields {
                match (fk.as_str(), fv) {
                    ("id", NbtValue::Short(id)) => {
                        if let Some(name) = generated::enchantment_legacy_to_name(id) {
                            id_str = Some(format!("minecraft:{name}"));
                        }
                    }
                    ("id", NbtValue::Int(id)) => {
                        if let Some(name) = generated::enchantment_legacy_to_name(id as i16) {
                            id_str = Some(format!("minecraft:{name}"));
                        }
                    }
                    ("id", NbtValue::String(s)) => id_str = Some(s),
                    ("lvl", NbtValue::Short(l)) => lvl = l,
                    ("lvl", NbtValue::Int(l)) => lvl = l.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    ("lvl", NbtValue::Byte(l)) => lvl = l as i16,
                    _ => {}
                }
            }
            if let Some(id) = id_str {
                out.push(NbtValue::Compound(vec![
                    ("id".to_string(), NbtValue::String(id)),
                    ("lvl".to_string(), NbtValue::Short(lvl)),
                ]));
            }
        }
    }
    out
}

fn convert_modern_ench_list_to_legacy(list: Vec<NbtValue>) -> Vec<NbtValue> {
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        if let NbtValue::Compound(fields) = entry {
            let mut id_num: Option<i16> = None;
            let mut lvl: i16 = 1;
            for (fk, fv) in fields {
                match (fk.as_str(), fv) {
                    ("id", NbtValue::String(s)) => {
                        id_num = generated::enchantment_name_to_legacy(&s);
                    }
                    ("id", NbtValue::Short(id)) => id_num = Some(id),
                    ("id", NbtValue::Int(id)) => id_num = Some(id as i16),
                    ("lvl", NbtValue::Short(l)) => lvl = l,
                    ("lvl", NbtValue::Int(l)) => lvl = l.clamp(i16::MIN as i32, i16::MAX as i32) as i16,
                    ("lvl", NbtValue::Byte(l)) => lvl = l as i16,
                    _ => {}
                }
            }
            if let Some(id) = id_num {
                out.push(NbtValue::Compound(vec![
                    ("id".to_string(), NbtValue::Short(id)),
                    ("lvl".to_string(), NbtValue::Short(lvl)),
                ]));
            }
        }
    }
    out
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ParsedPotionEffect {
    legacy_id: u8,
    amplifier: i32,
    duration: i32,
    ambient: bool,
    show_particles: bool,
    show_icon: bool,
}

const fn mob_effect_legacy_to_name(legacy_id: u8) -> Option<&'static str> {
    match legacy_id {
        1 => Some("speed"),
        2 => Some("slowness"),
        3 => Some("haste"),
        4 => Some("mining_fatigue"),
        5 => Some("strength"),
        6 => Some("instant_health"),
        7 => Some("instant_damage"),
        8 => Some("jump_boost"),
        9 => Some("nausea"),
        10 => Some("regeneration"),
        11 => Some("resistance"),
        12 => Some("fire_resistance"),
        13 => Some("water_breathing"),
        14 => Some("invisibility"),
        15 => Some("blindness"),
        16 => Some("night_vision"),
        17 => Some("hunger"),
        18 => Some("weakness"),
        19 => Some("poison"),
        20 => Some("wither"),
        21 => Some("health_boost"),
        22 => Some("absorption"),
        23 => Some("saturation"),
        _ => None,
    }
}

fn mob_effect_name_to_legacy(name: &str) -> Option<u8> {
    let clean = name.strip_prefix("minecraft:").unwrap_or(name);
    match clean {
        "speed" => Some(1),
        "slowness" => Some(2),
        "haste" => Some(3),
        "mining_fatigue" => Some(4),
        "strength" => Some(5),
        "instant_health" => Some(6),
        "instant_damage" => Some(7),
        "jump_boost" => Some(8),
        "nausea" => Some(9),
        "regeneration" => Some(10),
        "resistance" => Some(11),
        "fire_resistance" => Some(12),
        "water_breathing" => Some(13),
        "invisibility" => Some(14),
        "blindness" => Some(15),
        "night_vision" => Some(16),
        "hunger" => Some(17),
        "weakness" => Some(18),
        "poison" => Some(19),
        "wither" => Some(20),
        "health_boost" => Some(21),
        "absorption" => Some(22),
        "saturation" => Some(23),
        _ => None,
    }
}

fn mob_effect_wire_to_legacy(protocol: i32, wire_id: i32) -> Option<u8> {
    (1..=23u8).find(|&leg| generated::mob_effect_to_wire(protocol, leg) == wire_id)
}

fn parse_potion_effect_nbt(val: &NbtValue) -> Option<ParsedPotionEffect> {
    let NbtValue::Compound(fields) = val else {
        return None;
    };
    let mut legacy_id: Option<u8> = None;
    let mut amplifier: i32 = 0;
    let mut duration: i32 = 0;
    let mut ambient = false;
    let mut show_particles = true;
    let mut show_icon = true;

    for (fk, fv) in fields {
        match (fk.as_str(), fv) {
            ("Id" | "id", NbtValue::Byte(b)) if *b > 0 => legacy_id = Some(*b as u8),
            ("Id" | "id", NbtValue::Short(s)) if (1..=255).contains(s) => {
                legacy_id = Some(*s as u8);
            }
            ("Id" | "id", NbtValue::Int(i)) if (1..=255).contains(i) => {
                legacy_id = Some(*i as u8);
            }
            ("Id" | "id", NbtValue::String(s)) => legacy_id = mob_effect_name_to_legacy(s),
            ("Amplifier" | "amplifier", NbtValue::Byte(v)) => amplifier = i32::from(*v),
            ("Amplifier" | "amplifier", NbtValue::Short(v)) => amplifier = i32::from(*v),
            ("Amplifier" | "amplifier", NbtValue::Int(v)) => amplifier = *v,
            ("Duration" | "duration", NbtValue::Int(v)) => duration = *v,
            ("Duration" | "duration", NbtValue::Short(v)) => duration = i32::from(*v),
            ("Duration" | "duration", NbtValue::Byte(v)) => duration = i32::from(*v),
            ("Ambient" | "ambient", NbtValue::Byte(v)) => ambient = *v != 0,
            ("Ambient" | "ambient", NbtValue::Int(v)) => ambient = *v != 0,
            ("ShowParticles" | "show_particles", NbtValue::Byte(v)) => show_particles = *v != 0,
            ("ShowParticles" | "show_particles", NbtValue::Int(v)) => show_particles = *v != 0,
            ("ShowIcon" | "show_icon", NbtValue::Byte(v)) => show_icon = *v != 0,
            ("ShowIcon" | "show_icon", NbtValue::Int(v)) => show_icon = *v != 0,
            _ => {}
        }
    }

    Some(ParsedPotionEffect {
        legacy_id: legacy_id?,
        amplifier,
        duration,
        ambient,
        show_particles,
        show_icon,
    })
}

fn potion_effect_to_legacy_nbt(eff: ParsedPotionEffect) -> NbtValue {
    NbtValue::Compound(vec![
        ("Id".to_string(), NbtValue::Byte(eff.legacy_id as i8)),
        (
            "Amplifier".to_string(),
            NbtValue::Byte(eff.amplifier.clamp(0, i8::MAX as i32) as i8),
        ),
        ("Duration".to_string(), NbtValue::Int(eff.duration)),
        ("Ambient".to_string(), NbtValue::Byte(i8::from(eff.ambient))),
        (
            "ShowParticles".to_string(),
            NbtValue::Byte(i8::from(eff.show_particles)),
        ),
    ])
}

fn legacy_item_text_component(raw: &str) -> ChatComponent {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"') {
        if let Ok(mut comp) = ChatComponent::from_json_str(trimmed) {
            if comp.italic.is_none() {
                comp.italic = Some(false);
            }
            return comp;
        }
    }
    ChatComponent::from_legacy_item_str(raw, true)
}

fn legacy_item_display_to_json(raw: &str, version: ProtocolVersion) -> String {
    let comp = legacy_item_text_component(raw);
    comp.to_json_string_for_protocol(version.protocol)
}

fn json_to_legacy_text(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"') {
        if let Ok(comp) = ChatComponent::from_json_str(trimmed) {
            return chat_component_to_legacy_str(&comp);
        }
    }
    raw.to_string()
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
struct LegacyRenderStyle {
    color: Option<ChatColor>,
    obfuscated: bool,
    bold: bool,
    strikethrough: bool,
    underlined: bool,
    italic: bool,
}

impl LegacyRenderStyle {
    fn merge_child(self, comp: &ChatComponent) -> Self {
        let color = comp
            .color
            .or_else(|| comp.hex_color.as_deref().and_then(ChatColor::nearest_from_hex))
            .or(self.color);
        Self {
            color,
            obfuscated: comp.obfuscated.unwrap_or(self.obfuscated),
            bold: comp.bold.unwrap_or(self.bold),
            strikethrough: comp.strikethrough.unwrap_or(self.strikethrough),
            underlined: comp.underlined.unwrap_or(self.underlined),
            italic: comp.italic.unwrap_or(self.italic),
        }
    }

    fn transition_to(&mut self, target: Self, out: &mut String) {
        if *self == target {
            return;
        }
        // In Minecraft legacy formatting, color codes and `§r` clear all active formatting flags.
        let clears_flag = (self.obfuscated && !target.obfuscated)
            || (self.bold && !target.bold)
            || (self.strikethrough && !target.strikethrough)
            || (self.underlined && !target.underlined)
            || (self.italic && !target.italic);
        if self.color != target.color || clears_flag {
            if let Some(c) = target.color {
                out.push('§');
                out.push(c.code_char());
            } else {
                out.push_str("§r");
            }
            *self = Self {
                color: target.color,
                ..Default::default()
            };
        }
        if target.obfuscated && !self.obfuscated {
            out.push_str("§k");
            self.obfuscated = true;
        }
        if target.bold && !self.bold {
            out.push_str("§l");
            self.bold = true;
        }
        if target.strikethrough && !self.strikethrough {
            out.push_str("§m");
            self.strikethrough = true;
        }
        if target.underlined && !self.underlined {
            out.push_str("§n");
            self.underlined = true;
        }
        if target.italic && !self.italic {
            out.push_str("§o");
            self.italic = true;
        }
    }
}

pub(crate) fn chat_component_to_legacy_str(comp: &ChatComponent) -> String {
    let mut out = String::new();
    let mut active = LegacyRenderStyle::default();
    append_legacy_component(comp, LegacyRenderStyle::default(), &mut active, &mut out);
    out
}

fn append_legacy_component(
    comp: &ChatComponent,
    parent: LegacyRenderStyle,
    active: &mut LegacyRenderStyle,
    out: &mut String,
) {
    let effective = parent.merge_child(comp);
    let text = comp.text.as_deref().or(comp.translate.as_deref()).unwrap_or("");
    if !text.is_empty() {
        active.transition_to(effective, out);
        out.push_str(text);
    }
    for child in &comp.extra {
        append_legacy_component(child, effective, active, out);
    }
}

fn apply_splash_bit(base_damage: i16, is_splash: bool) -> i16 {
    if !is_splash {
        return base_damage;
    }
    let stripped = base_damage & !0x2000;
    stripped | 0x4000
}

// ===========================================================================
// 1.20.5 – 26.3+ Structured Data Components (Encoding)
// ===========================================================================

fn push_unique_component(comps: &mut Vec<(i32, Vec<u8>)>, id: i32, payload: Vec<u8>) {
    if let Some(existing) = comps.iter_mut().find(|(cid, _)| *cid == id) {
        existing.1 = payload;
    } else {
        comps.push((id, payload));
    }
}

const MAX_LORE_LINES: usize = 256;
const MAX_DECODED_COMPONENT_ENTRIES: usize = 64;
const MAX_PROFILE_PROPERTIES: usize = 16;
const MAX_PROFILE_PROP_NAME_LEN: usize = 64;
const MAX_PROFILE_PROP_VALUE_LEN: usize = 32_767;
const MAX_PROFILE_PROP_SIG_LEN: usize = 1_024;

/// Returns `true` if `name` is accepted by Minecraft `1.20.5+` `ResolvableProfile` /
/// `ExtraCodecs.PLAYER_NAME` (`1..=16` printable ASCII bytes without spaces: `33..=126`).
pub(crate) fn is_valid_player_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 16 && name.bytes().all(|b| (33..=126).contains(&b))
}

/// Maps a modern `minecraft:banner_pattern` asset/registry ID back to its 1.8.9 short code.
pub(crate) fn banner_pattern_modern_to_code(name: &str) -> &'static str {
    let clean = name.strip_prefix("minecraft:").unwrap_or(name);
    match clean {
        "b" | "base" => "b",
        "bl" | "square_bottom_left" => "bl",
        "br" | "square_bottom_right" => "br",
        "tl" | "square_top_left" => "tl",
        "tr" | "square_top_right" => "tr",
        "bs" | "stripe_bottom" => "bs",
        "ts" | "stripe_top" => "ts",
        "ls" | "stripe_left" => "ls",
        "rs" | "stripe_right" => "rs",
        "cs" | "stripe_center" => "cs",
        "ms" | "stripe_middle" => "ms",
        "drs" | "stripe_downright" => "drs",
        "dls" | "stripe_downleft" => "dls",
        "ss" | "small_stripes" => "ss",
        "cr" | "cross" => "cr",
        "sc" | "straight_cross" => "sc",
        "ld" | "diagonal_left" => "ld",
        "rud" | "diagonal_right" => "rud",
        "lud" | "diagonal_up_left" => "lud",
        "rd" | "diagonal_up_right" => "rd",
        "vh" | "half_vertical" => "vh",
        "vhr" | "half_vertical_right" => "vhr",
        "hh" | "half_horizontal" => "hh",
        "hhb" | "half_horizontal_bottom" => "hhb",
        "bt" | "triangle_bottom" => "bt",
        "tt" | "triangle_top" => "tt",
        "bts" | "triangles_bottom" => "bts",
        "tts" | "triangles_top" => "tts",
        "mc" | "circle" => "mc",
        "mr" | "rhombus" => "mr",
        "bo" | "border" => "bo",
        "cbo" | "curly_border" => "cbo",
        "bri" | "bricks" => "bri",
        "gra" | "gradient" => "gra",
        "gru" | "gradient_up" => "gru",
        "cre" | "creeper" => "cre",
        "sku" | "skull" => "sku",
        "flo" | "flower" => "flo",
        "moj" | "mojang" => "moj",
        _ => "b",
    }
}

fn legacy_attribute_name_to_modern_short(raw: &str) -> String {
    let stripped = raw.strip_prefix("minecraft:").unwrap_or(raw);
    match stripped {
        "generic.maxHealth" => return "max_health".to_string(),
        "generic.followRange" => return "follow_range".to_string(),
        "generic.knockbackResistance" => return "knockback_resistance".to_string(),
        "generic.movementSpeed" => return "movement_speed".to_string(),
        "generic.attackDamage" => return "attack_damage".to_string(),
        "generic.attackSpeed" => return "attack_speed".to_string(),
        "generic.attackKnockback" => return "attack_knockback".to_string(),
        "generic.armor" => return "armor".to_string(),
        "generic.armorToughness" => return "armor_toughness".to_string(),
        "generic.luck" => return "luck".to_string(),
        "generic.flyingSpeed" => return "flying_speed".to_string(),
        "horse.jumpStrength" | "horse.jump_strength" => return "jump_strength".to_string(),
        "zombie.spawnReinforcements" => return "spawn_reinforcements".to_string(),
        _ => {}
    }
    let short = stripped
        .strip_prefix("generic.")
        .or_else(|| stripped.strip_prefix("player."))
        .or_else(|| stripped.strip_prefix("zombie."))
        .or_else(|| stripped.strip_prefix("horse."))
        .unwrap_or(stripped);
    let mut snake = String::with_capacity(short.len() + 4);
    for (idx, ch) in short.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if idx > 0 {
                snake.push('_');
            }
            snake.push(ch.to_ascii_lowercase());
        } else {
            snake.push(ch);
        }
    }
    snake
}

fn equipment_slot_group_id(slot: Option<&str>, proto: i32) -> i32 {
    match slot.unwrap_or("any").to_ascii_lowercase().as_str() {
        "any" | "" => 0,
        "mainhand" => 1,
        "offhand" => 2,
        "hand" => 3,
        "feet" => 4,
        "legs" => 5,
        "chest" => 6,
        "head" => 7,
        "armor" => 8,
        "body" => 9,
        "saddle" if proto >= 771 => 10,
        _ => 0,
    }
}

fn is_valid_modifier_resource_id(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if let Some((ns, path)) = s.split_once(':') {
        !ns.is_empty()
            && !path.is_empty()
            && ns
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
            && path.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'_' | b'-' | b'.' | b'/')
            })
    } else {
        s.bytes().all(|b| {
            b.is_ascii_lowercase()
                || b.is_ascii_digit()
                || matches!(b, b'_' | b'-' | b'.' | b'/')
        })
    }
}

fn encode_attribute_modifiers_component(
    list: Vec<NbtValue>,
    proto: i32,
    hide_flags: i32,
) -> Option<Vec<u8>> {
    struct TranslatedModifier {
        attr_id: i32,
        uuid: Uuid,
        name: String,
        amount: f64,
        operation: i32,
        slot_group: i32,
    }

    let was_genuinely_empty = list.is_empty();
    let mut translated: Vec<TranslatedModifier> = Vec::with_capacity(list.len());

    for (idx, entry) in list.into_iter().enumerate() {
        let NbtValue::Compound(fields) = entry else {
            continue;
        };
        let mut attr_name: Option<String> = None;
        let mut mod_name: Option<String> = None;
        let mut amount: Option<f64> = None;
        let mut operation: i32 = 0;
        let mut uuid_most: Option<i64> = None;
        let mut uuid_least: Option<i64> = None;
        let mut uuid_direct: Option<Uuid> = None;
        let mut slot: Option<String> = None;

        for (fk, fv) in fields {
            match (fk.as_str(), fv) {
                ("AttributeName" | "type", NbtValue::String(s)) => attr_name = Some(s),
                ("Name" | "id", NbtValue::String(s)) => mod_name = Some(s),
                ("Amount" | "amount", NbtValue::Double(v)) => amount = Some(v),
                ("Amount" | "amount", NbtValue::Float(v)) => amount = Some(f64::from(v)),
                ("Amount" | "amount", NbtValue::Int(v)) => amount = Some(f64::from(v)),
                ("Amount" | "amount", NbtValue::Long(v)) => amount = Some(v as f64),
                ("Amount" | "amount", NbtValue::Short(v)) => amount = Some(f64::from(v)),
                ("Amount" | "amount", NbtValue::Byte(v)) => amount = Some(f64::from(v)),
                ("Operation" | "operation", NbtValue::Int(op)) => operation = op,
                ("Operation" | "operation", NbtValue::Byte(op)) => operation = i32::from(op),
                ("Operation" | "operation", NbtValue::Short(op)) => operation = i32::from(op),
                ("Operation" | "operation", NbtValue::String(s)) => {
                    operation = match s.as_str() {
                        "add_value" => 0,
                        "add_multiplied_base" => 1,
                        "add_multiplied_total" => 2,
                        _ => 0,
                    };
                }
                ("UUIDMost", NbtValue::Long(v)) => uuid_most = Some(v),
                ("UUIDLeast", NbtValue::Long(v)) => uuid_least = Some(v),
                ("UUID", NbtValue::IntArray(ints)) if ints.len() == 4 => {
                    let mut bytes = [0u8; 16];
                    for (i, &word) in ints.iter().enumerate() {
                        bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
                    }
                    uuid_direct = Some(Uuid::from_bytes(bytes));
                }
                ("UUID", NbtValue::String(s)) => {
                    if let Ok(u) = Uuid::parse_str(s.trim()) {
                        uuid_direct = Some(u);
                    }
                }
                ("Slot" | "slot", NbtValue::String(s)) => slot = Some(s),
                _ => {}
            }
        }

        let Some(raw_attr) = attr_name else {
            continue;
        };
        let Some(amt) = amount else {
            continue;
        };
        if !amt.is_finite() {
            continue;
        }
        let short = legacy_attribute_name_to_modern_short(&raw_attr);
        let Some(attr_id) = generated::attribute_name_to_id(proto, &short) else {
            continue;
        };
        let uuid = uuid_direct.unwrap_or_else(|| match (uuid_most, uuid_least) {
            (Some(m), Some(l)) => Uuid::from_u64_pair(m as u64, l as u64),
            _ => Uuid::from_u64_pair(0x7275_7374_6d63_0000, idx as u64 + 1),
        });
        let name = mod_name.unwrap_or_else(|| format!("modifier_{idx}"));
        translated.push(TranslatedModifier {
            attr_id,
            uuid,
            name,
            amount: amt,
            operation: operation.clamp(0, 2),
            slot_group: equipment_slot_group_id(slot.as_deref(), proto),
        });
    }

    if !was_genuinely_empty && translated.is_empty() {
        return None;
    }

    let mut w = PacketWriter::new();
    w.write_varint(translated.len() as i32);
    for m in translated {
        w.write_varint(m.attr_id);
        if proto < 767 {
            w.write_uuid(&m.uuid);
            w.write_string(&m.name);
        } else {
            let id_str = if is_valid_modifier_resource_id(&m.name) {
                m.name
            } else {
                format!("a05777mc:modifier_{}", m.uuid.simple())
            };
            w.write_string(&id_str);
        }
        w.write_f64(m.amount);
        w.write_varint(m.operation);
        w.write_varint(m.slot_group);
        if proto >= 771 {
            w.write_varint(0); // DisplayType::Default
        }
    }
    if proto < 770 {
        w.write_bool((hide_flags & 0x02) == 0);
    }
    Some(w.into_inner())
}

fn encode_1_20_5_components(item: &ItemStack, version: ProtocolVersion) -> Vec<(i32, Vec<u8>)> {
    let proto = version.protocol;
    let mut comps: Vec<(i32, Vec<u8>)> = Vec::new();
    let mut emitted_damage = false;
    let mut emitted_map_id = false;

    if item.damage > 0 && is_damageable_legacy_item(item.item_id) {
        if let Some(id) = generated::data_component_name_to_id(proto, "damage") {
            let mut w = PacketWriter::new();
            w.write_varint(item.damage as i32);
            push_unique_component(&mut comps, id, w.into_inner());
            emitted_damage = true;
        }
    }

    let entries = item
        .nbt_bytes
        .as_deref()
        .and_then(parse_named_root_compound)
        .unwrap_or_default();

    // First pass: extract HideFlags, explicit empty AttributeModifiers, CustomPotionColor, Potion string, and CustomPotionEffects
    let mut hide_flags: i32 = 0;
    let mut has_explicit_empty_attribute_modifiers = false;
    let mut nbt_potion_name: Option<String> = None;
    let mut custom_potion_color: Option<i32> = None;
    let mut custom_potion_effects: Vec<ParsedPotionEffect> = Vec::new();
    for (k, v) in &entries {
        match (k.as_str(), v) {
            ("HideFlags", NbtValue::Int(f)) => hide_flags = *f,
            ("HideFlags", NbtValue::Byte(f)) => hide_flags = *f as i32,
            ("AttributeModifiers", NbtValue::List(list)) if list.is_empty() => {
                has_explicit_empty_attribute_modifiers = true;
            }
            ("Potion", NbtValue::String(s)) => nbt_potion_name = Some(s.clone()),
            ("CustomPotionColor", NbtValue::Int(c)) => custom_potion_color = Some(*c),
            ("CustomPotionEffects" | "custom_potion_effects", NbtValue::List(list)) => {
                for entry in list {
                    if let Some(eff) = parse_potion_effect_nbt(entry) {
                        custom_potion_effects.push(eff);
                    }
                }
            }
            _ => {}
        }
    }

    // Potion contents (for potion/splash_potion 373 or explicit Potion/CustomPotion* tags)
    if item.item_id == 373
        || nbt_potion_name.is_some()
        || custom_potion_color.is_some()
        || !custom_potion_effects.is_empty()
    {
        let potion_id = nbt_potion_name
            .as_deref()
            .and_then(|s| generated::potion_name_to_id(proto, s))
            .or_else(|| {
                if item.item_id == 373 {
                    generated::potion_legacy_damage_to_id(proto, item.damage)
                } else {
                    None
                }
            });
        if potion_id.is_some() || custom_potion_color.is_some() || !custom_potion_effects.is_empty()
        {
            if let Some(comp_id) = generated::data_component_name_to_id(proto, "potion_contents") {
                let mut w = PacketWriter::new();
                match potion_id {
                    Some(pid) => {
                        w.write_bool(true);
                        w.write_varint(pid);
                    }
                    None => w.write_bool(false),
                }
                match custom_potion_color {
                    Some(rgb) => {
                        w.write_bool(true);
                        w.write_i32(rgb);
                    }
                    None => w.write_bool(false),
                }
                w.write_varint(custom_potion_effects.len() as i32);
                for eff in &custom_potion_effects {
                    w.write_varint(generated::mob_effect_to_wire(proto, eff.legacy_id));
                    w.write_varint(eff.amplifier.max(0));
                    w.write_varint(eff.duration);
                    w.write_bool(eff.ambient);
                    w.write_bool(eff.show_particles);
                    w.write_bool(eff.show_icon);
                    w.write_bool(false); // no hidden_effect
                }
                if proto >= 768 {
                    w.write_bool(false); // optional custom_name (1.21.2+)
                }
                push_unique_component(&mut comps, comp_id, w.into_inner());
            }
        }
    }

    let mut custom_entries = Vec::new();
    let mut merged_enchants: Vec<(i32, i32)> = Vec::new();
    let mut merged_stored_enchants: Vec<(i32, i32)> = Vec::new();
    for (k, v) in entries {
        match (k.as_str(), v) {
            (
                "HideFlags"
                | "Potion"
                | "CustomPotionColor"
                | "CustomPotionEffects"
                | "custom_potion_effects",
                _,
            ) => {}
            ("AttributeModifiers", NbtValue::List(list)) => {
                if let Some(payload) = encode_attribute_modifiers_component(list, proto, hide_flags)
                {
                    if let Some(id) =
                        generated::data_component_name_to_id(proto, "attribute_modifiers")
                    {
                        push_unique_component(&mut comps, id, payload);
                    }
                }
            }
            ("Damage", NbtValue::Int(dmg)) => {
                if is_damageable_legacy_item(item.item_id) && !emitted_damage && dmg > 0 {
                    if let Some(id) = generated::data_component_name_to_id(proto, "damage") {
                        let mut w = PacketWriter::new();
                        w.write_varint(dmg);
                        push_unique_component(&mut comps, id, w.into_inner());
                        emitted_damage = true;
                    }
                }
            }
            ("map", NbtValue::Int(mid)) => {
                if !emitted_map_id {
                    if let Some(id) = generated::data_component_name_to_id(proto, "map_id") {
                        let mut w = PacketWriter::new();
                        w.write_varint(mid);
                        push_unique_component(&mut comps, id, w.into_inner());
                        emitted_map_id = true;
                    }
                }
            }
            ("Unbreakable", NbtValue::Byte(b)) if b != 0 => {
                if let Some(id) = generated::data_component_name_to_id(proto, "unbreakable") {
                    let mut w = PacketWriter::new();
                    if proto < 770 {
                        w.write_bool((hide_flags & 0x04) == 0);
                    }
                    push_unique_component(&mut comps, id, w.into_inner());
                }
            }
            ("Unbreakable", NbtValue::Int(b)) if b != 0 => {
                if let Some(id) = generated::data_component_name_to_id(proto, "unbreakable") {
                    let mut w = PacketWriter::new();
                    if proto < 770 {
                        w.write_bool((hide_flags & 0x04) == 0);
                    }
                    push_unique_component(&mut comps, id, w.into_inner());
                }
            }
            ("RepairCost", NbtValue::Int(cost)) => {
                if let Some(id) = generated::data_component_name_to_id(proto, "repair_cost") {
                    let mut w = PacketWriter::new();
                    w.write_varint(cost.max(0));
                    push_unique_component(&mut comps, id, w.into_inner());
                }
            }
            ("ench" | "Enchantments", NbtValue::List(list)) => {
                for (eid, lvl) in extract_wire_enchantments(list, proto) {
                    if let Some(existing) = merged_enchants.iter_mut().find(|(id, _)| *id == eid) {
                        existing.1 = existing.1.max(lvl);
                    } else {
                        merged_enchants.push((eid, lvl));
                    }
                }
            }
            ("StoredEnchantments", NbtValue::List(list)) => {
                for (eid, lvl) in extract_wire_enchantments(list, proto) {
                    if let Some(existing) =
                        merged_stored_enchants.iter_mut().find(|(id, _)| *id == eid)
                    {
                        existing.1 = existing.1.max(lvl);
                    } else {
                        merged_stored_enchants.push((eid, lvl));
                    }
                }
            }
            ("display", NbtValue::Compound(disp)) => {
                for (dk, dv) in disp {
                    match (dk.as_str(), dv) {
                        ("Name", NbtValue::String(name)) => {
                            if let Some(id) =
                                generated::data_component_name_to_id(proto, "custom_name")
                            {
                                let chat = legacy_item_text_component(&name);
                                push_unique_component(
                                    &mut comps,
                                    id,
                                    encode_chat_component_nbt_for_version(&chat, version),
                                );
                            }
                        }
                        ("Lore", NbtValue::List(items)) => {
                            if let Some(id) = generated::data_component_name_to_id(proto, "lore") {
                                let lines: Vec<String> = items
                                    .into_iter()
                                    .filter_map(|tag| match tag {
                                        NbtValue::String(s) => Some(s),
                                        _ => None,
                                    })
                                    .take(MAX_LORE_LINES)
                                    .collect();
                                let mut w = PacketWriter::new();
                                w.write_varint(lines.len() as i32);
                                for line in lines {
                                    let chat = legacy_item_text_component(&line);
                                    w.write_bytes(&encode_chat_component_nbt_for_version(
                                        &chat, version,
                                    ));
                                }
                                push_unique_component(&mut comps, id, w.into_inner());
                            }
                        }
                        ("color", NbtValue::Int(rgb)) => {
                            if let Some(id) =
                                generated::data_component_name_to_id(proto, "dyed_color")
                            {
                                let mut w = PacketWriter::new();
                                w.write_i32(rgb);
                                if proto < 770 {
                                    w.write_bool((hide_flags & 0x40) == 0);
                                }
                                push_unique_component(&mut comps, id, w.into_inner());
                            }
                        }
                        _ => {}
                    }
                }
            }
            ("SkullOwner", skull_val) => {
                if let Some(payload) = encode_skull_owner_profile_component(&skull_val, proto) {
                    if let Some(id) = generated::data_component_name_to_id(proto, "profile") {
                        push_unique_component(&mut comps, id, payload);
                    }
                }
            }
            ("BlockEntityTag", NbtValue::Compound(be)) if item.item_id == 425 => {
                let mut rest_be = Vec::new();
                for (bk, bv) in be {
                    match (bk.as_str(), bv) {
                        ("Base", _) => {}
                        ("Patterns", NbtValue::List(list)) => {
                            let mut parsed_patterns: Vec<(&'static str, String, i32)> = Vec::new();
                            for entry in list {
                                if let NbtValue::Compound(pfields) = entry {
                                    let mut code: Option<String> = None;
                                    let mut color: i32 = 0;
                                    for (pk, pv) in pfields {
                                        match (pk.as_str(), pv) {
                                            ("Pattern", NbtValue::String(s)) => code = Some(s),
                                            ("Color", NbtValue::Int(c)) => color = c,
                                            ("Color", NbtValue::Byte(c)) => color = c as i32,
                                            ("Color", NbtValue::Short(c)) => color = c as i32,
                                            _ => {}
                                        }
                                    }
                                    if let Some(pat_code) = code {
                                        let asset_id = crate::multiversion::chunk_translator::banner_pattern_code_to_modern(&pat_code);
                                        let short = asset_id.strip_prefix("minecraft:").unwrap_or(asset_id);
                                        let trans_key = format!("block.minecraft.banner.{short}");
                                        let modern_color = 15i32.saturating_sub(color.clamp(0, 15));
                                        parsed_patterns.push((asset_id, trans_key, modern_color));
                                    }
                                }
                            }
                            if !parsed_patterns.is_empty() {
                                if let Some(id) =
                                    generated::data_component_name_to_id(proto, "banner_patterns")
                                {
                                    let mut w = PacketWriter::new();
                                    w.write_varint(parsed_patterns.len() as i32);
                                    for (asset_id, trans_key, modern_color) in parsed_patterns {
                                        w.write_varint(0); // inline Holder<BannerPattern>
                                        w.write_string(asset_id);
                                        w.write_string(&trans_key);
                                        w.write_varint(modern_color);
                                    }
                                    push_unique_component(&mut comps, id, w.into_inner());
                                }
                            }
                        }
                        (other_k, other_v) => rest_be.push((other_k.to_string(), other_v)),
                    }
                }
                if !rest_be.is_empty() {
                    custom_entries.push(("BlockEntityTag".to_string(), NbtValue::Compound(rest_be)));
                }
            }
            (other_k, other_v) => custom_entries.push((other_k.to_string(), other_v)),
        }
    }

    if item.item_id == 358 && item.damage >= 0 && !emitted_map_id {
        if let Some(id) = generated::data_component_name_to_id(proto, "map_id") {
            let mut w = PacketWriter::new();
            w.write_varint(item.damage as i32);
            push_unique_component(&mut comps, id, w.into_inner());
        }
    }

    if !merged_enchants.is_empty() {
        if let Some(id) = generated::data_component_name_to_id(proto, "enchantments") {
            let mut w = PacketWriter::new();
            w.write_varint(merged_enchants.len() as i32);
            for (eid, lvl) in merged_enchants {
                w.write_varint(eid);
                w.write_varint(lvl);
            }
            if proto < 770 {
                w.write_bool((hide_flags & 0x01) == 0);
            }
            push_unique_component(&mut comps, id, w.into_inner());
        }
    }
    if !merged_stored_enchants.is_empty() {
        if let Some(id) = generated::data_component_name_to_id(proto, "stored_enchantments") {
            let mut w = PacketWriter::new();
            w.write_varint(merged_stored_enchants.len() as i32);
            for (eid, lvl) in merged_stored_enchants {
                w.write_varint(eid);
                w.write_varint(lvl);
            }
            if proto < 770 {
                w.write_bool((hide_flags & 0x20) == 0);
            }
            push_unique_component(&mut comps, id, w.into_inner());
        }
    }

    // HideFlags -> tooltip_display (1.21.5+) or hide_additional_tooltip (1.20.5-1.21.4)
    if hide_flags != 0 {
        if proto >= 770 {
            let mut hidden: Vec<i32> = Vec::new();
            let mut push_hidden = |name: &str| {
                if let Some(cid) = generated::data_component_name_to_id(proto, name) {
                    if !hidden.contains(&cid) {
                        hidden.push(cid);
                    }
                }
            };
            if (hide_flags & 0x01) != 0 {
                push_hidden("enchantments");
            }
            if (hide_flags & 0x02) != 0 {
                push_hidden("attribute_modifiers");
            }
            if (hide_flags & 0x04) != 0 {
                push_hidden("unbreakable");
            }
            if (hide_flags & 0x08) != 0 {
                push_hidden("can_break");
            }
            if (hide_flags & 0x10) != 0 {
                push_hidden("can_place_on");
            }
            if (hide_flags & 0x20) != 0 {
                push_hidden("stored_enchantments");
                push_hidden("potion_contents");
                push_hidden("banner_patterns");
            }
            if (hide_flags & 0x40) != 0 {
                push_hidden("dyed_color");
            }
            if !hidden.is_empty() {
                if let Some(id) = generated::data_component_name_to_id(proto, "tooltip_display") {
                    let mut w = PacketWriter::new();
                    if version.uses_26_4_tooltip_display_split_lines() {
                        w.write_bool(false); // split_lines = false (26.4+)
                    }
                    w.write_bool(false); // hide_tooltip = false (only hide selected sections)
                    w.write_varint(hidden.len() as i32);
                    for cid in hidden {
                        w.write_varint(cid);
                    }
                    push_unique_component(&mut comps, id, w.into_inner());
                }
            }
        } else {
            // On 1.20.5–1.21.4 (`766..=769`), NEVER emit `hide_tooltip` for HideFlags == 0x7F
            // because that hides custom_name and lore too. Also do NOT emit an empty
            // `attribute_modifiers` component on armor/weapons (which replaces and wipes default
            // armor points and sword/axe damage!) unless an explicit empty `AttributeModifiers` list exists.
            let is_armor_or_weapon = matches!(
                item.item_id,
                256..=258 | 267..=279 | 283..=286 | 290..=294 | 298..=317
            );
            if (hide_flags & 0x02) != 0
                && (!is_armor_or_weapon || has_explicit_empty_attribute_modifiers)
            {
                if let Some(id) =
                    generated::data_component_name_to_id(proto, "attribute_modifiers")
                {
                    if !comps.iter().any(|(cid, _)| *cid == id) {
                        let mut w = PacketWriter::new();
                        w.write_varint(0); // modifiers count = 0
                        w.write_bool(false); // show_in_tooltip = false
                        push_unique_component(&mut comps, id, w.into_inner());
                    }
                }
            }
            if (hide_flags & 0x20) != 0 {
                if let Some(id) =
                    generated::data_component_name_to_id(proto, "hide_additional_tooltip")
                {
                    push_unique_component(&mut comps, id, Vec::new());
                }
            }
        }
    }

    if !custom_entries.is_empty() {
        if let Some(id) = generated::data_component_name_to_id(proto, "custom_data") {
            push_unique_component(
                &mut comps,
                id,
                NbtValue::encode_network_compound_for_protocol(&custom_entries, proto),
            );
        }
    }

    comps
}

fn encode_skull_owner_profile_component(skull_val: &NbtValue, proto: i32) -> Option<Vec<u8>> {
    let mut name: Option<String> = None;
    let mut uuid: Option<Uuid> = None;
    let mut props: Vec<(String, String, Option<String>)> = Vec::new();

    match skull_val {
        NbtValue::String(s) if !s.is_empty() => {
            name = Some(s.clone());
        }
        NbtValue::Compound(fields) => {
            for (k, v) in fields {
                match (k.as_str(), v) {
                    ("Name", NbtValue::String(s)) if !s.is_empty() => {
                        name = Some(s.clone());
                    }
                    ("Id", NbtValue::String(s)) => {
                        if let Ok(u) = Uuid::parse_str(s.trim()) {
                            uuid = Some(u);
                        }
                    }
                    ("Id", NbtValue::IntArray(ints)) if ints.len() == 4 => {
                        let mut bytes = [0u8; 16];
                        for (i, &w) in ints.iter().enumerate() {
                            bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
                        }
                        uuid = Some(Uuid::from_bytes(bytes));
                    }
                    ("Properties", NbtValue::Compound(pmap)) => {
                        for (prop_name, prop_val) in pmap {
                            if props.len() >= MAX_PROFILE_PROPERTIES {
                                break;
                            }
                            if prop_name.is_empty() || prop_name.len() > MAX_PROFILE_PROP_NAME_LEN {
                                continue;
                            }
                            if let NbtValue::List(items) = prop_val {
                                for item in items {
                                    if props.len() >= MAX_PROFILE_PROPERTIES {
                                        break;
                                    }
                                    if let NbtValue::Compound(pfields) = item {
                                        let mut val_s: Option<String> = None;
                                        let mut sig_s: Option<String> = None;
                                        for (pk, pv) in pfields {
                                            match (pk.as_str(), pv) {
                                                ("Value" | "value", NbtValue::String(s)) => {
                                                    val_s = Some(s.clone());
                                                }
                                                ("Signature" | "signature", NbtValue::String(s)) => {
                                                    sig_s = Some(s.clone());
                                                }
                                                _ => {}
                                            }
                                        }
                                        if let Some(vs) = val_s {
                                            if vs.len() <= MAX_PROFILE_PROP_VALUE_LEN {
                                                let clamped_sig = sig_s
                                                    .filter(|s| s.len() <= MAX_PROFILE_PROP_SIG_LEN);
                                                props.push((prop_name.clone(), vs, clamped_sig));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => return None,
    }

    if let Some(ref raw_name) = name {
        if !is_valid_player_name(raw_name) {
            if uuid.is_some() || !props.is_empty() {
                name = None;
            } else {
                let sanitized: String = raw_name
                    .bytes()
                    .filter(|&b| (33..=126).contains(&b))
                    .take(16)
                    .map(|b| b as char)
                    .collect();
                name = if sanitized.is_empty() {
                    None
                } else {
                    Some(sanitized)
                };
            }
        }
    }

    if name.is_none() && uuid.is_none() && props.is_empty() {
        return None;
    }

    let mut w = PacketWriter::new();
    if proto >= 773 {
        // 1.21.9+ ResolvableProfile: false = Partial(GameProfile), then optional texture/model overrides.
        w.write_bool(false);
    }
    match &name {
        Some(n) => {
            w.write_bool(true);
            w.write_string(n);
        }
        None => w.write_bool(false),
    }
    match &uuid {
        Some(u) => {
            w.write_bool(true);
            w.write_uuid(u);
        }
        None => w.write_bool(false),
    }
    w.write_varint(props.len() as i32);
    for (pname, pvalue, psig) in &props {
        w.write_string(pname);
        w.write_string(pvalue);
        match psig {
            Some(sig) => {
                w.write_bool(true);
                w.write_string(sig);
            }
            None => w.write_bool(false),
        }
    }
    if proto >= 773 {
        w.write_bool(false); // body texture override
        w.write_bool(false); // cape texture override
        w.write_bool(false); // elytra texture override
        w.write_bool(false); // player model override
    }
    Some(w.into_inner())
}

fn extract_wire_enchantments(list: Vec<NbtValue>, protocol: i32) -> Vec<(i32, i32)> {
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        if let NbtValue::Compound(fields) = entry {
            let mut leg_id: Option<i16> = None;
            let mut lvl: i32 = 1;
            for (fk, fv) in fields {
                match (fk.as_str(), fv) {
                    ("id", NbtValue::Short(id)) => leg_id = Some(id),
                    ("id", NbtValue::Int(id)) => leg_id = Some(id as i16),
                    ("id", NbtValue::String(s)) => {
                        leg_id = generated::enchantment_name_to_legacy(&s);
                    }
                    ("lvl", NbtValue::Short(l)) => lvl = l as i32,
                    ("lvl", NbtValue::Int(l)) => lvl = l,
                    ("lvl", NbtValue::Byte(l)) => lvl = l as i32,
                    _ => {}
                }
            }
            if let Some(lid) = leg_id {
                if let Some(wire_id) = generated::enchantment_id_for_protocol(protocol, lid) {
                    out.push((wire_id, lvl.clamp(1, 255)));
                }
            }
        }
    }
    out
}

// ===========================================================================
// 1.20.5 – 26.3+ Structured Data Components (Decoding: Trusted & Untrusted)
// ===========================================================================

#[derive(Default)]
struct DecodedComponentNbt {
    custom_name: Option<String>,
    lore: Option<Vec<String>>,
    dyed_color: Option<i32>,
    custom_potion_color: Option<i32>,
    custom_potion_effects: Vec<ParsedPotionEffect>,
    unbreakable: bool,
    repair_cost: Option<i32>,
    enchantments: Vec<(i16, i16)>,
    stored_enchantments: Vec<(i16, i16)>,
    hide_flags: i32,
    skull_owner: Option<NbtValue>,
    banner_patterns: Vec<(String, i32)>,
    extra_custom_data: Vec<(String, NbtValue)>,
}

impl DecodedComponentNbt {
    fn into_named_nbt_bytes(self) -> Option<Vec<u8>> {
        if self.custom_name.is_none()
            && self.lore.is_none()
            && self.dyed_color.is_none()
            && self.custom_potion_color.is_none()
            && self.custom_potion_effects.is_empty()
            && !self.unbreakable
            && self.repair_cost.is_none()
            && self.enchantments.is_empty()
            && self.stored_enchantments.is_empty()
            && self.hide_flags == 0
            && self.skull_owner.is_none()
            && self.banner_patterns.is_empty()
            && self.extra_custom_data.is_empty()
        {
            return None;
        }
        let mut root = self.extra_custom_data;
        if self.unbreakable && !root.iter().any(|(k, _)| k == "Unbreakable") {
            root.push(("Unbreakable".to_string(), NbtValue::Byte(1)));
        }
        if let Some(cost) = self.repair_cost {
            if !root.iter().any(|(k, _)| k == "RepairCost") {
                root.push(("RepairCost".to_string(), NbtValue::Int(cost)));
            }
        }
        if let Some(rgb) = self.custom_potion_color {
            if !root.iter().any(|(k, _)| k == "CustomPotionColor") {
                root.push(("CustomPotionColor".to_string(), NbtValue::Int(rgb)));
            }
        }
        if !self.custom_potion_effects.is_empty()
            && !root.iter().any(|(k, _)| k == "CustomPotionEffects")
        {
            let list = self
                .custom_potion_effects
                .into_iter()
                .map(potion_effect_to_legacy_nbt)
                .collect();
            root.push(("CustomPotionEffects".to_string(), NbtValue::List(list)));
        }
        if !self.enchantments.is_empty() && !root.iter().any(|(k, _)| k == "ench") {
            let list = self
                .enchantments
                .into_iter()
                .map(|(id, lvl)| {
                    NbtValue::Compound(vec![
                        ("id".to_string(), NbtValue::Short(id)),
                        ("lvl".to_string(), NbtValue::Short(lvl)),
                    ])
                })
                .collect();
            root.push(("ench".to_string(), NbtValue::List(list)));
        }
        if !self.stored_enchantments.is_empty()
            && !root.iter().any(|(k, _)| k == "StoredEnchantments")
        {
            let list = self
                .stored_enchantments
                .into_iter()
                .map(|(id, lvl)| {
                    NbtValue::Compound(vec![
                        ("id".to_string(), NbtValue::Short(id)),
                        ("lvl".to_string(), NbtValue::Short(lvl)),
                    ])
                })
                .collect();
            root.push(("StoredEnchantments".to_string(), NbtValue::List(list)));
        }
        if self.hide_flags != 0 && !root.iter().any(|(k, _)| k == "HideFlags") {
            root.push(("HideFlags".to_string(), NbtValue::Int(self.hide_flags)));
        }
        if let Some(skull) = self.skull_owner {
            if !root.iter().any(|(k, _)| k == "SkullOwner") {
                root.push(("SkullOwner".to_string(), skull));
            }
        }
        if !self.banner_patterns.is_empty() {
            let pat_list = self
                .banner_patterns
                .into_iter()
                .map(|(pat, color)| {
                    NbtValue::Compound(vec![
                        ("Pattern".to_string(), NbtValue::String(pat)),
                        ("Color".to_string(), NbtValue::Int(color)),
                    ])
                })
                .collect();
            if let Some((_, NbtValue::Compound(be))) =
                root.iter_mut().find(|(k, _)| k == "BlockEntityTag")
            {
                if !be.iter().any(|(k, _)| k == "Patterns") {
                    be.push(("Patterns".to_string(), NbtValue::List(pat_list)));
                }
            } else {
                root.push((
                    "BlockEntityTag".to_string(),
                    NbtValue::Compound(vec![("Patterns".to_string(), NbtValue::List(pat_list))]),
                ));
            }
        }
        let mut display = Vec::new();
        if let Some(name) = self.custom_name {
            display.push(("Name".to_string(), NbtValue::String(name)));
        }
        if let Some(lines) = self.lore {
            let list = lines.into_iter().map(NbtValue::String).collect();
            display.push(("Lore".to_string(), NbtValue::List(list)));
        }
        if let Some(rgb) = self.dyed_color {
            display.push(("color".to_string(), NbtValue::Int(rgb)));
        }
        if !display.is_empty() && !root.iter().any(|(k, _)| k == "display") {
            root.push(("display".to_string(), NbtValue::Compound(display)));
        }
        Some(NbtValue::encode_named_compound("", &root))
    }
}

fn decode_1_20_5_slot_inner(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
    delimited: bool,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<Slot, ProtocolError> {
    if depth >= MAX_COMPONENT_RECURSION {
        return Err(ProtocolError::InvalidNbt(
            "slot data component nesting depth exceeded".to_string(),
        ));
    }
    let before = reader.remaining();
    let count = reader.read_varint()?;
    if count <= 0 {
        budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
        return Ok(None);
    }
    let raw_id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    let (item_id, mut damage) = reverse_item_id(raw_id, version);
    let mut decoded_nbt = DecodedComponentNbt::default();

    read_component_patch(
        reader,
        version,
        delimited,
        depth,
        item_id,
        &mut damage,
        &mut decoded_nbt,
        budget,
    )?;

    if raw_id <= 0 || item_id <= 0 || count <= 0 {
        return Ok(None);
    }

    let nbt_bytes = decoded_nbt.into_named_nbt_bytes();
    Ok(Some(ItemStack {
        item_id,
        count: count.min(i8::MAX as i32) as i8,
        damage,
        nbt_bytes,
    }))
}

fn skip_item_template_26_1(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= MAX_COMPONENT_RECURSION {
        return Err(ProtocolError::InvalidNbt(
            "item template nesting depth exceeded".to_string(),
        ));
    }
    let before = reader.remaining();
    let _item_id = reader.read_varint()?;
    let _count = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    let mut dummy_damage = 0i16;
    let mut dummy_nbt = DecodedComponentNbt::default();
    read_component_patch(
        reader,
        version,
        false,
        depth + 1,
        0,
        &mut dummy_damage,
        &mut dummy_nbt,
        budget,
    )
}

fn is_fatal_component_error(err: &ProtocolError) -> bool {
    match err {
        ProtocolError::PacketTooLarge { .. } => true,
        ProtocolError::InvalidNbt(msg) => {
            msg.contains("depth")
                || msg.contains("budget")
                || msg.contains("exceeds maximum")
                || msg.contains("excessive")
                || msg.contains("duplicate")
        }
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn read_component_patch(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
    delimited: bool,
    depth: usize,
    item_id: i16,
    damage: &mut i16,
    decoded_nbt: &mut DecodedComponentNbt,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= MAX_COMPONENT_RECURSION {
        return Err(ProtocolError::InvalidNbt(
            "data component nesting depth exceeded".to_string(),
        ));
    }
    let before_counts = reader.remaining();
    let to_add = reader.read_varint()?;
    let to_remove = reader.read_varint()?;
    if to_add < 0 || to_remove < 0 {
        return Err(ProtocolError::NegativeLength(to_add.min(to_remove)));
    }
    if to_add as usize > 512 || to_remove as usize > 512 {
        return Err(ProtocolError::InvalidNbt(
            "excessive data component count".to_string(),
        ));
    }
    budget.charge_bytes(before_counts.saturating_sub(reader.remaining()))?;

    let mut seen_added_ids: HashSet<i32> = HashSet::with_capacity((to_add as usize).min(64));
    for _ in 0..to_add {
        budget.charge_nodes(1)?;
        let before_id = reader.remaining();
        let comp_id = reader.read_varint()?;
        budget.charge_bytes(before_id.saturating_sub(reader.remaining()))?;
        if !seen_added_ids.insert(comp_id) {
            return Err(ProtocolError::InvalidNbt(format!(
                "duplicate item component id {comp_id} in patch"
            )));
        }
        if delimited {
            let byte_len = reader.read_varint()?;
            if byte_len < 0 {
                return Err(ProtocolError::NegativeLength(byte_len));
            }
            let byte_len_usize = byte_len as usize;
            if byte_len_usize > crate::varint::MAX_SLOT_NBT_BYTES
                || byte_len_usize > budget.bytes_left
            {
                return Err(ProtocolError::InvalidNbt(
                    "delimited data component byte budget exceeded".to_string(),
                ));
            }
            let payload = reader.read_bytes(byte_len_usize)?;
            if let Some(name) = generated::data_component_id_to_name(version.protocol, comp_id) {
                let bytes_before = budget.bytes_left;
                let mut sub = PacketReader::new(payload);
                // Decode known components from the delimited slice; propagate fatal depth/budget/cap
                // errors to defeat DoS payloads, while tolerating benign schema drift on unknown fields.
                if let Err(err) = read_component_by_name(
                    &mut sub,
                    name,
                    version,
                    depth + 1,
                    item_id,
                    damage,
                    decoded_nbt,
                    budget,
                ) {
                    if is_fatal_component_error(&err) {
                        return Err(err);
                    }
                }
                let charged = bytes_before.saturating_sub(budget.bytes_left);
                if byte_len_usize > charged {
                    budget.charge_bytes(byte_len_usize - charged)?;
                }
            } else {
                budget.charge_bytes(byte_len_usize)?;
            }
        } else {
            let Some(name) = generated::data_component_id_to_name(version.protocol, comp_id) else {
                return Err(ProtocolError::InvalidNbt(format!(
                    "unsupported 1.20.5+ slot data component id {comp_id} for protocol {}",
                    version.protocol
                )));
            };
            read_component_by_name(
                reader,
                name,
                version,
                depth + 1,
                item_id,
                damage,
                decoded_nbt,
                budget,
            )?;
        }
    }
    let mut seen_removed_ids: HashSet<i32> = HashSet::with_capacity((to_remove as usize).min(64));
    for _ in 0..to_remove {
        budget.charge_nodes(1)?;
        let before_id = reader.remaining();
        let comp_id = reader.read_varint()?;
        budget.charge_bytes(before_id.saturating_sub(reader.remaining()))?;
        if seen_added_ids.contains(&comp_id) || !seen_removed_ids.insert(comp_id) {
            return Err(ProtocolError::InvalidNbt(format!(
                "duplicate item component id {comp_id} in patch"
            )));
        }
    }
    Ok(())
}

fn read_checked_len(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<usize, ProtocolError> {
    let before = reader.remaining();
    let len = reader.read_varint()?;
    if len < 0 {
        return Err(ProtocolError::NegativeLength(len));
    }
    if (len as usize) > MAX_ARRAY_LEN {
        return Err(ProtocolError::InvalidNbt(format!(
            "data component array length {len} exceeds maximum {MAX_ARRAY_LEN}"
        )));
    }
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    Ok(len as usize)
}

fn read_str_bounded_budgeted<'a>(
    reader: &mut PacketReader<'a>,
    max_chars: usize,
    budget: &mut NbtBudget,
) -> Result<&'a str, ProtocolError> {
    let before = reader.remaining();
    let byte_len = reader.read_varint()?;
    if byte_len < 0 {
        return Err(ProtocolError::NegativeLength(byte_len));
    }
    let byte_len = byte_len as usize;
    let max_bytes = max_chars.saturating_mul(4);
    if byte_len > max_bytes {
        return Err(ProtocolError::StringTooLong {
            len: byte_len,
            max: max_bytes,
        });
    }
    let raw = reader.read_bytes(byte_len)?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    let s = std::str::from_utf8(raw)?;
    let utf16_len = s.encode_utf16().count();
    if utf16_len > max_chars {
        return Err(ProtocolError::StringTooLong {
            len: utf16_len,
            max: max_chars,
        });
    }
    Ok(s)
}

fn read_string_bounded_budgeted(
    reader: &mut PacketReader<'_>,
    max_chars: usize,
    budget: &mut NbtBudget,
) -> Result<String, ProtocolError> {
    read_str_bounded_budgeted(reader, max_chars, budget).map(str::to_owned)
}

fn skip_string_budgeted(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    let _ = read_str_bounded_budgeted(reader, crate::varint::DEFAULT_MAX_STRING_LEN, budget)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn read_component_by_name(
    reader: &mut PacketReader<'_>,
    name: &str,
    version: ProtocolVersion,
    depth: usize,
    item_id: i16,
    damage: &mut i16,
    out: &mut DecodedComponentNbt,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= MAX_COMPONENT_RECURSION {
        return Err(ProtocolError::InvalidNbt(
            "data component nesting depth exceeded".to_string(),
        ));
    }
    let proto = version.protocol;
    match name {
        // ---- Core components converted back into 1.8.9 ItemStack / NBT ----
        "custom_data" => {
            let tag = reader.read_u8()?;
            budget.charge_bytes(1)?;
            if tag == 0x0A {
                out.extra_custom_data = read_compound_entries_with_budget(reader, 0, budget)?;
                Ok(())
            } else if tag == 0x08 {
                budget.charge_nodes(1)?;
                let len = reader.read_u16()? as usize;
                let raw = reader.read_bytes(len)?;
                budget.charge_bytes(len.saturating_add(2))?;
                let s = crate::varint::decode_modified_utf8(raw)
                    .map_err(ProtocolError::InvalidNbt)?;
                out.extra_custom_data
                    .push(("custom_data_snbt".to_string(), NbtValue::String(s)));
                Ok(())
            } else {
                Err(ProtocolError::InvalidNbt(format!(
                    "expected TAG_Compound or TAG_String for custom_data, got 0x{tag:02X}"
                )))
            }
        }
        "damage" => {
            let dmg = reader.read_varint()?;
            if is_damageable_legacy_item(item_id) {
                *damage = dmg.clamp(0, i16::MAX as i32) as i16;
            }
            Ok(())
        }
        "unbreakable" => {
            if proto < 770 {
                let show_in_tooltip = reader.read_bool()?;
                if !show_in_tooltip {
                    out.hide_flags |= 0x04;
                }
            }
            out.unbreakable = true;
            Ok(())
        }
        "custom_name" => {
            let comp = decode_chat_component_nbt_with_budget(reader, budget)?;
            out.custom_name = Some(chat_component_to_legacy_str(&comp));
            Ok(())
        }
        "item_name" => {
            let _ = decode_chat_component_nbt_with_budget(reader, budget)?;
            Ok(())
        }
        "lore" => {
            let count = read_checked_len(reader, budget)?;
            let existing = out.lore.as_ref().map_or(0, Vec::len);
            if count > MAX_LORE_LINES || existing.saturating_add(count) > MAX_LORE_LINES {
                return Err(ProtocolError::InvalidNbt(format!(
                    "lore line count {count} exceeds maximum {MAX_LORE_LINES}"
                )));
            }
            let mut lines = Vec::with_capacity(count);
            for _ in 0..count {
                budget.charge_nodes(1)?;
                let comp = decode_chat_component_nbt_with_budget(reader, budget)?;
                lines.push(chat_component_to_legacy_str(&comp));
            }
            out.lore = Some(lines);
            Ok(())
        }
        "enchantments" | "stored_enchantments" => {
            let count = read_checked_len(reader, budget)?;
            let target = if name == "enchantments" {
                &mut out.enchantments
            } else {
                &mut out.stored_enchantments
            };
            let total = target.len().saturating_add(count);
            if count > MAX_DECODED_COMPONENT_ENTRIES || total > MAX_DECODED_COMPONENT_ENTRIES {
                return Err(ProtocolError::InvalidNbt(format!(
                    "{name} count exceeds maximum ({total} > {MAX_DECODED_COMPONENT_ENTRIES})"
                )));
            }
            for _ in 0..count {
                budget.charge_nodes(1)?;
                let before = reader.remaining();
                let ench_id = reader.read_varint()?;
                let level = reader.read_varint()?;
                budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
                if let Some(leg_id) = generated::enchantment_wire_to_legacy(proto, ench_id) {
                    target.push((leg_id, level.clamp(0, i16::MAX as i32) as i16));
                }
            }
            if proto < 770 {
                let show_in_tooltip = reader.read_bool()?;
                if !show_in_tooltip {
                    out.hide_flags |= if name == "enchantments" { 0x01 } else { 0x20 };
                }
            }
            Ok(())
        }
        "dyed_color" => {
            let rgb = reader.read_i32()?;
            if proto < 770 {
                let show_in_tooltip = reader.read_bool()?;
                if !show_in_tooltip {
                    out.hide_flags |= 0x40;
                }
            }
            out.dyed_color = Some(rgb);
            Ok(())
        }
        "potion_contents" => {
            let before_hdr = reader.remaining();
            let potion_id = if reader.read_bool()? {
                Some(reader.read_varint()?)
            } else {
                None
            };
            if reader.read_bool()? {
                out.custom_potion_color = Some(reader.read_i32()?);
            }
            budget.charge_bytes(before_hdr.saturating_sub(reader.remaining()))?;
            let eff_cnt = read_checked_len(reader, budget)?;
            let total_effs = out.custom_potion_effects.len().saturating_add(eff_cnt);
            if eff_cnt > MAX_DECODED_COMPONENT_ENTRIES
                || total_effs > MAX_DECODED_COMPONENT_ENTRIES
            {
                return Err(ProtocolError::InvalidNbt(format!(
                    "custom_potion_effects count exceeds maximum ({total_effs} > {MAX_DECODED_COMPONENT_ENTRIES})"
                )));
            }
            for _ in 0..eff_cnt {
                if let Some(eff) = read_potion_effect(reader, proto, budget)? {
                    out.custom_potion_effects.push(eff);
                }
            }
            if proto >= 768 && reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
            }
            if item_id == 373 {
                if let Some(pid) = potion_id {
                    if let Some(pname) = generated::potion_id_to_name(proto, pid) {
                        if let Some(base) = generated::potion_name_to_legacy_damage(pname) {
                            let is_splash = (*damage & 0x4000) != 0;
                            *damage = apply_splash_bit(base, is_splash);
                        }
                    }
                }
            }
            Ok(())
        }
        "map_id" => {
            let mid = reader.read_varint()?;
            if item_id == 358 {
                *damage = mid.clamp(0, i16::MAX as i32) as i16;
            }
            Ok(())
        }
        "repair_cost" => {
            out.repair_cost = Some(reader.read_varint()?);
            Ok(())
        }
        "hide_additional_tooltip" => {
            out.hide_flags |= 0x20;
            Ok(())
        }
        "hide_tooltip" => {
            out.hide_flags |= 0x7F;
            Ok(())
        }
        "tooltip_display" => {
            if version.uses_26_4_tooltip_display_split_lines() {
                let _split_lines = reader.read_bool()?;
            }
            let hide_all = reader.read_bool()?;
            let hidden_cnt = read_checked_len(reader, budget)?;
            if hide_all {
                out.hide_flags |= 0x7F;
            }
            for _ in 0..hidden_cnt {
                budget.charge_nodes(1)?;
                let before = reader.remaining();
                let cid = reader.read_varint()?;
                budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
                if let Some(cname) = generated::data_component_id_to_name(proto, cid) {
                    match cname {
                        "enchantments" => out.hide_flags |= 0x01,
                        "attribute_modifiers" => out.hide_flags |= 0x02,
                        "unbreakable" => out.hide_flags |= 0x04,
                        "can_break" => out.hide_flags |= 0x08,
                        "can_place_on" => out.hide_flags |= 0x10,
                        "stored_enchantments" | "potion_contents" | "banner_patterns" => {
                            out.hide_flags |= 0x20;
                        }
                        "dyed_color" => out.hide_flags |= 0x40,
                        _ => {}
                    }
                }
            }
            Ok(())
        }

        // ---- Empty (0-byte Unit) components ----
        "creative_slot_lock" | "fire_resistant" | "glider" | "waxed" => Ok(()),

        // ---- Single Bool ----
        "enchantment_glint_override" => {
            let _ = reader.read_bool()?;
            Ok(())
        }

        // ---- Single VarInt (enums, ints, synced registry values) ----
        "max_stack_size"
        | "max_damage"
        | "rarity"
        | "map_post_processing"
        | "ominous_bottle_amplifier"
        | "base_color"
        | "enchantable"
        | "additional_trade_cost"
        | "block_transformer"
        | "villager_food"
        | "dispense_behavior"
        | "dye"
        | "provides_pottery_pattern"
        | "cushion/color"
        | "villager/variant"
        | "wolf/variant"
        | "wolf/sound_variant"
        | "wolf/collar"
        | "fox/variant"
        | "salmon/size"
        | "parrot/variant"
        | "tropical_fish/pattern"
        | "tropical_fish/base_color"
        | "tropical_fish/pattern_color"
        | "mooshroom/variant"
        | "rabbit/variant"
        | "pig/variant"
        | "cow/variant"
        | "frog/variant"
        | "horse/variant"
        | "llama/variant"
        | "axolotl/variant"
        | "cat/variant"
        | "cat/collar"
        | "sheep/color"
        | "shulker/color"
        | "pig/sound_variant"
        | "cow/sound_variant"
        | "chicken/sound_variant"
        | "cat/sound_variant" => {
            let _ = reader.read_varint()?;
            Ok(())
        }

        // ---- Either<VarInt, String> in 1.21.5/1.21.11 -> VarInt in 26.1+ ----
        "chicken/variant" | "zombie_nautilus/variant" | "damage_type" => {
            if proto < 775 {
                if reader.read_bool()? {
                    let _ = reader.read_varint()?;
                } else {
                    skip_string_budgeted(reader, budget)?;
                }
            } else {
                let _ = reader.read_varint()?;
            }
            Ok(())
        }

        // ---- Single i32 / f32 ----
        "map_color" => {
            let _ = reader.read_i32()?;
            Ok(())
        }
        "potion_duration_scale" | "minimum_attack_charge" => {
            let _ = reader.read_f32()?;
            Ok(())
        }

        // ---- Single String (Identifier / TagKey) ----
        "item_model" | "tooltip_style" | "note_block_sound" => {
            skip_string_budgeted(reader, budget)?;
            Ok(())
        }
        "damage_resistant" | "provides_banner_patterns" => {
            if proto < 775 {
                skip_string_budgeted(reader, budget)?;
            } else {
                skip_holder_set(reader, budget)?;
            }
            Ok(())
        }

        // ---- Anonymous Network NBT Tags / Compounds ----
        "map_decorations"
        | "debug_stick_state"
        | "bucket_entity_data"
        | "container_loot"
        | "intangible_projectile"
        | "recipes"
        | "lock" => skip_network_nbt_tag(reader, budget),

        "entity_data" | "block_entity_data" => {
            if proto >= 773 {
                let _ = reader.read_varint()?;
            }
            skip_network_nbt_tag(reader, budget)
        }

        // ---- Custom Model Data ----
        "custom_model_data" => {
            if proto < 769 {
                let _ = reader.read_varint()?;
            } else {
                let f_cnt = read_checked_len(reader, budget)?;
                for _ in 0..f_cnt {
                    budget.charge_nodes(1)?;
                    let _ = reader.read_f32()?;
                    budget.charge_bytes(4)?;
                }
                let b_cnt = read_checked_len(reader, budget)?;
                for _ in 0..b_cnt {
                    budget.charge_nodes(1)?;
                    let _ = reader.read_bool()?;
                    budget.charge_bytes(1)?;
                }
                let s_cnt = read_checked_len(reader, budget)?;
                for _ in 0..s_cnt {
                    budget.charge_nodes(1)?;
                    skip_string_budgeted(reader, budget)?;
                }
                let c_cnt = read_checked_len(reader, budget)?;
                for _ in 0..c_cnt {
                    budget.charge_nodes(1)?;
                    let _ = reader.read_i32()?;
                    budget.charge_bytes(4)?;
                }
            }
            Ok(())
        }

        // ---- Attribute Modifiers ----
        "attribute_modifiers" => {
            let count = read_checked_len(reader, budget)?;
            for _ in 0..count {
                budget.charge_nodes(1)?;
                let before = reader.remaining();
                let _attr = reader.read_varint()?;
                if proto < 767 {
                    let _uuid = reader.read_uuid()?;
                }
                budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
                skip_string_budgeted(reader, budget)?;
                let before_tail = reader.remaining();
                let _amount = reader.read_f64()?;
                let _operation = reader.read_varint()?;
                let _slot = reader.read_varint()?;
                if proto >= 771 {
                    let display_type = reader.read_varint()?;
                    budget.charge_bytes(before_tail.saturating_sub(reader.remaining()))?;
                    if display_type == 2 {
                        // OverrideText carries a TextComponent NBT tag
                        skip_network_nbt_tag(reader, budget)?;
                    }
                } else {
                    budget.charge_bytes(before_tail.saturating_sub(reader.remaining()))?;
                }
            }
            if proto < 770 {
                let show_in_tooltip = reader.read_bool()?;
                if !show_in_tooltip {
                    out.hide_flags |= 0x02;
                }
            }
            Ok(())
        }

        // ---- Adventure Mode Predicates (can_place_on / can_break) ----
        "can_place_on" | "can_break" => {
            let count = read_checked_len(reader, budget)?;
            for _ in 0..count {
                skip_block_predicate(reader, version, depth + 1, budget)?;
            }
            if proto < 770 {
                let show_in_tooltip = reader.read_bool()?;
                if !show_in_tooltip {
                    out.hide_flags |= if name == "can_break" { 0x08 } else { 0x10 };
                }
            }
            Ok(())
        }

        // ---- Food / Consumable / Combat / Tools ----
        "food" => {
            let _nutrition = reader.read_varint()?;
            let _saturation = reader.read_f32()?;
            let _can_always_eat = reader.read_bool()?;
            if proto < 768 {
                let _eat_seconds = reader.read_f32()?;
                if proto == 767 && reader.read_bool()? {
                    let _ = decode_1_20_5_slot_inner(reader, version, false, depth + 1, budget)?;
                }
                let eff_cnt = read_checked_len(reader, budget)?;
                for _ in 0..eff_cnt {
                    skip_potion_effect(reader, 0, budget)?;
                    let _prob = reader.read_f32()?;
                    budget.charge_bytes(4)?;
                }
            }
            Ok(())
        }
        "consumable" => {
            let _secs = reader.read_f32()?;
            let _anim = reader.read_varint()?;
            skip_sound_event_holder(reader, budget)?;
            let _has_particles = reader.read_bool()?;
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                skip_consume_effect(reader, proto, budget)?;
            }
            Ok(())
        }
        "death_protection" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                skip_consume_effect(reader, proto, budget)?;
            }
            Ok(())
        }
        "use_cooldown" => {
            let _secs = reader.read_f32()?;
            if reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
            }
            Ok(())
        }
        "use_effects" => {
            let _can_sprint = reader.read_bool()?;
            let _vibrations = reader.read_bool()?;
            let _speed_mult = reader.read_f32()?;
            Ok(())
        }
        "weapon" => {
            let _dmg_per_attack = reader.read_varint()?;
            let _disable_block_secs = reader.read_f32()?;
            Ok(())
        }
        "tool" => {
            let rule_cnt = read_checked_len(reader, budget)?;
            for _ in 0..rule_cnt {
                budget.charge_nodes(1)?;
                skip_holder_set(reader, budget)?;
                if reader.read_bool()? {
                    let _speed = reader.read_f32()?;
                    budget.charge_bytes(4)?;
                }
                if reader.read_bool()? {
                    let _correct = reader.read_bool()?;
                    budget.charge_bytes(1)?;
                }
            }
            let _default_speed = reader.read_f32()?;
            let _damage_per_block = reader.read_varint()?;
            if proto >= 770 {
                let _can_destroy_creative = reader.read_bool()?;
            }
            Ok(())
        }
        "blocks_attacks" => {
            let _block_delay = reader.read_f32()?;
            let _disable_scale = reader.read_f32()?;
            let red_cnt = read_checked_len(reader, budget)?;
            for _ in 0..red_cnt {
                budget.charge_nodes(1)?;
                let _angle = reader.read_f32()?;
                budget.charge_bytes(4)?;
                if reader.read_bool()? {
                    skip_holder_set(reader, budget)?;
                }
                let _base = reader.read_f32()?;
                let _factor = reader.read_f32()?;
                budget.charge_bytes(8)?;
            }
            let _thresh = reader.read_f32()?;
            let _base = reader.read_f32()?;
            let _factor = reader.read_f32()?;
            if reader.read_bool()? {
                if proto < 775 {
                    skip_string_budgeted(reader, budget)?;
                } else {
                    skip_holder_set(reader, budget)?;
                }
            }
            if reader.read_bool()? {
                skip_sound_event_holder(reader, budget)?;
            }
            if reader.read_bool()? {
                skip_sound_event_holder(reader, budget)?;
            }
            Ok(())
        }
        "attack_range" => {
            for _ in 0..6 {
                let _ = reader.read_f32()?;
            }
            budget.charge_bytes(24)?;
            Ok(())
        }
        "piercing_weapon" => {
            let _kb = reader.read_bool()?;
            let _dismount = reader.read_bool()?;
            if reader.read_bool()? {
                skip_sound_event_holder(reader, budget)?;
            }
            if reader.read_bool()? {
                skip_sound_event_holder(reader, budget)?;
            }
            Ok(())
        }
        "kinetic_weapon" => {
            let _cooldown = reader.read_varint()?;
            let _delay = reader.read_varint()?;
            for _ in 0..3 {
                if reader.read_bool()? {
                    let _max_dur = reader.read_varint()?;
                    let _min_spd = reader.read_f32()?;
                    let _min_rel = reader.read_f32()?;
                }
            }
            let _fwd = reader.read_f32()?;
            let _mult = reader.read_f32()?;
            if reader.read_bool()? {
                skip_sound_event_holder(reader, budget)?;
            }
            if reader.read_bool()? {
                skip_sound_event_holder(reader, budget)?;
            }
            Ok(())
        }
        "swing_animation" | "attack_animation" | "interact_animation" => {
            let _ty = reader.read_varint()?;
            let _dur = reader.read_varint()?;
            Ok(())
        }
        "equippable" => {
            let _slot = reader.read_varint()?;
            skip_sound_event_holder(reader, budget)?;
            if reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
            }
            if reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
            }
            if reader.read_bool()? {
                skip_holder_set(reader, budget)?;
            }
            let _dispensable = reader.read_bool()?;
            let _swappable = reader.read_bool()?;
            let _damage_on_hurt = reader.read_bool()?;
            if proto >= 770 {
                let _equip_on_interact = reader.read_bool()?;
            }
            if proto >= 771 {
                let _can_be_sheared = reader.read_bool()?;
                skip_sound_event_holder(reader, budget)?;
            }
            Ok(())
        }
        "repairable" => skip_holder_set(reader, budget),
        "break_sound" => skip_sound_event_holder(reader, budget),

        // ---- Suspicious Stew / Books / Fireworks ----
        "suspicious_stew_effects" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                let before = reader.remaining();
                let _eff = reader.read_varint()?;
                let _dur = reader.read_varint()?;
                budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
            }
            Ok(())
        }
        "writable_book_content" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                skip_string_budgeted(reader, budget)?;
                if reader.read_bool()? {
                    skip_string_budgeted(reader, budget)?;
                }
            }
            Ok(())
        }
        "written_book_content" => {
            skip_string_budgeted(reader, budget)?;
            if reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
            }
            skip_string_budgeted(reader, budget)?;
            let _gen = reader.read_varint()?;
            let pages = read_checked_len(reader, budget)?;
            for _ in 0..pages {
                budget.charge_nodes(1)?;
                skip_network_nbt_tag(reader, budget)?;
                if reader.read_bool()? {
                    skip_network_nbt_tag(reader, budget)?;
                }
            }
            let _resolved = reader.read_bool()?;
            Ok(())
        }
        "firework_explosion" => skip_firework_explosion(reader, budget),
        "fireworks" => {
            let _flight = reader.read_varint()?;
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                skip_firework_explosion(reader, budget)?;
            }
            Ok(())
        }

        // ---- Trims / Instruments / Jukebox / Banners / Paintings ----
        "trim" => {
            skip_trim_material_holder(reader, proto, budget)?;
            skip_trim_pattern_holder(reader, proto, budget)?;
            if proto < 770 {
                let _show_in_tooltip = reader.read_bool()?;
            }
            Ok(())
        }
        "provides_trim_material" => {
            if proto < 775 {
                if reader.read_bool()? {
                    skip_trim_material_holder(reader, proto, budget)?;
                } else {
                    skip_string_budgeted(reader, budget)?;
                }
            } else {
                skip_trim_material_holder(reader, proto, budget)?;
            }
            Ok(())
        }
        "instrument" => {
            if (770..775).contains(&proto) {
                if reader.read_bool()? {
                    skip_instrument_holder(reader, proto, budget)?;
                } else {
                    skip_string_budgeted(reader, budget)?;
                }
            } else {
                skip_instrument_holder(reader, proto, budget)?;
            }
            Ok(())
        }
        "jukebox_playable" => {
            if proto < 775 {
                if reader.read_bool()? {
                    skip_jukebox_song_holder(reader, budget)?;
                } else {
                    skip_string_budgeted(reader, budget)?;
                }
                if proto < 770 {
                    let _show_in_tooltip = reader.read_bool()?;
                }
            } else {
                skip_jukebox_song_holder(reader, budget)?;
            }
            Ok(())
        }
        "banner_patterns" => {
            let cnt = read_checked_len(reader, budget)?;
            let total_pats = out.banner_patterns.len().saturating_add(cnt);
            if cnt > MAX_DECODED_COMPONENT_ENTRIES || total_pats > MAX_DECODED_COMPONENT_ENTRIES {
                return Err(ProtocolError::InvalidNbt(format!(
                    "banner_patterns count exceeds maximum ({total_pats} > {MAX_DECODED_COMPONENT_ENTRIES})"
                )));
            }
            let reg_names = crate::multiversion::config_phase::banner_patterns_for_protocol(proto);
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                let before_id = reader.remaining();
                let id = reader.read_varint()?;
                budget.charge_bytes(before_id.saturating_sub(reader.remaining()))?;
                let legacy_code: Option<&'static str> = if id == 0 {
                    let asset = read_str_bounded_budgeted(
                        reader,
                        crate::varint::DEFAULT_MAX_STRING_LEN,
                        budget,
                    )?;
                    let code = banner_pattern_modern_to_code(asset);
                    skip_string_budgeted(reader, budget)?;
                    Some(code)
                } else if id > 0 {
                    reg_names
                        .get((id - 1) as usize)
                        .copied()
                        .map(banner_pattern_modern_to_code)
                } else {
                    None
                };
                let before_color = reader.remaining();
                let color = reader.read_varint()?;
                budget.charge_bytes(before_color.saturating_sub(reader.remaining()))?;
                if let Some(code) = legacy_code {
                    let legacy_color = 15i32.saturating_sub(color.clamp(0, 15));
                    out.banner_patterns.push((code.to_string(), legacy_color));
                }
            }
            Ok(())
        }
        "painting/variant" => {
            let id = reader.read_varint()?;
            if id == 0 {
                let _w = reader.read_varint()?;
                let _h = reader.read_varint()?;
                skip_string_budgeted(reader, budget)?;
                if reader.read_bool()? {
                    skip_network_nbt_tag(reader, budget)?;
                }
                if reader.read_bool()? {
                    skip_network_nbt_tag(reader, budget)?;
                }
            }
            Ok(())
        }

        // ---- Profile / Lodestone / BlockState / Bees / Nested Containers ----
        "profile" => {
            let (name_opt, uuid_opt, props) = if proto < 773 {
                read_game_profile(reader, budget)?
            } else {
                let profile = if reader.read_bool()? {
                    let uuid = reader.read_uuid()?;
                    budget.charge_bytes(16)?;
                    let name = read_string_bounded_budgeted(reader, 256, budget)?;
                    let props = read_profile_properties(reader, budget)?;
                    (Some(name), Some(uuid), props)
                } else {
                    read_game_profile(reader, budget)?
                };
                for _ in 0..3 {
                    if reader.read_bool()? {
                        skip_string_budgeted(reader, budget)?;
                    }
                }
                if reader.read_bool()? {
                    let _model = reader.read_bool()?;
                }
                profile
            };
            let mut skull_fields: Vec<(String, NbtValue)> = Vec::new();
            if let Some(n) = name_opt.filter(|s| !s.is_empty()) {
                skull_fields.push(("Name".to_string(), NbtValue::String(n)));
            }
            if let Some(u) = uuid_opt {
                skull_fields.push(("Id".to_string(), NbtValue::String(u.hyphenated().to_string())));
            }
            if !props.is_empty() {
                let mut grouped: Vec<(String, Vec<NbtValue>)> = Vec::new();
                for (pname, pvalue, psig) in props {
                    let mut pfields = vec![("Value".to_string(), NbtValue::String(pvalue))];
                    if let Some(sig) = psig {
                        pfields.push(("Signature".to_string(), NbtValue::String(sig)));
                    }
                    let entry = NbtValue::Compound(pfields);
                    if let Some((_, list)) = grouped.iter_mut().find(|(k, _)| *k == pname) {
                        list.push(entry);
                    } else {
                        grouped.push((pname, vec![entry]));
                    }
                }
                let pmap = grouped
                    .into_iter()
                    .map(|(k, list)| (k, NbtValue::List(list)))
                    .collect();
                skull_fields.push(("Properties".to_string(), NbtValue::Compound(pmap)));
            }
            if !skull_fields.is_empty() {
                out.skull_owner = Some(NbtValue::Compound(skull_fields));
            }
            Ok(())
        }
        "lodestone_tracker" => {
            if reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
                let _pos = reader.read_i64()?;
                budget.charge_bytes(8)?;
            }
            let _tracked = reader.read_bool()?;
            Ok(())
        }
        "block_state" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                skip_string_budgeted(reader, budget)?;
                skip_string_budgeted(reader, budget)?;
            }
            Ok(())
        }
        "bees" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                if proto >= 773 {
                    let before = reader.remaining();
                    let _etype = reader.read_varint()?;
                    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
                }
                skip_network_nbt_tag(reader, budget)?;
                let before_ticks = reader.remaining();
                let _ticks = reader.read_varint()?;
                let _min_ticks = reader.read_varint()?;
                budget.charge_bytes(before_ticks.saturating_sub(reader.remaining()))?;
            }
            Ok(())
        }
        "pot_decorations" => {
            if proto < 777 {
                let cnt = read_checked_len(reader, budget)?;
                for _ in 0..cnt {
                    budget.charge_nodes(1)?;
                    let before = reader.remaining();
                    let _ = reader.read_varint()?;
                    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
                }
            } else {
                for _ in 0..4 {
                    let present = reader.read_bool()?;
                    budget.charge_bytes(1)?;
                    if present {
                        budget.charge_nodes(1)?;
                        skip_item_template_26_1(reader, version, depth, budget)?;
                    }
                }
            }
            Ok(())
        }
        "container" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                if proto >= 775 {
                    let present = reader.read_bool()?;
                    budget.charge_bytes(1)?;
                    if present {
                        skip_item_template_26_1(reader, version, depth, budget)?;
                    }
                } else {
                    let _ = decode_1_20_5_slot_inner(reader, version, false, depth + 1, budget)?;
                }
            }
            Ok(())
        }
        "charged_projectiles" | "bundle_contents" => {
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                budget.charge_nodes(1)?;
                if proto >= 775 {
                    skip_item_template_26_1(reader, version, depth, budget)?;
                } else {
                    let _ = decode_1_20_5_slot_inner(reader, version, false, depth + 1, budget)?;
                }
            }
            Ok(())
        }
        "use_remainder" | "sulfur_cube_content" => {
            budget.charge_nodes(1)?;
            if proto >= 775 {
                skip_item_template_26_1(reader, version, depth, budget)
            } else {
                let _ = decode_1_20_5_slot_inner(reader, version, false, depth + 1, budget)?;
                Ok(())
            }
        }

        // ---- 26.3+ Components ----
        "compostable" => skip_resolvable_int(reader, budget),
        "cooking_fuel" | "brewing_fuel" => {
            skip_resolvable_int(reader, budget)?;
            skip_resolvable_float(reader, budget)
        }
        "mob_visibility" => {
            skip_holder_set(reader, budget)?;
            let _vis = reader.read_f32()?;
            budget.charge_bytes(4)?;
            Ok(())
        }
        "sign_text_front" | "sign_text_back" => {
            for _ in 0..4 {
                skip_network_nbt_tag(reader, budget)?;
            }
            if reader.read_bool()? {
                for _ in 0..4 {
                    skip_network_nbt_tag(reader, budget)?;
                }
            }
            let _color = reader.read_varint()?;
            let _glowing = reader.read_bool()?;
            Ok(())
        }

        other => Err(ProtocolError::InvalidNbt(format!(
            "unsupported 1.20.5+ slot data component '{other}' for protocol {proto}"
        ))),
    }
}

// ===========================================================================
// Data Component Wire-Codec Skipper Helpers
// ===========================================================================

fn skip_holder_set(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    let before = reader.remaining();
    let size_plus_one = reader.read_varint()?;
    if size_plus_one < 0 {
        return Err(ProtocolError::NegativeLength(size_plus_one));
    }
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if size_plus_one == 0 {
        budget.charge_nodes(1)?;
        skip_string_budgeted(reader, budget)?;
    } else {
        let count = (size_plus_one - 1) as usize;
        if count > MAX_ARRAY_LEN {
            return Err(ProtocolError::InvalidNbt(format!(
                "HolderSet length exceeds maximum ({count} > {MAX_ARRAY_LEN})"
            )));
        }
        for _ in 0..count {
            budget.charge_nodes(1)?;
            let elem_before = reader.remaining();
            let _ = reader.read_varint()?;
            budget.charge_bytes(elem_before.saturating_sub(reader.remaining()))?;
        }
    }
    Ok(())
}

fn skip_sound_event_holder(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if id == 0 {
        skip_string_budgeted(reader, budget)?;
        if reader.read_bool()? {
            let _fixed_range = reader.read_f32()?;
            budget.charge_bytes(5)?;
        } else {
            budget.charge_bytes(1)?;
        }
    }
    Ok(())
}

fn read_potion_effect(
    reader: &mut PacketReader<'_>,
    protocol: i32,
    budget: &mut NbtBudget,
) -> Result<Option<ParsedPotionEffect>, ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let effect_id = reader.read_varint()?;
    let amplifier = reader.read_varint()?;
    let duration = reader.read_varint()?;
    let ambient = reader.read_bool()?;
    let show_particles = reader.read_bool()?;
    let show_icon = reader.read_bool()?;
    let has_hidden = reader.read_bool()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if has_hidden {
        skip_potion_effect_data(reader, 1, budget)?;
    }
    Ok(mob_effect_wire_to_legacy(protocol, effect_id).map(|legacy_id| ParsedPotionEffect {
        legacy_id,
        amplifier,
        duration,
        ambient,
        show_particles,
        show_icon,
    }))
}

fn skip_potion_effect(
    reader: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    let before = reader.remaining();
    let _effect_id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    skip_potion_effect_data(reader, depth, budget)
}

fn skip_potion_effect_data(
    reader: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= 32 {
        return Err(ProtocolError::InvalidNbt(
            "potion effect nesting depth exceeded".to_string(),
        ));
    }
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let _amplifier = reader.read_varint()?;
    let _duration = reader.read_varint()?;
    let _ambient = reader.read_bool()?;
    let _show_particles = reader.read_bool()?;
    let _show_icon = reader.read_bool()?;
    let has_hidden = reader.read_bool()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if has_hidden {
        skip_potion_effect_data(reader, depth + 1, budget)?;
    }
    Ok(())
}

fn skip_consume_effect(
    reader: &mut PacketReader<'_>,
    protocol: i32,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let ty = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    match ty {
        0 => {
            // ApplyStatusEffects
            let cnt = read_checked_len(reader, budget)?;
            for _ in 0..cnt {
                skip_potion_effect(reader, 0, budget)?;
            }
            let _prob = reader.read_f32()?;
            budget.charge_bytes(4)?;
            Ok(())
        }
        1 => skip_holder_set(reader, budget), // RemoveEffects
        2 => Ok(()),                          // ClearAllEffects
        3 => {
            // TeleportRandomly
            let _diameter = reader.read_f32()?;
            budget.charge_bytes(4)?;
            if protocol >= 777 {
                let _directional_particles = reader.read_bool()?;
                budget.charge_bytes(1)?;
            }
            Ok(())
        }
        4 => skip_sound_event_holder(reader, budget), // PlaySound
        other => Err(ProtocolError::InvalidNbt(format!(
            "unknown consume effect type {other}"
        ))),
    }
}

fn skip_firework_explosion(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before_shape = reader.remaining();
    let _shape = reader.read_varint()?;
    budget.charge_bytes(before_shape.saturating_sub(reader.remaining()))?;
    let colors = read_checked_len(reader, budget)?;
    for _ in 0..colors {
        budget.charge_nodes(1)?;
        let _ = reader.read_i32()?;
        budget.charge_bytes(4)?;
    }
    let fades = read_checked_len(reader, budget)?;
    for _ in 0..fades {
        budget.charge_nodes(1)?;
        let _ = reader.read_i32()?;
        budget.charge_bytes(4)?;
    }
    let _trail = reader.read_bool()?;
    let _twinkle = reader.read_bool()?;
    budget.charge_bytes(2)?;
    Ok(())
}

fn skip_trim_material_holder(
    reader: &mut PacketReader<'_>,
    protocol: i32,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if id == 0 {
        skip_string_budgeted(reader, budget)?;
        if protocol >= 777 {
            skip_network_nbt_tag(reader, budget)?; // description
        } else {
            let before_hdr = reader.remaining();
            if protocol < 770 {
                let _item = reader.read_varint()?;
            }
            if protocol < 769 {
                let _item_model_index = reader.read_f32()?;
            }
            budget.charge_bytes(before_hdr.saturating_sub(reader.remaining()))?;
            let ov_cnt = read_checked_len(reader, budget)?;
            for _ in 0..ov_cnt {
                budget.charge_nodes(1)?;
                if protocol < 768 {
                    let kb = reader.remaining();
                    let _k = reader.read_varint()?;
                    budget.charge_bytes(kb.saturating_sub(reader.remaining()))?;
                } else {
                    skip_string_budgeted(reader, budget)?;
                }
                skip_string_budgeted(reader, budget)?;
            }
            skip_network_nbt_tag(reader, budget)?; // description
        }
    }
    Ok(())
}

fn skip_trim_pattern_holder(
    reader: &mut PacketReader<'_>,
    protocol: i32,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if id == 0 {
        skip_string_budgeted(reader, budget)?;
        if protocol < 770 {
            let ib = reader.remaining();
            let _item = reader.read_varint()?;
            budget.charge_bytes(ib.saturating_sub(reader.remaining()))?;
        }
        skip_network_nbt_tag(reader, budget)?;
        let _decal = reader.read_bool()?;
        budget.charge_bytes(1)?;
    }
    Ok(())
}

fn skip_instrument_holder(
    reader: &mut PacketReader<'_>,
    protocol: i32,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if id == 0 {
        skip_sound_event_holder(reader, budget)?;
        let before_fields = reader.remaining();
        if protocol < 768 {
            let _use_dur = reader.read_varint()?;
            let _range = reader.read_f32()?;
            budget.charge_bytes(before_fields.saturating_sub(reader.remaining()))?;
        } else {
            let _use_dur = reader.read_f32()?;
            let _range = reader.read_f32()?;
            if protocol >= 777 {
                let _durability_dmg = reader.read_varint()?;
            }
            budget.charge_bytes(before_fields.saturating_sub(reader.remaining()))?;
            skip_network_nbt_tag(reader, budget)?;
        }
    }
    Ok(())
}

fn skip_jukebox_song_holder(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    budget.charge_nodes(1)?;
    let before = reader.remaining();
    let id = reader.read_varint()?;
    budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
    if id == 0 {
        skip_sound_event_holder(reader, budget)?;
        skip_network_nbt_tag(reader, budget)?;
        let before_tail = reader.remaining();
        let _len_secs = reader.read_f32()?;
        let _comp_out = reader.read_varint()?;
        budget.charge_bytes(before_tail.saturating_sub(reader.remaining()))?;
    }
    Ok(())
}

type DecodedProfile = (
    Option<String>,
    Option<Uuid>,
    Vec<(String, String, Option<String>)>,
);

fn read_game_profile(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<DecodedProfile, ProtocolError> {
    let name = if reader.read_bool()? {
        Some(read_string_bounded_budgeted(reader, 256, budget)?)
    } else {
        None
    };
    let uuid = if reader.read_bool()? {
        let u = reader.read_uuid()?;
        budget.charge_bytes(16)?;
        Some(u)
    } else {
        None
    };
    let props = read_profile_properties(reader, budget)?;
    Ok((name, uuid, props))
}

fn read_profile_properties(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<Vec<(String, String, Option<String>)>, ProtocolError> {
    let cnt = read_checked_len(reader, budget)?;
    if cnt > MAX_PROFILE_PROPERTIES {
        return Err(ProtocolError::InvalidNbt(format!(
            "profile properties count {cnt} exceeds maximum {MAX_PROFILE_PROPERTIES}"
        )));
    }
    let mut props = Vec::with_capacity(cnt);
    for _ in 0..cnt {
        budget.charge_nodes(1)?;
        let name = read_string_bounded_budgeted(reader, MAX_PROFILE_PROP_NAME_LEN, budget)?;
        let value = read_string_bounded_budgeted(reader, MAX_PROFILE_PROP_VALUE_LEN, budget)?;
        let sig = if reader.read_bool()? {
            Some(read_string_bounded_budgeted(
                reader,
                MAX_PROFILE_PROP_SIG_LEN,
                budget,
            )?)
        } else {
            None
        };
        props.push((name, value, sig));
    }
    Ok(props)
}

fn skip_block_predicate(
    reader: &mut PacketReader<'_>,
    version: ProtocolVersion,
    depth: usize,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= MAX_COMPONENT_RECURSION {
        return Err(ProtocolError::InvalidNbt(
            "data component nesting depth exceeded".to_string(),
        ));
    }
    budget.charge_nodes(1)?;
    if reader.read_bool()? {
        skip_holder_set(reader, budget)?;
    }
    if reader.read_bool()? {
        let prop_cnt = read_checked_len(reader, budget)?;
        for _ in 0..prop_cnt {
            budget.charge_nodes(1)?;
            skip_string_budgeted(reader, budget)?;
            if reader.read_bool()? {
                skip_string_budgeted(reader, budget)?;
            } else {
                if reader.read_bool()? {
                    skip_string_budgeted(reader, budget)?;
                }
                if reader.read_bool()? {
                    skip_string_budgeted(reader, budget)?;
                }
            }
        }
    }
    if reader.read_bool()? {
        skip_network_nbt_tag(reader, budget)?;
    }
    if version.protocol >= 770 {
        // DataComponentMatchers: exact StructuredData[] + partial DataComponentPredicate[]
        let exact_cnt = read_checked_len(reader, budget)?;
        let mut dummy_dmg = 0i16;
        let mut dummy_nbt = DecodedComponentNbt::default();
        for _ in 0..exact_cnt {
            budget.charge_nodes(1)?;
            let before_cid = reader.remaining();
            let cid = reader.read_varint()?;
            budget.charge_bytes(before_cid.saturating_sub(reader.remaining()))?;
            let Some(cname) = generated::data_component_id_to_name(version.protocol, cid) else {
                return Err(ProtocolError::InvalidNbt(format!(
                    "unknown exact predicate component id {cid}"
                )));
            };
            read_component_by_name(
                reader,
                cname,
                version,
                depth + 1,
                0,
                &mut dummy_dmg,
                &mut dummy_nbt,
                budget,
            )?;
        }
        let partial_cnt = read_checked_len(reader, budget)?;
        for _ in 0..partial_cnt {
            budget.charge_nodes(1)?;
            let before = reader.remaining();
            if version.protocol >= 774 {
                let _is_predicate_type = reader.read_bool()?;
            }
            let _pred_id = reader.read_varint()?;
            budget.charge_bytes(before.saturating_sub(reader.remaining()))?;
            skip_network_nbt_tag(reader, budget)?;
        }
    }
    Ok(())
}

fn skip_resolvable_int(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if reader.read_bool()? {
        let _ = reader.read_i32()?;
        budget.charge_bytes(5)?;
    } else {
        budget.charge_bytes(1)?;
        skip_string_budgeted(reader, budget)?;
    }
    Ok(())
}

fn skip_resolvable_float(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    if reader.read_bool()? {
        let _ = reader.read_f32()?;
        budget.charge_bytes(5)?;
    } else {
        budget.charge_bytes(1)?;
        skip_string_budgeted(reader, budget)?;
    }
    Ok(())
}

fn skip_network_nbt_tag(
    reader: &mut PacketReader<'_>,
    budget: &mut NbtBudget,
) -> Result<(), ProtocolError> {
    let tag_type = reader.read_u8()?;
    budget.charge_bytes(1)?;
    if tag_type == 0 {
        budget.charge_nodes(1)?;
        return Ok(());
    }
    skip_nbt_payload_inline_with_budget(reader, tag_type, 0, budget)
}

// ===========================================================================
// Low-Level NBT Helpers
// ===========================================================================

fn parse_named_root_compound(bytes: &[u8]) -> Option<Vec<(String, NbtValue)>> {
    if bytes.is_empty() || bytes[0] != 0x0A {
        return None;
    }
    // Handle anonymous 2-byte empty network compound `[0x0A, 0x00]` cleanly
    if bytes.len() == 2 && bytes[1] == 0x00 {
        return Some(Vec::new());
    }
    // Prioritize canonical empty-name Named root compound (`0x0A 0x00 0x00 ...`).
    if bytes.len() >= 4 && bytes[1] == 0x00 && bytes[2] == 0x00 {
        let mut reader = PacketReader::new(&bytes[3..]);
        if let Ok(entries) = read_compound_entries(&mut reader, 0) {
            if reader.is_empty() {
                return Some(entries);
            }
        }
    }
    // Try non-empty Named root compound (`0x0A, u16 name_len, valid Modified UTF-8 name, entries, 0x00`).
    if bytes.len() >= 3 {
        let mut reader = PacketReader::new(bytes);
        if reader.read_u8().is_ok() {
            if let Ok(name_len) = reader.read_u16() {
                if let Ok(name_bytes) = reader.read_bytes(name_len as usize) {
                    if crate::varint::decode_modified_utf8(name_bytes).is_ok() {
                        if let Ok(entries) = read_compound_entries(&mut reader, 0) {
                            if reader.is_empty() {
                                return Some(entries);
                            }
                        }
                    }
                }
            }
        }
    }
    // Fall back to Anonymous Network root compound: 0x0A, entries, 0x00
    let mut reader = PacketReader::new(bytes);
    let _ = reader.read_u8().ok()?;
    let entries = read_compound_entries(&mut reader, 0).ok()?;
    if reader.is_empty() {
        Some(entries)
    } else {
        None
    }
}

fn is_damageable_legacy_item(item_id: i16) -> bool {
    matches!(
        item_id,
        256..=259 | 261 | 267..=279 | 283..=286 | 290..=294 | 298..=317 | 346 | 359 | 398
    )
}

fn write_legacy_nbt_for_slot(writer: &mut PacketWriter, nbt: Option<&[u8]>, network_nbt: bool) {
    match nbt {
        None | Some([]) | Some([0x0A, 0x00]) => {
            // Empty / absent compound: treat as no NBT (0x00)
            writer.write_u8(0x00);
        }
        Some(bytes)
            if bytes.len() >= 4
                && bytes[0] == 0x0A
                && bytes[1] == 0x00
                && bytes[2] == 0x00
                && crate::varint::is_valid_named_root_compound(bytes) =>
        {
            if network_nbt {
                writer.write_u8(0x0A);
                writer.write_bytes(&bytes[3..]);
            } else {
                writer.write_bytes(bytes);
            }
        }
        Some(bytes) if crate::varint::is_valid_network_root_compound(bytes) => {
            if network_nbt {
                // Already anonymous network NBT: write directly without slicing!
                writer.write_bytes(bytes);
            } else {
                // Normalize anonymous network NBT to named root compound (0x0A 0x00 0x00 ...)
                writer.write_u8(0x0A);
                writer.write_u16(0);
                writer.write_bytes(&bytes[1..]);
            }
        }
        Some(bytes) if crate::varint::is_valid_named_root_compound(bytes) => {
            if network_nbt {
                // Convert named root TAG_Compound (0x0A, u16 name_len, name...) into anonymous network NBT
                let name_len = u16::from_be_bytes([bytes[1], bytes[2]]) as usize;
                let payload_start = 3 + name_len;
                writer.write_u8(0x0A);
                writer.write_bytes(&bytes[payload_start..]);
            } else {
                writer.write_bytes(bytes);
            }
        }
        Some(_) => writer.write_u8(0x00),
    }
}

fn read_slot_nbt(
    reader: &mut PacketReader<'_>,
    network_nbt: bool,
    budget: &mut NbtBudget,
) -> Result<Option<Vec<u8>>, ProtocolError> {
    let tag_type = reader.read_u8()?;
    if tag_type == 0x00 {
        return Ok(None);
    }
    if tag_type != 0x0A {
        return Err(ProtocolError::InvalidNbt(format!(
            "expected 0x00 or 0x0A for slot NBT, got 0x{tag_type:02X}"
        )));
    }
    budget.charge_bytes(1)?;
    let start_slice = reader.as_slice();
    if !network_nbt {
        let name_len = reader.read_u16()? as usize;
        budget.charge_bytes(name_len.saturating_add(2))?;
        let name_bytes = reader.read_bytes(name_len)?;
        crate::varint::decode_modified_utf8(name_bytes).map_err(ProtocolError::InvalidNbt)?;
    }
    skip_nbt_compound_inline(reader, 0, budget)?;
    let consumed = start_slice.len() - reader.as_slice().len();
    let mut out = Vec::with_capacity(consumed + 3);
    out.push(0x0A);
    if network_nbt {
        out.extend_from_slice(&0u16.to_be_bytes());
    }
    out.extend_from_slice(&start_slice[..consumed]);
    Ok(Some(out))
}

fn skip_nbt_compound_inline(
    reader: &mut PacketReader<'_>,
    depth: usize,
    budget: &mut crate::multiversion::nbt_text::NbtBudget,
) -> Result<(), ProtocolError> {
    if depth >= 128 {
        return Err(ProtocolError::InvalidNbt("NBT depth exceeded".to_string()));
    }
    budget.charge_nodes(1)?;
    loop {
        let child = reader.read_u8()?;
        budget.charge_bytes(1)?;
        if child == 0x00 {
            return Ok(());
        }
        let name_len = reader.read_u16()? as usize;
        budget.charge_bytes(name_len.saturating_add(2))?;
        let name_bytes = reader.read_bytes(name_len)?;
        crate::varint::decode_modified_utf8(name_bytes).map_err(ProtocolError::InvalidNbt)?;
        skip_nbt_payload_inline_with_budget(reader, child, depth + 1, budget)?;
    }
}

#[cfg(test)]
fn skip_nbt_payload_inline(
    reader: &mut PacketReader<'_>,
    tag_type: u8,
    depth: usize,
) -> Result<(), ProtocolError> {
    let mut budget = crate::multiversion::nbt_text::NbtBudget::default();
    skip_nbt_payload_inline_with_budget(reader, tag_type, depth, &mut budget)
}

fn skip_nbt_payload_inline_with_budget(
    reader: &mut PacketReader<'_>,
    tag_type: u8,
    depth: usize,
    budget: &mut crate::multiversion::nbt_text::NbtBudget,
) -> Result<(), ProtocolError> {
    if depth > 128 {
        return Err(ProtocolError::InvalidNbt("NBT depth exceeded".to_string()));
    }
    match tag_type {
        0 => Ok(()),
        1 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(1)?;
            reader.read_bytes(1)?;
            Ok(())
        }
        2 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(2)?;
            reader.read_bytes(2)?;
            Ok(())
        }
        3 | 5 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(4)?;
            reader.read_bytes(4)?;
            Ok(())
        }
        4 | 6 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(8)?;
            reader.read_bytes(8)?;
            Ok(())
        }
        7 => {
            budget.charge_nodes(1)?;
            let len = reader.read_i32()?;
            if len < 0 {
                return Err(ProtocolError::InvalidNbt("negative ByteArray".to_string()));
            }
            let len_usize = len as usize;
            budget.charge_bytes(len_usize.saturating_add(4))?;
            reader.read_bytes(len_usize)?;
            Ok(())
        }
        8 => {
            budget.charge_nodes(1)?;
            let len = reader.read_u16()? as usize;
            budget.charge_bytes(len.saturating_add(2))?;
            let bytes = reader.read_bytes(len)?;
            crate::varint::decode_modified_utf8(bytes).map_err(ProtocolError::InvalidNbt)?;
            Ok(())
        }
        9 => {
            budget.charge_nodes(1)?;
            budget.charge_bytes(5)?;
            let elem = reader.read_u8()?;
            let count = reader.read_i32()?;
            if elem > 12 {
                return Err(ProtocolError::InvalidNbt(format!(
                    "invalid TAG_List element type {elem} (count={count})"
                )));
            }
            if count < 0 {
                return Err(ProtocolError::InvalidNbt("negative List".to_string()));
            }
            if count == 0 {
                return Ok(());
            }
            if elem == 0 {
                return Err(ProtocolError::InvalidNbt(format!(
                    "invalid non-empty TAG_List element type {elem} (count={count})"
                )));
            }
            let count_usize = count as usize;
            if count_usize > budget.nodes_left {
                return Err(ProtocolError::InvalidNbt(
                    "NBT node budget exceeded".to_string(),
                ));
            }
            for _ in 0..count_usize {
                skip_nbt_payload_inline_with_budget(reader, elem, depth + 1, budget)?;
            }
            Ok(())
        }
        10 => skip_nbt_compound_inline(reader, depth, budget),
        11 => {
            budget.charge_nodes(1)?;
            let count = reader.read_i32()?;
            if count < 0 {
                return Err(ProtocolError::InvalidNbt("negative IntArray".to_string()));
            }
            let byte_len = (count as usize)
                .checked_mul(4)
                .ok_or_else(|| ProtocolError::InvalidNbt("IntArray size overflow".to_string()))?;
            budget.charge_bytes(byte_len.saturating_add(4))?;
            reader.read_bytes(byte_len)?;
            Ok(())
        }
        12 => {
            budget.charge_nodes(1)?;
            let count = reader.read_i32()?;
            if count < 0 {
                return Err(ProtocolError::InvalidNbt("negative LongArray".to_string()));
            }
            let byte_len = (count as usize)
                .checked_mul(8)
                .ok_or_else(|| ProtocolError::InvalidNbt("LongArray size overflow".to_string()))?;
            budget.charge_bytes(byte_len.saturating_add(4))?;
            reader.read_bytes(byte_len)?;
            Ok(())
        }
        other => Err(ProtocolError::InvalidNbt(format!("unknown tag {other}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multiversion::nbt_text::decode_chat_component_nbt;

    #[test]
    fn golden_mojang_item_and_data_component_ids() {
        // Real Mojang item registry IDs verified across 1.13..=26.3
        let item_cases: &[(ProtocolVersion, i32, i32, i32, i32, i32, i32)] = &[
            // (ver, red_wool, diamond_sword, iron_ingot, potion, splash_potion, nether_star)
            (ProtocolVersion::V1_13, 96, 488, 477, 624, 753, 705),
            (ProtocolVersion::V1_16_4, 109, 603, 579, 749, 893, 844),
            (ProtocolVersion::V1_20, 194, 797, 770, 957, 1112, 1064),
            (ProtocolVersion::V1_20_6, 216, 837, 810, 998, 1158, 1110),
            (ProtocolVersion::V1_21_4, 223, 869, 842, 1048, 1210, 1161),
            (ProtocolVersion::V1_21_5, 227, 878, 851, 1059, 1221, 1172),
            (ProtocolVersion::V1_21_11, 227, 936, 904, 1121, 1291, 1240),
            (ProtocolVersion::V26_1, 227, 937, 905, 1122, 1292, 1241),
            (ProtocolVersion::V26_2, 254, 964, 932, 1150, 1321, 1270),
            (ProtocolVersion::V26_3, 264, 1050, 1018, 1271, 1442, 1391),
        ];
        for &(ver, red_wool, dsword, iron_ig, pot, splash_pot, nstar) in item_cases {
            assert_eq!(translate_item_id(0, 0, ver), 0, "air {ver}");
            assert_eq!(translate_item_id(1, 0, ver), 1, "stone {ver}");
            assert_eq!(translate_item_id(35, 14, ver), red_wool, "red_wool {ver}");
            assert_eq!(translate_item_id(276, 0, ver), dsword, "diamond_sword {ver}");
            assert_eq!(translate_item_id(276, 12, ver), dsword, "damaged diamond_sword {ver}");
            assert_eq!(translate_item_id(265, 0, ver), iron_ig, "iron_ingot {ver}");
            assert_eq!(translate_item_id(373, 8194, ver), pot, "drinkable potion {ver}");
            assert_eq!(translate_item_id(373, 16385, ver), splash_pot, "splash potion {ver}");
            assert_eq!(translate_item_id(399, 0, ver), nstar, "nether_star {ver}");
        }

        // Exact Mojang Data Component IDs across 766..=777
        assert_eq!(generated::data_component_name_to_id(766, "lore"), Some(7));
        assert_eq!(generated::data_component_name_to_id(767, "lore"), Some(7));
        assert_eq!(generated::data_component_name_to_id(768, "lore"), Some(8));
        assert_eq!(generated::data_component_name_to_id(773, "lore"), Some(8));
        assert_eq!(generated::data_component_name_to_id(774, "lore"), Some(11));
        assert_eq!(generated::data_component_name_to_id(777, "lore"), Some(11));

        assert_eq!(generated::data_component_name_to_id(766, "enchantments"), Some(9));
        assert_eq!(generated::data_component_name_to_id(768, "enchantments"), Some(10));
        assert_eq!(generated::data_component_name_to_id(774, "enchantments"), Some(13));
        assert_eq!(generated::data_component_name_to_id(777, "enchantments"), Some(13));

        assert_eq!(generated::data_component_name_to_id(769, "tooltip_display"), None);
        assert_eq!(generated::data_component_name_to_id(770, "tooltip_display"), Some(15));
        assert_eq!(generated::data_component_name_to_id(773, "tooltip_display"), Some(15));
        assert_eq!(generated::data_component_name_to_id(774, "tooltip_display"), Some(18));
        assert_eq!(generated::data_component_name_to_id(777, "tooltip_display"), Some(18));

        // Exact Mojang attributes & synced enchantments
        assert_eq!(generated::attribute_name_to_id(766, "attack_speed"), Some(4));
        assert_eq!(generated::attribute_name_to_id(775, "attack_speed"), Some(4));
        assert_eq!(generated::attribute_name_to_id(776, "attack_speed"), Some(5));
        assert_eq!(generated::attribute_name_to_id(766, "max_health"), Some(16));
        assert_eq!(generated::attribute_name_to_id(767, "max_health"), Some(18));
        assert_eq!(generated::attribute_name_to_id(771, "max_health"), Some(19));
        assert_eq!(generated::attribute_name_to_id(776, "max_health"), Some(23));
        assert_eq!(generated::synced_enchantment_names(767).len(), 42);
        assert_eq!(generated::synced_enchantment_names(774).len(), 43);
        assert_eq!(generated::enchantment_id_for_protocol(766, 16), Some(13));
        assert_eq!(generated::enchantment_id_for_protocol(767, 16), Some(32));
        assert_eq!(generated::enchantment_id_for_protocol(774, 16), Some(33));
    }

    #[test]
    fn slot_encode_decode_across_all_eras() {
        let items = [
            None,
            Some(ItemStack::new(276, 1, 0)),
            Some(ItemStack::new(35, 64, 14)), // Red wool
            Some(ItemStack::new(264, 12, 0)), // Diamond
            Some(ItemStack::new(322, 2, 1)),  // Enchanted golden apple
            Some(ItemStack::new(398, 1, 4)),  // Carrot on a stick (damageable!)
        ];
        for ver in [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_13,
            ProtocolVersion::V1_13_2,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
            ProtocolVersion::V26_4,
        ] {
            for slot in &items {
                let mut w = PacketWriter::new();
                encode_slot(&mut w, slot, ver);
                let mut r = PacketReader::new(w.as_slice());
                let dec = decode_slot(&mut r, ver).unwrap();
                assert!(r.is_empty(), "trailing bytes for version {ver}");
                if let (Some(orig), Some(got)) = (slot, &dec) {
                    assert_eq!(got.item_id, orig.item_id, "id mismatch on {ver}");
                    assert_eq!(got.count, orig.count, "count mismatch on {ver}");
                    assert_eq!(got.damage, orig.damage, "damage mismatch on {ver}");
                } else {
                    assert_eq!(&dec, slot);
                }
            }
        }
    }

    #[test]
    fn air_item_writes_empty_slot_on_all_versions_including_1_8_9() {
        let air = Some(ItemStack::new(0, 1, 0));

        // 1.8.9 & 1.12.2 must write -1 (0xFF, 0xFF), never item_id=0!
        for ver in [ProtocolVersion::V1_8_9, ProtocolVersion::V1_12_2] {
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &air, ver);
            assert_eq!(w.as_slice(), &(-1i16).to_be_bytes(), "empty slot on {ver}");
        }

        // 1.20.5+ must write VarInt(0)
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V26_3] {
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &air, ver);
            assert_eq!(w.as_slice(), &[0], "empty slot on {ver}");
        }
    }

    #[test]
    fn bedwars_enchanted_sword_and_potions_round_trip_across_all_versions() {
        // Enchanted Sharpness II + Knockback I + Unbreakable + colored display name & lore + HideFlags
        let sword_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("Unbreakable".to_string(), NbtValue::Byte(1)),
                ("HideFlags".to_string(), NbtValue::Int(0x04)),
                ("RepairCost".to_string(), NbtValue::Int(3)),
                (
                    "ench".to_string(),
                    NbtValue::List(vec![
                        NbtValue::Compound(vec![
                            ("id".to_string(), NbtValue::Short(16)), // sharpness
                            ("lvl".to_string(), NbtValue::Short(2)),
                        ]),
                        NbtValue::Compound(vec![
                            ("id".to_string(), NbtValue::Short(19)), // knockback
                            ("lvl".to_string(), NbtValue::Short(1)),
                        ]),
                    ]),
                ),
                (
                    "display".to_string(),
                    NbtValue::Compound(vec![
                        ("Name".to_string(), NbtValue::String("§b§lDiamond Blade".to_string())),
                        (
                            "Lore".to_string(),
                            NbtValue::List(vec![NbtValue::String("§7BedWars Team Upgrade".to_string())]),
                        ),
                    ]),
                ),
                ("bw_kit".to_string(), NbtValue::Int(7)),
            ],
        );
        let sword = Some(ItemStack {
            item_id: 276,
            count: 1,
            damage: 5,
            nbt_bytes: Some(sword_nbt),
        });

        // Drinkable Speed II potion (8226) + Splash Healing II potion (16421 = 0x4025)
        let speed_pot = Some(ItemStack::new(373, 1, 8226));
        let splash_heal = Some(ItemStack::new(373, 1, 16421));

        let versions = [
            ProtocolVersion::V1_8_9,
            ProtocolVersion::V1_12_2,
            ProtocolVersion::V1_16_4,
            ProtocolVersion::V1_20_4,
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_3,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
        ];

        for ver in versions {
            // Sword round-trip
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &sword, ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "sword trailing bytes on {ver}");
            assert_eq!(dec.item_id, 276, "sword id on {ver}");
            assert_eq!(dec.damage, 5, "sword damage on {ver}");
            let entries = parse_named_root_compound(dec.nbt_bytes.as_deref().unwrap()).unwrap();
            assert!(
                entries.iter().any(|(k, _)| k == "ench"),
                "sword ench preserved on {ver}: {entries:?}"
            );
            assert!(
                entries.iter().any(|(k, _)| k == "Unbreakable"),
                "sword Unbreakable preserved on {ver}"
            );

            // Drinkable speed potion round-trip
            let mut wp = PacketWriter::new();
            encode_slot(&mut wp, &speed_pot, ver);
            let mut rp = PacketReader::new(wp.as_slice());
            let dec_p = decode_slot(&mut rp, ver).unwrap().unwrap();
            assert!(rp.is_empty(), "speed pot trailing bytes on {ver}");
            assert_eq!(dec_p.item_id, 373, "speed pot id on {ver}");
            assert_eq!(dec_p.damage, 8226, "speed pot damage on {ver}");

            // Splash healing II potion round-trip
            let mut ws = PacketWriter::new();
            encode_slot(&mut ws, &splash_heal, ver);
            let mut rs = PacketReader::new(ws.as_slice());
            let dec_s = decode_slot(&mut rs, ver).unwrap().unwrap();
            assert!(rs.is_empty(), "splash pot trailing bytes on {ver}");
            assert_eq!(dec_s.item_id, 373, "splash pot id on {ver}");
            assert_eq!(dec_s.damage, 16421, "splash pot damage on {ver}");
        }
    }

    #[test]
    fn decode_untrusted_slot_handles_known_and_unknown_length_prefixed_components() {
        for ver in [
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_3,
        ] {
            let mut w = PacketWriter::new();
            w.write_varint(1); // count
            w.write_varint(translate_item_id(276, 0, ver)); // diamond_sword
            w.write_varint(3); // 3 added components: damage, unknown future id 9999, unbreakable
            w.write_varint(0); // 0 removed

            // 1. damage (length-prefixed)
            let dmg_id = generated::data_component_name_to_id(ver.protocol, "damage").unwrap();
            let mut dmg_payload = PacketWriter::new();
            dmg_payload.write_varint(17);
            w.write_varint(dmg_id);
            w.write_byte_array(dmg_payload.as_slice());

            // 2. unknown future component ID 9999 with arbitrary bytes
            w.write_varint(9999);
            w.write_byte_array(&[0xDE, 0xAD, 0xBE, 0xEF, 0x42]);

            // 3. unbreakable (0-byte payload on 1.21.5+)
            let unb_id = generated::data_component_name_to_id(ver.protocol, "unbreakable").unwrap();
            w.write_varint(unb_id);
            w.write_varint(0);

            // Trailing sentinel byte to verify exact cursor alignment
            w.write_u8(0xAA);

            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_untrusted_slot(&mut r, ver).unwrap().unwrap();
            assert_eq!(dec.item_id, 276);
            assert_eq!(dec.damage, 17);
            let entries = parse_named_root_compound(dec.nbt_bytes.as_deref().unwrap()).unwrap();
            assert!(entries.iter().any(|(k, _)| k == "Unbreakable"));
            assert_eq!(r.read_u8().unwrap(), 0xAA);
            assert!(r.is_empty());
        }
    }

    #[test]
    fn skip_nbt_payload_inline_rejects_invalid_tag_list_end_with_nonzero_count() {
        let mut bad = PacketWriter::new();
        bad.write_u8(0x00); // TAG_End element type
        bad.write_i32(3); // non-zero count!
        let mut r = PacketReader::new(bad.as_slice());
        assert!(matches!(
            skip_nbt_payload_inline(&mut r, 9, 0),
            Err(ProtocolError::InvalidNbt(_))
        ));

        // Empty list with TAG_End is valid
        let mut ok = PacketWriter::new();
        ok.write_u8(0x00);
        ok.write_i32(0);
        let mut r2 = PacketReader::new(ok.as_slice());
        assert!(skip_nbt_payload_inline(&mut r2, 9, 0).is_ok());
    }

    #[test]
    fn all_127_vanilla_data_components_are_dispatched_across_766_to_777() {
        for proto in 766..=777 {
            let ver = ProtocolVersion { protocol: proto };
            let mut id = 0;
            while let Some(name) = generated::data_component_id_to_name(proto, id) {
                let mut empty = PacketReader::new(&[]);
                let mut dmg = 0i16;
                let mut out = DecodedComponentNbt::default();
                let mut budget = NbtBudget::default();
                let res = read_component_by_name(
                    &mut empty,
                    name,
                    ver,
                    0,
                    1,
                    &mut dmg,
                    &mut out,
                    &mut budget,
                );
                match res {
                    Ok(()) | Err(ProtocolError::UnexpectedEof) => {}
                    Err(other) => panic!(
                        "component '{name}' (id={id}, proto={proto}) returned unexpected error: {other:?}"
                    ),
                }
                id += 1;
            }
            assert!(id >= 56, "proto {proto} should have >= 56 components, got {id}");
        }
    }

    #[test]
    fn generated_registries_and_update_tags_invariants() {
        // Entity type IDs (armor_stand object kind 78, player, fishing_bobber)
        for proto in [393, 477, 754, 764, 766, 770, 774, 775, 776, 777] {
            let armor = generated::entity_type_by_name(proto, "armor_stand").unwrap();
            assert_eq!(generated::object_type_to_wire(proto, 78), armor, "armor_stand {proto}");
            assert!(generated::player_entity_type_id(proto) > 0);
            assert!(generated::fishing_bobber_entity_type_id(proto) > 0);
            assert!(generated::particle_by_name(proto, "explosion").is_some());
            assert!(generated::particle_by_name(proto, "explosion_emitter").is_some());
            assert!(generated::particle_by_name(proto, "poof").is_some());
        }

        // Mob effects: 1-based through 763, 0-based from 764+
        assert_eq!(generated::mob_effect_to_wire(393, 1), 1);
        assert_eq!(generated::mob_effect_to_wire(763, 1), 1);
        assert_eq!(generated::mob_effect_to_wire(764, 1), 0);
        assert_eq!(generated::mob_effect_to_wire(777, 1), 0);

        // Menus: crafter_3x3 inserted at 765 shifts anvil 7 -> 8
        assert_eq!(generated::menu_by_name(764, "anvil"), Some(7));
        assert_eq!(generated::menu_by_name(765, "anvil"), Some(8));
        assert_eq!(generated::menu_by_name(777, "anvil"), Some(8));

        // UpdateTags (764..=777)
        for proto in [764, 766, 770, 774, 775, 776, 777] {
            assert_eq!(generated::fluid_tag_ids(proto, "water").len(), 2);
            assert_eq!(generated::fluid_tag_ids(proto, "lava").len(), 2);
            assert!(!generated::block_tag_ids(proto, "climbable").is_empty());
            assert!(!generated::block_tag_ids(proto, "infiniburn_overworld").is_empty());
            assert_eq!(generated::block_tag_ids(proto, "beds").len(), 16);
            assert_eq!(generated::block_tag_ids(proto, "wool").len(), 16);
        }
    }

    const ALL_TEST_PROTOCOLS: [i32; 24] = [
        47, 107, 316, 340, 393, 404, 477, 735, 754, 763, 764, 765, 766, 767, 768, 769, 770, 773,
        774, 775, 776, 777, 778, 779,
    ];

    #[test]
    fn display_name_lore_chinese_reset_non_italic_and_hex_downgrade_all_versions() {
        use a05777mc_types::ChatColor;

        // JSON array, quoted string, and object inputs all default italic=false when absent.
        for raw_json in [
            r#"{"text":"Obj"}"#,
            r#"["Head",{"text":"Tail","color":"red"}]"#,
            r#""Quoted""#,
        ] {
            let c = legacy_item_text_component(raw_json);
            assert_eq!(c.italic, Some(false), "expected italic=false for {raw_json}");
        }

        let sword = ItemStack::new(276, 1, 0).with_display(
            "§b§l钻石剑 §r强化版",
            ["基础物品说明", "§a攻击 §r普通白色", "§x§f§f§a§a§0§0烈焰金光"],
        );
        let hex_named = ItemStack::new(276, 1, 0).with_display_name("§x§f§f§a§a§0§0黄金之刃");

        for proto in ALL_TEST_PROTOCOLS {
            let ver = ProtocolVersion { protocol: proto };

            // 1. Inspect exact wire payloads on 1.13..=1.20.4 and 1.20.5..=26.4
            if (393..=765).contains(&proto) {
                let raw_nbt = translate_nbt_1_13_to_1_20_4(&sword, ver).unwrap();
                let entries = parse_named_root_compound(&raw_nbt).unwrap();
                let (_, NbtValue::Compound(disp)) =
                    entries.iter().find(|(k, _)| k == "display").unwrap()
                else {
                    panic!("missing display on {ver}");
                };
                let name_json = disp
                    .iter()
                    .find_map(|(k, v)| match (k.as_str(), v) {
                        ("Name", NbtValue::String(s)) => Some(s.as_str()),
                        _ => None,
                    })
                    .unwrap();
                let name_comp = ChatComponent::from_json_str(name_json).unwrap();
                assert_eq!(name_comp.italic, Some(false), "name italic on {ver}");
                assert_eq!(name_comp.to_plain_text(), "钻石剑 强化版");
                assert_eq!(
                    name_comp.extra[1].color,
                    Some(ChatColor::White),
                    "§r segment must be explicit white on {ver}"
                );
                assert_eq!(name_comp.extra[1].italic, Some(false));

                if proto >= 477 {
                    let lore_list = disp
                        .iter()
                        .find_map(|(k, v)| match (k.as_str(), v) {
                            ("Lore", NbtValue::List(l)) => Some(l),
                            _ => None,
                        })
                        .unwrap();
                    assert_eq!(lore_list.len(), 3);
                    let NbtValue::String(ref l0) = lore_list[0] else {
                        panic!("lore[0] string");
                    };
                    let c0 = ChatComponent::from_json_str(l0).unwrap();
                    assert_eq!(c0.text.as_deref(), Some("基础物品说明"));
                    assert_eq!(c0.italic, Some(false), "lore[0] italic on {ver}");
                    assert_eq!(
                        c0.color,
                        Some(ChatColor::White),
                        "uncolored lore[0] must be explicit white on {ver}"
                    );

                    let NbtValue::String(ref l1) = lore_list[1] else {
                        panic!("lore[1] string");
                    };
                    let c1 = ChatComponent::from_json_str(l1).unwrap();
                    assert_eq!(c1.extra[1].color, Some(ChatColor::White));
                    assert_eq!(c1.extra[1].italic, Some(false));

                    let NbtValue::String(ref l2) = lore_list[2] else {
                        panic!("lore[2] string");
                    };
                    if proto < 735 {
                        assert!(
                            l2.contains(r#""color":"gold""#) && !l2.contains('#'),
                            "pre-1.16 lore hex must downgrade on {ver}: {l2}"
                        );
                    } else {
                        assert!(
                            l2.contains(r##""color":"#ffaa00""##),
                            "1.16+ lore hex must stay #ffaa00 on {ver}: {l2}"
                        );
                    }
                }

                // Also verify hex color downgrade in display.Name on 1.13..=1.15.2 (< 735)
                let hex_nbt = translate_nbt_1_13_to_1_20_4(&hex_named, ver).unwrap();
                let hex_entries = parse_named_root_compound(&hex_nbt).unwrap();
                let (_, NbtValue::Compound(hdisp)) =
                    hex_entries.iter().find(|(k, _)| k == "display").unwrap()
                else {
                    panic!("missing hex display");
                };
                let hname = hdisp
                    .iter()
                    .find_map(|(k, v)| match (k.as_str(), v) {
                        ("Name", NbtValue::String(s)) => Some(s.as_str()),
                        _ => None,
                    })
                    .unwrap();
                if proto < 735 {
                    assert!(
                        hname.contains(r#""color":"gold""#) && !hname.contains('#'),
                        "pre-1.16 name hex must downgrade on {ver}: {hname}"
                    );
                } else {
                    assert!(
                        hname.contains(r##""color":"#ffaa00""##),
                        "1.16+ name hex must stay #ffaa00 on {ver}: {hname}"
                    );
                }
            } else if proto >= 766 {
                let comps = encode_1_20_5_components(&sword, ver);
                let cname_id = generated::data_component_name_to_id(proto, "custom_name").unwrap();
                let lore_id = generated::data_component_name_to_id(proto, "lore").unwrap();
                let (_, cname_bytes) = comps.iter().find(|(id, _)| *id == cname_id).unwrap();
                let cname = decode_chat_component_nbt(&mut PacketReader::new(cname_bytes)).unwrap();
                assert_eq!(cname.italic, Some(false), "1.20.5+ custom_name italic on {ver}");
                assert_eq!(cname.to_plain_text(), "钻石剑 强化版");
                assert_eq!(cname.extra[1].color, Some(ChatColor::White));
                assert_eq!(cname.extra[1].italic, Some(false));

                let (_, lore_bytes) = comps.iter().find(|(id, _)| *id == lore_id).unwrap();
                let mut lr = PacketReader::new(lore_bytes);
                assert_eq!(lr.read_varint().unwrap(), 3);
                let lc0 = decode_chat_component_nbt(&mut lr).unwrap();
                assert_eq!(lc0.text.as_deref(), Some("基础物品说明"));
                assert_eq!(lc0.color, Some(ChatColor::White));
                assert_eq!(lc0.italic, Some(false));
                let lc1 = decode_chat_component_nbt(&mut lr).unwrap();
                assert_eq!(lc1.extra[1].color, Some(ChatColor::White));
                assert_eq!(lc1.extra[1].italic, Some(false));
                let lc2 = decode_chat_component_nbt(&mut lr).unwrap();
                assert_eq!(lc2.text.as_deref(), Some("烈焰金光"));
                assert_eq!(lc2.hex_color.as_deref(), Some("#ffaa00"));
                assert_eq!(lc2.italic, Some(false));
                assert!(lr.is_empty());
            }

            // 2. Full slot encode -> decode round-trip across every version
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(sword.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "trailing bytes on {ver}");
            assert_eq!(dec.item_id, 276);
            let dec_name = dec.display_name().unwrap();
            assert!(
                dec_name.contains("钻石剑 ") && dec_name.contains("强化版"),
                "round-trip Chinese name on {ver}: {dec_name}"
            );
            let dec_lore = dec.lore();
            assert_eq!(dec_lore.len(), 3, "lore count on {ver}");
            assert!(dec_lore[0].contains("基础物品说明"));
            assert!(dec_lore[1].contains("攻击 ") && dec_lore[1].contains("普通白色"));
            if proto >= 477 {
                // Hex #ffaa00 must convert to legacy gold (§6), never dropped!
                assert_eq!(dec_lore[2], "§6烈焰金光", "hex downgrade on decode for {ver}");
            }
        }
    }

    #[test]
    fn bed_damage_clamp_and_colored_beds_across_all_versions() {
        for &(damage, label) in &[(14i16, "red"), (3, "light_blue"), (4, "yellow")] {
            let bed = Some(ItemStack::new(355, 1, damage));

            // 1.8.9, 1.9, 1.11.2 (< 335): damage MUST clamp to 0
            for proto in [47, 107, 316] {
                let ver = ProtocolVersion { protocol: proto };
                let mut w = PacketWriter::new();
                encode_slot(&mut w, &bed, ver);
                let mut r = PacketReader::new(w.as_slice());
                let dec = decode_slot(&mut r, ver).unwrap().unwrap();
                assert!(r.is_empty());
                assert_eq!(dec.item_id, 355);
                assert_eq!(dec.damage, 0, "{label} bed must clamp to 0 on {ver}");
            }

            // 1.12, 1.12.2 (335..=340): colored beds exist on wire; red bed (14) reverses to canonical 0
            for proto in [335, 340] {
                let ver = ProtocolVersion { protocol: proto };
                let mut w = PacketWriter::new();
                encode_slot(&mut w, &bed, ver);
                let mut wr = PacketReader::new(w.as_slice());
                let raw_wire = wr.read_slot().unwrap().unwrap();
                assert!(wr.is_empty());
                assert_eq!(raw_wire.item_id, 355);
                assert_eq!(raw_wire.damage, damage, "{label} bed must preserve wire damage on {ver}");
                let mut r = PacketReader::new(w.as_slice());
                let dec = decode_slot(&mut r, ver).unwrap().unwrap();
                assert!(r.is_empty());
                assert_eq!(dec.item_id, 355);
                let expected_dec_dmg = if damage == 14 { 0 } else { damage };
                assert_eq!(
                    dec.damage, expected_dec_dmg,
                    "{label} bed must decode to canonical damage on {ver}"
                );
            }

            // 1.13..=26.4 (393..=778): exact Mojang colored bed item IDs
            // Note: canonical 1.8.9 bed (355:0) is red_bed, so 355:14 maps to red_bed and decodes
            // back to canonical (355, 0); light_blue (3) and yellow (4) are distinct & exact.
            for &proto in ALL_TEST_PROTOCOLS.iter().filter(|&&p| p >= 393) {
                let ver = ProtocolVersion { protocol: proto };
                let red_id = translate_item_id(355, 14, ver);
                let canon_red_id = translate_item_id(355, 0, ver);
                let light_blue_id = translate_item_id(355, 3, ver);
                let yellow_id = translate_item_id(355, 4, ver);
                assert_eq!(red_id, canon_red_id, "355:14 must map to red_bed on {ver}");
                assert_ne!(light_blue_id, red_id, "light_blue_bed != red_bed on {ver}");
                assert_ne!(yellow_id, red_id, "yellow_bed != red_bed on {ver}");
                assert_ne!(light_blue_id, yellow_id, "light_blue_bed != yellow_bed on {ver}");
                assert_eq!(light_blue_id + 1, yellow_id, "contiguous Mojang bed order on {ver}");
                assert_eq!(light_blue_id + 11, red_id, "contiguous Mojang bed order on {ver}");

                let mut w = PacketWriter::new();
                encode_slot(&mut w, &bed, ver);
                let mut r = PacketReader::new(w.as_slice());
                let dec = decode_slot(&mut r, ver).unwrap().unwrap();
                assert!(r.is_empty());
                assert_eq!(dec.item_id, 355, "{label} bed id on {ver}");
                let expected_dec_dmg = if damage == 14 { 0 } else { damage };
                assert_eq!(dec.damage, expected_dec_dmg, "{label} bed damage on {ver}");
            }
        }
    }

    #[test]
    fn dream_defender_and_spawn_egg_translation_1_8_to_1_12() {
        let golem_egg = Some(ItemStack::new(383, 1, 99));

        // 1.8.9: wire damage 56 (Ghast)
        let mut w = PacketWriter::new();
        encode_slot(&mut w, &golem_egg, ProtocolVersion::V1_8_9);
        let dec_47 = decode_slot(&mut PacketReader::new(w.as_slice()), ProtocolVersion::V1_8_9)
            .unwrap()
            .unwrap();
        assert_eq!(dec_47.damage, 56);

        // 1.9 (107): EntityTag.id = "Ghast"; 1.11.2 (316) & 1.12.2 (340): "minecraft:ghast"
        for (ver, expected_id) in [
            (ProtocolVersion::V1_9, "Ghast"),
            (ProtocolVersion::V1_11_2, "minecraft:ghast"),
            (ProtocolVersion::V1_12_2, "minecraft:ghast"),
        ] {
            w.clear();
            encode_slot(&mut w, &golem_egg, ver);
            let raw_slot = PacketReader::new(w.as_slice()).read_slot().unwrap().unwrap();
            assert_eq!(raw_slot.damage, 0);
            let nbt = parse_named_root_compound(raw_slot.nbt_bytes.as_deref().unwrap()).unwrap();
            let (_, NbtValue::Compound(ent)) =
                nbt.iter().find(|(k, _)| k == "EntityTag").unwrap()
            else {
                panic!("missing EntityTag on {ver}");
            };
            assert!(
                ent.iter()
                    .any(|(k, v)| k == "id" && *v == NbtValue::String(expected_id.to_string())),
                "expected EntityTag.id={expected_id} on {ver}, got {ent:?}"
            );
        }

        // Standard spawn eggs round-trip cleanly via reverse_slot_1_9_to_1_12
        for ver in [
            ProtocolVersion::V1_9,
            ProtocolVersion::V1_11_2,
            ProtocolVersion::V1_12_2,
        ] {
            for mob_id in [50i16, 56, 60, 90, 120] {
                let egg = Some(ItemStack::new(383, 1, mob_id));
                w.clear();
                encode_slot(&mut w, &egg, ver);
                let mut r = PacketReader::new(w.as_slice());
                let dec = decode_slot(&mut r, ver).unwrap().unwrap();
                assert!(r.is_empty());
                assert_eq!(dec.item_id, 383);
                assert_eq!(dec.damage, mob_id, "spawn egg {mob_id} round-trip on {ver}");
                assert_eq!(dec.nbt_bytes, None);
            }
        }
    }

    #[test]
    fn custom_potion_effects_round_trip_and_wire_format_all_versions() {
        use a05777mc_types::CustomPotionEffect;

        let effects = [
            CustomPotionEffect::new(1, 1, 900),  // Speed II 45s
            CustomPotionEffect::new(8, 4, 900),  // Jump V 45s
            CustomPotionEffect::new(14, 0, 600), // Invisibility 30s
        ];
        let mut potion = ItemStack::new(373, 1, 8226)
            .with_display("§b综合增益药水", ["§7速度 II + 跳跃 V + 隐身"])
            .with_custom_potion_effects(&effects);
        // Attach CustomPotionColor too to verify round-trip
        let mut entries = parse_named_root_compound(potion.nbt_bytes.as_deref().unwrap()).unwrap();
        entries.push(("CustomPotionColor".to_string(), NbtValue::Int(0x33CCFF)));
        potion.nbt_bytes = Some(NbtValue::encode_named_compound("", &entries));

        for proto in [47, 340, 754, 764, 765, 766, 769, 770, 774, 778] {
            let ver = ProtocolVersion { protocol: proto };

            // Inspect wire format on 1.20.2-1.20.4 (764..=765)
            if (764..=765).contains(&proto) {
                let raw_nbt = translate_nbt_1_13_to_1_20_4(&potion, ver).unwrap();
                let nbt = parse_named_root_compound(&raw_nbt).unwrap();
                assert!(
                    !nbt.iter().any(|(k, _)| k == "CustomPotionEffects"),
                    "764+ must not emit legacy CustomPotionEffects key"
                );
                let (_, NbtValue::List(eff_list)) =
                    nbt.iter().find(|(k, _)| k == "custom_potion_effects").unwrap()
                else {
                    panic!("missing custom_potion_effects on {ver}");
                };
                assert_eq!(eff_list.len(), 3);
                let parsed: Vec<ParsedPotionEffect> =
                    eff_list.iter().filter_map(parse_potion_effect_nbt).collect();
                assert_eq!(parsed[0].legacy_id, 1);
                assert_eq!(parsed[0].amplifier, 1);
                assert_eq!(parsed[0].duration, 900);
                assert_eq!(parsed[1].legacy_id, 8);
                assert_eq!(parsed[1].amplifier, 4);
                assert_eq!(parsed[2].legacy_id, 14);
                assert_eq!(parsed[2].duration, 600);
            }

            // Inspect wire format on 1.20.5+ (>= 766): MUST be in potion_contents, NOT custom_data!
            if proto >= 766 {
                let comps = encode_1_20_5_components(&potion, ver);
                let pot_cid =
                    generated::data_component_name_to_id(proto, "potion_contents").unwrap();
                let custom_cid =
                    generated::data_component_name_to_id(proto, "custom_data").unwrap();
                assert!(
                    comps.iter().any(|(id, _)| *id == pot_cid),
                    "expected potion_contents on {ver}"
                );
                assert!(
                    !comps.iter().any(|(id, _)| *id == custom_cid),
                    "CustomPotionEffects must not leak into custom_data on {ver}"
                );
            }

            // Full encode -> decode round-trip
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(potion.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "trailing bytes on {ver}");
            assert_eq!(dec.item_id, 373);
            assert_eq!(dec.damage, 8226);

            let dec_entries = parse_named_root_compound(dec.nbt_bytes.as_deref().unwrap()).unwrap();
            assert!(
                dec_entries
                    .iter()
                    .any(|(k, v)| k == "CustomPotionColor" && *v == NbtValue::Int(0x33CCFF)),
                "CustomPotionColor round-trip on {ver}"
            );
            let (_, NbtValue::List(dec_effs)) = dec_entries
                .iter()
                .find(|(k, _)| k == "CustomPotionEffects")
                .unwrap_or_else(|| panic!("missing CustomPotionEffects after decode on {ver}"))
            else {
                panic!("CustomPotionEffects not a list");
            };
            assert_eq!(dec_effs.len(), 3, "effect count on {ver}");
            let parsed: Vec<ParsedPotionEffect> =
                dec_effs.iter().filter_map(parse_potion_effect_nbt).collect();
            assert_eq!(
                parsed
                    .iter()
                    .map(|e| (e.legacy_id, e.amplifier, e.duration))
                    .collect::<Vec<_>>(),
                vec![(1, 1, 900), (8, 4, 900), (14, 0, 600)],
                "decoded effects mismatch on {ver}"
            );
        }
    }

    #[test]
    fn hide_flags_766_to_778_preserves_custom_name_and_lore() {
        use a05777mc_types::hide_flags;

        let all_hidden_sword = ItemStack::new(276, 1, 0)
            .with_display("§e商店展示剑", ["§7点击购买"])
            .with_enchants(&[(16, 1)])
            .with_unbreakable(true)
            .with_hide_flags(hide_flags::ALL);

        let all_hidden_helmet = ItemStack::new(310, 1, 0)
            .with_display_name("§b钻石头盔")
            .with_hide_flags(hide_flags::ALL);

        let attr_only_compass = ItemStack::new(345, 1, 0)
            .with_display_name("§a菜单指南针")
            .with_hide_flags(hide_flags::ATTRIBUTES);

        let explicit_attr_sword = ItemStack::new(276, 1, 0).with_nbt(
            NbtValue::encode_named_compound(
                "",
                &[
                    ("HideFlags".to_string(), NbtValue::Int(hide_flags::ATTRIBUTES)),
                    ("AttributeModifiers".to_string(), NbtValue::List(Vec::new())),
                ],
            ),
        );

        for proto in [766, 767, 768, 769, 770, 773, 774, 775, 776, 777, 778, 779] {
            let ver = ProtocolVersion { protocol: proto };
            let comps = encode_1_20_5_components(&all_hidden_sword, ver);

            let cname_id = generated::data_component_name_to_id(proto, "custom_name").unwrap();
            let lore_id = generated::data_component_name_to_id(proto, "lore").unwrap();
            assert!(comps.iter().any(|(id, _)| *id == cname_id), "custom_name kept on {ver}");
            assert!(comps.iter().any(|(id, _)| *id == lore_id), "lore kept on {ver}");

            if proto < 770 {
                // MUST NEVER emit hide_tooltip (which hides custom_name and lore too!)
                if let Some(ht_id) = generated::data_component_name_to_id(proto, "hide_tooltip") {
                    assert!(
                        !comps.iter().any(|(id, _)| *id == ht_id),
                        "HideFlags=0x7F must NOT emit hide_tooltip on {ver}"
                    );
                }
                let attr_id =
                    generated::data_component_name_to_id(proto, "attribute_modifiers").unwrap();
                // Armor/weapons WITHOUT explicit AttributeModifiers NBT must NOT emit an empty
                // attribute_modifiers component on 766..=769 (it wipes default armor/damage!).
                assert!(
                    !comps.iter().any(|(id, _)| *id == attr_id),
                    "sword must NOT emit empty attribute_modifiers on {ver}"
                );
                let helmet_comps = encode_1_20_5_components(&all_hidden_helmet, ver);
                assert!(
                    !helmet_comps.iter().any(|(id, _)| *id == attr_id),
                    "armor must NOT emit empty attribute_modifiers on {ver}"
                );
                // Non-armor/non-weapon items still emit empty attribute_modifiers(show_in_tooltip=false)
                let compass_comps = encode_1_20_5_components(&attr_only_compass, ver);
                let (_, attr_payload) = compass_comps
                    .iter()
                    .find(|(id, _)| *id == attr_id)
                    .expect("non-weapon HideFlags & 0x02 must emit attribute_modifiers on 766..=769");
                assert_eq!(attr_payload, &[0x00, 0x00]); // count=0, show_in_tooltip=false
                // Explicit AttributeModifiers NBT on a weapon still allows attribute_modifiers component
                let explicit_comps = encode_1_20_5_components(&explicit_attr_sword, ver);
                assert!(
                    explicit_comps.iter().any(|(id, _)| *id == attr_id),
                    "explicit AttributeModifiers NBT must still allow attribute_modifiers on {ver}"
                );
                let add_id =
                    generated::data_component_name_to_id(proto, "hide_additional_tooltip").unwrap();
                assert!(comps.iter().any(|(id, _)| *id == add_id));
            } else {
                let td_id = generated::data_component_name_to_id(proto, "tooltip_display").unwrap();
                let (_, td_payload) = comps.iter().find(|(id, _)| *id == td_id).unwrap();
                let mut tr = PacketReader::new(td_payload);
                if ver.uses_26_4_tooltip_display_split_lines() {
                    assert!(
                        !tr.read_bool().unwrap(),
                        "26.4+ tooltip_display.split_lines must be false"
                    );
                }
                assert!(!tr.read_bool().unwrap(), "tooltip_display.hide_tooltip must be false");
                assert!(tr.read_varint().unwrap() >= 7);
            }

            // Round-trip HideFlags::ATTRIBUTES (0x02) on non-weapon item across all 766..=778
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(attr_only_compass.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty());
            assert_eq!(dec.display_name().as_deref(), Some("§a菜单指南针"));
            assert_eq!(
                dec.hide_flags().unwrap_or(0) & hide_flags::ATTRIBUTES,
                hide_flags::ATTRIBUTES,
                "HideFlags ATTRIBUTES must round-trip on {ver}"
            );
        }
    }

    #[test]
    fn leather_color_filled_map_resilient_nbt_and_enchant_clamp() {
        // 1. Leather armor RGB round-trip across ALL 23 protocols
        let helmet = ItemStack::new(298, 1, 0)
            .with_display_name("§c红队头盔")
            .with_leather_color(0xE53935);
        for proto in ALL_TEST_PROTOCOLS {
            let ver = ProtocolVersion { protocol: proto };
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(helmet.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "trailing bytes on {ver}");
            assert_eq!(dec.item_id, 298);
            assert_eq!(dec.leather_color(), Some(0xE53935), "leather RGB on {ver}");
        }

        // 2. Filled Map (358) damage -> `map` (1.13..=1.20.4) / `map_id` (1.20.5+) round-trip
        let map_item = Some(ItemStack::new(358, 1, 42));
        for proto in [47, 340, 393, 754, 765, 766, 770, 778] {
            let ver = ProtocolVersion { protocol: proto };
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &map_item, ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "map trailing bytes on {ver}");
            assert_eq!(dec.item_id, 358);
            assert_eq!(dec.damage, 42, "filled map id round-trip on {ver}");
        }

        // 3. Resilient parse_named_root_compound + write_legacy_nbt_for_slot on anonymous network NBT
        let net_nbt = NbtValue::encode_network_compound(&[
            ("Unbreakable".to_string(), NbtValue::Byte(1)),
            ("RepairCost".to_string(), NbtValue::Int(5)),
        ]);
        let parsed = parse_named_root_compound(&net_nbt).expect("fallback to network root");
        assert_eq!(parsed.len(), 2);

        let mut w_net = PacketWriter::new();
        write_legacy_nbt_for_slot(&mut w_net, Some(&net_nbt), true);
        assert_eq!(w_net.as_slice(), net_nbt.as_slice());

        let mut w_named = PacketWriter::new();
        write_legacy_nbt_for_slot(&mut w_named, Some(&net_nbt), false);
        assert_eq!(&w_named.as_slice()[..3], &[0x0A, 0x00, 0x00]);
        assert_eq!(&w_named.as_slice()[3..], &net_nbt[1..]);

        // 4. Enchantment levels clamp to 1..=255 on 1.20.5+
        let weird_enchs = vec![
            NbtValue::Compound(vec![
                ("id".to_string(), NbtValue::Short(16)),
                ("lvl".to_string(), NbtValue::Short(0)),
            ]),
            NbtValue::Compound(vec![
                ("id".to_string(), NbtValue::Short(19)),
                ("lvl".to_string(), NbtValue::Short(1000)),
            ]),
        ];
        let pairs = extract_wire_enchantments(weird_enchs, 766);
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].1, 1);
        assert_eq!(pairs[1].1, 255);

        // 5. custom_data TAG_String (0x08) decodes Modified UTF-8 (including supplementary emoji)
        let emoji_snbt = "{tag:\"🔥\"}";
        let mod_utf8 = crate::varint::encode_modified_utf8_exact(emoji_snbt, 1024).unwrap();
        let mut cd = PacketWriter::new();
        cd.write_u8(0x08);
        cd.write_u16(mod_utf8.len() as u16);
        cd.write_bytes(&mod_utf8);
        let mut cdr = PacketReader::new(cd.as_slice());
        let mut dmg = 0i16;
        let mut out = DecodedComponentNbt::default();
        let mut budget = NbtBudget::default();
        read_component_by_name(
            &mut cdr,
            "custom_data",
            ProtocolVersion::V1_21_5,
            0,
            1,
            &mut dmg,
            &mut out,
            &mut budget,
        )
        .unwrap();
        assert!(cdr.is_empty());
        assert!(out
            .extra_custom_data
            .iter()
            .any(|(k, v)| k == "custom_data_snbt" && *v == NbtValue::String(emoji_snbt.to_string())));
    }

    #[test]
    fn data_components_patch_never_emits_duplicate_ids() {
        // Construct adversarial NBT containing both legacy `ench` and modern `Enchantments`,
        // plus duplicate `Unbreakable` and duplicate `display` compounds.
        let nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("Unbreakable".to_string(), NbtValue::Byte(1)),
                ("Unbreakable".to_string(), NbtValue::Int(1)),
                ("HideFlags".to_string(), NbtValue::Int(0x7F)),
                (
                    "ench".to_string(),
                    NbtValue::List(vec![NbtValue::Compound(vec![
                        ("id".to_string(), NbtValue::Short(16)),
                        ("lvl".to_string(), NbtValue::Short(1)),
                    ])]),
                ),
                (
                    "Enchantments".to_string(),
                    NbtValue::List(vec![NbtValue::Compound(vec![
                        ("id".to_string(), NbtValue::String("minecraft:knockback".to_string())),
                        ("lvl".to_string(), NbtValue::Short(2)),
                    ])]),
                ),
                (
                    "display".to_string(),
                    NbtValue::Compound(vec![
                        ("Name".to_string(), NbtValue::String("§aOld".to_string())),
                        ("Name".to_string(), NbtValue::String("§bFinal".to_string())),
                    ]),
                ),
            ],
        );
        let item = ItemStack::new(276, 1, 0).with_nbt(nbt);
        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V1_21_11,
            ProtocolVersion::V26_1,
            ProtocolVersion::V26_4,
        ] {
            let comps = encode_1_20_5_components(&item, ver);
            let mut seen = std::collections::HashSet::new();
            for (cid, _) in &comps {
                assert!(
                    seen.insert(*cid),
                    "duplicate data component id {cid} emitted on {ver}"
                );
            }
            // Round-trip must decode both merged enchantments (Sharpness I + Knockback II)
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(item.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "trailing bytes on {ver}");
            let enchs = dec.enchants();
            assert!(enchs.contains(&(16, 1)), "missing sharpness on {ver}: {enchs:?}");
            assert!(enchs.contains(&(19, 2)), "missing knockback on {ver}: {enchs:?}");
            assert_eq!(dec.display_name().as_deref(), Some("§bFinal"));
        }
    }

    #[test]
    fn bed_1_12_default_red_skull_profile_and_banner_pattern_components() {
        // 1. Canonical 1.8.9 bed (355, 0) encodes as red bed (damage 14) on 1.12–1.12.2 wire
        //    and reverse-decodes cleanly back to canonical (355, 0)!
        let canon_bed = Some(ItemStack::new(355, 1, 0));
        for proto in [335, 340] {
            let ver = ProtocolVersion { protocol: proto };
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &canon_bed, ver);
            let mut wr = PacketReader::new(w.as_slice());
            let raw_wire = wr.read_slot().unwrap().unwrap();
            assert!(wr.is_empty());
            assert_eq!(raw_wire.item_id, 355);
            assert_eq!(raw_wire.damage, 14, "355:0 must encode as red bed (14) on {ver}");
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty());
            assert_eq!(dec.item_id, 355);
            assert_eq!(dec.damage, 0, "red bed (355:14) must decode back to canonical (355:0) on {ver}");
        }

        // 2. SkullOwner: 1.16–1.20.4 UUID IntArray; 1.20.5+ -> minecraft:profile component!
        let skull_nbt = NbtValue::encode_named_compound(
            "",
            &[(
                "SkullOwner".to_string(),
                NbtValue::Compound(vec![
                    (
                        "Id".to_string(),
                        NbtValue::String("01234567-89ab-cdef-0123-456789abcdef".to_string()),
                    ),
                    ("Name".to_string(), NbtValue::String("Alex".to_string())),
                    (
                        "Properties".to_string(),
                        NbtValue::Compound(vec![(
                            "textures".to_string(),
                            NbtValue::List(vec![NbtValue::Compound(vec![
                                ("Value".to_string(), NbtValue::String("texval".to_string())),
                                ("Signature".to_string(), NbtValue::String("texsig".to_string())),
                            ])]),
                        )]),
                    ),
                ]),
            )],
        );
        let head = ItemStack::new(397, 1, 3).with_nbt(skull_nbt);
        let nbt_1_16 = translate_nbt_1_13_to_1_20_4(&head, ProtocolVersion::V1_16_4).unwrap();
        let parsed_1_16 = parse_named_root_compound(&nbt_1_16).unwrap();
        let owner_fields = parsed_1_16
            .iter()
            .find_map(|(k, v)| {
                if k == "SkullOwner" {
                    if let NbtValue::Compound(f) = v {
                        return Some(f);
                    }
                }
                None
            })
            .unwrap();
        assert!(owner_fields
            .iter()
            .any(|(k, v)| k == "Id" && matches!(v, NbtValue::IntArray(arr) if arr.len() == 4)));

        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_8,
            ProtocolVersion::V1_21_10,
            ProtocolVersion::V26_3,
        ] {
            let comps = encode_1_20_5_components(&head, ver);
            let prof_id = generated::data_component_name_to_id(ver.protocol, "profile").unwrap();
            assert!(
                comps.iter().any(|(cid, _)| *cid == prof_id),
                "missing profile component on {ver}"
            );
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(head.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "profile trailing bytes on {ver}");
            assert_eq!(dec.item_id, 397);
        }

        // 3. Banner (425) BlockEntityTag.Patterns -> minecraft:banner_patterns component on 1.20.5+!
        let banner_nbt = NbtValue::encode_named_compound(
            "",
            &[(
                "BlockEntityTag".to_string(),
                NbtValue::Compound(vec![
                    ("Base".to_string(), NbtValue::Int(1)),
                    (
                        "Patterns".to_string(),
                        NbtValue::List(vec![NbtValue::Compound(vec![
                            ("Pattern".to_string(), NbtValue::String("cr".to_string())),
                            ("Color".to_string(), NbtValue::Int(15)), // 1.8 white -> modern 0
                        ])]),
                    ),
                ]),
            )],
        );
        let banner = ItemStack::new(425, 1, 1).with_nbt(banner_nbt);
        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_4,
            ProtocolVersion::V26_3,
        ] {
            let comps = encode_1_20_5_components(&banner, ver);
            let bp_id =
                generated::data_component_name_to_id(ver.protocol, "banner_patterns").unwrap();
            let (_, payload) = comps.iter().find(|(cid, _)| *cid == bp_id).unwrap();
            let mut pr = PacketReader::new(payload);
            assert_eq!(pr.read_varint().unwrap(), 1);
            assert_eq!(pr.read_varint().unwrap(), 0);
            assert_eq!(pr.read_string().unwrap(), "minecraft:cross");
            assert_eq!(pr.read_string().unwrap(), "block.minecraft.banner.cross");
            assert_eq!(pr.read_varint().unwrap(), 0); // inverted 15 - 15 = 0 (white)
            assert!(pr.is_empty());

            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(banner.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty(), "banner_patterns trailing bytes on {ver}");
            assert_eq!(dec.item_id, 425);
        }
    }

    #[test]
    fn adversarial_can_place_on_recursion_is_rejected_without_stack_overflow() {
        let ver = ProtocolVersion::V1_21_5; // 770 (has DataComponentMatchers inside BlockPredicate)
        let cpo_id = generated::data_component_name_to_id(ver.protocol, "can_place_on").unwrap();

        // Build nested `can_place_on` -> BlockPredicate -> DataComponentMatchers exact -> `can_place_on`
        // to depth 30 (> MAX_COMPONENT_RECURSION = 16).
        let mut inner = PacketWriter::new();
        inner.write_varint(0); // base case: 0 predicates
        let mut payload = inner.into_inner();
        for _ in 0..30 {
            let mut w = PacketWriter::new();
            w.write_varint(1); // 1 BlockPredicate
            w.write_bool(false); // no blocks
            w.write_bool(false); // no state properties
            w.write_bool(false); // no nbt
            w.write_varint(1); // 1 exact DataComponentMatcher
            w.write_varint(cpo_id); // recursive `can_place_on`!
            w.write_bytes(&payload);
            w.write_varint(0); // 0 partial predicates
            payload = w.into_inner();
        }

        // 1. Trusted decode_slot MUST return Err(InvalidNbt) without stack overflow
        let mut trusted_slot = PacketWriter::new();
        trusted_slot.write_varint(1); // count
        trusted_slot.write_varint(translate_item_id(1, 0, ver));
        trusted_slot.write_varint(1); // 1 added component
        trusted_slot.write_varint(0); // 0 removed
        trusted_slot.write_varint(cpo_id);
        trusted_slot.write_bytes(&payload);
        assert!(matches!(
            decode_slot(&mut PacketReader::new(trusted_slot.as_slice()), ver),
            Err(ProtocolError::InvalidNbt(msg)) if msg.contains("depth")
        ));

        // 2. Untrusted delimited decode_untrusted_slot MUST NOT swallow the depth DoS error!
        let mut delimited_slot = PacketWriter::new();
        delimited_slot.write_varint(1);
        delimited_slot.write_varint(translate_item_id(1, 0, ver));
        delimited_slot.write_varint(1);
        delimited_slot.write_varint(0);
        delimited_slot.write_varint(cpo_id);
        delimited_slot.write_byte_array(&payload);
        assert!(matches!(
            decode_untrusted_slot(&mut PacketReader::new(delimited_slot.as_slice()), ver),
            Err(ProtocolError::InvalidNbt(msg)) if msg.contains("depth")
        ));
    }

    #[test]
    fn attribute_modifiers_and_hide_flags_across_766_767_770_771() {
        let mod_uuid = Uuid::from_u64_pair(0x1122_3344_5566_7788, 0x99AA_BBCC_DDEE_FF00);
        let (most, least) = mod_uuid.as_u64_pair();
        let sword_nbt = NbtValue::encode_named_compound(
            "",
            &[
                ("HideFlags".to_string(), NbtValue::Int(0x02)),
                (
                    "AttributeModifiers".to_string(),
                    NbtValue::List(vec![NbtValue::Compound(vec![
                        (
                            "AttributeName".to_string(),
                            NbtValue::String("generic.attackDamage".to_string()),
                        ),
                        ("Name".to_string(), NbtValue::String("Sharp Bonus".to_string())),
                        ("Amount".to_string(), NbtValue::Double(12.5)),
                        ("Operation".to_string(), NbtValue::Int(0)),
                        ("UUIDMost".to_string(), NbtValue::Long(most as i64)),
                        ("UUIDLeast".to_string(), NbtValue::Long(least as i64)),
                        ("Slot".to_string(), NbtValue::String("mainhand".to_string())),
                    ])]),
                ),
            ],
        );
        let sword = ItemStack::new(276, 1, 0).with_nbt(sword_nbt);

        for ver in [
            ProtocolVersion::V1_20_6, // 766: UUID + name + show_in_tooltip
            ProtocolVersion::V1_21_1, // 767: ResourceLocation ID + show_in_tooltip
            ProtocolVersion::V1_21_5, // 770: ResourceLocation ID, no show_in_tooltip
            ProtocolVersion::V1_21_6, // 771: ResourceLocation ID + display_type = 0
        ] {
            let comps = encode_1_20_5_components(&sword, ver);
            let attr_id =
                generated::data_component_name_to_id(ver.protocol, "attribute_modifiers").unwrap();
            let (_, payload) = comps
                .iter()
                .find(|(cid, _)| *cid == attr_id)
                .expect("missing attribute_modifiers component");
            let mut r = PacketReader::new(payload);
            assert_eq!(r.read_varint().unwrap(), 1); // 1 modifier
            assert_eq!(
                r.read_varint().unwrap(),
                generated::attribute_name_to_id(ver.protocol, "attack_damage").unwrap()
            );
            if ver.protocol < 767 {
                assert_eq!(r.read_uuid().unwrap(), mod_uuid);
                assert_eq!(r.read_string().unwrap(), "Sharp Bonus");
            } else {
                let id_str = r.read_string().unwrap();
                assert!(id_str.starts_with("a05777mc:modifier_"));
            }
            assert!((r.read_f64().unwrap() - 12.5).abs() < 1e-9);
            assert_eq!(r.read_varint().unwrap(), 0); // operation
            assert_eq!(r.read_varint().unwrap(), 1); // mainhand
            if ver.protocol >= 771 {
                assert_eq!(r.read_varint().unwrap(), 0); // DisplayType::Default
            }
            if ver.protocol < 770 {
                assert!(!r.read_bool().unwrap()); // show_in_tooltip = false (HideFlags & 0x02)
            }
            assert!(r.is_empty(), "attribute_modifiers trailing bytes on {ver}");

            // Full slot encode/decode round-trip must consume exact bytes without error
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(sword.clone()), ver);
            let mut sr = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut sr, ver).unwrap().unwrap();
            assert!(sr.is_empty());
            assert_eq!(dec.item_id, 276);
        }
    }

    #[test]
    fn lore_256_cap_skull_profile_sanitization_damage_guard_roundtrips_and_air_normalization() {
        let ver = ProtocolVersion::V1_21_5;

        // 1. Lore > 256 truncated on encode, rejected on decode (both trusted & untrusted)
        let many_lines: Vec<NbtValue> = (0..300)
            .map(|i| NbtValue::String(format!("Line {i}")))
            .collect();
        let lore_nbt = NbtValue::encode_named_compound(
            "",
            &[(
                "display".to_string(),
                NbtValue::Compound(vec![("Lore".to_string(), NbtValue::List(many_lines))]),
            )],
        );
        let lore_item = ItemStack::new(276, 1, 0).with_nbt(lore_nbt);
        let comps = encode_1_20_5_components(&lore_item, ver);
        let lore_id = generated::data_component_name_to_id(ver.protocol, "lore").unwrap();
        let (_, lore_payload) = comps.iter().find(|(cid, _)| *cid == lore_id).unwrap();
        assert_eq!(PacketReader::new(lore_payload).read_varint().unwrap(), 256);

        let mut bad_lore_payload = PacketWriter::new();
        bad_lore_payload.write_varint(257);
        let mut bad_lore_slot = PacketWriter::new();
        bad_lore_slot.write_varint(1);
        bad_lore_slot.write_varint(translate_item_id(276, 0, ver));
        bad_lore_slot.write_varint(1);
        bad_lore_slot.write_varint(0);
        bad_lore_slot.write_varint(lore_id);
        bad_lore_slot.write_byte_array(bad_lore_payload.as_slice());
        assert!(matches!(
            decode_untrusted_slot(&mut PacketReader::new(bad_lore_slot.as_slice()), ver),
            Err(ProtocolError::InvalidNbt(msg)) if msg.contains("exceeds maximum")
        ));

        // 2. SkullOwner.Name > 16 / spaces dropped when Id or Properties present; props capped at 16
        let skull_uuid = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let many_props: Vec<NbtValue> = (0..20)
            .map(|i| {
                NbtValue::Compound(vec![("Value".to_string(), NbtValue::String(format!("v{i}")))])
            })
            .collect();
        let bad_name_skull = NbtValue::Compound(vec![
            (
                "Name".to_string(),
                NbtValue::String("Invalid Shop Keeper Name!".to_string()),
            ),
            ("Id".to_string(), NbtValue::String(skull_uuid.hyphenated().to_string())),
            (
                "Properties".to_string(),
                NbtValue::Compound(vec![("textures".to_string(), NbtValue::List(many_props))]),
            ),
        ]);
        let prof_bytes = encode_skull_owner_profile_component(&bad_name_skull, ver.protocol).unwrap();
        let mut pr = PacketReader::new(&prof_bytes);
        assert!(!pr.read_bool().unwrap(), "invalid name must be omitted when uuid/props exist");
        assert!(pr.read_bool().unwrap()); // has uuid
        assert_eq!(pr.read_uuid().unwrap(), skull_uuid);
        assert_eq!(pr.read_varint().unwrap(), 16); // capped at MAX_PROFILE_PROPERTIES = 16!

        // Sole invalid name (no uuid/props) is sanitized to valid <= 16 printable ASCII
        let sole_bad_name = NbtValue::String("Shop Keeper 1234567890!".to_string());
        let sole_bytes = encode_skull_owner_profile_component(&sole_bad_name, ver.protocol).unwrap();
        let mut sr = PacketReader::new(&sole_bytes);
        assert!(sr.read_bool().unwrap());
        let sanitized = sr.read_string().unwrap();
        assert!(is_valid_player_name(&sanitized));
        assert_eq!(sanitized, "ShopKeeper123456");

        // 3. Non-damageable item (stone 1) ignores "Damage" NBT on encode and "damage" component on decode
        let stone_nbt =
            NbtValue::encode_named_compound("", &[("Damage".to_string(), NbtValue::Int(42))]);
        let stone = ItemStack::new(1, 1, 0).with_nbt(stone_nbt);
        let dmg_id = generated::data_component_name_to_id(ver.protocol, "damage").unwrap();
        assert!(!encode_1_20_5_components(&stone, ver)
            .iter()
            .any(|(cid, _)| *cid == dmg_id));

        let mut stone_dmg_wire = PacketWriter::new();
        stone_dmg_wire.write_varint(1);
        stone_dmg_wire.write_varint(translate_item_id(1, 0, ver));
        stone_dmg_wire.write_varint(1);
        stone_dmg_wire.write_varint(0);
        stone_dmg_wire.write_varint(dmg_id);
        stone_dmg_wire.write_varint(42);
        let dec_stone = decode_slot(&mut PacketReader::new(stone_dmg_wire.as_slice()), ver)
            .unwrap()
            .unwrap();
        assert_eq!(dec_stone.item_id, 1);
        assert_eq!(dec_stone.damage, 0);

        // 4. Skull & Banner round-trips on 1.13-1.20.4 AND 1.20.5+
        let skull_1_8 = ItemStack::new(397, 1, 3).with_nbt(NbtValue::encode_named_compound(
            "",
            &[(
                "SkullOwner".to_string(),
                NbtValue::Compound(vec![
                    ("Name".to_string(), NbtValue::String("Notch".to_string())),
                    (
                        "Id".to_string(),
                        NbtValue::String(skull_uuid.hyphenated().to_string()),
                    ),
                    (
                        "Properties".to_string(),
                        NbtValue::Compound(vec![(
                            "textures".to_string(),
                            NbtValue::List(vec![NbtValue::Compound(vec![(
                                "Value".to_string(),
                                NbtValue::String("eyJ0ZXh0dXJlcyI6e319".to_string()),
                            )])]),
                        )]),
                    ),
                ]),
            )],
        ));
        let banner_1_8 = ItemStack::new(425, 1, 1).with_nbt(NbtValue::encode_named_compound(
            "",
            &[(
                "BlockEntityTag".to_string(),
                NbtValue::Compound(vec![
                    ("Base".to_string(), NbtValue::Int(1)),
                    (
                        "Patterns".to_string(),
                        NbtValue::List(vec![NbtValue::Compound(vec![
                            ("Pattern".to_string(), NbtValue::String("cr".to_string())),
                            ("Color".to_string(), NbtValue::Int(15)),
                        ])]),
                    ),
                ]),
            )],
        ));

        for v in [ProtocolVersion::V1_20_4, ProtocolVersion::V1_21_5, ProtocolVersion::V26_3] {
            let mut ws = PacketWriter::new();
            encode_slot(&mut ws, &Some(skull_1_8.clone()), v);
            let dec_skull = decode_slot(&mut PacketReader::new(ws.as_slice()), v)
                .unwrap()
                .unwrap();
            let skull_entries = parse_named_root_compound(dec_skull.nbt_bytes.as_deref().unwrap())
                .expect("decoded skull must preserve SkullOwner");
            let (_, NbtValue::Compound(sf)) = skull_entries
                .iter()
                .find(|(k, _)| k == "SkullOwner")
                .expect("missing SkullOwner after round-trip")
            else {
                panic!("expected SkullOwner compound");
            };
            assert!(sf.iter().any(|(k, v)| k == "Id" && *v == NbtValue::String(skull_uuid.hyphenated().to_string())));

            let mut wb = PacketWriter::new();
            encode_slot(&mut wb, &Some(banner_1_8.clone()), v);
            let dec_banner = decode_slot(&mut PacketReader::new(wb.as_slice()), v)
                .unwrap()
                .unwrap();
            let banner_entries =
                parse_named_root_compound(dec_banner.nbt_bytes.as_deref().unwrap())
                    .expect("decoded banner must preserve BlockEntityTag.Patterns");
            let (_, NbtValue::Compound(be)) = banner_entries
                .iter()
                .find(|(k, _)| k == "BlockEntityTag")
                .expect("missing BlockEntityTag after round-trip")
            else {
                panic!("expected BlockEntityTag compound");
            };
            let (_, NbtValue::List(pats)) = be.iter().find(|(k, _)| k == "Patterns").unwrap()
            else {
                panic!("expected Patterns list");
            };
            assert_eq!(pats.len(), 1);
            if let NbtValue::Compound(pf) = &pats[0] {
                assert!(pf.iter().any(|(k, val)| k == "Pattern" && *val == NbtValue::String("cr".to_string())));
                assert!(pf.iter().any(|(k, val)| k == "Color" && *val == NbtValue::Int(15)));
            }
        }

        // 5. Air / non-positive count slots normalize to Ok(None) while consuming all wire bytes
        // 1.20.4: present=true, item_id=0 (air), count=1, nbt=0x00, trailing 0xAA
        let mut air_204 = PacketWriter::new();
        air_204.write_bool(true);
        air_204.write_varint(0);
        air_204.write_i8(1);
        air_204.write_u8(0x00);
        air_204.write_u8(0xAA);
        let mut r204 = PacketReader::new(air_204.as_slice());
        assert_eq!(decode_slot(&mut r204, ProtocolVersion::V1_20_4).unwrap(), None);
        assert_eq!(r204.read_u8().unwrap(), 0xAA);

        // 1.21.5: count=1, item_id=0 (air), 0 added, 0 removed, trailing 0xBB
        let mut air_215 = PacketWriter::new();
        air_215.write_varint(1);
        air_215.write_varint(0);
        air_215.write_varint(0);
        air_215.write_varint(0);
        air_215.write_u8(0xBB);
        let mut r215 = PacketReader::new(air_215.as_slice());
        assert_eq!(decode_slot(&mut r215, ProtocolVersion::V1_21_5).unwrap(), None);
        assert_eq!(r215.read_u8().unwrap(), 0xBB);
    }

    #[test]
    fn filled_map_zero_emits_map_nbt_and_map_id_component_and_preserves_explicit_nbt() {
        // 1. Filled Map #0 (358, damage = 0) emits `map: 0` NBT on 1.13–1.20.4
        let map0 = ItemStack::new(358, 1, 0);
        for proto in [393, 404, 754, 765] {
            let ver = ProtocolVersion { protocol: proto };
            let nbt = translate_nbt_1_13_to_1_20_4(&map0, ver)
                .unwrap_or_else(|| panic!("expected `map: 0` NBT for Map #0 on {ver}"));
            let entries = parse_named_root_compound(&nbt).expect("valid named NBT");
            assert!(
                entries.iter().any(|(k, v)| k == "map" && *v == NbtValue::Int(0)),
                "expected map=0 tag on {ver}, got {entries:?}"
            );
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(map0.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty());
            assert_eq!(dec.item_id, 358);
            assert_eq!(dec.damage, 0);
        }

        // 2. Filled Map #0 emits `map_id = 0` Data Component on 1.20.5+
        for proto in [766, 769, 770, 778] {
            let ver = ProtocolVersion { protocol: proto };
            let comps = encode_1_20_5_components(&map0, ver);
            let map_id_comp = generated::data_component_name_to_id(proto, "map_id")
                .expect("map_id component exists");
            let payload = comps
                .iter()
                .find(|(id, _)| *id == map_id_comp)
                .map(|(_, p)| p.as_slice())
                .unwrap_or_else(|| panic!("expected map_id component for Map #0 on {ver}"));
            let mut pr = PacketReader::new(payload);
            assert_eq!(pr.read_varint().unwrap(), 0);
            assert!(pr.is_empty());

            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(map0.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty());
            assert_eq!(dec.item_id, 358);
            assert_eq!(dec.damage, 0);
        }

        // 3. Explicit NBT `map: 42` with item.damage == 0 still preserves map 42 (not overwritten by 0)
        let explicit_map = ItemStack::new(358, 1, 0)
            .with_nbt(NbtValue::encode_named_compound("", &[("map".to_string(), NbtValue::Int(42))]));
        for proto in [393, 754, 766, 770, 778] {
            let ver = ProtocolVersion { protocol: proto };
            let mut w = PacketWriter::new();
            encode_slot(&mut w, &Some(explicit_map.clone()), ver);
            let mut r = PacketReader::new(w.as_slice());
            let dec = decode_slot(&mut r, ver).unwrap().unwrap();
            assert!(r.is_empty());
            assert_eq!(dec.item_id, 358);
            assert_eq!(dec.damage, 42, "explicit map NBT must not be overwritten on {ver}");
        }
    }

    /// Helper: builds a compact anonymous Network NBT `TAG_Compound` holding a `TAG_List` of
    /// `empty_compounds` empty compounds (~`empty_compounds + 2` NBT nodes, ~`empty_compounds + 12` bytes).
    fn build_network_compound_with_empty_list(empty_compounds: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(empty_compounds + 16);
        out.push(0x0A); // root TAG_Compound
        out.push(0x09); // TAG_List
        out.extend_from_slice(&1u16.to_be_bytes());
        out.push(b'p'); // field name "p"
        out.push(0x0A); // elem_type = TAG_Compound
        out.extend_from_slice(&(empty_compounds as i32).to_be_bytes());
        out.resize(out.len() + empty_compounds, 0x00); // empty compound terminators
        out.push(0x00); // root TAG_End
        out
    }

    #[test]
    fn multi_lore_shares_nbt_budget_across_lines() {
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V1_21_4] {
            let lore_id = generated::data_component_name_to_id(ver.protocol, "lore").unwrap();
            let sword_id = translate_item_id(276, 0, ver);

            // 1. Chat-component budget exhaustion across lore lines:
            //    Each line has 1 root + 7 extra = 8 chat components (well under 1024 individually),
            //    but 140 lines (<= MAX_LORE_LINES 256) total 1120 > MAX_CHAT_COMPONENTS (1024).
            let mut line_comp = ChatComponent::text("L");
            for _ in 0..7 {
                line_comp.extra.push(ChatComponent::text("x"));
            }
            let line_nbt = encode_chat_component_nbt_for_version(&line_comp, ver);

            // Positive regression: 10 lore lines (80 chat components) decode cleanly.
            let mut ok_slot = PacketWriter::new();
            ok_slot.write_varint(1);
            ok_slot.write_varint(sword_id);
            ok_slot.write_varint(1); // 1 added component
            ok_slot.write_varint(0); // 0 removed
            ok_slot.write_varint(lore_id);
            ok_slot.write_varint(10);
            for _ in 0..10 {
                ok_slot.write_bytes(&line_nbt);
            }
            let dec_ok = decode_slot(&mut PacketReader::new(ok_slot.as_slice()), ver)
                .expect("10-line lore under budget must decode")
                .expect("expected item");
            assert_eq!(dec_ok.item_id, 276);

            // Negative attack case: 140 lore lines exceed shared MAX_CHAT_COMPONENTS.
            let mut bad_chat_slot = PacketWriter::new();
            bad_chat_slot.write_varint(1);
            bad_chat_slot.write_varint(sword_id);
            bad_chat_slot.write_varint(1);
            bad_chat_slot.write_varint(0);
            bad_chat_slot.write_varint(lore_id);
            bad_chat_slot.write_varint(140);
            for _ in 0..140 {
                bad_chat_slot.write_bytes(&line_nbt);
            }
            let err = decode_slot(&mut PacketReader::new(bad_chat_slot.as_slice()), ver)
                .expect_err("140 lore lines * 8 chat components must exceed shared NbtBudget");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error on {ver}, got {err:?}"
            );

            // 2. NBT node budget exhaustion across lore lines:
            //    Each line is a valid compound with an extra ignored list of 2,000 empty compounds
            //    (~2,002 nodes << 32,768 individually), but 20 lines total > 40,000 > MAX_NBT_NODES.
            let padded_line = build_network_compound_with_empty_list(2_000);
            // Single line passes individually
            assert!(
                decode_chat_component_nbt(&mut PacketReader::new(&padded_line)).is_ok(),
                "single 2k-node lore line must pass individually"
            );

            let mut bad_nodes_slot = PacketWriter::new();
            bad_nodes_slot.write_varint(1);
            bad_nodes_slot.write_varint(sword_id);
            bad_nodes_slot.write_varint(1);
            bad_nodes_slot.write_varint(0);
            bad_nodes_slot.write_varint(lore_id);
            bad_nodes_slot.write_varint(20);
            for _ in 0..20 {
                bad_nodes_slot.write_bytes(&padded_line);
            }
            let err = decode_slot(&mut PacketReader::new(bad_nodes_slot.as_slice()), ver)
                .expect_err("20 lore lines * 2000 NBT nodes must exceed shared MAX_NBT_NODES");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt node budget error on {ver}, got {err:?}"
            );
        }
    }

    #[test]
    fn delimited_untrusted_slot_propagates_shared_budget_exhaustion_across_components() {
        for ver in [ProtocolVersion::V1_21_5, ProtocolVersion::V26_4] {
            let sword_id = translate_item_id(276, 0, ver);
            let custom_data_id =
                generated::data_component_name_to_id(ver.protocol, "custom_data").unwrap();
            let lore_id = generated::data_component_name_to_id(ver.protocol, "lore").unwrap();
            let book_id =
                generated::data_component_name_to_id(ver.protocol, "written_book_content").unwrap();

            // 1. Multiple known delimited components whose cumulative nodes exceed MAX_NBT_NODES:
            //    custom_data (12,000 nodes) + written_book_content (2 pages * 12,000 nodes = 24,000)
            //    => 36,000+ nodes > 32,768, each component individually well below 32,768.
            let chunk_12k = build_network_compound_with_empty_list(12_000);

            let mut book_payload = PacketWriter::new();
            book_payload.write_string("Book");
            book_payload.write_bool(false);
            book_payload.write_string("Author");
            book_payload.write_varint(0);
            book_payload.write_varint(2); // 2 pages
            for _ in 0..2 {
                book_payload.write_bytes(&chunk_12k);
                book_payload.write_bool(false);
            }
            book_payload.write_bool(true);

            let mut w = PacketWriter::new();
            w.write_varint(1); // count
            w.write_varint(sword_id);
            w.write_varint(2); // 2 added components
            w.write_varint(0); // 0 removed
            w.write_varint(custom_data_id);
            w.write_byte_array(&chunk_12k);
            w.write_varint(book_id);
            w.write_byte_array(book_payload.as_slice());

            let mut budget = NbtBudget::default();
            let err = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(w.as_slice()),
                ver,
                &mut budget,
            )
            .expect_err("fatal budget exhaustion in delimited slot must NOT be swallowed");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected InvalidNbt budget error on {ver}, got {err:?}"
            );

            // 2. Multiple unknown/skipped delimited components exceeding shared 2 MiB byte budget:
            //    5 unknown components * 500 KiB = 2.5 MiB > MAX_NBT_BYTES (2 MiB).
            let blob_500k = vec![0x55u8; 500 * 1024];
            let mut w_unknown = PacketWriter::new();
            w_unknown.write_varint(1);
            w_unknown.write_varint(sword_id);
            w_unknown.write_varint(5);
            w_unknown.write_varint(0);
            for i in 0..5 {
                w_unknown.write_varint(9000 + i);
                w_unknown.write_byte_array(&blob_500k);
            }
            let mut budget2 = NbtBudget::default();
            let err2 = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(w_unknown.as_slice()),
                ver,
                &mut budget2,
            )
            .expect_err("cumulative unknown delimited component bytes > 2 MiB must be rejected");
            assert!(
                matches!(err2, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
                "expected delimited byte budget error on {ver}, got {err2:?}"
            );

            // 3. Shared budget across multiple sequential decode_untrusted_slot_with_budget calls
            //    plus benign lore under budget succeeds.
            let mut small_lore = PacketWriter::new();
            small_lore.write_varint(1);
            small_lore.write_bytes(&encode_chat_component_nbt_for_version(
                &ChatComponent::text("Sharp"),
                ver,
            ));
            let mut w_ok = PacketWriter::new();
            w_ok.write_varint(1);
            w_ok.write_varint(sword_id);
            w_ok.write_varint(2);
            w_ok.write_varint(0);
            w_ok.write_varint(lore_id);
            w_ok.write_byte_array(small_lore.as_slice());
            w_ok.write_varint(9999); // unknown component under budget
            w_ok.write_byte_array(&[1, 2, 3, 4]);
            let mut budget3 = NbtBudget::default();
            let dec = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(w_ok.as_slice()),
                ver,
                &mut budget3,
            )
            .expect("valid delimited slot under budget must decode")
            .expect("expected sword item");
            assert_eq!(dec.item_id, 276);
            assert!(budget3.bytes_left < crate::multiversion::nbt_text::MAX_NBT_BYTES);
            assert!(budget3.nodes_left < crate::multiversion::nbt_text::MAX_NBT_NODES);
        }
    }

    /// Helper: encodes a single `1.20.5+` slot with the given `(component_id, payload)` added
    /// entries and `removed_ids`, in either trusted (`delimited = false`) or `1.21.5+` delimited
    /// wire format.
    fn build_1_20_5_slot_wire(
        ver: ProtocolVersion,
        legacy_item_id: i16,
        added: &[(i32, &[u8])],
        removed: &[i32],
        delimited: bool,
    ) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.write_varint(1); // count
        w.write_varint(translate_item_id(legacy_item_id, 0, ver));
        w.write_varint(added.len() as i32);
        w.write_varint(removed.len() as i32);
        for &(cid, payload) in added {
            w.write_varint(cid);
            if delimited {
                w.write_byte_array(payload);
            } else {
                w.write_bytes(payload);
            }
        }
        for &cid in removed {
            w.write_varint(cid);
        }
        w.into_inner()
    }

    #[test]
    fn duplicate_component_ids_rejected_in_trusted_and_delimited_slots() {
        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_4,
        ] {
            let ench_id =
                generated::data_component_name_to_id(ver.protocol, "enchantments").unwrap();
            let bp_id =
                generated::data_component_name_to_id(ver.protocol, "banner_patterns").unwrap();
            let dmg_id = generated::data_component_name_to_id(ver.protocol, "damage").unwrap();
            let sharp_wire = generated::enchantment_id_for_protocol(ver.protocol, 16).unwrap();

            // 1. Duplicate added `enchantments` component (trusted & delimited)
            let mut ench_payload = PacketWriter::new();
            ench_payload.write_varint(1);
            ench_payload.write_varint(sharp_wire);
            ench_payload.write_varint(1);
            if ver.protocol < 770 {
                ench_payload.write_bool(true);
            }

            let trusted_dup_ench = build_1_20_5_slot_wire(
                ver,
                276,
                &[
                    (ench_id, ench_payload.as_slice()),
                    (ench_id, ench_payload.as_slice()),
                ],
                &[],
                false,
            );
            let err = decode_slot(&mut PacketReader::new(&trusted_dup_ench), ver)
                .expect_err("duplicate enchantments in trusted slot must be rejected");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("duplicate")),
                "expected duplicate InvalidNbt on {ver}, got {err:?}"
            );

            // 2. Duplicate added `banner_patterns` & `enchantments` in delimited 1.21.5+ slots
            let mut bp_payload = PacketWriter::new();
            bp_payload.write_varint(1);
            bp_payload.write_varint(0); // inline Holder<BannerPattern>
            bp_payload.write_string("minecraft:cross");
            bp_payload.write_string("block.minecraft.banner.cross");
            bp_payload.write_varint(0);

            if ver.protocol >= 770 {
                let delim_dup_ench = build_1_20_5_slot_wire(
                    ver,
                    276,
                    &[
                        (ench_id, ench_payload.as_slice()),
                        (ench_id, ench_payload.as_slice()),
                    ],
                    &[],
                    true,
                );
                let mut budget = NbtBudget::default();
                let err_delim_e = decode_untrusted_slot_with_budget(
                    &mut PacketReader::new(&delim_dup_ench),
                    ver,
                    &mut budget,
                )
                .expect_err("duplicate enchantments in delimited slot must be rejected");
                assert!(
                    matches!(err_delim_e, ProtocolError::InvalidNbt(ref m) if m.contains("duplicate")),
                    "expected delimited duplicate enchantments error on {ver}, got {err_delim_e:?}"
                );

                let delim_dup_bp = build_1_20_5_slot_wire(
                    ver,
                    425,
                    &[
                        (bp_id, bp_payload.as_slice()),
                        (bp_id, bp_payload.as_slice()),
                    ],
                    &[],
                    true,
                );
                let mut budget_bp = NbtBudget::default();
                let err_delim_bp = decode_untrusted_slot_with_budget(
                    &mut PacketReader::new(&delim_dup_bp),
                    ver,
                    &mut budget_bp,
                )
                .expect_err("duplicate banner_patterns in delimited slot must be rejected");
                assert!(
                    matches!(err_delim_bp, ProtocolError::InvalidNbt(ref m) if m.contains("duplicate")),
                    "expected delimited duplicate banner_patterns error on {ver}, got {err_delim_bp:?}"
                );
            }

            // 3. Duplicate removed component ID and add+remove conflict
            let dup_removed = build_1_20_5_slot_wire(
                ver,
                276,
                &[],
                &[dmg_id, dmg_id],
                ver.protocol >= 770,
            );
            let mut budget_rem = NbtBudget::default();
            let err_rem = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(&dup_removed),
                ver,
                &mut budget_rem,
            )
            .expect_err("duplicate removed component id must be rejected");
            assert!(
                matches!(err_rem, ProtocolError::InvalidNbt(ref m) if m.contains("duplicate")),
                "expected duplicate removed id error on {ver}, got {err_rem:?}"
            );

            let mut dmg_payload = PacketWriter::new();
            dmg_payload.write_varint(5);
            let add_and_remove = build_1_20_5_slot_wire(
                ver,
                276,
                &[(dmg_id, dmg_payload.as_slice())],
                &[dmg_id],
                ver.protocol >= 770,
            );
            let mut budget_conflict = NbtBudget::default();
            let err_conflict = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(&add_and_remove),
                ver,
                &mut budget_conflict,
            )
            .expect_err("component id present in both added and removed must be rejected");
            assert!(
                matches!(err_conflict, ProtocolError::InvalidNbt(ref m) if m.contains("duplicate")),
                "expected duplicate add/remove conflict error on {ver}, got {err_conflict:?}"
            );
        }
    }

    #[test]
    fn excessive_non_nbt_component_arrays_and_budget_exhaustion_rejected() {
        for ver in [ProtocolVersion::V1_20_6, ProtocolVersion::V1_21_5] {
            let delimited = ver.protocol >= 770;
            let bp_id =
                generated::data_component_name_to_id(ver.protocol, "banner_patterns").unwrap();
            let ench_id =
                generated::data_component_name_to_id(ver.protocol, "enchantments").unwrap();
            let stored_id =
                generated::data_component_name_to_id(ver.protocol, "stored_enchantments").unwrap();
            let pot_id =
                generated::data_component_name_to_id(ver.protocol, "potion_contents").unwrap();

            // 1. banner_patterns > 64, enchantments > 64, stored_enchantments > 64
            let mut over_cap = PacketWriter::new();
            over_cap.write_varint((MAX_DECODED_COMPONENT_ENTRIES + 1) as i32);
            for (label, cid, item_id) in [
                ("banner_patterns", bp_id, 425i16),
                ("enchantments", ench_id, 276),
                ("stored_enchantments", stored_id, 403),
            ] {
                let wire = build_1_20_5_slot_wire(
                    ver,
                    item_id,
                    &[(cid, over_cap.as_slice())],
                    &[],
                    delimited,
                );
                let mut budget = NbtBudget::default();
                let err = decode_untrusted_slot_with_budget(
                    &mut PacketReader::new(&wire),
                    ver,
                    &mut budget,
                )
                .expect_err("over-cap decoded component entries must be rejected");
                assert!(
                    matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("exceeds maximum")),
                    "expected exceeds maximum error for {label} on {ver}, got {err:?}"
                );
            }

            // 2. custom_potion_effects > 64
            let mut over_pot = PacketWriter::new();
            over_pot.write_bool(false); // no potion id
            over_pot.write_bool(false); // no custom color
            over_pot.write_varint((MAX_DECODED_COMPONENT_ENTRIES + 1) as i32);
            let pot_wire = build_1_20_5_slot_wire(
                ver,
                373,
                &[(pot_id, over_pot.as_slice())],
                &[],
                delimited,
            );
            let mut pot_budget = NbtBudget::default();
            let err_pot = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(&pot_wire),
                ver,
                &mut pot_budget,
            )
            .expect_err("custom_potion_effects > 64 must be rejected");
            assert!(
                matches!(err_pot, ProtocolError::InvalidNbt(ref m) if m.contains("exceeds maximum")),
                "expected exceeds maximum error for potion_contents on {ver}, got {err_pot:?}"
            );
        }

        // 3. Large `attribute_modifiers` exhausting shared NbtBudget (nodes) in delimited 1.21.5+
        let ver = ProtocolVersion::V1_21_5;
        let attr_id =
            generated::data_component_name_to_id(ver.protocol, "attribute_modifiers").unwrap();
        let mut attr_payload = PacketWriter::new();
        attr_payload.write_varint(200);
        for i in 0..200 {
            attr_payload.write_varint(0); // attribute id
            attr_payload.write_string(&format!("a05777mc:m{i}"));
            attr_payload.write_f64(1.0);
            attr_payload.write_varint(0); // operation
            attr_payload.write_varint(0); // slot group
        }
        let attr_wire = build_1_20_5_slot_wire(
            ver,
            276,
            &[(attr_id, attr_payload.as_slice())],
            &[],
            true,
        );
        let mut tight_budget = NbtBudget::new(2 * 1024 * 1024, 150, 1024);
        let err_attr = decode_untrusted_slot_with_budget(
            &mut PacketReader::new(&attr_wire),
            ver,
            &mut tight_budget,
        )
        .expect_err("attribute_modifiers exceeding shared node budget must be rejected");
        assert!(
            matches!(err_attr, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
            "expected budget error for attribute_modifiers, got {err_attr:?}"
        );
        // Same payload under default budget decodes cleanly (proving exact wire schema)
        let mut ok_budget = NbtBudget::default();
        assert!(decode_untrusted_slot_with_budget(
            &mut PacketReader::new(&attr_wire),
            ver,
            &mut ok_budget
        )
        .unwrap()
        .is_some());

        // 4. `writable_book_content` exhausting shared NbtBudget (byte budget & default node budget)
        let book_id =
            generated::data_component_name_to_id(ver.protocol, "writable_book_content").unwrap();
        let mut book_bytes_payload = PacketWriter::new();
        let page_200 = "A".repeat(200);
        book_bytes_payload.write_varint(10);
        for _ in 0..10 {
            book_bytes_payload.write_string(&page_200);
            book_bytes_payload.write_bool(false);
        }
        let book_trusted_wire = build_1_20_5_slot_wire(
            ver,
            386,
            &[(book_id, book_bytes_payload.as_slice())],
            &[],
            false,
        );
        let mut tight_bytes = NbtBudget::new(1024, 32_768, 1024);
        let err_book_bytes = decode_slot_with_budget(
            &mut PacketReader::new(&book_trusted_wire),
            ver,
            &mut tight_bytes,
        )
        .expect_err("writable_book_content strings exceeding byte budget must be rejected");
        assert!(
            matches!(err_book_bytes, ProtocolError::InvalidNbt(ref m) if m.contains("budget")),
            "expected byte budget error for writable_book_content, got {err_book_bytes:?}"
        );

        // Default NbtBudget::default() node exhaustion across sequential delimited book slots
        let mut book_nodes_payload = PacketWriter::new();
        book_nodes_payload.write_varint(3_500);
        for _ in 0..3_500 {
            book_nodes_payload.write_string("p");
            book_nodes_payload.write_bool(false);
        }
        let book_delim_wire = build_1_20_5_slot_wire(
            ver,
            386,
            &[(book_id, book_nodes_payload.as_slice())],
            &[],
            true,
        );
        let mut shared_default = NbtBudget::default();
        let mut hit_budget = false;
        for _ in 0..10 {
            match decode_untrusted_slot_with_budget(
                &mut PacketReader::new(&book_delim_wire),
                ver,
                &mut shared_default,
            ) {
                Ok(_) => {}
                Err(ProtocolError::InvalidNbt(msg)) if msg.contains("budget") => {
                    hit_budget = true;
                    break;
                }
                Err(other) => panic!("unexpected error on sequential book decode: {other:?}"),
            }
        }
        assert!(
            hit_budget,
            "10 x 3500 writable_book_content pages must exhaust default shared NbtBudget"
        );
    }

    #[test]
    fn oversized_holder_set_in_delimited_slot_is_fatal_not_swallowed() {
        for ver in [ProtocolVersion::V1_21_5, ProtocolVersion::V26_4] {
            let repairable_id =
                generated::data_component_name_to_id(ver.protocol, "repairable").unwrap();
            let tool_id = generated::data_component_name_to_id(ver.protocol, "tool").unwrap();

            // 1. Direct oversized HolderSet in `repairable` (size_plus_one = MAX_ARRAY_LEN + 2 => count = 4097)
            let mut hs_payload = PacketWriter::new();
            hs_payload.write_varint((MAX_ARRAY_LEN + 2) as i32);
            let wire = build_1_20_5_slot_wire(
                ver,
                276,
                &[(repairable_id, hs_payload.as_slice())],
                &[],
                true,
            );
            let mut budget = NbtBudget::default();
            let err = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(&wire),
                ver,
                &mut budget,
            )
            .expect_err("oversized HolderSet in delimited repairable must propagate as fatal");
            assert!(
                matches!(err, ProtocolError::InvalidNbt(ref m) if m.contains("HolderSet length exceeds maximum")),
                "expected fatal HolderSet error on {ver}, got {err:?}"
            );

            // 2. Oversized HolderSet nested inside `tool` rule in delimited slot
            let mut tool_payload = PacketWriter::new();
            tool_payload.write_varint(1); // 1 rule
            tool_payload.write_varint((MAX_ARRAY_LEN + 2) as i32); // oversized HolderSet
            let tool_wire = build_1_20_5_slot_wire(
                ver,
                278,
                &[(tool_id, tool_payload.as_slice())],
                &[],
                true,
            );
            let mut budget2 = NbtBudget::default();
            let err2 = decode_untrusted_slot_with_budget(
                &mut PacketReader::new(&tool_wire),
                ver,
                &mut budget2,
            )
            .expect_err("oversized HolderSet in delimited tool must propagate as fatal");
            assert!(
                matches!(err2, ProtocolError::InvalidNbt(ref m) if m.contains("HolderSet length exceeds maximum")),
                "expected fatal tool HolderSet error on {ver}, got {err2:?}"
            );
        }
    }

    #[test]
    fn valid_items_with_enchantments_banners_potions_and_tool_rules_decode_cleanly() {
        for ver in [
            ProtocolVersion::V1_20_6,
            ProtocolVersion::V1_21_5,
            ProtocolVersion::V26_4,
        ] {
            let delimited = ver.protocol >= 770;

            // 1. Enchanted tool (diamond pickaxe 278) with enchantments + tool rules (tag + direct HolderSet)
            let ench_id =
                generated::data_component_name_to_id(ver.protocol, "enchantments").unwrap();
            let tool_id = generated::data_component_name_to_id(ver.protocol, "tool").unwrap();
            let sharp_wire = generated::enchantment_id_for_protocol(ver.protocol, 16).unwrap();
            let kb_wire = generated::enchantment_id_for_protocol(ver.protocol, 19).unwrap();

            let mut ench_payload = PacketWriter::new();
            ench_payload.write_varint(2);
            ench_payload.write_varint(sharp_wire);
            ench_payload.write_varint(2);
            ench_payload.write_varint(kb_wire);
            ench_payload.write_varint(1);
            if ver.protocol < 770 {
                ench_payload.write_bool(true);
            }

            let mut tool_payload = PacketWriter::new();
            tool_payload.write_varint(2); // 2 rules
            // Rule 0: tag-based HolderSet (size_plus_one = 0)
            tool_payload.write_varint(0);
            tool_payload.write_string("#minecraft:mineable/pickaxe");
            tool_payload.write_bool(true);
            tool_payload.write_f32(8.0);
            tool_payload.write_bool(true);
            tool_payload.write_bool(true);
            // Rule 1: direct ID HolderSet (size_plus_one = 3 => 2 block IDs)
            tool_payload.write_varint(3);
            tool_payload.write_varint(1);
            tool_payload.write_varint(4);
            tool_payload.write_bool(false);
            tool_payload.write_bool(true);
            tool_payload.write_bool(false);
            tool_payload.write_f32(1.0); // default_mining_speed
            tool_payload.write_varint(1); // damage_per_block
            if ver.protocol >= 770 {
                tool_payload.write_bool(true); // can_destroy_blocks_in_creative
            }

            let tool_wire = build_1_20_5_slot_wire(
                ver,
                278,
                &[
                    (ench_id, ench_payload.as_slice()),
                    (tool_id, tool_payload.as_slice()),
                ],
                &[],
                delimited,
            );
            let mut r_tool = PacketReader::new(&tool_wire);
            let mut b_tool = NbtBudget::default();
            let dec_tool = decode_untrusted_slot_with_budget(&mut r_tool, ver, &mut b_tool)
                .expect("valid enchanted tool must decode")
                .expect("expected diamond pickaxe");
            assert!(r_tool.is_empty(), "trailing bytes on tool {ver}");
            assert_eq!(dec_tool.item_id, 278);
            let enchs = dec_tool.enchants();
            assert!(enchs.contains(&(16, 2)), "missing sharpness II on {ver}: {enchs:?}");
            assert!(enchs.contains(&(19, 1)), "missing knockback I on {ver}: {enchs:?}");
            assert!(b_tool.nodes_left < crate::multiversion::nbt_text::MAX_NBT_NODES);
            assert!(b_tool.bytes_left < crate::multiversion::nbt_text::MAX_NBT_BYTES);

            // 2. Banner (425) with 3 patterns (inline + registry holder)
            let bp_id =
                generated::data_component_name_to_id(ver.protocol, "banner_patterns").unwrap();
            let mut bp_payload = PacketWriter::new();
            bp_payload.write_varint(3);
            // Inline cross (modern white 0 -> legacy 15)
            bp_payload.write_varint(0);
            bp_payload.write_string("minecraft:cross");
            bp_payload.write_string("block.minecraft.banner.cross");
            bp_payload.write_varint(0);
            // Registry entry #1 (modern red 14 -> legacy 1)
            bp_payload.write_varint(1);
            bp_payload.write_varint(14);
            // Inline skull (modern black 15 -> legacy 0)
            bp_payload.write_varint(0);
            bp_payload.write_string("minecraft:skull");
            bp_payload.write_string("block.minecraft.banner.skull");
            bp_payload.write_varint(15);

            let bp_wire = build_1_20_5_slot_wire(
                ver,
                425,
                &[(bp_id, bp_payload.as_slice())],
                &[],
                delimited,
            );
            let mut r_bp = PacketReader::new(&bp_wire);
            let mut b_bp = NbtBudget::default();
            let dec_bp = decode_untrusted_slot_with_budget(&mut r_bp, ver, &mut b_bp)
                .expect("valid banner must decode")
                .expect("expected banner item");
            assert!(r_bp.is_empty(), "trailing bytes on banner {ver}");
            assert_eq!(dec_bp.item_id, 425);
            let bp_entries = parse_named_root_compound(dec_bp.nbt_bytes.as_deref().unwrap())
                .expect("banner NBT");
            let (_, NbtValue::Compound(be)) = bp_entries
                .iter()
                .find(|(k, _)| k == "BlockEntityTag")
                .expect("missing BlockEntityTag")
            else {
                panic!("BlockEntityTag not compound");
            };
            let (_, NbtValue::List(pats)) = be
                .iter()
                .find(|(k, _)| k == "Patterns")
                .expect("missing Patterns")
            else {
                panic!("Patterns not list");
            };
            assert_eq!(pats.len(), 3, "expected 3 banner patterns on {ver}");

            // 3. Potion (373) with custom potion effects including a nested hidden_effect
            let pot_id =
                generated::data_component_name_to_id(ver.protocol, "potion_contents").unwrap();
            let swift_id = generated::potion_legacy_damage_to_id(ver.protocol, 8226).unwrap();
            let mut pot_payload = PacketWriter::new();
            pot_payload.write_bool(true);
            pot_payload.write_varint(swift_id);
            pot_payload.write_bool(true);
            pot_payload.write_i32(0x112233);
            pot_payload.write_varint(2); // 2 custom effects
            // Effect 0: Speed II with nested hidden_effect
            pot_payload.write_varint(generated::mob_effect_to_wire(ver.protocol, 1));
            pot_payload.write_varint(1); // amplifier
            pot_payload.write_varint(600); // duration
            pot_payload.write_bool(false); // ambient
            pot_payload.write_bool(true); // show_particles
            pot_payload.write_bool(true); // show_icon
            pot_payload.write_bool(true); // has_hidden = true
            pot_payload.write_varint(0); // hidden amplifier
            pot_payload.write_varint(200); // hidden duration
            pot_payload.write_bool(false);
            pot_payload.write_bool(true);
            pot_payload.write_bool(true);
            pot_payload.write_bool(false); // hidden has_hidden = false
            // Effect 1: Jump Boost III
            pot_payload.write_varint(generated::mob_effect_to_wire(ver.protocol, 8));
            pot_payload.write_varint(2);
            pot_payload.write_varint(400);
            pot_payload.write_bool(true);
            pot_payload.write_bool(false);
            pot_payload.write_bool(true);
            pot_payload.write_bool(false);
            if ver.protocol >= 768 {
                pot_payload.write_bool(true);
                pot_payload.write_string("speed_mix");
            }

            let pot_wire = build_1_20_5_slot_wire(
                ver,
                373,
                &[(pot_id, pot_payload.as_slice())],
                &[],
                delimited,
            );
            let mut r_pot = PacketReader::new(&pot_wire);
            let mut b_pot = NbtBudget::default();
            let dec_pot = decode_untrusted_slot_with_budget(&mut r_pot, ver, &mut b_pot)
                .expect("valid potion with hidden_effect must decode")
                .expect("expected potion item");
            assert!(r_pot.is_empty(), "trailing bytes on potion {ver}");
            assert_eq!(dec_pot.item_id, 373);
            let pot_entries = parse_named_root_compound(dec_pot.nbt_bytes.as_deref().unwrap())
                .expect("potion NBT");
            assert!(
                pot_entries
                    .iter()
                    .any(|(k, v)| k == "CustomPotionColor" && *v == NbtValue::Int(0x112233)),
                "missing CustomPotionColor on {ver}"
            );
            let (_, NbtValue::List(effs)) = pot_entries
                .iter()
                .find(|(k, _)| k == "CustomPotionEffects")
                .expect("missing CustomPotionEffects")
            else {
                panic!("CustomPotionEffects not list");
            };
            assert_eq!(effs.len(), 2, "expected 2 custom potion effects on {ver}");
            let parsed: Vec<ParsedPotionEffect> =
                effs.iter().filter_map(parse_potion_effect_nbt).collect();
            assert_eq!(
                parsed
                    .iter()
                    .map(|e| (e.legacy_id, e.amplifier, e.duration))
                    .collect::<Vec<_>>(),
                vec![(1, 1, 600), (8, 2, 400)]
            );
        }
    }
}
