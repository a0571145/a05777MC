//! Extensible a05777MC Plugin SDK: lifecycle, prioritized event bus, commands, permissions,
//! tick scheduler, cross-`cdylib` service registry, BungeeCord messaging API, and static/dynamic
//! `cdylib` plugin loading.

pub mod auth_api;
pub mod bungee_api;
pub mod command;
pub mod duels_api;
pub mod event;
pub mod loader;
pub mod lobby_api;
pub mod moderation_api;
pub mod permission;
pub mod plugin;
pub mod replay_api;
pub mod scheduler;
pub mod server_api;
pub mod services;
pub mod skywars_api;
pub mod social_api;

pub use auth_api::{AuthApi, AUTH_API_SCHEMA_ID};
pub use bungee_api::{
    parse_bungee_response, read_utf, write_utf, BungeeApi, BungeeResponse, BUNGEECORD_CHANNEL,
};
pub use command::{
    CommandContext, CommandDispatchResult, CommandHandler, CommandRegistry, CommandSender,
    CommandSpec,
};
pub use duels_api::{DuelsApi, DUELS_API_SCHEMA_ID};
pub use event::{
    AnticheatPunishEvent, AnticheatViolationEvent, BlockBreakEvent, BlockPlaceEvent, Cancellable,
    DamageCause, EntityDismountEvent, Event, EventBus, EventPriority, InventoryClickEvent,
    InventoryCloseEvent, ListenerId, PlayerAuthSuccessEvent, PlayerChatEvent,
    PlayerCommandPreprocessEvent, PlayerDamageEvent, PlayerDeathEvent, PlayerDropItemEvent,
    PlayerInteractEntityEvent, PlayerInteractEvent, PlayerItemConsumeEvent, PlayerJoinEvent,
    PlayerMoveEvent, PlayerPickupItemEvent, PlayerPreLoginEvent, PlayerQuitEvent,
    PlayerRespawnEvent, PlayerShootBowEvent, PlayerWorldChangeEvent, PluginMessageEvent,
    ServerPingEvent, ServerTickEvent,
};
pub use loader::{
    resolve_dependencies, resolve_dependencies_with_order, PluginAbiSlice, PluginManager,
    PLUGIN_ABI_FINGERPRINT_SYMBOL, PLUGIN_API_VERSION_SYMBOL, PLUGIN_CREATE_SYMBOL,
    PLUGIN_DESTROY_SYMBOL,
};
pub use lobby_api::{LobbyApi, LobbyKind, LOBBY_API_SCHEMA_ID};
pub use moderation_api::{BanSnapshot, ModerationApi, MuteSnapshot, MODERATION_API_SCHEMA_ID};
pub use permission::{DefaultPermissionManager, PermissionProvider};
pub use plugin::{
    Plugin, PluginContext, PluginMetadata, PLUGIN_ABI_FINGERPRINT, PLUGIN_ABI_FINGERPRINT_HASH,
    PLUGIN_API_VERSION,
};
pub use replay_api::{ReplayApi, ReplayMatchKind, ReplayParticipantSeed, REPLAY_API_SCHEMA_ID};
pub use scheduler::{TaskId, TaskScheduler};
pub use server_api::{testing, PlayerSnapshot, ServerHandle};
pub use services::{CrossDsoService, ServiceRegistry};
pub use skywars_api::{SkywarsApi, SKYWARS_API_SCHEMA_ID};
pub use social_api::{PartySnapshot, SocialApi, SOCIAL_API_SCHEMA_ID};
pub use uuid::Uuid;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

/// Per-DSO mutable static sentinel whose memory address uniquely identifies the
/// binary or dynamically loaded shared library (`cdylib`) linking this copy of `a05777mc-plugin`.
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
pub(crate) fn with_held_counters(f: impl FnOnce(&mut Vec<(*const AtomicUsize, usize)>)) {
    let _ = HELD_IN_FLIGHT_COUNTERS.try_with(|cell| {
        let mut list = cell.borrow_mut();
        f(&mut list);
    });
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
    HELD_IN_FLIGHT_COUNTERS
        .try_with(|cell| {
            cell.borrow()
                .iter()
                .find(|(p, _)| *p == ptr)
                .map_or(0, |(_, count)| *count)
        })
        .unwrap_or(0)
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

/// Drops a caught panic payload inside a nested `catch_unwind` so a custom payload whose
/// `Drop` implementation panics (e.g., `std::panic::panic_any(DropBomb)`) cannot unwind across
/// an FFI or `cdylib` DSO boundary. Any secondary panic payload is intentionally leaked.
#[doc(hidden)]
pub fn drop_panic_payload_safely(payload: Box<dyn std::any::Any + Send>) {
    if let Err(second) =
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || drop(payload)))
    {
        std::mem::forget(second);
    }
}

