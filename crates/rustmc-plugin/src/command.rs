//! Command registration, dispatching, permission checking, and tab completion.

use crate::bungee_api::BungeeApi;
use crate::permission::PermissionProvider;
use crate::server_api::ServerHandle;
use crate::services::ServiceRegistry;
use parking_lot::RwLock;
use rustmc_types::ChatComponent;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Origin of a command invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandSender {
    Console,
    Player { uuid: Uuid, name: String },
}

impl CommandSender {
    /// Returns `"CONSOLE"` for console or the player's username.
    pub fn name(&self) -> &str {
        match self {
            Self::Console => "CONSOLE",
            Self::Player { name, .. } => name,
        }
    }

    /// Returns `Some(uuid)` for a player sender, or `None` for console.
    pub fn uuid(&self) -> Option<Uuid> {
        match self {
            Self::Console => None,
            Self::Player { uuid, .. } => Some(*uuid),
        }
    }

    /// Returns `true` if the sender is the server console.
    pub fn is_console(&self) -> bool {
        matches!(self, Self::Console)
    }
}

/// Declarative metadata describing a registered command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSpec {
    pub name: String,
    pub aliases: Vec<String>,
    pub description: String,
    pub usage: String,
    pub permission: Option<String>,
}

/// Execution and tab-completion context passed to a [`CommandHandler`].
pub struct CommandContext {
    pub sender: CommandSender,
    pub label: String,
    pub args: Vec<String>,
    pub server: Arc<dyn ServerHandle>,
    pub bungee: BungeeApi,
    pub permissions: Arc<dyn PermissionProvider>,
    pub services: Arc<ServiceRegistry>,
}

impl CommandContext {
    /// Sends a [`ChatComponent`] reply back to the invoking player or console.
    pub fn reply(&self, msg: ChatComponent) {
        match &self.sender {
            CommandSender::Console => self.server.send_console_message(msg),
            CommandSender::Player { uuid, .. } => {
                let _ = self.server.send_message(*uuid, msg);
            }
        }
    }
}

/// Handler trait implemented by plugin commands.
pub trait CommandHandler: Send + Sync {
    /// Returns the command's [`CommandSpec`].
    fn spec(&self) -> CommandSpec;

    /// Executes the command with the parsed [`CommandContext`].
    fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()>;

    /// Returns tab-completion suggestions for the current arguments.
    fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
        Vec::new()
    }
}

/// Outcome of dispatching a command line through [`CommandRegistry`].
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum CommandDispatchResult {
    Executed,
    UnknownCommand(String),
    NoPermission(String),
    Error(String),
}

type SpecErasedFn = unsafe fn(*const (), &mut dyn FnMut(&str)) -> Option<CommandSpec>;
type ExecuteErasedFn =
    unsafe fn(*const (), &CommandContext, &mut dyn FnMut(&str), &mut dyn FnMut(&str)) -> bool;
type TabCompleteErasedFn =
    unsafe fn(*const (), &CommandContext, &mut dyn FnMut(&str)) -> Vec<String>;
type DropErasedFn = unsafe fn(*mut (), &mut dyn FnMut(&str));

/// Type-erased command handler whose allocation, method invocations, and destruction all run
/// inside the registering DSO with panics contained so unwinding never crosses a `cdylib`
/// boundary and `ArcInner` is always freed in the registering DSO's allocator.
struct ErasedCommandHandler {
    data: *mut (),
    spec_fn: SpecErasedFn,
    execute_fn: ExecuteErasedFn,
    tab_complete_fn: TabCompleteErasedFn,
    drop_fn: DropErasedFn,
}

// SAFETY: Constructed exclusively from `Arc<dyn CommandHandler>` where `CommandHandler: Send + Sync`.
unsafe impl Send for ErasedCommandHandler {}
// SAFETY: Same invariant as `Send`.
unsafe impl Sync for ErasedCommandHandler {}

