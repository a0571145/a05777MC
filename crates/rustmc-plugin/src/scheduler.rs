//! Tick-based task scheduler supporting one-shot delayed and repeating timer tasks.

use crate::server_api::ServerHandle;
use parking_lot::Mutex;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};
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
    plugin_id: Arc<str>,
    next_run_tick: u64,
    executing: Arc<AtomicUsize>,
    kind: TaskKind,
}

struct InFlightEntry {
    plugin_id: Arc<str>,
    executing: Arc<AtomicUsize>,
}

#[derive(Default)]
struct SchedulerState {
    current_tick: u64,
    /// Min-heap ordered by `(next_run_tick, TaskId)` for O(1) quiet-tick checks.
    /// Cancelled task IDs are lazily discarded on pop or compacted when stale entries grow.
    heap: BinaryHeap<Reverse<(u64, TaskId)>>,
    tasks: HashMap<TaskId, ScheduledTask>,
    /// Tracks all tasks currently in the active `tick()` due batch (both queued-for-this-tick
    /// and currently executing) so `cancel` / `cancel_plugin` skips unstarted same-tick tasks
    /// and prevents self-cancelled timers from rescheduling.
    in_flight: HashMap<TaskId, InFlightEntry>,
    plugin_in_flight: HashMap<Arc<str>, Arc<AtomicUsize>>,
}

impl SchedulerState {
    fn intern_plugin_id(&self, plugin_id: &str) -> Arc<str> {
        if let Some((existing, _)) = self.plugin_in_flight.get_key_value(plugin_id) {
            Arc::clone(existing)
        } else {
            Arc::<str>::from(plugin_id)
        }
    }

    fn maybe_compact_heap(&mut self) {
        if self.heap.len() > self.tasks.len().saturating_mul(4).max(64) {
            let tasks = &self.tasks;
            self.heap.retain(|Reverse((_, id))| tasks.contains_key(id));
        }
    }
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
        let mut to_untrack: Vec<(Arc<AtomicUsize>, Arc<AtomicUsize>)> =
            Vec::with_capacity(remaining.len());
        for item in remaining {
            let DueTask {
                task,
                plugin_counter,
            } = item;
            let executing = Arc::clone(&task.executing);
            // `ErasedOneShot::drop` / `ErasedTimer::drop` catch panics inside their DSO.
            drop(task);
            executing.fetch_sub(1, Ordering::AcqRel);
            plugin_counter.fetch_sub(1, Ordering::AcqRel);
            self.backend.total_in_flight.fetch_sub(1, Ordering::AcqRel);
            to_untrack.push((executing, plugin_counter));
        }
        crate::with_held_counters(|held| {
            for (executing, plugin_counter) in &to_untrack {
                crate::untrack_held_counter_in(held, executing, 1);
                crate::untrack_held_counter_in(held, plugin_counter, 1);
            }
            crate::untrack_held_counter_in(held, &self.backend.total_in_flight, to_untrack.len());
        });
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
        self.executing.fetch_sub(1, Ordering::AcqRel);
        self.plugin_counter.fetch_sub(1, Ordering::AcqRel);
        self.backend.total_in_flight.fetch_sub(1, Ordering::AcqRel);
        crate::with_held_counters(|held| {
            crate::untrack_held_counter_in(held, &self.executing, 1);
            crate::untrack_held_counter_in(held, &self.plugin_counter, 1);
            crate::untrack_held_counter_in(held, &self.backend.total_in_flight, 1);
        });
        self.backend.drain.notify_if_waiters();
    }
}

impl TaskSchedulerBackend for HostTaskSchedulerBackend {
    fn run_later(&self, plugin_id: &str, delay_ticks: u64, task: ErasedOneShot) -> TaskId {
        let id = TaskId(self.next_id.fetch_add(1, Ordering::Relaxed) + 1);
        let mut state = self.state.lock();
        let plugin_id_arc = state.intern_plugin_id(plugin_id);
        let next_run_tick = state.current_tick.saturating_add(delay_ticks);
        state.tasks.insert(
            id,
            ScheduledTask {
                id,
                plugin_id: plugin_id_arc,
                next_run_tick,
                executing: Arc::new(AtomicUsize::new(0)),
                kind: TaskKind::OneShot(task),
            },
        );
        state.heap.push(Reverse((next_run_tick, id)));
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
        let mut state = self.state.lock();
        let plugin_id_arc = state.intern_plugin_id(plugin_id);
        let next_run_tick = state.current_tick.saturating_add(delay_ticks);
        state.tasks.insert(
            id,
            ScheduledTask {
                id,
                plugin_id: plugin_id_arc,
                next_run_tick,
                executing: Arc::new(AtomicUsize::new(0)),
                kind: TaskKind::Timer {
                    period_ticks,
                    func: task,
                },
            },
        );
        state.heap.push(Reverse((next_run_tick, id)));
        id
    }

