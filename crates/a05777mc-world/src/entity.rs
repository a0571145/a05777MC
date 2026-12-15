//! Entity ID allocation, Minecraft 1.8.9 player window inventory, and connected player state.

use a05777mc_types::{
    ChunkPos, EntityId, GameMode, GameProfile, ItemStack, Location, PlayerAbilities, Slot,
};
use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Instant;

/// Total number of slots in the Minecraft 1.8.9 player inventory window (`0..45`).
pub const PLAYER_INVENTORY_SLOTS: usize = 45;
/// First hotbar slot index in the player window (`36..=44`).
pub const HOTBAR_START: usize = 36;
/// First main inventory slot index in the player window (`9..=35`).
pub const MAIN_INVENTORY_START: usize = 9;
/// Maximum stack size for items placed via [`PlayerInventory::give_item`].
pub const MAX_STACK_SIZE: i8 = 64;

static EMPTY_SLOT: Slot = None;

/// Thread-safe monotonic allocator for [`EntityId`] values starting at `1`.
#[derive(Debug)]
pub struct EntityIdAllocator {
    next: AtomicI32,
}

impl Default for EntityIdAllocator {
    fn default() -> Self {
        Self::new()
    }
}

impl EntityIdAllocator {
    /// Creates an [`EntityIdAllocator`] starting at entity ID `1`.
    pub const fn new() -> Self {
        Self {
            next: AtomicI32::new(1),
        }
    }

    /// Creates an [`EntityIdAllocator`] starting at `start`.
    pub const fn starting_at(start: i32) -> Self {
        Self {
            next: AtomicI32::new(start),
        }
    }

    /// Allocates and returns the next unique positive [`EntityId`], wrapping cleanly from
    /// `i32::MAX` back to `1` and never emitting `<= 0`.
    pub fn allocate(&self) -> EntityId {
        let mut current = self.next.load(Ordering::Relaxed);
        loop {
            let id = if current <= 0 { 1 } else { current };
            let next_val = if id == i32::MAX { 1 } else { id + 1 };
            match self.next.compare_exchange_weak(
                current,
                next_val,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return EntityId(id),
                Err(actual) => current = actual,
            }
        }
    }
}

/// Minecraft 1.8.9 45-slot player inventory window:
/// - `0..=4`: crafting output + 2x2 grid
/// - `5..=8`: armor slots (helmet, chestplate, leggings, boots)
/// - `9..=35`: main inventory
/// - `36..=44`: hotbar (`held_slot` 0..=8 maps to `36 + held_slot`)
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerInventory {
    slots: [Slot; PLAYER_INVENTORY_SLOTS],
    pub held_slot: u8,
}

