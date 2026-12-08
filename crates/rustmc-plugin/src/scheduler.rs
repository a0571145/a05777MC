//! Tick-based task scheduler supporting one-shot delayed and repeating timer tasks.

use crate::server_api::ServerHandle;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

/// Opaque identifier for a scheduled task.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct TaskId(pub u64);

type TaskCallErasedFn = unsafe fn(*mut (), &dyn ServerHandle, &mut dyn FnMut(&str)) -> bool;
type TaskDropErasedFn = unsafe fn(*mut (), &mut dyn FnMut(&str)) -> bool;

/// Type-erased one-shot task whose allocation, execution, and destruction run in the scheduling
/// DSO with panics contained inside that DSO so unwinding never crosses a `cdylib` boundary.
struct ErasedOneShot {
    data: *mut (),
    call_fn: TaskCallErasedFn,
    drop_fn: TaskDropErasedFn,
}

// SAFETY: Constructed exclusively from `F: FnOnce(&dyn ServerHandle) + Send + 'static`.
unsafe impl Send for ErasedOneShot {}

impl ErasedOneShot {
    fn new<F: FnOnce(&dyn ServerHandle) + Send + 'static>(task: F) -> Self {
        unsafe fn call_erased<F: FnOnce(&dyn ServerHandle) + Send + 'static>(
            data: *mut (),
            server: &dyn ServerHandle,
            on_panic: &mut dyn FnMut(&str),
        ) -> bool {
            // SAFETY: `data` came from `Box::into_raw(Box::new(task))` and is consumed exactly once.
            match catch_unwind(AssertUnwindSafe(|| {
                let task = unsafe { Box::from_raw(data.cast::<F>()) };
                task(server);
            })) {
                Ok(()) => true,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    false
                }
            }
        }

        unsafe fn drop_erased<F>(data: *mut (), on_panic: &mut dyn FnMut(&str)) -> bool {
            // SAFETY: `data` came from `Box::into_raw(Box::new(task))` and was never invoked.
            match catch_unwind(AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(data.cast::<F>()));
            })) {
                Ok(()) => true,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    false
                }
            }
        }

        let data = Box::into_raw(Box::new(task)).cast::<()>();
        Self {
            data,
            call_fn: call_erased::<F>,
            drop_fn: drop_erased::<F>,
        }
    }

    fn invoke(mut self, server: &dyn ServerHandle, on_panic: &mut dyn FnMut(&str)) -> bool {
        let data = std::mem::replace(&mut self.data, std::ptr::null_mut());
        if !data.is_null() {
            // SAFETY: `data` is non-null and nulled above so `Drop` will never double-free.
            unsafe { (self.call_fn)(data, server, on_panic) }
        } else {
            true
        }
    }
}

impl Drop for ErasedOneShot {
    fn drop(&mut self) {
        if !self.data.is_null() {
            let data = std::mem::replace(&mut self.data, std::ptr::null_mut());
            // SAFETY: `data` was never consumed by `invoke`, and `drop_fn` catches panics
            // inside the scheduling DSO.
            unsafe {
                (self.drop_fn)(data, &mut |msg| {
                    tracing::error!(panic = %msg, "one-shot task destructor panicked during drop");
                });
            }
        }
    }
}

/// Type-erased repeating timer task whose allocation, execution, and destruction run in the
/// scheduling DSO with panics contained inside that DSO so unwinding never crosses a `cdylib`
/// boundary.
struct ErasedTimer {
    data: *mut (),
    call_fn: TaskCallErasedFn,
    drop_fn: TaskDropErasedFn,
}

// SAFETY: Constructed exclusively from `F: FnMut(&dyn ServerHandle) + Send + 'static`.
unsafe impl Send for ErasedTimer {}

