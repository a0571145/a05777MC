//! Extensible RustMC Plugin SDK: lifecycle, prioritized event bus, commands, permissions,
//! tick scheduler, cross-`cdylib` service registry, BungeeCord messaging API, and static/dynamic
//! `cdylib` plugin loading.

pub mod bungee_api;
pub mod command;
pub mod event;
pub mod loader;
pub mod permission;
pub mod plugin;
pub mod scheduler;
pub mod server_api;
pub mod services;

pub use bungee_api::{
    parse_bungee_response, read_utf, write_utf, BungeeApi, BungeeResponse, BUNGEECORD_CHANNEL,
};
pub use command::{
    CommandContext, CommandDispatchResult, CommandHandler, CommandRegistry, CommandSender,
    CommandSpec,
};
pub use event::{
    AnticheatPunishEvent, AnticheatViolationEvent, BlockBreakEvent, BlockPlaceEvent, Cancellable,
    DamageCause, EntityDismountEvent, Event, EventBus, EventPriority, InventoryClickEvent,
    InventoryCloseEvent, ListenerId, PlayerChatEvent, PlayerCommandPreprocessEvent,
    PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent, PlayerInteractEntityEvent,
    PlayerInteractEvent, PlayerItemConsumeEvent, PlayerJoinEvent, PlayerMoveEvent,
    PlayerPickupItemEvent, PlayerPreLoginEvent, PlayerQuitEvent, PlayerRespawnEvent,
    PlayerShootBowEvent, PlayerWorldChangeEvent, PluginMessageEvent, ServerPingEvent,
    ServerTickEvent,
};
pub use loader::{
    resolve_dependencies, resolve_dependencies_with_order, PluginAbiSlice, PluginManager,
    PLUGIN_ABI_FINGERPRINT_SYMBOL, PLUGIN_API_VERSION_SYMBOL, PLUGIN_CREATE_SYMBOL,
    PLUGIN_DESTROY_SYMBOL,
};
pub use permission::{DefaultPermissionManager, PermissionProvider};
pub use plugin::{
    Plugin, PluginContext, PluginMetadata, PLUGIN_ABI_FINGERPRINT, PLUGIN_API_VERSION,
};
pub use scheduler::{TaskId, TaskScheduler};
pub use server_api::{testing, PlayerSnapshot, ServerHandle};
pub use services::ServiceRegistry;
pub use uuid::Uuid;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// Per-DSO mutable static sentinel whose memory address uniquely identifies the
/// binary or dynamically loaded shared library (`cdylib`) linking this copy of `rustmc-plugin`.
static DSO_SENTINEL: AtomicU8 = AtomicU8::new(0);

/// Returns a process-unique address identifying the calling binary / `cdylib` DSO.
#[inline(never)]
pub(crate) fn current_dso_id() -> usize {
    std::ptr::addr_of!(DSO_SENTINEL) as usize
}

thread_local! {
    /// Per-counter re-entrancy counts held by the current thread across in-flight plugin
    /// event listeners, command handlers, and scheduled tasks.
    ///
    /// Tracking per-counter counts lets [`DrainGate::wait_until_zero`] avoid self-deadlock
    /// on counters held by the *current* thread while still waiting for *other* threads
    /// executing callbacks on the target counter.
    static HELD_IN_FLIGHT_COUNTERS: RefCell<Vec<(*const AtomicUsize, usize)>> =
        const { RefCell::new(Vec::new()) };
}

#[inline]
pub(crate) fn track_held_counter_in(
    list: &mut Vec<(*const AtomicUsize, usize)>,
    counter: &AtomicUsize,
    delta: usize,
) {
    if delta == 0 {
        return;
    }
    let ptr = std::ptr::from_ref(counter);
    if let Some((_, count)) = list.iter_mut().find(|(p, _)| *p == ptr) {
        *count += delta;
    } else {
        list.push((ptr, delta));
    }
}

#[inline]
pub(crate) fn untrack_held_counter_in(
    list: &mut Vec<(*const AtomicUsize, usize)>,
    counter: &AtomicUsize,
    delta: usize,
) {
    if delta == 0 {
        return;
    }
    let ptr = std::ptr::from_ref(counter);
    if let Some(pos) = list.iter().position(|(p, _)| *p == ptr) {
        if list[pos].1 > delta {
            list[pos].1 -= delta;
        } else {
            list.swap_remove(pos);
        }
    }
}

#[inline]
pub(crate) fn with_held_counters<R>(f: impl FnOnce(&mut Vec<(*const AtomicUsize, usize)>) -> R) -> R {
    HELD_IN_FLIGHT_COUNTERS.with(|cell| {
        let mut list = cell.borrow_mut();
        f(&mut list)
    })
}

#[inline]
pub(crate) fn track_held_counter(counter: &AtomicUsize) {
    with_held_counters(|list| track_held_counter_in(list, counter, 1));
}

#[inline]
pub(crate) fn untrack_held_counter(counter: &AtomicUsize) {
    with_held_counters(|list| untrack_held_counter_in(list, counter, 1));
}

#[inline]
pub(crate) fn current_thread_held_count(counter: &AtomicUsize) -> usize {
    let ptr = std::ptr::from_ref(counter);
    HELD_IN_FLIGHT_COUNTERS.with(|cell| {
        cell.borrow()
            .iter()
            .find(|(p, _)| *p == ptr)
            .map_or(0, |(_, count)| *count)
    })
}

/// Race-free atomic + condvar drain gate shared by host registry backends.
///
/// The hot path (callback completion) performs a `SeqCst` fence followed by a relaxed load
/// of `waiters` when no thread is waiting to drain, avoiding mutex contention while preserving
/// exact Dekker ordering with [`Self::wait_until_zero`].
pub(crate) struct DrainGate {
    waiters: AtomicUsize,
    mutex: parking_lot::Mutex<()>,
    condvar: parking_lot::Condvar,
}

impl Default for DrainGate {
    fn default() -> Self {
        Self::new()
    }
}

impl DrainGate {
    pub(crate) fn new() -> Self {
        Self {
            waiters: AtomicUsize::new(0),
            mutex: parking_lot::Mutex::new(()),
            condvar: parking_lot::Condvar::new(),
        }
    }

    #[inline]
    pub(crate) fn notify_if_waiters(&self) {
        std::sync::atomic::fence(Ordering::SeqCst);
        if self.waiters.load(Ordering::Relaxed) > 0 {
            let _guard = self.mutex.lock();
            self.condvar.notify_all();
        }
    }

    /// Blocks until all in-flight holders of `counter` on *other* threads finish, subtracting
    /// the count held re-entrantly by the current thread to avoid self-deadlock.
    pub(crate) fn wait_until_zero(&self, counter: &AtomicUsize) {
        let self_held = current_thread_held_count(counter);
        if counter.load(Ordering::SeqCst) <= self_held {
            return;
        }
        struct WaiterGuard<'a>(&'a AtomicUsize);
        impl Drop for WaiterGuard<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        self.waiters.fetch_add(1, Ordering::SeqCst);
        let _waiter_guard = WaiterGuard(&self.waiters);
        let mut guard = self.mutex.lock();
        while counter.load(Ordering::SeqCst) > self_held {
            self.condvar.wait(&mut guard);
        }
    }
}

/// Formats a caught `catch_unwind` panic payload into a readable string for logs and errors.
pub(crate) fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}
