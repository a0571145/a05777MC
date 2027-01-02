//! Special BedWars gameplay extension plugin (`rlib` + `cdylib`) providing:
//! - Quick Deposit (`deposit.rs`)
//! - Rush Mode (`rush.rs`: 3-layer bed protection, Tier-4 custom forge, Fast Bridge)

pub mod config;
pub mod deposit;
pub mod helpers;
pub mod rush;

pub use config::{BwAddonsConfig, DEFAULT_BWADDONS_CONFIG_PATH};

use parking_lot::RwLock;
use a05777mc_bedwars_api::BedwarsApi;
use a05777mc_plugin::{declare_plugin, Plugin, PluginContext, PluginMetadata, PLUGIN_API_VERSION};
use std::path::PathBuf;
use std::sync::Arc;

/// a05777MC Special BedWars Gameplay Extension Plugin (`id = "a05777mc-bwaddons"`).
pub struct BwAddonsPlugin {
    config: RwLock<BwAddonsConfig>,
    config_path: RwLock<Option<PathBuf>>,
    load_from_disk_on_enable: bool,
}

impl Default for BwAddonsPlugin {
    fn default() -> Self {
        let path = PathBuf::from(DEFAULT_BWADDONS_CONFIG_PATH);
        let cfg = BwAddonsConfig::load_or_default(&path).unwrap_or_default();
        Self {
            config: RwLock::new(cfg),
            config_path: RwLock::new(Some(path)),
            load_from_disk_on_enable: true,
        }
    }
}

impl BwAddonsPlugin {
    /// Creates a [`BwAddonsPlugin`] using default [`DEFAULT_BWADDONS_CONFIG_PATH`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a [`BwAddonsPlugin`] loading config from `path`.
    pub fn with_config_path(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let cfg = BwAddonsConfig::load_or_default(&path).unwrap_or_default();
        Self {
            config: RwLock::new(cfg),
            config_path: RwLock::new(Some(path)),
            load_from_disk_on_enable: true,
        }
    }

    /// Creates a [`BwAddonsPlugin`] using an explicit in-memory [`BwAddonsConfig`].
    pub fn with_config(config: BwAddonsConfig) -> Self {
        Self {
            config: RwLock::new(config.sanitized()),
            config_path: RwLock::new(None),
            load_from_disk_on_enable: false,
        }
    }

    /// Returns a snapshot of the active [`BwAddonsConfig`].
    pub fn config(&self) -> BwAddonsConfig {
        self.config.read().clone()
    }
}

impl Plugin for BwAddonsPlugin {
    fn metadata(&self) -> PluginMetadata {
        PluginMetadata {
            id: "a05777mc-bwaddons".to_string(),
            name: "BedWarsAddons".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            authors: vec!["a05777MC Contributors".to_string()],
            description: "BedWars gameplay addons including Quick Chest and Rush mode".to_string(),
            dependencies: vec!["a05777mc-bedwars".to_string()],
            api_version: PLUGIN_API_VERSION,
        }
    }

    fn on_enable(&self, ctx: &PluginContext) -> anyhow::Result<()> {
        if self.load_from_disk_on_enable {
            if let Some(path) = self.config_path.read().clone() {
                if path.is_file() {
                    let parsed = BwAddonsConfig::load_or_default(&path)?;
                    *self.config.write() = parsed;
                }
            }
        }

        let bw = ctx
            .services
            .get::<Arc<dyn BedwarsApi>>()
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "{}",
                    ctx.server.language().tr(
                        "未找到依赖服务 BedwarsApi，无法启用 a05777mc-bwaddons",
                        "Required BedwarsApi service not found; cannot enable a05777mc-bwaddons",
                    )
                )
            })?;

        let cfg = self.config.read().clone().sanitized();
        *self.config.write() = cfg.clone();
        deposit::register(ctx, &cfg, Arc::clone(&bw));
        rush::register(ctx, &cfg, bw);

        tracing::info!(
            quick_deposit = cfg.quick_deposit_enabled,
            rush_count = cfg.rush.len(),
            "a05777mc-bwaddons enabled"
        );
        Ok(())
    }

    fn on_disable(&self, _ctx: &PluginContext) -> anyhow::Result<()> {
        tracing::info!("a05777mc-bwaddons disabled");
        Ok(())
    }
}

declare_plugin!(BwAddonsPlugin);
