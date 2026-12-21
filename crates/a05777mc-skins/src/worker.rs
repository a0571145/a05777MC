//! Bounded background skin fetch worker pool with in-flight same-name deduplication
//! and per-player sequence ordering.

use crate::config::SkinsConfig;
use crate::provider::{SkinProvider, SkinTexture};
use crate::storage::SkinStorage;
use dashmap::DashMap;
use parking_lot::{Condvar, Mutex, RwLock};
use a05777mc_plugin::{AuthApi, CommandSender, ServerHandle, ServiceRegistry};
use a05777mc_types::ChatComponent;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::thread::JoinHandle;
use uuid::Uuid;

const WORKER_THREAD_COUNT: usize = 4;
const MAX_PENDING_SKIN_KEYS: usize = 256;
const MAX_WAITERS_PER_KEY: usize = 256;

/// Outcome of submitting a fetch task to [`SkinFetchWorker`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SubmitStatus {
    /// Queued as a brand-new remote lookup.
    Queued,
    /// Attached to an already in-flight lookup for the same skin name (zero duplicate HTTP calls).
    Deduplicated,
    /// Queue reached bounded capacity; caller should notify user if interactive.
    QueueFull,
    /// Worker has been shut down.
    Shutdown,
}

/// Callback metadata describing who is waiting on a background skin fetch result.
#[derive(Clone, Debug)]
pub struct FetchWaiter {
    pub target_uuid: Uuid,
    pub target_name: String,
    pub requested_skin: String,
    pub expected_seq: u64,
    pub notify_sender: Option<CommandSender>,
    pub persist_override: bool,
    pub fallback_to_default: bool,
    pub preapplied_default: bool,
    pub clear_if_not_found: bool,
    pub is_admin_set: bool,
}

struct InFlightGroup {
    skin_name: String,
    force_refresh: bool,
    waiters: Vec<FetchWaiter>,
}

#[derive(Default)]
struct QueueState {
    in_flight: HashMap<String, InFlightGroup>,
    queue: VecDeque<String>,
    shutdown: bool,
}

struct WorkerRuntime {
    config: Arc<RwLock<SkinsConfig>>,
    storage: Arc<SkinStorage>,
    provider: Arc<dyn SkinProvider>,
    server: Arc<dyn ServerHandle>,
    services: Arc<ServiceRegistry>,
    player_seq: Arc<DashMap<Uuid, u64>>,
    deferred_applies: Arc<DashMap<Uuid, (u64, SkinTexture)>>,
    queue_lock: Mutex<QueueState>,
    queue_cv: Condvar,
}

