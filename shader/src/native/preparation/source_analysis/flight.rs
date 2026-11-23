//! Live exact-source flights run ahead of speculative recorded binds. Publish
//! only the ordinary decoded result; faults belong to its actual consumer.
use super::*;
use std::task::{Context, Poll, Waker};

const LOOKAHEAD: usize = 64;

#[derive(Default)]
pub(super) struct Flights {
    jobs: VecDeque<Arc<Flight>>,
    heads: VecDeque<Arc<Flight>>,
    active: HashMap<usize, Arc<Flight>>,
    failed: HashMap<usize, Weak<Source>>,
}

#[derive(Debug)]
pub enum SourceAnalysisFailure {
    Shader(Error),
    WorkerPanicked,
}

impl std::fmt::Display for SourceAnalysisFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Shader(error) => std::fmt::Display::fmt(error, f),
            Self::WorkerPanicked => f.write_str("native source analysis worker panicked"),
        }
    }
}

impl std::error::Error for SourceAnalysisFailure {}

pub(super) struct Flight {
    source: Arc<Source>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    complete: bool,
    waiters: Vec<Waker>,
}

fn key(source: &Arc<Source>) -> usize {
    Arc::as_ptr(source) as usize
}

impl Flights {
    pub(super) fn active(&self, id: usize) -> bool {
        self.active.contains_key(&id)
    }

    pub(super) fn failed(&self, source: &Source) -> bool {
        self.failed
            .get(&std::ptr::from_ref(source).addr())
            .is_some_and(|owner| owner.strong_count() != 0)
    }

    fn remember_failure(&mut self, source: &Arc<Source>) {
        self.failed.retain(|_, owner| owner.strong_count() != 0);
        self.failed.insert(key(source), Arc::downgrade(source));
    }

    fn request(&mut self, source: &Arc<Source>, head: bool) -> Option<Arc<Flight>> {
        let id = key(source);
        if let Some(flight) = self.active.get(&id) {
            if head && let Some(index) = self.jobs.iter().position(|job| Arc::ptr_eq(job, flight)) {
                self.heads.push_back(self.jobs.remove(index).unwrap());
            }
            return Some(flight.clone());
        }
        if !head && self.active.len() >= LOOKAHEAD {
            return None;
        }
        let flight = self.open(source);
        if head {
            self.heads.push_back(flight.clone());
        } else {
            self.jobs.push_back(flight.clone());
        }
        Some(flight)
    }

    pub(super) fn open(&mut self, source: &Arc<Source>) -> Arc<Flight> {
        let flight = Arc::new(Flight {
            source: source.clone(),
            state: Default::default(),
        });
        let previous = self.active.insert(key(source), flight.clone());
        debug_assert!(previous.is_none(), "only one exact Source flight can run");
        flight
    }

    pub(super) fn next(&mut self) -> Option<Arc<Flight>> {
        self.heads.pop_front().or_else(|| self.jobs.pop_front())
    }
}

impl Flight {
    pub(super) fn run(&self, pool: &Pool, known: bool) {
        const EVENT: &str = "nvn_source_analysis_flight";
        let trace = platform::frame_trace::event_enabled(EVENT).then(platform::frame_trace::now_ns);
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = self.source.analysis();
        }))
        .is_err();
        {
            let mut queue = pool.queue.lock().unwrap();
            if panicked {
                // Like a shader-error result, an internal failure is observed
                // only if the original operation actually consumes this source.
                queue.flights.remember_failure(&self.source);
            }
            queue.known.finish(&self.source, known);
            queue.flights.active.remove(&key(&self.source));
        }
        let waiters = {
            let mut state = self.state.lock().unwrap();
            state.complete = true;
            std::mem::take(&mut state.waiters)
        };
        for waiter in waiters {
            waiter.wake();
        }
        if let Some(begin_ns) = trace {
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "begin_ns={begin_ns} end_ns={} source={:02x?} startup={known}",
                    platform::frame_trace::now_ns(),
                    self.source.identity(),
                ),
            );
        }
    }

    fn poll(&self, cx: &Context<'_>) -> Poll<()> {
        let mut state = self.state.lock().unwrap();
        if state.complete {
            return Poll::Ready(());
        }
        if !state.waiters.iter().any(|w| w.will_wake(cx.waker())) {
            state.waiters.push(cx.waker().clone());
        }
        Poll::Pending
    }
}

pub(in crate::native::preparation) fn inherit_failure(source: &Source, pair: &Arc<Source>) {
    let Some(pool) = POOL.get().filter(|_| !source.analysis_result_ready()) else {
        return;
    };
    let mut queue = pool.queue.lock().unwrap();
    if queue.flights.failed(source) {
        queue.flights.remember_failure(pair);
    }
}

impl Source {
    /// Consume the original result at the actual ordered stage. An analysis
    /// worker failure cannot turn an unseen or skipped operation into a fault.
    pub fn prepared_analysis(&self) -> Result<Arc<Analysis>, SourceAnalysisFailure> {
        if !self.analysis_result_ready()
            && POOL
                .get()
                .is_some_and(|pool| pool.queue.lock().unwrap().flights.failed(self))
        {
            return Err(SourceAnalysisFailure::WorkerPanicked);
        }
        self.analysis().map_err(SourceAnalysisFailure::Shader)
    }

    /// Predict only immutable source analysis, never an invocation operand.
    pub fn nominate_analysis(self: &Arc<Self>) {
        if self.analysis_result_ready() {
            return;
        }
        let pool = pool();
        if pool.workers.load(Ordering::Acquire) == 0 {
            return;
        }
        let mut queue = pool.queue.lock().unwrap();
        if !self.analysis_result_ready()
            && !queue.flights.failed(self)
            && queue.flights.request(self, false).is_some()
        {
            queue.known.promote(self);
            drop(queue);
            pool.wake.notify_one();
        }
    }

    /// Join or promote the original immutable decode on a worker. Read its
    /// success or shader error at the consumer's existing ordered boundary.
    pub async fn wait_analysis(self: &Arc<Self>) {
        if self.analysis_result_ready() {
            return;
        }
        let pool = pool();
        if pool.workers.load(Ordering::Acquire) == 0 {
            let _ = self.analysis();
            return;
        }
        let flight = {
            let mut queue = pool.queue.lock().unwrap();
            if self.analysis_result_ready() || queue.flights.failed(self) {
                return;
            }
            let flight = queue.flights.request(self, true).unwrap();
            queue.known.promote(self);
            flight
        };
        pool.wake.notify_one();
        std::future::poll_fn(|cx| flight.poll(cx)).await;
    }
}
