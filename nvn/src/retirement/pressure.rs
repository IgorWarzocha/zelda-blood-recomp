//! One bounded must-reclaim tape cohort. Ordinary source reclamation cannot
//! queue in front of it. Progress means destructors ran, not memory credit.
use crate::Error;
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
};

// The remainder is reserved for charged, detached tape destruction on the
// ordinary retirement worker. In-use executable loans are counted separately.
pub(crate) const TAPE_BYTES: u64 = (1024 << 20) - super::RETURN_TAPE_DEBT;
// Positive opaque driver charge for each retained primary, before its measured
// private storage and shared fixed resources. Also bounds cohort length.
pub(crate) const TAPE_PRIMARY_BYTES: u64 = 16 << 10;
const STEP_OWNERS: usize = 64;

pub(crate) struct Worker {
    pub(crate) queue: Arc<Pressure>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub(crate) struct Pressure {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    job: Option<Box<dyn FnOnce(&Pressure) + Send>>,
    active: Option<Arc<Charge>>,
    progress: u64,
    closed: bool,
    failed: bool,
}

pub(crate) struct Charge {
    through: u64,
    done: AtomicBool,
}

pub(crate) struct Ticket {
    seen: u64,
    through: u64,
}

impl Charge {
    pub(crate) fn live(&self) -> bool {
        !self.done.load(Ordering::Acquire)
    }
}

impl Worker {
    pub(crate) fn start() -> Result<Self, Error> {
        let queue = Arc::<Pressure>::default();
        let worker = {
            let queue = queue.clone();
            thread::Builder::new()
                .name("nvn-tape-reclaim".into())
                .spawn(move || queue.run())
                .map_err(|e| Error::Resource(e.to_string()))?
        };
        Ok(Self {
            queue,
            worker: Some(worker),
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.queue.state.lock().unwrap().closed = true;
        self.queue.changed.notify_all();
        if self.worker.take().is_some_and(|w| w.join().is_err()) {
            eprintln!("nvn: tape-capacity retirement worker join failed");
        }
    }
}

impl Pressure {
    pub(crate) fn ticket(&self) -> Result<Option<Ticket>, Error> {
        let state = self.state.lock().unwrap();
        if state.failed {
            return Err(Error::Invalid("tape-capacity retirement worker failed"));
        }
        Ok(state.active.as_ref().map(|job| Ticket {
            seen: state.progress,
            through: job.through,
        }))
    }

    /// A retry waits only for the cohort observed at allocation failure, not
    /// for later retirements, frame work or a measured heap percentage.
    pub(crate) fn wait_step(&self, ticket: &mut Ticket) -> Result<bool, Error> {
        if ticket.seen == ticket.through {
            return Ok(false);
        }
        let state = self.state.lock().unwrap();
        let state = self
            .changed
            .wait_while(state, |state| {
                !state.failed && state.progress <= ticket.seen
            })
            .unwrap();
        if state.failed {
            return Err(Error::Invalid("tape-capacity retirement worker failed"));
        }
        ticket.seen = state.progress.min(ticket.through);
        Ok(true)
    }

    /// Caller serializes admission with the original tape cache. On refusal
    /// it gets its owners back and must release them outside the cache lock.
    pub(crate) fn enqueue<T: Send + 'static>(
        &self,
        owners: Vec<T>,
        bytes: u64,
    ) -> Result<Arc<Charge>, (Error, Vec<T>)> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.failed || state.active.is_some() {
            return Err((Error::Invalid("tape-capacity retirement admission"), owners));
        }
        let count = owners.len();
        assert!(count != 0 && count as u64 <= bytes / TAPE_PRIMARY_BYTES && bytes <= TAPE_BYTES);
        let charge = Arc::new(Charge {
            through: state.progress + count.div_ceil(STEP_OWNERS) as u64,
            done: false.into(),
        });
        state.active = Some(charge.clone());
        state.job = Some(Box::new(move |queue| {
            use platform::frame_trace as trace;
            let mut retired = 0;
            let mut owners = owners.into_iter();
            let begin = trace::now_ns();
            while retired < count {
                let n = owners.len().min(STEP_OWNERS);
                for owner in owners.by_ref().take(n) {
                    drop(owner);
                }
                retired += n;
                let mut state = queue.state.lock().unwrap();
                state.progress += 1;
                if retired == count {
                    let done = state.active.take().unwrap();
                    done.done.store(true, Ordering::Release);
                }
                drop(state);
                queue.changed.notify_all();
            }
            trace::event(
                "nvn_retirement",
                format_args!(
                    "kind=tape-capacity route=must-reclaim programs={count} estimated_bytes={bytes} begin_ns={begin} end_ns={}",
                    trace::now_ns(),
                ),
            );
        }));
        drop(state);
        self.changed.notify_all();
        Ok(charge)
    }

    fn run(&self) {
        loop {
            let job = {
                let state = self.state.lock().unwrap();
                let mut state = self
                    .changed
                    .wait_while(state, |s| !s.closed && s.job.is_none())
                    .unwrap();
                state.job.take()
            };
            let Some(job) = job else { return };
            if catch_unwind(AssertUnwindSafe(|| job(self))).is_err() {
                self.state.lock().unwrap().failed = true;
                self.changed.notify_all();
                eprintln!("nvn: tape-capacity retirement panicked");
                return;
            }
        }
    }
}
