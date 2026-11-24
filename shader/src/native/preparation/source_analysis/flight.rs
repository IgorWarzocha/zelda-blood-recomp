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

    pub(super) fn next(&mut self, optional: bool) -> Option<(Arc<Flight>, bool)> {
        if let Some(head) = self.heads.pop_front() {
            return Some((head, false));
        }
        if !optional {
            return None;
        }
        self.jobs.pop_front().map(|flight| (flight, true))
    }
}

impl Flight {
    pub(super) fn run(&self, pool: &Pool, known: bool, optional: bool) {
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
            queue.optional_running -= usize::from(optional);
            queue.flight_completed += 1;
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
                    "phase=complete begin_ns={begin_ns} end_ns={} source={:02x?} startup={known} optional={optional} panicked={panicked}",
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
    fn schedule_analysis(self: &Arc<Self>, head: bool) -> Option<Arc<Flight>> {
        let pool = pool();
        if pool.workers.load(Ordering::Acquire) == 0 {
            return None;
        }
        let mut queue = pool.queue.lock().unwrap();
        if self.analysis_result_ready() || queue.flights.failed(self) {
            return None;
        }
        let flight = queue.flights.request(self, head)?;
        queue.known.promote(self);
        if head {
            // Only displace the exact unstarted weak nomination. A running
            // decode stays available through Ampere's original shared entry.
            if let Some(index) = queue
                .jobs
                .iter()
                .position(|job| job.source.as_ptr() == Arc::as_ptr(self))
            {
                let job = queue.jobs.remove(index).unwrap();
                queue.bytes -= job.bytes;
                queue.forget_job(&job);
                queue.promoted_binds += 1;
            }
        }
        drop(queue);
        pool.wake.notify_one();
        Some(flight)
    }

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
        self.schedule_analysis(false);
    }

    /// Start all actual launch inputs before sealing the earlier prefix.
    pub fn nominate_ordered_analysis(self: &Arc<Self>) {
        if !self.analysis_result_ready() {
            self.schedule_analysis(true);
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
        const EVENT: &str = "nvn_source_analysis_flight";
        let trace = platform::frame_trace::event_enabled(EVENT).then(platform::frame_trace::now_ns);
        let mut pending = None;
        if let Some(flight) = self.schedule_analysis(true) {
            std::future::poll_fn(|cx| {
                let result = flight.poll(cx);
                if result.is_pending() {
                    pending.get_or_insert_with(Instant::now);
                }
                result
            })
            .await;
        }
        self.observe_analysis_use(pending.map(|at| at.elapsed().as_micros() as u64));
        if let Some(begin_ns) = trace {
            platform::frame_trace::event(
                EVENT,
                format_args!(
                    "phase=ordered_join begin_ns={begin_ns} end_ns={} source={:02x?} ready={} suspended={}",
                    platform::frame_trace::now_ns(),
                    self.identity(),
                    self.analysis_result_ready(),
                    pending.is_some(),
                ),
            );
        }
    }
}
