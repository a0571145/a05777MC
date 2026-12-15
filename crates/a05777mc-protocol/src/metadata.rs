//! Minecraft 1.8.9 (Protocol 47) entity metadata (`DataWatcher`) codec.

use crate::error::ProtocolError;
use crate::varint::{PacketReader, PacketWriter};
use a05777mc_types::Slot;
use std::collections::BTreeMap;

/// Terminator byte marking the end of an [`EntityMetadata`] list.
pub const METADATA_TERMINATOR: u8 = 0x7F;

/// Entity flags bitmask constants for metadata index `0`.
pub mod entity_flags {
    pub const ON_FIRE: u8 = 0x01;
    pub const CROUCHED: u8 = 0x02;
    pub const SPRINTING: u8 = 0x08;
    pub const EATING_DRINKING_BLOCKING: u8 = 0x10;
    pub const INVISIBLE: u8 = 0x20;
}

/// ArmorStand flags bitmask constants for metadata index `10` (Minecraft 1.8.9).
pub mod armor_stand_flags {
    pub const SMALL: u8 = 0x01;
    pub const NO_GRAVITY: u8 = 0x02;
    /// Deprecated contradictory alias for [`NO_GRAVITY`]: bit `0x02` disables gravity in Minecraft 1.8.9.
    #[deprecated(note = "bit 0x02 disables gravity in Minecraft 1.8.9; use `NO_GRAVITY` instead")]
    pub const HAS_GRAVITY: u8 = 0x02;
    pub const HAS_ARMS: u8 = 0x04;
    pub const NO_BASE_PLATE: u8 = 0x08;
    pub const MARKER: u8 = 0x10;
}

/// Typed value stored in an [`EntityMetadata`] entry.
#[derive(Clone, Debug, PartialEq)]
pub enum MetadataValue {
    /// Type 0: signed 8-bit integer.
    Byte(i8),
    /// Type 1: signed 16-bit integer.
    Short(i16),
    /// Type 2: signed 32-bit integer.
    Int(i32),
    /// Type 3: 32-bit IEEE 754 float.
    Float(f32),
    /// Type 4: VarInt-prefixed UTF-8 string.
    String(String),
    /// Type 5: inventory [`Slot`].
    Slot(Slot),
    /// Type 6: 3D integer vector `(x, y, z)`.
    Vector3i(i32, i32, i32),
    /// Type 7: 3D float rotation `(pitch, yaw, roll)`.
    Rotation(f32, f32, f32),
}

impl MetadataValue {
    /// Returns the Protocol 47 metadata type ID (`0..=7`).
    pub const fn type_id(&self) -> u8 {
        match self {
            Self::Byte(_) => 0,
            Self::Short(_) => 1,
            Self::Int(_) => 2,
            Self::Float(_) => 3,
            Self::String(_) => 4,
            Self::Slot(_) => 5,
            Self::Vector3i(_, _, _) => 6,
            Self::Rotation(_, _, _) => 7,
        }
    }
}

/// Collection of indexed Protocol 47 entity metadata entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EntityMetadata {
    entries: BTreeMap<u8, MetadataValue>,
}

impl EntityMetadata {
    /// Creates an empty [`EntityMetadata`].
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Inserts or replaces metadata at `index` (masked to `0..=31`).
    ///
    /// Note that `(type_id == 3, index == 31)` encodes to `0x7F`, which collides with
    /// [`METADATA_TERMINATOR`] and is rejected on decode; callers should avoid index 31 for floats.
    pub fn set(&mut self, index: u8, value: MetadataValue) {
        self.entries.insert(index & 0x1F, value);
    }

    /// Builder-style variant of [`Self::set`].
    pub fn with(mut self, index: u8, value: MetadataValue) -> Self {
        self.set(index, value);
        self
    }

    /// Gets the metadata value at `index`.
    pub fn get(&self, index: u8) -> Option<&MetadataValue> {
        self.entries.get(&index)
    }

    /// Returns all `(index, value)` entries ordered by index.
    pub fn entries(&self) -> &BTreeMap<u8, MetadataValue> {
        &self.entries
    }

