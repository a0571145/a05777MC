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
        let _ = ACTIVE_LIFECYCLE_PLUGIN
            .try_with(|stack| stack.borrow_mut().push(plugin_id.to_owned()));
        Self
    }
}

impl Drop for LifecyclePluginScope {
    fn drop(&mut self) {
        let _ = ACTIVE_LIFECYCLE_PLUGIN.try_with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

fn current_lifecycle_plugin_id() -> Option<String> {
    ACTIVE_LIFECYCLE_PLUGIN
        .try_with(|stack| stack.borrow().last().cloned())
        .unwrap_or_default()
}

/// Opt-in marker trait for service types that may be exchanged safely across dynamically
/// loaded (`cdylib`) plugin DSO boundaries through [`ServiceRegistry`].
///
/// Trait objects (`dyn MyService`) may implement `CrossDsoService` directly (satisfying Rust's
/// orphan rules in downstream API crates); `Arc<T>` automatically inherits a domain-separated
/// [`CrossDsoService`] implementation for any `T: CrossDsoService + ?Sized`.
///
/// # Safety
/// Implementors guarantee that every DSO compiling `Self` with the same [`Self::SCHEMA_ID`]
/// and [`crate::PLUGIN_ABI_FINGERPRINT`] has an identical Rust memory layout, vtable (if `dyn`),
/// and semantics, and that [`Self::SCHEMA_ID`] is globally unique to this exact type definition.
///
/// Furthermore, both the host binary and all `cdylib` plugins sharing heap-owning values through
/// [`ServiceRegistry`] must use the shared process system allocator (`std::alloc::System` with a
/// dynamically linked CRT — never `crt-static` or incompatible per-DSO global allocators).
pub unsafe trait CrossDsoService: Send + Sync + 'static {
    /// Globally unique 128-bit schema identifier for this exact cross-DSO service type.
    const SCHEMA_ID: u128;
}

const fn mix_arc_schema_id(inner: u128) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let prefix = b"a05777mc::CrossDsoService::Arc::";
    let inner_bytes = inner.to_le_bytes();
    let mut hash = OFFSET_BASIS;
    let mut i = 0;
    while i < prefix.len() {
        hash ^= prefix[i] as u128;
        hash = hash.wrapping_mul(PRIME);
        i += 1;
    }
    let mut j = 0;
    while j < inner_bytes.len() {
        hash ^= inner_bytes[j] as u128;
        hash = hash.wrapping_mul(PRIME);
        j += 1;
    }
    hash
}

// SAFETY: `Arc<T>` has identical memory representation and fat-pointer vtable layout across any
// two DSOs compiled with the same `PLUGIN_ABI_FINGERPRINT` and shared `std::alloc::System`
// allocator whenever `T: CrossDsoService`. Domain-separated hashing guarantees `Arc<T>` has a
// distinct schema ID from `T` and `Arc<Arc<T>>`.
unsafe impl<T: CrossDsoService + ?Sized> CrossDsoService for Arc<T> {
    const SCHEMA_ID: u128 = mix_arc_schema_id(T::SCHEMA_ID);
}

/// Layout and identity descriptor for a registered service type `T`.
///
/// Bucketing uses owned `type_name` strings so cross-`cdylib` lookups resolve cleanly, while
/// same-DSO comparisons require exact `(dso_id, TypeId)` equality and cross-DSO comparisons
/// require an explicit [`CrossDsoService::SCHEMA_ID`], identical `(size, align)`, identical
/// [`crate::PLUGIN_ABI_FINGERPRINT_HASH`], and zero bucket schema ambiguity.
#[derive(Copy, Clone, Debug)]
struct ServiceTypeKey {
    size: usize,
    align: usize,
    dso_id: usize,
    type_id: TypeId,
    abi_fingerprint_hash: u128,
    cross_dso_schema_id: Option<u128>,
}

