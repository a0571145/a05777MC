//! Cross-`cdylib`-safe service registry for inter-plugin and plugin-to-API communication.

use parking_lot::RwLock;
use std::any::{type_name, TypeId};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

thread_local! {
    /// Host-side stack of plugin IDs currently executing `on_load` / `on_enable`.
    /// Unscoped `ServiceRegistry::register` calls made during a plugin's lifecycle hook
    /// are automatically tagged with the active plugin ID so teardown or enable failure
    /// never leaves behind zombie services.
    static ACTIVE_LIFECYCLE_PLUGIN: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub(crate) struct LifecyclePluginScope;

impl LifecyclePluginScope {
    pub(crate) fn enter(plugin_id: &str) -> Self {
        ACTIVE_LIFECYCLE_PLUGIN.with(|stack| stack.borrow_mut().push(plugin_id.to_owned()));
        Self
    }
}

impl Drop for LifecyclePluginScope {
    fn drop(&mut self) {
        ACTIVE_LIFECYCLE_PLUGIN.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

fn current_lifecycle_plugin_id() -> Option<String> {
    ACTIVE_LIFECYCLE_PLUGIN.with(|stack| stack.borrow().last().cloned())
}

/// Layout and identity descriptor for a registered service type `T`.
///
/// Bucketing uses owned `type_name` strings so cross-`cdylib` lookups resolve cleanly, while
/// same-DSO comparisons additionally require exact [`TypeId`] equality to eliminate safe-Rust
/// type confusion between distinct local structs with identical names, sizes, and alignments.
#[derive(Copy, Clone, Debug)]
struct ServiceTypeKey {
    size: usize,
    align: usize,
    dso_id: usize,
    type_id: TypeId,
    abi_fingerprint: &'static str,
}

impl ServiceTypeKey {
    #[inline]
    fn of<T: 'static>() -> Self {
        Self {
            size: std::mem::size_of::<T>(),
            align: std::mem::align_of::<T>(),
            dso_id: crate::current_dso_id(),
            type_id: TypeId::of::<T>(),
            abi_fingerprint: crate::PLUGIN_ABI_FINGERPRINT,
        }
    }

    #[inline]
    fn exact_same_dso(&self, other: &Self) -> bool {
        self.dso_id == other.dso_id
            && self.type_id == other.type_id
            && self.size == other.size
            && self.align == other.align
    }

    #[inline]
    fn compatible_cross_dso(&self, other: &Self) -> bool {
        self.dso_id != other.dso_id
            && self.size == other.size
            && self.align == other.align
            && self.abi_fingerprint == other.abi_fingerprint
    }
}

fn bucket_has_same_dso_ambiguity(bucket: &[ServiceEntry], size: usize, align: usize) -> bool {
    let mut seen: Vec<(usize, TypeId)> = Vec::new();
    for entry in bucket {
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

fn find_service_entry_index(bucket: &[ServiceEntry], key: &ServiceTypeKey) -> Option<usize> {
    if let Some(idx) = bucket.iter().position(|e| e.key.exact_same_dso(key)) {
        return Some(idx);
    }
    if bucket_has_same_dso_ambiguity(bucket, key.size, key.align) {
        return None;
    }
    bucket.iter().position(|e| e.key.compatible_cross_dso(key))
}

/// Type-erased service box whose allocation and destruction run in the registering DSO's allocator
/// with panics contained inside the registering DSO so unwinding never crosses a `cdylib` boundary.
struct ErasedService {
    ptr: *mut (),
    drop_fn: unsafe fn(*mut ()),
}

// SAFETY: Constructed exclusively from `T: Send + Sync + 'static`, and access to `ptr` is
// kept alive by `Arc<ErasedService>` for the full duration of any borrow.
unsafe impl Send for ErasedService {}
// SAFETY: Same invariant as `Send`.
unsafe impl Sync for ErasedService {}

impl ErasedService {
    fn new<T: Send + Sync + 'static>(service: T) -> Self {
        unsafe fn drop_erased<T>(ptr: *mut ()) {
            // SAFETY: Caller guarantees `ptr` came from `Box::into_raw(Box::new(value: T))`.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(ptr.cast::<T>()));
            }));
        }

        let ptr = Box::into_raw(Box::new(service)).cast::<()>();
        Self {
            ptr,
            drop_fn: drop_erased::<T>,
        }
    }
}

impl Drop for ErasedService {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            let ptr = std::mem::replace(&mut self.ptr, std::ptr::null_mut());
            // SAFETY: `ptr` was allocated via `Box::into_raw(Box::new(value: T))`
            // and `drop_fn` is `drop_erased::<T>` (which catches panics inside its own DSO).
            unsafe { (self.drop_fn)(ptr) };
        }
    }
}

