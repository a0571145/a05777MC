//! Multi-world registry (`WorldManager`) and fast O(changes) BedWars arena block rollback
//! (`ArenaChangeTracker`).

use crate::anvil::{AnvilError, AnvilStorage};
use crate::chunk::ChunkBlockEntity;
use crate::generator::WorldGenerator;
use crate::world::World;
use dashmap::DashMap;
use parking_lot::Mutex;
use a05777mc_types::{BlockPos, BlockState, Difficulty, Dimension};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

const WORLD_LOAD_LOCK_STRIPES: usize = 64;

/// Thread-safe registry managing multiple loaded [`World`] instances (e.g. `bw_lobby` and arenas).
pub struct WorldManager {
    worlds: DashMap<String, Arc<World>>,
    load_locks: Box<[Mutex<()>; WORLD_LOAD_LOCK_STRIPES]>,
}

impl Default for WorldManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldManager {
    /// Creates an empty [`WorldManager`].
    pub fn new() -> Self {
        Self {
            worlds: DashMap::new(),
            load_locks: Box::new(std::array::from_fn(|_| Mutex::new(()))),
        }
    }

    #[inline]
    fn load_lock(&self, name: &str) -> &Mutex<()> {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in name.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        &self.load_locks[(h as usize) & (WORLD_LOAD_LOCK_STRIPES - 1)]
    }

    /// Registers an existing [`World`] under `name`.
    pub fn register_world(&self, name: impl Into<String>, world: Arc<World>) {
        let world_name = name.into();
        let _guard = self.load_lock(&world_name).lock();
        self.worlds.insert(world_name, world);
    }

    /// Atomically returns the already-registered [`World`] for `name`, or constructs and
    /// registers a new writable Anvil-backed [`World`] pointing at `dir`.
    ///
    /// Concurrent callers loading the same `name` serialize on a per-world load lock so they
    /// never create split-brain `World`/`AnvilStorage` instances and always receive the exact
    /// same `Arc<World>`.
    pub fn get_or_load_anvil_world(
        &self,
        name: impl Into<String>,
        dir: impl AsRef<Path>,
        generator: Arc<dyn WorldGenerator>,
        difficulty: Difficulty,
        dimension: Dimension,
    ) -> Arc<World> {
        let world_name = name.into();
        if let Some(existing) = self.get_world(&world_name) {
            if existing.is_read_only() {
                tracing::warn!(
                    world = %world_name,
                    "get_or_load_anvil_world returned an already-loaded read-only world"
                );
            }
            return existing;
        }
        let _guard = self.load_lock(&world_name).lock();
        if let Some(existing) = self.get_world(&world_name) {
            if existing.is_read_only() {
                tracing::warn!(
                    world = %world_name,
                    "get_or_load_anvil_world returned an already-loaded read-only world"
                );
            }
            return existing;
        }
        let storage = AnvilStorage::new(dir);
        let world = Arc::new(World::new(
            world_name.clone(),
            generator,
            Some(storage),
            difficulty,
            dimension,
        ));
        self.worlds.insert(world_name, Arc::clone(&world));
        world
    }

    /// Atomically returns the already-registered [`World`] for `name`, or constructs and
    /// registers a new read-only Anvil-backed [`World`] pointing at `dir`.
    ///
    /// Concurrent callers loading the same `name` serialize on a per-world load lock so they
    /// never split-brain and always receive the exact same `Arc<World>`.
    pub fn get_or_load_anvil_world_readonly(
        &self,
        name: impl Into<String>,
        dir: impl AsRef<Path>,
        generator: Arc<dyn WorldGenerator>,
        difficulty: Difficulty,
        dimension: Dimension,
    ) -> Arc<World> {
        let world_name = name.into();
        if let Some(existing) = self.get_world(&world_name) {
            if !existing.is_read_only() {
                tracing::warn!(
                    world = %world_name,
                    "get_or_load_anvil_world_readonly returned an already-loaded writable world"
                );
            }
            return existing;
        }
        let _guard = self.load_lock(&world_name).lock();
        if let Some(existing) = self.get_world(&world_name) {
            if !existing.is_read_only() {
                tracing::warn!(
                    world = %world_name,
                    "get_or_load_anvil_world_readonly returned an already-loaded writable world"
                );
            }
            return existing;
        }
        let storage = AnvilStorage::new(dir);
        let world = Arc::new(World::new_readonly(
            world_name.clone(),
            generator,
            Some(storage),
            difficulty,
            dimension,
        ));
        self.worlds.insert(world_name, Arc::clone(&world));
        world
    }

