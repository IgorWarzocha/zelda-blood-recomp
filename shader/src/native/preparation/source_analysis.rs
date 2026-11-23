//! Prepare recorded program binds through Ampere's existing byte-accounted cache.
//! Only demand fills a Source OnceLock; unused speculation must be evictable.
use super::*;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};
mod demand;
mod flight;
mod known;
use demand::Demand;
pub use demand::{PacketSourceObserver, PacketSourceSample};
pub use flight::SourceAnalysisFailure;
pub(super) use flight::inherit_failure;
pub use known::KnownComputeSources;

const BACKLOG: usize = 64;
const INPUT_BYTES: usize = 8 * 1024 * 1024;
// Weak observation metadata, not another owner/cache of decoded programs.
const READY_RECEIPTS: usize = 128;
const DETAIL: u64 = 64;

struct Timing {
    sequence: u64,
    queued: u64,
    started: AtomicU64,
    ready: AtomicU64,
}

struct Entry {
    source: Weak<Source>,
    timing: Arc<Timing>,
    finished: bool,
    failed: bool,
    analysis: Option<Weak<Analysis>>,
}

struct Job {
    identity: [u8; 32],
    source: Weak<Source>,
    bytes: usize,
    timing: Arc<Timing>,
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    flights: flight::Flights,
    known: known::Known,
    demand: Option<Arc<Demand>>,
    running: Vec<[u8; 32]>,
    bytes: usize,
    entries: HashMap<[u8; 32], Entry>,
    submitted: u64,
    completed: u64,
    coalesced: u64,
    superseded: u64,
    retired_unused: u64,
    pressure: u64,
    expired: u64,
    failures: u64,
    requests: u64,
    observed: u64,
    reused: u64,
    evicted_before_use: u64,
    pending_requests: u64,
}

impl Queue {
    fn forget_job(&mut self, job: &Job) {
        if self
            .entries
            .get(&job.identity)
            .is_some_and(|entry| Arc::ptr_eq(&entry.timing, &job.timing))
        {
            self.entries.remove(&job.identity);
        }
    }

    fn retire_ready(&mut self) {
        while self.entries.values().filter(|entry| entry.finished).count() > READY_RECEIPTS {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| entry.finished)
                .min_by_key(|(_, entry)| entry.timing.sequence)
                .map(|(key, _)| *key)
                .unwrap();
            self.entries.remove(&oldest);
            self.retired_unused += 1;
        }
    }

    fn progress(&self) -> Progress {
        Progress {
            submitted: self.submitted,
            completed: self.completed,
            queued: self.jobs.len(),
            input_bytes: self.bytes,
            active: self.running.len(),
            ready: self.entries.values().filter(|entry| entry.finished).count(),
            coalesced: self.coalesced,
            superseded: self.superseded,
            retired_unused: self.retired_unused,
            pressure: self.pressure,
            expired: self.expired,
            failures: self.failures,
            requests: self.requests,
            observed: self.observed,
            reused: self.reused,
            evicted_before_use: self.evicted_before_use,
            pending_requests: self.pending_requests,
        }
    }
}

struct Progress {
    submitted: u64,
    completed: u64,
    queued: usize,
    input_bytes: usize,
    active: usize,
    ready: usize,
    coalesced: u64,
    superseded: u64,
    retired_unused: u64,
    pressure: u64,
    expired: u64,
    failures: u64,
    requests: u64,
    observed: u64,
    reused: u64,
    evicted_before_use: u64,
    pending_requests: u64,
}

