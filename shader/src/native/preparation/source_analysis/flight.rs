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
}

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
        let flight = Arc::new(Flight {
            source: source.clone(),
            state: Default::default(),
        });
        self.active.insert(id, flight.clone());
        if head {
            self.heads.push_back(flight.clone());
        } else {
            self.jobs.push_back(flight.clone());
        }
        Some(flight)
    }

    pub(super) fn next(&mut self) -> Option<Arc<Flight>> {
        self.heads.pop_front().or_else(|| self.jobs.pop_front())
    }

    pub(super) fn finish(&mut self, flight: &Arc<Flight>) {
        self.active.remove(&key(&flight.source));
    }
}

impl Flight {
    pub(super) fn run(&self) {
        const EVENT: &str = "nvn_source_analysis_flight";
        let trace = platform::frame_trace::event_enabled(EVENT).then(platform::frame_trace::now_ns);
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = self.source.analysis();
        }))
        .is_err()
        {
            // Like a shader-error result, an internal failure is observed
            // only if the original operation actually consumes this source.
            let _ = self.source.analysis_panicked.set(());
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
                    "begin_ns={begin_ns} end_ns={} source={:02x?}",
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

impl Source {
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
        if !self.analysis_result_ready() && queue.flights.request(self, false).is_some() {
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
            if self.analysis_result_ready() {
                return;
            }
            queue.flights.request(self, true).unwrap()
        };
        pool.wake.notify_one();
        std::future::poll_fn(|cx| flight.poll(cx)).await;
    }
}
