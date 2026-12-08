//! Event system: priorities, cancellable events, built-in server/player/block events,
//! and a thread-safe [`EventBus`] compatible across static and dynamic (`cdylib`) plugins.

use parking_lot::RwLock;
use rustmc_types::{
    BlockPos, BlockState, ChatComponent, Direction, EntityId, GameProfile, ItemStack, Location,
    Slot,
};
use serde::{Deserialize, Serialize};
use std::any::{type_name, Any, TypeId};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Execution order for event listeners.
///
/// Listeners run from [`EventPriority::Lowest`] through [`EventPriority::Monitor`].
/// [`EventPriority::Monitor`] listeners should observe final event outcomes without mutating state.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum EventPriority {
    Lowest = 0,
    Low = 1,
    #[default]
    Normal = 2,
    High = 3,
    Highest = 4,
    Monitor = 5,
}

/// Marker trait implemented automatically for any `'static + Send + Sync` event type,
/// allowing plugins to define and fire custom event types on [`EventBus`].
pub trait Event: Any + Send + Sync + 'static {}

impl<T: Any + Send + Sync + 'static> Event for T {}

/// Trait for events whose default server action can be cancelled by a listener.
pub trait Cancellable {
    /// Returns `true` if the event has been cancelled.
    fn is_cancelled(&self) -> bool;

    /// Sets the cancellation state of this event.
    fn set_cancelled(&mut self, cancelled: bool);
}

/// Fired when a client sends a Server List Ping (Status) request.
#[derive(Clone, Debug)]
pub struct ServerPingEvent {
    pub motd: ChatComponent,
    pub max_players: usize,
    pub online_players: usize,
    pub protocol_version: i32,
    pub version_name: String,
    pub remote_addr: SocketAddr,
}

/// Fired during login before a player is spawned into the world.
#[derive(Clone, Debug)]
pub struct PlayerPreLoginEvent {
    pub profile: GameProfile,
    pub remote_addr: SocketAddr,
    pub bungee_forwarded: bool,
    pub kick_reason: Option<ChatComponent>,
    pub cancelled: bool,
}

impl Cancellable for PlayerPreLoginEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired when a player finishes joining the server.
#[derive(Clone, Debug)]
pub struct PlayerJoinEvent {
    pub uuid: Uuid,
    pub username: String,
    pub join_message: Option<ChatComponent>,
}

/// Fired when a player disconnects from the server.
#[derive(Clone, Debug)]
pub struct PlayerQuitEvent {
    pub uuid: Uuid,
    pub username: String,
    pub quit_message: Option<ChatComponent>,
}

/// Fired when a player sends a chat message.
#[derive(Clone, Debug)]
pub struct PlayerChatEvent {
    pub uuid: Uuid,
    pub username: String,
    pub message: String,
    pub formatted: Option<ChatComponent>,
    pub cancelled: bool,
}

impl Cancellable for PlayerChatEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired before a player command is dispatched.
#[derive(Clone, Debug)]
pub struct PlayerCommandPreprocessEvent {
    pub uuid: Uuid,
    pub username: String,
    pub command_line: String,
    pub cancelled: bool,
}

impl Cancellable for PlayerCommandPreprocessEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired when a player moves or rotates.
#[derive(Clone, Debug)]
pub struct PlayerMoveEvent {
    pub uuid: Uuid,
    pub from: Location,
    pub to: Location,
    pub cancelled: bool,
}

impl Cancellable for PlayerMoveEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired when a player breaks a block.
#[derive(Clone, Debug)]
pub struct BlockBreakEvent {
    pub uuid: Uuid,
    pub pos: BlockPos,
    pub previous_state: BlockState,
    pub cancelled: bool,
}

impl Cancellable for BlockBreakEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired when a player places a block.
#[derive(Clone, Debug)]
pub struct BlockPlaceEvent {
    pub uuid: Uuid,
    pub pos: BlockPos,
    pub placed_against: BlockPos,
    pub new_state: BlockState,
    pub cancelled: bool,
}

impl Cancellable for BlockPlaceEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired when a plugin messaging channel payload arrives for a player connection.
#[derive(Clone, Debug)]
pub struct PluginMessageEvent {
    pub uuid: Uuid,
    pub channel: String,
    pub data: Vec<u8>,
    pub cancelled: bool,
}