struct ServiceEntry {
    plugin_id: Option<String>,
    seq: u64,
    key: ServiceTypeKey,
    erased: Arc<ErasedService>,
}

/// Host-owned vtable backend for [`ServiceRegistry`] so every `parking_lot` lock and
/// container mutation executes inside the host binary's single `parking_lot_core` and allocator.
trait ServiceRegistryBackend: Send + Sync {
    fn insert(
        &self,
        plugin_id: Option<&str>,
        name: &str,
        key: ServiceTypeKey,
        erased: ErasedService,
    );

    fn with_service(
        &self,
        name: &str,
        key: ServiceTypeKey,
        visitor: &mut dyn FnMut(*const ()),
    ) -> bool;

    fn remove(&self, name: &str, key: ServiceTypeKey) -> bool;

    fn unregister_plugin(&self, plugin_id: &str) -> usize;

    fn remove_unscoped_since(&self, seq_mark: u64) -> usize;

    fn current_seq(&self) -> u64;

    fn clear(&self);

    fn contains(&self, name: &str, key: ServiceTypeKey) -> bool;

    fn len(&self) -> usize;

    fn is_empty(&self) -> bool;
}

struct HostServiceRegistryBackend {
    next_seq: AtomicU64,
    services: RwLock<HashMap<String, Vec<ServiceEntry>>>,
}

impl HostServiceRegistryBackend {
    fn new() -> Self {
        Self {
            next_seq: AtomicU64::new(0),
            services: RwLock::new(HashMap::new()),
        }
    }
}

impl ServiceRegistryBackend for HostServiceRegistryBackend {
    fn insert(
        &self,
        plugin_id: Option<&str>,
        name: &str,
        key: ServiceTypeKey,
        erased: ErasedService,
    ) {
        let effective_plugin_id = plugin_id
            .map(str::to_owned)
            .or_else(current_lifecycle_plugin_id);
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let entry = ServiceEntry {
            plugin_id: effective_plugin_id,
            seq,
            key,
            erased: Arc::new(erased),
        };
        let replaced = {
            let mut map = self.services.write();
            let bucket = map.entry(name.to_owned()).or_default();
            if let Some(idx) = find_service_entry_index(bucket, &key) {
                Some(std::mem::replace(&mut bucket[idx], entry))
            } else {
                bucket.push(entry);
                None
            }
        };
        drop(replaced);
    }

    fn with_service(
        &self,
        name: &str,
        key: ServiceTypeKey,
        visitor: &mut dyn FnMut(*const ()),
    ) -> bool {
        // Clone the `Arc<ErasedService>` and DROP the read guard BEFORE invoking `visitor`
        // so user `T::clone()` cannot deadlock on re-entrant `ServiceRegistry` mutation.
        let erased = {
            let guard = self.services.read();
            let Some(bucket) = guard.get(name) else {
                return false;
            };
            let Some(idx) = find_service_entry_index(bucket, &key) else {
                return false;
            };
            Arc::clone(&bucket[idx].erased)
        };
        visitor(erased.ptr as *const ());
        true
    }

    fn remove(&self, name: &str, key: ServiceTypeKey) -> bool {
        let mut removed_entries = Vec::new();
        {
            let mut map = self.services.write();
            if let Some(bucket) = map.get_mut(name) {
                if let Some(idx) = find_service_entry_index(bucket, &key) {
                    removed_entries.push(bucket.swap_remove(idx));
                }
                if bucket.is_empty() {
                    map.remove(name);
                }
            }
        }
        let was_removed = !removed_entries.is_empty();
        drop(removed_entries);
        was_removed
    }