impl ErasedTimer {
    fn new<F: FnMut(&dyn ServerHandle) + Send + 'static>(task: F) -> Self {
        unsafe fn call_erased<F: FnMut(&dyn ServerHandle) + Send + 'static>(
            data: *mut (),
            server: &dyn ServerHandle,
            on_panic: &mut dyn FnMut(&str),
        ) -> bool {
            // SAFETY: `data` came from `Box::into_raw(Box::new(task))` and `&mut self`
            // guarantees exclusive mutable access for the duration of this call.
            match catch_unwind(AssertUnwindSafe(|| {
                let task = unsafe { &mut *data.cast::<F>() };
                task(server);
            })) {
                Ok(()) => true,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    false
                }
            }
        }

        unsafe fn drop_erased<F>(data: *mut (), on_panic: &mut dyn FnMut(&str)) -> bool {
            // SAFETY: `data` came from `Box::into_raw(Box::new(task))`.
            match catch_unwind(AssertUnwindSafe(|| unsafe {
                drop(Box::from_raw(data.cast::<F>()));
            })) {
                Ok(()) => true,
                Err(payload) => {
                    let msg = crate::panic_payload_to_string(payload);
                    on_panic(&msg);
                    false
                }
            }
        }

        let data = Box::into_raw(Box::new(task)).cast::<()>();
        Self {
            data,
            call_fn: call_erased::<F>,
            drop_fn: drop_erased::<F>,
        }
    }

    fn invoke(&mut self, server: &dyn ServerHandle, on_panic: &mut dyn FnMut(&str)) -> bool {
        if !self.data.is_null() {
            // SAFETY: `&mut self` guarantees exclusive access to `self.data`.
            unsafe { (self.call_fn)(self.data, server, on_panic) }
        } else {
            true
        }
    }
}

impl Drop for ErasedTimer {
    fn drop(&mut self) {
        if !self.data.is_null() {
            let data = std::mem::replace(&mut self.data, std::ptr::null_mut());
            // SAFETY: `data` came from `Box::into_raw(Box::new(task))` in `Self::new`,
            // and `drop_fn` catches panics inside the scheduling DSO.
            unsafe {
                (self.drop_fn)(data, &mut |msg| {
                    tracing::error!(panic = %msg, "timer task destructor panicked during drop");
                });
            }
        }
    }
}

enum TaskKind {
    OneShot(ErasedOneShot),
    Timer {
        period_ticks: u64,
        func: ErasedTimer,
    },
}

struct ScheduledTask {
    id: TaskId,
    plugin_id: String,
    next_run_tick: u64,
    kind: TaskKind,
}

struct InFlightEntry {
    plugin_id: String,
    executing: Arc<AtomicUsize>,
}

#[derive(Default)]
struct SchedulerState {
    current_tick: u64,
    tasks: Vec<ScheduledTask>,
    /// Tracks all tasks currently in the active `tick()` due batch (both queued-for-this-tick
    /// and currently executing) so `cancel` / `cancel_plugin` skips unstarted same-tick tasks
    /// and prevents self-cancelled timers from rescheduling.
    in_flight: HashMap<TaskId, InFlightEntry>,
    plugin_in_flight: HashMap<String, Arc<AtomicUsize>>,
}

/// Host-owned vtable backend for [`TaskScheduler`] so every `parking_lot` lock, queue mutation,
/// and task drain executes inside the host binary's single `parking_lot_core` and allocator.
trait TaskSchedulerBackend: Send + Sync {
    fn run_later(&self, plugin_id: &str, delay_ticks: u64, task: ErasedOneShot) -> TaskId;

    fn run_timer(
        &self,
        plugin_id: &str,
        delay_ticks: u64,
        period_ticks: u64,
        task: ErasedTimer,
    ) -> TaskId;

    fn cancel(&self, id: TaskId) -> bool;

    fn cancel_plugin(&self, plugin_id: &str) -> usize;

    fn clear(&self);

    fn tick(&self, current_tick: u64, server: &dyn ServerHandle);

    fn pending_count(&self) -> usize;
}

struct HostTaskSchedulerBackend {
    next_id: AtomicU64,
    state: Mutex<SchedulerState>,
    total_in_flight: AtomicUsize,
    drain: crate::DrainGate,
}

impl HostTaskSchedulerBackend {
    fn new() -> Self {
        Self {
            next_id: AtomicU64::new(0),
            state: Mutex::new(SchedulerState::default()),
            total_in_flight: AtomicUsize::new(0),
            drain: crate::DrainGate::new(),
        }
    }
}

