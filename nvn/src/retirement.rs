//! Destruction follows issue or physical retirement. Only real outstanding
//! debt or a required allocation failure may put reclamation on the caller.
use crate::Error;
pub(crate) mod pressure;
mod progress;
pub(crate) use progress::Progress;
use std::{
    sync::Arc,
    thread::{self, JoinHandle},
};

// Includes the active destructor. Opaque source cohorts are bounded by actual
// owners; detached tapes also carry their conservative native storage charge.
const OWNER_LIMIT: usize = 8192;
const COHORT_LIMIT: usize = 32;
pub(super) const RETURN_TAPE_DEBT: u64 = 64 << 20;

pub(crate) struct Retirement {
    pub(crate) tape_capacity: pressure::Worker,
    pub(crate) progress: Arc<Progress>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Debt {
    owners: usize,
    tape_bytes: u64,
}

impl Debt {
    pub(crate) fn new(owners: usize, tape_bytes: u64) -> Self {
        Self {
            owners: owners.max(1),
            tape_bytes,
        }
    }
}

struct Cohort {
    owners: Box<dyn Send>,
    kind: &'static str,
    programs: usize,
    completed: u64,
    debt: Debt,
}

impl Retirement {
    pub(crate) fn start() -> Result<Self, Error> {
        let tape_capacity = pressure::Worker::start()?;
        let progress = Arc::<Progress>::default();
        let worker_progress = progress.clone();
        let worker = thread::Builder::new()
            .name("nvn-reclaim".into())
            .spawn(move || {
                let mut exit = progress::WorkerExit::new(&worker_progress);
                while let Some(cohort) = worker_progress.next() {
                    let debt = cohort.debt;
                    cohort.release("worker");
                    worker_progress.finished(debt);
                }
                exit.drained();
            })
            .map_err(|e| Error::Resource(e.to_string()))?;
        Ok(Self {
            tape_capacity,
            progress,
            worker: Some(worker),
        })
    }

    pub(crate) fn release(
        &self,
        kind: &'static str,
        programs: usize,
        completed: u64,
        debt: Debt,
        owners: impl Send + 'static,
    ) {
        release_on(&self.progress, kind, programs, completed, debt, owners);
    }
}

pub(crate) fn release_on(
    progress: &Progress,
    kind: &'static str,
    programs: usize,
    completed: u64,
    debt: Debt,
    owners: impl Send + 'static,
) {
    let admitted = progress.offer(debt, || Cohort {
        owners: Box::new(owners),
        kind,
        programs,
        completed,
        debt,
    });
    if let Err((make, route)) = admitted {
        make().release(route);
    }
}

impl Drop for Retirement {
    fn drop(&mut self) {
        self.progress.close();
        if self.worker.take().is_some_and(|w| w.join().is_err()) {
            eprintln!("nvn: native retirement worker failed at shutdown");
        }
    }
}

impl Cohort {
    fn release(self, route: &'static str) {
        release(
            self.kind,
            self.programs,
            self.completed,
            self.debt,
            self.owners,
            route,
        );
    }
}

fn release(
    kind: &'static str,
    programs: usize,
    completed: u64,
    debt: Debt,
    owners: impl Send + 'static,
    route: &'static str,
) {
    use platform::frame_trace as trace;
    let begin = trace::event_enabled("nvn_retirement").then(trace::now_ns);
    drop(owners);
    if let Some(begin) = begin {
        trace::event(
            "nvn_retirement",
            format_args!(
                "kind={kind} route={route} programs={programs} completed={completed} owners={} tape_bytes={} begin_ns={begin} end_ns={}",
                debt.owners,
                debt.tape_bytes,
                trace::now_ns(),
            ),
        );
    }
}
