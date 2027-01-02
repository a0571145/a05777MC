//! Server handle abstraction exposed to plugins, plus an in-memory [`testing::MockServerHandle`].

use crate::event::DamageCause;
use crate::plugin::PluginMetadata;
use a05777mc_types::{
    BlockPos, BlockState, ChatComponent, EntityId, GameMode, HologramSpec, ItemStack, Location,
    NpcSpec, ServerConfig, ServerLanguage, Slot, MC_VERSION_1_8_9, PROTOCOL_VERSION_1_8_9,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::Path;
use uuid::Uuid;

/// Read-only snapshot of an online player's state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlayerSnapshot {
    pub entity_id: EntityId,
    pub uuid: Uuid,
    pub username: String,
    pub location: Location,
    pub gamemode: GameMode,
    pub ping: i32,
    pub bungee_forwarded: bool,
    pub remote_addr: SocketAddr,
    pub world: String,
    pub protocol_version: i32,
    pub version_name: String,
    pub health: f32,
    pub food: i32,
    pub held_slot: u8,
    pub invisible: bool,
}

impl PlayerSnapshot {
    /// Creates a [`PlayerSnapshot`] with default 1.8.9 version, `"world"`, and full health/food.
    pub fn new(
        entity_id: EntityId,
        uuid: Uuid,
        username: impl Into<String>,
        location: Location,
        remote_addr: SocketAddr,
    ) -> Self {
        Self {
            entity_id,
            uuid,
            username: username.into(),
            location,
            gamemode: GameMode::Survival,
            ping: 0,
            bungee_forwarded: false,
            remote_addr,
            world: "world".to_string(),
            protocol_version: PROTOCOL_VERSION_1_8_9,
            version_name: MC_VERSION_1_8_9.to_string(),
            health: 20.0,
            food: 20,
            held_slot: 0,
            invisible: false,
        }
    }
}

/// Thread-safe handle allowing plugins to query and manipulate server state.
pub trait ServerHandle: Send + Sync {
    /// Returns the server's Minecraft version string (e.g., `"1.8.9"`).
    fn server_version(&self) -> &str;

    /// Returns a clone of the active [`ServerConfig`].
    fn config(&self) -> ServerConfig;

    /// Returns the active server language (`Zh` or `En`).
    fn language(&self) -> ServerLanguage {
        self.config().language
    }

    /// Returns snapshots of all currently online players.
    fn online_players(&self) -> Vec<PlayerSnapshot>;

    /// Returns the number of currently online players without cloning player snapshots.
    fn online_player_count(&self) -> usize {
        self.online_players().len()
    }

    /// Returns snapshots of all currently online players located in `world`.
    fn online_players_in_world(&self, world: &str) -> Vec<PlayerSnapshot> {
        self.online_players()
            .into_iter()
            .filter(|p| p.world == world)
            .collect()
    }

    /// Looks up an online player by UUID.
    fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot>;

    /// Looks up an online player by username (typically case-insensitive).
    fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot>;

    /// Sends a chat message to the specified player.
    fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()>;

    /// Sends an action-bar message above the player's hotbar.
    fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()>;

    /// Displays a title and/or subtitle with fade-in, stay, and fade-out durations in ticks.
    fn send_title(
        &self,
        uuid: Uuid,
        title: Option<ChatComponent>,
        subtitle: Option<ChatComponent>,
        fade_in: i32,
        stay: i32,
        fade_out: i32,
    ) -> anyhow::Result<()>;

    /// Broadcasts a chat message to all online players (and console).
    fn broadcast(&self, message: ChatComponent);

    /// Disconnects the player with the specified reason.
    fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()>;

    /// Teleports the player to `location`.
    fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()>;

    /// Updates the player's [`GameMode`].
    fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()>;

    /// Sends a raw plugin message (`0x3F` S->C) on `channel` via the player's connection.
    fn send_plugin_message(&self, uuid: Uuid, channel: &str, data: &[u8]) -> anyhow::Result<()>;

    /// Reads the [`BlockState`] at `pos` in the primary world.
    fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState>;

    /// Sets the [`BlockState`] at `pos` in the primary world.
    fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()>;

    /// Returns the current world time in ticks.
    fn world_time(&self) -> i64;

    /// Sets the current world time in ticks.
    fn set_world_time(&self, time: i64);

    /// Returns the server's recent ticks-per-second measurement.
    fn tps(&self) -> f64;

    /// Triggers a world save.
    fn save_world(&self) -> anyhow::Result<()>;

    /// Requests a graceful server shutdown.
    fn request_shutdown(&self);

    /// Returns metadata for all loaded plugins.
    fn loaded_plugins(&self) -> Vec<PluginMetadata>;

    /// Sends a message to the server console.
    fn send_console_message(&self, message: ChatComponent);

    // ---- Multi-world APIs ----

    /// Returns the names of all currently loaded worlds.
    fn world_names(&self) -> Vec<String> {
        vec!["world".to_string()]
    }

    /// Returns the name of the world the player `uuid` is currently in.
    fn player_world(&self, uuid: Uuid) -> Option<String> {
        self.get_player(uuid).map(|p| p.world)
    }

    /// Loads (or registers) a world named `name` from `dir` using `generator`.
    fn load_world(&self, _name: &str, _dir: &Path, _generator: &str) -> anyhow::Result<()> {
        Ok(())
    }

    /// Loads (or registers) a read-only world named `name` from `dir` using `generator`
    /// without persisting modifications back to disk.
    fn load_world_readonly(&self, name: &str, dir: &Path, generator: &str) -> anyhow::Result<()> {
        self.load_world(name, dir, generator)
    }

    /// Unloads a registered world named `name`, returning `true` if it was loaded and removed.
    fn unload_world(&self, _name: &str) -> bool {
        false
    }

    /// Registers an additional persistent lobby world (e.g., `"bedwars_lobby"`, `"duels_lobby"`)
    /// so host lobby protections and world routing recognize it.
    fn register_lobby_world(&self, _world: &str) {}

    /// Transfers player `uuid` into `world` at `location`.
    fn transfer_player_world(&self, _uuid: Uuid, _world: &str, _location: Location) -> bool {
        false
    }

    /// Reads the [`BlockState`] at `pos` in `world`.
    fn get_block_in(&self, _world: &str, pos: BlockPos) -> BlockState {
        self.get_block(pos).unwrap_or(BlockState::AIR)
    }

    /// Sets the [`BlockState`] at `pos` in `world`.
    fn set_block_in(&self, _world: &str, pos: BlockPos, state: BlockState) -> bool {
        self.set_block(pos, state).is_ok()
    }

    /// Applies a batch of block updates to `world`, returning how many succeeded.
    fn set_blocks_batch(&self, world: &str, blocks: &[(BlockPos, BlockState)]) -> usize {
        let mut applied = 0;
        for &(pos, state) in blocks {
            if self.set_block_in(world, pos, state) {
                applied += 1;
            }
        }
        applied
    }

    // ---- Inventory & Chest GUI APIs ----

    /// Sets player inventory slot `slot` (0..45 in standard 1.8.9 player window).
    fn set_player_slot(&self, _uuid: Uuid, _slot: usize, _item: Slot) -> bool {
        false
    }

    /// Reads player inventory slot `slot`.
    fn get_player_slot(&self, _uuid: Uuid, _slot: usize) -> Slot {
        None
    }

    /// Returns a snapshot of the player's inventory slots.
    fn get_player_inventory(&self, _uuid: Uuid) -> Vec<Slot> {
        Vec::new()
    }

    /// Clears all items from the player's inventory.
    fn clear_inventory(&self, _uuid: Uuid) {}

    /// Inserts `item` into the player's inventory, stacking where possible.
    fn give_item(&self, _uuid: Uuid, _item: ItemStack) -> bool {
        false
    }

    /// Returns the item currently held on `uuid`'s inventory cursor, if any.
    fn get_player_cursor_item(&self, _uuid: Uuid) -> Option<ItemStack> {
        None
    }

    /// Atomically verifies that `slot` holds `item_id` and `damage` with `count > 0`, takes up
    /// to `max_count` items from that slot (decrementing or clearing it), and returns the taken
    /// [`ItemStack`].
    fn take_matching_slot(
        &self,
        uuid: Uuid,
        slot: usize,
        item_id: i16,
        damage: i16,
        max_count: i8,
    ) -> Option<ItemStack> {
        if max_count <= 0 {
            return None;
        }
        let mut stack = self.get_player_slot(uuid, slot)?;
        if stack.is_empty() || stack.item_id != item_id || stack.damage != damage {
            return None;
        }
        let take = stack.count.min(max_count);
        let mut taken = stack.clone();
        taken.count = take;
        let remaining = if stack.count <= take {
            None
        } else {
            stack.count -= take;
            Some(stack)
        };
        if self.set_player_slot(uuid, slot, remaining) {
            Some(taken)
        } else {
            None
        }
    }

    /// Atomically verifies that `slot` holds `expected_item_id` (and `expected_damage` when
    /// `Some`), decrements its count by 1 (or clears the slot to `None`), and returns a
    /// single-item [`ItemStack`].
    fn consume_one_from_slot_if(
        &self,
        uuid: Uuid,
        slot: usize,
        expected_item_id: i16,
        expected_damage: Option<i16>,
    ) -> Option<ItemStack> {
        let mut stack = self.get_player_slot(uuid, slot)?;
        if stack.is_empty() || stack.item_id != expected_item_id {
            return None;
        }
        if let Some(dmg) = expected_damage {
            if stack.damage != dmg {
                return None;
            }
        }
        let mut single = stack.clone();
        single.count = 1;
        let remaining = if stack.count <= 1 {
            None
        } else {
            stack.count -= 1;
            Some(stack)
        };
        if self.set_player_slot(uuid, slot, remaining) {
            Some(single)
        } else {
            None
        }
    }

    /// Atomically verifies that `slot` holds `expected_item_id` (`count > 0`), decrements it by 1
    /// (or clears the slot when `count == 1`), and inserts `replacement` into inventory slots
    /// `9..45` (stacking onto matching stacks or placing into an empty slot).
    ///
    /// If the inventory cannot accommodate `replacement`, `slot` is left untouched and `false`
    /// is returned.
    fn convert_one_item_in_slot(
        &self,
        uuid: Uuid,
        slot: usize,
        expected_item_id: i16,
        replacement: ItemStack,
    ) -> bool {
        if replacement.is_empty() {
            return false;
        }
        let Some(original) = self.get_player_slot(uuid, slot) else {
            return false;
        };
        if original.is_empty() || original.item_id != expected_item_id {
            return false;
        }
        if original.count <= 1
            && (9..45).contains(&slot)
            && replacement.count <= replacement.max_stack_size()
        {
            return self.set_player_slot(uuid, slot, Some(replacement));
        }
        let updated = if original.count <= 1 {
            None
        } else {
            let mut dec = original.clone();
            dec.count -= 1;
            Some(dec)
        };
        if !self.set_player_slot(uuid, slot, updated) {
            return false;
        }
        if self.give_item(uuid, replacement) {
            true
        } else {
            let _ = self.set_player_slot(uuid, slot, Some(original));
            false
        }
    }

    /// Atomically verifies that the player's main+hotbar inventory (`9..45`) contains at least
    /// `amount` items matching `item_id` and deducts `amount` under a single inventory write lock.
    ///
    /// Returns `true` if `amount == 0` or the full `amount` was atomically deducted; returns
    /// `false` without mutating any slot if insufficient items are present.
    fn consume_items_atomic(&self, uuid: Uuid, item_id: i16, amount: u32) -> bool {
        if amount == 0 {
            return true;
        }
        let inv = self.get_player_inventory(uuid);
        let available: u32 = inv
            .iter()
            .skip(9)
            .take(36)
            .filter_map(|s| s.as_ref())
            .filter(|item| !item.is_empty() && item.item_id == item_id)
            .map(|item| u32::try_from(item.count).unwrap_or(0))
            .sum();
        if available < amount {
            return false;
        }
        let mut remaining = amount;
        for (slot_idx, slot) in inv.into_iter().enumerate().skip(9).take(36) {
            if remaining == 0 {
                break;
            }
            if let Some(mut item) = slot {
                if !item.is_empty() && item.item_id == item_id {
                    let count = u32::try_from(item.count).unwrap_or(0);
                    if count <= remaining {
                        remaining -= count;
                        let _ = self.set_player_slot(uuid, slot_idx, None);
                    } else {
                        item.count = (count - remaining) as i8;
                        remaining = 0;
                        let _ = self.set_player_slot(uuid, slot_idx, Some(item));
                    }
                }
            }
        }
        remaining == 0
    }

    /// Atomically places or merges `item` into the player's inventory under a single write lock,
    /// preferring `preferred_slot` first (if within `9..45` and empty or stackable), then stacking
    /// and filling remaining slots in `36..45` and `9..36`.
    ///
    /// Returns `Ok(())` when the entire stack was stored, or `Err(remainder)` containing only the
    /// items that could not fit.
    fn give_item_preferring_slot(
        &self,
        uuid: Uuid,
        preferred_slot: usize,
        mut item: ItemStack,
    ) -> Result<(), ItemStack> {
        if item.is_empty() {
            return Ok(());
        }
        let max_stack = item.max_stack_size();
        if (9..45).contains(&preferred_slot) {
            match self.get_player_slot(uuid, preferred_slot) {
                None => {
                    let put = item.count.min(max_stack);
                    let mut placed = item.clone();
                    placed.count = put;
                    if self.set_player_slot(uuid, preferred_slot, Some(placed)) {
                        item.count -= put;
                        if item.count <= 0 {
                            return Ok(());
                        }
                    }
                }
                Some(mut existing)
                    if existing.can_stack_with(&item) && existing.count < max_stack =>
                {
                    let add = item.count.min(max_stack - existing.count);
                    existing.count += add;
                    if self.set_player_slot(uuid, preferred_slot, Some(existing)) {
                        item.count -= add;
                        if item.count <= 0 {
                            return Ok(());
                        }
                    }
                }
                _ => {}
            }
        }
        if self.give_item(uuid, item.clone()) {
            Ok(())
        } else {
            Err(item)
        }
    }

    /// Opens a chest GUI window with `rows` rows (1..=6) and pre-populated `(slot, ItemStack)` items.
    fn open_chest_gui(
        &self,
        _uuid: Uuid,
        _window_id: u8,
        _title: ChatComponent,
        _rows: u8,
        _items: Vec<(usize, ItemStack)>,
    ) -> bool {
        false
    }

    /// Updates the contents of an already-open chest GUI window in-place without resetting the cursor.
    fn update_chest_gui(
        &self,
        uuid: Uuid,
        window_id: u8,
        rows: u8,
        items: Vec<(usize, ItemStack)>,
    ) -> bool {
        self.open_chest_gui(uuid, window_id, ChatComponent::text(""), rows, items)
    }

    /// Closes an open inventory window for `uuid`.
    fn close_window(&self, _uuid: Uuid, _window_id: u8) {}

    /// Forces a player's active hotbar slot (`0..=8`) and syncs `HeldItemChange` to the client.
    fn set_held_slot(&self, _uuid: Uuid, _slot: u8) {}

    // ---- Combat, Health, Effects, Audio/FX ----

    /// Sets the player's health (`0.0..=20.0`) and food level (`0..=20`).
    fn set_health(&self, _uuid: Uuid, _health: f32, _food: i32) {}

    /// Sets a player's food saturation level directly (syncing `UpdateHealth` cleanly).
    fn set_food_saturation(&self, _uuid: Uuid, _saturation: f32) {}

    /// Enables or disables vanilla hunger exhaustion drain for `uuid` (default `false` so
    /// no-food minigames like BedWars, Classic Duels, and Lobby never lose regen or sprint).
    fn set_hunger_drain(&self, _uuid: Uuid, _enabled: bool) {}

    /// Sets a player's remaining burn duration in server ticks (`0` extinguishes immediately).
    fn set_fire_ticks(&self, _uuid: Uuid, _ticks: i32) {}

    /// Returns a player's remaining burn duration in server ticks (`0` if not burning).
    fn get_fire_ticks(&self, _uuid: Uuid) -> i32 {
        0
    }

    /// Sends an experience bar update (`bar` in `0.0..=1.0`, `level`, `total_xp`) — e.g., for cooldown indicators.
    fn set_experience(&self, _uuid: Uuid, _bar: f32, _level: i32, _total_xp: i32) {}

    /// Grants `points` experience points (non-negative; ignored if `<= 0`) to `uuid`, advancing
    /// their level & XP bar using vanilla Minecraft experience thresholds and syncing `SetExperience`.
    fn add_experience(&self, _uuid: Uuid, _points: i32) {}

    /// Returns the player's current absorption hearts value (in health points, e.g. `4.0` = 2 hearts).
    fn get_player_absorption(&self, _uuid: Uuid) -> f32 {
        0.0
    }

    /// Applies damage to `uuid` from optional `attacker` with `cause`.
    fn damage_player(&self, _uuid: Uuid, _amount: f32, _attacker: Option<Uuid>, _cause: DamageCause) {}

    /// Overrides a player's maximum hurt-resistance (invulnerability) ticks (`20` = vanilla
    /// 10-tick i-frames; e.g., `4` = 2-tick Combo i-frames).
    fn set_player_max_no_damage_ticks(&self, _uuid: Uuid, _ticks: i32) {}

    /// Enables or disables zero-damage melee mode for `uuid` (e.g., Boxing Duels: melee hits
    /// deal `0.0` HP while preserving knockback, hurt flash `EntityStatus(2)`, hurt sound,
    /// i-frames, and [`crate::event::PlayerDamageEvent`]).
    fn set_player_zero_damage_melee(&self, _uuid: Uuid, _enabled: bool) {}

    /// Enables or disables opt-in armor durability damage when `uuid` takes combat hits
    /// (e.g., Combo and OP Duels with spare armor sets).
    fn set_player_armor_durability_damage(&self, _uuid: Uuid, _enabled: bool) {}

    /// Updates a player's flight abilities (`allow_flight`, `flying`) and syncs `PlayerAbilities`
    /// (e.g., for Adventure + flying + invisible spectators and replay viewers).
    fn set_player_flight(&self, _uuid: Uuid, _allow_flight: bool, _flying: bool) {}

    /// Sends an entity velocity vector `(vx, vy, vz)` to `uuid`.
    fn apply_velocity(&self, _uuid: Uuid, _vx: f64, _vy: f64, _vz: f64) {}

    /// Toggles invisibility for `uuid`.
    fn set_invisible(&self, _uuid: Uuid, _invisible: bool) {}