    /// Returns `true` if there are no metadata entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Sets entity flags bitmask at index `0` (`Byte`).
    pub fn set_entity_flags(&mut self, flags: u8) {
        self.set(0, MetadataValue::Byte(flags as i8));
    }

    /// Builder helper setting entity flags bitmask at index `0`.
    pub fn with_entity_flags(mut self, flags: u8) -> Self {
        self.set_entity_flags(flags);
        self
    }

    /// Sets living entity health at index `6` (`Float`).
    pub fn set_health(&mut self, health: f32) {
        self.set(6, MetadataValue::Float(health));
    }

    /// Builder helper setting living entity health at index `6`.
    pub fn with_health(mut self, health: f32) -> Self {
        self.set_health(health);
        self
    }

    /// Sets player displayed skin parts bitmask at index `10` (`Byte`).
    pub fn set_skin_parts(&mut self, parts: u8) {
        self.set(10, MetadataValue::Byte(parts as i8));
    }

    /// Builder helper setting player displayed skin parts bitmask at index `10`.
    pub fn with_skin_parts(mut self, parts: u8) -> Self {
        self.set_skin_parts(parts);
        self
    }

    /// Sets entity custom name at index `2` (`String`) for ArmorStand holograms / named mobs.
    pub fn set_custom_name(&mut self, name: impl Into<String>) {
        self.set(2, MetadataValue::String(name.into()));
    }

    /// Builder helper setting entity custom name at index `2`.
    pub fn with_custom_name(mut self, name: impl Into<String>) -> Self {
        self.set_custom_name(name);
        self
    }

    /// Sets entity `CustomNameVisible` flag at index `3` (`Byte`: `1` or `0`).
    pub fn set_custom_name_visible(&mut self, visible: bool) {
        self.set(3, MetadataValue::Byte(i8::from(visible)));
    }

    /// Builder helper setting entity `CustomNameVisible` flag at index `3`.
    pub fn with_custom_name_visible(mut self, visible: bool) -> Self {
        self.set_custom_name_visible(visible);
        self
    }

    /// Sets ArmorStand flags bitmask at index `10` (`Byte`: see [`armor_stand_flags`]).
    pub fn set_armor_stand_flags(&mut self, flags: u8) {
        self.set(10, MetadataValue::Byte(flags as i8));
    }

    /// Builder helper setting ArmorStand flags bitmask at index `10`.
    pub fn with_armor_stand_flags(mut self, flags: u8) -> Self {
        self.set_armor_stand_flags(flags);
        self
    }

    /// Sets dropped Item entity slot at index `10` (`Slot`).
    pub fn set_item_slot(&mut self, slot: Slot) {
        self.set(10, MetadataValue::Slot(slot));
    }

    /// Builder helper setting dropped Item entity slot at index `10`.
    pub fn with_item_slot(mut self, slot: Slot) -> Self {
        self.set_item_slot(slot);
        self
    }

    /// Encodes all entries followed by the `0x7F` terminator.
    pub fn encode(&self, writer: &mut PacketWriter) {
        for (&index, value) in &self.entries {
            let header = ((value.type_id() & 0x07) << 5) | (index & 0x1F);
            if header == METADATA_TERMINATOR {
                continue;
            }
            writer.write_u8(header);
            match value {
                MetadataValue::Byte(v) => writer.write_i8(*v),
                MetadataValue::Short(v) => writer.write_i16(*v),
                MetadataValue::Int(v) => writer.write_i32(*v),
                MetadataValue::Float(v) => writer.write_f32(*v),
                MetadataValue::String(v) => writer.write_string(v),
                MetadataValue::Slot(v) => writer.write_slot(v),
                MetadataValue::Vector3i(x, y, z) => {
                    writer.write_i32(*x);
                    writer.write_i32(*y);
                    writer.write_i32(*z);
                }
                MetadataValue::Rotation(x, y, z) => {
                    writer.write_f32(*x);
                    writer.write_f32(*y);
                    writer.write_f32(*z);
                }
            }
        }
        writer.write_u8(METADATA_TERMINATOR);
    }