impl ErasedCommandHandler {
    fn new(handler: Arc<dyn CommandHandler>) -> Self {
        unsafe fn spec_erased(
            data: *const (),
            on_panic: &mut dyn FnMut(&str),
        ) -> Option<CommandSpec> {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<Arc<dyn CommandHandler>>() };
                handler.spec()
            })) {
                Ok(spec) => Some(spec),
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    None
                }
            }
        }

        unsafe fn execute_erased(
            data: *const (),
            ctx: &CommandContext,
            on_err: &mut dyn FnMut(&str),
            on_panic: &mut dyn FnMut(&str),
        ) -> bool {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<Arc<dyn CommandHandler>>() };
                handler.execute(ctx)
            })) {
                Ok(Ok(())) => true,
                Ok(Err(err)) => {
                    let msg = err.to_string();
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

        unsafe fn tab_complete_erased(
            data: *const (),
            ctx: &CommandContext,
            on_panic: &mut dyn FnMut(&str),
        ) -> Vec<String> {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<Arc<dyn CommandHandler>>() };
                handler.tab_complete(ctx)
            })) {
                Ok(completions) => completions,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    Vec::new()
                }
            }
        }

        unsafe fn drop_erased(data: *mut (), on_panic: &mut dyn FnMut(&str)) {
            if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(data.cast::<Arc<dyn CommandHandler>>()));
            })) {
                let msg = crate::panic_payload_to_string(payload);
                on_panic(&msg);
            }
        }

        let data = Box::into_raw(Box::new(handler)).cast::<()>();
        Self {
            data,
            spec_fn: spec_erased,
            execute_fn: execute_erased,
            tab_complete_fn: tab_complete_erased,
            drop_fn: drop_erased,
        }
    }

    fn spec(&self, on_panic: &mut dyn FnMut(&str)) -> Option<CommandSpec> {
        unsafe { (self.spec_fn)(self.data, on_panic) }
    }

    fn execute(
        &self,
        ctx: &CommandContext,
        on_err: &mut dyn FnMut(&str),
        on_panic: &mut dyn FnMut(&str),
    ) -> bool {
        unsafe { (self.execute_fn)(self.data, ctx, on_err, on_panic) }
    }

    fn tab_complete(&self, ctx: &CommandContext, on_panic: &mut dyn FnMut(&str)) -> Vec<String> {
        unsafe { (self.tab_complete_fn)(self.data, ctx, on_panic) }
    }
}

impl Drop for ErasedCommandHandler {
    fn drop(&mut self) {
        if !self.data.is_null() {
            let data = std::mem::replace(&mut self.data, std::ptr::null_mut());
            unsafe {
                (self.drop_fn)(data, &mut |msg| {
                    tracing::error!(panic = %msg, "command handler destructor panicked during drop");
                });
            }
        }
    }
}

struct RegisteredCommand {
    plugin_id: String,
    seq: u64,
    spec: CommandSpec,
    plugin_in_flight: Arc<AtomicUsize>,
    handler: Arc<ErasedCommandHandler>,
}

#[derive(Default)]
struct RegistryState {
    commands: HashMap<String, RegisteredCommand>,
    aliases: HashMap<String, String>,
    plugin_in_flight: HashMap<String, Arc<AtomicUsize>>,
}

impl RegistryState {
    /// Deterministically rebuilds the alias lookup map from all currently registered commands
    /// ordered by registration sequence (oldest to newest), restoring aliases when an overriding
    /// plugin unregisters or re-registers without that alias.
    fn rebuild_aliases(&mut self) {
        self.aliases.clear();
        let mut ordered: Vec<(&String, &RegisteredCommand)> = self.commands.iter().collect();
        ordered.sort_by_key(|(_, entry)| entry.seq);
        for (primary, entry) in ordered {
            for alias in &entry.spec.aliases {
                self.aliases.insert(alias.clone(), primary.clone());
            }
        }
    }
}

/// Host-owned vtable backend for [`CommandRegistry`] so every `parking_lot` lock, map mutation,
/// and callback drain executes inside the host binary's single `parking_lot_core` and allocator.
trait CommandRegistryBackend: Send + Sync {
    fn register(&self, plugin_id: &str, handler: ErasedCommandHandler);

    fn unregister_plugin(&self, plugin_id: &str) -> usize;

    fn clear(&self);

    fn dispatch(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
        services: Option<Arc<ServiceRegistry>>,
    ) -> CommandDispatchResult;

    fn tab_complete(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
        services: Option<Arc<ServiceRegistry>>,
    ) -> Vec<String>;

    fn list_commands(&self) -> Vec<CommandSpec>;
}

struct HostCommandRegistryBackend {
    next_seq: AtomicU64,
    state: RwLock<RegistryState>,
    default_services: Arc<ServiceRegistry>,
    total_in_flight: AtomicUsize,
    drain: crate::DrainGate,
}

impl HostCommandRegistryBackend {
    fn new(default_services: Arc<ServiceRegistry>) -> Self {
        Self {
            next_seq: AtomicU64::new(0),
            state: RwLock::new(RegistryState::default()),
            default_services,
            total_in_flight: AtomicUsize::new(0),
            drain: crate::DrainGate::new(),
        }
    }

