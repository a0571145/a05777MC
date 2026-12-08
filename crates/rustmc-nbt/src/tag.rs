//! Minecraft Named Binary Tag (NBT) data model (`NbtTag` and `NbtCompound`).

use std::collections::BTreeMap;

/// A Minecraft NBT tag value (tag IDs `0..=12`).
#[derive(Clone, Debug, PartialEq)]
pub enum NbtTag {
    /// TAG_End (ID 0)
    End,
    /// TAG_Byte (ID 1)
    Byte(i8),
    /// TAG_Short (ID 2)
    Short(i16),
    /// TAG_Int (ID 3)
    Int(i32),
    /// TAG_Long (ID 4)
    Long(i64),
    /// TAG_Float (ID 5)
    Float(f32),
    /// TAG_Double (ID 6)
    Double(f64),
    /// TAG_Byte_Array (ID 7)
    ByteArray(Vec<i8>),
    /// TAG_String (ID 8)
    String(String),
    /// TAG_List (ID 9)
    List(Vec<NbtTag>),
    /// TAG_Compound (ID 10)
    Compound(NbtCompound),
    /// TAG_Int_Array (ID 11)
    IntArray(Vec<i32>),
    /// TAG_Long_Array (ID 12)
    LongArray(Vec<i64>),
}

impl NbtTag {
    /// Returns the numeric NBT tag type ID (`0..=12`).
    pub const fn tag_id(&self) -> u8 {
        match self {
            Self::End => 0,
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(_) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }

    /// Returns the official NBT tag type name.
    pub const fn tag_name(&self) -> &'static str {
        match self {
            Self::End => "TAG_End",
            Self::Byte(_) => "TAG_Byte",
            Self::Short(_) => "TAG_Short",
            Self::Int(_) => "TAG_Int",
            Self::Long(_) => "TAG_Long",
            Self::Float(_) => "TAG_Float",
            Self::Double(_) => "TAG_Double",
            Self::ByteArray(_) => "TAG_Byte_Array",
            Self::String(_) => "TAG_String",
            Self::List(_) => "TAG_List",
            Self::Compound(_) => "TAG_Compound",
            Self::IntArray(_) => "TAG_Int_Array",
            Self::LongArray(_) => "TAG_Long_Array",
        }
    }

