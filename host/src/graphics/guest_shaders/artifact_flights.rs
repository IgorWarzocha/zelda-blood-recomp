//! One compiler flight per canonical executable, independent of live layouts.
use super::*;
use platform::memory::CompilationPermit;
use std::{
    sync::{
        Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    thread::JoinHandle,
};

type Key = [u8; 32];
const BASE_LANES: usize = 2;
const MAX_LANES: usize = 6;

#[derive(Clone)]
pub(super) struct Compiled {
    pub artifact: Arc<n::Artifact>,
    pub receipt: n::ArtifactUse,
    pub rate: nvn::graphics::rate_palette::Selector,
}

impl Compiled {
    pub fn new(receipt: n::ArtifactUse, artifact: Arc<n::Artifact>) -> Self {
        let rate = super::rate_selector(&artifact);
        Self {
            artifact,
            receipt,
            rate,
        }
    }
}
type Result = std::result::Result<Compiled, BootFault>;

#[derive(Default)]
pub(super) struct Flights(Mutex<HashMap<Key, Weak<Flight>>>);

impl Flights {
    pub fn claim(&self, request: &n::ExecutableRequest) -> (Arc<Flight>, Option<Producer>) {
        self.claim_owned(request, false)
    }

    pub fn claim_prediction(
        &self,
        request: &n::ExecutableRequest,
    ) -> (Arc<Flight>, Option<Producer>) {
        self.claim_owned(request, true)
    }

    fn claim_owned(
        &self,
        request: &n::ExecutableRequest,
        predicted: bool,
    ) -> (Arc<Flight>, Option<Producer>) {
        let mut flights = self.0.lock().unwrap();
        let key = request.identity();
        if let Some(flight) = flights.get(&key).and_then(Weak::upgrade) {
            return (flight, None);
        }
        // Only live demand or an admitted worker holds a strong flight. This
        // index cannot retain compiler products or cancelled request inputs.
        if flights.len() >= 128 {
            flights.retain(|_, flight| flight.strong_count() != 0);
        }
        let flight = Arc::new(Flight {
            predicted,
            ..Flight::default()
        });
        flights.insert(key, Arc::downgrade(&flight));
        (flight.clone(), Some(Producer(Some(flight))))
    }
}

#[derive(Default)]
pub(super) struct Flight {
    result: OnceLock<Result>,
    waiters: Mutex<Vec<Waker>>,
    changed: Condvar,
    required: AtomicBool,
    predicted: bool,
}

impl Flight {
    pub fn predicted(&self) -> bool {
        self.predicted
    }

    pub fn require(&self, demand: &Demand, key: Key) {
        if self.get().is_none() && !self.required.swap(true, Ordering::Relaxed) {
            demand.promote(key);
        }
    }

    pub fn get(&self) -> Option<&Result> {
        self.result.get()
    }

    pub fn poll(&self, cx: &mut Context<'_>) -> Poll<()> {
        if self.get().is_some() {
            return Poll::Ready(());
        }
        let mut waiters = self.waiters.lock().unwrap();
        if self.get().is_some() {
            return Poll::Ready(());
        }
        if !waiters.iter().any(|old| old.will_wake(cx.waker())) {
            waiters.push(cx.waker().clone());
        }
        Poll::Pending
    }

    pub fn wait(&self) -> Result {
        if let Some(result) = self.get() {
            return result.clone();
        }
        let mut waiters = self.waiters.lock().unwrap();
        loop {
            if let Some(result) = self.get() {
                return result.clone();
            }
            waiters = self.changed.wait(waiters).unwrap();
        }
    }

    fn publish(&self, result: Result) {
        let mut waiters = self.waiters.lock().unwrap();
        assert!(self.result.set(result).is_ok(), "one compiler producer");
        let wake = std::mem::take(&mut *waiters);
        drop(waiters);
        self.changed.notify_all();
        for waiter in wake {
            waiter.wake();
        }
    }
}

#[derive(Clone)]
pub(super) struct Demand(Weak<Inbox>);

impl Demand {
    pub fn promote(&self, key: Key) {
        let Some(inbox) = self.0.upgrade() else {
            return;
        };
        let mut queue = inbox.queue.lock().unwrap();
        if let Some(at) = queue
            .jobs
            .iter()
            .position(|(request, _)| request.identity() == key)
        {
            let job = queue.jobs.remove(at).unwrap();
            queue.required.push_back(job);
            inbox.ready.notify_one();
        }
    }
}

pub(super) struct Producer(Option<Arc<Flight>>);
impl Producer {
    pub fn publish(mut self, result: Result) {
        self.0.take().unwrap().publish(result);
    }
}
impl Drop for Producer {
    fn drop(&mut self) {
        if let Some(flight) = self.0.take() {
            flight.publish(Err(fault("native shader compilation cancelled")));
        }
    }
}

type Job = (Arc<n::ExecutableRequest>, Producer);

#[derive(Default)]
struct Queue {
    required: std::collections::VecDeque<Job>,
    jobs: std::collections::VecDeque<Job>,
    closed: bool,
}

struct Inbox {
    queue: Mutex<Queue>,
    ready: Condvar,
    cancelled: Arc<n::OptimizerCancellation>,
}

impl Inbox {
    fn next(&self, extra: bool) -> Option<(Job, Option<CompilationPermit>)> {
        static NOT_CANCELLED: AtomicBool = AtomicBool::new(false);
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if queue.closed || self.cancelled.stopped() {
                return None;
            }
            let front = queue.front();
            if let Some((request, _)) = front.front() {
                if !extra {
                    return front.pop_front().map(|job| (job, None));
                }
                // Allow surplus lanes only under the shared CPU/driver memory
                // envelope. The ordinary lanes keep progress under pressure.
                // Do not take a required job until its surplus credit exists.
                let estimate = CompilationPermit::cold_initial_estimate(n::cold_source_bytes(
                    request.source(),
                ));
                let key = request.identity();
                drop(queue);
                let permit = CompilationPermit::try_acquire_isolated(estimate, &NOT_CANCELLED)
                    .ok()
                    .filter(|permit| permit.bytes() >= estimate);
                queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                if queue.closed || self.cancelled.stopped() {
                    drop(queue);
                    return None;
                }
                if queue
                    .front()
                    .front()
                    .is_none_or(|(request, _)| request.identity() != key)
                {
                    drop(queue);
                    drop(permit);
                    queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                if let Some(permit) = permit {
                    return queue.front().pop_front().map(|job| (job, Some(permit)));
                }
                queue = self
                    .ready
                    .wait_timeout(queue, std::time::Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            } else {
                queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    fn cancel(&self) {
        let queued = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.closed {
                return;
            }
            queue.closed = true;
            (
                std::mem::take(&mut queue.required),
                std::mem::take(&mut queue.jobs),
            )
        };
        self.ready.notify_all();
        self.cancelled.stop();
        eprintln!(
            "native.artifact_cancel queued={}; active producers retain cleanup",
            queued.0.len() + queued.1.len()
        );
        // Producer destruction publishes the original flight's terminal result.
        // Wakers may reenter scheduling, so no queue lock spans this release.
        drop(queued);
    }
}

impl Queue {
    fn front(&mut self) -> &mut std::collections::VecDeque<Job> {
        if self.required.is_empty() {
            &mut self.jobs
        } else {
            &mut self.required
        }
    }
}

struct Lane(Arc<Inbox>);

impl Drop for Lane {
    fn drop(&mut self) {
        // A panicked lane must not leave accepted producers in a queue
        // whose consumer disappeared. Normal cancellation is idempotent.
        self.0.cancel();
    }
}

/// Live work is admitted by bounded ordered consumers, never by speculative
/// inventory. Closing this owner withdraws queued jobs instead of draining them.
pub(super) struct Workers {
    inbox: Arc<Inbox>,
    lanes: Vec<JoinHandle<()>>,
}

impl Workers {
    pub fn start(
        compiler: &n::Compiler,
        cancelled: Arc<n::OptimizerCancellation>,
    ) -> std::result::Result<Self, BootFault> {
        let mut workers = Self {
            inbox: Arc::new(Inbox {
                queue: Mutex::default(),
                ready: Condvar::new(),
                cancelled,
            }),
            lanes: Vec::new(),
        };
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        let lanes = cpus.min(BASE_LANES.max(cpus / 2)).min(MAX_LANES);
        for index in 0..lanes {
            let inbox = workers.inbox.clone();
            let mut compiler = compiler.fork_worker();
            workers.lanes.push(
                std::thread::Builder::new()
                    .name(format!("native-stage-live-{index}"))
                    .spawn(move || {
                        let _lane = Lane(inbox.clone());
                        let mut completed = 0;
                        while let Some(((request, producer), permit)) =
                            inbox.next(index >= BASE_LANES)
                        {
                            // A taken request may race the permanent stop. The
                            // compiler checks the same owner before cold work.
                            let result = compiler
                                .compile_executable_with_cancel(&request, &inbox.cancelled)
                                .map(|(receipt, artifact)| Compiled::new(receipt, artifact))
                                .map_err(|error| {
                                    fault(format!(
                                        "native Ampere source={:02x?}: {error}",
                                        request.source().identity()
                                    ))
                                });
                            producer.publish(result);
                            drop(permit);
                            completed += 1;
                        }
                        if completed != 0 {
                            eprintln!("native.stage_lane index={index} completed={completed}");
                        }
                    })
                    .map_err(fault)?,
            );
        }
        eprintln!(
            "native.stage_lanes lanes={lanes} base={} cpu_budget={cpus}",
            lanes.min(BASE_LANES)
        );
        Ok(workers)
    }

    pub fn demand(&self) -> Demand {
        Demand(Arc::downgrade(&self.inbox))
    }

    pub fn cancel(&self) {
        self.inbox.cancel();
    }

    pub fn submit(&self, request: Arc<n::ExecutableRequest>, producer: Producer) {
        let job = (request, producer);
        let mut queue = self.inbox.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.closed || self.inbox.cancelled.stopped() {
            drop(queue);
            drop(job);
            return;
        }
        queue.jobs.push_back(job);
        self.inbox.ready.notify_all();
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.cancel();
        for worker in self.lanes.drain(..) {
            if worker.join().is_err() {
                eprintln!("required native shader compilation lane panicked");
            }
        }
    }
}