impl Cancellable for PluginMessageEvent {
    fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

/// Fired once per server tick.
#[derive(Clone, Debug)]
pub struct ServerTickEvent {
    pub tick: u64,
}

/// Cause of damage or death inflicted on a player.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DamageCause {
    Melee,
    Projectile,
    Explosion,
    Void,
    Fall,
    Fire,
    Mob,
    Custom,
}

/// Fired when a player right-clicks or attacks an entity (including hub/shop NPCs).
#[derive(Clone, Debug)]
pub struct PlayerInteractEntityEvent {
    pub uuid: Uuid,
    pub target_entity_id: EntityId,
    pub is_attack: bool,
    pub npc_id: Option<String>,
    pub cancelled: bool,
}

/// Fired when a player right- or left-clicks with an item in hand or against a block.
#[derive(Clone, Debug)]
pub struct PlayerInteractEvent {
    pub uuid: Uuid,
    pub item: Slot,
    pub clicked_block: Option<BlockPos>,
    pub face: Option<Direction>,
    pub is_right_click: bool,
    pub cancelled: bool,
}

/// Fired when a player clicks a slot inside an open inventory or chest GUI window.
#[derive(Clone, Debug)]
pub struct InventoryClickEvent {
    pub uuid: Uuid,
    pub window_id: u8,
    pub slot: i16,
    pub button: i8,
    pub mode: i8,
    pub clicked_item: Slot,
    pub cancelled: bool,
}

/// Fired when a player closes an inventory or chest GUI window.
#[derive(Clone, Debug)]
pub struct InventoryCloseEvent {
    pub uuid: Uuid,
    pub window_id: u8,
}

/// Fired before damage is applied to a player.
#[derive(Clone, Debug)]
pub struct PlayerDamageEvent {
    pub uuid: Uuid,
    pub attacker: Option<Uuid>,
    pub damage: f32,
    pub cause: DamageCause,
    pub cancelled: bool,
}

/// Fired when a player dies.
#[derive(Clone, Debug)]
pub struct PlayerDeathEvent {
    pub uuid: Uuid,
    pub killer: Option<Uuid>,
    pub cause: DamageCause,
    pub death_message: Option<ChatComponent>,
    pub keep_inventory: bool,
}

/// Fired when a dead player respawns to determine their respawn world and location.
#[derive(Clone, Debug)]
pub struct PlayerRespawnEvent {
    pub uuid: Uuid,
    pub respawn_world: String,
    pub respawn_location: Location,
}

/// Fired after a player transfers between loaded server worlds.
#[derive(Clone, Debug)]
pub struct PlayerWorldChangeEvent {
    pub uuid: Uuid,
    pub from_world: String,
    pub to_world: String,
}

/// Fired when a player is about to pick up a dropped item entity from the ground.
#[derive(Clone, Debug)]
pub struct PlayerPickupItemEvent {
    pub uuid: Uuid,
    pub entity_id: EntityId,
    pub item: ItemStack,
    pub cancelled: bool,
}

/// Fired when a player attempts to drop an item from their inventory or hotbar.
#[derive(Clone, Debug)]
pub struct PlayerDropItemEvent {
    pub uuid: Uuid,
    pub slot: usize,
    pub item: ItemStack,
    pub cancelled: bool,
}

/// Fired when a player finishes eating food or drinking a potion/milk after the use duration.
#[derive(Clone, Debug)]
pub struct PlayerItemConsumeEvent {
    pub uuid: Uuid,
    pub slot: usize,
    pub item: ItemStack,
    pub cancelled: bool,
}

/// Fired when a player releases a drawn bow to launch an arrow.
#[derive(Clone, Debug)]
pub struct PlayerShootBowEvent {
    pub uuid: Uuid,
    pub bow: ItemStack,
    pub force: f32,
    pub cancelled: bool,
}

/// Fired when a passenger entity dismounts or is ejected from a vehicle entity.
#[derive(Clone, Debug)]
pub struct EntityDismountEvent {
    pub passenger_uuid: Uuid,
    pub vehicle_uuid: Uuid,
    pub cancelled: bool,
}

/// Fired when the core anticheat engine flags a player check violation.
#[derive(Clone, Debug)]
pub struct AnticheatViolationEvent {
    pub uuid: Uuid,
    pub username: String,
    pub check_name: String,
    pub vl: f64,
    pub max_vl: f64,
    pub detail: String,
    pub cancelled: bool,
}

