//! Static and dynamic (`cdylib`) plugin loading, FFI ABI macro, dependency resolution,
//! and lifecycle management via [`PluginManager`].

use crate::bungee_api::BungeeApi;
use crate::command::CommandRegistry;
use crate::event::EventBus;
use crate::permission::{DefaultPermissionManager, PermissionProvider};
use crate::plugin::{
    Plugin, PluginContext, PluginMetadata, PLUGIN_ABI_FINGERPRINT, PLUGIN_API_VERSION,
};
use crate::scheduler::TaskScheduler;
use crate::server_api::ServerHandle;
use crate::services::{LifecyclePluginScope, ServiceRegistry};
use anyhow::{anyhow, bail, Context};
use parking_lot::Mutex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Exported C symbol returning the plugin's compiled [`PLUGIN_API_VERSION`].
pub const PLUGIN_API_VERSION_SYMBOL: &[u8] = b"a05777mc_plugin_api_version\0";

/// Exported C symbol returning the plugin's compiled [`PLUGIN_ABI_FINGERPRINT`] as a [`PluginAbiSlice`].
pub const PLUGIN_ABI_FINGERPRINT_SYMBOL: &[u8] = b"a05777mc_plugin_abi_fingerprint\0";

/// Exported C symbol instantiating a double-boxed dynamic plugin bridge handle as `*mut c_void`.
pub const PLUGIN_CREATE_SYMBOL: &[u8] = b"a05777mc_create_plugin\0";

/// Exported C symbol destroying the double-boxed plugin pointer created by [`PLUGIN_CREATE_SYMBOL`].
pub const PLUGIN_DESTROY_SYMBOL: &[u8] = b"a05777mc_destroy_plugin\0";

/// Maximum accepted byte length for an exported ABI fingerprint string.
const MAX_ABI_FINGERPRINT_LEN: usize = 4096;

/// C-ABI byte slice descriptor returned by `a05777mc_plugin_abi_fingerprint`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct PluginAbiSlice {
    pub ptr: *const u8,
    pub len: usize,
}

/// Process-global pin list retaining retired dynamic plugin [`libloading::Library`] handles
/// for the lifetime of the process.
///
/// # Safety Rationale
/// Dropping a [`libloading::Library`] executes `dlclose` / `FreeLibrary`, unmapping the shared
/// library's `.text` and `.rodata` segments from the process address space. Even after
/// [`PluginManager`] drains in-flight callbacks and clears all registries, an escaped
/// `Arc<dyn SomeService>` (e.g., `Arc<dyn BedwarsApi>`), a cached `CommandHandler`, or a
/// detached thread spawned by a plugin could still hold a vtable or function pointer targeting
/// that shared library. Invoking or dropping such a handle after `dlclose` jumps into unmapped
/// memory and immediately triggers SIGSEGV / UB. Pinning retired library handles avoids
/// `dlclose` use-after-free while the OS cleanly reclaims all mappings on process exit.
static PINNED_LIBRARIES: OnceLock<Mutex<Vec<libloading::Library>>> = OnceLock::new();

fn pin_library(library: libloading::Library) {
    PINNED_LIBRARIES
        .get_or_init(|| Mutex::new(Vec::new()))
        .lock()
        .push(library);
}

/// Internal borrowed-field sink passed across the dynamic (`cdylib`) plugin boundary so
/// [`PluginMetadata`] is allocated in the host's heap while the plugin's own [`PluginMetadata`]
/// is dropped inside the plugin DSO.
#[doc(hidden)]
pub trait PluginMetadataSink {
    fn set_fields(
        &mut self,
        id: &str,
        name: &str,
        version: &str,
        description: &str,
        api_version: u32,
    );
    fn push_author(&mut self, author: &str);
    fn push_dependency(&mut self, dependency: &str);
}

/// Internal FFI-isolated bridge trait implemented by [`DynamicPluginTrampoline`] inside
/// [`declare_plugin!`].
///
/// Every method catches panics inside the plugin DSO and streams metadata/error strings to
/// host callbacks as borrowed `&str` slices so plugin-allocated [`PluginMetadata`] and
/// [`anyhow::Error`] values are always dropped inside the plugin DSO's allocator.
#[doc(hidden)]
pub trait DynamicPluginBridge: Send + Sync {
    fn metadata_erased(
        &self,
        sink: &mut dyn PluginMetadataSink,
        on_panic: &mut dyn FnMut(&str),
    ) -> bool;

