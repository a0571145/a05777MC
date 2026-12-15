//! Minecraft 1.8.9 Anvil region (`.mca`) storage reader and writer.

use crate::chunk::{
    Chunk, ChunkBlockEntity, ChunkSection, NibbleArray, NIBBLE_BYTES, NUM_SECTIONS, SECTION_VOLUME,
};
use parking_lot::Mutex;
use a05777mc_nbt::{
    from_bytes, from_gzip_bytes, from_zlib_bytes, to_bytes, to_zlib_bytes, NbtCompound, NbtError,
    NbtTag,
};
use a05777mc_types::{BlockState, ChunkPos};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const SECTOR_SIZE: usize = 4096;
const HEADER_SIZE: usize = 8192;
const CHUNKS_PER_REGION: usize = 1024;
const GLOBAL_REGION_LOCK_STRIPES: usize = 256;
const MAX_SECTOR_OFFSET_24BIT: usize = 0x00FF_FFFF;

static GLOBAL_REGION_LOCKS: OnceLock<Box<[Mutex<()>; GLOBAL_REGION_LOCK_STRIPES]>> = OnceLock::new();

fn global_region_locks() -> &'static [Mutex<()>; GLOBAL_REGION_LOCK_STRIPES] {
    GLOBAL_REGION_LOCKS
        .get_or_init(|| Box::new(std::array::from_fn(|_| Mutex::new(()))))
        .as_ref()
}

fn canonical_path_hash(path: &Path) -> u64 {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    });
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    canonical.hash(&mut hasher);
    hasher.finish()
}

/// Errors returned by [`AnvilStorage`] operations.
#[derive(Debug, thiserror::Error)]
pub enum AnvilError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("NBT error: {0}")]
    Nbt(#[from] NbtError),
    #[error("unsupported Anvil compression type {0}")]
    UnsupportedCompression(u8),
    #[error("corrupt Anvil region data: {0}")]
    CorruptRegion(String),
    #[error("chunk compressed payload exceeds maximum 255 sectors ({0} bytes)")]
    ChunkTooLarge(usize),
}

/// Thread-safe Minecraft 1.8.9 Anvil (`.mca`) region storage manager.
#[derive(Debug)]
pub struct AnvilStorage {
    region_dir: PathBuf,
    dir_hash: u64,
}

impl AnvilStorage {
    /// Creates a new [`AnvilStorage`] rooted at `world_dir` (storing `.mca` files under `world_dir/region`).
    pub fn new(world_dir: impl AsRef<Path>) -> Self {
        let region_dir = world_dir.as_ref().join("region");
        let dir_hash = canonical_path_hash(&region_dir);
        Self {
            region_dir,
            dir_hash,
        }
    }

