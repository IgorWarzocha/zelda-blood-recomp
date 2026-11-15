//! Bounded, source-only preparation. No bindings or executable readiness.
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

const QUEUED: usize = 64;
const QUEUED_BYTES: usize = 8 * 1024 * 1024;
const DETAIL: u64 = 64;

#[derive(Debug)]
struct Timing {
    sequence: u64,
    queued: u64,
    started: AtomicU64,
    ready: AtomicU64,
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
        let cpu_slots = std::thread::available_parallelism().map_or_else(
            |error| {
                eprintln!(
                    "native.source_analysis cpu_capacity_unknown={error}; one worker fallback"
                );
                1
            },
            usize::from,
        );
        for index in 0..cpu_slots.min(QUEUED) {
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
            // Reuse the platform's minimum compiler/system headroom boundary.
            // This is a pressure stop, NOT an estimate or cap on decoded RAM.
            let pressure = platform::memory::memory_pressure();
            let headroom = platform::memory::CompilationPermit::driver_headroom(0);
            let admitted = pressure.is_some_and(|pressure| pressure.available_bytes >= headroom);
            let result = if admitted {
                job.source.upgrade().map(|source| source.analysis())
            } else {
                let mut queue = self.queue.lock().expect("source analysis queue poisoned");
                if queue
                    .entries
                    .get(&job.identity)
                    .is_some_and(|entry| Arc::ptr_eq(&entry.timing, &job.timing))
                {
                    let entry = queue.entries.remove(&job.identity).unwrap();
                    queue.bytes -= entry.bytes;
                }
                None
            };
            let ready = result.as_ref().map_or(0, |_| self.now());
            job.timing.ready.store(ready, Ordering::Release);
            let completed = self.completed.fetch_add(1, Ordering::Relaxed) + 1;
            let skipped = if admitted {
                self.skipped.load(Ordering::Relaxed)
            } else {
                self.skipped.fetch_add(1, Ordering::Relaxed) + 1
            };
            if job.timing.sequence <= DETAIL
                || completed.is_power_of_two()
                || (!admitted && skipped.is_power_of_two())
            {
                eprintln!(
                    "native.source_analysis sequence={} source={:02x?} queued_us={} started_us={} ready_us={} result={:?} completed={} skipped={} workers={} pressure_admitted={} available_bytes={:?} required_headroom={}; immutable analysis only, headroom is not a decoded-memory bound",
                    job.timing.sequence,
                    job.identity,
                    job.timing.queued,
                    job.timing.started.load(Ordering::Acquire),
                    ready,
                    result.as_ref().map(|result| result.as_ref().map(|_| ())),
                    completed,
                    skipped,
                    self.workers.load(Ordering::Acquire),
                    admitted,
                    pressure.map(|pressure| pressure.available_bytes),
                    headroom,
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

    /// Observe a new actual live-product request, never a warm per-draw hit.
    /// This follows analysis/typed planning; it does not measure analysis join.
    pub fn observe_analysis_use(&self) {
        let Some(pool) = POOL.get() else { return };
        let identity = self.identity();
        let timing = {
            let mut queue = pool.queue.lock().expect("source analysis queue poisoned");
            if !queue
                .entries
                .get(&identity)
                .is_some_and(|entry| std::ptr::eq(entry.source.as_ptr(), self))
            {
                return;
            }
            let entry = queue.entries.remove(&identity).unwrap();
            // Actual use takes over the decoded lifetime; release only its
            // speculation credit, never the real Source or analysis owner.
            queue.bytes -= entry.bytes;
            entry.timing
        };
        if timing.sequence <= DETAIL || timing.sequence.is_power_of_two() {
            eprintln!(
                "native.source_analysis_live_request sequence={} source={:02x?} observed_us={} queued_us={} started_us={} worker_ready_us={} decoded_ready={}; observation follows analysis and typed planning, not an exact first-use/join timestamp",
                timing.sequence,
                identity,
                pool.now(),
                timing.queued,
                timing.started.load(Ordering::Acquire),
                timing.ready.load(Ordering::Acquire),
                self.decoded.get().is_some(),
            );
        }
    }
}