impl Default for PlayerInventory {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerInventory {
    /// Creates an empty [`PlayerInventory`] with `held_slot = 0`.
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
            held_slot: 0,
        }
    }

    /// Returns the active hotbar slot (`0..=8`).
    pub const fn held_slot(&self) -> u8 {
        self.held_slot
    }

    /// Sets the active hotbar slot if `slot < 9`.
    pub fn set_held_slot(&mut self, slot: u8) {
        if slot < 9 {
            self.held_slot = slot;
        }
    }

    /// Returns a reference to the item currently held in the active hotbar slot.
    pub fn held_item(&self) -> &Slot {
        let idx = HOTBAR_START + (self.held_slot.min(8) as usize);
        &self.slots[idx]
    }

    /// Returns a mutable reference to the item currently held in the active hotbar slot.
    pub fn held_item_mut(&mut self) -> &mut Slot {
        let idx = HOTBAR_START + (self.held_slot.min(8) as usize);
        &mut self.slots[idx]
    }

    /// Sets the contents of slot `index` (`0..45`). Out-of-bounds indices are ignored.
    pub fn set_slot(&mut self, index: usize, slot: Slot) {
        if index < PLAYER_INVENTORY_SLOTS {
            self.slots[index] = slot;
        }
    }

    /// Returns a reference to slot `index` (`0..45`), or `&None` if out of bounds.
    pub fn get_slot(&self, index: usize) -> &Slot {
        self.slots.get(index).unwrap_or(&EMPTY_SLOT)
    }

    /// Returns all 45 inventory slots as a slice.
    pub fn slots(&self) -> &[Slot] {
        &self.slots
    }

    fn give_item_detailed_on_slots(
        slots: &mut [Slot; PLAYER_INVENTORY_SLOTS],
        mut item: ItemStack,
    ) -> (Vec<usize>, Option<ItemStack>) {
        if item.is_empty() {
            return (Vec::new(), None);
        }

        let max_stack = item.max_stack_size().max(1);
        let order = (HOTBAR_START..PLAYER_INVENTORY_SLOTS).chain(MAIN_INVENTORY_START..HOTBAR_START);
        let mut modified = Vec::new();

        // Pass 1: merge into existing matching stacks up to `max_stack`.
        for idx in order.clone() {
            if item.count <= 0 {
                break;
            }
            if let Some(existing) = &mut slots[idx] {
                if item.can_stack_with(existing) && existing.count < max_stack {
                    let space = (max_stack - existing.count).min(item.count);
                    if space > 0 {
                        existing.count += space;
                        item.count -= space;
                        if !modified.contains(&idx) {
                            modified.push(idx);
                        }
                    }
                }
            }
        }

        // Pass 2: fill empty slots, splitting at `max_stack`.
        for idx in order {
            if item.count <= 0 {
                break;
            }
            let is_empty_slot = match &slots[idx] {
                None => true,
                Some(s) => s.is_empty(),
            };
            if is_empty_slot {
                let take = item.count.min(max_stack);
                let mut placed = item.clone();
                placed.count = take;
                slots[idx] = Some(placed);
                item.count -= take;
                if !modified.contains(&idx) {
                    modified.push(idx);
                }
            }
        }

        let remainder = if item.count > 0 { Some(item) } else { None };
        (modified, remainder)
    }

    /// Returns the total quantity of `item` that can currently fit into hotbar (`36..45`)
    /// and main inventory (`9..36`) without mutating the inventory.
    pub fn available_capacity_for(&self, item: &ItemStack) -> u32 {
        if item.is_empty() {
            return 0;
        }
        let max_stack = item.max_stack_size().max(1);
        let order = (HOTBAR_START..PLAYER_INVENTORY_SLOTS).chain(MAIN_INVENTORY_START..HOTBAR_START);
        let mut cap: u32 = 0;
        for idx in order {
            match &self.slots[idx] {
                None => cap = cap.saturating_add(max_stack as u32),
                Some(existing) if existing.is_empty() => {
                    cap = cap.saturating_add(max_stack as u32);
                }
                Some(existing) if item.can_stack_with(existing) && existing.count < max_stack => {
                    cap = cap.saturating_add((max_stack - existing.count) as u32);
                }
                _ => {}
            }
        }
        cap
    }

    /// Inserts as much of `item` as fits into the hotbar (`36..45`) then main inventory (`9..36`),
    /// merging into existing matching stacks first up to `item.max_stack_size()` and then filling
    /// empty slots (splitting at `max_stack`).
    ///
    /// Returns `(modified_slot_indices_deduped, remainder)`.
    pub fn give_item_detailed(&mut self, item: ItemStack) -> (Vec<usize>, Option<ItemStack>) {
        Self::give_item_detailed_on_slots(&mut self.slots, item)
    }

    /// Atomically inserts the entire `item` stack into the player's hotbar (`36..45`) then main
    /// inventory (`9..36`), respecting `item.max_stack_size()` and `item.can_stack_with()`.
    ///
    /// If the entire stack cannot fit, `self.slots` is left unmodified and `None` is returned;
    /// otherwise returns `Some(modified_slot_indices)`.
    pub fn give_item_all_or_nothing_slots(&mut self, item: ItemStack) -> Option<Vec<usize>> {
        if item.is_empty() {
            return Some(Vec::new());
        }
        let mut trial = self.slots.clone();
        let (modified, remainder) = Self::give_item_detailed_on_slots(&mut trial, item);
        if remainder.is_some() {
            return None;
        }
        self.slots = trial;
        Some(modified)
    }

    /// Attempts to insert `stack` into the player's hotbar (`36..=44`) then main inventory (`9..=35`),
    /// stacking onto matching items first. Leaves inventory unmodified and returns `false` if the
    /// entire stack cannot fit.
    pub fn give_item(&mut self, stack: ItemStack) -> bool {
        self.give_item_all_or_nothing_slots(stack).is_some()
    }
}

/// Complete mutable state of a connected player in the world.
#[derive(Clone, Debug)]
pub struct PlayerState {
    pub entity_id: EntityId,
    pub profile: GameProfile,
    pub location: Location,
    pub gamemode: GameMode,
    pub abilities: PlayerAbilities,
    pub health: f32,
    pub food: i32,
    pub food_saturation: f32,
    pub xp_bar: f32,
    pub xp_level: i32,
    pub total_xp: i32,
    pub inventory: PlayerInventory,
    pub sneaking: bool,
    pub sprinting: bool,
    pub ping: i32,
    pub view_distance: u8,
    pub skin_parts: u8,
    pub loaded_chunks: HashSet<ChunkPos>,
    pub client_brand: Option<String>,
    pub remote_addr: SocketAddr,
    pub bungee_forwarded: bool,
    pub last_keep_alive_id: i32,
    pub last_keep_alive_sent: Option<Instant>,
}

impl PlayerState {
    /// Creates a new [`PlayerState`] with default survival health/food/XP values.
    pub fn new(
        entity_id: EntityId,
        profile: GameProfile,
        location: Location,
        gamemode: GameMode,
        remote_addr: SocketAddr,
    ) -> Self {
        Self {
            entity_id,
            profile,
            location,
            gamemode,
            abilities: PlayerAbilities::from_gamemode(gamemode),
            health: 20.0,
            food: 20,
            food_saturation: 5.0,
            xp_bar: 0.0,
            xp_level: 0,
            total_xp: 0,
            inventory: PlayerInventory::new(),
            sneaking: false,
            sprinting: false,
            ping: 0,
            view_distance: 10,
            skin_parts: 0x7F,
            loaded_chunks: HashSet::new(),
            client_brand: None,
            remote_addr,
            bungee_forwarded: false,
            last_keep_alive_id: 0,
            last_keep_alive_sent: None,
        }
    }
}