    fn resolve_command<'a>(&'a self, label: &str) -> Option<(CommandSpec, CommandInFlightGuard<'a>)> {
        let lookup = label.to_ascii_lowercase();
        let state = self.state.read();
        let primary = if state.commands.contains_key(&lookup) {
            Some(lookup)
        } else {
            state.aliases.get(&lookup).cloned()
        };
        let entry = primary.and_then(|key| state.commands.get(&key))?;
        entry.plugin_in_flight.fetch_add(1, Ordering::SeqCst);
        self.total_in_flight.fetch_add(1, Ordering::SeqCst);
        crate::track_held_counter(&entry.plugin_in_flight);
        crate::track_held_counter(&self.total_in_flight);
        let spec = entry.spec.clone();
        let guard = CommandInFlightGuard {
            backend: self,
            plugin_counter: Arc::clone(&entry.plugin_in_flight),
            handler: Some(Arc::clone(&entry.handler)),
        };
        Some((spec, guard))
    }
}

struct CommandInFlightGuard<'a> {
    backend: &'a HostCommandRegistryBackend,
    plugin_counter: Arc<AtomicUsize>,
    handler: Option<Arc<ErasedCommandHandler>>,
}

impl CommandInFlightGuard<'_> {
    fn handler(&self) -> &ErasedCommandHandler {
        self.handler
            .as_deref()
            .expect("handler alive until CommandInFlightGuard drops")
    }
}

impl Drop for CommandInFlightGuard<'_> {
    fn drop(&mut self) {
        // `ErasedCommandHandler::drop` catches panics and deallocates in the registering DSO.
        drop(self.handler.take());
        self.plugin_counter.fetch_sub(1, Ordering::SeqCst);
        self.backend.total_in_flight.fetch_sub(1, Ordering::SeqCst);
        crate::untrack_held_counter(&self.plugin_counter);
        crate::untrack_held_counter(&self.backend.total_in_flight);
        self.backend.drain.notify_if_waiters();
    }
}

impl CommandRegistryBackend for HostCommandRegistryBackend {
    fn register(&self, plugin_id: &str, handler: ErasedCommandHandler) {
        let Some(mut spec) = handler.spec(&mut |msg| {
            tracing::error!(
                plugin_id = %plugin_id,
                panic = %msg,
                "command handler panicked in spec()"
            );
        }) else {
            return;
        };

        let primary = spec.name.trim().to_ascii_lowercase();
        if primary.is_empty() {
            return;
        }
        spec.name = primary.clone();

        let mut normalized_aliases = Vec::new();
        for alias in &spec.aliases {
            let alias_key = alias.trim().to_ascii_lowercase();
            if !alias_key.is_empty()
                && alias_key != primary
                && !normalized_aliases.contains(&alias_key)
            {
                normalized_aliases.push(alias_key);
            }
        }
        spec.aliases = normalized_aliases;

        let plugin_id_owned = plugin_id.to_owned();
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let handler = Arc::new(handler);

        let replaced = {
            let mut state = self.state.write();
            if let Some(existing) = state.commands.get(&primary) {
                if existing.plugin_id != plugin_id_owned {
                    tracing::warn!(
                        command = %primary,
                        previous_plugin = %existing.plugin_id,
                        new_plugin = %plugin_id_owned,
                        is_core_command = existing.plugin_id == "rustmc",
                        "plugin overwrote existing command registration"
                    );
                }
            }

            let plugin_in_flight = Arc::clone(
                state
                    .plugin_in_flight
                    .entry(plugin_id_owned.clone())
                    .or_insert_with(|| Arc::new(AtomicUsize::new(0))),
            );
            let old = state.commands.insert(
                primary,
                RegisteredCommand {
                    plugin_id: plugin_id_owned,
                    seq,
                    spec,
                    plugin_in_flight,
                    handler,
                },
            );
            state.rebuild_aliases();
            old
        };

        // Drop any replaced handler OUTSIDE the registry write lock.
        drop(replaced);
    }

    fn unregister_plugin(&self, plugin_id: &str) -> usize {
        let (removed, plugin_counter): (Vec<RegisteredCommand>, Option<Arc<AtomicUsize>>) = {
            let mut state = self.state.write();
            let keys_to_remove: Vec<String> = state
                .commands
                .iter()
                .filter(|(_, entry)| entry.plugin_id == plugin_id)
                .map(|(name, _)| name.clone())
                .collect();

            let mut extracted = Vec::with_capacity(keys_to_remove.len());
            for key in keys_to_remove {
                if let Some(entry) = state.commands.remove(&key) {
                    extracted.push(entry);
                }
            }
            if !extracted.is_empty() {
                state.rebuild_aliases();
            }
            let counter = state.plugin_in_flight.get(plugin_id).cloned();
            (extracted, counter)
        };

        if let Some(counter) = plugin_counter {
            self.drain.wait_until_zero(&counter);
        }
        let count = removed.len();
        // Drop removed handlers OUTSIDE the registry write lock.
        drop(removed);
        count
    }