    fn on_load_erased(
        &self,
        ctx: &PluginContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool;

    fn on_enable_erased(
        &self,
        ctx: &PluginContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool;

    fn on_disable_erased(
        &self,
        ctx: &PluginContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool;
}

/// Internal panic-catching, allocator-isolating trampoline generated inside [`declare_plugin!`]
/// so panics and owned return values (`PluginMetadata`, `anyhow::Error`) never cross the
/// dynamic (`cdylib`) boundary directly.
#[doc(hidden)]
pub struct DynamicPluginTrampoline<P: Plugin> {
    inner: P,
}

impl<P: Plugin> DynamicPluginTrampoline<P> {
    #[inline]
    pub fn new(inner: P) -> Self {
        Self { inner }
    }
}

impl<P: Plugin> DynamicPluginBridge for DynamicPluginTrampoline<P> {
    fn metadata_erased(
        &self,
        sink: &mut dyn PluginMetadataSink,
        on_panic: &mut dyn FnMut(&str),
    ) -> bool {
        let meta = match catch_unwind(AssertUnwindSafe(|| self.inner.metadata())) {
            Ok(meta) => meta,
            Err(payload) => {
                let msg = crate::panic_payload_to_string(payload);
                on_panic(&msg);
                return false;
            }
        };
        sink.set_fields(
            &meta.id,
            &meta.name,
            &meta.version,
            &meta.description,
            meta.api_version,
        );
        for author in &meta.authors {
            sink.push_author(author);
        }
        for dep in &meta.dependencies {
            sink.push_dependency(dep);
        }
        // Explicitly drop plugin-allocated `PluginMetadata` inside the plugin DSO.
        drop(meta);
        true
    }

    fn on_load_erased(
        &self,
        ctx: &PluginContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool {
        let result = catch_unwind(AssertUnwindSafe(|| match self.inner.on_load(ctx) {
            Ok(()) => Ok(()),
            Err(err) => Err(format!("{err:#}")),
        }));
        match result {
            Ok(Ok(())) => true,
            Ok(Err(msg)) => {
                on_err(&msg);
                false
            }
            Err(payload) => {
                let msg = crate::panic_payload_to_string(payload);
                on_panic(&msg);
                false
            }
        }
    }

    fn on_enable_erased(
        &self,
        ctx: &PluginContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool {
        let result = catch_unwind(AssertUnwindSafe(|| match self.inner.on_enable(ctx) {
            Ok(()) => Ok(()),
            Err(err) => Err(format!("{err:#}")),
        }));
        match result {
            Ok(Ok(())) => true,
            Ok(Err(msg)) => {
                on_err(&msg);
                false
            }
            Err(payload) => {
                let msg = crate::panic_payload_to_string(payload);
                on_panic(&msg);
                false
            }
        }
    }

    fn on_disable_erased(
        &self,
        ctx: &PluginContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool {
        let result = catch_unwind(AssertUnwindSafe(|| match self.inner.on_disable(ctx) {
            Ok(()) => Ok(()),
            Err(err) => Err(format!("{err:#}")),
        }));
        match result {
            Ok(Ok(())) => true,
            Ok(Err(msg)) => {
                on_err(&msg);
                false
            }
            Err(payload) => {
                let msg = crate::panic_payload_to_string(payload);
                on_panic(&msg);
                false
            }
        }
    }
}

fn call_dynamic_metadata(bridge: &dyn DynamicPluginBridge) -> anyhow::Result<PluginMetadata> {
    struct HostMetadataBuilder {
        populated: bool,
        metadata: PluginMetadata,
    }
    impl PluginMetadataSink for HostMetadataBuilder {
        fn set_fields(
            &mut self,
            id: &str,
            name: &str,
            version: &str,
            description: &str,
            api_version: u32,
        ) {
            self.populated = true;
            self.metadata.id = id.to_owned();
            self.metadata.name = name.to_owned();
            self.metadata.version = version.to_owned();
            self.metadata.description = description.to_owned();
            self.metadata.api_version = api_version;
        }

        fn push_author(&mut self, author: &str) {
            self.metadata.authors.push(author.to_owned());
        }

        fn push_dependency(&mut self, dependency: &str) {
            self.metadata.dependencies.push(dependency.to_owned());
        }
    }

    let mut builder = HostMetadataBuilder {
        populated: false,
        metadata: PluginMetadata {
            id: String::new(),
            name: String::new(),
            version: String::new(),
            authors: Vec::new(),
            description: String::new(),
            dependencies: Vec::new(),
            api_version: 0,
        },
    };
    let mut panic_msg: Option<String> = None;
    let ok = match catch_unwind(AssertUnwindSafe(|| {
        bridge.metadata_erased(&mut builder, &mut |msg| panic_msg = Some(msg.to_owned()))
    })) {
        Ok(ok) => ok,
        Err(payload) => {
            bail!(
                "dynamic plugin panicked in metadata(): {}",
                crate::panic_payload_to_string(payload)
            );
        }
    };
    if ok && builder.populated {
        Ok(builder.metadata)
    } else if let Some(msg) = panic_msg {
        bail!("dynamic plugin panicked in metadata(): {msg}");
    } else {
        bail!("dynamic plugin failed to populate metadata()");
    }
}

fn call_dynamic_lifecycle(
    hook_name: &str,
    invoke: impl FnOnce(&mut dyn FnMut(&str), &mut dyn FnMut(&str)) -> bool,
) -> anyhow::Result<()> {
    let mut err_msg: Option<String> = None;
    let mut panic_msg: Option<String> = None;
    let ok = match catch_unwind(AssertUnwindSafe(|| {
        invoke(
            &mut |msg| err_msg = Some(msg.to_owned()),
            &mut |msg| panic_msg = Some(msg.to_owned()),
        )
    })) {
        Ok(ok) => ok,
        Err(payload) => {
            bail!(
                "dynamic plugin panicked in {hook_name}: {}",
                crate::panic_payload_to_string(payload)
            );
        }
    };
    if ok {
        Ok(())
    } else if let Some(msg) = panic_msg {
        bail!("dynamic plugin panicked in {hook_name}: {msg}");
    } else {
        bail!(
            "{}",
            err_msg.unwrap_or_else(|| format!("dynamic plugin failed in {hook_name}"))
        );
    }
}

/// Exports the C ABI entry points required for dynamic (`cdylib`) plugin loading.
///
/// The plugin type must implement [`Plugin`] and [`Default`]. All FFI entry points and plugin
/// lifecycle methods are wrapped with `catch_unwind` and borrowed-slice callbacks so panics never
/// unwind across `extern "C"` or DSO boundaries and plugin-allocated [`PluginMetadata`] /
/// [`anyhow::Error`] values are always dropped inside the plugin DSO.
///
/// # Shared Allocator Requirement
/// Both the host server binary and every dynamically loaded `cdylib` plugin MUST use the default
/// shared system allocator (`std::alloc::System`) with a dynamically linked C runtime (never
/// `crt-static` or incompatible custom `#[global_allocator]` instances) so heap-owning types
/// passed across [`crate::ServerHandle`], [`crate::EventBus`], and [`crate::ServiceRegistry`]
/// share a single process heap.
#[macro_export]
macro_rules! declare_plugin {
    ($plugin_type:ty) => {
        #[no_mangle]
        pub extern "C" fn a05777mc_plugin_api_version() -> u32 {
            $crate::PLUGIN_API_VERSION
        }

        #[no_mangle]
        pub extern "C" fn a05777mc_plugin_abi_fingerprint() -> $crate::PluginAbiSlice {
            let bytes = $crate::PLUGIN_ABI_FINGERPRINT.as_bytes();
            $crate::PluginAbiSlice {
                ptr: bytes.as_ptr(),
                len: bytes.len(),
            }
        }

        #[no_mangle]
        pub extern "C" fn a05777mc_create_plugin() -> *mut ::std::ffi::c_void {
            match ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| {
                let inner = <$plugin_type as ::std::default::Default>::default();
                let plugin: ::std::boxed::Box<dyn $crate::loader::DynamicPluginBridge> =
                    ::std::boxed::Box::new($crate::loader::DynamicPluginTrampoline::new(inner));
                let boxed: ::std::boxed::Box<
                    ::std::boxed::Box<dyn $crate::loader::DynamicPluginBridge>,
                > = ::std::boxed::Box::new(plugin);
                ::std::boxed::Box::into_raw(boxed) as *mut ::std::ffi::c_void
            })) {
                ::std::result::Result::Ok(ptr) => ptr,
                ::std::result::Result::Err(payload) => {
                    $crate::drop_panic_payload_safely(payload);
                    ::std::ptr::null_mut()
                }
            }
        }

        #[allow(clippy::not_unsafe_ptr_arg_deref)]
        #[no_mangle]
        pub extern "C" fn a05777mc_destroy_plugin(ptr: *mut ::std::ffi::c_void) {
            if !ptr.is_null() {
                if let ::std::result::Result::Err(payload) =
                    ::std::panic::catch_unwind(::std::panic::AssertUnwindSafe(|| unsafe {
                        let _ = ::std::boxed::Box::from_raw(
                            ptr as *mut ::std::boxed::Box<dyn $crate::loader::DynamicPluginBridge>,
                        );
                    }))
                {
                    $crate::drop_panic_payload_safely(payload);
                }
            }
        }
    };
}

enum PluginInstance {
    Static(Box<dyn Plugin>),
    Dynamic {
        raw: *mut c_void,
        destroy: unsafe extern "C" fn(*mut c_void),
        // Kept alive until `destroy(raw)` finishes, then moved to `PINNED_LIBRARIES`.
        library: Option<libloading::Library>,
    },
    Retired,
}

// SAFETY: `Plugin` / `DynamicPluginBridge` require `Send + Sync`, and `libloading::Library` is `Send + Sync`.
unsafe impl Send for PluginInstance {}
// SAFETY: `Plugin` / `DynamicPluginBridge` require `Send + Sync`, and `libloading::Library` is `Send + Sync`.
unsafe impl Sync for PluginInstance {}

impl PluginInstance {
    fn as_dynamic_bridge(&self) -> Option<&dyn DynamicPluginBridge> {
        match self {
            Self::Dynamic { raw, .. } if !raw.is_null() => {
                // SAFETY: `raw` is a valid non-null `*mut Box<dyn DynamicPluginBridge>` created by
                // `a05777mc_create_plugin` and alive while `library` is loaded.
                Some(unsafe { &**(*raw as *const Box<dyn DynamicPluginBridge>) })
            }
            _ => None,
        }
    }

    fn metadata(&self) -> anyhow::Result<PluginMetadata> {
        match self {
            Self::Static(plugin) => match catch_unwind(AssertUnwindSafe(|| plugin.metadata())) {
                Ok(meta) => Ok(meta),
                Err(payload) => bail!(
                    "static plugin panicked in metadata(): {}",
                    crate::panic_payload_to_string(payload)
                ),
            },
            Self::Dynamic { .. } => {
                let bridge = self
                    .as_dynamic_bridge()
                    .ok_or_else(|| anyhow!("dynamic plugin instance is null"))?;
                call_dynamic_metadata(bridge)
            }
            Self::Retired => bail!("plugin instance is retired"),
        }
    }

    fn on_load(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        match self {
            Self::Static(plugin) => match catch_unwind(AssertUnwindSafe(|| plugin.on_load(ctx))) {
                Ok(res) => res,
                Err(payload) => Err(anyhow!(
                    "plugin '{}' panicked in on_load: {}",
                    ctx.plugin_id,
                    crate::panic_payload_to_string(payload)
                )),
            },
            Self::Dynamic { .. } => {
                let Some(bridge) = self.as_dynamic_bridge() else {
                    return Ok(());
                };
                call_dynamic_lifecycle("on_load", |on_err, on_panic| {
                    bridge.on_load_erased(ctx, on_err, on_panic)
                })
            }
            Self::Retired => Ok(()),
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        match self {
            Self::Static(plugin) => match catch_unwind(AssertUnwindSafe(|| plugin.on_enable(ctx)))
            {
                Ok(res) => res,
                Err(payload) => Err(anyhow!(
                    "plugin '{}' panicked in on_enable: {}",
                    ctx.plugin_id,
                    crate::panic_payload_to_string(payload)
                )),
            },
            Self::Dynamic { .. } => {
                let Some(bridge) = self.as_dynamic_bridge() else {
                    return Ok(());
                };
                call_dynamic_lifecycle("on_enable", |on_err, on_panic| {
                    bridge.on_enable_erased(ctx, on_err, on_panic)
                })
            }
            Self::Retired => Ok(()),
        }
    }

    fn on_disable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        match self {
            Self::Static(plugin) => match catch_unwind(AssertUnwindSafe(|| plugin.on_disable(ctx)))
            {
                Ok(res) => res,
                Err(payload) => Err(anyhow!(
                    "plugin '{}' panicked in on_disable: {}",
                    ctx.plugin_id,
                    crate::panic_payload_to_string(payload)
                )),
            },
            Self::Dynamic { .. } => {
                let Some(bridge) = self.as_dynamic_bridge() else {
                    return Ok(());
                };
                call_dynamic_lifecycle("on_disable", |on_err, on_panic| {
                    bridge.on_disable_erased(ctx, on_err, on_panic)
                })
            }
            Self::Retired => Ok(()),
        }
    }

    /// Destroys the plugin instance while keeping any dynamic `libloading::Library` pinned in
    /// `PINNED_LIBRARIES` so escaped trait objects cannot jump into unmapped memory.
    fn retire(&mut self) {
        let mut prev = std::mem::replace(self, Self::Retired);
        match &mut prev {
            Self::Static(_) => {
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| drop(prev))) {
                    tracing::error!(
                        panic = %crate::panic_payload_to_string(payload),
                        "static plugin destructor panicked during retire"
                    );
                }
            }
            Self::Dynamic {
                raw,
                destroy,
                library,
            } => {
                let ptr = std::mem::replace(raw, std::ptr::null_mut());
                if !ptr.is_null() {
                    // SAFETY: `destroy` is invoked while `library` is still loaded inside `prev`,
                    // and `raw` is already nulled so unwinding cannot double-free in `Drop`.
                    if let Err(payload) =
                        catch_unwind(AssertUnwindSafe(|| unsafe { destroy(ptr) }))
                    {
                        tracing::error!(
                            panic = %crate::panic_payload_to_string(payload),
                            "dynamic plugin destroy panicked during retire"
                        );
                    }
                }
                if let Some(lib) = library.take() {
                    pin_library(lib);
                }
                drop(prev);
            }
            Self::Retired => {}
        }
    }
}

impl Drop for PluginInstance {
    fn drop(&mut self) {
        if let Self::Dynamic {
            raw,
            destroy,
            library,
        } = self
        {
            let ptr = std::mem::replace(raw, std::ptr::null_mut());
            if !ptr.is_null() {
                // SAFETY: `destroy` is the `a05777mc_destroy_plugin` symbol from `library`,
                // invoked while `library` is still loaded before pinning `library`.
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| unsafe { destroy(ptr) })) {
                    crate::drop_panic_payload_safely(payload);
                }
            }
            if let Some(lib) = library.take() {
                pin_library(lib);
            }
        }
    }
}

