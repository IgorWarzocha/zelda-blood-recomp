//! One compiler flight per canonical executable, independent of live layouts.
use super::*;
use std::{
    sync::{
        Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    thread::JoinHandle,
};

mod queue;
pub(super) use queue::{Demand, Predictions};
use queue::{Inbox, Job};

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
pub(super) struct Flights(Mutex<FlightIndex>);

#[derive(Default)]
struct FlightIndex {
    entries: HashMap<Key, Weak<Flight>>,
    insertions: usize,
}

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
        if let Some(flight) = flights.entries.get(&key).and_then(Weak::upgrade) {
            return (flight, None);
        }
        // Only live demand or an admitted worker holds a strong flight. This
        // index cannot retain compiler products or cancelled request inputs.
        // Amortise reclamation across new producers. A large active frontier
        // must not rescan every live flight on every subsequent nomination.
        flights.insertions += 1;
        if flights.insertions == 128 {
            flights
                .entries
                .retain(|_, flight| flight.strong_count() != 0);
            flights.insertions = 0;
        }
        let flight = Arc::new(Flight {
            predicted,
            ..Flight::default()
        });
        flights.entries.insert(key, Arc::downgrade(&flight));
        (flight.clone(), Some(Producer(Some(flight))))
    }
}

#[derive(Default)]
pub(super) struct Flight {
    result: OnceLock<Result>,
    waiters: Mutex<Waiters>,
    changed: Condvar,
    required: AtomicBool,
    predicted: bool,
}

#[derive(Default)]
struct Waiters {
    heads: Vec<Waker>,
    captures: Vec<Waker>,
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
        if !waiters.heads.iter().any(|old| old.will_wake(cx.waker())) {
            waiters.heads.push(cx.waker().clone());
        }
        Poll::Pending
    }

    /// A captured cohort registers once on its current unresolved stage.
    /// Return true if publication has already occurred.
    pub fn subscribe_capture(&self, waker: &Waker) -> bool {
        let mut waiters = self.waiters.lock().unwrap();
        if self.get().is_some() {
            return true;
        }
        waiters.captures.push(waker.clone());
        false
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
        for waiter in wake.heads.into_iter().chain(wake.captures) {
            waiter.wake();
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

struct Lane(Arc<Inbox>);

impl Drop for Lane {
    fn drop(&mut self) {
        // A panicked lane must not leave accepted producers in a queue
        // whose consumer disappeared. Normal cancellation is idempotent.
        self.0.cancel();
    }
}

/// Live work and bounded exact previews share one compiler cohort. Closing this
/// owner withdraws queued jobs instead of draining them.
pub(super) struct Workers {
    inbox: Arc<Inbox>,
    lanes: Vec<JoinHandle<()>>,
}

impl Workers {
    pub fn start(
        compiler: &n::Compiler,
        cancelled: Arc<n::OptimizerCancellation>,
    ) -> std::result::Result<Self, BootFault> {
        let inbox = Arc::new(Inbox {
            queue: Mutex::default(),
            ready: Condvar::new(),
            cancelled,
        });
        let mut workers = Vec::new();
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        let lanes = cpus.min(BASE_LANES.max(cpus / 2)).min(MAX_LANES);
        for index in 0..lanes {
            let inbox = inbox.clone();
            let mut compiler = compiler.fork_worker();
            let worker = std::thread::Builder::new()
                .name(format!("native-stage-live-{index}"))
                .spawn(move || {
                    let _lane = Lane(inbox.clone());
                    let mut completed = 0;
                    while let Some((job, permit)) = inbox.next(index >= BASE_LANES, index != 0) {
                        let Job {
                            request,
                            producer,
                            prediction,
                        } = job;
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
                        if let Some(origin) = prediction
                            && result.is_ok()
                        {
                            eprintln!(
                                "native.shader_lead ready origin={origin} key={} cache=built",
                                startup::hex(request.identity()),
                            );
                        }
                        producer.publish(result);
                        drop(permit);
                        inbox.capacity_changed();
                        completed += 1;
                    }
                    if completed != 0 {
                        eprintln!("native.stage_lane index={index} completed={completed}");
                    }
                });
            match worker {
                Ok(worker) => workers.push(worker),
                // An optional lead failing before ownership exists must not
                // cancel the shared required-work owner. A partial cohort can
                // still make progress without rejecting admitted requests.
                Err(error) if workers.is_empty() => return Err(fault(error)),
                Err(error) => {
                    eprintln!("native.stage_lanes reduced: {error}");
                    break;
                }
            }
        }
        let lanes = workers.len();
        eprintln!(
            "native.stage_lanes lanes={lanes} base={} cpu_budget={cpus}",
            lanes.min(BASE_LANES)
        );
        Ok(Self {
            inbox,
            lanes: workers,
        })
    }

    pub fn demand(&self) -> Demand {
        Demand::new(&self.inbox)
    }

    pub fn cancel(&self) {
        self.inbox.cancel();
    }

    pub fn predictions(&self) -> Option<Predictions> {
        (self.lanes.len() > 1).then(|| Predictions::new(&self.inbox))
    }

    pub fn submit(&self, request: Arc<n::ExecutableRequest>, producer: Producer) {
        self.inbox.submit(request, producer);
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