struct DueTask {
    task: ScheduledTask,
    plugin_counter: Arc<AtomicUsize>,
    executing: Arc<AtomicUsize>,
}

struct TickBatchGuard<'a> {
    backend: &'a HostTaskSchedulerBackend,
    due: VecDeque<DueTask>,
}

impl Drop for TickBatchGuard<'_> {
    fn drop(&mut self) {
        if self.due.is_empty() {
            return;
        }
        let remaining: Vec<DueTask> = self.due.drain(..).collect();
        {
            let mut state = self.backend.state.lock();
            for item in &remaining {
                state.in_flight.remove(&item.task.id);
            }
        }
        for item in remaining {
            let DueTask {
                task,
                plugin_counter,
                executing,
            } = item;
            // `ErasedOneShot::drop` / `ErasedTimer::drop` catch panics inside their DSO.
            drop(task);
            executing.store(0, Ordering::SeqCst);
            plugin_counter.fetch_sub(1, Ordering::SeqCst);
            self.backend.total_in_flight.fetch_sub(1, Ordering::SeqCst);
            crate::untrack_held_counter(&executing);
            crate::untrack_held_counter(&plugin_counter);
            crate::untrack_held_counter(&self.backend.total_in_flight);
        }
        self.backend.drain.notify_if_waiters();
    }
}

struct TaskCompletionGuard<'a> {
    backend: &'a HostTaskSchedulerBackend,
    plugin_counter: Arc<AtomicUsize>,
    executing: Arc<AtomicUsize>,
}

impl Drop for TaskCompletionGuard<'_> {
    fn drop(&mut self) {
        self.executing.store(0, Ordering::SeqCst);
        self.plugin_counter.fetch_sub(1, Ordering::SeqCst);
        self.backend.total_in_flight.fetch_sub(1, Ordering::SeqCst);
        crate::untrack_held_counter(&self.executing);
        crate::untrack_held_counter(&self.plugin_counter);
        crate::untrack_held_counter(&self.backend.total_in_flight);
        self.backend.drain.notify_if_waiters();
    }
}

impl TaskSchedulerBackend for HostTaskSchedulerBackend {
    fn run_later(&self, plugin_id: &str, delay_ticks: u64, task: ErasedOneShot) -> TaskId {
        let id = TaskId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let plugin_id_owned = plugin_id.to_owned();
        let mut state = self.state.lock();
        let next_run_tick = state.current_tick.saturating_add(delay_ticks);
        state.tasks.push(ScheduledTask {
            id,
            plugin_id: plugin_id_owned,
            next_run_tick,
            kind: TaskKind::OneShot(task),
        });
        id
    }

    fn run_timer(
        &self,
        plugin_id: &str,
        delay_ticks: u64,
        period_ticks: u64,
        task: ErasedTimer,
    ) -> TaskId {
        let id = TaskId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let period_ticks = period_ticks.max(1);
        let plugin_id_owned = plugin_id.to_owned();
        let mut state = self.state.lock();
        let next_run_tick = state.current_tick.saturating_add(delay_ticks);
        state.tasks.push(ScheduledTask {
            id,
            plugin_id: plugin_id_owned,
            next_run_tick,
            kind: TaskKind::Timer {
                period_ticks,
                func: task,
            },
        });
        id
    }

    fn cancel(&self, id: TaskId) -> bool {
        let (removed_task, in_flight_entry): (Option<ScheduledTask>, Option<InFlightEntry>) = {
            let mut state = self.state.lock();
            if let Some(pos) = state.tasks.iter().position(|t| t.id == id) {
                (Some(state.tasks.swap_remove(pos)), None)
            } else {
                (None, state.in_flight.remove(&id))
            }
        };

        if let Some(entry) = in_flight_entry {
            self.drain.wait_until_zero(&entry.executing);
            return true;
        }
        if let Some(task) = removed_task {
            // Drop task closure OUTSIDE the scheduler lock.
            drop(task);
            return true;
        }
        false
    }

