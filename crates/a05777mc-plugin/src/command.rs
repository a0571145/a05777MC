//! Command registration, dispatching, permission checking, and tab completion.

use crate::bungee_api::BungeeApi;
use crate::permission::PermissionProvider;
use crate::server_api::ServerHandle;
use crate::services::ServiceRegistry;
use parking_lot::RwLock;
use a05777mc_types::ChatComponent;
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

/// Borrowed-field sink passed across the `cdylib` command boundary so [`CommandSpec`] is
/// constructed in the host's heap while the plugin's [`CommandSpec`] is dropped inside the
/// registering DSO's allocator.
trait CommandSpecSink {
    fn set_fields(&mut self, name: &str, description: &str, usage: &str, permission: Option<&str>);
    fn push_alias(&mut self, alias: &str);
}

type SpecErasedFn = unsafe fn(*const (), &mut dyn CommandSpecSink, &mut dyn FnMut(&str)) -> bool;
type ExecuteErasedFn =
    unsafe fn(*const (), &CommandContext, &mut dyn FnMut(&str), &mut dyn FnMut(&str)) -> bool;
type TabCompleteErasedFn =
    unsafe fn(*const (), &CommandContext, &mut dyn FnMut(&str), &mut dyn FnMut(&str));
type DropErasedFn = unsafe fn(*mut (), &mut dyn FnMut(&str));