/// Fired before the core anticheat engine executes an automated punishment (setback/kick/ban).
#[derive(Clone, Debug)]
pub struct AnticheatPunishEvent {
    pub uuid: Uuid,
    pub username: String,
    pub check_name: String,
    pub vl: f64,
    pub action: String,
    pub cancelled: bool,
}

macro_rules! impl_cancellable {
    ($($ty:ty),* $(,)?) => {
        $(
            impl Cancellable for $ty {
                fn is_cancelled(&self) -> bool {
                    self.cancelled
                }

                fn set_cancelled(&mut self, cancelled: bool) {
                    self.cancelled = cancelled;
                }
            }
        )*
    };
}

impl_cancellable!(
    PlayerInteractEntityEvent,
    PlayerInteractEvent,
    InventoryClickEvent,
    PlayerDamageEvent,
    PlayerPickupItemEvent,
    PlayerDropItemEvent,
    PlayerItemConsumeEvent,
    PlayerShootBowEvent,
    EntityDismountEvent,
    AnticheatViolationEvent,
    AnticheatPunishEvent,
);

/// Opaque handle identifying a registered event listener.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ListenerId(pub u64);

/// Layout and identity descriptor for an event type `E`.
///
/// Bucketing uses owned `type_name` strings so cross-`cdylib` events find one another, while
/// same-DSO comparisons additionally require exact [`TypeId`] equality to prevent safe-Rust
/// type confusion between distinct local structs with identical names, sizes, and alignments.
#[derive(Copy, Clone, Debug)]
struct EventTypeKey {
    size: usize,
    align: usize,
    dso_id: usize,
    type_id: TypeId,
    abi_fingerprint: &'static str,
}

impl EventTypeKey {
    #[inline]
    fn of<E: 'static>() -> Self {
        Self {
            size: std::mem::size_of::<E>(),
            align: std::mem::align_of::<E>(),
            dso_id: crate::current_dso_id(),
            type_id: TypeId::of::<E>(),
            abi_fingerprint: crate::PLUGIN_ABI_FINGERPRINT,
        }
    }

    #[inline]
    fn matches(&self, other: &Self, bucket_ambiguous: bool) -> bool {
        if self.size != other.size || self.align != other.align {
            return false;
        }
        if self.dso_id == other.dso_id {
            self.type_id == other.type_id
        } else {
            !bucket_ambiguous && self.abi_fingerprint == other.abi_fingerprint
        }
    }
}

fn listener_bucket_has_same_dso_ambiguity(
    entries: &[ListenerEntry],
    size: usize,
    align: usize,
) -> bool {
    let mut seen: Vec<(usize, TypeId)> = Vec::new();
    for entry in entries {
        if entry.key.size == size && entry.key.align == align {
            if seen
                .iter()
                .any(|(dso, tid)| *dso == entry.key.dso_id && *tid != entry.key.type_id)
            {
                return true;
            }
            seen.push((entry.key.dso_id, entry.key.type_id));
        }
    }
    false
}

type EventCallErasedFn = unsafe fn(*const (), *mut (), &mut dyn FnMut(&str)) -> bool;
type EventDropErasedFn = unsafe fn(*mut (), &mut dyn FnMut(&str)) -> bool;

/// Type-erased event callback whose allocation, execution, and destruction always run in the
/// registering DSO with panics contained inside that DSO so unwinding never crosses a `cdylib`
/// boundary.
struct ErasedCallback {
    data: *mut (),
    call_fn: EventCallErasedFn,
    drop_fn: EventDropErasedFn,
}

// SAFETY: Constructed exclusively from `F: Fn(&mut E) + Send + Sync + 'static`.
unsafe impl Send for ErasedCallback {}
// SAFETY: Constructed exclusively from `F: Fn(&mut E) + Send + Sync + 'static`.
unsafe impl Sync for ErasedCallback {}

