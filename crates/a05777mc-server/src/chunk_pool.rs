//! Dedicated OS thread pool for off-Tokio chunk loading, wire encoding, and idle chunk unloading.
//!
//! Follows the Arc-cycle-free background worker ownership pattern (HANDOFF Section 7.3):
//! the outer [`ChunkLoadPool`] owns `JoinHandle`s and signals shutdown on [`Drop`], while worker
//! threads hold only `Arc<ChunkLoadPoolInner>` (never `ServerInner` or `ChunkLoadPool`).

use parking_lot::{Condvar, Mutex};
use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

/// Minimum number of worker threads allowed in a [`ChunkLoadPool`].
pub const MIN_CHUNK_LOAD_THREADS: usize = 1;

/// Maximum number of worker threads allowed in a [`ChunkLoadPool`].
pub const MAX_CHUNK_LOAD_THREADS: usize = 64;

type ChunkJob = Box<dyn FnOnce() + Send + 'static>;

struct ChunkLoadPoolInner {
    queue: Mutex<VecDeque<ChunkJob>>,
    cv: Condvar,
    closed: AtomicBool,
    pending_jobs: AtomicUsize,
}

/// Dedicated OS thread pool for blocking chunk I/O, compression/encoding, and world unloading
/// so Tokio async runtime worker threads remain responsive under high concurrency.
///
/// Worker threads only retain `Arc<ChunkLoadPoolInner>`, guaranteeing no reference cycle with
/// `ChunkLoadPool` or `ServerInner`. Dropping [`ChunkLoadPool`] cleanly drains unstarted jobs,
/// wakes all workers, and joins every OS thread.
pub struct ChunkLoadPool {
    inner: Arc<ChunkLoadPoolInner>,
    workers: Mutex<Vec<JoinHandle<()>>>,
    thread_count: usize,
}

impl fmt::Debug for ChunkLoadPool {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChunkLoadPool")
            .field("thread_count", &self.thread_count)
            .field("pending_jobs", &self.pending_jobs())
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl Drop for ChunkLoadPool {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl ChunkLoadPool {
    /// Creates a new [`ChunkLoadPool`] with `num_threads` clamped to `1..=64`.
    ///
    /// Spawns named OS worker threads (`a05777mc-chunk-0`, `a05777mc-chunk-1`, ...). Each worker
    /// executes queued jobs in FIFO order inside `catch_unwind` so a panicking job logs an error
    /// and never terminates the worker thread.
    pub fn new(num_threads: usize) -> Self {
        let clamped = num_threads.clamp(MIN_CHUNK_LOAD_THREADS, MAX_CHUNK_LOAD_THREADS);
        let inner = Arc::new(ChunkLoadPoolInner {
            queue: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            pending_jobs: AtomicUsize::new(0),
        });

        let mut workers = Vec::with_capacity(clamped);
        for idx in 0..clamped {
            let worker_inner = Arc::clone(&inner);
            let worker_name = format!("a05777mc-chunk-{idx}");
            match thread::Builder::new()
                .name(worker_name.clone())
                .spawn(move || worker_loop(worker_inner, idx))
            {
                Ok(handle) => workers.push(handle),
                Err(err) => {
                    tracing::error!(
                        worker = %worker_name,
                        error = %err,
                        "failed to spawn chunk load pool worker thread"
                    );
                }
            }
        }

        let thread_count = workers.len();
        if thread_count == 0 {
            inner.closed.store(true, Ordering::Release);
        }

        Self {
            inner,
            workers: Mutex::new(workers),
            thread_count,
        }
    }

    /// Returns the number of dedicated OS worker threads spawned for this pool.
    pub fn thread_count(&self) -> usize {
        self.thread_count
    }

    /// Returns the number of queued jobs currently waiting to be picked up by a worker.
    pub fn pending_jobs(&self) -> usize {
        self.inner.pending_jobs.load(Ordering::Acquire)
    }

    /// Returns `true` if [`Self::shutdown`] has been initiated (or the pool failed to spawn workers).
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Enqueues a blocking job onto the pool in FIFO order.
    ///
    /// Returns `false` without enqueuing if the pool is already shut down; otherwise returns `true`.
    pub fn spawn<F: FnOnce() + Send + 'static>(&self, job: F) -> bool {
        if self.inner.closed.load(Ordering::Acquire) {
            return false;
        }
        let boxed: ChunkJob = Box::new(job);
        {
            let mut queue = self.inner.queue.lock();
            if self.inner.closed.load(Ordering::Acquire) {
                return false;
            }
            queue.push_back(boxed);
            self.inner.pending_jobs.fetch_add(1, Ordering::AcqRel);
        }
        self.inner.cv.notify_one();
        true
    }

    /// Submits a blocking job to the pool and asynchronously awaits its result without holding
    /// any synchronous lock across `.await`.
    ///
    /// Returns `None` if the pool is shut down before the job starts or if the job panics.
    pub async fn spawn_result<F, T>(&self, job: F) -> Option<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let enqueued = self.spawn(move || {
            let value = job();
            let _ = tx.send(value);
        });
        if !enqueued {
            return None;
        }
        rx.await.ok()
    }

