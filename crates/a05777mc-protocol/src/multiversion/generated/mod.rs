//! Authoritative Mojang registry, block-state, item, and data-component lookup tables
//! compiled across all 27 distinct Minecraft Java Edition epochs (`1.13` / `393` ..= `26.4.1+` / `779+`).
//!
//! Do not edit by hand; regenerate via `emit_rust_tables.py`.

pub mod block_connections;
pub mod blocks_data;
pub mod data_components;
pub mod items_data;
pub mod registries;
pub mod update_tags;

pub use block_connections::{
    bed_state, chest_state, door_state, fence_gate_state, fire_state, horizontal_nesw_state,
    horizontal_nesw_strides, redstone_wire_state, snowy_state, stair_state, tripwire_state,
    vine_state, wall_state, wall_strides, BedPart, ChestType, DoorHalf, DoorHinge,
    HorizontalFacing, HorizontalNeswStrides, StairHalf, StairShape, WallSide, WallStrides,
    WireConnection,
};
pub use blocks_data::{
    block_state_to_wire, max_block_state_id, wire_to_block_state, LEGACY_BLOCK_STATE_COUNT,
};
pub use data_components::{data_component_id_to_name, data_component_name_to_id};
pub use items_data::{item_to_wire, wire_to_item, CANONICAL_ITEM_COUNT};
pub use registries::{
    attribute_name_to_id, block_action_block_id, block_entity_action_to_name,
    block_entity_type_id, enchantment_id_for_protocol, enchantment_legacy_to_name,
    enchantment_name_to_legacy, enchantment_wire_to_legacy, entity_type_by_name,
    fishing_bobber_entity_type_id, menu_by_name, mob_effect_by_name, mob_effect_to_wire,
    mob_type_to_wire, object_type_to_wire, particle_by_name, particle_to_wire,
    player_entity_type_id, potion_id_to_name, potion_legacy_damage_to_id,
    potion_legacy_damage_to_name, potion_name_to_id, potion_name_to_legacy_damage,
    potted_block_state_id, synced_enchantment_names,
};
pub use update_tags::{
    block_tag_ids, fluid_tag_ids, ALL_BLOCK_TAG_NAMES, ALL_FLUID_TAG_NAMES,
};

/// Total number of distinct Mojang registry/block-state epochs (`1.13` ..= `26.4+`).
pub const EPOCH_COUNT: usize = 27;

/// Distinct Mojang Java Edition registry & block-state epoch (`0..27`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Epoch {
    /// Minecraft 1.13 (protocols 393..=393).
    V1_13 = 0,
    /// Minecraft 1.13.1 (protocols 401..=404).
    V1_13_1 = 1,
    /// Minecraft 1.14 (protocols 477..=498).
    V1_14 = 2,
    /// Minecraft 1.15 (protocols 573..=578).
    V1_15 = 3,
    /// Minecraft 1.16 (protocols 735..=736).
    V1_16 = 4,
    /// Minecraft 1.16.2 (protocols 751..=754).
    V1_16_2 = 5,
    /// Minecraft 1.17 (protocols 755..=756).
    V1_17 = 6,
    /// Minecraft 1.18 (protocols 757..=758).
    V1_18 = 7,
    /// Minecraft 1.19 (protocols 759..=760).
    V1_19 = 8,
    /// Minecraft 1.19.3 (protocols 761..=761).
    V1_19_3 = 9,
    /// Minecraft 1.19.4 (protocols 762..=762).
    V1_19_4 = 10,
    /// Minecraft 1.20 (protocols 763..=763).
    V1_20 = 11,
    /// Minecraft 1.20.2 (protocols 764..=764).
    V1_20_2 = 12,
    /// Minecraft 1.20.3 (protocols 765..=765).
    V1_20_3 = 13,
    /// Minecraft 1.20.5 (protocols 766..=766).
    V1_20_5 = 14,
    /// Minecraft 1.21 (protocols 767..=767).
    V1_21 = 15,
    /// Minecraft 1.21.2 (protocols 768..=768).
    V1_21_2 = 16,
    /// Minecraft 1.21.4 (protocols 769..=769).
    V1_21_4 = 17,
    /// Minecraft 1.21.5 (protocols 770..=770).
    V1_21_5 = 18,
    /// Minecraft 1.21.6 (protocols 771..=771).
    V1_21_6 = 19,
    /// Minecraft 1.21.7 (protocols 772..=772).
    V1_21_7 = 20,
    /// Minecraft 1.21.9 (protocols 773..=773).
    V1_21_9 = 21,
    /// Minecraft 1.21.11 (protocols 774..=774).
    V1_21_11 = 22,
    /// Minecraft 26.1 (protocols 775..=775).
    V26_1 = 23,
    /// Minecraft 26.2 (protocols 776..=776).
    V26_2 = 24,
    /// Minecraft 26.3 (protocols 777..=777).
    V26_3 = 25,
    /// Minecraft 26.4 / 26.4.1 (protocols 778..=779).
    V26_4 = 26,
}

impl Epoch {
    /// Returns the zero-based table index (`0..27`) for this epoch.
    pub const fn index(self) -> usize {
        self as usize
    }
}

/// Maps any modern protocol number (`>= 393`, clamping lower values to `V1_13` and future values to `V26_4`)
/// to its exact [`Epoch`].
pub const fn epoch_for_protocol(protocol: i32) -> Epoch {
    match protocol {
        ..=393 => Epoch::V1_13,
        394..=404 => Epoch::V1_13_1,
        405..=498 => Epoch::V1_14,
        499..=578 => Epoch::V1_15,
        579..=736 => Epoch::V1_16,
        737..=754 => Epoch::V1_16_2,
        755..=756 => Epoch::V1_17,
        757..=758 => Epoch::V1_18,
        759..=760 => Epoch::V1_19,
        761 => Epoch::V1_19_3,
        762 => Epoch::V1_19_4,
        763 => Epoch::V1_20,
        764 => Epoch::V1_20_2,
        765 => Epoch::V1_20_3,
        766 => Epoch::V1_20_5,
        767 => Epoch::V1_21,
        768 => Epoch::V1_21_2,
        769 => Epoch::V1_21_4,
        770 => Epoch::V1_21_5,
        771 => Epoch::V1_21_6,
        772 => Epoch::V1_21_7,
        773 => Epoch::V1_21_9,
        774 => Epoch::V1_21_11,
        775 => Epoch::V26_1,
        776 => Epoch::V26_2,
        777 => Epoch::V26_3,
        778.. => Epoch::V26_4,
    }
}

/// Maps any modern protocol number (`>= 393`) to its exact zero-based epoch index (`0..27`).
pub const fn epoch_index(protocol: i32) -> usize {
    epoch_for_protocol(protocol).index()
}