impl ErasedCallback {
    fn new<E: Event, F: Fn(&mut E) + Send + Sync + 'static>(handler: F) -> Self {
        unsafe fn call_erased<E: Event, F: Fn(&mut E) + Send + Sync + 'static>(
            data: *const (),
            event_ptr: *mut (),
            on_panic: &mut dyn FnMut(&str),
        ) -> bool {
            // SAFETY: `data` came from `Box::into_raw(Box::new(handler))`, and `event_ptr`
            // points to a valid, exclusively borrowed `E` for the duration of this call.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<F>() };
                let event = unsafe { &mut *event_ptr.cast::<E>() };
                handler(event);
            })) {
                Ok(()) => true,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    false
                }
            }
        }

        unsafe fn drop_erased<F>(data: *mut (), on_panic: &mut dyn FnMut(&str)) -> bool {
            // SAFETY: `data` came from `Box::into_raw(Box::new(handler))`.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(data.cast::<F>()));
            })) {
                Ok(()) => true,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    false
                }
            }
        }

        let data = Box::into_raw(Box::new(handler)).cast::<()>();
        Self {
            data,
            call_fn: call_erased::<E, F>,
            drop_fn: drop_erased::<F>,
        }
    }

    /// # Safety
    /// `event_ptr` must point to a valid, exclusively borrowed event of the exact type `E`
    /// this callback was created for.
    #[inline]
    unsafe fn invoke(&self, event_ptr: *mut (), on_panic: &mut dyn FnMut(&str)) -> bool {
        unsafe { (self.call_fn)(self.data, event_ptr, on_panic) }
    }
}

impl Drop for ErasedCallback {
    fn drop(&mut self) {
        if !self.data.is_null() {
            let data = std::mem::replace(&mut self.data, std::ptr::null_mut());
            // SAFETY: `data` was created by `Box::into_raw(Box::new(handler))` in `Self::new`,
            // and `drop_fn` catches panics inside the registering DSO.
            unsafe {
                (self.drop_fn)(data, &mut |msg| {
                    tracing::error!(panic = %msg, "event listener destructor panicked during drop");
                });
            }
        }
    }
}

/// Host-owned vtable backend for [`EventBus`] so every `parking_lot` lock, container mutation,
/// and callback drain executes inside the host binary's single `parking_lot_core` and allocator.
trait EventBusBackend: Send + Sync {
    fn register(
        &self,
        plugin_id: &str,
        event_name: &str,
        key: EventTypeKey,
        priority: EventPriority,
        callback: ErasedCallback,
    ) -> ListenerId;

    fn unregister(&self, id: ListenerId) -> bool;

    fn unregister_plugin(&self, plugin_id: &str) -> usize;

    fn clear(&self);

    /// # Safety
    /// `event_ptr` must point to a valid, exclusively borrowed event matching `(event_name, key)`.
    unsafe fn fire(&self, event_name: &str, key: EventTypeKey, event_ptr: *mut ());

    fn listener_count(&self, event_name: &str, key: EventTypeKey) -> usize;

    fn total_listeners(&self) -> usize;
}

struct ListenerEntry {
    id: ListenerId,
    plugin_id: String,
    key: EventTypeKey,
    priority: EventPriority,
    seq: u64,
    in_flight: Arc<AtomicUsize>,
    plugin_in_flight: Arc<AtomicUsize>,
    callback: Arc<ErasedCallback>,
}

#[derive(Default)]
struct EventBusState {
    listeners: HashMap<String, Vec<ListenerEntry>>,
    plugin_in_flight: HashMap<String, Arc<AtomicUsize>>,
}

struct HostEventBusBackend {
    next_id: AtomicU64,
    next_seq: AtomicU64,
    state: RwLock<EventBusState>,
    total_in_flight: AtomicUsize,
    drain: crate::DrainGate,
}

impl HostEventBusBackend {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(0),
            next_seq: AtomicU64::new(0),
            state: RwLock::new(EventBusState::default()),
            total_in_flight: AtomicUsize::new(0),
            drain: crate::DrainGate::new(),
        }
    }
}

struct EventBatchGuard<'a> {
    backend: &'a HostEventBusBackend,
    batch: VecDeque<(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<ErasedCallback>)>,
}

impl Drop for EventBatchGuard<'_> {
    fn drop(&mut self) {
        if self.batch.is_empty() {
            return;
        }
        for (entry_counter, plugin_counter, callback) in self.batch.drain(..) {
            drop(callback);
            entry_counter.fetch_sub(1, Ordering::SeqCst);
            plugin_counter.fetch_sub(1, Ordering::SeqCst);
            self.backend.total_in_flight.fetch_sub(1, Ordering::SeqCst);
            crate::untrack_held_counter(&entry_counter);
            crate::untrack_held_counter(&plugin_counter);
            crate::untrack_held_counter(&self.backend.total_in_flight);
        }
        self.backend.drain.notify_if_waiters();
    }
}