    /// Idempotently closes the pool, drops any remaining unstarted jobs, wakes all idle workers,
    /// and joins every worker thread handle.
    pub fn shutdown(&self) {
        let dropped_jobs = {
            let mut queue = self.inner.queue.lock();
            self.inner.closed.store(true, Ordering::Release);
            let drained = std::mem::take(&mut *queue);
            self.inner.pending_jobs.store(0, Ordering::Release);
            drained
        };
        self.inner.cv.notify_all();
        // Drop drained closures after releasing `queue` so arbitrary Drop impls (including
        // waking cancelled oneshot receivers) cannot contend with or re-enter `queue`.
        drop(dropped_jobs);

        let handles = {
            let mut workers = self.workers.lock();
            std::mem::take(&mut *workers)
        };
        let current_id = thread::current().id();
        for handle in handles {
            if handle.thread().id() == current_id {
                tracing::warn!(
                    worker = handle.thread().name().unwrap_or("a05777mc-chunk"),
                    "skipping self-join during ChunkLoadPool::shutdown"
                );
                continue;
            }
            if let Err(payload) = handle.join() {
                tracing::error!(
                    panic = %panic_payload_message(payload.as_ref()),
                    "chunk load pool worker thread exited with panic"
                );
            }
        }
    }
}

fn next_job(inner: &ChunkLoadPoolInner) -> Option<ChunkJob> {
    let mut queue = inner.queue.lock();
    loop {
        if let Some(job) = queue.pop_front() {
            inner.pending_jobs.fetch_sub(1, Ordering::AcqRel);
            return Some(job);
        }
        if inner.closed.load(Ordering::Acquire) {
            return None;
        }
        inner.cv.wait(&mut queue);
    }
}

fn worker_loop(inner: Arc<ChunkLoadPoolInner>, worker_idx: usize) {
    while let Some(job) = next_job(&inner) {
        if let Err(payload) = catch_unwind(AssertUnwindSafe(job)) {
            tracing::error!(
                worker = worker_idx,
                panic = %panic_payload_message(payload.as_ref()),
                "chunk load pool worker caught panic in job"
            );
        }
    }
}

