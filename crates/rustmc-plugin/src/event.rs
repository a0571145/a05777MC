//! Event system: priorities, cancellable events, built-in server/player/block events,
//! and a thread-safe [`EventBus`] compatible across static and dynamic (`cdylib`) plugins.

use parking_lot::RwLock;
use rustmc_types::{
    BlockPos, BlockState, ChatComponent, Direction, EntityId, GameProfile, ItemStack, Location,
    Slot,
};
use serde::{Deserialize, Serialize};
use std::any::{type_name, Any, TypeId};
use std::collections::HashMap;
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
    plugin_id: Arc<str>,
    key: EventTypeKey,
    priority: EventPriority,
    seq: u64,
    in_flight: Arc<AtomicUsize>,
    plugin_in_flight: Arc<AtomicUsize>,
    callback: Arc<ErasedCallback>,
}

struct PreparedListenerMeta {
    key: EventTypeKey,
    cross_dso_ambiguous: bool,
    in_flight: Arc<AtomicUsize>,
    plugin_in_flight: Arc<AtomicUsize>,
}

struct PreparedBucket {
    listeners: Box<[PreparedListenerMeta]>,
    plugin_counters: Box<[(Arc<AtomicUsize>, usize)]>,
    uniform_key: Option<(usize, TypeId)>,
}

#[derive(Clone)]
struct PreparedSnapshot {
    bucket: Arc<PreparedBucket>,
    callbacks: Arc<[Arc<ErasedCallback>]>,
}

impl PreparedSnapshot {
    fn from_entries(entries: &[ListenerEntry], all_entries_for_ambiguity: &[ListenerEntry]) -> Self {
        let mut listeners = Vec::with_capacity(entries.len());
        let mut callbacks = Vec::with_capacity(entries.len());
        let mut plugin_counters: Vec<(Arc<AtomicUsize>, usize)> = Vec::new();

        let first_key = entries.first().map(|e| (e.key.dso_id, e.key.type_id));
        let mut all_same_key = first_key.is_some();

        for entry in entries {
            if Some((entry.key.dso_id, entry.key.type_id)) != first_key {
                all_same_key = false;
            }
            let ambiguous = listener_bucket_has_same_dso_ambiguity(
                all_entries_for_ambiguity,
                entry.key.size,
                entry.key.align,
            );
            listeners.push(PreparedListenerMeta {
                key: entry.key,
                cross_dso_ambiguous: ambiguous,
                in_flight: Arc::clone(&entry.in_flight),
                plugin_in_flight: Arc::clone(&entry.plugin_in_flight),
            });
            callbacks.push(Arc::clone(&entry.callback));

            if let Some((_, count)) = plugin_counters
                .iter_mut()
                .find(|(pc, _)| Arc::ptr_eq(pc, &entry.plugin_in_flight))
            {
                *count += 1;
            } else {
                plugin_counters.push((Arc::clone(&entry.plugin_in_flight), 1));
            }
        }

        Self {
            bucket: Arc::new(PreparedBucket {
                listeners: listeners.into_boxed_slice(),
                plugin_counters: plugin_counters.into_boxed_slice(),
                uniform_key: if all_same_key { first_key } else { None },
            }),
            callbacks: Arc::from(callbacks),
        }
    }
}

#[derive(Default)]
struct EventBusState {
    listeners: HashMap<String, Vec<ListenerEntry>>,
    buckets_by_name: HashMap<String, PreparedSnapshot>,
    /// Fast-path `TypeId` lookup for host-DSO events when no external `cdylib` listener
    /// is registered for that event name (zero `type_name` SipHash on the hot path).
    fast_by_type_id: HashMap<TypeId, PreparedSnapshot>,
    event_fast_type_ids: HashMap<String, Vec<TypeId>>,
    cross_dso_listener_count: usize,
    plugin_in_flight: HashMap<Arc<str>, Arc<AtomicUsize>>,
}