struct ManagedPlugin {
    metadata: PluginMetadata,
    instance: PluginInstance,
}

/// Resolves plugin initialization order via topological sort.
///
/// Dependencies are initialized before dependents. Returns an error on missing dependencies
/// or cyclic dependency graphs.
pub fn resolve_dependencies(plugins: &[PluginMetadata]) -> anyhow::Result<Vec<String>> {
    resolve_dependencies_with_order(plugins, &[])
}

/// Resolves plugin initialization order via topological sort, preferring `load_order` priority
/// as a tie-breaker whenever dependencies permit.
pub fn resolve_dependencies_with_order(
    plugins: &[PluginMetadata],
    load_order: &[String],
) -> anyhow::Result<Vec<String>> {
    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(plugins.len());
    for (idx, meta) in plugins.iter().enumerate() {
        if id_to_idx.insert(meta.id.as_str(), idx).is_some() {
            bail!("duplicate plugin id '{}'", meta.id);
        }
    }

    let mut order_rank: HashMap<&str, usize> = HashMap::with_capacity(load_order.len());
    for (pos, id) in load_order.iter().enumerate() {
        order_rank.entry(id.as_str()).or_insert(pos);
    }
    let rank_for = |idx: usize| -> (usize, usize) {
        let rank = order_rank
            .get(plugins[idx].id.as_str())
            .copied()
            .unwrap_or(usize::MAX);
        (rank, idx)
    };

    let n = plugins.len();
    let mut in_degree = vec![0usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (idx, meta) in plugins.iter().enumerate() {
        let mut seen_deps = HashSet::new();
        for dep_id in &meta.dependencies {
            if !seen_deps.insert(dep_id.as_str()) {
                continue;
            }
            let &dep_idx = id_to_idx.get(dep_id.as_str()).ok_or_else(|| {
                anyhow!(
                    "plugin '{}' requires missing dependency '{}'",
                    meta.id,
                    dep_id
                )
            })?;
            if dep_idx == idx {
                bail!("cyclic plugin dependency detected involving '{}'", meta.id);
            }
            dependents[dep_idx].push(idx);
            in_degree[idx] += 1;
        }
    }

    let mut ready: BTreeSet<(usize, usize)> = BTreeSet::new();
    for (idx, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            ready.insert(rank_for(idx));
        }
    }

    let mut order = Vec::with_capacity(n);
    while let Some((_, idx)) = ready.pop_first() {
        order.push(plugins[idx].id.clone());
        for &dependent_idx in &dependents[idx] {
            in_degree[dependent_idx] -= 1;
            if in_degree[dependent_idx] == 0 {
                ready.insert(rank_for(dependent_idx));
            }
        }
    }

    if order.len() != n {
        let cyclic: Vec<&str> = plugins
            .iter()
            .enumerate()
            .filter(|(idx, _)| in_degree[*idx] > 0)
            .map(|(_, m)| m.id.as_str())
            .collect();
        bail!(
            "cyclic plugin dependency detected involving: {}",
            cyclic.join(", ")
        );
    }

    Ok(order)
}