    fn unregister_plugin(&self, plugin_id: &str) -> usize {
        let mut removed_entries = Vec::new();
        {
            let mut map = self.services.write();
            let mut empty_keys = Vec::new();
            for (name, bucket) in &mut *map {
                let mut i = 0;
                while i < bucket.len() {
                    if bucket[i].plugin_id.as_deref() == Some(plugin_id) {
                        removed_entries.push(bucket.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
                if bucket.is_empty() {
                    empty_keys.push(name.clone());
                }
            }
            for key in empty_keys {
                map.remove(&key);
            }
        }
        let count = removed_entries.len();
        drop(removed_entries);
        count
    }

    fn remove_unscoped_since(&self, seq_mark: u64) -> usize {
        let mut removed_entries = Vec::new();
        {
            let mut map = self.services.write();
            let mut empty_keys = Vec::new();
            for (name, bucket) in &mut *map {
                let mut i = 0;
                while i < bucket.len() {
                    if bucket[i].plugin_id.is_none() && bucket[i].seq > seq_mark {
                        removed_entries.push(bucket.swap_remove(i));
                    } else {
                        i += 1;
                    }
                }
                if bucket.is_empty() {
                    empty_keys.push(name.clone());
                }
            }
            for key in empty_keys {
                map.remove(&key);
            }
        }
        let count = removed_entries.len();
        drop(removed_entries);
        count
    }

    fn current_seq(&self) -> u64 {
        self.next_seq.load(Ordering::Relaxed)
    }

    fn clear(&self) {
        let drained = {
            let mut map = self.services.write();
            std::mem::take(&mut *map)
        };
        drop(drained);
    }

    fn contains(&self, name: &str, key: ServiceTypeKey) -> bool {
        self.services
            .read()
            .get(name)
            .is_some_and(|bucket| find_service_entry_index(bucket, &key).is_some())
    }

    fn len(&self) -> usize {
        self.services.read().values().map(Vec::len).sum()
    }

    fn is_empty(&self) -> bool {
        self.services.read().is_empty()
    }
}

/// Thread-safe, type-erased service registry keyed by owned `(type_name, size, align)` plus
/// same-DSO [`TypeId`] verification.
///
/// Internally delegates all locking and storage through a host-owned trait-object backend so
/// dynamically loaded `cdylib` plugins never touch a separate `parking_lot_core` lock table
/// or host container allocator.
pub struct ServiceRegistry {
    backend: Arc<dyn ServiceRegistryBackend>,
}

impl Default for ServiceRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ServiceRegistry {
    /// Creates an empty [`ServiceRegistry`] backed by the calling host's allocator and lock table.
    pub fn new() -> Self {
        Self {
            backend: Arc::new(HostServiceRegistryBackend::new()),
        }
    }

    /// Registers (or replaces) a service instance of type `T`.
    ///
    /// When called from inside a plugin's `on_load` or `on_enable` lifecycle hook, the entry is
    /// automatically associated with that plugin so teardown or enable failure cleans it up.
    pub fn register<T: Send + Sync + 'static>(&self, service: T) {
        self.insert_entry::<T>(None, service);
    }

    /// Registers (or replaces) a service instance of type `T` tagged with `plugin_id`
    /// for automatic cleanup when that plugin is unloaded.
    pub fn register_scoped<T: Send + Sync + 'static>(
        &self,
        plugin_id: impl Into<String>,
        service: T,
    ) {
        self.insert_entry::<T>(Some(plugin_id.into()), service);
    }

    fn insert_entry<T: Send + Sync + 'static>(&self, plugin_id: Option<String>, service: T) {
        let key = ServiceTypeKey::of::<T>();
        let erased = ErasedService::new(service);
        self.backend
            .insert(plugin_id.as_deref(), type_name::<T>(), key, erased);
    }

    /// Clones and returns the registered service of type `T`, if present.
    pub fn get<T: Clone + Send + Sync + 'static>(&self) -> Option<T> {
        let key = ServiceTypeKey::of::<T>();
        let mut result: Option<T> = None;
        let mut visitor = |ptr: *const ()| {
            // SAFETY: `with_service` holds `Arc<ErasedService>` alive across this call for an
            // entry matching `(type_name::<T>(), size_of::<T>(), align_of::<T>())` and exact
            // same-DSO `TypeId` (or matching ABI fingerprint without bucket ambiguity cross-DSO).
            // Catch panics inside the caller's DSO so `T::clone()` never unwinds into the host.
            let cloned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let value = unsafe { &*ptr.cast::<T>() };
                value.clone()
            }));
            if let Ok(v) = cloned {
                result = Some(v);
            }
        };
        self.backend.with_service(type_name::<T>(), key, &mut visitor);
        result
    }

    /// Removes the service of type `T`, returning `true` if one was registered.
    pub fn remove<T: 'static>(&self) -> bool {
        let key = ServiceTypeKey::of::<T>();
        self.backend.remove(type_name::<T>(), key)
    }

    /// Removes all services registered via [`Self::register_scoped`] (or auto-tagged during
    /// plugin lifecycle hooks) by `plugin_id`.
    pub fn unregister_plugin(&self, plugin_id: &str) -> usize {
        self.backend.unregister_plugin(plugin_id)
    }

    pub(crate) fn current_seq(&self) -> u64 {
        self.backend.current_seq()
    }

    pub(crate) fn remove_unscoped_since(&self, seq_mark: u64) -> usize {
        self.backend.remove_unscoped_since(seq_mark)
    }

    /// Clears all registered services (used during shutdown before retiring plugins).
    pub fn clear(&self) {
        self.backend.clear();
    }

    /// Returns `true` if a service of type `T` is currently registered.
    pub fn contains<T: 'static>(&self) -> bool {
        let key = ServiceTypeKey::of::<T>();
        self.backend.contains(type_name::<T>(), key)
    }

    /// Returns the number of registered services.
    pub fn len(&self) -> usize {
        self.backend.len()
    }

    /// Returns `true` if no services are registered.
    pub fn is_empty(&self) -> bool {
        self.backend.is_empty()
    }
}