impl ServiceTypeKey {
    #[inline]
    fn of_cross_dso<T: CrossDsoService>() -> Self {
        Self {
            size: std::mem::size_of::<T>(),
            align: std::mem::align_of::<T>(),
            dso_id: crate::current_dso_id(),
            type_id: TypeId::of::<T>(),
            abi_fingerprint_hash: crate::PLUGIN_ABI_FINGERPRINT_HASH,
            cross_dso_schema_id: Some(T::SCHEMA_ID),
        }
    }

    #[inline]
    fn of_local<T: 'static>() -> Self {
        Self {
            size: std::mem::size_of::<T>(),
            align: std::mem::align_of::<T>(),
            dso_id: crate::current_dso_id(),
            type_id: TypeId::of::<T>(),
            abi_fingerprint_hash: crate::PLUGIN_ABI_FINGERPRINT_HASH,
            cross_dso_schema_id: None,
        }
    }

    #[inline]
    fn exact_same_dso(&self, other: &Self) -> bool {
        self.dso_id == other.dso_id
            && self.type_id == other.type_id
            && self.size == other.size
            && self.align == other.align
            && self.cross_dso_schema_id == other.cross_dso_schema_id
    }

    #[inline]
    fn compatible_cross_dso(&self, other: &Self) -> bool {
        self.cross_dso_schema_id.is_some()
            && self.cross_dso_schema_id == other.cross_dso_schema_id
            && self.dso_id != other.dso_id
            && self.size == other.size
            && self.align == other.align
            && self.abi_fingerprint_hash == other.abi_fingerprint_hash
    }
}

fn bucket_has_cross_dso_schema_ambiguity(bucket: &[ServiceEntry], key: &ServiceTypeKey) -> bool {
    let Some(schema_id) = key.cross_dso_schema_id else {
        return true;
    };
    let mut seen: Vec<(usize, TypeId)> = Vec::new();
    for entry in bucket {
        if entry.key.cross_dso_schema_id != Some(schema_id) {
            continue;
        }
        // Any entry claiming the same `cross_dso_schema_id` with conflicting layout is ambiguous.
        if entry.key.size != key.size || entry.key.align != key.align {
            return true;
        }
        // Two distinct Rust types within the same DSO claiming the same schema ID is ambiguous.
        if entry.key.dso_id == key.dso_id && entry.key.type_id != key.type_id {
            return true;
        }
        if seen
            .iter()
            .any(|(dso, tid)| *dso == entry.key.dso_id && *tid != entry.key.type_id)
        {
            return true;
        }
        if !seen.contains(&(entry.key.dso_id, entry.key.type_id)) {
            seen.push((entry.key.dso_id, entry.key.type_id));
        }
    }
    false
}

fn find_service_entry_index(bucket: &[ServiceEntry], key: &ServiceTypeKey) -> Option<usize> {
    if let Some(idx) = bucket.iter().position(|e| e.key.exact_same_dso(key)) {
        return Some(idx);
    }
    key.cross_dso_schema_id?;
    if bucket_has_cross_dso_schema_ambiguity(bucket, key) {
        return None;
    }
    let mut matched: Option<usize> = None;
    for (idx, entry) in bucket.iter().enumerate() {
        if entry.key.compatible_cross_dso(key) {
            if matched.is_some() {
                // Multiple cross-DSO entries claim this schema; refuse ambiguous lookup.
                return None;
            }
            matched = Some(idx);
        }
    }
    matched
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
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(ptr.cast::<T>()));
            })) {
                crate::drop_panic_payload_safely(payload);
            }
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