/// Coordinates discovery, loading, dependency ordering, enabling, and cleanup of plugins.
///
/// Teardown in [`Drop`] disables enabled plugins in reverse enable order, destroys all
/// [`PluginInstance`]s in reverse registration order while pinning dynamic libraries, and
/// clears all shared registries (`events`, `commands`, `scheduler`, `services`).
pub struct PluginManager {
    enable_order: Vec<String>,
    active_contexts: HashMap<String, PluginContext>,
    events: Arc<EventBus>,
    commands: Arc<CommandRegistry>,
    scheduler: Arc<TaskScheduler>,
    permissions: Arc<DefaultPermissionManager>,
    services: Arc<ServiceRegistry>,
    plugins: Vec<ManagedPlugin>,
}

impl Default for PluginManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginManager {
    /// Creates a new [`PluginManager`] with fresh [`EventBus`], [`CommandRegistry`],
    /// [`TaskScheduler`], [`DefaultPermissionManager`], and [`ServiceRegistry`].
    pub fn new() -> Self {
        let services = Arc::new(ServiceRegistry::new());
        Self {
            enable_order: Vec::new(),
            active_contexts: HashMap::new(),
            events: Arc::new(EventBus::new()),
            commands: Arc::new(CommandRegistry::with_services(Arc::clone(&services))),
            scheduler: Arc::new(TaskScheduler::new()),
            permissions: Arc::new(DefaultPermissionManager::new()),
            services,
            plugins: Vec::new(),
        }
    }

    /// Registers a statically linked [`Plugin`] instance.
    pub fn register_static(&mut self, plugin: Box<dyn Plugin>) -> anyhow::Result<PluginMetadata> {
        let metadata = match catch_unwind(AssertUnwindSafe(|| plugin.metadata())) {
            Ok(meta) => meta,
            Err(payload) => bail!(
                "static plugin panicked in metadata(): {}",
                crate::panic_payload_to_string(payload)
            ),
        };
        self.validate_new_plugin(&metadata)?;
        self.plugins.push(ManagedPlugin {
            metadata: metadata.clone(),
            instance: PluginInstance::Static(plugin),
        });
        Ok(metadata)
    }