    pub fn as_byte(&self) -> Option<i8> {
        match self {
            Self::Byte(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_short(&self) -> Option<i16> {
        match self {
            Self::Short(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_long(&self) -> Option<i64> {
        match self {
            Self::Long(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f32> {
        match self {
            Self::Float(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_double(&self) -> Option<f64> {
        match self {
            Self::Double(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_byte_array(&self) -> Option<&[i8]> {
        match self {
            Self::ByteArray(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(v) => Some(v.as_str()),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[NbtTag]> {
        match self {
            Self::List(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn as_list_mut(&mut self) -> Option<&mut Vec<NbtTag>> {
        match self {
            Self::List(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_compound(&self) -> Option<&NbtCompound> {
        match self {
            Self::Compound(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_compound_mut(&mut self) -> Option<&mut NbtCompound> {
        match self {
            Self::Compound(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_int_array(&self) -> Option<&[i32]> {
        match self {
            Self::IntArray(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    pub fn as_long_array(&self) -> Option<&[i64]> {
        match self {
            Self::LongArray(v) => Some(v.as_slice()),
            _ => None,
        }
    }
}

impl From<i8> for NbtTag {
    fn from(v: i8) -> Self {
        Self::Byte(v)
    }
}

impl From<bool> for NbtTag {
    fn from(v: bool) -> Self {
        Self::Byte(if v { 1 } else { 0 })
    }
}

impl From<i16> for NbtTag {
    fn from(v: i16) -> Self {
        Self::Short(v)
    }
}

impl From<i32> for NbtTag {
    fn from(v: i32) -> Self {
        Self::Int(v)
    }
}

impl From<i64> for NbtTag {
    fn from(v: i64) -> Self {
        Self::Long(v)
    }
}

impl From<f32> for NbtTag {
    fn from(v: f32) -> Self {
        Self::Float(v)
    }
}

impl From<f64> for NbtTag {
    fn from(v: f64) -> Self {
        Self::Double(v)
    }
}

impl From<Vec<i8>> for NbtTag {
    fn from(v: Vec<i8>) -> Self {
        Self::ByteArray(v)
    }
}

impl From<String> for NbtTag {
    fn from(v: String) -> Self {
        Self::String(v)
    }
}

impl From<&str> for NbtTag {
    fn from(v: &str) -> Self {
        Self::String(v.to_owned())
    }
}

impl From<Vec<NbtTag>> for NbtTag {
    fn from(v: Vec<NbtTag>) -> Self {
        Self::List(v)
    }
}

impl From<NbtCompound> for NbtTag {
    fn from(v: NbtCompound) -> Self {
        Self::Compound(v)
    }
}

impl From<Vec<i32>> for NbtTag {
    fn from(v: Vec<i32>) -> Self {
        Self::IntArray(v)
    }
}

impl From<Vec<i64>> for NbtTag {
    fn from(v: Vec<i64>) -> Self {
        Self::LongArray(v)
    }
}

/// An ordered key-value map of named NBT tags (`TAG_Compound`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NbtCompound {
    entries: BTreeMap<String, NbtTag>,
}

impl NbtCompound {
    /// Creates an empty [`NbtCompound`].
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Returns the number of entries in this compound.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if the compound contains no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns `true` if `key` exists in this compound.
    pub fn contains_key(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Returns a reference to the tag stored under `key`.
    pub fn get(&self, key: &str) -> Option<&NbtTag> {
        self.entries.get(key)
    }

    /// Returns a mutable reference to the tag stored under `key`.
    pub fn get_mut(&mut self, key: &str) -> Option<&mut NbtTag> {
        self.entries.get_mut(key)
    }

    /// Inserts a key-value pair into the compound, returning any previous tag for `key`.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<NbtTag>) -> Option<NbtTag> {
        self.entries.insert(key.into(), value.into())
    }

    /// Removes `key` from the compound, returning its previous tag if present.
    pub fn remove(&mut self, key: &str) -> Option<NbtTag> {
        self.entries.remove(key)
    }

    /// Returns an iterator over `(&String, &NbtTag)` entries in sorted key order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &NbtTag)> {
        self.entries.iter()
    }

    /// Returns an iterator over keys in sorted order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.keys()
    }

    /// Returns an iterator over values in sorted key order.
    pub fn values(&self) -> impl Iterator<Item = &NbtTag> {
        self.entries.values()
    }

    pub fn get_byte(&self, key: &str) -> Option<i8> {
        self.entries.get(key).and_then(NbtTag::as_byte)
    }

    pub fn get_short(&self, key: &str) -> Option<i16> {
        self.entries.get(key).and_then(NbtTag::as_short)
    }

    pub fn get_int(&self, key: &str) -> Option<i32> {
        self.entries.get(key).and_then(NbtTag::as_int)
    }

    pub fn get_long(&self, key: &str) -> Option<i64> {
        self.entries.get(key).and_then(NbtTag::as_long)
    }

    pub fn get_float(&self, key: &str) -> Option<f32> {
        self.entries.get(key).and_then(NbtTag::as_float)
    }

    pub fn get_double(&self, key: &str) -> Option<f64> {
        self.entries.get(key).and_then(NbtTag::as_double)
    }

    pub fn get_byte_array(&self, key: &str) -> Option<&[i8]> {
        self.entries.get(key).and_then(NbtTag::as_byte_array)
    }

    /// Convenience helper that copies a `TAG_Byte_Array` into a `Vec<u8>`.
    pub fn get_u8_array(&self, key: &str) -> Option<Vec<u8>> {
        self.get_byte_array(key)
            .map(|slice| slice.iter().map(|&b| b as u8).collect())
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.entries.get(key).and_then(NbtTag::as_str)
    }

    pub fn get_list(&self, key: &str) -> Option<&[NbtTag]> {
        self.entries.get(key).and_then(NbtTag::as_list)
    }

    pub fn get_compound(&self, key: &str) -> Option<&NbtCompound> {
        self.entries.get(key).and_then(NbtTag::as_compound)
    }

    pub fn get_compound_mut(&mut self, key: &str) -> Option<&mut NbtCompound> {
        self.entries.get_mut(key).and_then(NbtTag::as_compound_mut)
    }

    pub fn get_int_array(&self, key: &str) -> Option<&[i32]> {
        self.entries.get(key).and_then(NbtTag::as_int_array)
    }

    pub fn get_long_array(&self, key: &str) -> Option<&[i64]> {
        self.entries.get(key).and_then(NbtTag::as_long_array)
    }

    /// Inserts a `&[u8]` slice as a `TAG_Byte_Array`.
    pub fn insert_u8_array(&mut self, key: impl Into<String>, data: &[u8]) -> Option<NbtTag> {
        let bytes: Vec<i8> = data.iter().map(|&b| b as i8).collect();
        self.insert(key, NbtTag::ByteArray(bytes))
    }
}

impl IntoIterator for NbtCompound {
    type Item = (String, NbtTag);
    type IntoIter = std::collections::btree_map::IntoIter<String, NbtTag>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.into_iter()
    }
}