/// Formats a caught `catch_unwind` panic payload into a readable string for logs and errors,
/// dropping the payload safely so panicking payload destructors cannot escape.
pub(crate) fn panic_payload_to_string(payload: Box<dyn std::any::Any + Send>) -> String {
    let msg = if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    };
    drop_panic_payload_safely(payload);
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SecondaryDropBomb;
    impl Drop for SecondaryDropBomb {
        fn drop(&mut self) {
            panic!("secondary drop bomb must never be dropped");
        }
    }

    struct DropBomb;
    impl Drop for DropBomb {
        fn drop(&mut self) {
            std::panic::panic_any(SecondaryDropBomb);
        }
    }

    #[test]
    fn panic_payload_helpers_contain_drop_bomb_and_format_strings() {
        assert_eq!(panic_payload_to_string(Box::new("static msg")), "static msg");
        assert_eq!(
            panic_payload_to_string(Box::new(String::from("owned msg"))),
            "owned msg"
        );

        let err1 = std::panic::catch_unwind::<_, ()>(|| std::panic::panic_any(DropBomb)).unwrap_err();
        drop_panic_payload_safely(err1);

        let err2 = std::panic::catch_unwind::<_, ()>(|| std::panic::panic_any(DropBomb)).unwrap_err();
        assert_eq!(panic_payload_to_string(err2), "non-string panic payload");
    }

    #[test]
    fn held_counters_are_safe_during_thread_exit_tls_destruction() {
        struct ExitGuard;
        impl Drop for ExitGuard {
            fn drop(&mut self) {
                let counter = AtomicUsize::new(0);
                track_held_counter(&counter);
                assert!(current_thread_held_count(&counter) <= 1);
                untrack_held_counter(&counter);
                assert_eq!(current_thread_held_count(&counter), 0);
            }
        }

        thread_local! {
            static EXIT_GUARD: ExitGuard = const { ExitGuard };
        }

        let handle = std::thread::spawn(|| {
            // Initialize EXIT_GUARD before HELD_IN_FLIGHT_COUNTERS so LIFO TLS destruction
            // tears down HELD_IN_FLIGHT_COUNTERS before ExitGuard::drop runs.
            EXIT_GUARD.with(|_| {});
            let counter = AtomicUsize::new(0);
            track_held_counter(&counter);
            assert_eq!(current_thread_held_count(&counter), 1);
            untrack_held_counter(&counter);
            assert_eq!(current_thread_held_count(&counter), 0);
        });
        handle
            .join()
            .expect("thread exit must not panic on TLS access");
    }

    #[test]
    fn all_cross_dso_service_api_schema_ids_are_unique_and_non_zero() {
        use std::collections::HashSet;
        use std::sync::Arc;

        let ids: [u128; 14] = [
            <dyn AuthApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn AuthApi> as CrossDsoService>::SCHEMA_ID,
            <dyn LobbyApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn LobbyApi> as CrossDsoService>::SCHEMA_ID,
            <dyn SocialApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn SocialApi> as CrossDsoService>::SCHEMA_ID,
            <dyn ModerationApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn ModerationApi> as CrossDsoService>::SCHEMA_ID,
            <dyn ReplayApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn ReplayApi> as CrossDsoService>::SCHEMA_ID,
            <dyn DuelsApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn DuelsApi> as CrossDsoService>::SCHEMA_ID,
            <dyn SkywarsApi as CrossDsoService>::SCHEMA_ID,
            <Arc<dyn SkywarsApi> as CrossDsoService>::SCHEMA_ID,
        ];
        let mut seen = HashSet::new();
        for id in ids {
            assert_ne!(id, 0, "CrossDsoService schema ID must be non-zero");
            assert!(
                seen.insert(id),
                "duplicate CrossDsoService schema ID detected: {id:#034x}"
            );
        }
    }
}