impl EventBusState {
    fn rebuild_bucket(&mut self, event_name: &str, host_dso_id: usize) {
        if let Some(old_tids) = self.event_fast_type_ids.remove(event_name) {
            for tid in old_tids {
                self.fast_by_type_id.remove(&tid);
            }
        }

        let Some(entries) = self.listeners.get(event_name) else {
            self.buckets_by_name.remove(event_name);
            return;
        };
        if entries.is_empty() {
            self.buckets_by_name.remove(event_name);
            return;
        }

        let full_snapshot = PreparedSnapshot::from_entries(entries, entries);
        let has_cross_dso = entries.iter().any(|e| e.key.dso_id != host_dso_id);

        if !has_cross_dso {
            if let Some((_, tid)) = full_snapshot.bucket.uniform_key {
                self.fast_by_type_id.insert(tid, full_snapshot.clone());
                self.event_fast_type_ids
                    .insert(event_name.to_owned(), vec![tid]);
            } else {
                // Multiple distinct local types in the host DSO share this `type_name`:
                // build one isolated fast-path `PreparedSnapshot` per `TypeId`.
                let mut distinct_tids: Vec<TypeId> = Vec::new();
                for entry in entries {
                    if !distinct_tids.contains(&entry.key.type_id) {
                        distinct_tids.push(entry.key.type_id);
                    }
                }
                for &tid in &distinct_tids {
                    let mut filtered_meta = Vec::new();
                    let mut filtered_cbs = Vec::new();
                    let mut plugin_counters: Vec<(Arc<AtomicUsize>, usize)> = Vec::new();
                    for entry in entries {
                        if entry.key.type_id == tid {
                            filtered_meta.push(PreparedListenerMeta {
                                key: entry.key,
                                cross_dso_ambiguous: true,
                                in_flight: Arc::clone(&entry.in_flight),
                                plugin_in_flight: Arc::clone(&entry.plugin_in_flight),
                            });
                            filtered_cbs.push(Arc::clone(&entry.callback));
                            if let Some((_, count)) = plugin_counters
                                .iter_mut()
                                .find(|(pc, _)| Arc::ptr_eq(pc, &entry.plugin_in_flight))
                            {
                                *count += 1;
                            } else {
                                plugin_counters.push((Arc::clone(&entry.plugin_in_flight), 1));
                            }
                        }
                    }
                    let snap = PreparedSnapshot {
                        bucket: Arc::new(PreparedBucket {
                            listeners: filtered_meta.into_boxed_slice(),
                            plugin_counters: plugin_counters.into_boxed_slice(),
                            uniform_key: Some((host_dso_id, tid)),
                        }),
                        callbacks: Arc::from(filtered_cbs),
                    };
                    self.fast_by_type_id.insert(tid, snap);
                }
                self.event_fast_type_ids
                    .insert(event_name.to_owned(), distinct_tids);
            }
        }

        self.buckets_by_name
            .insert(event_name.to_owned(), full_snapshot);
    }
}

struct HostEventBusBackend {
    host_dso_id: usize,
    next_id: AtomicU64,
    next_seq: AtomicU64,
    state: RwLock<EventBusState>,
    total_in_flight: AtomicUsize,
    drain: crate::DrainGate,
}

impl HostEventBusBackend {
    fn new() -> Self {
        Self {
            host_dso_id: crate::current_dso_id(),
            next_id: AtomicU64::new(0),
            next_seq: AtomicU64::new(0),
            state: RwLock::new(EventBusState::default()),
            total_in_flight: AtomicUsize::new(0),
            drain: crate::DrainGate::new(),
        }
    }
}

struct PreparedBucketGuard<'a> {
    backend: &'a HostEventBusBackend,
    bucket: Arc<PreparedBucket>,
    callbacks: Option<Arc<[Arc<ErasedCallback>]>>,
    filter_key: Option<EventTypeKey>,
    matched_count: usize,
    tls_tracked: bool,
}