/// Bounded multi-thread background fetcher with in-flight deduplication and clean shutdown.
pub struct SkinFetchWorker {
    runtime: Arc<WorkerRuntime>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for SkinFetchWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl SkinFetchWorker {
    /// Spawns the bounded worker pool bound to `server`, `services`, `config`, `storage`, and `provider`.
    pub fn start(
        config: Arc<RwLock<SkinsConfig>>,
        storage: Arc<SkinStorage>,
        provider: Arc<dyn SkinProvider>,
        server: Arc<dyn ServerHandle>,
        services: Arc<ServiceRegistry>,
        player_seq: Arc<DashMap<Uuid, u64>>,
        deferred_applies: Arc<DashMap<Uuid, (u64, SkinTexture)>>,
    ) -> Arc<Self> {
        let runtime = Arc::new(WorkerRuntime {
            config,
            storage,
            provider,
            server,
            services,
            player_seq,
            deferred_applies,
            queue_lock: Mutex::new(QueueState::default()),
            queue_cv: Condvar::new(),
        });

        let mut handles = Vec::with_capacity(WORKER_THREAD_COUNT);
        for idx in 0..WORKER_THREAD_COUNT {
            let rt = Arc::clone(&runtime);
            match std::thread::Builder::new()
                .name(format!("a05777mc-skins-fetch-{idx}"))
                .spawn(move || worker_loop(&rt))
            {
                Ok(h) => handles.push(h),
                Err(err) => {
                    tracing::warn!(
                        worker = idx,
                        error = %err,
                        "启动皮肤拉取后台工作线程失败"
                    );
                }
            }
        }

        Arc::new(Self {
            runtime,
            threads: Mutex::new(handles),
        })
    }

    /// Enqueues a skin fetch for `skin_name`, deduplicating concurrent in-flight requests for the
    /// same lowercase name.
    pub fn submit(
        &self,
        skin_name: &str,
        force_refresh: bool,
        waiter: FetchWaiter,
    ) -> SubmitStatus {
        submit_inner(&self.runtime, skin_name, force_refresh, waiter)
    }

    /// Gracefully stops all worker threads and waits for them to exit.
    pub fn shutdown(&self) {
        {
            let mut state = self.runtime.queue_lock.lock();
            state.shutdown = true;
            state.queue.clear();
            state.in_flight.clear();
            self.runtime.queue_cv.notify_all();
        }
        let handles: Vec<JoinHandle<()>> = self.threads.lock().drain(..).collect();
        for h in handles {
            let _ = h.join();
        }
    }
}

fn submit_inner(
    rt: &Arc<WorkerRuntime>,
    skin_name: &str,
    force_refresh: bool,
    waiter: FetchWaiter,
) -> SubmitStatus {
    let key = skin_name.trim().to_ascii_lowercase();
    if key.is_empty() {
        return SubmitStatus::Shutdown;
    }

    let mut state = rt.queue_lock.lock();
    if state.shutdown {
        return SubmitStatus::Shutdown;
    }

    if let Some(group) = state.in_flight.get_mut(&key) {
        if force_refresh {
            group.force_refresh = true;
        }
        // Replace any older waiter for the exact same target_uuid so we never grow unboundedly.
        group
            .waiters
            .retain(|w| w.target_uuid != waiter.target_uuid);
        if group.waiters.len() >= MAX_WAITERS_PER_KEY {
            return SubmitStatus::QueueFull;
        }
        group.waiters.push(waiter);
        return SubmitStatus::Deduplicated;
    }

    if state.in_flight.len() >= MAX_PENDING_SKIN_KEYS {
        return SubmitStatus::QueueFull;
    }

    state.in_flight.insert(
        key.clone(),
        InFlightGroup {
            skin_name: skin_name.trim().to_string(),
            force_refresh,
            waiters: vec![waiter],
        },
    );
    state.queue.push_back(key);
    rt.queue_cv.notify_one();
    SubmitStatus::Queued
}

fn worker_loop(rt: &Arc<WorkerRuntime>) {
    loop {
        let next = {
            let mut state = rt.queue_lock.lock();
            while !state.shutdown && state.queue.is_empty() {
                rt.queue_cv.wait(&mut state);
            }
            if state.shutdown {
                return;
            }
            let Some(key) = state.queue.pop_front() else {
                continue;
            };
            let Some(group) = state.in_flight.get(&key) else {
                continue;
            };
            (key, group.skin_name.clone(), group.force_refresh)
        };

        let (key, skin_name, force_refresh) = next;
        let ttl_secs = rt.config.read().cache_ttl_secs;

        let fetch_result = if !force_refresh {
            if let Some(cached) = rt.storage.get_valid_cached(&skin_name, ttl_secs) {
                Ok(Some(cached))
            } else {
                rt.provider.fetch_skin(&skin_name)
            }
        } else {
            rt.provider.fetch_skin(&skin_name)
        };

        if let Ok(Some(ref tex)) = fetch_result {
            rt.storage.put_cached(&skin_name, tex.clone());
        }

        let waiters = {
            let mut state = rt.queue_lock.lock();
            if state.shutdown {
                return;
            }
            state
                .in_flight
                .remove(&key)
                .map(|g| g.waiters)
                .unwrap_or_default()
        };

        for waiter in waiters {
            deliver_result(rt, &skin_name, waiter, &fetch_result);
        }
    }
}

fn apply_or_defer_skin(
    rt: &Arc<WorkerRuntime>,
    target_uuid: Uuid,
    expected_seq: u64,
    tex: &SkinTexture,
) -> bool {
    if rt.server.get_player(target_uuid).is_none() {
        return false;
    }
    let is_locked = rt
        .services
        .get::<Arc<dyn AuthApi>>()
        .is_some_and(|a| a.is_locked(target_uuid));
    if is_locked {
        rt.deferred_applies
            .insert(target_uuid, (expected_seq, tex.clone()));
        // Re-check sequence & auth lock state after insert to eliminate races with concurrent
        // `PlayerQuitEvent` or `PlayerAuthSuccessEvent` on the server thread.
        if rt
            .player_seq
            .get(&target_uuid)
            .is_none_or(|s| *s != expected_seq)
        {
            rt.deferred_applies
                .remove_if(&target_uuid, |_, (s, _)| *s == expected_seq);
            return false;
        }
        let still_locked = rt
            .services
            .get::<Arc<dyn AuthApi>>()
            .is_some_and(|a| a.is_locked(target_uuid));
        if !still_locked {
            if let Some((_, (_, deferred_tex))) = rt
                .deferred_applies
                .remove_if(&target_uuid, |_, (s, _)| *s == expected_seq)
            {
                if rt
                    .player_seq
                    .get(&target_uuid)
                    .is_some_and(|s| *s == expected_seq)
                    && rt.server.get_player(target_uuid).is_some()
                {
                    return rt.server.set_player_skin(
                        target_uuid,
                        deferred_tex.value,
                        deferred_tex.signature,
                    );
                }
                return false;
            }
            return rt
                .player_seq
                .get(&target_uuid)
                .is_some_and(|s| *s == expected_seq);
        }
        return true;
    }
    rt.deferred_applies
        .remove_if(&target_uuid, |_, (s, _)| *s <= expected_seq);
    rt.server
        .set_player_skin(target_uuid, tex.value.clone(), tex.signature.clone())
}

fn deliver_result(
    rt: &Arc<WorkerRuntime>,
    fetched_skin_name: &str,
    waiter: FetchWaiter,
    result: &anyhow::Result<Option<SkinTexture>>,
) {
    let current_seq = rt
        .player_seq
        .get(&waiter.target_uuid)
        .map(|v| *v)
        .unwrap_or(0);
    if current_seq != waiter.expected_seq {
        return;
    }

    let lang = rt.server.language();
    match result {
        Ok(Some(tex)) => {
            if waiter.persist_override {
                rt.storage
                    .set_override(waiter.target_uuid, waiter.requested_skin.clone());
            }
            let applied = apply_or_defer_skin(rt, waiter.target_uuid, waiter.expected_seq, tex);

            if let Some(ref sender) = waiter.notify_sender {
                if !applied {
                    let msg = if lang.is_en() {
                        format!(
                            "§c[Skins] §fPlayer §e{} §fwent offline; skin override was saved.",
                            waiter.target_name
                        )
                    } else {
                        format!(
                            "§c[皮肤] §f玩家 §e{} §f已离线，皮肤绑定已保存。",
                            waiter.target_name
                        )
                    };
                    send_to_sender(rt.server.as_ref(), sender, &msg);
                } else if waiter.is_admin_set {
                    let msg = if lang.is_en() {
                        format!(
                            "§a[Skins] §fSet §e{}§f's skin to §b{}§f.",
                            waiter.target_name, waiter.requested_skin
                        )
                    } else {
                        format!(
                            "§a[皮肤] §f已将玩家 §e{} §f的皮肤设置为 §b{}§f。",
                            waiter.target_name, waiter.requested_skin
                        )
                    };
                    send_to_sender(rt.server.as_ref(), sender, &msg);
                    if sender.uuid() != Some(waiter.target_uuid) {
                        let notice = if lang.is_en() {
                            format!(
                                "§a[Skins] §fAn administrator changed your skin to §b{}§f.",
                                waiter.requested_skin
                            )
                        } else {
                            format!(
                                "§a[皮肤] §f管理员已将你的皮肤更新为 §b{}§f。",
                                waiter.requested_skin
                            )
                        };
                        let _ = rt.server.send_message(
                            waiter.target_uuid,
                            ChatComponent::from_legacy_str(&notice),
                        );
                    }
                } else if waiter.clear_if_not_found {
                    if sender.uuid() == Some(waiter.target_uuid) {
                        let msg = if lang.is_en() {
                            format!(
                                "§a[Skins] §fCleared custom skin and restored §b{}§f's skin!",
                                waiter.requested_skin
                            )
                        } else {
                            format!(
                                "§a[皮肤] §f已清除自定义皮肤并恢复为 §b{} §f的正版皮肤！",
                                waiter.requested_skin
                            )
                        };
                        send_to_sender(rt.server.as_ref(), sender, &msg);
                    } else {
                        let msg = if lang.is_en() {
                            format!(
                                "§a[Skins] §fCleared §e{}§f's skin override and restored their default skin.",
                                waiter.target_name
                            )
                        } else {
                            format!(
                                "§a[皮肤] §f已清除玩家 §e{} §f的皮肤绑定并恢复其默认正版皮肤。",
                                waiter.target_name
                            )
                        };
                        send_to_sender(rt.server.as_ref(), sender, &msg);
                        let _ = rt.server.send_message(
                            waiter.target_uuid,
                            ChatComponent::from_legacy_str(lang.tr(
                                "§a[皮肤] §f管理员已重置你的皮肤绑定。",
                                "§a[Skins] §fAn administrator reset your custom skin.",
                            )),
                        );
                    }
                } else {
                    let msg = if lang.is_en() {
                        format!(
                            "§a[Skins] §fYour skin has been updated to §b{}§f!",
                            waiter.requested_skin
                        )
                    } else {
                        format!(
                            "§a[皮肤] §f皮肤已成功更新为 §b{}§f！",
                            waiter.requested_skin
                        )
                    };
                    send_to_sender(rt.server.as_ref(), sender, &msg);
                }
            }
        }
        Ok(None) => {
            if waiter.clear_if_not_found {
                let cleared = rt.server.get_player(waiter.target_uuid).is_some()
                    && rt.server.clear_player_skin(waiter.target_uuid);
                if let Some(ref sender) = waiter.notify_sender {
                    if !cleared {
                        let msg = if lang.is_en() {
                            format!(
                                "§c[Skins] §fPlayer §e{} §fwent offline; skin override was cleared.",
                                waiter.target_name
                            )
                        } else {
                            format!(
                                "§c[皮肤] §f玩家 §e{} §f已离线，皮肤绑定已清除。",
                                waiter.target_name
                            )
                        };
                        send_to_sender(rt.server.as_ref(), sender, &msg);
                    } else if sender.uuid() == Some(waiter.target_uuid) {
                        send_to_sender(
                            rt.server.as_ref(),
                            sender,
                            lang.tr(
                                "§a[皮肤] §f已重置为默认皮肤（未查询到同名正版皮肤）。",
                                "§a[Skins] §fReset to default skin (no matching Mojang skin found).",
                            ),
                        );
                    } else {
                        let msg = if lang.is_en() {
                            format!(
                                "§a[Skins] §fReset §e{}§f's skin to default.",
                                waiter.target_name
                            )
                        } else {
                            format!(
                                "§a[皮肤] §f已重置玩家 §e{} §f的皮肤为默认外观。",
                                waiter.target_name
                            )
                        };
                        send_to_sender(rt.server.as_ref(), sender, &msg);
                        let _ = rt.server.send_message(
                            waiter.target_uuid,
                            ChatComponent::from_legacy_str(lang.tr(
                                "§a[皮肤] §f管理员已将你的皮肤重置为默认外观。",
                                "§a[Skins] §fAn administrator reset your skin to default.",
                            )),
                        );
                    }
                }
                return;
            }

            if waiter.fallback_to_default {
                let (default_skin, ttl_secs) = {
                    let cfg = rt.config.read();
                    (
                        cfg.valid_default_skin().map(str::to_owned),
                        cfg.cache_ttl_secs,
                    )
                };
                if let Some(def_name) = default_skin {
                    if !def_name.eq_ignore_ascii_case(fetched_skin_name) && !waiter.preapplied_default
                    {
                        if let Some(cached) = rt.storage.get_valid_cached(&def_name, ttl_secs) {
                            let _ = apply_or_defer_skin(
                                rt,
                                waiter.target_uuid,
                                waiter.expected_seq,
                                &cached,
                            );
                        } else {
                            let fallback_waiter = FetchWaiter {
                                requested_skin: def_name.clone(),
                                persist_override: false,
                                fallback_to_default: false,
                                preapplied_default: false,
                                clear_if_not_found: false,
                                is_admin_set: false,
                                notify_sender: None,
                                ..waiter
                            };
                            let _ = submit_inner(rt, &def_name, false, fallback_waiter);
                        }
                    }
                }
                return;
            }

            if let Some(ref sender) = waiter.notify_sender {
                let msg = if lang.is_en() {
                    format!(
                        "§c[Skins] §fCould not find a Minecraft skin for §e{}§f.",
                        waiter.requested_skin
                    )
                } else {
                    format!(
                        "§c[皮肤] §f未找到玩家 §e{} §f的正版皮肤。",
                        waiter.requested_skin
                    )
                };
                send_to_sender(rt.server.as_ref(), sender, &msg);
            }
        }
        Err(err) => {
            tracing::warn!(
                skin = %waiter.requested_skin,
                target = %waiter.target_name,
                error = %err,
                "remote skin fetch failed"
            );
            if let Some(ref sender) = waiter.notify_sender {
                let msg = if lang.is_en() {
                    format!(
                        "§c[Skins] §fFailed to fetch skin §e{}§f. Please try again later.",
                        waiter.requested_skin
                    )
                } else {
                    format!(
                        "§c[皮肤] §f获取皮肤 §e{} §f失败，请稍后重试。",
                        waiter.requested_skin
                    )
                };
                send_to_sender(rt.server.as_ref(), sender, &msg);
            }
        }
    }
}

fn send_to_sender(server: &dyn ServerHandle, sender: &CommandSender, legacy_msg: &str) {
    let comp = ChatComponent::from_legacy_str(legacy_msg);
    match sender {
        CommandSender::Console => server.send_console_message(comp),
        CommandSender::Player { uuid, .. } => {
            let _ = server.send_message(*uuid, comp);
        }
    }
}
