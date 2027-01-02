//! Pooled concurrent SkyWars arena world manager (`skywars_<map>_<instance>`).

use crate::config::SkywarsArenaTemplate;
use a05777mc_plugin::ServerHandle;
use std::path::Path;
use tracing::{debug, info, warn};

/// Tracked arena world instance backed by a read-only template world (`maps/skywars/<map>`).
#[derive(Clone, Debug)]
pub struct PooledArenaInstance {
    pub world_name: String,
    pub template_slug: String,
    pub slot: usize,
    pub in_use: bool,
    pub last_released_tick: u64,
}

/// Manages warm pre-loaded and lazily allocated concurrent SkyWars arena worlds.
#[derive(Default, Debug)]
pub struct ArenaPool {
    instances: Vec<PooledArenaInstance>,
    next_map_cursor: usize,
}

impl ArenaPool {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pre-loads `warm_per_map` read-only instances for every template whose `template_dir`
    /// exists on disk. Gracefully skips missing template directories so startup never fails.
    pub fn prewarm(
        &mut self,
        server: &dyn ServerHandle,
        templates: &[SkywarsArenaTemplate],
        warm_per_map: usize,
        current_tick: u64,
    ) -> usize {
        if warm_per_map == 0 {
            return 0;
        }
        let mut loaded = 0;
        for tpl in templates {
            let dir = Path::new(&tpl.template_dir);
            if !dir.is_dir() {
                debug!(
                    slug = %tpl.slug,
                    dir = %tpl.template_dir,
                    "skywars template directory not present on disk; skipping prewarm (will allocate lazily)"
                );
                continue;
            }
            let existing_count = self
                .instances
                .iter()
                .filter(|i| i.template_slug == tpl.slug)
                .count();
            for _ in existing_count..warm_per_map {
                match self.allocate_new_instance(server, tpl, current_tick, false) {
                    Ok(_) => loaded += 1,
                    Err(err) => {
                        warn!(
                            slug = %tpl.slug,
                            dir = %tpl.template_dir,
                            "failed to prewarm skywars arena world: {err}"
                        );
                        break;
                    }
                }
            }
        }
        if loaded > 0 {
            info!(loaded, "prewarmed skywars arena instances");
        }
        loaded
    }

    /// Acquires an isolated arena world (`skywars_<map>_<instance>`), reusing an idle pooled
    /// instance when available or lazily loading a fresh read-only world.
    pub fn acquire(
        &mut self,
        server: &dyn ServerHandle,
        templates: &[SkywarsArenaTemplate],
        max_per_map: usize,
        current_tick: u64,
    ) -> anyhow::Result<(String, SkywarsArenaTemplate)> {
        if templates.is_empty() {
            anyhow::bail!("no SkyWars arena templates configured");
        }

        let disk_templates: Vec<usize> = templates
            .iter()
            .enumerate()
            .filter(|(_, t)| Path::new(&t.template_dir).is_dir())
            .map(|(idx, _)| idx)
            .collect();
        let candidate_indices: Vec<usize> = if disk_templates.is_empty() {
            (0..templates.len()).collect()
        } else {
            disk_templates
        };

        let n = candidate_indices.len();
        let start = self.next_map_cursor % n;
        self.next_map_cursor = self.next_map_cursor.wrapping_add(1);

        let mut last_err: Option<anyhow::Error> = None;

        // 1. Prefer an already-loaded idle instance (round-robin order across maps).
        for offset in 0..n {
            let tpl = &templates[candidate_indices[(start + offset) % n]];
            if let Some(inst_idx) = self
                .instances
                .iter()
                .position(|i| i.template_slug == tpl.slug && !i.in_use)
            {
                let world_name = self.instances[inst_idx].world_name.clone();
                if !server.world_names().iter().any(|w| w == &world_name) {
                    if let Err(err) = server.load_world_readonly(
                        &world_name,
                        Path::new(&tpl.template_dir),
                        "empty",
                    ) {
                        warn!(
                            slug = %tpl.slug,
                            world = %world_name,
                            "failed to reload idle skywars arena world, trying next template: {err}"
                        );
                        last_err = Some(err);
                        continue;
                    }
                }
                self.instances[inst_idx].in_use = true;
                return Ok((world_name, tpl.clone()));
            }
        }

        // 2. Otherwise allocate a fresh concurrent slot up to `max_per_map`.
        for offset in 0..n {
            let tpl = &templates[candidate_indices[(start + offset) % n]];
            let current_count = self
                .instances
                .iter()
                .filter(|i| i.template_slug == tpl.slug)
                .count();
            if current_count < max_per_map {
                match self.allocate_new_instance(server, tpl, current_tick, true) {
                    Ok(world_name) => return Ok((world_name, tpl.clone())),
                    Err(err) => {
                        warn!(
                            slug = %tpl.slug,
                            dir = %tpl.template_dir,
                            "failed to allocate skywars arena from template, trying next fallback: {err}"
                        );
                        last_err = Some(err);
                    }
                }
            }
        }

        if let Some(err) = last_err {
            Err(err)
        } else {
            anyhow::bail!("all SkyWars arena instances are currently busy")
        }
    }