    /// Creates and registers an Anvil-backed [`World`] pointing at `dir`.
    ///
    /// If a world with the same `name` was already registered, its dirty chunks are flushed and
    /// it is detached BEFORE constructing or publishing the new [`World`], preventing dual
    /// concurrent [`AnvilStorage`] access on the same directory and propagating save errors.
    pub fn load_anvil_world(
        &self,
        name: impl Into<String>,
        dir: impl AsRef<Path>,
        generator: Arc<dyn WorldGenerator>,
        difficulty: Difficulty,
        dimension: Dimension,
    ) -> Result<Arc<World>, AnvilError> {
        self.replace_anvil_world(
            name.into(),
            dir.as_ref(),
            generator,
            difficulty,
            dimension,
            false,
        )
    }

    /// Creates and registers a read-only Anvil-backed [`World`] pointing at `dir`.
    ///
    /// Dirty chunks in a read-only world are never saved back to `.mca` templates on disk.
    /// If a writable world with the same `name` was already registered, its dirty chunks are
    /// flushed and it is detached BEFORE constructing or publishing the new [`World`].
    pub fn load_anvil_world_readonly(
        &self,
        name: impl Into<String>,
        dir: impl AsRef<Path>,
        generator: Arc<dyn WorldGenerator>,
        difficulty: Difficulty,
        dimension: Dimension,
    ) -> Result<Arc<World>, AnvilError> {
        self.replace_anvil_world(
            name.into(),
            dir.as_ref(),
            generator,
            difficulty,
            dimension,
            true,
        )
    }

    fn replace_anvil_world(
        &self,
        world_name: String,
        dir: &Path,
        generator: Arc<dyn WorldGenerator>,
        difficulty: Difficulty,
        dimension: Dimension,
        read_only: bool,
    ) -> Result<Arc<World>, AnvilError> {
        let _guard = self.load_lock(&world_name).lock();

        // Flush and detach any previously registered world BEFORE constructing a new AnvilStorage
        // on the same directory, never holding a DashMap shard guard across blocking disk I/O.
        if let Some(prev) = self.get_world(&world_name) {
            prev.save_all_dirty()?;
            let removed = self
                .worlds
                .remove_if(&world_name, |_, w| Arc::ptr_eq(w, &prev))
                .is_some();
            if removed {
                if let Err(err) = prev.save_all_dirty() {
                    self.worlds.insert(world_name, prev);
                    return Err(err);
                }
            }
        }

        let storage = AnvilStorage::new(dir);
        let world = Arc::new(if read_only {
            World::new_readonly(
                world_name.clone(),
                generator,
                Some(storage),
                difficulty,
                dimension,
            )
        } else {
            World::new(
                world_name.clone(),
                generator,
                Some(storage),
                difficulty,
                dimension,
            )
        });
        self.worlds.insert(world_name, Arc::clone(&world));
        Ok(world)
    }

    /// Returns a handle to the registered world `name`, if loaded.
    pub fn get_world(&self, name: &str) -> Option<Arc<World>> {
        self.worlds.get(name).map(|entry| Arc::clone(entry.value()))
    }

    /// Returns the names of all registered worlds.
    pub fn world_names(&self) -> Vec<String> {
        self.worlds.iter().map(|entry| entry.key().clone()).collect()
    }

    /// Saves dirty chunks and unloads the world named `name`, returning `true` if it existed
    /// and the same `Arc<World>` instance was removed.
    ///
    /// Performs a final `save_all_dirty()` after removal from the registry to flush any final
    /// in-flight mutations made while the first save ran. If saving fails, the world remains
    /// registered so callers can retry [`Self::save_all`].
    pub fn unload_world(&self, name: &str) -> Result<bool, AnvilError> {
        let _guard = self.load_lock(name).lock();
        let Some(world) = self.get_world(name) else {
            return Ok(false);
        };
        world.save_all_dirty()?;
        let removed = self
            .worlds
            .remove_if(name, |_, w| Arc::ptr_eq(w, &world))
            .is_some();
        if removed {
            if let Err(err) = world.save_all_dirty() {
                self.worlds.insert(name.to_string(), world);
                return Err(err);
            }
        }
        Ok(removed)
    }