struct ListenerCompletionGuard<'a> {
    backend: &'a HostEventBusBackend,
    entry_counter: Arc<AtomicUsize>,
    plugin_counter: Arc<AtomicUsize>,
    callback: Option<Arc<ErasedCallback>>,
}

impl Drop for ListenerCompletionGuard<'_> {
    fn drop(&mut self) {
        // Drop callback handle BEFORE decrementing in-flight counters so any destructor
        // completes before `unregister` / `unregister_plugin` / `clear` returns.
        // (`ErasedCallback::drop` catches panics inside its registering DSO.)
        drop(self.callback.take());
        self.entry_counter.fetch_sub(1, Ordering::SeqCst);
        self.plugin_counter.fetch_sub(1, Ordering::SeqCst);
        self.backend.total_in_flight.fetch_sub(1, Ordering::SeqCst);
        crate::untrack_held_counter(&self.entry_counter);
        crate::untrack_held_counter(&self.plugin_counter);
        crate::untrack_held_counter(&self.backend.total_in_flight);
        self.backend.drain.notify_if_waiters();
    }
}

impl EventBusBackend for HostEventBusBackend {
    fn register(
        &self,
        plugin_id: &str,
        event_name: &str,
        key: EventTypeKey,
        priority: EventPriority,
        callback: ErasedCallback,
    ) -> ListenerId {
        let id = ListenerId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let plugin_id_owned = plugin_id.to_owned();
        let event_name_owned = event_name.to_owned();
        let callback = Arc::new(callback);

        let mut state = self.state.write();
        let plugin_in_flight = Arc::clone(
            state
                .plugin_in_flight
                .entry(plugin_id_owned.clone())
                .or_insert_with(|| Arc::new(AtomicUsize::new(0))),
        );
        let entries = state.listeners.entry(event_name_owned).or_default();
        entries.push(ListenerEntry {
            id,
            plugin_id: plugin_id_owned,
            key,
            priority,
            seq,
            in_flight: Arc::new(AtomicUsize::new(0)),
            plugin_in_flight,
            callback,
        });
        entries.sort_by_key(|entry| (entry.priority, entry.seq));
        id
    }

    fn unregister(&self, id: ListenerId) -> bool {
        let removed: Option<ListenerEntry> = {
            let mut state = self.state.write();
            let mut found = None;
            let mut empty_key: Option<String> = None;
            for (event_name, entries) in &mut state.listeners {
                if let Some(pos) = entries.iter().position(|entry| entry.id == id) {
                    found = Some(entries.remove(pos));
                    if entries.is_empty() {
                        empty_key = Some(event_name.clone());
                    }
                    break;
                }
            }
            if let Some(key) = empty_key {
                state.listeners.remove(&key);
            }
            found
        };

        if let Some(entry) = removed {
            self.drain.wait_until_zero(&entry.in_flight);
            drop(entry);
            true
        } else {
            false
        }
    }

    fn unregister_plugin(&self, plugin_id: &str) -> usize {
        let (removed, plugin_counter): (Vec<ListenerEntry>, Option<Arc<AtomicUsize>>) = {
            let mut state = self.state.write();
            let mut extracted = Vec::new();
            let mut empty_keys = Vec::new();
            for (event_name, entries) in &mut state.listeners {
                let mut i = 0;
                while i < entries.len() {
                    if entries[i].plugin_id == plugin_id {
                        extracted.push(entries.remove(i));
                    } else {
                        i += 1;
                    }
                }
                if entries.is_empty() {
                    empty_keys.push(event_name.clone());
                }
            }
            for key in empty_keys {
                state.listeners.remove(&key);
            }
            let counter = state.plugin_in_flight.get(plugin_id).cloned();
            (extracted, counter)
        };

        if let Some(counter) = plugin_counter {
            self.drain.wait_until_zero(&counter);
        }
        let count = removed.len();
        drop(removed);
        count
    }

    fn clear(&self) {
        let drained = {
            let mut state = self.state.write();
            let listeners = std::mem::take(&mut state.listeners);
            // Retain non-zero `plugin_in_flight` counters while draining so concurrent
            // `unregister_plugin(id)` calls still observe in-flight callbacks.
            state
                .plugin_in_flight
                .retain(|_, c| c.load(Ordering::SeqCst) > 0);
            listeners
        };
        self.drain.wait_until_zero(&self.total_in_flight);
        drop(drained);
        self.state
            .write()
            .plugin_in_flight
            .retain(|_, c| c.load(Ordering::SeqCst) > 0);
    }