    fn allocate_new_instance(
        &mut self,
        server: &dyn ServerHandle,
        tpl: &SkywarsArenaTemplate,
        current_tick: u64,
        in_use: bool,
    ) -> anyhow::Result<String> {
        let mut slot = 1usize;
        while self
            .instances
            .iter()
            .any(|i| i.template_slug == tpl.slug && i.slot == slot)
        {
            slot += 1;
        }
        let world_name = format!("skywars_{}_{}", tpl.slug, slot);
        server.load_world_readonly(&world_name, Path::new(&tpl.template_dir), "empty")?;
        self.instances.push(PooledArenaInstance {
            world_name: world_name.clone(),
            template_slug: tpl.slug.clone(),
            slot,
            in_use,
            last_released_tick: current_tick,
        });
        Ok(world_name)
    }

    /// Marks `world_name` idle and records `current_tick` for idle reaping.
    pub fn release(&mut self, world_name: &str, current_tick: u64) {
        if let Some(inst) = self.instances.iter_mut().find(|i| i.world_name == world_name) {
            inst.in_use = false;
            inst.last_released_tick = current_tick;
        }
    }

    /// Unloads surplus idle instances beyond `warm_per_map` once idle for at least
    /// `idle_reap_ticks` AND zero players remain inside the world.
    pub fn reap_idle(
        &mut self,
        server: &dyn ServerHandle,
        warm_per_map: usize,
        idle_reap_ticks: u64,
        current_tick: u64,
    ) -> Vec<String> {
        let mut slugs: Vec<String> = self
            .instances
            .iter()
            .map(|i| i.template_slug.clone())
            .collect();
        slugs.sort();
        slugs.dedup();

        let mut reaped = Vec::new();
        for slug in slugs {
            let mut idle_indices: Vec<(usize, u64)> = self
                .instances
                .iter()
                .enumerate()
                .filter(|(_, i)| i.template_slug == slug && !i.in_use)
                .map(|(idx, i)| (idx, i.last_released_tick))
                .collect();
            if idle_indices.len() <= warm_per_map {
                continue;
            }
            idle_indices.sort_by_key(|&(_, released)| released);
            let mut surplus = idle_indices.len() - warm_per_map;
            let mut worlds_to_remove = Vec::new();
            for (idx, released) in idle_indices {
                if surplus == 0 {
                    break;
                }
                if current_tick.saturating_sub(released) < idle_reap_ticks {
                    continue;
                }
                let world_name = &self.instances[idx].world_name;
                if !server.online_players_in_world(world_name).is_empty() {
                    continue;
                }
                worlds_to_remove.push(world_name.clone());
                surplus -= 1;
            }
            for world_name in worlds_to_remove {
                if server.unload_world(&world_name) {
                    self.instances.retain(|i| i.world_name != world_name);
                    reaped.push(world_name);
                } else {
                    warn!(
                        world = %world_name,
                        "unload_world returned false while reaping idle skywars arena; keeping tracked"
                    );
                }
            }
        }
        reaped
    }

    /// Unloads all pooled instances that currently contain zero players (used on disable).
    pub fn unload_all_empty(&mut self, server: &dyn ServerHandle) {
        let mut remaining = Vec::new();
        for inst in self.instances.drain(..) {
            if server.online_players_in_world(&inst.world_name).is_empty()
                && server.unload_world(&inst.world_name)
            {
                // Unloaded cleanly
            } else {
                remaining.push(inst);
            }
        }
        self.instances = remaining;
    }

    /// Returns a snapshot of all tracked arena instances.
    pub fn instances(&self) -> &[PooledArenaInstance] {
        &self.instances
    }

    /// Returns `true` if `world_name` belongs to this SkyWars arena pool.
    pub fn owns_world(&self, world_name: &str) -> bool {
        self.instances.iter().any(|i| i.world_name == world_name)
    }
}