/// Thread-safe, type-erased service registry supporting both opt-in cross-DSO [`CrossDsoService`]
/// types and safe same-DSO-only local services.
///
/// Internally delegates all locking and storage through a host-owned trait-object backend so
/// dynamically loaded `cdylib` plugins never touch a separate `parking_lot_core` lock table
/// or host container allocator.
///
/// # Shared Allocator Requirement for `cdylib` Plugins
/// Cross-DSO services whose values contain heap allocations (such as `Arc<dyn BedwarsApi>` or
/// methods returning `String`/`Vec`) require the host binary and all dynamically loaded `cdylib`
/// plugins to share the process's system allocator (`std::alloc::System` with a dynamically linked
/// CRT; `crt-static` and mismatched custom `#[global_allocator]` instances are unsupported).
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

    /// Registers (or replaces) a cross-DSO-visible service instance of type `T`.
    ///
    /// When called from inside a plugin's `on_load` or `on_enable` lifecycle hook, the entry is
    /// automatically associated with that plugin so teardown or enable failure cleans it up.
    pub fn register<T: CrossDsoService>(&self, service: T) {
        self.insert_entry::<T>(None, ServiceTypeKey::of_cross_dso::<T>(), service);
    }

    /// Registers (or replaces) a cross-DSO-visible service instance of type `T` tagged with
    /// `plugin_id` for automatic cleanup when that plugin is unloaded.
    pub fn register_scoped<T: CrossDsoService>(&self, plugin_id: impl Into<String>, service: T) {
        self.insert_entry::<T>(
            Some(plugin_id.into()),
            ServiceTypeKey::of_cross_dso::<T>(),
            service,
        );
    }

    /// Registers (or replaces) a same-DSO-only service instance of type `T`.
    ///
    /// Entries registered via `register_local` are strictly keyed by `(dso_id, TypeId)` and
    /// can never be looked up or confused across `cdylib` boundaries.
    pub fn register_local<T: Send + Sync + 'static>(&self, service: T) {
        self.insert_entry::<T>(None, ServiceTypeKey::of_local::<T>(), service);
    }

    /// Registers (or replaces) a same-DSO-only service instance of type `T` tagged with
    /// `plugin_id` for automatic cleanup when that plugin is unloaded.
    pub fn register_local_scoped<T: Send + Sync + 'static>(
        &self,
        plugin_id: impl Into<String>,
        service: T,
    ) {
        self.insert_entry::<T>(
            Some(plugin_id.into()),
            ServiceTypeKey::of_local::<T>(),
            service,
        );
    }

    fn insert_entry<T: Send + Sync + 'static>(
        &self,
        plugin_id: Option<String>,
        key: ServiceTypeKey,
        service: T,
    ) {
        let erased = ErasedService::new(service);
        self.backend
            .insert(plugin_id.as_deref(), type_name::<T>(), key, erased);
    }

    /// Clones and returns the registered cross-DSO service of type `T`, if present.
    pub fn get<T: CrossDsoService + Clone>(&self) -> Option<T> {
        self.get_with_key::<T>(ServiceTypeKey::of_cross_dso::<T>())
    }

    /// Clones and returns a same-DSO-only service of type `T`, if present in the calling DSO.
    pub fn get_local<T: Clone + Send + Sync + 'static>(&self) -> Option<T> {
        self.get_with_key::<T>(ServiceTypeKey::of_local::<T>())
    }

    fn get_with_key<T: Clone + Send + Sync + 'static>(&self, key: ServiceTypeKey) -> Option<T> {
        let mut result: Option<T> = None;
        let mut visitor = |ptr: *const ()| {
            // SAFETY: `with_service` holds `Arc<ErasedService>` alive across this call for an
            // entry matching `(type_name::<T>(), size_of::<T>(), align_of::<T>())` and exact
            // same-DSO `TypeId` (or matching `CrossDsoService::SCHEMA_ID` + ABI fingerprint hash
            // without bucket ambiguity cross-DSO).
            // Catch panics inside the caller's DSO so `T::clone()` never unwinds into the host.
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let value = unsafe { &*ptr.cast::<T>() };
                value.clone()
            })) {
                Ok(v) => result = Some(v),
                Err(payload) => crate::drop_panic_payload_safely(payload),
            }
        };
        self.backend.with_service(type_name::<T>(), key, &mut visitor);
        result
    }

    /// Removes the cross-DSO service of type `T`, returning `true` if one was registered.
    pub fn remove<T: CrossDsoService>(&self) -> bool {
        let key = ServiceTypeKey::of_cross_dso::<T>();
        self.backend.remove(type_name::<T>(), key)
    }

    /// Removes the same-DSO-only service of type `T`, returning `true` if one was registered.
    pub fn remove_local<T: 'static>(&self) -> bool {
        let key = ServiceTypeKey::of_local::<T>();
        self.backend.remove(type_name::<T>(), key)
    }

    /// Removes all services registered via [`Self::register_scoped`],
    /// [`Self::register_local_scoped`], or auto-tagged during plugin lifecycle hooks by
    /// `plugin_id`.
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

    /// Returns `true` if a cross-DSO service of type `T` is currently registered.
    pub fn contains<T: CrossDsoService>(&self) -> bool {
        let key = ServiceTypeKey::of_cross_dso::<T>();
        self.backend.contains(type_name::<T>(), key)
    }

    /// Returns `true` if a same-DSO service of type `T` is currently registered in the calling DSO.
    pub fn contains_local<T: 'static>(&self) -> bool {
        let key = ServiceTypeKey::of_local::<T>();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(key: ServiceTypeKey, val: u64) -> ServiceEntry {
        ServiceEntry {
            plugin_id: None,
            seq: 1,
            key,
            erased: Arc::new(ErasedService::new(val)),
        }
    }

    #[test]
    fn cross_dso_type_confusion_is_refused_without_matching_schema_id() {
        struct FakeA(#[allow(dead_code)] u64);
        struct FakeB(#[allow(dead_code)] u64);

        let fp = crate::PLUGIN_ABI_FINGERPRINT_HASH;
        let dso_a = 0x1000usize;
        let dso_b = 0x2000usize;

        // 1. Local entries (`cross_dso_schema_id: None`) NEVER match cross-DSO even with
        //    identical size, align, and ABI fingerprint hash.
        let key_local_a = ServiceTypeKey {
            size: 8,
            align: 8,
            dso_id: dso_a,
            type_id: TypeId::of::<FakeA>(),
            abi_fingerprint_hash: fp,
            cross_dso_schema_id: None,
        };
        let key_local_b = ServiceTypeKey {
            size: 8,
            align: 8,
            dso_id: dso_b,
            type_id: TypeId::of::<FakeB>(),
            abi_fingerprint_hash: fp,
            cross_dso_schema_id: None,
        };
        assert!(!key_local_a.compatible_cross_dso(&key_local_b));
        let bucket_local = vec![make_entry(key_local_a, 42)];
        assert_eq!(find_service_entry_index(&bucket_local, &key_local_b), None);
        // Same-DSO exact TypeId match still works.
        assert_eq!(find_service_entry_index(&bucket_local, &key_local_a), Some(0));

        // 2. Mismatched SCHEMA_ID refuses cross-DSO match.
        let key_schema1_a = ServiceTypeKey {
            cross_dso_schema_id: Some(0x1111_2222_3333_4444_5555_6666_7777_8888),
            ..key_local_a
        };
        let key_schema2_b = ServiceTypeKey {
            cross_dso_schema_id: Some(0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0000),
            ..key_local_b
        };
        assert!(!key_schema1_a.compatible_cross_dso(&key_schema2_b));
        let bucket_schema1 = vec![make_entry(key_schema1_a, 100)];
        assert_eq!(
            find_service_entry_index(&bucket_schema1, &key_schema2_b),
            None
        );
        // Querying local (`None`) against cross-DSO (`Some`) from another DSO refuses match.
        assert_eq!(
            find_service_entry_index(&bucket_schema1, &key_local_b),
            None
        );

        // 3. Matching SCHEMA_ID + mismatched ABI fingerprint hash refuses cross-DSO match.
        let key_schema1_b_wrong_fp = ServiceTypeKey {
            abi_fingerprint_hash: fp ^ 1,
            cross_dso_schema_id: key_schema1_a.cross_dso_schema_id,
            ..key_local_b
        };
        assert!(!key_schema1_a.compatible_cross_dso(&key_schema1_b_wrong_fp));
        assert_eq!(
            find_service_entry_index(&bucket_schema1, &key_schema1_b_wrong_fp),
            None
        );

        // 4. Matching SCHEMA_ID + mismatched size/align refuses cross-DSO match.
        let key_schema1_b_wrong_size = ServiceTypeKey {
            size: 16,
            cross_dso_schema_id: key_schema1_a.cross_dso_schema_id,
            ..key_local_b
        };
        assert!(!key_schema1_a.compatible_cross_dso(&key_schema1_b_wrong_size));
        assert_eq!(
            find_service_entry_index(&bucket_schema1, &key_schema1_b_wrong_size),
            None
        );

        // 5. Matching SCHEMA_ID + matching size/align/fingerprint_hash succeeds cross-DSO.
        let key_schema1_b_ok = ServiceTypeKey {
            cross_dso_schema_id: key_schema1_a.cross_dso_schema_id,
            ..key_local_b
        };
        assert!(key_schema1_a.compatible_cross_dso(&key_schema1_b_ok));
        assert_eq!(
            find_service_entry_index(&bucket_schema1, &key_schema1_b_ok),
            Some(0)
        );

        // 6. Bucket ambiguity: conflicting same-DSO TypeIds claiming the same SCHEMA_ID refuses cross-DSO.
        let key_schema1_a_dup = ServiceTypeKey {
            type_id: TypeId::of::<FakeB>(),
            ..key_schema1_a
        };
        let bucket_ambig_tid = vec![
            make_entry(key_schema1_a, 1),
            make_entry(key_schema1_a_dup, 2),
        ];
        assert_eq!(
            find_service_entry_index(&bucket_ambig_tid, &key_schema1_b_ok),
            None
        );

        // 7. Bucket ambiguity: conflicting (size, align) for the same SCHEMA_ID refuses cross-DSO.
        let key_schema1_c_diff_size = ServiceTypeKey {
            dso_id: 0x3000,
            size: 16,
            ..key_schema1_a
        };
        let bucket_ambig_size = vec![
            make_entry(key_schema1_a, 1),
            make_entry(key_schema1_c_diff_size, 2),
        ];
        assert_eq!(
            find_service_entry_index(&bucket_ambig_size, &key_schema1_b_ok),
            None
        );

        // 8. End-to-end backend check: cross-DSO lookup with matching schema reads registered value,
        //    while local/mismatched-schema lookup from another DSO gets nothing.
        let backend = HostServiceRegistryBackend::new();
        backend.insert(
            None,
            "shared::CrossSvc",
            key_schema1_a,
            ErasedService::new(0xCAFE_BABE_u64),
        );
        let mut observed = None;
        assert!(backend.with_service(
            "shared::CrossSvc",
            key_schema1_b_ok,
            &mut |ptr| observed = Some(unsafe { *ptr.cast::<u64>() })
        ));
        assert_eq!(observed, Some(0xCAFE_BABE_u64));

        let mut bad_observed = None;
        assert!(!backend.with_service(
            "shared::CrossSvc",
            key_schema2_b,
            &mut |ptr| bad_observed = Some(unsafe { *ptr.cast::<u64>() })
        ));
        assert_eq!(bad_observed, None);

        assert!(!backend.with_service(
            "shared::CrossSvc",
            key_local_b,
            &mut |ptr| bad_observed = Some(unsafe { *ptr.cast::<u64>() })
        ));
        assert_eq!(bad_observed, None);
    }

    #[test]
    fn cross_dso_service_public_api_and_local_api_round_trip() {
        #[derive(Clone, Debug, PartialEq, Eq)]
        struct SharedCounter(u64);

        // SAFETY: Test-only concrete type with fixed unique schema ID.
        unsafe impl CrossDsoService for SharedCounter {
            const SCHEMA_ID: u128 = 0x0a1b_2c3d_4e5f_6071_8293_a4b5_c6d7_e8f9;
        }

        let reg = ServiceRegistry::new();
        reg.register(SharedCounter(7));
        assert!(reg.contains::<SharedCounter>());
        assert_eq!(reg.get::<SharedCounter>(), Some(SharedCounter(7)));
        assert!(reg.remove::<SharedCounter>());
        assert!(!reg.contains::<SharedCounter>());

        reg.register_local_scoped("p1", 123u32);
        assert!(reg.contains_local::<u32>());
        assert_eq!(reg.get_local::<u32>(), Some(123u32));
        assert_eq!(reg.unregister_plugin("p1"), 1);
        assert!(!reg.contains_local::<u32>());
    }

    #[test]
    fn service_registry_local_and_cross_dso_namespaces_are_isolated() {
        #[derive(Clone, Debug, PartialEq, Eq)]
        struct DualService(u64);

        // SAFETY: Test-only concrete type with fixed unique schema ID.
        unsafe impl CrossDsoService for DualService {
            const SCHEMA_ID: u128 = 0x1234_5678_9abc_def0_fedc_ba98_7654_3210;
        }

        let reg = ServiceRegistry::new();
        reg.register(DualService(100));
        reg.register_local(DualService(200));

        // Local and cross-DSO entries for the same type coexist without aliasing or shadowing.
        assert_eq!(reg.len(), 2);
        assert!(reg.contains::<DualService>());
        assert!(reg.contains_local::<DualService>());
        assert_eq!(reg.get::<DualService>(), Some(DualService(100)));
        assert_eq!(reg.get_local::<DualService>(), Some(DualService(200)));

        // Overwriting local leaves cross-DSO untouched.
        reg.register_local(DualService(201));
        assert_eq!(reg.len(), 2);
        assert_eq!(reg.get::<DualService>(), Some(DualService(100)));
        assert_eq!(reg.get_local::<DualService>(), Some(DualService(201)));

        // Removing local does not delete cross-DSO.
        assert!(reg.remove_local::<DualService>());
        assert!(!reg.contains_local::<DualService>());
        assert_eq!(reg.get_local::<DualService>(), None);
        assert!(reg.contains::<DualService>());
        assert_eq!(reg.get::<DualService>(), Some(DualService(100)));
        assert_eq!(reg.len(), 1);
        assert!(!reg.remove_local::<DualService>());
        assert_eq!(reg.get::<DualService>(), Some(DualService(100)));

        // Re-registering local and removing cross-DSO leaves local intact.
        reg.register_local(DualService(300));
        assert_eq!(reg.len(), 2);
        assert!(reg.remove::<DualService>());
        assert!(!reg.contains::<DualService>());
        assert_eq!(reg.get::<DualService>(), None);
        assert!(reg.contains_local::<DualService>());
        assert_eq!(reg.get_local::<DualService>(), Some(DualService(300)));
        assert_eq!(reg.len(), 1);
        assert!(!reg.remove::<DualService>());
        assert_eq!(reg.get_local::<DualService>(), Some(DualService(300)));
    }

    #[test]
    fn erased_service_drop_and_clone_contain_drop_bomb() {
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

        struct DropBombService;
        impl Clone for DropBombService {
            fn clone(&self) -> Self {
                std::panic::panic_any(DropBomb)
            }
        }
        impl Drop for DropBombService {
            fn drop(&mut self) {
                std::panic::panic_any(DropBomb);
            }
        }

        // Direct ErasedService::drop_erased must contain DropBomb without unwinding.
        let erased = ErasedService::new(DropBombService);
        drop(erased);

        // ServiceRegistry::get_local (Clone panic) and remove_local (Drop panic) both contain DropBomb.
        let reg = ServiceRegistry::new();
        reg.register_local(DropBombService);
        assert!(reg.get_local::<DropBombService>().is_none());
        assert!(reg.remove_local::<DropBombService>());
    }
}