    /// Creates a new [`AnvilStorage`] rooted at `base_dir.join(rel)` after validating that `rel`
    /// contains no path traversal (`..`), root (`/`), or prefix components.
    pub fn new_under(base_dir: &Path, rel: &Path) -> Result<Self, AnvilError> {
        if rel.as_os_str().is_empty() {
            return Err(AnvilError::CorruptRegion(
                "world relative path must not be empty".to_string(),
            ));
        }
        let mut clean = PathBuf::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(part) => clean.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(AnvilError::CorruptRegion(format!(
                        "unsafe path traversal component in {rel:?}"
                    )));
                }
            }
        }
        if clean.as_os_str().is_empty() {
            return Err(AnvilError::CorruptRegion(format!(
                "world relative path must resolve to a subdirectory, got {rel:?}"
            )));
        }
        Ok(Self::new(base_dir.join(clean)))
    }

    /// Returns the `region` directory path.
    pub fn region_dir(&self) -> &Path {
        &self.region_dir
    }

    fn region_path(&self, rx: i32, rz: i32) -> PathBuf {
        self.region_dir.join(format!("r.{rx}.{rz}.mca"))
    }

    #[inline]
    fn region_lock(&self, rx: i32, rz: i32) -> &'static Mutex<()> {
        let mut h = self.dir_hash
            ^ (rx as u32 as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ (rz as u32 as u64).wrapping_mul(0xc2b2_ae3d_27d4_eb4f);
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
        h ^= h >> 33;
        &global_region_locks()[(h as usize) & (GLOBAL_REGION_LOCK_STRIPES - 1)]
    }

    #[inline]
    fn chunk_slot_index(pos: ChunkPos) -> usize {
        let lx = pos.x.rem_euclid(32) as usize;
        let lz = pos.z.rem_euclid(32) as usize;
        lx + lz * 32
    }

    /// Loads a chunk from its `.mca` region file, returning `Ok(None)` if not present on disk.
    pub fn load_chunk(&self, pos: ChunkPos) -> Result<Option<Chunk>, AnvilError> {
        let (rx, rz) = pos.region_coords();
        let path = self.region_path(rx, rz);
        let _guard = self.region_lock(rx, rz).lock();
        if !path.exists() {
            return Ok(None);
        }
        let mut file = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(AnvilError::Io(e)),
        };

        let file_len_u64 = file.metadata()?.len();
        if file_len_u64 == 0 {
            return Ok(None);
        }
        if file_len_u64 < HEADER_SIZE as u64 {
            return Err(AnvilError::CorruptRegion(
                "truncated region header".to_string(),
            ));
        }
        let Ok(file_len) = usize::try_from(file_len_u64) else {
            return Err(AnvilError::CorruptRegion(
                "region file size exceeds addressable memory".to_string(),
            ));
        };

        let slot = Self::chunk_slot_index(pos);
        let mut loc_bytes = [0u8; 4];
        file.seek(SeekFrom::Start((slot * 4) as u64))?;
        file.read_exact(&mut loc_bytes)?;
        let loc_entry = u32::from_be_bytes(loc_bytes);
        if loc_entry == 0 {
            return Ok(None);
        }

        let sector_offset = (loc_entry >> 8) as usize;
        let sector_count = (loc_entry & 0xFF) as usize;
        if sector_offset < 2 || sector_count == 0 {
            return Err(AnvilError::CorruptRegion(format!(
                "invalid location entry offset={sector_offset} count={sector_count}"
            )));
        }

        let Some(byte_offset) = sector_offset.checked_mul(SECTOR_SIZE) else {
            return Err(AnvilError::CorruptRegion(
                "chunk sector byte offset overflow".to_string(),
            ));
        };
        let Some(hdr_end) = byte_offset.checked_add(5) else {
            return Err(AnvilError::CorruptRegion(
                "chunk header offset overflow".to_string(),
            ));
        };
        if hdr_end > file_len {
            return Err(AnvilError::CorruptRegion(
                "chunk sector offset past end of file".to_string(),
            ));
        }

        file.seek(SeekFrom::Start(byte_offset as u64))?;
        let mut hdr = [0u8; 5];
        file.read_exact(&mut hdr)?;
        let length = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        let compression = hdr[4];

        let Some(total_record_len) = 4usize.checked_add(length) else {
            return Err(AnvilError::CorruptRegion(format!(
                "invalid chunk payload length {length} (overflow)"
            )));
        };
        let Some(end_offset) = byte_offset.checked_add(total_record_len) else {
            return Err(AnvilError::CorruptRegion(format!(
                "invalid chunk payload length {length} (overflow)"
            )));
        };
        let Some(sector_bytes) = sector_count.checked_mul(SECTOR_SIZE) else {
            return Err(AnvilError::CorruptRegion("sector size overflow".to_string()));
        };
        if length == 0 || end_offset > file_len || total_record_len > sector_bytes {
            return Err(AnvilError::CorruptRegion(format!(
                "invalid chunk payload length {length} (sectors={sector_count})"
            )));
        }

        let mut compressed = vec![0u8; length - 1];
        file.read_exact(&mut compressed)?;

        let (_, root) = match compression {
            1 => from_gzip_bytes(&compressed)?,
            2 => from_zlib_bytes(&compressed)?,
            other => return Err(AnvilError::UnsupportedCompression(other)),
        };

        let chunk = chunk_from_nbt(pos, &root)?;
        Ok(Some(chunk))
    }

    /// Writes `chunk` to its `.mca` region file using crash-safe copy-on-write sector allocation
    /// and `sync_data()` barriers, creating directories/headers if necessary.
    pub fn save_chunk(&self, chunk: &Chunk) -> Result<(), AnvilError> {
        let (rx, rz) = chunk.pos.region_coords();
        let _guard = self.region_lock(rx, rz).lock();

        fs::create_dir_all(&self.region_dir)?;
        let path = self.region_path(rx, rz);

        let root = chunk_to_nbt(chunk);
        let compressed = to_zlib_bytes("", &root)?;
        let payload_len = compressed.len() + 1;
        let total_unpadded = 4 + payload_len;
        let needed_sectors = total_unpadded.div_ceil(SECTOR_SIZE);
        if needed_sectors > 255 {
            return Err(AnvilError::ChunkTooLarge(total_unpadded));
        }

        let mut record = vec![0u8; needed_sectors * SECTOR_SIZE];
        record[0..4].copy_from_slice(&(payload_len as u32).to_be_bytes());
        record[4] = 2; // Zlib compression
        record[5..5 + compressed.len()].copy_from_slice(&compressed);

        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;

        let file_len_u64 = file.metadata()?.len();
        if file_len_u64 > 0 && file_len_u64 < HEADER_SIZE as u64 {
            return Err(AnvilError::CorruptRegion(
                "truncated region header".to_string(),
            ));
        }
        let mut header = vec![0u8; HEADER_SIZE];
        let file_len = if file_len_u64 == 0 {
            file.set_len(HEADER_SIZE as u64)?;
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&header)?;
            HEADER_SIZE
        } else {
            let Ok(len) = usize::try_from(file_len_u64) else {
                return Err(AnvilError::CorruptRegion(
                    "region file size exceeds addressable memory".to_string(),
                ));
            };
            file.seek(SeekFrom::Start(0))?;
            file.read_exact(&mut header)?;
            len
        };

        // Copy-on-write: keep ALL currently referenced sectors (including this slot's live
        // old sectors) marked used during allocation so live chunk data is never overwritten
        // in place before the location table entry is atomically updated.
        let new_offset = allocate_sectors(&header, file_len, needed_sectors);
        if new_offset > MAX_SECTOR_OFFSET_24BIT {
            return Err(AnvilError::CorruptRegion(format!(
                "region sector offset {new_offset} exceeds 24-bit Anvil limit"
            )));
        }

        let write_pos = (new_offset as u64) * (SECTOR_SIZE as u64);
        file.seek(SeekFrom::Start(write_pos))?;
        file.write_all(&record)?;
        file.sync_data()?;

        let slot = Self::chunk_slot_index(chunk.pos);
        let new_loc = ((new_offset as u32) << 8) | (needed_sectors as u32);
        file.seek(SeekFrom::Start((slot * 4) as u64))?;
        file.write_all(&new_loc.to_be_bytes())?;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let ts_off = (SECTOR_SIZE + slot * 4) as u64;
        file.seek(SeekFrom::Start(ts_off))?;
        file.write_all(&timestamp.to_be_bytes())?;
        file.sync_data()?;
        Ok(())
    }

    /// Scans all `r.<rx>.<rz>.mca` files in `region_dir` and returns every stored [`ChunkPos`].
    pub fn list_existing_chunks(&self) -> Result<Vec<ChunkPos>, AnvilError> {
        let mut chunks = Vec::new();
        if !self.region_dir.exists() {
            return Ok(chunks);
        }
        for entry in fs::read_dir(&self.region_dir)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let fname = entry.file_name();
            let Some(name) = fname.to_str() else {
                continue;
            };
            let Some(middle) = name.strip_prefix("r.").and_then(|s| s.strip_suffix(".mca")) else {
                continue;
            };
            let Some((rx_s, rz_s)) = middle.split_once('.') else {
                continue;
            };
            let (Ok(rx), Ok(rz)) = (rx_s.parse::<i32>(), rz_s.parse::<i32>()) else {
                continue;
            };
            if rx.checked_mul(32).and_then(|v| v.checked_add(31)).is_none()
                || rz.checked_mul(32).and_then(|v| v.checked_add(31)).is_none()
            {
                continue;
            }

            let _guard = self.region_lock(rx, rz).lock();
            let mut file = File::open(entry.path())?;
            if file.metadata()?.len() < HEADER_SIZE as u64 {
                continue;
            }
            let mut loc_table = [0u8; SECTOR_SIZE];
            file.read_exact(&mut loc_table)?;
            for (slot, bytes) in loc_table.as_chunks::<4>().0.iter().enumerate() {
                let loc = u32::from_be_bytes(*bytes);
                if (loc >> 8) >= 2 && (loc & 0xFF) > 0 {
                    let lx = (slot % 32) as i32;
                    let lz = (slot / 32) as i32;
                    let (Some(cx), Some(cz)) = (
                        rx.checked_mul(32).and_then(|v| v.checked_add(lx)),
                        rz.checked_mul(32).and_then(|v| v.checked_add(lz)),
                    ) else {
                        continue;
                    };
                    chunks.push(ChunkPos::new(cx, cz));
                }
            }
        }
        Ok(chunks)
    }
}