    fn cancel_plugin(&self, plugin_id: &str) -> usize {
        let (removed_tasks, in_flight_cancelled, plugin_counter): (
            Vec<ScheduledTask>,
            usize,
            Option<Arc<AtomicUsize>>,
        ) = {
            let mut state = self.state.lock();
            let mut extracted = Vec::new();
            let mut i = 0;
            while i < state.tasks.len() {
                if state.tasks[i].plugin_id == plugin_id {
                    extracted.push(state.tasks.swap_remove(i));
                } else {
                    i += 1;
                }
            }

            let in_flight_before = state.in_flight.len();
            state
                .in_flight
                .retain(|_, entry| entry.plugin_id != plugin_id);
            let in_flight_removed = in_flight_before - state.in_flight.len();
            let counter = state.plugin_in_flight.get(plugin_id).cloned();
            (extracted, in_flight_removed, counter)
        };

        if let Some(counter) = plugin_counter {
            self.drain.wait_until_zero(&counter);
        }
        let cancelled = removed_tasks.len() + in_flight_cancelled;
        // Drop cancelled task closures OUTSIDE the scheduler lock.
        drop(removed_tasks);
        cancelled
    }

    fn clear(&self) {
        let removed_tasks = {
            let mut state = self.state.lock();
            let tasks = std::mem::take(&mut state.tasks);
            state.in_flight.clear();
            // Retain non-zero `plugin_in_flight` counters while draining so concurrent
            // `cancel_plugin(id)` calls still wait for in-flight tasks of `id`.
            state
                .plugin_in_flight
                .retain(|_, c| c.load(Ordering::SeqCst) > 0);
            tasks
        };
        self.drain.wait_until_zero(&self.total_in_flight);
        drop(removed_tasks);
        self.state
            .lock()
            .plugin_in_flight
            .retain(|_, c| c.load(Ordering::SeqCst) > 0);
    }

    fn tick(&self, current_tick: u64, server: &dyn ServerHandle) {
        let mut due_vec = Vec::new();
        {
            let mut state = self.state.lock();
            state.current_tick = current_tick;

            let existing = std::mem::take(&mut state.tasks);
            let mut remaining = Vec::with_capacity(existing.len());
            for task in existing {
                if task.next_run_tick <= current_tick {
                    let plugin_counter = Arc::clone(
                        state
                            .plugin_in_flight
                            .entry(task.plugin_id.clone())
                            .or_insert_with(|| Arc::new(AtomicUsize::new(0))),
                    );
                    // Mark `executing = 1` immediately upon moving into `due_vec` so cross-thread
                    // `cancel(id)` waits until this queued task's closure has actually dropped
                    // (while same-thread `cancel(id)` avoids self-deadlock via held counter tracking).
                    let executing = Arc::new(AtomicUsize::new(1));
                    plugin_counter.fetch_add(1, Ordering::SeqCst);
                    self.total_in_flight.fetch_add(1, Ordering::SeqCst);
                    crate::track_held_counter(&executing);
                    crate::track_held_counter(&plugin_counter);
                    crate::track_held_counter(&self.total_in_flight);
                    state.in_flight.insert(
                        task.id,
                        InFlightEntry {
                            plugin_id: task.plugin_id.clone(),
                            executing: Arc::clone(&executing),
                        },
                    );
                    due_vec.push(DueTask {
                        task,
                        plugin_counter,
                        executing,
                    });
                } else {
                    remaining.push(task);
                }
            }
            state.tasks = remaining;
        }

        if due_vec.is_empty() {
            return;
        }

        due_vec.sort_by_key(|d| (d.task.next_run_tick, d.task.id));
        let mut batch_guard = TickBatchGuard {
            backend: self,
            due: VecDeque::from(due_vec),
        };

        while let Some(due_task) = batch_guard.due.pop_front() {
            let DueTask {
                task,
                plugin_counter,
                executing,
            } = due_task;
            let _completion = TaskCompletionGuard {
                backend: self,
                plugin_counter,
                executing: Arc::clone(&executing),
            };

            let task_id = task.id;
            let plugin_id = task.plugin_id;

            match task.kind {
                TaskKind::OneShot(func) => {
                    let active = self.state.lock().in_flight.contains_key(&task_id);
                    if !active {
                        drop(func);
                        continue;
                    }
                    let _ok = func.invoke(server, &mut |msg| {
                        tracing::error!(
                            task_id = task_id.0,
                            plugin_id = %plugin_id,
                            panic = %msg,
                            "scheduled one-shot task panicked"
                        );
                    });
                    self.state.lock().in_flight.remove(&task_id);
                }
                TaskKind::Timer {
                    period_ticks,
                    mut func,
                } => {
                    let active = self.state.lock().in_flight.contains_key(&task_id);
                    if !active {
                        drop(func);
                        continue;
                    }

                    let ok = func.invoke(server, &mut |msg| {
                        tracing::error!(
                            task_id = task_id.0,
                            plugin_id = %plugin_id,
                            panic = %msg,
                            "scheduled timer task panicked; cancelling timer"
                        );
                    });
                    let func_to_drop = {
                        let mut state = self.state.lock();
                        let still_active = state.in_flight.remove(&task_id).is_some();
                        if ok && still_active {
                            let next_run_tick = current_tick.saturating_add(period_ticks);
                            state.tasks.push(ScheduledTask {
                                id: task_id,
                                plugin_id: plugin_id.clone(),
                                next_run_tick,
                                kind: TaskKind::Timer { period_ticks, func },
                            });
                            None
                        } else {
                            Some(func)
                        }
                    };
                    drop(func_to_drop);
                }
            }
        }
    }