    fn clear(&self) {
        let drained = {
            let mut state = self.state.write();
            let commands = std::mem::take(&mut state.commands);
            state.aliases.clear();
            // Retain non-zero `plugin_in_flight` counters while draining so concurrent
            // `unregister_plugin(id)` calls still wait for in-flight commands of `id`.
            state
                .plugin_in_flight
                .retain(|_, c| c.load(Ordering::SeqCst) > 0);
            commands
        };
        self.drain.wait_until_zero(&self.total_in_flight);
        drop(drained);
        self.state
            .write()
            .plugin_in_flight
            .retain(|_, c| c.load(Ordering::SeqCst) > 0);
    }

    fn dispatch(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
        services: Option<Arc<ServiceRegistry>>,
    ) -> CommandDispatchResult {
        let trimmed = raw_line.trim();
        let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim_start();
        if stripped.is_empty() {
            return CommandDispatchResult::UnknownCommand(String::new());
        }

        let mut parts = stripped.split_whitespace();
        let label = parts.next().unwrap_or_default();
        let args: Vec<String> = parts.map(str::to_owned).collect();

        let Some((spec, in_flight_guard)) = self.resolve_command(label) else {
            return CommandDispatchResult::UnknownCommand(label.to_string());
        };

        if let Some(ref required_perm) = spec.permission {
            if !permissions.has_permission(&sender, required_perm) {
                return CommandDispatchResult::NoPermission(required_perm.clone());
            }
        }

        let ctx = CommandContext {
            sender,
            label: label.to_string(),
            args,
            server,
            bungee,
            permissions,
            services: services.unwrap_or_else(|| Arc::clone(&self.default_services)),
        };

        let mut err_msg: Option<String> = None;
        let mut panic_msg: Option<String> = None;
        let ok = in_flight_guard.handler().execute(
            &ctx,
            &mut |msg| err_msg = Some(msg.to_owned()),
            &mut |msg| panic_msg = Some(msg.to_owned()),
        );
        if ok {
            CommandDispatchResult::Executed
        } else if let Some(msg) = panic_msg {
            tracing::error!(
                command = %spec.name,
                label = %label,
                panic = %msg,
                "command handler panicked during execute"
            );
            CommandDispatchResult::Error(format!("command panicked: {msg}"))
        } else {
            CommandDispatchResult::Error(err_msg.unwrap_or_else(|| "command failed".to_string()))
        }
    }

    fn tab_complete(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
        services: Option<Arc<ServiceRegistry>>,
    ) -> Vec<String> {
        let trimmed_start = raw_line.trim_start();
        let stripped = trimmed_start
            .strip_prefix('/')
            .unwrap_or(trimmed_start);

        let has_trailing_space = stripped.ends_with(char::is_whitespace);
        let tokens: Vec<&str> = stripped.split_whitespace().collect();

        // Completing the command label itself when there are 0 tokens or 1 token without trailing space.
        if tokens.is_empty() || (tokens.len() == 1 && !has_trailing_space) {
            let prefix = tokens.first().copied().unwrap_or("").to_ascii_lowercase();
            // Snapshot candidates while holding the read lock, then drop the lock BEFORE
            // calling `permissions.has_permission(...)`.
            let snapshot: Vec<(String, Option<String>)> = {
                let state = self.state.read();
                let mut items = Vec::new();
                for (name, entry) in &state.commands {
                    if name.starts_with(&prefix) {
                        items.push((entry.spec.name.clone(), entry.spec.permission.clone()));
                    }
                }
                for (alias, primary) in &state.aliases {
                    if state.commands.contains_key(alias) {
                        continue;
                    }
                    if alias.starts_with(&prefix) {
                        if let Some(entry) = state.commands.get(primary) {
                            items.push((alias.clone(), entry.spec.permission.clone()));
                        }
                    }
                }
                items
            };

            let mut candidates = BTreeSet::new();
            for (candidate, perm) in snapshot {
                let permitted = perm
                    .as_deref()
                    .is_none_or(|p| permissions.has_permission(&sender, p));
                if permitted {
                    candidates.insert(candidate);
                }
            }
            return candidates.into_iter().collect();
        }

        let label = tokens[0];
        let mut args: Vec<String> = tokens[1..].iter().map(|s| (*s).to_owned()).collect();
        if has_trailing_space {
            args.push(String::new());
        }

        let Some((spec, in_flight_guard)) = self.resolve_command(label) else {
            return Vec::new();
        };

        if let Some(ref required_perm) = spec.permission {
            if !permissions.has_permission(&sender, required_perm) {
                return Vec::new();
            }
        }

        let ctx = CommandContext {
            sender,
            label: label.to_string(),
            args,
            server,
            bungee,
            permissions,
            services: services.unwrap_or_else(|| Arc::clone(&self.default_services)),
        };

        in_flight_guard.handler().tab_complete(&ctx, &mut |msg| {
            tracing::error!(
                command = %spec.name,
                label = %label,
                panic = %msg,
                "command handler panicked during tab_complete"
            );
        })
    }