impl Drop for PreparedBucketGuard<'_> {
    fn drop(&mut self) {
        // Drop callback handles BEFORE decrementing in-flight counters so any plugin
        // destructor completes before `unregister` / `unregister_plugin` / `clear` returns.
        // (`ErasedCallback::drop` catches panics inside its registering DSO.)
        drop(self.callbacks.take());

        match self.filter_key {
            None => {
                for l in &self.bucket.listeners {
                    l.in_flight.fetch_sub(1, Ordering::AcqRel);
                }
                for (pc, count) in &self.bucket.plugin_counters {
                    pc.fetch_sub(*count, Ordering::AcqRel);
                }
                self.backend
                    .total_in_flight
                    .fetch_sub(self.matched_count, Ordering::AcqRel);
                if self.tls_tracked {
                    crate::with_held_counters(|list| {
                        for l in &self.bucket.listeners {
                            crate::untrack_held_counter_in(list, &l.in_flight, 1);
                        }
                        for (pc, count) in &self.bucket.plugin_counters {
                            crate::untrack_held_counter_in(list, pc, *count);
                        }
                        crate::untrack_held_counter_in(
                            list,
                            &self.backend.total_in_flight,
                            self.matched_count,
                        );
                    });
                }
            }
            Some(key) => {
                for l in &self.bucket.listeners {
                    if l.key.matches(&key, l.cross_dso_ambiguous) {
                        l.in_flight.fetch_sub(1, Ordering::AcqRel);
                        l.plugin_in_flight.fetch_sub(1, Ordering::AcqRel);
                    }
                }
                self.backend
                    .total_in_flight
                    .fetch_sub(self.matched_count, Ordering::AcqRel);
                if self.tls_tracked {
                    crate::with_held_counters(|list| {
                        for l in &self.bucket.listeners {
                            if l.key.matches(&key, l.cross_dso_ambiguous) {
                                crate::untrack_held_counter_in(list, &l.in_flight, 1);
                                crate::untrack_held_counter_in(list, &l.plugin_in_flight, 1);
                            }
                        }
                        crate::untrack_held_counter_in(
                            list,
                            &self.backend.total_in_flight,
                            self.matched_count,
                        );
                    });
                }
            }
        }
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
        let plugin_id_arc: Arc<str> = Arc::from(plugin_id);
        let event_name_owned = event_name.to_owned();
        let callback = Arc::new(callback);

        let mut state = self.state.write();
        let plugin_in_flight = if let Some(existing) = state.plugin_in_flight.get(plugin_id) {
            Arc::clone(existing)
        } else {
            let counter = Arc::new(AtomicUsize::new(0));
            state
                .plugin_in_flight
                .insert(Arc::clone(&plugin_id_arc), Arc::clone(&counter));
            counter
        };
        if key.dso_id != self.host_dso_id {
            state.cross_dso_listener_count += 1;
        }
        let entries = state.listeners.entry(event_name_owned).or_default();
        entries.push(ListenerEntry {
            id,
            plugin_id: plugin_id_arc,
            key,
            priority,
            seq,
            in_flight: Arc::new(AtomicUsize::new(0)),
            plugin_in_flight,
            callback,
        });
        entries.sort_by_key(|entry| (entry.priority, entry.seq));
        state.rebuild_bucket(event_name, self.host_dso_id);
        id
    }

    fn unregister(&self, id: ListenerId) -> bool {
        let removed: Option<ListenerEntry> = {
            let mut state = self.state.write();
            let mut found = None;
            let mut modified_event: Option<(String, bool)> = None;
            for (event_name, entries) in &mut state.listeners {
                if let Some(pos) = entries.iter().position(|entry| entry.id == id) {
                    let entry = entries.remove(pos);
                    modified_event = Some((event_name.clone(), entries.is_empty()));
                    found = Some(entry);
                    break;
                }
            }
            if let Some(ref entry) = found {
                if entry.key.dso_id != self.host_dso_id {
                    state.cross_dso_listener_count =
                        state.cross_dso_listener_count.saturating_sub(1);
                }
            }
            if let Some((event_name, became_empty)) = modified_event {
                if became_empty {
                    state.listeners.remove(&event_name);
                }
                state.rebuild_bucket(&event_name, self.host_dso_id);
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
            let mut modified_events = Vec::new();
            for (event_name, entries) in &mut state.listeners {
                let mut i = 0;
                let mut changed = false;
                while i < entries.len() {
                    if entries[i].plugin_id.as_ref() == plugin_id {
                        extracted.push(entries.remove(i));
                        changed = true;
                    } else {
                        i += 1;
                    }
                }
                if changed {
                    modified_events.push((event_name.clone(), entries.is_empty()));
                }
            }
            for entry in &extracted {
                if entry.key.dso_id != self.host_dso_id {
                    state.cross_dso_listener_count =
                        state.cross_dso_listener_count.saturating_sub(1);
                }
            }
            for (event_name, became_empty) in modified_events {
                if became_empty {
                    state.listeners.remove(&event_name);
                }
                state.rebuild_bucket(&event_name, self.host_dso_id);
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
            state.buckets_by_name.clear();
            state.fast_by_type_id.clear();
            state.event_fast_type_ids.clear();
            state.cross_dso_listener_count = 0;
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
        let (snapshot, is_uniform_match, matched_count) = {
            let state = self.state.read();
            let snapshot_ref = if key.dso_id == self.host_dso_id {
                if let Some(fast) = state.fast_by_type_id.get(&key.type_id) {
                    fast
                } else if state.cross_dso_listener_count == 0 {
                    return;
                } else if let Some(slow) = state.buckets_by_name.get(event_name) {
                    slow
                } else {
                    return;
                }
            } else if let Some(slow) = state.buckets_by_name.get(event_name) {
                slow
            } else {
                return;
            };

            let bucket = &snapshot_ref.bucket;
            if bucket.listeners.is_empty() {
                return;
            }

            let is_uniform = bucket.uniform_key == Some((key.dso_id, key.type_id));
            let matched = if is_uniform {
                let count = bucket.listeners.len();
                for l in &bucket.listeners {
                    l.in_flight.fetch_add(1, Ordering::AcqRel);
                }
                for (pc, c) in &bucket.plugin_counters {
                    pc.fetch_add(*c, Ordering::AcqRel);
                }
                self.total_in_flight.fetch_add(count, Ordering::AcqRel);
                count
            } else {
                let mut count = 0usize;
                for l in &bucket.listeners {
                    if l.key.matches(&key, l.cross_dso_ambiguous) {
                        l.in_flight.fetch_add(1, Ordering::AcqRel);
                        l.plugin_in_flight.fetch_add(1, Ordering::AcqRel);
                        count += 1;
                    }
                }
                if count == 0 {
                    return;
                }
                self.total_in_flight.fetch_add(count, Ordering::AcqRel);
                count
            };

            (snapshot_ref.clone(), is_uniform, matched)
        };

        let mut guard = PreparedBucketGuard {
            backend: self,
            bucket: snapshot.bucket,
            callbacks: Some(snapshot.callbacks),
            filter_key: if is_uniform_match { None } else { Some(key) },
            matched_count,
            tls_tracked: false,
        };

        crate::with_held_counters(|list| {
            if is_uniform_match {
                for l in &guard.bucket.listeners {
                    crate::track_held_counter_in(list, &l.in_flight, 1);
                }
                for (pc, c) in &guard.bucket.plugin_counters {
                    crate::track_held_counter_in(list, pc, *c);
                }
            } else {
                for l in &guard.bucket.listeners {
                    if l.key.matches(&key, l.cross_dso_ambiguous) {
                        crate::track_held_counter_in(list, &l.in_flight, 1);
                        crate::track_held_counter_in(list, &l.plugin_in_flight, 1);
                    }
                }
            }
            crate::track_held_counter_in(list, &self.total_in_flight, matched_count);
        });
        guard.tls_tracked = true;

        let callbacks = guard
            .callbacks
            .as_ref()
            .expect("callbacks alive during dispatch");
        if is_uniform_match {
            for cb in callbacks.iter() {
                // SAFETY: `uniform_key == Some((key.dso_id, key.type_id))` verified exact same-DSO
                // `TypeId` equality and caller guarantees `event_ptr` points to a valid `&mut E`.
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
        } else {
            for (meta, cb) in guard.bucket.listeners.iter().zip(callbacks.iter()) {
                if meta.key.matches(&key, meta.cross_dso_ambiguous) {
                    // SAFETY: `meta.key.matches(&key, meta.cross_dso_ambiguous)` verified type
                    // compatibility and caller guarantees `event_ptr` points to a valid `&mut E`.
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
        }
    }

    fn listener_count(&self, event_name: &str, key: EventTypeKey) -> usize {
        let state = self.state.read();
        if key.dso_id == self.host_dso_id {
            if let Some(fast) = state.fast_by_type_id.get(&key.type_id) {
                return fast.bucket.listeners.len();
            }
            if state.cross_dso_listener_count == 0 {
                return 0;
            }
        }
        state.buckets_by_name.get(event_name).map_or(0, |snap| {
            if snap.bucket.uniform_key == Some((key.dso_id, key.type_id)) {
                snap.bucket.listeners.len()
            } else {
                snap.bucket
                    .listeners
                    .iter()
                    .filter(|l| l.key.matches(&key, l.cross_dso_ambiguous))
                    .count()
            }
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