    unsafe fn fire(&self, event_name: &str, key: EventTypeKey, event_ptr: *mut ()) {
        let batch: Vec<(Arc<AtomicUsize>, Arc<AtomicUsize>, Arc<ErasedCallback>)> = {
            let state = self.state.read();
            let Some(entries) = state.listeners.get(event_name) else {
                return;
            };
            let ambiguous = listener_bucket_has_same_dso_ambiguity(entries, key.size, key.align);
            let mut collected = Vec::new();
            for entry in entries {
                if entry.key.matches(&key, ambiguous) {
                    entry.in_flight.fetch_add(1, Ordering::SeqCst);
                    entry.plugin_in_flight.fetch_add(1, Ordering::SeqCst);
                    self.total_in_flight.fetch_add(1, Ordering::SeqCst);
                    crate::track_held_counter(&entry.in_flight);
                    crate::track_held_counter(&entry.plugin_in_flight);
                    crate::track_held_counter(&self.total_in_flight);
                    collected.push((
                        Arc::clone(&entry.in_flight),
                        Arc::clone(&entry.plugin_in_flight),
                        Arc::clone(&entry.callback),
                    ));
                }
            }
            collected
        };

        if batch.is_empty() {
            return;
        }

        let mut guard = EventBatchGuard {
            backend: self,
            batch: VecDeque::from(batch),
        };

        while let Some((entry_counter, plugin_counter, callback)) = guard.batch.pop_front() {
            let completion = ListenerCompletionGuard {
                backend: self,
                entry_counter,
                plugin_counter,
                callback: Some(callback),
            };
            let cb = completion
                .callback
                .as_ref()
                .expect("callback alive during invocation");
            // SAFETY: `entry.key.matches(&key, ambiguous)` verified type compatibility and caller
            // guarantees `event_ptr` points to a valid `&mut E` for this dispatch. Panics are
            // caught inside the registering DSO so unwinding never crosses a `cdylib` boundary.
            unsafe {
                cb.invoke(event_ptr, &mut |msg| {
                    tracing::error!(
                        event = event_name,
                        panic = %msg,
                        "event listener panicked during dispatch"
                    );
                });
            }
        }
    }

    fn listener_count(&self, event_name: &str, key: EventTypeKey) -> usize {
        let state = self.state.read();
        state.listeners.get(event_name).map_or(0, |entries| {
            let ambiguous = listener_bucket_has_same_dso_ambiguity(entries, key.size, key.align);
            entries
                .iter()
                .filter(|e| e.key.matches(&key, ambiguous))
                .count()
        })
    }

    fn total_listeners(&self) -> usize {
        let state = self.state.read();
        state.listeners.values().map(Vec::len).sum()
    }
}

/// Thread-safe event bus supporting prioritized listeners, custom event types, and `cdylib` plugins.
///
/// Internally delegates all locking, storage, and in-flight callback draining through a host-owned
/// trait-object backend so dynamically loaded `cdylib` plugins never touch a separate
/// `parking_lot_core` parking table or host container allocator.
pub struct EventBus {
    backend: Arc<dyn EventBusBackend>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    /// Creates an empty [`EventBus`] backed by the calling host's allocator and lock table.
    pub fn new() -> Self {
        Self {
            backend: Arc::new(HostEventBusBackend::new()),
        }
    }

    /// Registers a listener for event type `E` at the given [`EventPriority`].
    ///
    /// Within the same priority level, listeners execute in registration order.
    pub fn register<E, F>(
        &self,
        plugin_id: impl Into<String>,
        priority: EventPriority,
        handler: F,
    ) -> ListenerId
    where
        E: Event,
        F: Fn(&mut E) + Send + Sync + 'static,
    {
        let plugin_id = plugin_id.into();
        let key = EventTypeKey::of::<E>();
        let callback = ErasedCallback::new::<E, F>(handler);
        self.backend
            .register(&plugin_id, type_name::<E>(), key, priority, callback)
    }

    /// Unregisters a single listener by its [`ListenerId`]. Returns `true` if found.
    ///
    /// Waits for any in-flight invocation of that listener on other threads to complete before
    /// returning, while skipping the wait on re-entrant calls from inside a callback.
    pub fn unregister(&self, id: ListenerId) -> bool {
        self.backend.unregister(id)
    }