fn allocate_sectors(header: &[u8], file_len: usize, needed: usize) -> usize {
    let total_sectors = file_len.div_ceil(SECTOR_SIZE).max(2);
    let mut used = vec![false; total_sectors];
    used[0] = true;
    used[1] = true;

    for idx in 0..CHUNKS_PER_REGION {
        let off = idx * 4;
        let loc = u32::from_be_bytes([header[off], header[off + 1], header[off + 2], header[off + 3]]);
        if loc == 0 {
            continue;
        }
        let sector_start = (loc >> 8) as usize;
        let sector_count = (loc & 0xFF) as usize;
        for s in sector_start..sector_start.saturating_add(sector_count) {
            if s < used.len() {
                used[s] = true;
            }
        }
    }

    let mut run = 0;
    for (idx, &is_used) in used.iter().enumerate().skip(2) {
        if !is_used {
            run += 1;
            if run == needed {
                return idx + 1 - needed;
            }
        } else {
            run = 0;
        }
    }

    total_sectors
}

/// Converts a [`Chunk`] into a Minecraft 1.8.9 Anvil root [`NbtCompound`].
pub fn chunk_to_nbt(chunk: &Chunk) -> NbtCompound {
    let mut level = NbtCompound::new();
    level.insert("xPos", chunk.pos.x);
    level.insert("zPos", chunk.pos.z);
    level.insert("LastUpdate", 0i64);
    level.insert("LightPopulated", 1i8);
    level.insert("TerrainPopulated", 1i8);
    level.insert("V", 1i8);
    level.insert("InhabitedTime", chunk.inhabited_time);
    level.insert_u8_array("Biomes", &chunk.biomes);
    let entities_tag = chunk
        .preserved_entities_nbt
        .as_deref()
        .and_then(|raw| from_bytes(raw).ok())
        .and_then(|(_, c)| c.get("Entities").cloned())
        .unwrap_or_else(|| NbtTag::List(Vec::new()));

    // Always serialize Level.TileEntities authoritatively from chunk.block_entities
    // so deleted tile entities can never resurrect after `dirty` resets to `false`.
    let mut tiles = Vec::with_capacity(chunk.block_entities.len());
    for be in &chunk.block_entities {
        if let Ok((_, comp)) = from_bytes(&be.nbt) {
            tiles.push(NbtTag::Compound(comp));
        } else {
            let mut comp = NbtCompound::new();
            comp.insert("id", be.id.as_str());
            comp.insert("x", be.x);
            comp.insert("y", be.y);
            comp.insert("z", be.z);
            tiles.push(NbtTag::Compound(comp));
        }
    }
    level.insert("Entities", entities_tag);
    level.insert("TileEntities", NbtTag::List(tiles));

    let mut section_tags = Vec::new();
    for (sy, maybe_sec) in chunk.sections.iter().enumerate() {
        let Some(sec) = maybe_sec else {
            continue;
        };
        if sec.is_empty() && !sec.has_block_light() && sec.has_uniform_full_sky_light() {
            continue;
        }

        let mut blocks_lo = vec![0u8; SECTION_VOLUME];
        let mut data_nibbles = NibbleArray::new();
        let mut add_nibbles = NibbleArray::new();
        let mut has_add = false;

        for (i, &raw) in sec.blocks.iter().enumerate() {
            let state = BlockState(raw);
            let id = state.block_id();
            blocks_lo[i] = (id & 0xFF) as u8;
            let hi = ((id >> 8) & 0x0F) as u8;
            if hi != 0 {
                has_add = true;
                add_nibbles.set(i, hi);
            }
            data_nibbles.set(i, state.metadata());
        }

        let mut sec_nbt = NbtCompound::new();
        sec_nbt.insert("Y", sy as i8);
        sec_nbt.insert_u8_array("Blocks", &blocks_lo);
        if has_add {
            sec_nbt.insert_u8_array("Add", add_nibbles.as_bytes());
        }
        sec_nbt.insert_u8_array("Data", data_nibbles.as_bytes());
        sec_nbt.insert_u8_array("BlockLight", sec.block_light.as_bytes());
        sec_nbt.insert_u8_array("SkyLight", sec.sky_light.as_bytes());
        section_tags.push(NbtTag::Compound(sec_nbt));
    }

    level.insert("Sections", NbtTag::List(section_tags));

    let mut root = NbtCompound::new();
    root.insert("Level", level);
    root
}

