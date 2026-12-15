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

/// Compile-time ABI fingerprint covering target triple, target env/features, build profile,
/// rustflags, workspace `Cargo.toml`/`Cargo.lock`, shared ABI crate sources (`a05777mc-plugin`,
/// `a05777mc-types`, `a05777mc-bedwars-api`), and `rustc -Vv` identity. Verified before instantiating
/// dynamically loaded (`cdylib`) plugins to prevent mismatched-ABI UB.
pub const PLUGIN_ABI_FINGERPRINT: &str = env!("A05777MC_ABI_FINGERPRINT");

/// Compile-time 128-bit FNV-1a hash helper.
pub(crate) const fn fnv1a_128(bytes: &[u8]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET_BASIS;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u128;
        hash = hash.wrapping_mul(PRIME);
        i += 1;
    }
    hash
}

/// Compile-time 128-bit FNV-1a digest of [`PLUGIN_ABI_FINGERPRINT`].
///
/// Stored by value inside cross-DSO service and event type keys so keys never hold
/// `&'static str` pointers into another DSO's `.rodata` segment.
pub const PLUGIN_ABI_FINGERPRINT_HASH: u128 = fnv1a_128(PLUGIN_ABI_FINGERPRINT.as_bytes());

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

/// Entry-point trait implemented by every a05777MC plugin.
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

    /// Registers a same-DSO-only event listener scoped to this plugin on [`EventBus`] for an
    /// arbitrary custom event type `E` without requiring `unsafe impl Event`.
    pub fn register_local_listener<E, F>(&self, priority: EventPriority, handler: F) -> ListenerId
    where
        E: std::any::Any + Send + Sync + 'static,
        F: Fn(&mut E) + Send + Sync + 'static,
    {
        self.events
            .register_local(&self.plugin_id, priority, handler)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abi_fingerprint_and_hash_are_populated_and_consistent() {
        assert!(!PLUGIN_ABI_FINGERPRINT.is_empty());
        assert_ne!(PLUGIN_ABI_FINGERPRINT_HASH, 0);
        assert_eq!(
            PLUGIN_ABI_FINGERPRINT_HASH,
            fnv1a_128(PLUGIN_ABI_FINGERPRINT.as_bytes())
        );
        assert!(
            PLUGIN_ABI_FINGERPRINT.contains("|env="),
            "fingerprint missing target_env: {PLUGIN_ABI_FINGERPRINT}"
        );
        assert!(
            PLUGIN_ABI_FINGERPRINT.contains("|cs0|") || PLUGIN_ABI_FINGERPRINT.contains("|cs1|"),
            "fingerprint missing crt-static marker (|cs0| or |cs1|): {PLUGIN_ABI_FINGERPRINT}"
        );
        assert!(
            PLUGIN_ABI_FINGERPRINT.contains("|tf="),
            "fingerprint missing target_feature hash: {PLUGIN_ABI_FINGERPRINT}"
        );
        assert!(
            PLUGIN_ABI_FINGERPRINT.contains("|rf="),
            "fingerprint missing rustflags hash: {PLUGIN_ABI_FINGERPRINT}"
        );
        assert!(
            PLUGIN_ABI_FINGERPRINT.contains("|abi="),
            "fingerprint missing abi source hash: {PLUGIN_ABI_FINGERPRINT}"
        );
        assert!(
            PLUGIN_ABI_FINGERPRINT.contains("|rvv="),
            "fingerprint missing rustc -Vv hash: {PLUGIN_ABI_FINGERPRINT}"
        );
    }
}
