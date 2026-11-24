//! One compiler flight per canonical executable, independent of live layouts.
use super::*;
use std::{
    sync::{Condvar, Mutex, OnceLock, Weak},
    task::{Context, Poll, Waker},
    thread::JoinHandle,
};

type Key = [u8; 32];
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
        let flight = Arc::new(Flight::default());
        flights.insert(key, Arc::downgrade(&flight));
        (flight.clone(), Some(Producer(Some(flight))))
    }
}

#[derive(Default)]
pub(super) struct Flight {
    result: OnceLock<Result>,
    waiters: Mutex<Vec<Waker>>,
    changed: Condvar,
}

impl Flight {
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
    jobs: std::collections::VecDeque<Job>,
    closed: bool,
}

struct Inbox {
    queue: Mutex<Queue>,
    ready: Condvar,
    cancelled: Arc<n::OptimizerCancellation>,
}

impl Inbox {
    fn next(&self) -> Option<Job> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if queue.closed || self.cancelled.stopped() {
                return None;
            }
            if let Some(job) = queue.jobs.pop_front() {
                return Some(job);
            }
            queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn cancel(&self) {
        let queued = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.closed {
                return;
            }
            queue.closed = true;
            std::mem::take(&mut queue.jobs)
        };
        self.ready.notify_all();
        self.cancelled.stop();
        eprintln!(
            "native.artifact_cancel queued={}; active producers retain cleanup",
            queued.len()
        );
        // Producer destruction publishes the original flight's terminal result.
        // Wakers may reenter scheduling, so no queue lock spans this release.
        drop(queued);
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
        for index in 0..2 {
            let inbox = workers.inbox.clone();
            let mut compiler = compiler.fork_worker();
            workers.lanes.push(
                std::thread::Builder::new()
                    .name(format!("native-stage-live-{index}"))
                    .spawn(move || {
                        let _lane = Lane(inbox.clone());
                        while let Some((request, producer)) = inbox.next() {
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
                        }
                    })
                    .map_err(fault)?,
            );
        }
        Ok(workers)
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
        self.inbox.ready.notify_one();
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

pub(super) fn compile(compiler: &mut n::Compiler, request: &n::ExecutableRequest) -> Result {
    compiler
        .compile_executable(request)
        .map(|(receipt, artifact)| Compiled::new(receipt, artifact))
        .map_err(|error| {
            fault(format!(
                "native Ampere source={:02x?}: {error}",
                request.source().identity()
            ))
        })
}