    /// Unregisters all listeners registered by `plugin_id`. Returns the number removed.
    ///
    /// Waits for any in-flight listeners from `plugin_id` on other threads to complete before
    /// returning, while skipping the wait on re-entrant calls from inside a callback.
    pub fn unregister_plugin(&self, plugin_id: &str) -> usize {
        self.backend.unregister_plugin(plugin_id)
    }

    /// Removes all registered listeners and drains in-flight callbacks on other threads.
    pub fn clear(&self) {
        self.backend.clear();
    }

    /// Dispatches `event` synchronously to all listeners registered for `E` in priority order.
    ///
    /// Snapshots the matching callbacks before releasing the lock so listeners may safely
    /// register, unregister, or fire nested events without deadlocking.
    pub fn fire<E: Event>(&self, event: &mut E) {
        let key = EventTypeKey::of::<E>();
        let ptr: *mut () = (event as *mut E).cast::<()>();
        // SAFETY: `ptr` points to a valid, exclusively borrowed `E` matching `(type_name::<E>(), key)`
        // for the full duration of `self.backend.fire(...)`.
        unsafe {
            self.backend.fire(type_name::<E>(), key, ptr);
        }
    }

    /// Returns the number of registered listeners for event type `E`.
    pub fn listener_count<E: Event>(&self) -> usize {
        let key = EventTypeKey::of::<E>();
        self.backend.listener_count(type_name::<E>(), key)
    }

    /// Returns the total number of registered listeners across all event types.
    pub fn total_listeners(&self) -> usize {
        self.backend.total_listeners()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_drop_consume_and_shoot_bow_events_are_cancellable_and_dispatched() {
        let bus = EventBus::new();
        let player = Uuid::new_v4();

        bus.register::<PlayerDropItemEvent, _>("bedwars", EventPriority::Normal, |ev| {
            // Prevent dropping wooden sword (268) from hotbar slot 36.
            if ev.slot == 36 && ev.item.item_id == 268 {
                ev.set_cancelled(true);
            }
        });
        bus.register::<PlayerItemConsumeEvent, _>("bedwars", EventPriority::Normal, |ev| {
            // Cancel drinking milk bucket (335) when in slot 37.
            if ev.slot == 37 && ev.item.item_id == 335 {
                ev.set_cancelled(true);
            }
        });
        bus.register::<PlayerShootBowEvent, _>("bedwars", EventPriority::Low, |ev| {
            if ev.force < 0.2 {
                ev.set_cancelled(true);
            }
        });

        let mut drop_sword = PlayerDropItemEvent {
            uuid: player,
            slot: 36,
            item: ItemStack::new(268, 1, 0),
            cancelled: false,
        };
        assert!(!drop_sword.is_cancelled());
        bus.fire(&mut drop_sword);
        assert!(drop_sword.is_cancelled());

        let mut drop_wool = PlayerDropItemEvent {
            uuid: player,
            slot: 38,
            item: ItemStack::new(35, 16, 14),
            cancelled: false,
        };
        bus.fire(&mut drop_wool);
        assert!(!drop_wool.is_cancelled());

        let mut consume_milk = PlayerItemConsumeEvent {
            uuid: player,
            slot: 37,
            item: ItemStack::new(335, 1, 0),
            cancelled: false,
        };
        bus.fire(&mut consume_milk);
        assert!(consume_milk.is_cancelled());

        let mut consume_gapple = PlayerItemConsumeEvent {
            uuid: player,
            slot: 39,
            item: ItemStack::new(322, 1, 0),
            cancelled: false,
        };
        bus.fire(&mut consume_gapple);
        assert!(!consume_gapple.is_cancelled());

        let mut weak_shot = PlayerShootBowEvent {
            uuid: player,
            bow: ItemStack::new(261, 1, 0),
            force: 0.1,
            cancelled: false,
        };
        bus.fire(&mut weak_shot);
        assert!(weak_shot.is_cancelled());

        let mut full_shot = PlayerShootBowEvent {
            uuid: player,
            bow: ItemStack::new(261, 1, 0),
            force: 1.0,
            cancelled: false,
        };
        bus.fire(&mut full_shot);
        assert!(!full_shot.is_cancelled());
        assert_eq!(full_shot.bow.item_id, 261);
        assert!((full_shot.force - 1.0).abs() < f32::EPSILON);
    }
}