    fn list_commands(&self) -> Vec<CommandSpec> {
        let state = self.state.read();
        let mut specs: Vec<CommandSpec> = state.commands.values().map(|c| c.spec.clone()).collect();
        specs.sort_by(|a, b| a.name.cmp(&b.name));
        specs
    }
}

/// Thread-safe registry mapping command names and aliases to plugin [`CommandHandler`]s.
///
/// Internally delegates all locking, storage, and in-flight handler draining through a host-owned
/// trait-object backend so dynamically loaded `cdylib` plugins never touch a separate
/// `parking_lot_core` lock table or host container allocator.
pub struct CommandRegistry {
    backend: Arc<dyn CommandRegistryBackend>,
}

impl Default for CommandRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandRegistry {
    /// Creates an empty [`CommandRegistry`] with a fresh [`ServiceRegistry`].
    pub fn new() -> Self {
        Self::with_services(Arc::new(ServiceRegistry::new()))
    }

    /// Creates an empty [`CommandRegistry`] bound to a shared [`ServiceRegistry`].
    pub fn with_services(services: Arc<ServiceRegistry>) -> Self {
        Self {
            backend: Arc::new(HostCommandRegistryBackend::new(services)),
        }
    }

    /// Registers a command owned by `plugin_id`.
    ///
    /// Normalizes `spec.name` and `spec.aliases` to trimmed lowercase and replaces any prior
    /// registration with the same primary command name.
    pub fn register(&self, plugin_id: impl Into<String>, handler: Arc<dyn CommandHandler>) {
        let plugin_id = plugin_id.into();
        let erased = ErasedCommandHandler::new(handler);
        self.backend.register(&plugin_id, erased);
    }

    /// Unregisters all commands and aliases belonging to `plugin_id`, restoring overwritten
    /// aliases to remaining command owners. Returns the count removed.
    pub fn unregister_plugin(&self, plugin_id: &str) -> usize {
        self.backend.unregister_plugin(plugin_id)
    }

    /// Removes all registered commands and drains in-flight command invocations on other threads.
    pub fn clear(&self) {
        self.backend.clear();
    }

    /// Parses `raw_line` (with or without leading `'/'`), checks permissions, and runs the command.
    pub fn dispatch(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
    ) -> CommandDispatchResult {
        self.backend
            .dispatch(sender, raw_line, server, permissions, bungee, None)
    }

    /// Dispatches a command line using an explicit [`ServiceRegistry`].
    pub fn dispatch_with_services(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
        services: Arc<ServiceRegistry>,
    ) -> CommandDispatchResult {
        self.backend
            .dispatch(sender, raw_line, server, permissions, bungee, Some(services))
    }

    /// Computes tab completions for `raw_line` (either command names or command arguments).
    pub fn tab_complete(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
    ) -> Vec<String> {
        self.backend
            .tab_complete(sender, raw_line, server, permissions, bungee, None)
    }

    /// Computes tab completions using an explicit [`ServiceRegistry`].
    pub fn tab_complete_with_services(
        &self,
        sender: CommandSender,
        raw_line: &str,
        server: Arc<dyn ServerHandle>,
        permissions: Arc<dyn PermissionProvider>,
        bungee: BungeeApi,
        services: Arc<ServiceRegistry>,
    ) -> Vec<String> {
        self.backend
            .tab_complete(sender, raw_line, server, permissions, bungee, Some(services))
    }

    /// Returns all registered [`CommandSpec`]s sorted alphabetically by command name.
    pub fn list_commands(&self) -> Vec<CommandSpec> {
        self.backend.list_commands()
    }
}