    /// Saves all dirty chunks across every registered world, returning the total saved chunk count.
    ///
    /// Snapshots world handles before performing disk I/O (never holding `DashMap` shard guards
    /// across disk writes) and continues saving all remaining healthy worlds if one world fails,
    /// returning the first error encountered at the end.
    pub fn save_all(&self) -> Result<usize, AnvilError> {
        let snapshot: Vec<Arc<World>> = self
            .worlds
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        let mut total = 0usize;
        let mut first_err: Option<AnvilError> = None;
        for world in snapshot {
            match world.save_all_dirty() {
                Ok(saved) => total += saved,
                Err(err) => {
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(total)
    }

    /// Advances world time by 1 tick across all registered worlds.
    pub fn tick_all(&self) {
        let snapshot: Vec<Arc<World>> = self
            .worlds
            .iter()
            .map(|entry| Arc::clone(entry.value()))
            .collect();
        for world in snapshot {
            world.tick_time();
        }
    }
}

/// Fast O(changes) block-delta and block-entity tracker for BedWars arena rollback and
/// player-placed block tracking.
#[derive(Clone, Debug, Default)]
pub struct ArenaChangeTracker {
    original_blocks: HashMap<BlockPos, BlockState>,
    original_block_entities: HashMap<BlockPos, Option<ChunkBlockEntity>>,
    player_placed: HashSet<BlockPos>,
}

impl ArenaChangeTracker {
    /// Creates an empty [`ArenaChangeTracker`].
    pub fn new() -> Self {
        Self {
            original_blocks: HashMap::new(),
            original_block_entities: HashMap::new(),
            player_placed: HashSet::new(),
        }
    }

    /// Records a block change at `pos` where `original_state` was the state prior to this change.
    ///
    /// Only the very first modification per coordinate records `original_state` so subsequent
    /// modifications preserve the true pre-match state for rollback.
    pub fn record_change(&mut self, pos: BlockPos, original_state: BlockState, player_placed: bool) {
        self.original_blocks.entry(pos).or_insert(original_state);
        if player_placed {
            self.player_placed.insert(pos);
        } else {
            self.player_placed.remove(&pos);
        }
    }

    /// Records a block change along with its original pre-change [`ChunkBlockEntity`] (if any).
    ///
    /// Only the first modification per coordinate records `original_state` and `original_entity`.
    pub fn record_change_with_entity(
        &mut self,
        pos: BlockPos,
        original_state: BlockState,
        original_entity: Option<ChunkBlockEntity>,
        player_placed: bool,
    ) {
        self.original_blocks.entry(pos).or_insert(original_state);
        self.original_block_entities
            .entry(pos)
            .or_insert(original_entity);
        if player_placed {
            self.player_placed.insert(pos);
        } else {
            self.player_placed.remove(&pos);
        }
    }

    /// Records the original pre-match [`ChunkBlockEntity`] at `pos` on first modification.
    pub fn record_block_entity(&mut self, pos: BlockPos, original_entity: Option<ChunkBlockEntity>) {
        self.original_block_entities
            .entry(pos)
            .or_insert(original_entity);
    }

    /// Captures both the current block state and any [`ChunkBlockEntity`] at `pos` from `world`
    /// before mutating `pos` (only recorded on the first modification per coordinate).
    pub fn record_change_in_world(&mut self, world: &World, pos: BlockPos, player_placed: bool) {
        self.original_blocks
            .entry(pos)
            .or_insert_with(|| world.get_block(pos));
        self.original_block_entities
            .entry(pos)
            .or_insert_with(|| world.get_block_entity(pos));
        if player_placed {
            self.player_placed.insert(pos);
        } else {
            self.player_placed.remove(&pos);
        }
    }

    /// Returns `true` if the block currently at `pos` was placed by a player during the match.
    pub fn is_player_placed(&self, pos: BlockPos) -> bool {
        self.player_placed.contains(&pos)
    }

    /// Returns the number of distinct block positions modified since the last rollback.
    pub fn changed_count(&self) -> usize {
        self.original_blocks.len()
    }

    /// Returns the number of tracked player-placed blocks.
    pub fn player_placed_count(&self) -> usize {
        self.player_placed.len()
    }

    /// Restores every modified block and tracked block entity in `world` to its original
    /// pre-match state in a single batched pass (recalculating lighting once per touched chunk),
    /// returning the list of restored `(BlockPos, BlockState)` pairs.
    pub fn rollback(&mut self, world: &World) -> Vec<(BlockPos, BlockState)> {
        let restored: Vec<(BlockPos, BlockState)> = self.original_blocks.drain().collect();
        let entity_restores: Vec<(BlockPos, Option<ChunkBlockEntity>)> =
            self.original_block_entities.drain().collect();
        world.set_blocks_and_entities_batch(&restored, &entity_restores);
        self.player_placed.clear();
        if self.original_blocks.capacity() > 256 {
            self.original_blocks.shrink_to_fit();
        }
        if self.original_block_entities.capacity() > 256 {
            self.original_block_entities.shrink_to_fit();
        }
        if self.player_placed.capacity() > 256 {
            self.player_placed.shrink_to_fit();
        }
        restored
    }
}