    /// Hides or reveals `target` from `viewer`'s perspective.
    fn set_player_hidden(&self, _viewer: Uuid, _target: Uuid, _hidden: bool) -> bool {
        false
    }

    /// Hides or reveals a batch of `targets` from `viewer`'s perspective.
    fn set_players_hidden_batch(
        &self,
        viewer: Uuid,
        targets: &[Uuid],
        hidden: bool,
    ) -> anyhow::Result<()> {
        for &target in targets {
            let _ = self.set_player_hidden(viewer, target, hidden);
        }
        Ok(())
    }

    /// Applies a potion effect to `uuid`.
    fn add_potion_effect(&self, _uuid: Uuid, _effect_id: i8, _amplifier: i8, _duration_ticks: i32) {
    }

    /// Returns `(amplifier, remaining_ticks)` for `effect_id` on `uuid`, if active.
    fn get_player_potion_effect(&self, _uuid: Uuid, _effect_id: i8) -> Option<(i8, i32)> {
        None
    }

    /// Applies a potion effect to `uuid` unless an active instance of `effect_id` already has a
    /// strictly higher amplifier or the same amplifier with a longer remaining duration.
    ///
    /// Returns `true` if the effect was applied or refreshed, or `false` if refused to prevent
    /// downgrading a stronger/longer active effect.
    fn add_potion_effect_if_stronger(
        &self,
        uuid: Uuid,
        effect_id: i8,
        amplifier: i8,
        duration_ticks: i32,
    ) -> bool {
        if duration_ticks <= 0 {
            return false;
        }
        if let Some((cur_amp, cur_dur)) = self.get_player_potion_effect(uuid, effect_id) {
            if cur_dur > 0
                && (cur_amp > amplifier || (cur_amp == amplifier && cur_dur > duration_ticks))
            {
                return false;
            }
        }
        self.add_potion_effect(uuid, effect_id, amplifier, duration_ticks);
        true
    }

    /// Removes a potion effect from `uuid`.
    fn remove_potion_effect(&self, _uuid: Uuid, _effect_id: i8) {}

    /// Plays a named sound effect to player `uuid` at `location`.
    fn play_sound(&self, _uuid: Uuid, _sound: &str, _location: Location, _volume: f32, _pitch: f32) {
    }

    /// Plays a named sound effect to all players in `world` near `location`.
    fn play_sound_world(
        &self,
        _world: &str,
        _sound: &str,
        _location: Location,
        _volume: f32,
        _pitch: f32,
    ) {
    }

    /// Spawns a particle burst in `world` at `location`.
    #[allow(clippy::too_many_arguments)]
    fn spawn_particle(
        &self,
        _world: &str,
        _particle_id: i32,
        _location: Location,
        _offset: (f32, f32, f32),
        _speed: f32,
        _count: i32,
    ) {
    }

    /// Broadcasts a world / level effect (`0x28`, e.g., `2002` splash potion) to viewers in `world`.
    fn send_world_effect(
        &self,
        _world: &str,
        _effect_id: i32,
        _pos: BlockPos,
        _data: i32,
        _disable_relative_volume: bool,
    ) {
    }

    /// Triggers an explosion in `world` at `location`.
    fn spawn_explosion(
        &self,
        _world: &str,
        _location: Location,
        _radius: f32,
        _knockback_players: bool,
    ) {
    }

    /// Triggers an explosion in `world` at `location` with explicit affected block offsets
    /// and per-player knockback impulses `(player_uuid, vx, vy, vz, grace_ticks)`.
    #[allow(clippy::too_many_arguments)]
    fn spawn_explosion_detailed(
        &self,
        world: &str,
        location: Location,
        radius: f32,
        _affected_blocks: &[BlockPos],
        player_impulses: &[(Uuid, f64, f64, f64, u32)],
    ) {
        self.spawn_explosion(world, location, radius, false);
        for &(pid, vx, vy, vz, grace) in player_impulses {
            self.apply_velocity_with_grace(pid, vx, vy, vz, grace);
        }
    }

    /// Sets the compass target (`SpawnPosition` `0x05`) for player `uuid`.
    fn set_compass_target(&self, _uuid: Uuid, _target: BlockPos) {}

    /// Returns `true` if player `uuid` is currently sneaking.
    fn is_player_sneaking(&self, _uuid: Uuid) -> bool {
        false
    }

    // ---- Scoreboard & Tablist ----

    /// Displays or updates the sidebar scoreboard for `uuid`.
    fn set_sidebar_scoreboard(&self, _uuid: Uuid, _title: &str, _lines: &[String]) {}

    /// Clears the sidebar scoreboard for `uuid`.
    fn clear_sidebar_scoreboard(&self, _uuid: Uuid) {}

    /// Sets or updates a scoreboard team entry for `target_player` as viewed by `viewer`.
    fn set_tablist_team(
        &self,
        _viewer: Uuid,
        _team_name: &str,
        _target_player: &str,
        _prefix: &str,
        _suffix: &str,
        _color: i8,
    ) {
    }

    /// Sets or updates a scoreboard team entry for `target_player` as viewed by `viewer`,
    /// additionally configuring the `see_friendly_invisibles` friendly flag.
    #[allow(clippy::too_many_arguments)]
    fn set_tablist_team_ex(
        &self,
        viewer: Uuid,
        team_name: &str,
        target_player: &str,
        prefix: &str,
        suffix: &str,
        color: i8,
        _see_friendly_invisibles: bool,
    ) {
        self.set_tablist_team(viewer, team_name, target_player, prefix, suffix, color);
    }

    /// Removes `target_player` from `team_name` in `viewer`'s scoreboard/tablist.
    fn remove_tablist_team_entry(&self, _viewer: Uuid, _team_name: &str, _target_player: &str) {}

    /// Sets the player list (Tab) header and footer for `uuid`.
    fn set_tablist_header_footer(
        &self,
        _uuid: Uuid,
        _header: ChatComponent,
        _footer: ChatComponent,
    ) {
    }

    // ---- Entity Passengers & Persistent Containers ----

    /// Mounts `passenger_uuid` on top of `vehicle_uuid`. Returns `true` if mounted.
    fn set_passenger(&self, _vehicle_uuid: Uuid, _passenger_uuid: Uuid) -> bool {
        false
    }

    /// Ejects any passenger currently riding `vehicle_uuid` and returns their UUID.
    fn eject_passenger(&self, _vehicle_uuid: Uuid) -> Option<Uuid> {
        None
    }

    /// Returns the UUID of the passenger currently riding `vehicle_uuid`, if any.
    fn get_passenger(&self, _vehicle_uuid: Uuid) -> Option<Uuid> {
        None
    }

    /// Returns the UUID of the vehicle currently carrying `passenger_uuid`, if any.
    fn get_vehicle(&self, _passenger_uuid: Uuid) -> Option<Uuid> {
        None
    }

    /// Deposits `item` into the 27-slot persistent chest container at `(world, pos)`.
    /// Returns `Ok(())` if completely stored, or `Err(remainder)` when full.
    fn deposit_to_chest(&self, _world: &str, _pos: BlockPos, item: ItemStack) -> Result<(), ItemStack> {
        Err(item)
    }

    /// Deposits `item` into `player_uuid`'s 27-slot personal ender chest.
    /// Returns `Ok(())` if completely stored, or `Err(remainder)` when full.
    fn deposit_to_ender_chest(
        &self,
        _player_uuid: Uuid,
        item: ItemStack,
    ) -> Result<(), ItemStack> {
        Err(item)
    }

    /// Opens the persistent chest container at `(world, pos)` for `player_uuid`.
    fn open_world_chest(&self, _player_uuid: Uuid, _world: &str, _pos: BlockPos) -> bool {
        false
    }

    /// Replaces all 27 slots of the persistent world chest at `(world, pos)` and refreshes any
    /// players currently viewing that chest.
    fn set_world_chest_contents(&self, _world: &str, _pos: BlockPos, _slots: Vec<Slot>) {}

    /// Removes and returns all non-empty items currently stored in the persistent world chest at
    /// `(world, pos)` (closing open viewers if any), e.g. when a chest block is broken.
    fn take_world_chest_contents(&self, _world: &str, _pos: BlockPos) -> Vec<Slot> {
        Vec::new()
    }

    /// Opens `player_uuid`'s personal ender chest GUI.
    fn open_ender_chest(&self, _player_uuid: Uuid) -> bool {
        false
    }

    /// Clears all persisted world chest containers inside `world`.
    fn clear_world_containers(&self, _world: &str) {}

    /// Clears `player_uuid`'s personal ender chest contents.
    fn clear_player_ender_chest(&self, _player_uuid: Uuid) {}

    // ---- Fake Entities / NPCs / Holograms / Drops / Mobs ----

    /// Spawns an interactive fake-player NPC and returns its assigned [`EntityId`].
    fn spawn_npc(&self, _spec: NpcSpec) -> EntityId {
        EntityId(0)
    }

    /// Despawns an NPC by [`EntityId`].
    fn despawn_npc(&self, _entity_id: EntityId) {}

    /// Updates an NPC's head/body yaw and pitch.
    fn update_npc_look(&self, _entity_id: EntityId, _yaw: f32, _pitch: f32) {}

    /// Moves an existing NPC to `location` (updating position, yaw, pitch, and ground flag).
    fn move_npc(&self, _entity_id: EntityId, _location: Location) {}

    /// Updates an NPC's equipment slot (`0` = held item, `1` = boots, `2` = leggings,
    /// `3` = chestplate, `4` = helmet).
    fn set_npc_equipment(&self, _entity_id: EntityId, _slot: i16, _item: Slot) {}

    /// Updates an NPC's entity metadata flags byte (index `0`: `0x01` fire, `0x02` sneak,
    /// `0x08` sprint, `0x10` use-item, `0x20` invisible).
    fn set_npc_flags(&self, _entity_id: EntityId, _flags: u8) {}

    /// Spawns a multi-line hologram and returns the [`EntityId`]s for each line.
    fn spawn_hologram(&self, _spec: HologramSpec) -> Vec<EntityId> {
        Vec::new()
    }

    /// Updates the text lines on existing hologram entities.
    fn update_hologram(&self, _entity_ids: &[EntityId], _lines: &[String]) {}

    /// Despawns hologram entities.
    fn despawn_hologram(&self, _entity_ids: &[EntityId]) {}

    /// Spawns a dropped item entity in `world` and returns its [`EntityId`].
    fn spawn_dropped_item(&self, _world: &str, _location: Location, _item: ItemStack) -> EntityId {
        EntityId(0)
    }

    /// Counts dropped items with matching `item_id` in `world` within `radius` blocks of `location`.
    fn count_dropped_items_near(
        &self,
        _world: &str,
        _location: Location,
        _radius: f64,
        _item_id: i16,
    ) -> u32 {
        0
    }

    /// Despawns all dropped item entities in `world`.
    fn despawn_dropped_items_in_world(&self, _world: &str) {}

    /// Despawns all arrow projectile entities in `world`.
    fn despawn_world_arrows(&self, _world: &str) {}

    /// Despawns an entity in `world`.
    fn despawn_entity(&self, _world: &str, _entity_id: EntityId) {}

    /// Spawns a mob entity in `world` and returns its [`EntityId`].
    fn spawn_mob(
        &self,
        _world: &str,
        _mob_type: u8,
        _location: Location,
        _custom_name: Option<String>,
    ) -> EntityId {
        EntityId(0)
    }

    /// Spawns a non-living object entity (e.g., Fireball, PrimedTNT, EnderPearl, Egg, Snowball, Arrow)
    /// in `world` and returns its [`EntityId`].
    fn spawn_object(
        &self,
        _world: &str,
        _kind: i8,
        _location: Location,
        _velocity: (f64, f64, f64),
        _data: i32,
    ) -> EntityId {
        EntityId(0)
    }

    /// Updates an entity's location (and optional velocity) in `world`.
    fn move_entity(
        &self,
        _world: &str,
        _entity_id: EntityId,
        _location: Location,
        _velocity: Option<(f64, f64, f64)>,
    ) {
    }

    /// Sends an entity velocity vector `(vx, vy, vz)` for `entity_id` in `world`.
    fn set_entity_velocity(
        &self,
        _world: &str,
        _entity_id: EntityId,
        _vx: f64,
        _vy: f64,
        _vz: f64,
    ) {
    }

    /// Updates the custom nameplate on an existing mob entity in `world`.
    fn update_mob_name(&self, _world: &str, _entity_id: EntityId, _custom_name: String) {}

    /// Broadcasts an entity status byte (e.g., hurt `2`, death `3`) for `entity_id` in `world`.
    fn send_entity_status(&self, _world: &str, _entity_id: EntityId, _status: i8) {}

    /// Broadcasts an entity animation packet (`0x0B`) for `entity_id` in `world`
    /// (`0` = SwingArm, `1` = TakeDamage, `4` = Crit, `5` = MagicCrit).
    fn send_entity_animation(&self, _world: &str, _entity_id: EntityId, _animation: u8) {}

    /// Returns the current [`Location`] of `entity_id` in `world`, if tracked.
    fn get_entity_location(&self, _world: &str, _entity_id: EntityId) -> Option<Location> {
        None
    }

    // ---- Cross-Version & Core Anticheat Hooks ----

    /// Returns the client's negotiated protocol version (e.g., `47` for 1.8.9, `778` for 26.4).
    fn player_protocol_version(&self, uuid: Uuid) -> Option<i32> {
        self.get_player(uuid).map(|p| p.protocol_version)
    }

    /// Returns the client's human-readable Minecraft version string (e.g., `"1.8.9"`, `"1.21.4"`).
    fn player_version_name(&self, uuid: Uuid) -> Option<String> {
        self.get_player(uuid).map(|p| p.version_name)
    }

    /// Exempts `uuid` from movement/combat anticheat checks for `ticks` ticks.
    fn anticheat_exempt_ticks(&self, _uuid: Uuid, _ticks: u32) {}

    /// Exempts `uuid` from movement-only anticheat checks for `ticks` ticks.
    fn anticheat_movement_exempt_ticks(&self, _uuid: Uuid, _ticks: u32) {}

    /// Notifies the core anticheat that plugin-placed blocks at `positions` in `world` are valid.
    fn notify_block_placed_for_anticheat(&self, _world: &str, _positions: &[BlockPos]) {}

    /// Registers an expected knockback vector `(vx, vy, vz)` with the core anticheat.
    fn anticheat_register_knockback(&self, _uuid: Uuid, _vx: f64, _vy: f64, _vz: f64) {}

    /// Applies an entity velocity vector `(vx, vy, vz)` to `uuid` and grants movement-only
    /// knockback physics grace ticks (`extra_movement_grace_ticks`) without wiping AntiKB verification.
    fn apply_velocity_with_grace(
        &self,
        uuid: Uuid,
        vx: f64,
        vy: f64,
        vz: f64,
        _extra_movement_grace_ticks: u32,
    ) {
        self.apply_velocity(uuid, vx, vy, vz);
    }

    /// Removes all active potion effects from `uuid` on both client and anticheat.
    fn clear_potion_effects(&self, _uuid: Uuid) {}

    /// Returns the configured spawn location of `world`, if loaded.
    fn world_spawn_location(&self, _world: &str) -> Option<Location> {
        None
    }

    /// Updates the runtime spawn location of `world`.
    fn set_world_spawn_location(&self, _world: &str, _location: Location) {}

    // ---- Player Skin / Textures APIs ----

    /// Updates `uuid`'s `"textures"` profile property (`value` + `signature`) and performs a live
    /// visual skin refresh for both other online viewers and the player's own client (`1.8.9–26.4+`).
    ///
    /// Returns `true` if `uuid` is currently online and the skin update was applied.
    fn set_player_skin(&self, _uuid: Uuid, _value: String, _signature: String) -> bool {
        false
    }

    /// Removes `uuid`'s `"textures"` profile property (reverting to default Steve/Alex) and
    /// performs a live visual refresh for both other viewers and the player's own client.
    ///
    /// Returns `true` if `uuid` is currently online and the skin clear was applied.
    fn clear_player_skin(&self, _uuid: Uuid) -> bool {
        false
    }

    /// Returns `uuid`'s currently active `"textures"` profile property as `(value, signature)`,
    /// or `None` if the player is offline or has no `"textures"` property set.
    fn get_player_skin(&self, _uuid: Uuid) -> Option<(String, Option<String>)> {
        None
    }
}