    /// Dynamically loads a compiled `cdylib` plugin file (`.so` / `.dylib` / `.dll`).
    ///
    /// Refuses loading if the host binary was compiled with static CRT (`crt-static`), verifies
    /// both [`PLUGIN_API_VERSION`] and [`PLUGIN_ABI_FINGERPRINT`] before instantiating the
    /// plugin, transfers [`PluginMetadata`] via borrowed-slice host callbacks (avoiding cross-DSO
    /// frees), and guarantees `a05777mc_destroy_plugin` runs before library retirement.
    ///
    /// # Shared Allocator Requirement
    /// Both the host binary and all `cdylib` plugins must use the shared process system allocator
    /// (`std::alloc::System` with a dynamically linked CRT; `crt-static` and mismatched custom
    /// global allocators are unsupported).
    pub fn load_dynamic_file(&mut self, path: &Path) -> anyhow::Result<PluginMetadata> {
        if cfg!(target_feature = "crt-static") {
            bail!(
                "refusing to load dynamic plugin '{}': host binary was compiled with static CRT \
                 (`crt-static`), which breaks the shared process-heap allocator contract required \
                 for `cdylib` plugins",
                path.display()
            );
        }

        // SAFETY: Loading a dynamic library executes its OS loader initializers; caller
        // provides a plugin shared library compiled against a05777MC's plugin ABI.
        let library = unsafe { libloading::Library::new(path) }
            .with_context(|| format!("failed to load dynamic plugin '{}'", path.display()))?;

        // SAFETY: Resolving FFI symbol with signature `extern "C" fn() -> u32`.
        let api_version = unsafe {
            let sym: libloading::Symbol<'_, unsafe extern "C" fn() -> u32> = library
                .get(PLUGIN_API_VERSION_SYMBOL)
                .with_context(|| {
                    format!(
                        "plugin '{}' missing symbol 'a05777mc_plugin_api_version'",
                        path.display()
                    )
                })?;
            sym()
        };

        if api_version != PLUGIN_API_VERSION {
            bail!(
                "plugin '{}' ABI version mismatch: expected {}, got {}",
                path.display(),
                PLUGIN_API_VERSION,
                api_version
            );
        }

        // SAFETY: Resolving FFI symbol `a05777mc_plugin_abi_fingerprint() -> PluginAbiSlice`
        // BEFORE creating any Rust trait objects across the cdylib boundary.
        let abi_slice = unsafe {
            let sym: libloading::Symbol<'_, unsafe extern "C" fn() -> PluginAbiSlice> = library
                .get(PLUGIN_ABI_FINGERPRINT_SYMBOL)
                .with_context(|| {
                    format!(
                        "plugin '{}' missing symbol 'a05777mc_plugin_abi_fingerprint' (rebuild plugin against current a05777mc-plugin)",
                        path.display()
                    )
                })?;
            sym()
        };

        if abi_slice.ptr.is_null() || abi_slice.len == 0 || abi_slice.len > MAX_ABI_FINGERPRINT_LEN
        {
            bail!(
                "plugin '{}' returned invalid ABI fingerprint descriptor (ptr={:?}, len={})",
                path.display(),
                abi_slice.ptr,
                abi_slice.len
            );
        }

        // SAFETY: `abi_slice` points to a static UTF-8 byte slice inside `library`'s `.rodata`,
        // which remains mapped while `library` is alive.
        let fingerprint_bytes =
            unsafe { std::slice::from_raw_parts(abi_slice.ptr, abi_slice.len) };
        let plugin_fingerprint = std::str::from_utf8(fingerprint_bytes).with_context(|| {
            format!(
                "plugin '{}' exported non-UTF-8 ABI fingerprint",
                path.display()
            )
        })?;

        if plugin_fingerprint != PLUGIN_ABI_FINGERPRINT {
            bail!(
                "plugin '{}' ABI fingerprint mismatch: host='{}', plugin='{}'",
                path.display(),
                PLUGIN_ABI_FINGERPRINT,
                plugin_fingerprint
            );
        }

        // SAFETY: Resolving destroy symbol before create so we never leak on error.
        let destroy_fn: unsafe extern "C" fn(*mut c_void) = unsafe {
            let sym: libloading::Symbol<'_, unsafe extern "C" fn(*mut c_void)> = library
                .get(PLUGIN_DESTROY_SYMBOL)
                .with_context(|| {
                    format!(
                        "plugin '{}' missing symbol 'a05777mc_destroy_plugin'",
                        path.display()
                    )
                })?;
            *sym
        };

        // SAFETY: Resolving and invoking `a05777mc_create_plugin`.
        let raw = unsafe {
            let sym: libloading::Symbol<'_, unsafe extern "C" fn() -> *mut c_void> = library
                .get(PLUGIN_CREATE_SYMBOL)
                .with_context(|| {
                    format!(
                        "plugin '{}' missing symbol 'a05777mc_create_plugin'",
                        path.display()
                    )
                })?;
            sym()
        };

        if raw.is_null() {
            // `Default::default()` panicked or failed inside the plugin; pin library defensively.
            pin_library(library);
            bail!(
                "plugin '{}' returned null from a05777mc_create_plugin (constructor failed or panicked)",
                path.display()
            );
        }

        // Wrap immediately in `PluginInstance` so any subsequent error destroys `raw` before
        // pinning `library`.
        let instance = PluginInstance::Dynamic {
            raw,
            destroy: destroy_fn,
            library: Some(library),
        };

        let metadata = instance
            .metadata()
            .with_context(|| format!("plugin '{}' failed in metadata()", path.display()))?;
        self.validate_new_plugin(&metadata)?;
        self.plugins.push(ManagedPlugin {
            metadata: metadata.clone(),
            instance,
        });
        Ok(metadata)
    }