    fn cancel(&self, id: TaskId) -> bool {
        let (removed_task, in_flight_entry): (Option<ScheduledTask>, Option<InFlightEntry>) = {
            let mut state = self.state.lock();
            if let Some(task) = state.tasks.remove(&id) {
                state.maybe_compact_heap();
                (Some(task), None)
            } else {
                (None, state.in_flight.remove(&id))
            }
        };

        if let Some(entry) = in_flight_entry {
            self.drain.wait_until_zero(&entry.executing);
            return true;
        }
        if let Some(task) = removed_task {
            // If this repeating timer was just rescheduled before the prior tick's
            // `TaskCompletionGuard` finished dropping, wait for it to drain before dropping.
            self.drain.wait_until_zero(&task.executing);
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
            let matching_ids: Vec<TaskId> = state
                .tasks
                .iter()
                .filter(|(_, task)| &*task.plugin_id == plugin_id)
                .map(|(id, _)| *id)
                .collect();
            let mut extracted = Vec::with_capacity(matching_ids.len());
            for id in matching_ids {
                if let Some(task) = state.tasks.remove(&id) {
                    extracted.push(task);
                }
            }
            if !extracted.is_empty() {
                state.maybe_compact_heap();
            }

            let in_flight_before = state.in_flight.len();
            state
                .in_flight
                .retain(|_, entry| &*entry.plugin_id != plugin_id);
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
            state.heap.clear();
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
        let mut due_vec: Vec<DueTask> = Vec::new();
        {
            let mut state = self.state.lock();
            state.current_tick = current_tick;

            while let Some(&Reverse((scheduled_tick, id))) = state.heap.peek() {
                if scheduled_tick > current_tick {
                    break;
                }
                state.heap.pop();
                let matches = state
                    .tasks
                    .get(&id)
                    .is_some_and(|t| t.next_run_tick == scheduled_tick);
                if !matches {
                    continue;
                }
                let Some(task) = state.tasks.remove(&id) else {
                    continue;
                };
                let plugin_counter = if let Some(counter) = state.plugin_in_flight.get(&task.plugin_id) {
                    Arc::clone(counter)
                } else {
                    let counter = Arc::new(AtomicUsize::new(0));
                    state
                        .plugin_in_flight
                        .insert(Arc::clone(&task.plugin_id), Arc::clone(&counter));
                    counter
                };
                // Increment `executing` immediately upon moving into `due_vec` so cross-thread
                // `cancel(id)` waits until this queued task's closure has actually dropped
                // (while same-thread `cancel(id)` avoids self-deadlock via held counter tracking).
                task.executing.fetch_add(1, Ordering::AcqRel);
                plugin_counter.fetch_add(1, Ordering::AcqRel);
                self.total_in_flight.fetch_add(1, Ordering::AcqRel);
                state.in_flight.insert(
                    task.id,
                    InFlightEntry {
                        plugin_id: Arc::clone(&task.plugin_id),
                        executing: Arc::clone(&task.executing),
                    },
                );
                due_vec.push(DueTask {
                    task,
                    plugin_counter,
                });
            }
        }

        if due_vec.is_empty() {
            return;
        }

        crate::with_held_counters(|held| {
            for item in &due_vec {
                crate::track_held_counter_in(held, &item.task.executing, 1);
                crate::track_held_counter_in(held, &item.plugin_counter, 1);
            }
            crate::track_held_counter_in(held, &self.total_in_flight, due_vec.len());
        });

        // `BinaryHeap<Reverse<(u64, TaskId)>>` already pops in `(next_run_tick, TaskId)` order.
        let mut batch_guard = TickBatchGuard {
            backend: self,
            due: VecDeque::from(due_vec),
        };

        while let Some(due_task) = batch_guard.due.pop_front() {
            let DueTask {
                task,
                plugin_counter,
            } = due_task;
            let executing = task.executing;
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
                            state.tasks.insert(
                                task_id,
                                ScheduledTask {
                                    id: task_id,
                                    plugin_id,
                                    next_run_tick,
                                    executing,
                                    kind: TaskKind::Timer { period_ticks, func },
                                },
                            );
                            state.heap.push(Reverse((next_run_tick, task_id)));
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_api::testing::MockServerHandle;

    #[test]
    fn erased_oneshot_and_timer_contain_drop_bomb_in_call_and_drop() {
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

        struct DropBombClosure(bool);
        impl Drop for DropBombClosure {
            fn drop(&mut self) {
                std::panic::panic_any(DropBomb);
            }
        }

        let server = MockServerHandle::new();

        // ErasedOneShot::call_erased contains DropBomb.
        let oneshot_call = ErasedOneShot::new(|_server| {
            std::panic::panic_any(DropBomb);
        });
        let mut oneshot_panic = None;
        assert!(!oneshot_call.invoke(&server, &mut |m| oneshot_panic = Some(m.to_owned())));
        assert_eq!(oneshot_panic.as_deref(), Some("non-string panic payload"));

        // ErasedOneShot::drop_erased contains DropBomb when dropped without invoking.
        let guard_oneshot = DropBombClosure(true);
        let oneshot_drop = ErasedOneShot::new(move |_server| {
            let g = &guard_oneshot;
            if g.0 {
                std::panic::panic_any(DropBomb);
            }
        });
        drop(oneshot_drop);

        // ErasedTimer::call_erased and drop_erased both contain DropBomb.
        let guard_timer = DropBombClosure(true);
        let mut timer = ErasedTimer::new(move |_server| {
            let g = &guard_timer;
            if g.0 {
                std::panic::panic_any(DropBomb);
            }
        });
        let mut timer_panic = None;
        assert!(!timer.invoke(&server, &mut |m| timer_panic = Some(m.to_owned())));
        assert_eq!(timer_panic.as_deref(), Some("non-string panic payload"));
        drop(timer);
    }
}