struct Pool {
    epoch: Instant,
    queue: Mutex<Queue>,
    wake: Condvar,
    enqueue_skipped: AtomicU64,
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
            enqueue_skipped: AtomicU64::new(0),
            workers: AtomicU64::new(0),
        });
        let cpu_slots = std::thread::available_parallelism().map_or_else(
            |error| {
                eprintln!(
                    "native.source_analysis cpu_capacity_unknown={error}; one worker fallback"
                );
                1
            },
            usize::from,
        );
        let mut workers = 0;
        for index in 0..cpu_slots.min(BACKLOG) {
            let owner = Arc::clone(&pool);
            match std::thread::Builder::new()
                .name(format!("source-analysis-{index}"))
                .spawn(move || owner.run())
            {
                Ok(_) => workers += 1,
                Err(error) => eprintln!(
                    "native.source_analysis worker_start_failed={error}; ordinary demand analysis retained"
                ),
            }
        }
        pool.workers.store(workers, Ordering::Release);
        pool
    }

    fn now(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64 + 1
    }

    fn report(&self, p: &Progress) {
        eprintln!(
            "native.source_analysis_progress submitted={} completed={} queued={} input_bytes={} active={} ready_receipts={} coalesced={} superseded={} retired_unused_receipts={} pressure={} expired={} failures={} requests={} observed={} shared_analysis={} evicted_before_use={} pending_requests={} enqueue_skipped={} workers={}; speculative recorded-bind jobs only, after exact packet demand",
            p.submitted,
            p.completed,
            p.queued,
            p.input_bytes,
            p.active,
            p.ready,
            p.coalesced,
            p.superseded,
            p.retired_unused,
            p.pressure,
            p.expired,
            p.failures,
            p.requests,
            p.observed,
            p.reused,
            p.evicted_before_use,
            p.pending_requests,
            self.enqueue_skipped.load(Ordering::Relaxed),
            self.workers.load(Ordering::Acquire),
        );
    }

    fn run(&self) {
        loop {
            let job = {
                let mut queue = self.queue.lock().expect("source analysis queue poisoned");
                loop {
                    if let Some(flight) = queue.flights.next() {
                        break Work::Flight(flight, false);
                    }
                    if let Some(demand) = &queue.demand {
                        if demand.admit_helper() {
                            break Work::Demand(demand.clone());
                        }
                    } else {
                        if let Some(source) = queue.known.next() {
                            break Work::Flight(queue.flights.open(&source), true);
                        }
                        if let Some(job) = queue.jobs.pop_back() {
                            queue.bytes -= job.bytes;
                            queue.running.push(job.identity);
                            break Work::Speculation(job);
                        }
                    }
                    queue = self
                        .wake
                        .wait(queue)
                        .expect("source analysis queue poisoned");
                }
            };
            let job = match job {
                Work::Speculation(job) => job,
                Work::Demand(demand) => {
                    demand.help();
                    continue;
                }
                Work::Flight(flight, known) => {
                    flight.run(self, known);
                    continue;
                }
            };
            job.timing.started.store(self.now(), Ordering::Release);
            let source = job.source.upgrade();
            let pressure = platform::memory::memory_pressure();
            let headroom = platform::memory::CompilationPermit::driver_headroom(0);
            let admitted = pressure.is_some_and(|p| p.available_bytes >= headroom);
            let expired = source.is_none();
            let result = source.filter(|_| admitted).map(|source| {
                // Do not permanently pin speculative IR in a real Program.
                // DecodedSource::new shares the SAME cache as demand decoded().
                ampere_spirv::DecodedSource::new(
                    Arc::clone(&source.control),
                    Arc::clone(&source.code),
                )
                .map(|decoded| decoded.analysis())
            });
            let ready = result.as_ref().map_or(0, |_| self.now());
            job.timing.ready.store(ready, Ordering::Release);
            let progress = {
                let mut queue = self.queue.lock().expect("source analysis queue poisoned");
                let position = queue
                    .running
                    .iter()
                    .position(|id| *id == job.identity)
                    .unwrap();
                queue.running.swap_remove(position);
                queue.completed += 1;
                queue.expired += u64::from(expired);
                queue.pressure += u64::from(!expired && !admitted);
                queue.failures += u64::from(result.as_ref().is_some_and(|r| r.is_err()));
                if result.is_none() {
                    queue.forget_job(&job);
                } else if let Some(entry) = queue
                    .entries
                    .get_mut(&job.identity)
                    .filter(|entry| Arc::ptr_eq(&entry.timing, &job.timing))
                {
                    entry.finished = true;
                    entry.failed = result.as_ref().is_some_and(|r| r.is_err());
                    entry.analysis = result
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .map(Arc::downgrade);
                }
                queue.retire_ready();
                queue.progress()
            };
            if job.timing.sequence <= DETAIL || job.timing.sequence.is_power_of_two() {
                eprintln!(
                    "native.source_analysis sequence={} source={:02x?} queued_us={} started_us={} ready_us={} result={:?} pressure_admitted={} available_bytes={:?} required_headroom={}; cached preparation only, readiness may expire before demand",
                    job.timing.sequence,
                    job.identity,
                    job.timing.queued,
                    job.timing.started.load(Ordering::Acquire),
                    ready,
                    result.as_ref().map(|r| r.as_ref().map(|_| ())),
                    admitted,
                    pressure.map(|p| p.available_bytes),
                    headroom,
                );
            }
            if progress.completed.is_power_of_two()
                || (!expired && !admitted && progress.pressure.is_power_of_two())
            {
                self.report(&progress);
            }
        }
    }
}