/// In-memory mock [`ServerHandle`] implementation for plugin unit and integration testing.
pub mod testing {
    use super::*;
    use parking_lot::{Mutex, RwLock};
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering};
    use std::sync::Arc;

    fn deposit_into_container_slots(slots: &mut [Slot], mut item: ItemStack) -> Result<(), ItemStack> {
        if item.is_empty() {
            return Ok(());
        }
        let max_stack = item.max_stack_size();
        for slot in slots.iter_mut() {
            if item.count <= 0 {
                return Ok(());
            }
            if let Some(existing) = slot {
                if existing.can_stack_with(&item) && existing.count < max_stack {
                    let add = item.count.min(max_stack - existing.count);
                    existing.count += add;
                    item.count -= add;
                }
            }
        }
        if item.count <= 0 {
            return Ok(());
        }
        for slot in slots.iter_mut() {
            if item.count <= 0 {
                return Ok(());
            }
            if slot.is_none() {
                let put = item.count.min(max_stack);
                let mut placed = item.clone();
                placed.count = put;
                *slot = Some(placed);
                item.count -= put;
            }
        }
        if item.count <= 0 {
            Ok(())
        } else {
            Err(item)
        }
    }

    const PLAYER_INVENTORY_SLOTS: usize = 45;
    const CHEST_CONTAINER_SLOTS: usize = 27;

    /// Recorded title packet payload on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedTitle {
        pub uuid: Uuid,
        pub title: Option<ChatComponent>,
        pub subtitle: Option<ChatComponent>,
        pub fade_in: i32,
        pub stay: i32,
        pub fade_out: i32,
    }

    /// Recorded plugin message payload on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RecordedPluginMessage {
        pub uuid: Uuid,
        pub channel: String,
        pub data: Vec<u8>,
    }

    /// Recorded chest GUI window opened on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedChestGui {
        pub uuid: Uuid,
        pub window_id: u8,
        pub title: ChatComponent,
        pub rows: u8,
        pub items: Vec<(usize, ItemStack)>,
    }

    /// Recorded damage call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedDamage {
        pub uuid: Uuid,
        pub amount: f32,
        pub attacker: Option<Uuid>,
        pub cause: DamageCause,
    }

    /// Recorded sound playback on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedSound {
        pub uuid: Option<Uuid>,
        pub world: Option<String>,
        pub sound: String,
        pub location: Location,
        pub volume: f32,
        pub pitch: f32,
    }

    /// Recorded explosion on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedExplosion {
        pub world: String,
        pub location: Location,
        pub radius: f32,
        pub knockback_players: bool,
    }

    /// Recorded spawned mob on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedMob {
        pub entity_id: EntityId,
        pub world: String,
        pub mob_type: u8,
        pub location: Location,
        pub custom_name: Option<String>,
    }

    /// Recorded dropped item entity on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedDrop {
        pub entity_id: EntityId,
        pub world: String,
        pub location: Location,
        pub item: ItemStack,
    }

    /// Recorded spawned object entity (Fireball, PrimedTNT, EnderPearl, Egg, Snowball, Arrow, etc.)
    /// on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedObject {
        pub entity_id: EntityId,
        pub world: String,
        pub kind: i8,
        pub location: Location,
        pub velocity: (f64, f64, f64),
        pub data: i32,
    }

    /// Recorded `move_entity` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedEntityMove {
        pub world: String,
        pub entity_id: EntityId,
        pub location: Location,
        pub velocity: Option<(f64, f64, f64)>,
    }

    /// Recorded `set_entity_velocity` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedEntityVelocity {
        pub world: String,
        pub entity_id: EntityId,
        pub vx: f64,
        pub vy: f64,
        pub vz: f64,
    }

    /// Recorded `send_entity_status` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RecordedEntityStatus {
        pub world: String,
        pub entity_id: EntityId,
        pub status: i8,
    }

    /// Recorded `send_entity_animation` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RecordedEntityAnimation {
        pub world: String,
        pub entity_id: EntityId,
        pub animation: u8,
    }

    /// Recorded `update_chest_gui` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedChestGuiUpdate {
        pub uuid: Uuid,
        pub window_id: u8,
        pub rows: u8,
        pub items: Vec<(usize, ItemStack)>,
    }

    /// Recorded `apply_velocity_with_grace` call `(uuid, vx, vy, vz, grace_ticks)` on
    /// [`MockServerHandle`].
    pub type RecordedVelocityGrace = (Uuid, f64, f64, f64, u32);

    /// Recorded `spawn_explosion_detailed` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedDetailedExplosion {
        pub world: String,
        pub location: Location,
        pub radius: f32,
        pub affected_blocks: Vec<BlockPos>,
        pub player_impulses: Vec<RecordedVelocityGrace>,
    }

    /// Recorded `set_tablist_team_ex` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RecordedTablistTeamEx {
        pub viewer: Uuid,
        pub team_name: String,
        pub target_player: String,
        pub prefix: String,
        pub suffix: String,
        pub color: i8,
        pub see_friendly_invisibles: bool,
    }

    /// Recorded `set_tablist_team` call on [`MockServerHandle`].
    pub type RecordedTablistTeam = (Uuid, String, String, String, String, i8);

    /// Recorded `spawn_particle` call on [`MockServerHandle`].
    pub type RecordedParticle = (String, i32, Location, (f32, f32, f32), f32, i32);

    /// Recorded `set_player_skin` / `clear_player_skin` mutation on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RecordedSkinChange {
        pub uuid: Uuid,
        pub value: Option<String>,
        pub signature: Option<String>,
    }

    /// Recorded `send_world_effect` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct RecordedWorldEffect {
        pub world: String,
        pub effect_id: i32,
        pub pos: BlockPos,
        pub data: i32,
        pub disable_relative_volume: bool,
    }

    /// Recorded `set_experience` or `add_experience` call on [`MockServerHandle`].
    #[derive(Clone, Debug, PartialEq)]
    pub struct RecordedExperience {
        pub uuid: Uuid,
        pub bar: f32,
        pub level: i32,
        pub total_xp: i32,
    }

    type PotionEffectMap = HashMap<Uuid, HashMap<i8, (i8, i32)>>;
    type SkinTextureMap = HashMap<Uuid, (String, Option<String>)>;

    /// Vanilla Minecraft 1.8–26.4 experience points required to advance from `level` to `level + 1`.
    fn xp_to_next_level(level: i32) -> i32 {
        let level = level.max(0);
        if level < 16 {
            2 * level + 7
        } else if level <= 30 {
            5 * level - 38
        } else {
            9i32.saturating_mul(level).saturating_sub(158)
        }
    }

    /// Complete in-memory [`ServerHandle`] mock that records all server interactions for assertions.
    pub struct MockServerHandle {
        version: String,
        config: RwLock<ServerConfig>,
        players: RwLock<Vec<PlayerSnapshot>>,
        worlds: RwLock<HashSet<String>>,
        world_blocks: RwLock<HashMap<String, HashMap<BlockPos, BlockState>>>,
        inventories: RwLock<HashMap<Uuid, Vec<Slot>>>,
        cursor_items: RwLock<HashMap<Uuid, ItemStack>>,
        absorption: RwLock<HashMap<Uuid, f32>>,
        potion_effects: RwLock<PotionEffectMap>,
        scoreboards: RwLock<HashMap<Uuid, (String, Vec<String>)>>,
        tablist_headers: RwLock<HashMap<Uuid, (ChatComponent, ChatComponent)>>,
        tablist_teams: Mutex<Vec<RecordedTablistTeam>>,
        tablist_teams_ex: Mutex<Vec<RecordedTablistTeamEx>>,
        tablist_team_removals: Mutex<Vec<(Uuid, String, String)>>,
        passengers: RwLock<HashMap<Uuid, Uuid>>,
        world_chests: RwLock<HashMap<(String, BlockPos), Vec<Slot>>>,
        ender_chests: RwLock<HashMap<Uuid, Vec<Slot>>>,
        npcs: RwLock<HashMap<EntityId, NpcSpec>>,
        holograms: RwLock<HashMap<EntityId, String>>,
        drops: RwLock<HashMap<EntityId, RecordedDrop>>,
        mobs: RwLock<HashMap<EntityId, RecordedMob>>,
        objects: RwLock<HashMap<EntityId, RecordedObject>>,
        next_entity_id: AtomicI32,
        sent_messages: Mutex<Vec<(Uuid, ChatComponent)>>,
        sent_action_bars: Mutex<Vec<(Uuid, ChatComponent)>>,
        sent_titles: Mutex<Vec<RecordedTitle>>,
        broadcasts: Mutex<Vec<ChatComponent>>,
        console_messages: Mutex<Vec<ChatComponent>>,
        kicks: Mutex<Vec<(Uuid, ChatComponent)>>,
        teleports: Mutex<Vec<(Uuid, Location)>>,
        world_transfers: Mutex<Vec<(Uuid, String, Location)>>,
        gamemode_changes: Mutex<Vec<(Uuid, GameMode)>>,
        plugin_messages: Mutex<Vec<RecordedPluginMessage>>,
        opened_guis: Mutex<Vec<RecordedChestGui>>,
        updated_guis: Mutex<Vec<RecordedChestGuiUpdate>>,
        closed_windows: Mutex<Vec<(Uuid, u8)>>,
        damages: Mutex<Vec<RecordedDamage>>,
        velocities: Mutex<Vec<(Uuid, f64, f64, f64)>>,
        velocity_graces: Mutex<Vec<RecordedVelocityGrace>>,
        sounds: Mutex<Vec<RecordedSound>>,
        particles: Mutex<Vec<RecordedParticle>>,
        explosions: Mutex<Vec<RecordedExplosion>>,
        detailed_explosions: Mutex<Vec<RecordedDetailedExplosion>>,
        spawned_objects: Mutex<Vec<RecordedObject>>,
        entity_moves: Mutex<Vec<RecordedEntityMove>>,
        entity_velocities: Mutex<Vec<RecordedEntityVelocity>>,
        entity_statuses: Mutex<Vec<RecordedEntityStatus>>,
        compass_targets: RwLock<HashMap<Uuid, BlockPos>>,
        compass_target_history: Mutex<Vec<(Uuid, BlockPos)>>,
        sneaking_players: RwLock<HashSet<Uuid>>,
        anticheat_exemptions: Mutex<Vec<(Uuid, u32)>>,
        anticheat_movement_exemptions: Mutex<Vec<(Uuid, u32)>>,
        anticheat_placed_blocks: Mutex<Vec<(String, Vec<BlockPos>)>>,
        anticheat_knockbacks: Mutex<Vec<(Uuid, f64, f64, f64)>>,
        world_time: AtomicI64,
        tps: RwLock<f64>,
        save_count: AtomicU64,
        shutdown_requested: AtomicBool,
        plugins: RwLock<Vec<PluginMetadata>>,
        event_bus: RwLock<Option<Arc<crate::event::EventBus>>>,
        hidden_pairs: RwLock<HashSet<(Uuid, Uuid)>>,
        despawned_arrow_worlds: Mutex<Vec<String>>,
        player_skins: RwLock<SkinTextureMap>,
        skin_changes: Mutex<Vec<RecordedSkinChange>>,
        fire_ticks: RwLock<HashMap<Uuid, i32>>,
        food_saturations: RwLock<HashMap<Uuid, f32>>,
        hunger_drain: RwLock<HashMap<Uuid, bool>>,
        player_experience: RwLock<HashMap<Uuid, (f32, i32, i32)>>,
        world_effects: Mutex<Vec<RecordedWorldEffect>>,
        experience_updates: Mutex<Vec<RecordedExperience>>,
        held_slot_changes: Mutex<Vec<(Uuid, u8)>>,
        registered_lobby_worlds: RwLock<HashSet<String>>,
        max_no_damage_ticks: RwLock<HashMap<Uuid, i32>>,
        zero_damage_melee: RwLock<HashSet<Uuid>>,
        armor_durability_damage: RwLock<HashSet<Uuid>>,
        player_flights: RwLock<HashMap<Uuid, (bool, bool)>>,
        npc_equipment: RwLock<HashMap<EntityId, HashMap<i16, ItemStack>>>,
        npc_flags: RwLock<HashMap<EntityId, u8>>,
        entity_animations: Mutex<Vec<RecordedEntityAnimation>>,
    }

    impl Default for MockServerHandle {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MockServerHandle {
        /// Creates a new [`MockServerHandle`] with default `ServerConfig`, `"world"`, and `20.0` TPS.
        pub fn new() -> Self {
            let mut worlds = HashSet::new();
            worlds.insert("world".to_string());
            let mut world_blocks = HashMap::new();
            world_blocks.insert("world".to_string(), HashMap::new());
            Self {
                version: MC_VERSION_1_8_9.to_string(),
                config: RwLock::new(ServerConfig::default()),
                players: RwLock::new(Vec::new()),
                worlds: RwLock::new(worlds),
                world_blocks: RwLock::new(world_blocks),
                inventories: RwLock::new(HashMap::new()),
                cursor_items: RwLock::new(HashMap::new()),
                absorption: RwLock::new(HashMap::new()),
                potion_effects: RwLock::new(HashMap::new()),
                scoreboards: RwLock::new(HashMap::new()),
                tablist_headers: RwLock::new(HashMap::new()),
                tablist_teams: Mutex::new(Vec::new()),
                tablist_teams_ex: Mutex::new(Vec::new()),
                tablist_team_removals: Mutex::new(Vec::new()),
                passengers: RwLock::new(HashMap::new()),
                world_chests: RwLock::new(HashMap::new()),
                ender_chests: RwLock::new(HashMap::new()),
                npcs: RwLock::new(HashMap::new()),
                holograms: RwLock::new(HashMap::new()),
                drops: RwLock::new(HashMap::new()),
                mobs: RwLock::new(HashMap::new()),
                objects: RwLock::new(HashMap::new()),
                next_entity_id: AtomicI32::new(1000),
                sent_messages: Mutex::new(Vec::new()),
                sent_action_bars: Mutex::new(Vec::new()),
                sent_titles: Mutex::new(Vec::new()),
                broadcasts: Mutex::new(Vec::new()),
                console_messages: Mutex::new(Vec::new()),
                kicks: Mutex::new(Vec::new()),
                teleports: Mutex::new(Vec::new()),
                world_transfers: Mutex::new(Vec::new()),
                gamemode_changes: Mutex::new(Vec::new()),
                plugin_messages: Mutex::new(Vec::new()),
                opened_guis: Mutex::new(Vec::new()),
                updated_guis: Mutex::new(Vec::new()),
                closed_windows: Mutex::new(Vec::new()),
                damages: Mutex::new(Vec::new()),
                velocities: Mutex::new(Vec::new()),
                velocity_graces: Mutex::new(Vec::new()),
                sounds: Mutex::new(Vec::new()),
                particles: Mutex::new(Vec::new()),
                explosions: Mutex::new(Vec::new()),
                detailed_explosions: Mutex::new(Vec::new()),
                spawned_objects: Mutex::new(Vec::new()),
                entity_moves: Mutex::new(Vec::new()),
                entity_velocities: Mutex::new(Vec::new()),
                entity_statuses: Mutex::new(Vec::new()),
                compass_targets: RwLock::new(HashMap::new()),
                compass_target_history: Mutex::new(Vec::new()),
                sneaking_players: RwLock::new(HashSet::new()),
                anticheat_exemptions: Mutex::new(Vec::new()),
                anticheat_movement_exemptions: Mutex::new(Vec::new()),
                anticheat_placed_blocks: Mutex::new(Vec::new()),
                anticheat_knockbacks: Mutex::new(Vec::new()),
                world_time: AtomicI64::new(0),
                tps: RwLock::new(20.0),
                save_count: AtomicU64::new(0),
                shutdown_requested: AtomicBool::new(false),
                plugins: RwLock::new(Vec::new()),
                event_bus: RwLock::new(None),
                hidden_pairs: RwLock::new(HashSet::new()),
                despawned_arrow_worlds: Mutex::new(Vec::new()),
                player_skins: RwLock::new(HashMap::new()),
                skin_changes: Mutex::new(Vec::new()),
                fire_ticks: RwLock::new(HashMap::new()),
                food_saturations: RwLock::new(HashMap::new()),
                hunger_drain: RwLock::new(HashMap::new()),
                player_experience: RwLock::new(HashMap::new()),
                world_effects: Mutex::new(Vec::new()),
                experience_updates: Mutex::new(Vec::new()),
                held_slot_changes: Mutex::new(Vec::new()),
                registered_lobby_worlds: RwLock::new(HashSet::new()),
                max_no_damage_ticks: RwLock::new(HashMap::new()),
                zero_damage_melee: RwLock::new(HashSet::new()),
                armor_durability_damage: RwLock::new(HashSet::new()),
                player_flights: RwLock::new(HashMap::new()),
                npc_equipment: RwLock::new(HashMap::new()),
                npc_flags: RwLock::new(HashMap::new()),
                entity_animations: Mutex::new(Vec::new()),
            }
        }

        /// Attaches an [`EventBus`](crate::event::EventBus) so mock calls like
        /// `transfer_player_world` and `damage_player` synchronously fire events,
        /// matching `a05777mc-server` behavior.
        pub fn attach_event_bus(&self, events: Arc<crate::event::EventBus>) {
            *self.event_bus.write() = Some(events);
        }

        fn alloc_entity_id(&self) -> EntityId {
            EntityId(self.next_entity_id.fetch_add(1, Ordering::Relaxed))
        }

        /// Replaces the mock server configuration.
        pub fn set_config(&self, config: ServerConfig) {
            *self.config.write() = config;
        }

        /// Updates the active [`ServerLanguage`] in the mock server configuration.
        pub fn set_language(&self, language: ServerLanguage) {
            self.config.write().language = language;
        }

        /// Creates a new [`MockServerHandle`] configured for the given [`ServerLanguage`].
        pub fn with_language(language: ServerLanguage) -> Self {
            let mock = Self::new();
            mock.set_config(ServerConfig::default_for_language(language));
            mock
        }

        /// Registers or updates an online player snapshot (and ensures their inventory/world exist).
        pub fn add_player(&self, player: PlayerSnapshot) {
            self.worlds.write().insert(player.world.clone());
            self.world_blocks
                .write()
                .entry(player.world.clone())
                .or_default();
            self.inventories
                .write()
                .entry(player.uuid)
                .or_insert_with(|| vec![None; PLAYER_INVENTORY_SLOTS]);
            let mut players = self.players.write();
            if let Some(existing) = players.iter_mut().find(|p| p.uuid == player.uuid) {
                *existing = player;
            } else {
                players.push(player);
            }
        }

        /// Removes an online player snapshot by UUID.
        pub fn remove_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
            self.sneaking_players.write().remove(&uuid);
            self.absorption.write().remove(&uuid);
            self.cursor_items.write().remove(&uuid);
            self.player_skins.write().remove(&uuid);
            self.fire_ticks.write().remove(&uuid);
            self.food_saturations.write().remove(&uuid);
            self.hunger_drain.write().remove(&uuid);
            self.player_experience.write().remove(&uuid);
            self.max_no_damage_ticks.write().remove(&uuid);
            self.zero_damage_melee.write().remove(&uuid);
            self.armor_durability_damage.write().remove(&uuid);
            self.player_flights.write().remove(&uuid);
            let mut players = self.players.write();
            let pos = players.iter().position(|p| p.uuid == uuid)?;
            Some(players.remove(pos))
        }

        /// Seeds an initial skin texture `(value, signature)` for `uuid` without recording a
        /// live skin-change call (simulating a premium/BungeeCord login skin).
        pub fn seed_player_skin(
            &self,
            uuid: Uuid,
            value: impl Into<String>,
            signature: Option<String>,
        ) {
            self.player_skins
                .write()
                .insert(uuid, (value.into(), signature));
        }

        /// Returns all recorded `set_player_skin` / `clear_player_skin` changes.
        pub fn skin_changes(&self) -> Vec<RecordedSkinChange> {
            self.skin_changes.lock().clone()
        }

        /// Returns all recorded `send_world_effect` calls.
        pub fn world_effects(&self) -> Vec<RecordedWorldEffect> {
            self.world_effects.lock().clone()
        }

        /// Returns all recorded `set_experience` and `add_experience` calls.
        pub fn experience_updates(&self) -> Vec<RecordedExperience> {
            self.experience_updates.lock().clone()
        }

        /// Returns the latest `(bar, level, total_xp)` experience state set for `uuid`, if any.
        pub fn player_experience(&self, uuid: Uuid) -> Option<(f32, i32, i32)> {
            self.player_experience.read().get(&uuid).copied()
        }

        /// Returns the latest food saturation level set for `uuid`, if any.
        pub fn food_saturation(&self, uuid: Uuid) -> Option<f32> {
            self.food_saturations.read().get(&uuid).copied()
        }

        /// Returns whether vanilla hunger exhaustion drain is enabled for `uuid`.
        pub fn hunger_drain_enabled(&self, uuid: Uuid) -> bool {
            self.hunger_drain.read().get(&uuid).copied().unwrap_or(false)
        }

        /// Returns all recorded `set_held_slot` calls `(uuid, slot)`.
        pub fn held_slot_changes(&self) -> Vec<(Uuid, u8)> {
            self.held_slot_changes.lock().clone()
        }

        /// Returns the configured max no-damage (hurt-resistance) ticks for `uuid` (default `20`).
        pub fn player_max_no_damage_ticks(&self, uuid: Uuid) -> i32 {
            self.max_no_damage_ticks
                .read()
                .get(&uuid)
                .copied()
                .unwrap_or(20)
        }

        /// Returns whether zero-damage melee mode is enabled for `uuid` (default `false`).
        pub fn player_zero_damage_melee(&self, uuid: Uuid) -> bool {
            self.zero_damage_melee.read().contains(&uuid)
        }

        /// Returns whether opt-in armor durability wear is enabled for `uuid` (default `false`).
        pub fn player_armor_durability_damage(&self, uuid: Uuid) -> bool {
            self.armor_durability_damage.read().contains(&uuid)
        }

        /// Returns `(allow_flight, flying)` for `uuid` (default `(false, false)`).
        pub fn player_flight(&self, uuid: Uuid) -> (bool, bool) {
            self.player_flights
                .read()
                .get(&uuid)
                .copied()
                .unwrap_or((false, false))
        }

        /// Returns all lobby worlds registered via [`ServerHandle::register_lobby_world`], sorted.
        pub fn registered_lobby_worlds(&self) -> Vec<String> {
            let mut worlds: Vec<String> = self
                .registered_lobby_worlds
                .read()
                .iter()
                .cloned()
                .collect();
            worlds.sort();
            worlds
        }

        /// Returns the current [`Location`] of an active NPC by [`EntityId`], if spawned.
        pub fn npc_location(&self, entity_id: EntityId) -> Option<Location> {
            self.npcs.read().get(&entity_id).map(|npc| npc.location)
        }

        /// Returns the equipment item in `slot` for an active NPC, if set.
        pub fn npc_equipment(&self, entity_id: EntityId, slot: i16) -> Slot {
            self.npc_equipment
                .read()
                .get(&entity_id)
                .and_then(|slots| slots.get(&slot).cloned())
        }

        /// Returns all non-empty equipment slots currently set on an active NPC.
        pub fn npc_all_equipment(&self, entity_id: EntityId) -> HashMap<i16, ItemStack> {
            self.npc_equipment
                .read()
                .get(&entity_id)
                .cloned()
                .unwrap_or_default()
        }

        /// Returns the entity metadata flags byte for an active NPC (default `0`).
        pub fn npc_flags(&self, entity_id: EntityId) -> u8 {
            self.npc_flags.read().get(&entity_id).copied().unwrap_or(0)
        }

        /// Returns all recorded `send_entity_animation` calls.
        pub fn entity_animations(&self) -> Vec<RecordedEntityAnimation> {
            self.entity_animations.lock().clone()
        }

        /// Sets the player's absorption health value (for testing).
        pub fn set_player_absorption(&self, uuid: Uuid, absorption: f32) {
            let value = if absorption.is_finite() {
                absorption.max(0.0)
            } else {
                0.0
            };
            self.absorption.write().insert(uuid, value);
        }

        /// Sets or clears the item currently held on `uuid`'s inventory cursor (for testing).
        pub fn set_player_cursor_item(&self, uuid: Uuid, item: Option<ItemStack>) {
            let mut cursors = self.cursor_items.write();
            match item {
                Some(stack) if !stack.is_empty() => {
                    cursors.insert(uuid, stack);
                }
                _ => {
                    cursors.remove(&uuid);
                }
            }
        }

        /// Returns all worlds for which `despawn_world_arrows` was invoked.
        pub fn despawned_arrow_worlds(&self) -> Vec<String> {
            self.despawned_arrow_worlds.lock().clone()
        }

        /// Sets whether player `uuid` is currently sneaking (for testing).
        pub fn set_player_sneaking(&self, uuid: Uuid, sneaking: bool) {
            let mut set = self.sneaking_players.write();
            if sneaking {
                set.insert(uuid);
            } else {
                set.remove(&uuid);
            }
        }

        /// Sets the reported TPS value.
        pub fn set_tps(&self, tps: f64) {
            *self.tps.write() = tps;
        }

        /// Sets the loaded plugin metadata list returned by [`ServerHandle::loaded_plugins`].
        pub fn set_loaded_plugins(&self, plugins: Vec<PluginMetadata>) {
            *self.plugins.write() = plugins;
        }

        /// Returns all recorded `send_message` calls.
        pub fn sent_messages(&self) -> Vec<(Uuid, ChatComponent)> {
            self.sent_messages.lock().clone()
        }

        /// Returns all recorded `send_action_bar` calls.
        pub fn sent_action_bars(&self) -> Vec<(Uuid, ChatComponent)> {
            self.sent_action_bars.lock().clone()
        }

        /// Returns all recorded `send_title` calls.
        pub fn sent_titles(&self) -> Vec<RecordedTitle> {
            self.sent_titles.lock().clone()
        }

        /// Returns all recorded `broadcast` calls.
        pub fn broadcasts(&self) -> Vec<ChatComponent> {
            self.broadcasts.lock().clone()
        }

        /// Returns all recorded `send_console_message` calls.
        pub fn console_messages(&self) -> Vec<ChatComponent> {
            self.console_messages.lock().clone()
        }

        /// Returns all recorded `kick_player` calls.
        pub fn kicks(&self) -> Vec<(Uuid, ChatComponent)> {
            self.kicks.lock().clone()
        }

        /// Returns all recorded `teleport_player` calls.
        pub fn teleports(&self) -> Vec<(Uuid, Location)> {
            self.teleports.lock().clone()
        }

        /// Returns all recorded `transfer_player_world` calls.
        pub fn world_transfers(&self) -> Vec<(Uuid, String, Location)> {
            self.world_transfers.lock().clone()
        }

        /// Returns all recorded `set_gamemode` calls.
        pub fn gamemode_changes(&self) -> Vec<(Uuid, GameMode)> {
            self.gamemode_changes.lock().clone()
        }

        /// Returns all recorded `send_plugin_message` calls.
        pub fn plugin_messages(&self) -> Vec<RecordedPluginMessage> {
            self.plugin_messages.lock().clone()
        }

        /// Returns all recorded `open_chest_gui` calls.
        pub fn opened_guis(&self) -> Vec<RecordedChestGui> {
            self.opened_guis.lock().clone()
        }

        /// Returns all recorded `close_window` calls.
        pub fn closed_windows(&self) -> Vec<(Uuid, u8)> {
            self.closed_windows.lock().clone()
        }

        /// Returns all recorded `damage_player` calls.
        pub fn damages(&self) -> Vec<RecordedDamage> {
            self.damages.lock().clone()
        }

        /// Returns all recorded `apply_velocity` calls.
        pub fn velocities(&self) -> Vec<(Uuid, f64, f64, f64)> {
            self.velocities.lock().clone()
        }

        /// Returns all recorded sound calls (`play_sound` and `play_sound_world`).
        pub fn sounds(&self) -> Vec<RecordedSound> {
            self.sounds.lock().clone()
        }

        /// Returns all recorded `spawn_particle` calls.
        pub fn particles(&self) -> Vec<RecordedParticle> {
            self.particles.lock().clone()
        }

        /// Returns all recorded `spawn_explosion` calls.
        pub fn explosions(&self) -> Vec<RecordedExplosion> {
            self.explosions.lock().clone()
        }

        /// Returns active sidebar scoreboard `(title, lines)` for `uuid`.
        pub fn sidebar_scoreboard(&self, uuid: Uuid) -> Option<(String, Vec<String>)> {
            self.scoreboards.read().get(&uuid).cloned()
        }

        /// Returns all recorded `set_tablist_team` calls.
        pub fn tablist_teams(&self) -> Vec<RecordedTablistTeam> {
            self.tablist_teams.lock().clone()
        }

        /// Returns all recorded `remove_tablist_team_entry` calls.
        pub fn tablist_team_removals(&self) -> Vec<(Uuid, String, String)> {
            self.tablist_team_removals.lock().clone()
        }

        /// Returns the 27-slot chest container contents at `(world, pos)`.
        pub fn world_chest_contents(&self, world: &str, pos: BlockPos) -> Vec<Slot> {
            self.world_chests
                .read()
                .get(&(world.to_string(), pos))
                .cloned()
                .unwrap_or_else(|| vec![None; CHEST_CONTAINER_SLOTS])
        }

        /// Returns `uuid`'s 27-slot personal ender chest contents.
        pub fn ender_chest_contents(&self, uuid: Uuid) -> Vec<Slot> {
            self.ender_chests
                .read()
                .get(&uuid)
                .cloned()
                .unwrap_or_else(|| vec![None; CHEST_CONTAINER_SLOTS])
        }

        /// Pre-fills a specific slot inside a world chest container (for testing).
        pub fn set_world_chest_slot(
            &self,
            world: &str,
            pos: BlockPos,
            slot: usize,
            item: Slot,
        ) {
            if slot >= CHEST_CONTAINER_SLOTS {
                return;
            }
            let mut map = self.world_chests.write();
            let slots = map
                .entry((world.to_string(), pos))
                .or_insert_with(|| vec![None; CHEST_CONTAINER_SLOTS]);
            slots[slot] = item;
        }

        /// Pre-fills a specific slot inside `uuid`'s ender chest (for testing).
        pub fn set_ender_chest_slot(&self, uuid: Uuid, slot: usize, item: Slot) {
            if slot >= CHEST_CONTAINER_SLOTS {
                return;
            }
            let mut map = self.ender_chests.write();
            let slots = map
                .entry(uuid)
                .or_insert_with(|| vec![None; CHEST_CONTAINER_SLOTS]);
            slots[slot] = item;
        }

        /// Returns active tablist header/footer for `uuid`.
        pub fn tablist_header_footer(&self, uuid: Uuid) -> Option<(ChatComponent, ChatComponent)> {
            self.tablist_headers.read().get(&uuid).cloned()
        }

        /// Returns currently active potion effects `(amplifier, duration_ticks)` by `effect_id`.
        pub fn potion_effects(&self, uuid: Uuid) -> HashMap<i8, (i8, i32)> {
            self.potion_effects
                .read()
                .get(&uuid)
                .cloned()
                .unwrap_or_default()
        }

        /// Returns all active NPCs keyed by [`EntityId`].
        pub fn active_npcs(&self) -> HashMap<EntityId, NpcSpec> {
            self.npcs.read().clone()
        }

        /// Returns all active hologram lines keyed by [`EntityId`].
        pub fn active_holograms(&self) -> HashMap<EntityId, String> {
            self.holograms.read().clone()
        }

        /// Returns all active dropped items keyed by [`EntityId`].
        pub fn active_drops(&self) -> HashMap<EntityId, RecordedDrop> {
            self.drops.read().clone()
        }

        /// Returns all active spawned mobs keyed by [`EntityId`].
        pub fn active_mobs(&self) -> HashMap<EntityId, RecordedMob> {
            self.mobs.read().clone()
        }

        /// Returns all active spawned non-living object entities keyed by [`EntityId`].
        pub fn active_objects(&self) -> HashMap<EntityId, RecordedObject> {
            self.objects.read().clone()
        }

        /// Returns all historical `spawn_object` calls (including already-despawned objects).
        pub fn spawned_objects(&self) -> Vec<RecordedObject> {
            self.spawned_objects.lock().clone()
        }

        /// Returns all recorded `move_entity` calls.
        pub fn entity_moves(&self) -> Vec<RecordedEntityMove> {
            self.entity_moves.lock().clone()
        }

        /// Returns all recorded `set_entity_velocity` calls.
        pub fn entity_velocities(&self) -> Vec<RecordedEntityVelocity> {
            self.entity_velocities.lock().clone()
        }

        /// Returns all recorded `send_entity_status` calls.
        pub fn entity_statuses(&self) -> Vec<RecordedEntityStatus> {
            self.entity_statuses.lock().clone()
        }

        /// Returns all recorded `update_chest_gui` calls.
        pub fn updated_guis(&self) -> Vec<RecordedChestGuiUpdate> {
            self.updated_guis.lock().clone()
        }

        /// Returns all recorded `spawn_explosion_detailed` calls.
        pub fn detailed_explosions(&self) -> Vec<RecordedDetailedExplosion> {
            self.detailed_explosions.lock().clone()
        }

        /// Returns all recorded `set_tablist_team_ex` calls.
        pub fn tablist_teams_ex(&self) -> Vec<RecordedTablistTeamEx> {
            self.tablist_teams_ex.lock().clone()
        }

        /// Returns the latest compass target set for `uuid`, if any.
        pub fn compass_target(&self, uuid: Uuid) -> Option<BlockPos> {
            self.compass_targets.read().get(&uuid).copied()
        }

        /// Returns all recorded `set_compass_target` calls.
        pub fn compass_targets(&self) -> Vec<(Uuid, BlockPos)> {
            self.compass_target_history.lock().clone()
        }

        /// Returns `true` if `target` is currently hidden from `viewer`.
        pub fn is_player_hidden(&self, viewer: Uuid, target: Uuid) -> bool {
            self.hidden_pairs.read().contains(&(viewer, target))
        }

        /// Returns all recorded `anticheat_exempt_ticks` calls.
        pub fn anticheat_exemptions(&self) -> Vec<(Uuid, u32)> {
            self.anticheat_exemptions.lock().clone()
        }

        /// Returns all recorded `anticheat_movement_exempt_ticks` calls.
        pub fn anticheat_movement_exemptions(&self) -> Vec<(Uuid, u32)> {
            self.anticheat_movement_exemptions.lock().clone()
        }

        /// Returns all recorded `notify_block_placed_for_anticheat` calls.
        pub fn anticheat_placed_blocks(&self) -> Vec<(String, Vec<BlockPos>)> {
            self.anticheat_placed_blocks.lock().clone()
        }

        /// Returns all recorded `anticheat_register_knockback` calls.
        pub fn anticheat_knockbacks(&self) -> Vec<(Uuid, f64, f64, f64)> {
            self.anticheat_knockbacks.lock().clone()
        }

        /// Returns all recorded `apply_velocity_with_grace` calls `(uuid, vx, vy, vz, grace_ticks)`.
        pub fn velocity_graces(&self) -> Vec<RecordedVelocityGrace> {
            self.velocity_graces.lock().clone()
        }

        /// Returns the number of times `save_world` was called.
        pub fn save_count(&self) -> u64 {
            self.save_count.load(Ordering::Relaxed)
        }

        /// Returns `true` if `request_shutdown` was called.
        pub fn is_shutdown_requested(&self) -> bool {
            self.shutdown_requested.load(Ordering::Relaxed)
        }

        /// Clears all recorded event logs (messages, broadcasts, plugin messages, etc.).
        pub fn clear_recorded(&self) {
            self.sent_messages.lock().clear();
            self.sent_action_bars.lock().clear();
            self.sent_titles.lock().clear();
            self.broadcasts.lock().clear();
            self.console_messages.lock().clear();
            self.kicks.lock().clear();
            self.teleports.lock().clear();
            self.world_transfers.lock().clear();
            self.gamemode_changes.lock().clear();
            self.plugin_messages.lock().clear();
            self.opened_guis.lock().clear();
            self.updated_guis.lock().clear();
            self.closed_windows.lock().clear();
            self.damages.lock().clear();
            self.velocities.lock().clear();
            self.velocity_graces.lock().clear();
            self.sounds.lock().clear();
            self.particles.lock().clear();
            self.explosions.lock().clear();
            self.detailed_explosions.lock().clear();
            self.spawned_objects.lock().clear();
            self.entity_moves.lock().clear();
            self.entity_velocities.lock().clear();
            self.entity_statuses.lock().clear();
            self.tablist_teams.lock().clear();
            self.tablist_teams_ex.lock().clear();
            self.tablist_team_removals.lock().clear();
            self.compass_target_history.lock().clear();
            self.anticheat_exemptions.lock().clear();
            self.anticheat_movement_exemptions.lock().clear();
            self.anticheat_placed_blocks.lock().clear();
            self.anticheat_knockbacks.lock().clear();
            self.despawned_arrow_worlds.lock().clear();
            self.skin_changes.lock().clear();
            self.world_effects.lock().clear();
            self.experience_updates.lock().clear();
            self.held_slot_changes.lock().clear();
            self.entity_animations.lock().clear();
        }
    }

    impl ServerHandle for MockServerHandle {
        fn server_version(&self) -> &str {
            &self.version
        }

        fn config(&self) -> ServerConfig {
            self.config.read().clone()
        }

        fn online_players(&self) -> Vec<PlayerSnapshot> {
            self.players.read().clone()
        }

        fn online_player_count(&self) -> usize {
            self.players.read().len()
        }

        fn online_players_in_world(&self, world: &str) -> Vec<PlayerSnapshot> {
            self.players
                .read()
                .iter()
                .filter(|p| p.world == world)
                .cloned()
                .collect()
        }

        fn get_player(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
            self.players.read().iter().find(|p| p.uuid == uuid).cloned()
        }

        fn get_player_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
            self.players
                .read()
                .iter()
                .find(|p| p.username.eq_ignore_ascii_case(name))
                .cloned()
        }

        fn send_message(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
            self.sent_messages.lock().push((uuid, message));
            Ok(())
        }

        fn send_action_bar(&self, uuid: Uuid, message: ChatComponent) -> anyhow::Result<()> {
            self.sent_action_bars.lock().push((uuid, message));
            Ok(())
        }

        fn send_title(
            &self,
            uuid: Uuid,
            title: Option<ChatComponent>,
            subtitle: Option<ChatComponent>,
            fade_in: i32,
            stay: i32,
            fade_out: i32,
        ) -> anyhow::Result<()> {
            self.sent_titles.lock().push(RecordedTitle {
                uuid,
                title,
                subtitle,
                fade_in,
                stay,
                fade_out,
            });
            Ok(())
        }

        fn broadcast(&self, message: ChatComponent) {
            self.broadcasts.lock().push(message);
        }

        fn kick_player(&self, uuid: Uuid, reason: ChatComponent) -> anyhow::Result<()> {
            self.kicks.lock().push((uuid, reason));
            self.remove_player(uuid);
            Ok(())
        }

        fn teleport_player(&self, uuid: Uuid, location: Location) -> anyhow::Result<()> {
            if let Some(player) = self.players.write().iter_mut().find(|p| p.uuid == uuid) {
                player.location = location;
            }
            self.teleports.lock().push((uuid, location));
            Ok(())
        }

        fn set_gamemode(&self, uuid: Uuid, gamemode: GameMode) -> anyhow::Result<()> {
            if let Some(player) = self.players.write().iter_mut().find(|p| p.uuid == uuid) {
                player.gamemode = gamemode;
            }
            self.gamemode_changes.lock().push((uuid, gamemode));
            Ok(())
        }

        fn send_plugin_message(&self, uuid: Uuid, channel: &str, data: &[u8]) -> anyhow::Result<()> {
            self.plugin_messages.lock().push(RecordedPluginMessage {
                uuid,
                channel: channel.to_string(),
                data: data.to_vec(),
            });
            Ok(())
        }

        fn get_block(&self, pos: BlockPos) -> anyhow::Result<BlockState> {
            Ok(self.get_block_in("world", pos))
        }

        fn set_block(&self, pos: BlockPos, state: BlockState) -> anyhow::Result<()> {
            self.set_block_in("world", pos, state);
            Ok(())
        }

        fn world_time(&self) -> i64 {
            self.world_time.load(Ordering::Relaxed)
        }

        fn set_world_time(&self, time: i64) {
            self.world_time.store(time, Ordering::Relaxed);
        }

        fn tps(&self) -> f64 {
            *self.tps.read()
        }

        fn save_world(&self) -> anyhow::Result<()> {
            self.save_count.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn request_shutdown(&self) {
            self.shutdown_requested.store(true, Ordering::Relaxed);
        }

        fn loaded_plugins(&self) -> Vec<PluginMetadata> {
            self.plugins.read().clone()
        }

        fn send_console_message(&self, message: ChatComponent) {
            self.console_messages.lock().push(message);
        }

        fn world_names(&self) -> Vec<String> {
            let mut names: Vec<String> = self.worlds.read().iter().cloned().collect();
            names.sort();
            names
        }

        fn load_world(&self, name: &str, _dir: &Path, _generator: &str) -> anyhow::Result<()> {
            self.worlds.write().insert(name.to_string());
            self.world_blocks
                .write()
                .entry(name.to_string())
                .or_default();
            Ok(())
        }

        fn unload_world(&self, name: &str) -> bool {
            let removed = self.worlds.write().remove(name);
            if removed {
                self.world_blocks.write().remove(name);
                self.world_chests.write().retain(|(w, _), _| w != name);
            }
            removed
        }

        fn register_lobby_world(&self, world: &str) {
            if !world.is_empty() {
                self.registered_lobby_worlds
                    .write()
                    .insert(world.to_string());
            }
        }

        fn transfer_player_world(&self, uuid: Uuid, world: &str, location: Location) -> bool {
            if !self.worlds.read().contains(world) {
                return false;
            }
            let mut players = self.players.write();
            let Some(player) = players.iter_mut().find(|p| p.uuid == uuid) else {
                return false;
            };
            let from_world = std::mem::replace(&mut player.world, world.to_string());
            player.location = location;
            drop(players);
            self.world_transfers
                .lock()
                .push((uuid, world.to_string(), location));
            let bus = self.event_bus.read().clone();
            if let Some(bus) = bus {
                let mut ev = crate::event::PlayerWorldChangeEvent {
                    uuid,
                    from_world,
                    to_world: world.to_string(),
                };
                bus.fire(&mut ev);
            }
            true
        }

        fn get_block_in(&self, world: &str, pos: BlockPos) -> BlockState {
            self.world_blocks
                .read()
                .get(world)
                .and_then(|blocks| blocks.get(&pos).copied())
                .unwrap_or(BlockState::AIR)
        }

        fn set_block_in(&self, world: &str, pos: BlockPos, state: BlockState) -> bool {
            if !self.worlds.read().contains(world) {
                return false;
            }
            self.world_blocks
                .write()
                .entry(world.to_string())
                .or_default()
                .insert(pos, state);
            true
        }

        fn set_player_slot(&self, uuid: Uuid, slot: usize, item: Slot) -> bool {
            if slot >= PLAYER_INVENTORY_SLOTS {
                return false;
            }
            let mut invs = self.inventories.write();
            let inv = invs
                .entry(uuid)
                .or_insert_with(|| vec![None; PLAYER_INVENTORY_SLOTS]);
            inv[slot] = item;
            true
        }

        fn get_player_slot(&self, uuid: Uuid, slot: usize) -> Slot {
            self.inventories
                .read()
                .get(&uuid)
                .and_then(|inv| inv.get(slot).cloned())
                .flatten()
        }

        fn get_player_inventory(&self, uuid: Uuid) -> Vec<Slot> {
            self.inventories
                .read()
                .get(&uuid)
                .cloned()
                .unwrap_or_default()
        }

        fn clear_inventory(&self, uuid: Uuid) {
            if let Some(inv) = self.inventories.write().get_mut(&uuid) {
                for slot in inv.iter_mut() {
                    *slot = None;
                }
            }
            self.cursor_items.write().remove(&uuid);
        }

        fn give_item(&self, uuid: Uuid, mut item: ItemStack) -> bool {
            if item.is_empty() {
                return false;
            }
            let max_stack = item.max_stack_size();
            let mut invs = self.inventories.write();
            let inv = invs
                .entry(uuid)
                .or_insert_with(|| vec![None; PLAYER_INVENTORY_SLOTS]);
            let mut staged = inv.clone();

            // Prefer hotbar (36..45), then main inventory (9..36).
            let slot_order = (36..45).chain(9..36);

            for idx in slot_order.clone() {
                if item.count <= 0 {
                    break;
                }
                if let Some(Some(existing)) = staged.get_mut(idx) {
                    if existing.can_stack_with(&item) && existing.count < max_stack {
                        let space = max_stack - existing.count;
                        let add = item.count.min(space);
                        existing.count += add;
                        item.count -= add;
                    }
                }
            }

            for idx in slot_order {
                if item.count <= 0 {
                    break;
                }
                if let Some(slot) = staged.get_mut(idx) {
                    if slot.is_none() {
                        let put = item.count.min(max_stack);
                        let mut placed = item.clone();
                        placed.count = put;
                        *slot = Some(placed);
                        item.count -= put;
                    }
                }
            }

            if item.count <= 0 {
                *inv = staged;
                true
            } else {
                false
            }
        }

        fn get_player_cursor_item(&self, uuid: Uuid) -> Option<ItemStack> {
            self.cursor_items.read().get(&uuid).cloned()
        }

        fn take_matching_slot(
            &self,
            uuid: Uuid,
            slot: usize,
            item_id: i16,
            damage: i16,
            max_count: i8,
        ) -> Option<ItemStack> {
            if max_count <= 0 || slot >= PLAYER_INVENTORY_SLOTS {
                return None;
            }
            let mut invs = self.inventories.write();
            let inv = invs.get_mut(&uuid)?;
            let slot_ref = inv.get_mut(slot)?;
            let stack = slot_ref.as_mut()?;
            if stack.is_empty() || stack.item_id != item_id || stack.damage != damage {
                return None;
            }
            let take = stack.count.min(max_count);
            let mut taken = stack.clone();
            taken.count = take;
            if stack.count <= take {
                *slot_ref = None;
            } else {
                stack.count -= take;
            }
            Some(taken)
        }

        fn consume_one_from_slot_if(
            &self,
            uuid: Uuid,
            slot: usize,
            expected_item_id: i16,
            expected_damage: Option<i16>,
        ) -> Option<ItemStack> {
            if slot >= PLAYER_INVENTORY_SLOTS {
                return None;
            }
            let mut invs = self.inventories.write();
            let inv = invs.get_mut(&uuid)?;
            let slot_ref = inv.get_mut(slot)?;
            let stack = slot_ref.as_mut()?;
            if stack.is_empty() || stack.item_id != expected_item_id {
                return None;
            }
            if let Some(dmg) = expected_damage {
                if stack.damage != dmg {
                    return None;
                }
            }
            let mut single = stack.clone();
            single.count = 1;
            if stack.count <= 1 {
                *slot_ref = None;
            } else {
                stack.count -= 1;
            }
            Some(single)
        }

        fn convert_one_item_in_slot(
            &self,
            uuid: Uuid,
            slot: usize,
            expected_item_id: i16,
            mut replacement: ItemStack,
        ) -> bool {
            if replacement.is_empty() || slot >= PLAYER_INVENTORY_SLOTS {
                return false;
            }
            let max_stack = replacement.max_stack_size();
            let mut invs = self.inventories.write();
            let Some(inv) = invs.get_mut(&uuid) else {
                return false;
            };
            let Some(Some(orig)) = inv.get(slot) else {
                return false;
            };
            if orig.is_empty() || orig.item_id != expected_item_id {
                return false;
            }

            if orig.count <= 1 && (9..45).contains(&slot) && replacement.count <= max_stack {
                inv[slot] = Some(replacement);
                return true;
            }

            let mut staged = inv.clone();
            if orig.count <= 1 {
                staged[slot] = None;
            } else if let Some(s) = staged[slot].as_mut() {
                s.count -= 1;
            }

            // Insert replacement into inventory slots 9..45 (preferring hotbar 36..45, then 9..36).
            let slot_order = (36..45).chain(9..36);
            for idx in slot_order.clone() {
                if replacement.count <= 0 {
                    break;
                }
                if let Some(Some(existing)) = staged.get_mut(idx) {
                    if existing.can_stack_with(&replacement) && existing.count < max_stack {
                        let add = replacement.count.min(max_stack - existing.count);
                        existing.count += add;
                        replacement.count -= add;
                    }
                }
            }
            for idx in slot_order {
                if replacement.count <= 0 {
                    break;
                }
                if let Some(target_slot) = staged.get_mut(idx) {
                    if target_slot.is_none() {
                        let put = replacement.count.min(max_stack);
                        let mut placed = replacement.clone();
                        placed.count = put;
                        *target_slot = Some(placed);
                        replacement.count -= put;
                    }
                }
            }

            if replacement.count <= 0 {
                *inv = staged;
                true
            } else {
                false
            }
        }

        fn consume_items_atomic(&self, uuid: Uuid, item_id: i16, amount: u32) -> bool {
            if amount == 0 {
                return true;
            }
            let mut invs = self.inventories.write();
            let Some(inv) = invs.get_mut(&uuid) else {
                return false;
            };
            let available: u32 = inv
                .iter()
                .skip(9)
                .take(36)
                .filter_map(|s| s.as_ref())
                .filter(|item| !item.is_empty() && item.item_id == item_id)
                .map(|item| u32::try_from(item.count).unwrap_or(0))
                .sum();
            if available < amount {
                return false;
            }
            let mut remaining = amount;
            for slot in inv.iter_mut().skip(9).take(36) {
                if remaining == 0 {
                    break;
                }
                if let Some(item) = slot.as_mut() {
                    if !item.is_empty() && item.item_id == item_id {
                        let count = u32::try_from(item.count).unwrap_or(0);
                        if count <= remaining {
                            remaining -= count;
                            *slot = None;
                        } else {
                            item.count = (count - remaining) as i8;
                            remaining = 0;
                        }
                    }
                }
            }
            true
        }

        fn give_item_preferring_slot(
            &self,
            uuid: Uuid,
            preferred_slot: usize,
            mut item: ItemStack,
        ) -> Result<(), ItemStack> {
            if item.is_empty() {
                return Ok(());
            }
            let max_stack = item.max_stack_size();
            let mut invs = self.inventories.write();
            let inv = invs
                .entry(uuid)
                .or_insert_with(|| vec![None; PLAYER_INVENTORY_SLOTS]);

            // 1. Try preferred slot first (merge or place into empty).
            if (9..45).contains(&preferred_slot) {
                if let Some(slot) = inv.get_mut(preferred_slot) {
                    match slot {
                        None => {
                            let put = item.count.min(max_stack);
                            let mut placed = item.clone();
                            placed.count = put;
                            *slot = Some(placed);
                            item.count -= put;
                        }
                        Some(existing)
                            if existing.can_stack_with(&item) && existing.count < max_stack =>
                        {
                            let add = item.count.min(max_stack - existing.count);
                            existing.count += add;
                            item.count -= add;
                        }
                        _ => {}
                    }
                }
            }

            // 2. Merge into existing matching stacks (hotbar 36..45, then main 9..36).
            let slot_order = (36..45).chain(9..36);
            for idx in slot_order.clone() {
                if item.count <= 0 {
                    break;
                }
                if let Some(Some(existing)) = inv.get_mut(idx) {
                    if existing.can_stack_with(&item) && existing.count < max_stack {
                        let add = item.count.min(max_stack - existing.count);
                        existing.count += add;
                        item.count -= add;
                    }
                }
            }

            // 3. Place remainder into empty slots.
            for idx in slot_order {
                if item.count <= 0 {
                    break;
                }
                if let Some(slot) = inv.get_mut(idx) {
                    if slot.is_none() {
                        let put = item.count.min(max_stack);
                        let mut placed = item.clone();
                        placed.count = put;
                        *slot = Some(placed);
                        item.count -= put;
                    }
                }
            }

            if item.count <= 0 {
                Ok(())
            } else {
                Err(item)
            }
        }

        fn open_chest_gui(
            &self,
            uuid: Uuid,
            window_id: u8,
            title: ChatComponent,
            rows: u8,
            items: Vec<(usize, ItemStack)>,
        ) -> bool {
            self.opened_guis.lock().push(RecordedChestGui {
                uuid,
                window_id,
                title,
                rows,
                items,
            });
            true
        }

        fn update_chest_gui(
            &self,
            uuid: Uuid,
            window_id: u8,
            rows: u8,
            items: Vec<(usize, ItemStack)>,
        ) -> bool {
            if let Some(existing) = self
                .opened_guis
                .lock()
                .iter_mut()
                .rev()
                .find(|g| g.uuid == uuid && g.window_id == window_id)
            {
                existing.rows = rows;
                existing.items = items.clone();
            }
            self.updated_guis.lock().push(RecordedChestGuiUpdate {
                uuid,
                window_id,
                rows,
                items,
            });
            true
        }

        fn close_window(&self, uuid: Uuid, window_id: u8) {
            self.closed_windows.lock().push((uuid, window_id));
        }

        fn set_held_slot(&self, uuid: Uuid, slot: u8) {
            let clamped = slot.min(8);
            if let Some(player) = self.players.write().iter_mut().find(|p| p.uuid == uuid) {
                player.held_slot = clamped;
            }
            self.held_slot_changes.lock().push((uuid, clamped));
        }

        fn set_health(&self, uuid: Uuid, health: f32, food: i32) {
            if let Some(player) = self.players.write().iter_mut().find(|p| p.uuid == uuid) {
                player.health = health;
                player.food = food;
            }
        }

        fn set_food_saturation(&self, uuid: Uuid, saturation: f32) {
            let clamped = if saturation.is_finite() {
                saturation.clamp(0.0, 20.0)
            } else {
                0.0
            };
            self.food_saturations.write().insert(uuid, clamped);
        }

        fn set_hunger_drain(&self, uuid: Uuid, enabled: bool) {
            if enabled {
                self.hunger_drain.write().insert(uuid, true);
            } else {
                self.hunger_drain.write().remove(&uuid);
            }
        }

        fn set_fire_ticks(&self, uuid: Uuid, ticks: i32) {
            let clamped = ticks.max(0);
            if clamped == 0 {
                self.fire_ticks.write().remove(&uuid);
            } else {
                self.fire_ticks.write().insert(uuid, clamped);
            }
        }

        fn get_fire_ticks(&self, uuid: Uuid) -> i32 {
            self.fire_ticks.read().get(&uuid).copied().unwrap_or(0)
        }

        fn set_experience(&self, uuid: Uuid, bar: f32, level: i32, total_xp: i32) {
            let clamped_bar = if bar.is_finite() {
                bar.clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.player_experience
                .write()
                .insert(uuid, (clamped_bar, level, total_xp));
            self.experience_updates.lock().push(RecordedExperience {
                uuid,
                bar: clamped_bar,
                level,
                total_xp,
            });
        }

        fn add_experience(&self, uuid: Uuid, points: i32) {
            if points <= 0 {
                return;
            }
            let (new_bar, new_level, new_total) = {
                let mut xp_map = self.player_experience.write();
                let (cur_bar, cur_level, cur_total) =
                    xp_map.get(&uuid).copied().unwrap_or((0.0, 0, 0));
                let clamped_bar = if cur_bar.is_finite() {
                    cur_bar.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mut level = cur_level.max(0);
                let total_xp = cur_total.max(0).saturating_add(points);

                let mut cap = i64::from(xp_to_next_level(level));
                let mut progress_xp =
                    ((f64::from(clamped_bar) * (cap as f64)).round() as i64) + i64::from(points);
                while level < i32::MAX && progress_xp >= cap {
                    progress_xp -= cap;
                    level += 1;
                    cap = i64::from(xp_to_next_level(level));
                }
                let new_bar = if cap > 0 {
                    ((progress_xp as f64) / (cap as f64)) as f32
                } else {
                    0.0
                }
                .clamp(0.0, 1.0);
                xp_map.insert(uuid, (new_bar, level, total_xp));
                (new_bar, level, total_xp)
            };
            self.experience_updates.lock().push(RecordedExperience {
                uuid,
                bar: new_bar,
                level: new_level,
                total_xp: new_total,
            });
        }

        fn get_player_absorption(&self, uuid: Uuid) -> f32 {
            self.absorption.read().get(&uuid).copied().unwrap_or(0.0)
        }

        fn damage_player(&self, uuid: Uuid, amount: f32, attacker: Option<Uuid>, cause: DamageCause) {
            if !amount.is_finite() || amount <= 0.0 {
                return;
            }
            let mut final_amount = amount;
            let bus = self.event_bus.read().clone();
            if let Some(bus) = bus {
                let mut ev = crate::event::PlayerDamageEvent {
                    uuid,
                    attacker,
                    damage: amount,
                    cause,
                    cancelled: false,
                };
                bus.fire(&mut ev);
                if ev.cancelled || !ev.damage.is_finite() || ev.damage <= 0.0 {
                    return;
                }
                final_amount = ev.damage;
            }
            if let Some(player) = self.players.write().iter_mut().find(|p| p.uuid == uuid) {
                player.health = (player.health - final_amount).max(0.0);
            }
            self.damages.lock().push(RecordedDamage {
                uuid,
                amount: final_amount,
                attacker,
                cause,
            });
        }

        fn set_player_max_no_damage_ticks(&self, uuid: Uuid, ticks: i32) {
            self.max_no_damage_ticks.write().insert(uuid, ticks.max(0));
        }

        fn set_player_zero_damage_melee(&self, uuid: Uuid, enabled: bool) {
            if enabled {
                self.zero_damage_melee.write().insert(uuid);
            } else {
                self.zero_damage_melee.write().remove(&uuid);
            }
        }

        fn set_player_armor_durability_damage(&self, uuid: Uuid, enabled: bool) {
            if enabled {
                self.armor_durability_damage.write().insert(uuid);
            } else {
                self.armor_durability_damage.write().remove(&uuid);
            }
        }

        fn set_player_flight(&self, uuid: Uuid, allow_flight: bool, flying: bool) {
            let effective_flying = allow_flight && flying;
            if !allow_flight && !effective_flying {
                self.player_flights.write().remove(&uuid);
            } else {
                self.player_flights
                    .write()
                    .insert(uuid, (allow_flight, effective_flying));
            }
        }

        fn apply_velocity(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
            self.velocities.lock().push((uuid, vx, vy, vz));
        }

        fn set_invisible(&self, uuid: Uuid, invisible: bool) {
            if let Some(player) = self.players.write().iter_mut().find(|p| p.uuid == uuid) {
                player.invisible = invisible;
            }
        }

        fn set_player_hidden(&self, viewer: Uuid, target: Uuid, hidden: bool) -> bool {
            if viewer == target {
                return false;
            }
            let mut pairs = self.hidden_pairs.write();
            if hidden {
                pairs.insert((viewer, target));
            } else {
                pairs.remove(&(viewer, target));
            }
            true
        }

        fn set_players_hidden_batch(
            &self,
            viewer: Uuid,
            targets: &[Uuid],
            hidden: bool,
        ) -> anyhow::Result<()> {
            let mut pairs = self.hidden_pairs.write();
            for &target in targets {
                if viewer == target {
                    continue;
                }
                if hidden {
                    pairs.insert((viewer, target));
                } else {
                    pairs.remove(&(viewer, target));
                }
            }
            Ok(())
        }

        fn add_potion_effect(&self, uuid: Uuid, effect_id: i8, amplifier: i8, duration_ticks: i32) {
            self.potion_effects
                .write()
                .entry(uuid)
                .or_default()
                .insert(effect_id, (amplifier, duration_ticks));
        }

        fn get_player_potion_effect(&self, uuid: Uuid, effect_id: i8) -> Option<(i8, i32)> {
            self.potion_effects
                .read()
                .get(&uuid)
                .and_then(|effects| effects.get(&effect_id).copied())
        }

        fn add_potion_effect_if_stronger(
            &self,
            uuid: Uuid,
            effect_id: i8,
            amplifier: i8,
            duration_ticks: i32,
        ) -> bool {
            if duration_ticks <= 0 {
                return false;
            }
            let mut map = self.potion_effects.write();
            let effects = map.entry(uuid).or_default();
            if let Some(&(cur_amp, cur_dur)) = effects.get(&effect_id) {
                if cur_dur > 0
                    && (cur_amp > amplifier || (cur_amp == amplifier && cur_dur > duration_ticks))
                {
                    return false;
                }
            }
            effects.insert(effect_id, (amplifier, duration_ticks));
            true
        }

        fn remove_potion_effect(&self, uuid: Uuid, effect_id: i8) {
            if let Some(effects) = self.potion_effects.write().get_mut(&uuid) {
                effects.remove(&effect_id);
            }
        }

        fn clear_potion_effects(&self, uuid: Uuid) {
            self.potion_effects.write().remove(&uuid);
        }

        fn play_sound(&self, uuid: Uuid, sound: &str, location: Location, volume: f32, pitch: f32) {
            self.sounds.lock().push(RecordedSound {
                uuid: Some(uuid),
                world: None,
                sound: sound.to_string(),
                location,
                volume,
                pitch,
            });
        }

        fn play_sound_world(
            &self,
            world: &str,
            sound: &str,
            location: Location,
            volume: f32,
            pitch: f32,
        ) {
            self.sounds.lock().push(RecordedSound {
                uuid: None,
                world: Some(world.to_string()),
                sound: sound.to_string(),
                location,
                volume,
                pitch,
            });
        }

        fn spawn_particle(
            &self,
            world: &str,
            particle_id: i32,
            location: Location,
            offset: (f32, f32, f32),
            speed: f32,
            count: i32,
        ) {
            self.particles.lock().push((
                world.to_string(),
                particle_id,
                location,
                offset,
                speed,
                count,
            ));
        }

        fn send_world_effect(
            &self,
            world: &str,
            effect_id: i32,
            pos: BlockPos,
            data: i32,
            disable_relative_volume: bool,
        ) {
            self.world_effects.lock().push(RecordedWorldEffect {
                world: world.to_string(),
                effect_id,
                pos,
                data,
                disable_relative_volume,
            });
        }

        fn spawn_explosion(
            &self,
            world: &str,
            location: Location,
            radius: f32,
            knockback_players: bool,
        ) {
            self.explosions.lock().push(RecordedExplosion {
                world: world.to_string(),
                location,
                radius,
                knockback_players,
            });
        }

        fn spawn_explosion_detailed(
            &self,
            world: &str,
            location: Location,
            radius: f32,
            affected_blocks: &[BlockPos],
            player_impulses: &[(Uuid, f64, f64, f64, u32)],
        ) {
            self.detailed_explosions
                .lock()
                .push(RecordedDetailedExplosion {
                    world: world.to_string(),
                    location,
                    radius,
                    affected_blocks: affected_blocks.to_vec(),
                    player_impulses: player_impulses.to_vec(),
                });
            self.spawn_explosion(world, location, radius, false);
            for &(pid, vx, vy, vz, grace) in player_impulses {
                self.apply_velocity_with_grace(pid, vx, vy, vz, grace);
            }
        }

        fn set_compass_target(&self, uuid: Uuid, target: BlockPos) {
            self.compass_targets.write().insert(uuid, target);
            self.compass_target_history.lock().push((uuid, target));
        }

        fn is_player_sneaking(&self, uuid: Uuid) -> bool {
            self.sneaking_players.read().contains(&uuid)
        }

        fn set_sidebar_scoreboard(&self, uuid: Uuid, title: &str, lines: &[String]) {
            self.scoreboards
                .write()
                .insert(uuid, (title.to_string(), lines.to_vec()));
        }

        fn clear_sidebar_scoreboard(&self, uuid: Uuid) {
            self.scoreboards.write().remove(&uuid);
        }

        fn set_tablist_team(
            &self,
            viewer: Uuid,
            team_name: &str,
            target_player: &str,
            prefix: &str,
            suffix: &str,
            color: i8,
        ) {
            self.tablist_teams.lock().push((
                viewer,
                team_name.to_string(),
                target_player.to_string(),
                prefix.to_string(),
                suffix.to_string(),
                color,
            ));
        }

        fn set_tablist_team_ex(
            &self,
            viewer: Uuid,
            team_name: &str,
            target_player: &str,
            prefix: &str,
            suffix: &str,
            color: i8,
            see_friendly_invisibles: bool,
        ) {
            self.set_tablist_team(viewer, team_name, target_player, prefix, suffix, color);
            self.tablist_teams_ex.lock().push(RecordedTablistTeamEx {
                viewer,
                team_name: team_name.to_string(),
                target_player: target_player.to_string(),
                prefix: prefix.to_string(),
                suffix: suffix.to_string(),
                color,
                see_friendly_invisibles,
            });
        }

        fn remove_tablist_team_entry(&self, viewer: Uuid, team_name: &str, target_player: &str) {
            self.tablist_team_removals.lock().push((
                viewer,
                team_name.to_string(),
                target_player.to_string(),
            ));
        }

        fn set_tablist_header_footer(
            &self,
            uuid: Uuid,
            header: ChatComponent,
            footer: ChatComponent,
        ) {
            self.tablist_headers.write().insert(uuid, (header, footer));
        }

        fn set_passenger(&self, vehicle_uuid: Uuid, passenger_uuid: Uuid) -> bool {
            if vehicle_uuid == passenger_uuid {
                return false;
            }
            let mut map = self.passengers.write();
            map.retain(|_, p| *p != passenger_uuid);
            map.insert(vehicle_uuid, passenger_uuid);
            true
        }

        fn eject_passenger(&self, vehicle_uuid: Uuid) -> Option<Uuid> {
            self.passengers.write().remove(&vehicle_uuid)
        }

        fn get_passenger(&self, vehicle_uuid: Uuid) -> Option<Uuid> {
            self.passengers.read().get(&vehicle_uuid).copied()
        }

        fn get_vehicle(&self, passenger_uuid: Uuid) -> Option<Uuid> {
            self.passengers
                .read()
                .iter()
                .find_map(|(&vehicle, &passenger)| (passenger == passenger_uuid).then_some(vehicle))
        }

        fn deposit_to_chest(
            &self,
            world: &str,
            pos: BlockPos,
            item: ItemStack,
        ) -> Result<(), ItemStack> {
            let mut chests = self.world_chests.write();
            let slots = chests
                .entry((world.to_string(), pos))
                .or_insert_with(|| vec![None; CHEST_CONTAINER_SLOTS]);
            deposit_into_container_slots(slots, item)
        }

        fn deposit_to_ender_chest(
            &self,
            player_uuid: Uuid,
            item: ItemStack,
        ) -> Result<(), ItemStack> {
            let mut chests = self.ender_chests.write();
            let slots = chests
                .entry(player_uuid)
                .or_insert_with(|| vec![None; CHEST_CONTAINER_SLOTS]);
            deposit_into_container_slots(slots, item)
        }

        fn open_world_chest(&self, player_uuid: Uuid, world: &str, pos: BlockPos) -> bool {
            let items: Vec<(usize, ItemStack)> = self
                .world_chest_contents(world, pos)
                .into_iter()
                .enumerate()
                .filter_map(|(i, slot)| slot.map(|s| (i, s)))
                .collect();
            let title = self.language().tr("箱子", "Chest");
            self.open_chest_gui(player_uuid, 98, ChatComponent::text(title), 3, items)
        }

        fn set_world_chest_contents(&self, world: &str, pos: BlockPos, mut slots: Vec<Slot>) {
            slots.truncate(CHEST_CONTAINER_SLOTS);
            slots.resize(CHEST_CONTAINER_SLOTS, None);
            for slot in &mut slots {
                if slot.as_ref().is_some_and(ItemStack::is_empty) {
                    *slot = None;
                }
            }
            self.world_chests
                .write()
                .insert((world.to_string(), pos), slots);
        }

        fn take_world_chest_contents(&self, world: &str, pos: BlockPos) -> Vec<Slot> {
            self.world_chests
                .write()
                .remove(&(world.to_string(), pos))
                .map(|slots| {
                    slots
                        .into_iter()
                        .filter(|slot| slot.as_ref().is_some_and(|item| !item.is_empty()))
                        .collect()
                })
                .unwrap_or_default()
        }

        fn open_ender_chest(&self, player_uuid: Uuid) -> bool {
            let items: Vec<(usize, ItemStack)> = self
                .ender_chest_contents(player_uuid)
                .into_iter()
                .enumerate()
                .filter_map(|(i, slot)| slot.map(|s| (i, s)))
                .collect();
            let title = self.language().tr("末影箱", "Ender Chest");
            self.open_chest_gui(player_uuid, 99, ChatComponent::text(title), 3, items)
        }

        fn clear_world_containers(&self, world: &str) {
            self.world_chests.write().retain(|(w, _), _| w != world);
        }

        fn clear_player_ender_chest(&self, player_uuid: Uuid) {
            self.ender_chests.write().remove(&player_uuid);
        }

        fn spawn_npc(&self, spec: NpcSpec) -> EntityId {
            let id = self.alloc_entity_id();
            self.npcs.write().insert(id, spec);
            id
        }

        fn despawn_npc(&self, entity_id: EntityId) {
            self.npcs.write().remove(&entity_id);
            self.npc_equipment.write().remove(&entity_id);
            self.npc_flags.write().remove(&entity_id);
        }

        fn update_npc_look(&self, entity_id: EntityId, yaw: f32, pitch: f32) {
            if let Some(npc) = self.npcs.write().get_mut(&entity_id) {
                npc.location.yaw = yaw;
                npc.location.pitch = pitch;
            }
        }

        fn move_npc(&self, entity_id: EntityId, location: Location) {
            if let Some(npc) = self.npcs.write().get_mut(&entity_id) {
                npc.location = location;
            }
        }

        fn set_npc_equipment(&self, entity_id: EntityId, slot: i16, item: Slot) {
            if !self.npcs.read().contains_key(&entity_id) {
                return;
            }
            let mut map = self.npc_equipment.write();
            match item {
                Some(stack) if !stack.is_empty() => {
                    map.entry(entity_id).or_default().insert(slot, stack);
                }
                _ => {
                    if let Some(slots) = map.get_mut(&entity_id) {
                        slots.remove(&slot);
                        if slots.is_empty() {
                            map.remove(&entity_id);
                        }
                    }
                }
            }
        }

        fn set_npc_flags(&self, entity_id: EntityId, flags: u8) {
            if !self.npcs.read().contains_key(&entity_id) {
                return;
            }
            self.npc_flags.write().insert(entity_id, flags);
        }

        fn spawn_hologram(&self, spec: HologramSpec) -> Vec<EntityId> {
            let mut holos = self.holograms.write();
            spec.lines
                .into_iter()
                .map(|line| {
                    let id = self.alloc_entity_id();
                    holos.insert(id, line);
                    id
                })
                .collect()
        }

        fn update_hologram(&self, entity_ids: &[EntityId], lines: &[String]) {
            let mut holos = self.holograms.write();
            for (id, line) in entity_ids.iter().zip(lines.iter()) {
                holos.insert(*id, line.clone());
            }
        }

        fn despawn_hologram(&self, entity_ids: &[EntityId]) {
            let mut holos = self.holograms.write();
            for id in entity_ids {
                holos.remove(id);
            }
        }

        fn spawn_dropped_item(&self, world: &str, location: Location, item: ItemStack) -> EntityId {
            let id = self.alloc_entity_id();
            self.drops.write().insert(
                id,
                RecordedDrop {
                    entity_id: id,
                    world: world.to_string(),
                    location,
                    item,
                },
            );
            id
        }

        fn count_dropped_items_near(
            &self,
            world: &str,
            location: Location,
            radius: f64,
            item_id: i16,
        ) -> u32 {
            if !radius.is_finite() || radius < 0.0 {
                return 0;
            }
            let radius_sq = radius * radius;
            let drops = self.drops.read();
            let mut total: u32 = 0;
            for drop in drops.values() {
                if drop.world == world
                    && drop.item.item_id == item_id
                    && !drop.item.is_empty()
                    && drop.location.distance_squared(&location) <= radius_sq
                {
                    total = total.saturating_add(drop.item.count as u32);
                }
            }
            total
        }

        fn despawn_dropped_items_in_world(&self, world: &str) {
            self.drops.write().retain(|_, d| d.world != world);
        }

        fn despawn_world_arrows(&self, world: &str) {
            self.objects
                .write()
                .retain(|_, obj| !(obj.world == world && obj.kind == 60));
            self.despawned_arrow_worlds
                .lock()
                .push(world.to_string());
        }

        fn despawn_entity(&self, _world: &str, entity_id: EntityId) {
            self.npcs.write().remove(&entity_id);
            self.npc_equipment.write().remove(&entity_id);
            self.npc_flags.write().remove(&entity_id);
            self.holograms.write().remove(&entity_id);
            self.drops.write().remove(&entity_id);
            self.mobs.write().remove(&entity_id);
            self.objects.write().remove(&entity_id);
        }

        fn spawn_mob(
            &self,
            world: &str,
            mob_type: u8,
            location: Location,
            custom_name: Option<String>,
        ) -> EntityId {
            let id = self.alloc_entity_id();
            self.mobs.write().insert(
                id,
                RecordedMob {
                    entity_id: id,
                    world: world.to_string(),
                    mob_type,
                    location,
                    custom_name,
                },
            );
            id
        }

        fn spawn_object(
            &self,
            world: &str,
            kind: i8,
            location: Location,
            velocity: (f64, f64, f64),
            data: i32,
        ) -> EntityId {
            let id = self.alloc_entity_id();
            let rec = RecordedObject {
                entity_id: id,
                world: world.to_string(),
                kind,
                location,
                velocity,
                data,
            };
            self.objects.write().insert(id, rec.clone());
            self.spawned_objects.lock().push(rec);
            id
        }

        fn move_entity(
            &self,
            world: &str,
            entity_id: EntityId,
            location: Location,
            velocity: Option<(f64, f64, f64)>,
        ) {
            self.entity_moves.lock().push(RecordedEntityMove {
                world: world.to_string(),
                entity_id,
                location,
                velocity,
            });
            if let Some(obj) = self.objects.write().get_mut(&entity_id) {
                obj.location = location;
                if let Some(v) = velocity {
                    obj.velocity = v;
                }
                return;
            }
            if let Some(mob) = self.mobs.write().get_mut(&entity_id) {
                mob.location = location;
                return;
            }
            if let Some(drop) = self.drops.write().get_mut(&entity_id) {
                drop.location = location;
                return;
            }
            if let Some(npc) = self.npcs.write().get_mut(&entity_id) {
                npc.location = location;
            }
        }

        fn set_entity_velocity(
            &self,
            world: &str,
            entity_id: EntityId,
            vx: f64,
            vy: f64,
            vz: f64,
        ) {
            self.entity_velocities.lock().push(RecordedEntityVelocity {
                world: world.to_string(),
                entity_id,
                vx,
                vy,
                vz,
            });
            if let Some(obj) = self.objects.write().get_mut(&entity_id) {
                obj.velocity = (vx, vy, vz);
            }
        }

        fn update_mob_name(&self, _world: &str, entity_id: EntityId, custom_name: String) {
            if let Some(mob) = self.mobs.write().get_mut(&entity_id) {
                mob.custom_name = Some(custom_name);
            }
        }

        fn send_entity_status(&self, world: &str, entity_id: EntityId, status: i8) {
            self.entity_statuses.lock().push(RecordedEntityStatus {
                world: world.to_string(),
                entity_id,
                status,
            });
        }

        fn send_entity_animation(&self, world: &str, entity_id: EntityId, animation: u8) {
            self.entity_animations.lock().push(RecordedEntityAnimation {
                world: world.to_string(),
                entity_id,
                animation,
            });
        }

        fn get_entity_location(&self, world: &str, entity_id: EntityId) -> Option<Location> {
            if let Some(obj) = self.objects.read().get(&entity_id) {
                if obj.world == world {
                    return Some(obj.location);
                }
            }
            if let Some(mob) = self.mobs.read().get(&entity_id) {
                if mob.world == world {
                    return Some(mob.location);
                }
            }
            if let Some(drop) = self.drops.read().get(&entity_id) {
                if drop.world == world {
                    return Some(drop.location);
                }
            }
            if let Some(npc) = self.npcs.read().get(&entity_id) {
                if npc.world == world {
                    return Some(npc.location);
                }
            }
            None
        }

        fn anticheat_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
            self.anticheat_exemptions.lock().push((uuid, ticks));
        }

        fn anticheat_movement_exempt_ticks(&self, uuid: Uuid, ticks: u32) {
            self.anticheat_movement_exemptions
                .lock()
                .push((uuid, ticks));
        }

        fn notify_block_placed_for_anticheat(&self, world: &str, positions: &[BlockPos]) {
            self.anticheat_placed_blocks
                .lock()
                .push((world.to_string(), positions.to_vec()));
        }

        fn anticheat_register_knockback(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
            self.anticheat_knockbacks.lock().push((uuid, vx, vy, vz));
        }

        fn apply_velocity_with_grace(
            &self,
            uuid: Uuid,
            vx: f64,
            vy: f64,
            vz: f64,
            extra_movement_grace_ticks: u32,
        ) {
            self.apply_velocity(uuid, vx, vy, vz);
            self.velocity_graces
                .lock()
                .push((uuid, vx, vy, vz, extra_movement_grace_ticks));
        }

        fn set_player_skin(&self, uuid: Uuid, value: String, signature: String) -> bool {
            if value.is_empty() || !self.players.read().iter().any(|p| p.uuid == uuid) {
                return false;
            }
            let sig = (!signature.is_empty()).then_some(signature);
            self.player_skins
                .write()
                .insert(uuid, (value.clone(), sig.clone()));
            self.skin_changes.lock().push(RecordedSkinChange {
                uuid,
                value: Some(value),
                signature: sig,
            });
            true
        }

        fn clear_player_skin(&self, uuid: Uuid) -> bool {
            if !self.players.read().iter().any(|p| p.uuid == uuid) {
                return false;
            }
            self.player_skins.write().remove(&uuid);
            self.skin_changes.lock().push(RecordedSkinChange {
                uuid,
                value: None,
                signature: None,
            });
            true
        }

        fn get_player_skin(&self, uuid: Uuid) -> Option<(String, Option<String>)> {
            self.player_skins.read().get(&uuid).cloned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

    #[test]
    fn mock_server_handle_objects_moves_status_mob_name_and_entity_location() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;

        let start = Location::new(10.0, 70.0, 20.0, 90.0, -15.0, false);
        let fb_id = srv.spawn_object("arena_1", 63, start, (0.5, 0.1, -0.5), 1);
        assert_ne!(fb_id, EntityId(0));
        assert_eq!(srv.get_entity_location("arena_1", fb_id), Some(start));
        assert_eq!(srv.get_entity_location("other_world", fb_id), None);
        assert_eq!(mock.active_objects().len(), 1);
        assert_eq!(mock.spawned_objects().len(), 1);
        assert_eq!(mock.spawned_objects()[0].kind, 63);
        assert_eq!(mock.spawned_objects()[0].data, 1);

        let moved = Location::new(12.5, 70.5, 17.5, 90.0, -15.0, false);
        srv.move_entity("arena_1", fb_id, moved, Some((0.6, 0.0, -0.6)));
        assert_eq!(srv.get_entity_location("arena_1", fb_id), Some(moved));
        assert_eq!(mock.active_objects()[&fb_id].velocity, (0.6, 0.0, -0.6));
        assert_eq!(mock.entity_moves().len(), 1);

        srv.set_entity_velocity("arena_1", fb_id, 0.1, -0.2, 0.3);
        assert_eq!(mock.active_objects()[&fb_id].velocity, (0.1, -0.2, 0.3));
        assert_eq!(mock.entity_velocities().len(), 1);

        srv.send_entity_status("arena_1", fb_id, 2);
        assert_eq!(
            mock.entity_statuses(),
            vec![RecordedEntityStatus {
                world: "arena_1".to_string(),
                entity_id: fb_id,
                status: 2,
            }]
        );

        // Despawn removes from active_objects while spawned_objects retains history
        srv.despawn_entity("arena_1", fb_id);
        assert!(mock.active_objects().is_empty());
        assert_eq!(srv.get_entity_location("arena_1", fb_id), None);
        assert_eq!(mock.spawned_objects().len(), 1);

        // Mob name update & location lookup for mob, drop, and NPC
        let mob_loc = Location::new(1.0, 65.0, 2.0, 0.0, 0.0, true);
        let mob_id = srv.spawn_mob("arena_1", 99, mob_loc, Some("Golem 100s".to_string()));
        assert_eq!(srv.get_entity_location("arena_1", mob_id), Some(mob_loc));
        srv.update_mob_name("arena_1", mob_id, "Golem 50s".to_string());
        assert_eq!(
            mock.active_mobs()[&mob_id].custom_name.as_deref(),
            Some("Golem 50s")
        );
        let mob_loc2 = Location::new(3.0, 65.0, 4.0, 45.0, 0.0, true);
        srv.move_entity("arena_1", mob_id, mob_loc2, None);
        assert_eq!(srv.get_entity_location("arena_1", mob_id), Some(mob_loc2));

        let drop_loc = Location::new(5.0, 65.0, 6.0, 0.0, 0.0, true);
        let drop_id = srv.spawn_dropped_item("arena_1", drop_loc, ItemStack::new(265, 4, 0));
        assert_eq!(srv.get_entity_location("arena_1", drop_id), Some(drop_loc));

        let npc_loc = Location::new(-5.0, 65.0, -6.0, 0.0, 0.0, true);
        let npc_id = srv.spawn_npc(NpcSpec::new("shop", "Item Shop", "arena_1", npc_loc));
        assert_eq!(srv.get_entity_location("arena_1", npc_id), Some(npc_loc));
    }

    #[test]
    fn mock_server_handle_explosion_gui_compass_tablist_sneak_and_anticheat() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));
        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::new(0.0, 64.0, 0.0, 0.0, 0.0, true),
            addr,
        ));

        // Chest GUI open + in-place update keeps opened_guis len unchanged while refreshing items
        assert!(srv.open_chest_gui(
            alice,
            1,
            ChatComponent::text("Shop"),
            6,
            vec![(0, ItemStack::new(35, 16, 14))],
        ));
        assert!(srv.update_chest_gui(alice, 1, 6, vec![(0, ItemStack::new(268, 1, 0))]));
        assert_eq!(mock.opened_guis().len(), 1);
        assert_eq!(mock.opened_guis()[0].title.to_plain_text(), "Shop");
        assert_eq!(mock.opened_guis()[0].items[0].1.item_id, 268);
        assert_eq!(mock.updated_guis().len(), 1);
        assert_eq!(mock.updated_guis()[0].items[0].1.item_id, 268);

        // Detailed explosion records blocks & impulses, emits base explosion + velocity with grace,
        // and does NOT pollute full anticheat_exemptions
        let exp_loc = Location::new(4.5, 65.0, 4.5, 0.0, 0.0, false);
        let affected = vec![BlockPos::new(4, 65, 5), BlockPos::new(5, 65, 4)];
        let impulses = vec![(alice, 0.8, 1.1, -0.4, 30), (bob, -0.5, 0.9, 0.2, 20)];
        srv.spawn_explosion_detailed("arena_1", exp_loc, 3.0, &affected, &impulses);
        assert_eq!(mock.detailed_explosions().len(), 1);
        assert_eq!(mock.detailed_explosions()[0].affected_blocks, affected);
        assert_eq!(mock.detailed_explosions()[0].player_impulses, impulses);
        assert_eq!(mock.explosions().len(), 1);
        assert_eq!(mock.velocities().len(), 2);
        assert_eq!(mock.velocity_graces(), impulses);
        assert!(mock.anticheat_exemptions().is_empty());

        // Tablist team ex records both legacy tablist_teams and see_friendly_invisibles flag
        srv.set_tablist_team_ex(alice, "bw_red", "Alice", "§c[R] ", "", 12, true);
        assert_eq!(mock.tablist_teams().len(), 1);
        assert_eq!(mock.tablist_teams_ex().len(), 1);
        assert!(mock.tablist_teams_ex()[0].see_friendly_invisibles);

        // Compass target tracking
        let target_pos = BlockPos::new(42, 68, -17);
        assert_eq!(mock.compass_target(alice), None);
        srv.set_compass_target(alice, target_pos);
        assert_eq!(mock.compass_target(alice), Some(target_pos));
        assert_eq!(mock.compass_targets(), vec![(alice, target_pos)]);

        // Sneaking state
        assert!(!srv.is_player_sneaking(alice));
        mock.set_player_sneaking(alice, true);
        assert!(srv.is_player_sneaking(alice));
        mock.set_player_sneaking(alice, false);
        assert!(!srv.is_player_sneaking(alice));

        // Anticheat placed blocks + movement-only exemptions
        let placed = vec![BlockPos::new(10, 64, 10), BlockPos::new(10, 65, 10)];
        srv.notify_block_placed_for_anticheat("arena_1", &placed);
        srv.anticheat_movement_exempt_ticks(alice, 25);
        assert_eq!(
            mock.anticheat_placed_blocks(),
            vec![("arena_1".to_string(), placed)]
        );
        assert_eq!(mock.anticheat_movement_exemptions(), vec![(alice, 25)]);
        assert!(mock.anticheat_exemptions().is_empty());

        // clear_recorded clears all historical logs
        mock.clear_recorded();
        assert!(mock.updated_guis().is_empty());
        assert!(mock.detailed_explosions().is_empty());
        assert!(mock.tablist_teams_ex().is_empty());
        assert!(mock.compass_targets().is_empty());
        assert!(mock.anticheat_placed_blocks().is_empty());
        assert!(mock.anticheat_movement_exemptions().is_empty());
        assert!(mock.velocity_graces().is_empty());
    }

    #[test]
    fn server_handle_default_implementations_delegate_cleanly() {
        use parking_lot::Mutex;

        #[derive(Default)]
        struct MinimalHandle {
            opened_guis: Mutex<Vec<RecordedChestGuiUpdate>>,
            explosions: Mutex<Vec<(String, Location, f32, bool)>>,
            velocities: Mutex<Vec<(Uuid, f64, f64, f64)>>,
            tablist_teams: Mutex<Vec<RecordedTablistTeam>>,
        }

        impl ServerHandle for MinimalHandle {
            fn server_version(&self) -> &str {
                MC_VERSION_1_8_9
            }
            fn config(&self) -> ServerConfig {
                ServerConfig::default()
            }
            fn online_players(&self) -> Vec<PlayerSnapshot> {
                Vec::new()
            }
            fn get_player(&self, _uuid: Uuid) -> Option<PlayerSnapshot> {
                None
            }
            fn get_player_by_name(&self, _name: &str) -> Option<PlayerSnapshot> {
                None
            }
            fn send_message(&self, _uuid: Uuid, _message: ChatComponent) -> anyhow::Result<()> {
                Ok(())
            }
            fn send_action_bar(&self, _uuid: Uuid, _message: ChatComponent) -> anyhow::Result<()> {
                Ok(())
            }
            fn send_title(
                &self,
                _uuid: Uuid,
                _title: Option<ChatComponent>,
                _subtitle: Option<ChatComponent>,
                _fade_in: i32,
                _stay: i32,
                _fade_out: i32,
            ) -> anyhow::Result<()> {
                Ok(())
            }
            fn broadcast(&self, _message: ChatComponent) {}
            fn kick_player(&self, _uuid: Uuid, _reason: ChatComponent) -> anyhow::Result<()> {
                Ok(())
            }
            fn teleport_player(&self, _uuid: Uuid, _location: Location) -> anyhow::Result<()> {
                Ok(())
            }
            fn set_gamemode(&self, _uuid: Uuid, _gamemode: GameMode) -> anyhow::Result<()> {
                Ok(())
            }
            fn send_plugin_message(
                &self,
                _uuid: Uuid,
                _channel: &str,
                _data: &[u8],
            ) -> anyhow::Result<()> {
                Ok(())
            }
            fn get_block(&self, _pos: BlockPos) -> anyhow::Result<BlockState> {
                Ok(BlockState::AIR)
            }
            fn set_block(&self, _pos: BlockPos, _state: BlockState) -> anyhow::Result<()> {
                Ok(())
            }
            fn world_time(&self) -> i64 {
                0
            }
            fn set_world_time(&self, _time: i64) {}
            fn tps(&self) -> f64 {
                20.0
            }
            fn save_world(&self) -> anyhow::Result<()> {
                Ok(())
            }
            fn request_shutdown(&self) {}
            fn loaded_plugins(&self) -> Vec<PluginMetadata> {
                Vec::new()
            }
            fn send_console_message(&self, _message: ChatComponent) {}
            fn open_chest_gui(
                &self,
                uuid: Uuid,
                window_id: u8,
                _title: ChatComponent,
                rows: u8,
                items: Vec<(usize, ItemStack)>,
            ) -> bool {
                self.opened_guis.lock().push(RecordedChestGuiUpdate {
                    uuid,
                    window_id,
                    rows,
                    items,
                });
                true
            }
            fn apply_velocity(&self, uuid: Uuid, vx: f64, vy: f64, vz: f64) {
                self.velocities.lock().push((uuid, vx, vy, vz));
            }
            fn spawn_explosion(
                &self,
                world: &str,
                location: Location,
                radius: f32,
                knockback_players: bool,
            ) {
                self.explosions
                    .lock()
                    .push((world.to_string(), location, radius, knockback_players));
            }
            fn set_tablist_team(
                &self,
                viewer: Uuid,
                team_name: &str,
                target_player: &str,
                prefix: &str,
                suffix: &str,
                color: i8,
            ) {
                self.tablist_teams.lock().push((
                    viewer,
                    team_name.to_string(),
                    target_player.to_string(),
                    prefix.to_string(),
                    suffix.to_string(),
                    color,
                ));
            }
        }

        let handle = MinimalHandle::default();
        let pid = Uuid::new_v4();
        let loc = Location::new(1.0, 64.0, 2.0, 0.0, 0.0, true);

        assert_eq!(handle.spawn_object("world", 50, loc, (0.0, 0.0, 0.0), 0), EntityId(0));
        handle.move_entity("world", EntityId(1), loc, None);
        handle.set_entity_velocity("world", EntityId(1), 0.0, 0.1, 0.0);
        handle.update_mob_name("world", EntityId(1), "Name".to_string());
        handle.send_entity_status("world", EntityId(1), 2);
        assert_eq!(handle.get_entity_location("world", EntityId(1)), None);
        assert!(!handle.is_player_sneaking(pid));
        handle.set_compass_target(pid, BlockPos::new(0, 64, 0));
        handle.notify_block_placed_for_anticheat("world", &[BlockPos::new(0, 64, 0)]);
        handle.anticheat_movement_exempt_ticks(pid, 10);

        assert!(handle.update_chest_gui(pid, 2, 3, vec![(4, ItemStack::new(264, 1, 0))]));
        assert_eq!(handle.opened_guis.lock().len(), 1);

        handle.spawn_explosion_detailed(
            "world",
            loc,
            4.0,
            &[BlockPos::new(1, 64, 2)],
            &[(pid, 0.5, 0.8, -0.5, 15)],
        );
        assert_eq!(handle.explosions.lock().len(), 1);
        assert!(!handle.explosions.lock()[0].3);
        assert_eq!(handle.velocities.lock().as_slice(), &[(pid, 0.5, 0.8, -0.5)]);

        handle.set_tablist_team_ex(pid, "team_a", "Steve", "[A] ", "", 10, true);
        assert_eq!(handle.tablist_teams.lock().len(), 1);

        // New defaulted ServerHandle helper methods
        assert_eq!(handle.get_player_absorption(pid), 0.0);
        assert_eq!(handle.get_player_cursor_item(pid), None);
        assert_eq!(handle.take_matching_slot(pid, 36, 265, 0, 4), None);
        assert_eq!(handle.consume_one_from_slot_if(pid, 36, 265, None), None);
        assert!(!handle.convert_one_item_in_slot(pid, 36, 335, ItemStack::new(325, 1, 0)));
        handle.despawn_world_arrows("world");
        assert_eq!(handle.get_player_potion_effect(pid, 1), None);
        assert!(handle.add_potion_effect_if_stronger(pid, 1, 0, 200));
        assert!(!handle.add_potion_effect_if_stronger(pid, 1, 0, 0));
        assert!(!handle.set_player_skin(pid, "val".to_string(), "sig".to_string()));
        assert!(!handle.clear_player_skin(pid));
        assert_eq!(handle.get_player_skin(pid), None);

        // Duels combat / FX / hotbar / experience defaulted no-ops
        handle.set_fire_ticks(pid, 100);
        assert_eq!(handle.get_fire_ticks(pid), 0);
        handle.send_world_effect("world", 2002, BlockPos::new(1, 64, 2), 16421, false);
        handle.set_experience(pid, 0.5, 12, 120);
        handle.add_experience(pid, 10);
        handle.set_food_saturation(pid, 5.0);
        handle.set_held_slot(pid, 3);

        // Combat toggles, flight, multi-lobby, and replay NPC playback defaulted no-ops
        handle.set_player_max_no_damage_ticks(pid, 4);
        handle.set_player_zero_damage_melee(pid, true);
        handle.set_player_armor_durability_damage(pid, true);
        handle.set_player_flight(pid, true, true);
        handle.register_lobby_world("bedwars_lobby");
        handle.move_npc(EntityId(1), loc);
        handle.set_npc_equipment(EntityId(1), 0, Some(ItemStack::new(276, 1, 0)));
        handle.set_npc_flags(EntityId(1), 0x02);
        handle.send_entity_animation("world", EntityId(1), 0);

        // Persistent world chest bulk replace / take defaulted no-ops
        handle.set_world_chest_contents(
            "world",
            BlockPos::new(1, 64, 2),
            vec![Some(ItemStack::new(264, 1, 0))],
        );
        assert!(handle
            .take_world_chest_contents("world", BlockPos::new(1, 64, 2))
            .is_empty());
    }

    #[test]
    fn mock_server_handle_player_skin_lifecycle_and_history() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;
        let alice = Uuid::new_v4();
        let offline = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));

        // Offline player cannot have skin set or cleared
        assert!(!srv.set_player_skin(offline, "v".to_string(), "s".to_string()));
        assert!(!srv.clear_player_skin(offline));
        assert_eq!(srv.get_player_skin(offline), None);
        assert!(mock.skin_changes().is_empty());

        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::default(),
            addr,
        ));
        assert_eq!(srv.get_player_skin(alice), None);

        // Set skin with signature
        assert!(srv.set_player_skin(alice, "base64_val".to_string(), "sig_1".to_string()));
        assert_eq!(
            srv.get_player_skin(alice),
            Some(("base64_val".to_string(), Some("sig_1".to_string())))
        );
        // Empty value is rejected
        assert!(!srv.set_player_skin(alice, String::new(), "sig".to_string()));
        // Clear skin
        assert!(srv.clear_player_skin(alice));
        assert_eq!(srv.get_player_skin(alice), None);

        let changes = mock.skin_changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(
            changes[0],
            RecordedSkinChange {
                uuid: alice,
                value: Some("base64_val".to_string()),
                signature: Some("sig_1".to_string()),
            }
        );
        assert_eq!(
            changes[1],
            RecordedSkinChange {
                uuid: alice,
                value: None,
                signature: None,
            }
        );

        mock.clear_recorded();
        assert!(mock.skin_changes().is_empty());
    }

    #[test]
    fn mock_server_handle_fire_world_effect_xp_saturation_and_held_slot() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;
        let alice = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));

        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::default(),
            addr,
        ));

        // Fire ticks
        assert_eq!(srv.get_fire_ticks(alice), 0);
        srv.set_fire_ticks(alice, 80);
        assert_eq!(srv.get_fire_ticks(alice), 80);
        srv.set_fire_ticks(alice, -5);
        assert_eq!(srv.get_fire_ticks(alice), 0);
        srv.set_fire_ticks(alice, 40);
        srv.set_fire_ticks(alice, 0);
        assert_eq!(srv.get_fire_ticks(alice), 0);

        // World / level effect (0x28, e.g. 2002 splash potion)
        let effect_pos = BlockPos::new(10, 65, -4);
        srv.send_world_effect("duels_arena_1", 2002, effect_pos, 16421, false);
        assert_eq!(
            mock.world_effects(),
            vec![RecordedWorldEffect {
                world: "duels_arena_1".to_string(),
                effect_id: 2002,
                pos: effect_pos,
                data: 16421,
                disable_relative_volume: false,
            }]
        );

        // Experience bar updates + clamping
        assert_eq!(mock.player_experience(alice), None);
        srv.set_experience(alice, 0.75, 15, 250);
        assert_eq!(mock.player_experience(alice), Some((0.75, 15, 250)));
        srv.set_experience(alice, 1.5, 16, 260);
        assert_eq!(mock.player_experience(alice), Some((1.0, 16, 260)));
        srv.set_experience(alice, f32::NAN, 0, 0);
        assert_eq!(mock.player_experience(alice), Some((0.0, 0, 0)));
        assert_eq!(mock.experience_updates().len(), 3);

        // Food saturation + clamping
        assert_eq!(mock.food_saturation(alice), None);
        srv.set_food_saturation(alice, 12.5);
        assert_eq!(mock.food_saturation(alice), Some(12.5));
        srv.set_food_saturation(alice, 25.0);
        assert_eq!(mock.food_saturation(alice), Some(20.0));
        srv.set_food_saturation(alice, f32::NAN);
        assert_eq!(mock.food_saturation(alice), Some(0.0));

        // Hunger drain toggle
        assert!(!mock.hunger_drain_enabled(alice));
        srv.set_hunger_drain(alice, true);
        assert!(mock.hunger_drain_enabled(alice));
        srv.set_hunger_drain(alice, false);
        assert!(!mock.hunger_drain_enabled(alice));

        // Held hotbar slot + PlayerSnapshot sync + clamping
        assert_eq!(srv.get_player(alice).unwrap().held_slot, 0);
        srv.set_held_slot(alice, 4);
        assert_eq!(srv.get_player(alice).unwrap().held_slot, 4);
        srv.set_held_slot(alice, 99);
        assert_eq!(srv.get_player(alice).unwrap().held_slot, 8);
        assert_eq!(mock.held_slot_changes(), vec![(alice, 4), (alice, 8)]);

        // clear_recorded clears historical logs while preserving live state
        mock.clear_recorded();
        assert!(mock.world_effects().is_empty());
        assert!(mock.experience_updates().is_empty());
        assert!(mock.held_slot_changes().is_empty());
        assert_eq!(mock.food_saturation(alice), Some(0.0));

        // remove_player clears per-player state
        srv.set_fire_ticks(alice, 60);
        assert!(mock.remove_player(alice).is_some());
        assert_eq!(srv.get_fire_ticks(alice), 0);
        assert_eq!(mock.food_saturation(alice), None);
        assert_eq!(mock.player_experience(alice), None);
    }

    #[test]
    fn mock_server_handle_combat_toggles_flight_lobby_worlds_and_npc_playback() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;
        let alice = Uuid::new_v4();
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 25565));

        mock.add_player(PlayerSnapshot::new(
            EntityId(1),
            alice,
            "Alice",
            Location::default(),
            addr,
        ));

        // 1. Max no-damage ticks (default 20, Combo = 4, negative clamped to 0)
        assert_eq!(mock.player_max_no_damage_ticks(alice), 20);
        srv.set_player_max_no_damage_ticks(alice, 4);
        assert_eq!(mock.player_max_no_damage_ticks(alice), 4);
        srv.set_player_max_no_damage_ticks(alice, -10);
        assert_eq!(mock.player_max_no_damage_ticks(alice), 0);
        srv.set_player_max_no_damage_ticks(alice, 20);
        assert_eq!(mock.player_max_no_damage_ticks(alice), 20);

        // 2. Zero-damage melee toggle (Boxing)
        assert!(!mock.player_zero_damage_melee(alice));
        srv.set_player_zero_damage_melee(alice, true);
        assert!(mock.player_zero_damage_melee(alice));
        srv.set_player_zero_damage_melee(alice, false);
        assert!(!mock.player_zero_damage_melee(alice));

        // 3. Opt-in armor durability wear toggle (Combo / OP)
        assert!(!mock.player_armor_durability_damage(alice));
        srv.set_player_armor_durability_damage(alice, true);
        assert!(mock.player_armor_durability_damage(alice));
        srv.set_player_armor_durability_damage(alice, false);
        assert!(!mock.player_armor_durability_damage(alice));

        // 4. Flight abilities (spectator / replay viewer)
        assert_eq!(mock.player_flight(alice), (false, false));
        srv.set_player_flight(alice, true, false);
        assert_eq!(mock.player_flight(alice), (true, false));
        srv.set_player_flight(alice, true, true);
        assert_eq!(mock.player_flight(alice), (true, true));
        // flying cannot remain true if allow_flight is revoked
        srv.set_player_flight(alice, false, true);
        assert_eq!(mock.player_flight(alice), (false, false));

        // 5. Additional persistent lobby worlds
        assert!(mock.registered_lobby_worlds().is_empty());
        srv.register_lobby_world("duels_lobby");
        srv.register_lobby_world("bedwars_lobby");
        srv.register_lobby_world("duels_lobby");
        srv.register_lobby_world("");
        assert_eq!(
            mock.registered_lobby_worlds(),
            vec!["bedwars_lobby".to_string(), "duels_lobby".to_string()]
        );

        // 6-8. Replay NPC movement, equipment, flags, and despawn cleanup
        let start = Location::new(1.0, 64.0, 2.0, 0.0, 0.0, true);
        let npc_id = srv.spawn_npc(NpcSpec::new("replay_p1", "Steve", "replay_1", start));
        assert_eq!(mock.npc_location(npc_id), Some(start));
        assert_eq!(mock.npc_equipment(npc_id, 0), None);
        assert_eq!(mock.npc_flags(npc_id), 0);

        let moved = Location::new(5.5, 66.0, -3.25, 135.0, -10.0, false);
        srv.move_npc(npc_id, moved);
        assert_eq!(mock.npc_location(npc_id), Some(moved));
        assert_eq!(srv.get_entity_location("replay_1", npc_id), Some(moved));

        let sword = ItemStack::new(276, 1, 0);
        let helmet = ItemStack::new(310, 1, 0);
        srv.set_npc_equipment(npc_id, 0, Some(sword.clone()));
        srv.set_npc_equipment(npc_id, 4, Some(helmet.clone()));
        assert_eq!(mock.npc_equipment(npc_id, 0), Some(sword));
        assert_eq!(mock.npc_equipment(npc_id, 4), Some(helmet.clone()));
        assert_eq!(mock.npc_all_equipment(npc_id).len(), 2);
        // Clearing slot 0 with None removes only slot 0
        srv.set_npc_equipment(npc_id, 0, None);
        assert_eq!(mock.npc_equipment(npc_id, 0), None);
        assert_eq!(mock.npc_equipment(npc_id, 4), Some(helmet));

        srv.set_npc_flags(npc_id, 0x02 | 0x08);
        assert_eq!(mock.npc_flags(npc_id), 0x0A);

        // Unknown NPCs are ignored cleanly
        let bogus_id = EntityId(999_999);
        srv.move_npc(bogus_id, moved);
        srv.set_npc_equipment(bogus_id, 0, Some(ItemStack::new(276, 1, 0)));
        srv.set_npc_flags(bogus_id, 0x01);
        assert_eq!(mock.npc_location(bogus_id), None);
        assert_eq!(mock.npc_equipment(bogus_id, 0), None);
        assert_eq!(mock.npc_flags(bogus_id), 0);

        // 9. Entity animations (SwingArm = 0, TakeDamage = 1, Crit = 4, MagicCrit = 5)
        srv.send_entity_animation("replay_1", npc_id, 0);
        srv.send_entity_animation("replay_1", npc_id, 4);
        assert_eq!(
            mock.entity_animations(),
            vec![
                RecordedEntityAnimation {
                    world: "replay_1".to_string(),
                    entity_id: npc_id,
                    animation: 0,
                },
                RecordedEntityAnimation {
                    world: "replay_1".to_string(),
                    entity_id: npc_id,
                    animation: 4,
                },
            ]
        );

        // clear_recorded clears entity_animations while preserving live state
        mock.clear_recorded();
        assert!(mock.entity_animations().is_empty());
        assert_eq!(mock.registered_lobby_worlds().len(), 2);
        assert_eq!(mock.npc_flags(npc_id), 0x0A);

        // despawn_npc cleans up location, equipment, and flags
        srv.despawn_npc(npc_id);
        assert_eq!(mock.npc_location(npc_id), None);
        assert_eq!(mock.npc_equipment(npc_id, 4), None);
        assert!(mock.npc_all_equipment(npc_id).is_empty());
        assert_eq!(mock.npc_flags(npc_id), 0);

        // despawn_entity also cleans up NPC equipment and flags
        let npc2 = srv.spawn_npc(NpcSpec::new("replay_p2", "Alex", "replay_1", start));
        srv.set_npc_equipment(npc2, 0, Some(ItemStack::new(261, 1, 0)));
        srv.set_npc_flags(npc2, 0x10);
        srv.despawn_entity("replay_1", npc2);
        assert_eq!(mock.npc_location(npc2), None);
        assert_eq!(mock.npc_equipment(npc2, 0), None);
        assert_eq!(mock.npc_flags(npc2), 0);

        // remove_player resets per-player combat & flight state back to defaults
        srv.set_player_max_no_damage_ticks(alice, 4);
        srv.set_player_zero_damage_melee(alice, true);
        srv.set_player_armor_durability_damage(alice, true);
        srv.set_player_flight(alice, true, true);
        assert!(mock.remove_player(alice).is_some());
        assert_eq!(mock.player_max_no_damage_ticks(alice), 20);
        assert!(!mock.player_zero_damage_melee(alice));
        assert!(!mock.player_armor_durability_damage(alice));
        assert_eq!(mock.player_flight(alice), (false, false));
    }

    #[test]
    fn mock_server_handle_set_and_take_world_chest_contents() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;
        let pos = BlockPos::new(4, 65, -8);

        // Taking from a missing chest returns empty
        assert!(srv.take_world_chest_contents("sw_1", pos).is_empty());

        // Short slice (< 27) is padded to 27 slots and empty ItemStacks are normalized to None
        let sword = ItemStack::new(276, 1, 0);
        let gapple = ItemStack::new(322, 2, 0);
        let empty_stack = ItemStack::new(264, 0, 0);
        srv.set_world_chest_contents(
            "sw_1",
            pos,
            vec![Some(sword.clone()), None, Some(empty_stack), Some(gapple.clone())],
        );
        let stored = mock.world_chest_contents("sw_1", pos);
        assert_eq!(stored.len(), 27);
        assert_eq!(stored[0], Some(sword.clone()));
        assert_eq!(stored[1], None);
        assert_eq!(stored[2], None);
        assert_eq!(stored[3], Some(gapple.clone()));
        assert!(stored[4..].iter().all(Option::is_none));

        // Taking removes the chest and returns only non-empty items in slot order
        let taken = srv.take_world_chest_contents("sw_1", pos);
        assert_eq!(taken, vec![Some(sword), Some(gapple)]);
        assert!(mock.world_chest_contents("sw_1", pos).iter().all(Option::is_none));
        assert!(srv.take_world_chest_contents("sw_1", pos).is_empty());

        // Oversized slice (> 27) is clamped to 27 slots and replaces existing contents
        let mut oversized: Vec<Slot> = (0..32)
            .map(|i| Some(ItemStack::new(265, (i + 1) as i8, 0)))
            .collect();
        oversized[1] = None;
        srv.set_world_chest_contents("sw_1", pos, oversized);
        let clamped = mock.world_chest_contents("sw_1", pos);
        assert_eq!(clamped.len(), 27);
        assert_eq!(clamped[0].as_ref().unwrap().count, 1);
        assert_eq!(clamped[1], None);
        assert_eq!(clamped[26].as_ref().unwrap().count, 27);

        let taken_clamped = srv.take_world_chest_contents("sw_1", pos);
        assert_eq!(taken_clamped.len(), 26);
        assert_eq!(taken_clamped[0].as_ref().unwrap().count, 1);
        assert_eq!(taken_clamped[25].as_ref().unwrap().count, 27);
    }

    #[test]
    fn mock_server_handle_add_experience_thresholds_and_non_positive_ignored() {
        let mock = MockServerHandle::new();
        let srv: &dyn ServerHandle = &mock;
        let alice = Uuid::new_v4();
        let bob = Uuid::new_v4();

        // Non-positive points are ignored and do not initialize or record experience.
        srv.add_experience(alice, 0);
        srv.add_experience(alice, -5);
        srv.add_experience(alice, i32::MIN);
        assert_eq!(mock.player_experience(alice), None);
        assert!(mock.experience_updates().is_empty());

        // Incremental leveling across 0 -> 1 -> 2 (thresholds: 7, 9, 11).
        srv.add_experience(alice, 3);
        let (bar, level, total) = mock.player_experience(alice).expect("xp recorded");
        assert_eq!((level, total), (0, 3));
        assert!((bar - (3.0 / 7.0)).abs() < 1e-6);

        srv.add_experience(alice, 4); // 7 total -> exact level 1
        assert_eq!(mock.player_experience(alice), Some((0.0, 1, 7)));

        srv.add_experience(alice, 5); // 5/9 through level 1
        let (bar, level, total) = mock.player_experience(alice).unwrap();
        assert_eq!((level, total), (1, 12));
        assert!((bar - (5.0 / 9.0)).abs() < 1e-6);

        srv.add_experience(alice, 4); // 16 total -> exact level 2
        assert_eq!(mock.player_experience(alice), Some((0.0, 2, 16)));

        srv.add_experience(alice, 6); // 6/11 through level 2
        let (bar, level, total) = mock.player_experience(alice).unwrap();
        assert_eq!((level, total), (2, 22));
        assert!((bar - (6.0 / 11.0)).abs() < 1e-6);

        // Non-positive grants after XP exists are still ignored.
        let count_before = mock.experience_updates().len();
        assert_eq!(count_before, 5);
        srv.add_experience(alice, 0);
        srv.add_experience(alice, -10);
        assert_eq!(mock.experience_updates().len(), count_before);
        assert_eq!(mock.player_experience(alice).map(|(_, l, t)| (l, t)), Some((2, 22)));

        // RecordedExperience entries match the final update.
        let last = mock.experience_updates().pop().unwrap();
        assert_eq!(last.uuid, alice);
        assert_eq!(last.level, 2);
        assert_eq!(last.total_xp, 22);
        assert!((last.bar - (6.0 / 11.0)).abs() < 1e-6);

        // Multi-level single grant across 0 -> 2 with remainder (7 + 9 + 2 = 18).
        srv.add_experience(bob, 18);
        let (bar, level, total) = mock.player_experience(bob).unwrap();
        assert_eq!((level, total), (2, 18));
        assert!((bar - (2.0 / 11.0)).abs() < 1e-6);

        // Reset via set_experience and verify all three vanilla threshold tiers:
        // < 16: 2L + 7 (sum 0..16 = 352)
        // 16..=30: 5L - 38 (L=16 -> 42, sum 0..30 = 1395, L=30 -> 112)
        // >= 31: 9L - 158 (L=31 -> 121, L=32 -> 130)
        srv.set_experience(bob, 0.0, 0, 0);
        srv.add_experience(bob, 352);
        assert_eq!(mock.player_experience(bob), Some((0.0, 16, 352)));
        srv.add_experience(bob, 42);
        assert_eq!(mock.player_experience(bob), Some((0.0, 17, 394)));
        srv.add_experience(bob, 1001);
        assert_eq!(mock.player_experience(bob), Some((0.0, 30, 1395)));
        srv.add_experience(bob, 112);
        assert_eq!(mock.player_experience(bob), Some((0.0, 31, 1507)));
        srv.add_experience(bob, 121);
        assert_eq!(mock.player_experience(bob), Some((0.0, 32, 1628)));
        srv.add_experience(bob, 65); // 65 / 130 = 0.5 at level 32
        assert_eq!(mock.player_experience(bob), Some((0.5, 32, 1693)));

        // Rounding stability on cap = 25 (level 9), where 1.0_f32 / 25.0_f32 rounds down.
        srv.set_experience(bob, 0.0, 9, 135);
        srv.add_experience(bob, 1);
        srv.add_experience(bob, 24);
        assert_eq!(mock.player_experience(bob), Some((0.0, 10, 160)));
    }
}