fn panic_payload_message(payload: &(dyn Any + Send)) -> &str {
    if let Some(msg) = payload.downcast_ref::<&'static str>() {
        msg
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.as_str()
    } else {
        "non-string panic payload"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Barrier};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn thread_count_clamping_and_worker_names() {
        assert_send_sync::<ChunkLoadPool>();

        let min_pool = ChunkLoadPool::new(0);
        assert_eq!(min_pool.thread_count(), 1);
        let (tx, rx) = mpsc::channel();
        assert!(min_pool.spawn(move || {
            let name = thread::current().name().unwrap_or_default().to_string();
            let _ = tx.send(name);
        }));
        assert_eq!(
            rx.recv().expect("worker should report its thread name"),
            "a05777mc-chunk-0"
        );
        min_pool.shutdown();
        assert_eq!(Arc::strong_count(&min_pool.inner), 1);

        let mid_pool = ChunkLoadPool::new(4);
        assert_eq!(mid_pool.thread_count(), 4);
        let barrier = Arc::new(Barrier::new(4));
        let names = Arc::new(Mutex::new(Vec::with_capacity(4)));
        let (done_tx, done_rx) = mpsc::channel();
        for _ in 0..4 {
            let b = Arc::clone(&barrier);
            let n = Arc::clone(&names);
            let tx = done_tx.clone();
            assert!(mid_pool.spawn(move || {
                // All 4 OS workers must arrive simultaneously to pass this barrier.
                b.wait();
                let name = thread::current().name().unwrap_or_default().to_string();
                n.lock().push(name);
                let _ = tx.send(());
            }));
        }
        drop(done_tx);
        for _ in 0..4 {
            done_rx.recv().expect("all 4 concurrent jobs should finish");
        }
        let mut collected = names.lock().clone();
        collected.sort();
        assert_eq!(
            collected,
            [
                "a05777mc-chunk-0",
                "a05777mc-chunk-1",
                "a05777mc-chunk-2",
                "a05777mc-chunk-3",
            ]
        );
        mid_pool.shutdown();
        assert_eq!(Arc::strong_count(&mid_pool.inner), 1);

        let max_pool = ChunkLoadPool::new(100);
        assert_eq!(max_pool.thread_count(), 64);
        max_pool.shutdown();
        assert_eq!(Arc::strong_count(&max_pool.inner), 1);
    }

    #[test]
    fn fifo_order_and_pending_jobs_tracking() {
        let pool = ChunkLoadPool::new(1);
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();

        assert!(pool.spawn(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        }));
        started_rx.recv().expect("blocker job should start");

        let order = Arc::new(Mutex::new(Vec::with_capacity(8)));
        for idx in 0..8usize {
            let order = Arc::clone(&order);
            assert!(pool.spawn(move || {
                order.lock().push(idx);
            }));
        }
        assert_eq!(pool.pending_jobs(), 8);

        let (done_tx, done_rx) = mpsc::channel();
        assert!(pool.spawn(move || {
            let _ = done_tx.send(());
        }));
        assert_eq!(pool.pending_jobs(), 9);

        let _ = release_tx.send(());
        done_rx.recv().expect("sentinel job should finish");

        assert_eq!(*order.lock(), [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(pool.pending_jobs(), 0);
        pool.shutdown();
    }

    #[tokio::test]
    async fn concurrent_spawn_and_async_spawn_result() {
        let pool = Arc::new(ChunkLoadPool::new(4));
        let spawn_counter = Arc::new(AtomicUsize::new(0));
        let (done_tx, mut done_rx) = tokio::sync::mpsc::unbounded_channel();

        for _ in 0..32 {
            let counter = Arc::clone(&spawn_counter);
            let tx = done_tx.clone();
            assert!(pool.spawn(move || {
                counter.fetch_add(1, Ordering::AcqRel);
                let _ = tx.send(());
            }));
        }
        drop(done_tx);

        let mut tasks = Vec::with_capacity(32);
        for i in 0..32usize {
            let pool = Arc::clone(&pool);
            tasks.push(tokio::spawn(async move {
                pool.spawn_result(move || i * 3 + 1).await
            }));
        }

        for (i, handle) in tasks.into_iter().enumerate() {
            let res = handle.await.expect("tokio task should not panic");
            assert_eq!(res, Some(i * 3 + 1));
        }

        let mut completed = 0usize;
        while done_rx.recv().await.is_some() {
            completed += 1;
        }
        assert_eq!(completed, 32);
        assert_eq!(spawn_counter.load(Ordering::Acquire), 32);
        assert_eq!(pool.pending_jobs(), 0);

        // Verify dropping a `spawn_result` future before completion does not break workers.
        let (gate_tx, gate_rx) = mpsc::channel();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let cancelled_pool = Arc::clone(&pool);
        let cancelled_task = tokio::spawn(async move {
            cancelled_pool
                .spawn_result(move || {
                    let _ = started_tx.send(());
                    let _ = gate_rx.recv();
                    999usize
                })
                .await
        });
        started_rx
            .await
            .expect("cancellable job should start on worker");
        cancelled_task.abort();
        let _ = cancelled_task.await;
        let _ = gate_tx.send(());

        assert_eq!(pool.spawn_result(|| 42usize).await, Some(42));
        pool.shutdown();
        assert_eq!(Arc::strong_count(&pool.inner), 1);
    }

    #[tokio::test]
    async fn worker_survives_panicking_jobs() {
        let pool = ChunkLoadPool::new(1);

        let thread_before = pool
            .spawn_result(|| thread::current().id())
            .await
            .expect("initial job should succeed");

        assert!(pool.spawn(|| {
            panic!("intentional static str panic in chunk job");
        }));

        let panic_res: Option<usize> = pool
            .spawn_result(|| {
                let code = 404;
                panic!("intentional formatted panic: {code}");
            })
            .await;
        assert_eq!(panic_res, None);

        assert!(pool.spawn(|| {
            std::panic::panic_any(12345u32);
        }));

        let (thread_after, answer) = pool
            .spawn_result(|| (thread::current().id(), 1337usize))
            .await
            .expect("single worker must remain alive after panicking jobs");
        assert_eq!(answer, 1337);
        assert_eq!(thread_after, thread_before);
        assert_eq!(pool.pending_jobs(), 0);

        pool.shutdown();
        assert_eq!(Arc::strong_count(&pool.inner), 1);
    }

    #[tokio::test]
    async fn shutdown_drains_unstarted_jobs_is_idempotent_and_has_no_arc_leak() {
        let pool = Arc::new(ChunkLoadPool::new(1));
        assert!(!pool.is_closed());
        // 1 owned by `ChunkLoadPool`, 1 owned by the single worker thread.
        assert_eq!(Arc::strong_count(&pool.inner), 2);

        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        assert!(pool.spawn(move || {
            let _ = started_tx.send(());
            let _ = release_rx.recv();
        }));
        started_rx.await.expect("in-flight job should start");

        let ran_unstarted = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let counter = Arc::clone(&ran_unstarted);
            assert!(pool.spawn(move || {
                counter.fetch_add(1, Ordering::AcqRel);
            }));
        }

        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel::<usize>();
        assert!(pool.spawn(move || {
            let _ = dropped_tx.send(77);
        }));
        assert_eq!(pool.pending_jobs(), 4);

        let pool_for_releaser = Arc::clone(&pool);
        let releaser = thread::spawn(move || {
            while !pool_for_releaser.is_closed() {
                thread::yield_now();
            }
            let _ = release_tx.send(());
        });

        pool.shutdown();
        releaser.join().expect("releaser thread should exit cleanly");

        assert!(pool.is_closed());
        assert_eq!(pool.pending_jobs(), 0);
        assert_eq!(ran_unstarted.load(Ordering::Acquire), 0);
        assert!(dropped_rx.await.is_err());
        assert_eq!(Arc::strong_count(&pool.inner), 1);

        // Post-shutdown submissions must be rejected cleanly without hanging.
        assert!(!pool.spawn(|| {}));
        assert_eq!(pool.spawn_result(|| 123usize).await, None);
        assert_eq!(pool.pending_jobs(), 0);

        // Calling shutdown again must be completely idempotent.
        pool.shutdown();
        assert_eq!(Arc::strong_count(&pool.inner), 1);
    }

    #[test]
    fn drop_joins_all_workers_and_releases_inner() {
        let pool = ChunkLoadPool::new(4);
        let weak_inner = Arc::downgrade(&pool.inner);
        assert_eq!(weak_inner.strong_count(), 5);

        let (tx, rx) = mpsc::channel();
        assert!(pool.spawn(move || {
            let _ = tx.send(7usize);
        }));
        assert_eq!(rx.recv().expect("job should complete before drop"), 7);

        drop(pool);
        assert_eq!(weak_inner.strong_count(), 0);
        assert!(weak_inner.upgrade().is_none());
    }
}