enum Work {
    Flight(Arc<flight::Flight>, bool),
    Demand(Arc<Demand>),
    Speculation(Job),
}

impl Source {
    /// A result is already present on this exact Source. A miss here does not
    /// identify the owner or readiness of the shared Ampere decoding entry.
    pub fn analysis_result_ready(&self) -> bool {
        self.decoded.get().is_some()
    }

    /// Enqueue after a recorded bind; no analysis, I/O or waiting under frontend ownership.
    pub fn queue_analysis(self: &Arc<Self>) {
        if self.analysis_result_ready() {
            return;
        }
        let pool = pool();
        if pool.workers.load(Ordering::Acquire) == 0 {
            return;
        }
        let identity = self.identity();
        let bytes = self.control.len().saturating_add(self.code.len());
        let Ok(mut queue) = pool.queue.try_lock() else {
            pool.enqueue_skipped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if self.analysis_result_ready() || queue.known.contains(self) {
            return;
        }
        queue
            .entries
            .retain(|_, entry| entry.source.strong_count() != 0);
        if queue.entries.get(&identity).is_some_and(|entry| {
            !entry.finished
                || entry.failed
                || entry
                    .analysis
                    .as_ref()
                    .is_some_and(|a| a.strong_count() != 0)
        }) {
            queue.coalesced += 1;
            return;
        }
        if bytes > INPUT_BYTES {
            pool.enqueue_skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // A full backlog admits fresh recorded binds by superseding only an
        // unstarted old job. Running work and actual guest operations survive.
        while queue.jobs.len() >= BACKLOG || bytes > INPUT_BYTES - queue.bytes {
            let old = queue.jobs.pop_front().unwrap();
            queue.bytes -= old.bytes;
            queue.forget_job(&old);
            queue.superseded += 1;
        }
        queue.submitted += 1;
        let timing = Arc::new(Timing {
            sequence: queue.submitted,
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
                finished: false,
                failed: false,
                analysis: None,
            },
        );
        queue.jobs.push_back(Job {
            identity,
            source,
            bytes,
            timing,
        });
        queue.bytes += bytes;
        drop(queue);
        pool.wake.notify_one();
    }

    /// New actual live-product request, not a warm per-draw path. Comparing the
    /// analysis Arc proves reuse even though the ordinary cache can evict IR.
    pub fn observe_analysis_use(&self) {
        let Some(pool) = POOL.get() else { return };
        let identity = self.identity();
        let (entry, progress) = {
            let mut queue = pool.queue.lock().expect("source analysis queue poisoned");
            queue.requests += 1;
            let entry = if queue
                .entries
                .get(&identity)
                .is_some_and(|e| std::ptr::eq(e.source.as_ptr(), self))
            {
                queue.entries.remove(&identity)
            } else {
                None
            };
            let reused = entry
                .as_ref()
                .and_then(|entry| entry.analysis.as_ref())
                .and_then(Weak::upgrade)
                .is_some_and(|witness| {
                    self.decoded
                        .get()
                        .and_then(|r| r.as_ref().ok())
                        .is_some_and(|decoded| Arc::ptr_eq(&witness, &decoded.analysis()))
                });
            queue.observed += u64::from(entry.is_some());
            queue.reused += u64::from(reused);
            queue.evicted_before_use += u64::from(
                entry
                    .as_ref()
                    .is_some_and(|entry| entry.finished && !entry.failed && !reused),
            );
            queue.pending_requests +=
                u64::from(entry.as_ref().is_some_and(|entry| !entry.finished));
            ((entry, reused), queue.progress())
        };
        if let (Some(entry), reused) = entry {
            let timing = entry.timing;
            if progress.observed <= DETAIL || progress.observed.is_power_of_two() {
                eprintln!(
                    "native.source_analysis_live_request sequence={} source={:02x?} observed_us={} queued_us={} started_us={} worker_ready_us={} shared_analysis={}; post-analysis/typed-plan observation, not exact first-use/join timestamp",
                    timing.sequence,
                    identity,
                    pool.now(),
                    timing.queued,
                    timing.started.load(Ordering::Acquire),
                    timing.ready.load(Ordering::Acquire),
                    reused,
                );
            }
        }
        if progress.requests.is_power_of_two() {
            pool.report(&progress);
        }
    }
}