/// Type-erased command handler whose allocation, method invocations, and destruction all run
/// inside the registering DSO with panics contained so unwinding never crosses a `cdylib`
/// boundary and `ArcInner`, [`CommandSpec`], [`anyhow::Error`], and tab-completion `Vec<String>`
/// allocations are always freed in the registering DSO's allocator.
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
            sink: &mut dyn CommandSpecSink,
            on_panic: &mut dyn FnMut(&str),
        ) -> bool {
            let spec = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<Arc<dyn CommandHandler>>() };
                handler.spec()
            })) {
                Ok(spec) => spec,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    return false;
                }
            };
            sink.set_fields(
                &spec.name,
                &spec.description,
                &spec.usage,
                spec.permission.as_deref(),
            );
            for alias in &spec.aliases {
                sink.push_alias(alias);
            }
            // Drop registering-DSO `CommandSpec` inside the registering DSO.
            drop(spec);
            true
        }

        unsafe fn execute_erased(
            data: *const (),
            ctx: &CommandContext,
            on_err: &mut dyn FnMut(&str),
            on_panic: &mut dyn FnMut(&str),
        ) -> bool {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<Arc<dyn CommandHandler>>() };
                match handler.execute(ctx) {
                    Ok(()) => Ok(()),
                    Err(err) => Err(err.to_string()),
                }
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

        unsafe fn tab_complete_erased(
            data: *const (),
            ctx: &CommandContext,
            on_item: &mut dyn FnMut(&str),
            on_panic: &mut dyn FnMut(&str),
        ) {
            let completions = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let handler = unsafe { &*data.cast::<Arc<dyn CommandHandler>>() };
                handler.tab_complete(ctx)
            })) {
                Ok(completions) => completions,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    return;
                }
            };
            for item in &completions {
                on_item(item);
            }
            // Drop registering-DSO `Vec<String>` inside the registering DSO.
            drop(completions);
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
        struct HostCommandSpecBuilder {
            populated: bool,
            spec: CommandSpec,
        }
        impl CommandSpecSink for HostCommandSpecBuilder {
            fn set_fields(
                &mut self,
                name: &str,
                description: &str,
                usage: &str,
                permission: Option<&str>,
            ) {
                self.populated = true;
                self.spec.name = name.to_owned();
                self.spec.description = description.to_owned();
                self.spec.usage = usage.to_owned();
                self.spec.permission = permission.map(str::to_owned);
            }

            fn push_alias(&mut self, alias: &str) {
                self.spec.aliases.push(alias.to_owned());
            }
        }

        let mut builder = HostCommandSpecBuilder {
            populated: false,
            spec: CommandSpec {
                name: String::new(),
                aliases: Vec::new(),
                description: String::new(),
                usage: String::new(),
                permission: None,
            },
        };
        let ok = unsafe { (self.spec_fn)(self.data, &mut builder, on_panic) };
        if ok && builder.populated {
            Some(builder.spec)
        } else {
            None
        }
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
        let mut result = Vec::new();
        unsafe {
            (self.tab_complete_fn)(
                self.data,
                ctx,
                &mut |item| result.push(item.to_owned()),
                on_panic,
            );
        }
        result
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
                        is_core_command = existing.plugin_id == "a05777mc",
                        "plugin overwrote existing command registration"
                    );
                }
            }

            let is_new_or_different_plugin_primary = state
                .commands
                .get(&primary)
                .is_none_or(|existing| existing.plugin_id != plugin_id_owned);
            if is_new_or_different_plugin_primary {
                if let Some(prev_primary) = state.aliases.get(&primary) {
                    if prev_primary != &primary {
                        let prev_plugin = state
                            .commands
                            .get(prev_primary)
                            .map_or("<unknown>", |entry| entry.plugin_id.as_str());
                        tracing::warn!(
                            alias = %primary,
                            previous_command = %prev_primary,
                            previous_plugin = %prev_plugin,
                            new_command = %primary,
                            new_plugin = %plugin_id_owned,
                            "command primary name collides with existing command alias"
                        );
                    }
                }
            }

            for alias in &spec.aliases {
                if let Some(existing) = state.commands.get(alias) {
                    tracing::warn!(
                        alias = %alias,
                        previous_command = %existing.spec.name,
                        previous_plugin = %existing.plugin_id,
                        new_command = %primary,
                        new_plugin = %plugin_id_owned,
                        "command alias collides with existing primary command (primary command takes precedence)"
                    );
                }
                if let Some(prev_primary) = state.aliases.get(alias) {
                    if prev_primary != &primary {
                        let prev_plugin = state
                            .commands
                            .get(prev_primary)
                            .map_or("<unknown>", |entry| entry.plugin_id.as_str());
                        tracing::warn!(
                            alias = %alias,
                            previous_command = %prev_primary,
                            previous_plugin = %prev_plugin,
                            new_command = %primary,
                            new_plugin = %plugin_id_owned,
                            "command alias collides with existing command alias"
                        );
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permission::DefaultPermissionManager;
    use crate::server_api::testing::MockServerHandle;

    #[test]
    fn erased_command_handler_transfers_spec_errors_and_tab_completions_via_callbacks() {
        struct SampleCmd;
        impl CommandHandler for SampleCmd {
            fn spec(&self) -> CommandSpec {
                CommandSpec {
                    name: "sample".to_string(),
                    aliases: vec!["s1".to_string(), "s2".to_string()],
                    description: "Sample command".to_string(),
                    usage: "/sample <arg>".to_string(),
                    permission: Some("sample.use".to_string()),
                }
            }
            fn execute(&self, ctx: &CommandContext) -> anyhow::Result<()> {
                if ctx.args.first().map(String::as_str) == Some("err") {
                    anyhow::bail!("sample execute failure");
                }
                Ok(())
            }
            fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
                vec!["alpha".to_string(), "beta".to_string()]
            }
        }

        let erased = ErasedCommandHandler::new(Arc::new(SampleCmd));
        let mut panicked = false;
        let spec = erased.spec(&mut |_| panicked = true).unwrap();
        assert!(!panicked);
        assert_eq!(spec.name, "sample");
        assert_eq!(spec.aliases, vec!["s1", "s2"]);
        assert_eq!(spec.description, "Sample command");
        assert_eq!(spec.usage, "/sample <arg>");
        assert_eq!(spec.permission.as_deref(), Some("sample.use"));

        let server: Arc<dyn ServerHandle> = Arc::new(MockServerHandle::new());
        let ctx = CommandContext {
            sender: CommandSender::Console,
            label: "sample".to_string(),
            args: vec!["err".to_string()],
            server: Arc::clone(&server),
            bungee: BungeeApi::new(server),
            permissions: Arc::new(DefaultPermissionManager::new()),
            services: Arc::new(ServiceRegistry::new()),
        };

        let mut err_msg = None;
        let mut panic_msg = None;
        assert!(!erased.execute(
            &ctx,
            &mut |m| err_msg = Some(m.to_owned()),
            &mut |m| panic_msg = Some(m.to_owned()),
        ));
        assert_eq!(err_msg.as_deref(), Some("sample execute failure"));
        assert!(panic_msg.is_none());

        let completions = erased.tab_complete(&ctx, &mut |_| panicked = true);
        assert!(!panicked);
        assert_eq!(completions, vec!["alpha", "beta"]);
    }

    #[test]
    fn erased_command_handler_contains_drop_bomb_in_all_hooks_and_drop() {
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

        struct DropBombCmd;
        impl Drop for DropBombCmd {
            fn drop(&mut self) {
                std::panic::panic_any(DropBomb);
            }
        }
        impl CommandHandler for DropBombCmd {
            fn spec(&self) -> CommandSpec {
                std::panic::panic_any(DropBomb)
            }
            fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
                std::panic::panic_any(DropBomb)
            }
            fn tab_complete(&self, _ctx: &CommandContext) -> Vec<String> {
                std::panic::panic_any(DropBomb)
            }
        }

        let erased = ErasedCommandHandler::new(Arc::new(DropBombCmd));

        let mut spec_panic = None;
        assert!(erased.spec(&mut |m| spec_panic = Some(m.to_owned())).is_none());
        assert_eq!(spec_panic.as_deref(), Some("non-string panic payload"));

        let server: Arc<dyn ServerHandle> = Arc::new(MockServerHandle::new());
        let ctx = CommandContext {
            sender: CommandSender::Console,
            label: "bomb".to_string(),
            args: Vec::new(),
            server: Arc::clone(&server),
            bungee: BungeeApi::new(server),
            permissions: Arc::new(DefaultPermissionManager::new()),
            services: Arc::new(ServiceRegistry::new()),
        };

        let mut exec_err = None;
        let mut exec_panic = None;
        assert!(!erased.execute(
            &ctx,
            &mut |m| exec_err = Some(m.to_owned()),
            &mut |m| exec_panic = Some(m.to_owned()),
        ));
        assert!(exec_err.is_none());
        assert_eq!(exec_panic.as_deref(), Some("non-string panic payload"));

        let mut tab_panic = None;
        assert!(erased
            .tab_complete(&ctx, &mut |m| tab_panic = Some(m.to_owned()))
            .is_empty());
        assert_eq!(tab_panic.as_deref(), Some("non-string panic payload"));

        // Dropping ErasedCommandHandler runs DropBombCmd::drop inside drop_erased without unwinding.
        drop(erased);
    }

    #[test]
    fn alias_collisions_emit_tracing_warn_and_same_primary_reregister_is_silent() {
        use std::fmt::Write as _;
        use tracing::field::{Field, Visit};
        use tracing::span::{Attributes, Id, Record};
        use tracing::{Event, Level, Metadata, Subscriber};

        #[derive(Default)]
        struct FieldRecorder(String);

        impl Visit for FieldRecorder {
            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                let _ = write!(self.0, "{}={:?} ", field.name(), value);
            }

            fn record_str(&mut self, field: &Field, value: &str) {
                let _ = write!(self.0, "{}={} ", field.name(), value);
            }
        }

        struct WarnCollector {
            warnings: Arc<parking_lot::Mutex<Vec<String>>>,
        }

        impl Subscriber for WarnCollector {
            fn enabled(&self, metadata: &Metadata<'_>) -> bool {
                *metadata.level() <= Level::WARN
            }

            fn new_span(&self, _span: &Attributes<'_>) -> Id {
                Id::from_u64(1)
            }

            fn record(&self, _span: &Id, _values: &Record<'_>) {}

            fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

            fn event(&self, event: &Event<'_>) {
                if *event.metadata().level() == Level::WARN {
                    let mut recorder = FieldRecorder::default();
                    event.record(&mut recorder);
                    self.warnings.lock().push(recorder.0);
                }
            }

            fn enter(&self, _span: &Id) {}

            fn exit(&self, _span: &Id) {}
        }

        struct NamedCmd {
            name: &'static str,
            aliases: &'static [&'static str],
        }

        impl CommandHandler for NamedCmd {
            fn spec(&self) -> CommandSpec {
                CommandSpec {
                    name: self.name.to_string(),
                    aliases: self.aliases.iter().map(|s| (*s).to_string()).collect(),
                    description: String::new(),
                    usage: String::new(),
                    permission: None,
                }
            }

            fn execute(&self, _ctx: &CommandContext) -> anyhow::Result<()> {
                Ok(())
            }
        }

        let warnings = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let subscriber = WarnCollector {
            warnings: Arc::clone(&warnings),
        };

        tracing::subscriber::with_default(subscriber, || {
            let reg = CommandRegistry::new();

            // Initial registration produces no warnings.
            reg.register(
                "a05777mc-lobby",
                Arc::new(NamedCmd {
                    name: "lobby",
                    aliases: &["l", "hub"],
                }),
            );
            assert!(warnings.lock().is_empty());

            // Same plugin re-registering its own primary + aliases produces no warnings.
            reg.register(
                "a05777mc-lobby",
                Arc::new(NamedCmd {
                    name: "lobby",
                    aliases: &["l", "hub"],
                }),
            );
            assert!(warnings.lock().is_empty());

            // 1. Alias-vs-alias collision from a different primary command emits warn.
            reg.register(
                "a05777mc-auth",
                Arc::new(NamedCmd {
                    name: "login",
                    aliases: &["l"],
                }),
            );
            {
                let mut logs = warnings.lock();
                assert_eq!(logs.len(), 1, "expected 1 alias collision warning: {logs:?}");
                assert!(logs[0].contains("alias=l "));
                assert!(logs[0].contains("previous_command=lobby "));
                assert!(logs[0].contains("previous_plugin=a05777mc-lobby "));
                assert!(logs[0].contains("new_command=login "));
                assert!(logs[0].contains("new_plugin=a05777mc-auth "));
                logs.clear();
            }

            // 2. Alias-vs-primary collision (new alias matches existing primary name).
            reg.register(
                "other-plugin",
                Arc::new(NamedCmd {
                    name: "go",
                    aliases: &["lobby"],
                }),
            );
            {
                let mut logs = warnings.lock();
                assert_eq!(
                    logs.len(),
                    1,
                    "expected 1 alias-vs-primary collision warning: {logs:?}"
                );
                assert!(logs[0].contains("alias=lobby "));
                assert!(logs[0].contains("previous_command=lobby "));
                assert!(logs[0].contains("previous_plugin=a05777mc-lobby "));
                assert!(logs[0].contains("new_command=go "));
                assert!(logs[0].contains("new_plugin=other-plugin "));
                logs.clear();
            }

            // 3. Primary-vs-alias collision (new primary name matches existing alias).
            reg.register(
                "hub-plugin",
                Arc::new(NamedCmd {
                    name: "hub",
                    aliases: &[],
                }),
            );
            {
                let mut logs = warnings.lock();
                assert_eq!(
                    logs.len(),
                    1,
                    "expected 1 primary-vs-alias collision warning: {logs:?}"
                );
                assert!(logs[0].contains("alias=hub "));
                assert!(logs[0].contains("previous_command=lobby "));
                assert!(logs[0].contains("previous_plugin=a05777mc-lobby "));
                assert!(logs[0].contains("new_command=hub "));
                assert!(logs[0].contains("new_plugin=hub-plugin "));
                logs.clear();
            }
        });
    }
}
