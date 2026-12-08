//! Core plugin trait, metadata descriptor, API version constant, and [`PluginContext`].

use crate::bungee_api::BungeeApi;
use crate::command::{CommandHandler, CommandRegistry};
use crate::event::{Event, EventBus, EventPriority, ListenerId};
use crate::permission::PermissionProvider;
use crate::scheduler::{TaskId, TaskScheduler};
use crate::server_api::ServerHandle;
use crate::services::ServiceRegistry;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// Plugin ABI / API version checked when loading static and dynamic plugins.
pub const PLUGIN_API_VERSION: u32 = 1;

/// Compile-time ABI fingerprint (`pkg_version|target|profile|rustc_version`) verified before
/// instantiating dynamically loaded (`cdylib`) plugins to prevent mismatched-ABI UB.
pub const PLUGIN_ABI_FINGERPRINT: &str = env!("RUSTMC_ABI_FINGERPRINT");

/// Descriptive metadata and dependency list declared by a [`Plugin`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PluginMetadata {
    pub id: String,
    pub name: String,
    pub version: String,
    pub authors: Vec<String>,
    pub description: String,
    pub dependencies: Vec<String>,
    pub api_version: u32,
}

/// Entry-point trait implemented by every RustMC plugin.
pub trait Plugin: Send + Sync {
    /// Returns this plugin's metadata and declared dependencies.
    fn metadata(&self) -> PluginMetadata;

    /// Called after all plugins are discovered and ordered, before [`Plugin::on_enable`].
    fn on_load(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        Ok(())
    }

    /// Called when the plugin is enabled. Register listeners, commands, and tasks here.
    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()>;

    /// Called when the server shuts down or the plugin is disabled.
    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Capabilities and handles provided to a plugin during its lifecycle.
#[derive(Clone)]
pub struct PluginContext {
    pub plugin_id: String,
    pub data_dir: PathBuf,
    pub server: Arc<dyn ServerHandle>,
    pub events: Arc<EventBus>,
    pub commands: Arc<CommandRegistry>,
    pub scheduler: Arc<TaskScheduler>,
    pub permissions: Arc<dyn PermissionProvider>,
    pub bungee: BungeeApi,
    pub services: Arc<ServiceRegistry>,
}

impl PluginContext {
    /// Registers an event listener scoped to this plugin on [`EventBus`].
    pub fn register_listener<E, F>(&self, priority: EventPriority, handler: F) -> ListenerId
    where
        E: Event,
        F: Fn(&mut E) + Send + Sync + 'static,
    {
        self.events.register(&self.plugin_id, priority, handler)
    }

    /// Registers a command handler scoped to this plugin on [`CommandRegistry`].
    pub fn register_command(&self, handler: Arc<dyn CommandHandler>) {
        self.commands.register(&self.plugin_id, handler);
    }

    /// Schedules a one-shot task scoped to this plugin after `delay_ticks`.
    pub fn schedule_later<F>(&self, delay_ticks: u64, task: F) -> TaskId
    where
        F: FnOnce(&dyn ServerHandle) + Send + 'static,
    {
        self.scheduler.run_later(&self.plugin_id, delay_ticks, task)
    }

    /// Schedules a repeating timer task scoped to this plugin.
    pub fn schedule_timer<F>(&self, delay_ticks: u64, period_ticks: u64, task: F) -> TaskId
    where
        F: FnMut(&dyn ServerHandle) + Send + 'static,
    {
        self.scheduler
            .run_timer(&self.plugin_id, delay_ticks, period_ticks, task)
    }
}