    fn pending_count(&self) -> usize {
        let state = self.state.lock();
        state.tasks.len() + state.in_flight.len()
    }
}

/// Thread-safe, tick-driven task scheduler for plugins.
///
/// Tasks are executed without holding the scheduler lock, allowing tasks to schedule
/// or cancel other tasks (including themselves) without deadlocking. Internally delegates
/// all locking, queuing, and draining through a host-owned trait-object backend.
pub struct TaskScheduler {
    backend: Arc<dyn TaskSchedulerBackend>,
}

impl Default for TaskScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskScheduler {
    /// Creates an empty [`TaskScheduler`] backed by the calling host's allocator and lock table.
    pub fn new() -> Self {
        Self {
            backend: Arc::new(HostTaskSchedulerBackend::new()),
        }
    }

    /// Schedules a one-shot task to run after `delay_ticks` ticks.
    pub fn run_later<F>(&self, plugin_id: impl Into<String>, delay_ticks: u64, task: F) -> TaskId
    where
        F: FnOnce(&dyn ServerHandle) + Send + 'static,
    {
        let plugin_id = plugin_id.into();
        self.backend
            .run_later(&plugin_id, delay_ticks, ErasedOneShot::new(task))
    }

    /// Schedules a repeating task starting after `delay_ticks` and repeating every `period_ticks`.
    ///
    /// A `period_ticks` of `0` is clamped to `1` tick.
    pub fn run_timer<F>(
        &self,
        plugin_id: impl Into<String>,
        delay_ticks: u64,
        period_ticks: u64,
        task: F,
    ) -> TaskId
    where
        F: FnMut(&dyn ServerHandle) + Send + 'static,
    {
        let plugin_id = plugin_id.into();
        self.backend.run_timer(
            &plugin_id,
            delay_ticks,
            period_ticks,
            ErasedTimer::new(task),
        )
    }

    /// Cancels a scheduled task by [`TaskId`]. Returns `true` if the task was active.
    pub fn cancel(&self, id: TaskId) -> bool {
        self.backend.cancel(id)
    }

    /// Cancels all tasks belonging to `plugin_id` and waits for in-flight tasks from that plugin
    /// on other threads to complete. Returns the number cancelled.
    pub fn cancel_plugin(&self, plugin_id: &str) -> usize {
        self.backend.cancel_plugin(plugin_id)
    }

    /// Cancels all scheduled tasks and drains in-flight tasks on other threads.
    pub fn clear(&self) {
        self.backend.clear();
    }

    /// Advances the scheduler to `current_tick` and executes all due tasks.
    pub fn tick(&self, current_tick: u64, server: &dyn ServerHandle) {
        self.backend.tick(current_tick, server);
    }

    /// Returns the number of currently pending (and actively executing) tasks.
    pub fn pending_count(&self) -> usize {
        self.backend.pending_count()
    }
}
