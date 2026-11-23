//! Host reclamation follows issue/physical retirement; it does not gate it.
use crate::Error;
pub(crate) mod pressure;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

// Count both queued and actively destructing program owners. A full backlog
// falls back to immediate reclamation rather than retaining new cohorts.
const OWNER_LIMIT: usize = 8192;
const COHORT_LIMIT: usize = 32;

pub(crate) struct Retirement {
    pub(crate) tape_capacity: pressure::Worker,
    send: Option<SyncSender<Cohort>>,
    worker: Option<JoinHandle<()>>,
    outstanding: Arc<AtomicUsize>,
    pressure: Mutex<Option<(Instant, bool)>>,
}

struct Charge {
    outstanding: Arc<AtomicUsize>,
    count: usize,
}

impl Drop for Charge {
    fn drop(&mut self) {
        self.outstanding.fetch_sub(self.count, Ordering::Release);
    }
}

struct Cohort {
    owners: Box<dyn Send>,
    kind: &'static str,
    charge: Charge,
}

impl Retirement {
    pub(crate) fn start() -> Result<Self, Error> {
        let (send, recv) = mpsc::sync_channel::<Cohort>(COHORT_LIMIT);
        let worker = thread::Builder::new()
            .name("nvn-reclaim".into())
            .spawn(move || {
                while let Ok(cohort) = recv.recv() {
                    cohort.release("worker");
                }
            })
            .map_err(|e| Error::Resource(e.to_string()))?;
        Ok(Self {
            tape_capacity: pressure::Worker::start()?,
            send: Some(send),
            worker: Some(worker),
            outstanding: Arc::default(),
            pressure: Mutex::default(),
        })
    }

    pub(crate) fn release(
        &self,
        kind: &'static str,
        count: usize,
        owners: impl Send + 'static,
        budget: impl FnOnce() -> Option<[u64; 2]>,
    ) {
        let count = count.max(1);
        if count.saturating_add(self.outstanding.load(Ordering::Acquire)) >= 64 {
            let pressured = {
                let mut state = self.pressure.lock().unwrap();
                if let Some((at, pressured)) = *state
                    && at.elapsed() < Duration::from_millis(25)
                {
                    pressured
                } else {
                    let pressured = budget().is_some_and(|[used, capacity]| {
                        capacity.saturating_sub(used) <= capacity / 5
                    });
                    *state = Some((Instant::now(), pressured));
                    pressured
                }
            };
            if pressured {
                release(kind, count, owners, "memory-pressure");
                return;
            }
        }
        if self
            .outstanding
            .try_update(Ordering::AcqRel, Ordering::Acquire, |prior| {
                prior.checked_add(count).filter(|&sum| sum <= OWNER_LIMIT)
            })
            .is_err()
        {
            release(kind, count, owners, "backlog");
            return;
        }
        let item = Cohort {
            owners: Box::new(owners),
            kind,
            charge: Charge {
                count,
                outstanding: self.outstanding.clone(),
            },
        };
        match self.send.as_ref().unwrap().try_send(item) {
            Ok(()) => {}
            Err(TrySendError::Full(item)) => item.release("backlog"),
            Err(TrySendError::Disconnected(item)) => item.release("disconnected"),
        }
    }
}

impl Drop for Retirement {
    fn drop(&mut self) {
        drop(self.send.take());
        if self.worker.take().is_some_and(|w| w.join().is_err()) {
            eprintln!("nvn: native retirement worker join failed");
        }
    }
}

impl Cohort {
    fn release(self, route: &'static str) {
        let Self {
            owners,
            kind,
            charge,
        } = self;
        release(kind, charge.count, owners, route);
        drop(charge);
    }
}

fn release(kind: &'static str, count: usize, owners: impl Send, route: &'static str) {
    use platform::frame_trace as trace;
    let begin = trace::event_enabled("nvn_retirement").then(trace::now_ns);
    drop(owners);
    if let Some(begin) = begin {
        let end = trace::now_ns();
        trace::event(
            "nvn_retirement",
            format_args!(
                "kind={kind} route={route} programs={count} begin_ns={begin} end_ns={end}"
            ),
        );
    }
}