    /// Decodes an [`EntityMetadata`] list until the `0x7F` terminator.
    pub fn decode(reader: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let mut meta = Self::new();
        loop {
            let header = reader.read_u8()?;
            if header == METADATA_TERMINATOR {
                return Ok(meta);
            }
            let type_id = (header >> 5) & 0x07;
            let index = header & 0x1F;
            let value = match type_id {
                0 => MetadataValue::Byte(reader.read_i8()?),
                1 => MetadataValue::Short(reader.read_i16()?),
                2 => MetadataValue::Int(reader.read_i32()?),
                3 => MetadataValue::Float(reader.read_f32()?),
                4 => MetadataValue::String(reader.read_string()?),
                5 => MetadataValue::Slot(reader.read_slot()?),
                6 => MetadataValue::Vector3i(
                    reader.read_i32()?,
                    reader.read_i32()?,
                    reader.read_i32()?,
                ),
                7 => MetadataValue::Rotation(
                    reader.read_f32()?,
                    reader.read_f32()?,
                    reader.read_f32()?,
                ),
                other => {
                    return Err(ProtocolError::InvalidMetadata(format!(
                        "unknown metadata type_id {other}"
                    )));
                }
            };
            meta.set(index, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a05777mc_types::ItemStack;

    #[test]
    fn metadata_round_trip_all_types() {
        let meta = EntityMetadata::new()
            .with_entity_flags(entity_flags::CROUCHED | entity_flags::SPRINTING)
            .with(1, MetadataValue::Short(300))
            .with(2, MetadataValue::Int(123_456))
            .with_health(19.5)
            .with(4, MetadataValue::String("Dinnerbone".to_string()))
            .with(5, MetadataValue::Slot(Some(ItemStack::new(264, 3, 0))))
            .with_skin_parts(0x7F)
            .with(12, MetadataValue::Vector3i(-10, 64, 200))
            .with(15, MetadataValue::Rotation(1.5, -2.25, 3.75));

        let mut writer = PacketWriter::new();
        meta.encode(&mut writer);
        assert_eq!(*writer.as_slice().last().unwrap(), METADATA_TERMINATOR);

        let mut reader = PacketReader::new(writer.as_slice());
        let decoded = EntityMetadata::decode(&mut reader).unwrap();
        assert!(reader.is_empty());
        assert_eq!(decoded, meta);
        assert_eq!(
            decoded.get(0),
            Some(&MetadataValue::Byte(
                (entity_flags::CROUCHED | entity_flags::SPRINTING) as i8
            ))
        );
        assert_eq!(decoded.get(6), Some(&MetadataValue::Float(19.5)));
        assert_eq!(decoded.get(10), Some(&MetadataValue::Byte(0x7F)));
    }

    #[test]
    fn metadata_empty_terminates_with_0x7f() {
        let meta = EntityMetadata::new();
        let mut w = PacketWriter::new();
        meta.encode(&mut w);
        assert_eq!(w.as_slice(), &[0x7F]);
        let mut r = PacketReader::new(w.as_slice());
        let decoded = EntityMetadata::decode(&mut r).unwrap();
        assert!(decoded.is_empty());
        assert!(r.is_empty());
    }

    #[test]
    fn metadata_hologram_and_dropped_item_helpers() {
        let holo = EntityMetadata::new()
            .with_entity_flags(entity_flags::INVISIBLE)
            .with_custom_name("§e§lBED WARS")
            .with_custom_name_visible(true)
            .with_armor_stand_flags(
                armor_stand_flags::SMALL | armor_stand_flags::NO_BASE_PLATE | armor_stand_flags::MARKER,
            );
        let mut w = PacketWriter::new();
        holo.encode(&mut w);
        let mut r = PacketReader::new(w.as_slice());
        let dec = EntityMetadata::decode(&mut r).unwrap();
        assert_eq!(dec, holo);

        let dropped = EntityMetadata::new().with_item_slot(Some(ItemStack::new(264, 1, 0)));
        w.clear();
        dropped.encode(&mut w);
        let mut r2 = PacketReader::new(w.as_slice());
        assert_eq!(EntityMetadata::decode(&mut r2).unwrap(), dropped);
    }
}