    /// Scans `dir` for dynamic plugin shared libraries matching the host platform's DLL extension
    /// (`.so`, `.dylib`, or `.dll`) and attempts to load each one.
    pub fn load_directory(&mut self, dir: &Path) -> Vec<anyhow::Result<PluginMetadata>> {
        if !dir.exists() {
            return Vec::new();
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) => return vec![Err(anyhow!("failed to read '{}': {err}", dir.display()))],
        };

        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::env::consts::DLL_EXTENSION))
            })
            .collect();
        paths.sort();

        paths
            .into_iter()
            .map(|path| self.load_dynamic_file(&path))
            .collect()
    }

    fn validate_new_plugin(&self, metadata: &PluginMetadata) -> anyhow::Result<()> {
        if metadata.id.trim().is_empty() {
            bail!("plugin metadata id must not be empty");
        }
        if metadata.api_version != PLUGIN_API_VERSION {
            bail!(
                "plugin '{}' api_version mismatch: expected {}, got {}",
                metadata.id,
                PLUGIN_API_VERSION,
                metadata.api_version
            );
        }
        if self.plugins.iter().any(|p| p.metadata.id == metadata.id) {
            bail!("plugin '{}' is already registered", metadata.id);
        }
        Ok(())
    }

    fn cleanup_plugin_registrations(&self, plugin_id: &str) {
        self.events.unregister_plugin(plugin_id);
        self.commands.unregister_plugin(plugin_id);
        self.scheduler.cancel_plugin(plugin_id);
        self.services.unregister_plugin(plugin_id);
    }

    /// Resolves plugin dependencies and calls `on_load` followed by `on_enable` in dependency order.
    pub fn enable_all(
        &mut self,
        plugins_data_root: &Path,
        server: Arc<dyn ServerHandle>,
    ) -> anyhow::Result<()> {
        self.enable_all_with_order(plugins_data_root, server, &[])
    }

    /// Resolves plugin dependencies (using `load_order` as priority tie-breaker) and calls
    /// `on_load` followed by `on_enable`, cleaning up all partial registrations (including
    /// unscoped services) on failure or panic.
    pub fn enable_all_with_order(
        &mut self,
        plugins_data_root: &Path,
        server: Arc<dyn ServerHandle>,
        load_order: &[String],
    ) -> anyhow::Result<()> {
        let metas: Vec<PluginMetadata> = self.plugins.iter().map(|p| p.metadata.clone()).collect();
        let order = resolve_dependencies_with_order(&metas, load_order)?;

        let mut contexts = HashMap::with_capacity(order.len());
        let permissions: Arc<dyn PermissionProvider> =
            Arc::clone(&self.permissions) as Arc<dyn PermissionProvider>;
        let bungee = BungeeApi::new(Arc::clone(&server));

        for id in &order {
            let ctx = PluginContext {
                plugin_id: id.clone(),
                data_dir: plugins_data_root.join(id),
                server: Arc::clone(&server),
                events: Arc::clone(&self.events),
                commands: Arc::clone(&self.commands),
                scheduler: Arc::clone(&self.scheduler),
                permissions: Arc::clone(&permissions),
                bungee: bungee.clone(),
                services: Arc::clone(&self.services),
            };
            contexts.insert(id.clone(), ctx);
        }

        let batch_service_mark = self.services.current_seq();

        for id in &order {
            if self.active_contexts.contains_key(id) {
                continue;
            }
            let plugin = self
                .plugins
                .iter()
                .find(|p| &p.metadata.id == id)
                .expect("plugin resolved from self.plugins");
            let ctx = &contexts[id];
            let load_result = {
                let _scope = LifecyclePluginScope::enter(id);
                plugin.instance.on_load(ctx)
            };
            if let Err(err) = load_result {
                self.disable_all();
                self.services.remove_unscoped_since(batch_service_mark);
                for pid in order.iter().rev() {
                    self.cleanup_plugin_registrations(pid);
                }
                return Err(err).with_context(|| format!("plugin '{id}' failed in on_load"));
            }
        }

        for id in &order {
            if self.active_contexts.contains_key(id) {
                continue;
            }
            let plugin = self
                .plugins
                .iter()
                .find(|p| &p.metadata.id == id)
                .expect("plugin resolved from self.plugins");
            let ctx = contexts
                .remove(id)
                .expect("context prepared for every plugin");
            let enable_result = {
                let _scope = LifecyclePluginScope::enter(id);
                plugin.instance.on_enable(&ctx)
            };
            if let Err(err) = enable_result {
                self.disable_all();
                self.services.remove_unscoped_since(batch_service_mark);
                self.cleanup_plugin_registrations(id);
                for pid in order.iter().rev() {
                    self.cleanup_plugin_registrations(pid);
                }
                return Err(err).with_context(|| format!("plugin '{id}' failed in on_enable"));
            }
            self.active_contexts.insert(id.clone(), ctx);
            self.enable_order.push(id.clone());
        }

        Ok(())
    }

    /// Disables all enabled plugins in reverse dependency order and cleans up their
    /// registered event listeners, commands, scheduled tasks, and services (draining
    /// in-flight callbacks on other threads).
    pub fn disable_all(&mut self) {
        while let Some(id) = self.enable_order.pop() {
            if let Some(ctx) = self.active_contexts.remove(&id) {
                if let Some(plugin) = self.plugins.iter().find(|p| p.metadata.id == id) {
                    if let Err(err) = plugin.instance.on_disable(&ctx) {
                        tracing::error!(
                            plugin_id = %id,
                            error = %err,
                            "plugin failed during on_disable"
                        );
                    }
                }
            }
            self.cleanup_plugin_registrations(&id);
        }
        for plugin in self.plugins.iter().rev() {
            self.cleanup_plugin_registrations(&plugin.metadata.id);
        }
        self.active_contexts.clear();
    }

    /// Destroys all disabled plugin instances in reverse registration order while pinning
    /// dynamic library handles so escaped trait objects remain safe until process exit.
    pub fn release_disabled_instances(&mut self) {
        if !self.enable_order.is_empty() {
            return;
        }
        for plugin in self.plugins.iter_mut().rev() {
            plugin.instance.retire();
        }
    }

    /// Returns a reference to the shared [`EventBus`].
    pub fn events(&self) -> &Arc<EventBus> {
        &self.events
    }

    /// Returns a reference to the shared [`CommandRegistry`].
    pub fn commands(&self) -> &Arc<CommandRegistry> {
        &self.commands
    }

    /// Returns a reference to the shared [`TaskScheduler`].
    pub fn scheduler(&self) -> &Arc<TaskScheduler> {
        &self.scheduler
    }

    /// Returns a reference to the shared [`DefaultPermissionManager`].
    pub fn permissions(&self) -> &Arc<DefaultPermissionManager> {
        &self.permissions
    }

    /// Returns a reference to the shared [`ServiceRegistry`].
    pub fn services(&self) -> &Arc<ServiceRegistry> {
        &self.services
    }

    /// Returns metadata for all currently registered/loaded plugins.
    pub fn loaded_metadata(&self) -> Vec<PluginMetadata> {
        self.plugins.iter().map(|p| p.metadata.clone()).collect()
    }
}

impl Drop for PluginManager {
    fn drop(&mut self) {
        // 1. Disable enabled plugins in reverse enable order and drain plugin callbacks.
        self.disable_all();
        // 2. Destroy all plugin instances in reverse registration order before clearing
        //    registries (dynamic libraries are pinned in `PINNED_LIBRARIES`).
        self.release_disabled_instances();
        // 3. Clear ALL registries on full teardown.
        self.events.clear();
        self.commands.clear();
        self.scheduler.clear();
        self.services.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn dynamic_plugin_trampoline_catches_panics_and_errors_via_callback_boundary() {
        struct AllPanicPlugin;
        impl Plugin for AllPanicPlugin {
            fn metadata(&self) -> PluginMetadata {
                panic!("meta boom");
            }
            fn on_load(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                panic!("load boom");
            }
            fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                panic!("enable boom");
            }
            fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                panic!("disable boom");
            }
        }

