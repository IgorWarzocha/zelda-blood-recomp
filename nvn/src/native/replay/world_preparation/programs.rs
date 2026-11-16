//! Registration hands immutable sources to a bounded preparation owner. No
//! guest descriptor, draw, renderer loan or compilation wait crosses this edge.
mod worker;

use super::*;
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::JoinHandle,
};

const QUEUE: usize = 128;

enum Input {
    Source(Arc<n::Source>),
    Observed(Arc<n::Source>, n::Specialization),
}

struct Active {
    identity: [u8; 32],
    ready: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    claimed: bool,
}

struct Shared {
    active: Mutex<Option<Active>>,
    demanded: AtomicUsize,
    stop: AtomicBool,
    runtime_cancel: Arc<AtomicBool>,
    queued: AtomicUsize,
    dropped: AtomicUsize,
    adopted: AtomicUsize,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.runtime_cancel.load(Ordering::Acquire)
    }

    fn cancel_unclaimed(&self) {
        if let Ok(active) = self.active.lock() {
            if let Some(job) = active.as_ref().filter(|job| !job.claimed) {
                job.cancel.store(true, Ordering::Release);
            }
        }
    }
}

pub(in crate::native) struct ProgramPreparation {
    input: SyncSender<Input>,
    shared: Arc<Shared>,
    seen: HashSet<[u8; 32]>,
}

impl ProgramPreparation {
    pub(in crate::native) fn register(&mut self, source: &Arc<n::Source>) {
        if self.shared.stopped()
            || !source
                .info()
                .is_ok_and(|info| matches!(info.stage, n::Stage::Vertex | n::Stage::Fragment))
            || self.seen.contains(&source.identity())
        {
            return;
        }
        if self.input.try_send(Input::Source(source.clone())).is_ok() {
            self.seen.insert(source.identity());
            self.shared.queued.fetch_add(1, Ordering::Relaxed);
        } else {
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(in crate::native::replay) struct PredictionHandle {
    input: SyncSender<Input>,
    shared: Arc<Shared>,
    observed: HashSet<[u8; 32]>,
}

impl PredictionHandle {
    pub(in crate::native::replay) fn observe(
        &mut self,
        identity: [u8; 32],
        source: &n::Source,
        spec: &n::Specialization,
    ) {
        if !self.observed.contains(&identity)
            && self
                .input
                .try_send(Input::Observed(Arc::new(source.clone()), spec.clone()))
                .is_ok()
        {
            self.observed.insert(identity);
        }
    }

    /// Same-key consumers wait for the real checked product and child exit.
    /// Unrelated warm hits must not cancel useful background work.
    pub(in crate::native::replay) fn claim(&self, identity: &[u8; 32]) -> Option<Arc<AtomicBool>> {
        let mut active = self.shared.active.lock().ok()?;
        let job = active.as_mut()?;
        if job.ready.load(Ordering::Acquire) || job.cancel.load(Ordering::Acquire) {
            return None;
        }
        if &job.identity == identity {
            if !job.claimed {
                self.shared.adopted.fetch_add(1, Ordering::Relaxed);
            }
            job.claimed = true;
            return Some(job.ready.clone());
        }
        None
    }

    pub(in crate::native::replay) fn demand(&self) -> Demand {
        self.shared.demanded.fetch_add(1, Ordering::AcqRel);
        self.shared.cancel_unclaimed();
        Demand(self.shared.clone())
    }
}

pub(in crate::native::replay) struct Demand(Arc<Shared>);

impl Drop for Demand {
    fn drop(&mut self) {
        self.0.demanded.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(in crate::native::replay) struct ProgramPreparationService {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl ProgramPreparationService {
    pub(in crate::native::replay) fn begin(
        owner: &Executor,
        root: std::path::PathBuf,
        runtime_cancel: Arc<AtomicBool>,
    ) -> Result<(Self, ProgramPreparation, PredictionHandle), Error> {
        let (input, receiver) = mpsc::sync_channel(QUEUE);
        let shared = Arc::new(Shared {
            active: Mutex::new(None),
            demanded: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
            runtime_cancel,
            queued: AtomicUsize::new(0),
            dropped: AtomicUsize::new(0),
            adopted: AtomicUsize::new(0),
        });
        let caps = owner.gpu.native_capabilities();
        let capacity = owner.gpu.native_sampled_capacity_limit(true);
        let compiler = owner.native_compiler.fork_worker();
        let state = shared.clone();
        let worker = std::thread::Builder::new()
            .name("native-program-preparation".into())
            .spawn(move || worker::run(root, receiver, state, caps, capacity, compiler))
            .map_err(|error| Error::Unsupported(format!("program preparation worker: {error}")))?;
        Ok((
            Self {
                shared: shared.clone(),
                worker: Some(worker),
            },
            ProgramPreparation {
                input: input.clone(),
                shared: shared.clone(),
                seen: HashSet::new(),
            },
            PredictionHandle {
                input,
                shared,
                observed: HashSet::new(),
            },
        ))
    }
}

impl Drop for ProgramPreparationService {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Ok(active) = self.shared.active.lock() {
            if let Some(job) = active.as_ref() {
                job.cancel.store(true, Ordering::Release);
            }
        }
        if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            eprintln!("nvn: program preparation worker panicked during shutdown");
        }
    }
}
