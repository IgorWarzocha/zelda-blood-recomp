//! Bounded, source-only preparation. No bindings or executable readiness.
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

const WORKERS: usize = 2;
const QUEUED: usize = 64;
const QUEUED_BYTES: usize = 8 * 1024 * 1024;
const DETAIL: u64 = 64;

#[derive(Debug)]
struct Timing {
    sequence: u64,
    queued: u64,
    started: AtomicU64,
    ready: AtomicU64,
    consumed: AtomicBool,
}

struct Entry {
    source: Weak<Source>,
    timing: Arc<Timing>,
    bytes: usize,
}

struct Job {
    identity: [u8; 32],
    source: Weak<Source>,
    timing: Arc<Timing>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    // Credits cover unused results too, not merely the waiting backlog.
    bytes: usize,
    entries: HashMap<[u8; 32], Entry>,
}

struct Pool {
    epoch: Instant,
    queue: Mutex<Queue>,
    wake: Condvar,
    submitted: AtomicU64,
    skipped: AtomicU64,
    completed: AtomicU64,
    workers: AtomicU64,
}

static POOL: OnceLock<Arc<Pool>> = OnceLock::new();

fn pool() -> &'static Arc<Pool> {
    POOL.get_or_init(Pool::start)
}

impl Pool {
    fn start() -> Arc<Self> {
        let pool = Arc::new(Self {
            epoch: Instant::now(),
            queue: Mutex::new(Queue::default()),
            wake: Condvar::new(),
            submitted: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            completed: AtomicU64::new(0),
            workers: AtomicU64::new(0),
        });
        // Workers wait on the queue; publication below precedes their first job.
        let mut workers = 0;
        for index in 0..WORKERS {
            let owner = Arc::clone(&pool);
            match std::thread::Builder::new()
                .name(format!("source-analysis-{index}"))
                .spawn(move || owner.run())
            {
                Ok(_) => workers += 1,
                Err(error) => eprintln!(
                    "native.source_analysis worker_start_failed={error}; ordinary consumer analysis retained"
                ),
            }
        }
        pool.workers.store(workers, Ordering::Release);
        pool
    }

    fn now(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64 + 1
    }

    fn run(&self) {
        loop {
            let job = {
                let mut queue = self.queue.lock().expect("source analysis queue poisoned");
                while queue.jobs.is_empty() {
                    queue = self
                        .wake
                        .wait(queue)
                        .expect("source analysis queue poisoned");
                }
                queue.jobs.pop_front().unwrap()
            };
            job.timing.started.store(self.now(), Ordering::Release);
            let result = job.source.upgrade().map(|source| source.analysis());
            let ready = self.now();
            job.timing.ready.store(ready, Ordering::Release);
            let completed = self.completed.fetch_add(1, Ordering::Relaxed) + 1;
            if job.timing.sequence <= DETAIL || completed.is_power_of_two() {
                eprintln!(
                    "native.source_analysis sequence={} source={:02x?} queued_us={} started_us={} ready_us={} result={:?} completed={} skipped={}; immutable analysis only",
                    job.timing.sequence,
                    job.identity,
                    job.timing.queued,
                    job.timing.started.load(Ordering::Acquire),
                    ready,
                    result.as_ref().map(|result| result.as_ref().map(|_| ())),
                    completed,
                    self.skipped.load(Ordering::Relaxed),
                );
            }
        }
    }
}

impl Source {
    /// Try scheduling immutable analysis after publishing a real program owner.
    /// Contention/capacity leave the normal consumer's OnceLock path unchanged.
    pub fn queue_analysis(self: &Arc<Self>) {
        if self.decoded.get().is_some() {
            return;
        }
        let pool = pool();
        if pool.workers.load(Ordering::Acquire) == 0 {
            return;
        }
        let identity = self.identity();
        let bytes = self.control.len().saturating_add(self.code.len());
        let Ok(mut queue) = pool.queue.try_lock() else {
            pool.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let mut retired_bytes = 0;
        queue.entries.retain(|_, entry| {
            let live = entry.source.strong_count() != 0;
            if !live {
                retired_bytes += entry.bytes;
            }
            live
        });
        queue.bytes -= retired_bytes;
        if queue.entries.contains_key(&identity) {
            return;
        }
        if queue.jobs.len() >= QUEUED
            || queue.entries.len() >= QUEUED
            || bytes > QUEUED_BYTES.saturating_sub(queue.bytes)
        {
            pool.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let sequence = pool.submitted.fetch_add(1, Ordering::Relaxed) + 1;
        let timing = Arc::new(Timing {
            sequence,
            queued: pool.now(),
            started: AtomicU64::new(0),
            ready: AtomicU64::new(0),
            consumed: AtomicBool::new(false),
        });
        let source = Arc::downgrade(self);
        queue.entries.insert(
            identity,
            Entry {
                source: source.clone(),
                timing: Arc::clone(&timing),
                bytes,
            },
        );
        queue.jobs.push_back(Job {
            identity,
            source,
            timing,
        });
        queue.bytes += bytes;
        drop(queue);
        pool.wake.notify_one();
    }

    /// Ordinary analysis, with bounded first-consumer timing for scheduled work.
    pub fn prepared_analysis(&self) -> Result<Arc<Analysis>, Error> {
        let timing = POOL.get().and_then(|pool| {
            pool.queue
                .lock()
                .expect("source analysis queue poisoned")
                .entries
                .get(&self.identity())
                .filter(|entry| std::ptr::eq(entry.source.as_ptr(), self))
                .map(|entry| Arc::clone(&entry.timing))
        });
        let Some(timing) = timing.filter(|timing| !timing.consumed.swap(true, Ordering::AcqRel))
        else {
            return self.analysis();
        };
        let pool = pool();
        let consumer = pool.now();
        let before = Instant::now();
        let already_ready = self.decoded.get().is_some();
        let result = self.analysis();
        let analysis_us = before.elapsed().as_micros();
        // An actual consumer now owns the decoded lifetime. Release only its
        // speculation credit; no analysis or runtime owner is discarded.
        {
            let mut queue = pool.queue.lock().expect("source analysis queue poisoned");
            if let Some(entry) = queue.entries.remove(&self.identity()) {
                queue.bytes -= entry.bytes;
            }
        }
        if timing.sequence <= DETAIL || timing.sequence.is_power_of_two() {
            eprintln!(
                "native.source_analysis_consumer sequence={} source={:02x?} consumer_us={} queued_us={} started_us={} ready_us={} already_ready={} analysis_us={} success={}",
                timing.sequence,
                self.identity(),
                consumer,
                timing.queued,
                timing.started.load(Ordering::Acquire),
                timing.ready.load(Ordering::Acquire),
                already_ready,
                analysis_us,
                result.is_ok(),
            );
        }
        result
    }
}