        let server: Arc<dyn ServerHandle> = Arc::new(MockServerHandle::new());
        let ctx = PluginContext {
            plugin_id: "p".to_string(),
            data_dir: PathBuf::from("."),
            server: Arc::clone(&server),
            events: Arc::new(EventBus::new()),
            commands: Arc::new(CommandRegistry::new()),
            scheduler: Arc::new(TaskScheduler::new()),
            permissions: Arc::new(DefaultPermissionManager::new()),
            bungee: BungeeApi::new(server),
            services: Arc::new(ServiceRegistry::new()),
        };

        // 1. Panics in metadata/on_load/on_enable/on_disable return clean host-allocated errors
        //    without any empty-id sentinel ambiguity.
        let panic_trampoline = DynamicPluginTrampoline::new(AllPanicPlugin);
        let meta_err = call_dynamic_metadata(&panic_trampoline).unwrap_err();
        assert!(
            meta_err.to_string().contains("meta boom"),
            "unexpected metadata panic error: {meta_err}"
        );
        assert!(call_dynamic_lifecycle("on_load", |on_err, on_panic| {
            panic_trampoline.on_load_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string()
        .contains("load boom"));
        assert!(call_dynamic_lifecycle("on_enable", |on_err, on_panic| {
            panic_trampoline.on_enable_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string()
        .contains("enable boom"));
        assert!(call_dynamic_lifecycle("on_disable", |on_err, on_panic| {
            panic_trampoline.on_disable_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string()
        .contains("disable boom"));

        // 2. A plugin that legitimately returns empty id + api_version 0 + non-empty description
        //    is NOT misidentified as a metadata panic; `validate_new_plugin` rejects it cleanly.
        struct EmptyIdPlugin;
        impl Plugin for EmptyIdPlugin {
            fn metadata(&self) -> PluginMetadata {
                PluginMetadata {
                    id: String::new(),
                    name: "Empty".to_string(),
                    version: "0.0.1".to_string(),
                    authors: vec!["Alice".to_string()],
                    description: "legitimate non-panic empty id".to_string(),
                    dependencies: vec![],
                    api_version: 0,
                }
            }
            fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                Ok(())
            }
        }
        let empty_trampoline = DynamicPluginTrampoline::new(EmptyIdPlugin);
        let empty_meta = call_dynamic_metadata(&empty_trampoline)
            .expect("empty-id non-panicking metadata must not be confused with a panic");
        assert!(empty_meta.id.is_empty());
        assert_eq!(empty_meta.api_version, 0);
        assert_eq!(empty_meta.description, "legitimate non-panic empty id");
        let pm = PluginManager::new();
        let val_err = pm.validate_new_plugin(&empty_meta).unwrap_err();
        assert!(val_err.to_string().contains("id must not be empty"));

        // 3. Normal metadata cloning + anyhow::Error chain transfer via borrowed callbacks.
        struct NormalAndErrPlugin;
        impl Plugin for NormalAndErrPlugin {
            fn metadata(&self) -> PluginMetadata {
                PluginMetadata {
                    id: "sample-dyn".to_string(),
                    name: "Sample Dynamic".to_string(),
                    version: "2.1.0".to_string(),
                    authors: vec!["Alice".to_string(), "Bob".to_string()],
                    description: "Callback-cloned metadata".to_string(),
                    dependencies: vec!["core-dep".to_string()],
                    api_version: PLUGIN_API_VERSION,
                }
            }
            fn on_load(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                Ok(())
            }
            fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                Err(anyhow!("root cause")).context("outer enable failure")
            }
            fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                bail!("clean disable failure")
            }
        }
        let ok_trampoline = DynamicPluginTrampoline::new(NormalAndErrPlugin);
        let cloned_meta = call_dynamic_metadata(&ok_trampoline).unwrap();
        assert_eq!(cloned_meta.id, "sample-dyn");
        assert_eq!(cloned_meta.name, "Sample Dynamic");
        assert_eq!(cloned_meta.version, "2.1.0");
        assert_eq!(cloned_meta.authors, vec!["Alice", "Bob"]);
        assert_eq!(cloned_meta.description, "Callback-cloned metadata");
        assert_eq!(cloned_meta.dependencies, vec!["core-dep"]);
        assert_eq!(cloned_meta.api_version, PLUGIN_API_VERSION);

        assert!(call_dynamic_lifecycle("on_load", |on_err, on_panic| {
            ok_trampoline.on_load_erased(&ctx, on_err, on_panic)
        })
        .is_ok());

        let enable_err = call_dynamic_lifecycle("on_enable", |on_err, on_panic| {
            ok_trampoline.on_enable_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string();
        assert!(enable_err.contains("outer enable failure"), "{enable_err}");
        assert!(enable_err.contains("root cause"), "{enable_err}");

        let disable_err = call_dynamic_lifecycle("on_disable", |on_err, on_panic| {
            ok_trampoline.on_disable_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string();
        assert!(disable_err.contains("clean disable failure"), "{disable_err}");
    }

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
    fn dynamic_plugin_trampoline_contains_drop_bomb() {
        struct DropBombPlugin;
        impl Plugin for DropBombPlugin {
            fn metadata(&self) -> PluginMetadata {
                std::panic::panic_any(DropBomb)
            }
            fn on_load(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                std::panic::panic_any(DropBomb)
            }
            fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                std::panic::panic_any(DropBomb)
            }
            fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
                std::panic::panic_any(DropBomb)
            }
        }

        let server: Arc<dyn ServerHandle> = Arc::new(MockServerHandle::new());
        let ctx = PluginContext {
            plugin_id: "bomb".to_string(),
            data_dir: PathBuf::from("."),
            server: Arc::clone(&server),
            events: Arc::new(EventBus::new()),
            commands: Arc::new(CommandRegistry::new()),
            scheduler: Arc::new(TaskScheduler::new()),
            permissions: Arc::new(DefaultPermissionManager::new()),
            bungee: BungeeApi::new(server),
            services: Arc::new(ServiceRegistry::new()),
        };

        let trampoline = DynamicPluginTrampoline::new(DropBombPlugin);
        let meta_err = call_dynamic_metadata(&trampoline).unwrap_err();
        assert!(
            meta_err.to_string().contains("non-string panic payload"),
            "unexpected metadata error: {meta_err}"
        );
        assert!(call_dynamic_lifecycle("on_load", |on_err, on_panic| {
            trampoline.on_load_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string()
        .contains("non-string panic payload"));
        assert!(call_dynamic_lifecycle("on_enable", |on_err, on_panic| {
            trampoline.on_enable_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string()
        .contains("non-string panic payload"));
        assert!(call_dynamic_lifecycle("on_disable", |on_err, on_panic| {
            trampoline.on_disable_erased(&ctx, on_err, on_panic)
        })
        .unwrap_err()
        .to_string()
        .contains("non-string panic payload"));
    }

    static PANIC_IN_DEFAULT: AtomicBool = AtomicBool::new(false);
    static PANIC_IN_DROP: AtomicBool = AtomicBool::new(false);
    static DROP_BOMB_IN_DEFAULT: AtomicBool = AtomicBool::new(false);
    static DROP_BOMB_IN_DROP: AtomicBool = AtomicBool::new(false);

    struct ConfigurablePanicPlugin;
    impl Default for ConfigurablePanicPlugin {
        fn default() -> Self {
            if DROP_BOMB_IN_DEFAULT.load(Ordering::SeqCst) {
                std::panic::panic_any(DropBomb);
            }
            if PANIC_IN_DEFAULT.load(Ordering::SeqCst) {
                panic!("default constructor boom");
            }
            Self
        }
    }
    impl Drop for ConfigurablePanicPlugin {
        fn drop(&mut self) {
            if DROP_BOMB_IN_DROP.load(Ordering::SeqCst) {
                std::panic::panic_any(DropBomb);
            }
            if PANIC_IN_DROP.load(Ordering::SeqCst) {
                panic!("drop boom");
            }
        }
    }
    impl Plugin for ConfigurablePanicPlugin {
        fn metadata(&self) -> PluginMetadata {
            PluginMetadata {
                id: "cfg-panic".to_string(),
                name: "CfgPanic".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                description: String::new(),
                dependencies: vec![],
                api_version: PLUGIN_API_VERSION,
            }
        }
        fn on_enable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
            Ok(())
        }
    }

    mod exported {
        use super::ConfigurablePanicPlugin;
        crate::declare_plugin!(ConfigurablePanicPlugin);
    }

    #[test]
    fn declare_plugin_macro_catches_panics_in_create_and_destroy_and_exports_fingerprint() {
        assert_eq!(exported::a05777mc_plugin_api_version(), PLUGIN_API_VERSION);
        let slice = exported::a05777mc_plugin_abi_fingerprint();
        assert!(!slice.ptr.is_null());
        let fp = unsafe { std::str::from_utf8(std::slice::from_raw_parts(slice.ptr, slice.len)) }
            .unwrap();
        assert_eq!(fp, PLUGIN_ABI_FINGERPRINT);

        // Panicking Default::default() returns null without unwinding across extern "C".
        PANIC_IN_DEFAULT.store(true, Ordering::SeqCst);
        let null_ptr = exported::a05777mc_create_plugin();
        assert!(null_ptr.is_null());

        // Normal create + panicking Drop does not unwind across extern "C".
        PANIC_IN_DEFAULT.store(false, Ordering::SeqCst);
        PANIC_IN_DROP.store(true, Ordering::SeqCst);
        let raw = exported::a05777mc_create_plugin();
        assert!(!raw.is_null());
        exported::a05777mc_destroy_plugin(raw);
        PANIC_IN_DROP.store(false, Ordering::SeqCst);

        // DropBomb in Default::default() returns null without unwinding across extern "C".
        DROP_BOMB_IN_DEFAULT.store(true, Ordering::SeqCst);
        let bomb_null = exported::a05777mc_create_plugin();
        assert!(bomb_null.is_null());
        DROP_BOMB_IN_DEFAULT.store(false, Ordering::SeqCst);

        // Normal create + DropBomb in Drop does not unwind across extern "C".
        DROP_BOMB_IN_DROP.store(true, Ordering::SeqCst);
        let raw_bomb = exported::a05777mc_create_plugin();
        assert!(!raw_bomb.is_null());
        exported::a05777mc_destroy_plugin(raw_bomb);
        DROP_BOMB_IN_DROP.store(false, Ordering::SeqCst);
    }

    #[test]
    fn load_dynamic_file_rejects_mismatched_abi_fingerprint_before_create() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("bad_abi.rs");
        let lib_path = dir.path().join(format!(
            "{}bad_abi.{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_EXTENSION
        ));

        let src = format!(
            r#"
#[repr(C)]
pub struct PluginAbiSlice {{
    pub ptr: *const u8,
    pub len: usize,
}}

#[no_mangle]
pub extern "C" fn a05777mc_plugin_api_version() -> u32 {{
    {api_ver}
}}

#[no_mangle]
pub extern "C" fn a05777mc_plugin_abi_fingerprint() -> PluginAbiSlice {{
    const FP: &[u8] = b"0.0.0|wrong-target|wrong-profile|rustc 0.0.0";
    PluginAbiSlice {{
        ptr: FP.as_ptr(),
        len: FP.len(),
    }}
}}

#[no_mangle]
pub extern "C" fn a05777mc_create_plugin() -> *mut std::ffi::c_void {{
    std::process::abort();
}}

#[no_mangle]
pub extern "C" fn a05777mc_destroy_plugin(_ptr: *mut std::ffi::c_void) {{}}
"#,
            api_ver = PLUGIN_API_VERSION
        );
        std::fs::write(&src_path, src).unwrap();

        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let status = std::process::Command::new(&rustc)
            .args(["--crate-type", "cdylib", "-o"])
            .arg(&lib_path)
            .arg(&src_path)
            .status()
            .expect("invoke rustc to build mismatched-ABI cdylib fixture");
        assert!(status.success(), "rustc failed to build cdylib fixture");

        let mut pm = PluginManager::new();
        let err = pm.load_dynamic_file(&lib_path).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("ABI fingerprint mismatch"),
            "expected ABI fingerprint mismatch error, got: {msg}"
        );
        assert!(pm.loaded_metadata().is_empty());
    }
}