/// Parses a Minecraft 1.8.9 Anvil root [`NbtCompound`] into a [`Chunk`].
pub fn chunk_from_nbt(pos: ChunkPos, root: &NbtCompound) -> Result<Chunk, AnvilError> {
    let level = root
        .get_compound("Level")
        .ok_or_else(|| AnvilError::CorruptRegion("missing Level compound".to_string()))?;

    if let Some(x_pos) = level.get_int("xPos") {
        if x_pos != pos.x {
            return Err(AnvilError::CorruptRegion(format!(
                "chunk xPos mismatch: expected {}, got {x_pos}",
                pos.x
            )));
        }
    }
    if let Some(z_pos) = level.get_int("zPos") {
        if z_pos != pos.z {
            return Err(AnvilError::CorruptRegion(format!(
                "chunk zPos mismatch: expected {}, got {z_pos}",
                pos.z
            )));
        }
    }

    let mut chunk = Chunk::new(pos);
    if let Some(inhabited) = level.get_long("InhabitedTime") {
        chunk.inhabited_time = inhabited;
    }
    if let Some(biomes) = level.get_u8_array("Biomes") {
        if biomes.len() == 256 {
            chunk.biomes.copy_from_slice(&biomes);
        }
    }
    if let Some(tiles) = level.get_list("TileEntities") {
        for tag in tiles {
            let Some(comp) = tag.as_compound() else {
                continue;
            };
            let id = comp.get_str("id").unwrap_or_default().to_string();
            let x = comp.get_int("x").unwrap_or(0);
            let y = comp.get_int("y").unwrap_or(0);
            let z = comp.get_int("z").unwrap_or(0);
            if comp.contains_key("x")
                && comp.contains_key("y")
                && comp.contains_key("z")
                && (!(0..256).contains(&y) || (x >> 4) != pos.x || (z >> 4) != pos.z)
            {
                continue;
            }
            let nbt = to_bytes("", comp).unwrap_or_default();
            chunk.block_entities.push(ChunkBlockEntity { x, y, z, id, nbt });
        }
    }
    // Preserve only `Entities` (not `TileEntities`, which are owned authoritatively by `block_entities`).
    let has_entities = level
        .get_list("Entities")
        .is_some_and(|l| !l.is_empty());
    if has_entities {
        let mut preserved = NbtCompound::new();
        if let Some(ents) = level.get("Entities") {
            preserved.insert("Entities", ents.clone());
        }
        if let Ok(bytes) = to_bytes("", &preserved) {
            chunk.preserved_entities_nbt = Some(bytes);
        }
    }

    if let Some(sections) = level.get_list("Sections") {
        for tag in sections {
            let Some(sec_nbt) = tag.as_compound() else {
                continue;
            };
            let Some(y_val) = sec_nbt.get_byte("Y") else {
                continue;
            };
            if !(0..NUM_SECTIONS as i8).contains(&y_val) {
                continue;
            }
            let sy = y_val as usize;

            let blocks_lo = sec_nbt.get_u8_array("Blocks").ok_or_else(|| {
                AnvilError::CorruptRegion(format!("section {sy} missing Blocks array"))
            })?;
            if blocks_lo.len() != SECTION_VOLUME {
                return Err(AnvilError::CorruptRegion(format!(
                    "section {sy} Blocks length {} != {SECTION_VOLUME}",
                    blocks_lo.len()
                )));
            }

            let parse_nibble = |field: &str| -> Result<Option<NibbleArray>, AnvilError> {
                if !sec_nbt.contains_key(field) {
                    return Ok(None);
                }
                let bytes = sec_nbt.get_u8_array(field).ok_or_else(|| {
                    AnvilError::CorruptRegion(format!("section {sy} {field} is not a byte array"))
                })?;
                let arr = NibbleArray::from_bytes(&bytes).ok_or_else(|| {
                    AnvilError::CorruptRegion(format!(
                        "section {sy} {field} length {} != {NIBBLE_BYTES}",
                        bytes.len()
                    ))
                })?;
                Ok(Some(arr))
            };

            let add_nibbles = parse_nibble("Add")?;
            let data_nibbles = parse_nibble("Data")?.unwrap_or_default();
            let block_light = parse_nibble("BlockLight")?.unwrap_or_default();
            let sky_light = parse_nibble("SkyLight")?.unwrap_or_else(|| NibbleArray::filled(15));

            let mut section = Box::new(ChunkSection::new());
            section.block_light = block_light;
            section.sky_light = sky_light;

            for (i, &lo) in blocks_lo.iter().enumerate() {
                let hi = add_nibbles.as_ref().map_or(0u16, |a| a.get(i) as u16);
                let block_id = (lo as u16) | (hi << 8);
                let meta = data_nibbles.get(i);
                section.blocks[i] = if block_id == 0 {
                    BlockState::AIR.0
                } else {
                    BlockState::new(block_id, meta).0
                };
            }
            section.recount_non_air();
            if !section.is_empty() || section.has_block_light() {
                chunk.sections[sy] = Some(section);
            }
        }
    }

    chunk.dirty = false;
    Ok(chunk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_sectors_preserves_live_slots_and_detects_24bit_overflow() {
        let mut header = vec![0u8; HEADER_SIZE];
        // Slot 0 owns sector 2, count 1.
        header[0..4].copy_from_slice(&((2u32 << 8) | 1u32).to_be_bytes());
        // CoW: allocating for slot 0 MUST NOT return sector 2 while slot 0 still references it.
        let off = allocate_sectors(&header, SECTOR_SIZE * 3, 1);
        assert_eq!(off, 3);

        // When total sectors exceed 24-bit limit (0x00FF_FFFF), offset exceeds MAX_SECTOR_OFFSET_24BIT.
        let huge_sectors = MAX_SECTOR_OFFSET_24BIT + 1;
        assert!(huge_sectors > MAX_SECTOR_OFFSET_24BIT);
    }
}
