//! Owned streaming driver work. Only the renderer owner installs ready programs.
mod compilation;
mod progress;
mod queue;
pub use progress::NativePreparationProgress;

use super::{GameRenderer, NativePipelineOptions, compute::create_program, graphics};
use crate::{
    Error,
    gpu::game::{pipeline::Program, submission::DeviceLifetime},
};
use queue::{Queue, Work};
use std::{
    collections::HashSet,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::Instant,
};

/// Retain immutable compiler artifacts in the caller's wrapper, without copying
/// their shader words or making Vulkan depend on the shader compiler crate.
pub trait NativeComputeJob: Send + 'static {
    fn id(&self) -> u64;
    fn spirv(&self) -> &[u32];
    fn bindings(&self) -> &[graphics::DescriptorBinding];
    fn options(&self) -> NativePipelineOptions;
    fn artifact_fingerprint(&self) -> Option<[u8; 32]> {
        None
    }
    fn graphics(&self) -> Option<&graphics::GraphicsPipelinePreparation> {
        None
    }
    fn spirv_words(&self) -> usize {
        self.spirv().len()
    }
    /// Wake for an enqueued result or sticky terminal queue failure. The owner
    /// must poll the actual result/error; this is never installation or GPU progress.
    fn completion_signal(&self) -> Option<Arc<std::sync::atomic::AtomicBool>> {
        None
    }
    /// Request renderer-owned reclamation without publishing a result or
    /// entering the driver. Repeated requests may be coalesced by the owner.
    fn driver_memory_pressure(&self, _required_bytes: u64) {}
    /// Optional live-job telemetry. These bracket admitted host creation, not
    /// executable installation or GPU completion; unwind still reports return.
    fn driver_started(&self) {}
    fn driver_returned(&self, _success: bool) {}
    /// Gameplay allocation ceiling and current required-consumer priority.
    /// None uses the startup session's worker ceiling and required priority;
    /// both use the same whole-call driver memory admission and measurements.
    fn live_admission(&self) -> Option<(usize, bool)> {
        None
    }
}

enum Compiled {
    Compute(Program),
    Graphics(graphics::PreparedNative),
}

impl Compiled {
    fn destroy(self, device: &ash::Device) {
        match self {
            Self::Compute(program) => program.destroy(device),
            Self::Graphics(pipeline) => pipeline.destroy(device),
        }
    }
    fn install(self, owner: &mut GameRenderer, id: u64) -> Result<(), Error> {
        match self {
            Self::Graphics(pipeline) => pipeline.install(owner, id),
            Self::Compute(program) => {
                if owner.programs.contains_key(&id) {
                    program.destroy(&owner.logical.device);
                    return Err(Error::Phase);
                }
                owner.programs.insert(id, program);
                Ok(())
            }
        }
    }
}
type Ready = (u64, Result<Compiled, Error>);

/// A real queue slot, released on Drop if recipe construction does not finish.
pub struct NativePreparationPermit<J: NativeComputeJob>(queue::Permit<J>);

/// A bounded CPU-to-driver pipeline, not submitted GPU work. Drop cancels queued
/// jobs, drains and destroys uninstalled objects, and joins all driver workers.
pub struct NativeComputePreparationSession<J: NativeComputeJob> {
    lifetime: Arc<DeviceLifetime>,
    queue: Arc<Queue<J>>,
    results: Option<mpsc::Receiver<Ready>>,
    workers: Vec<JoinHandle<()>>,
    ids: HashSet<u64>,
    accepted: usize,
    installed: usize,
    resolved: usize,
    closed: bool,
    failure: Option<Error>,
    started: Instant,
}

impl GameRenderer {
    pub fn begin_native_compute_preparation<J: NativeComputeJob>(
        &mut self,
    ) -> Result<NativeComputePreparationSession<J>, Error> {
        self.begin_native_pipeline_workers(self.preparation_workers)
    }

    /// Optional runtime PSOs share the preparation scheduler, with one bounded worker.
    pub fn begin_native_pipeline_variants<J: NativeComputeJob>(
        &mut self,
    ) -> Result<NativeComputePreparationSession<J>, Error> {
        self.begin_native_pipeline_workers(1)
    }

    /// Required runtime dependencies leave replay ownership while creation runs.
    /// A dedicated bounded worker cannot be queued behind optional cache probes.
    pub fn begin_live_native_preparation<J: NativeComputeJob>(
        &mut self,
    ) -> Result<NativeComputePreparationSession<J>, Error> {
        self.begin_native_pipeline_workers(1)
    }

    pub(super) fn begin_native_pipeline_workers<J: NativeComputeJob>(
        &mut self,
        worker_limit: usize,
    ) -> Result<NativeComputePreparationSession<J>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(worker_limit);
        let capacity = workers * 2;
        let (tx, rx) = mpsc::sync_channel(capacity);
        let mut session = NativeComputePreparationSession {
            lifetime: self.lifetime.clone(),
            queue: Arc::new(Queue::<J>::new(capacity)),
            results: Some(rx),
            workers: Vec::new(),
            ids: self.programs.keys().copied().collect(),
            accepted: 0,
            installed: 0,
            resolved: 0,
            closed: false,
            failure: None,
            started: Instant::now(),
        };
        eprintln!(
            "vk: native-compute streaming workers={workers} pending_capacity={capacity} result_capacity={capacity} cache=shared-internally-synchronized order=typed-largest-spirv-first"
        );
        for worker in 0..workers {
            let queue = session.queue.clone();
            let lifetime = session.lifetime.clone();
            let sender = tx.clone();
            let started = session.started;
            let graphics_compile = self.native_graphics_worker();
            let result = std::thread::Builder::new().name(format!("vk-stream-{worker}"))
                .spawn(move || {
                    while let Some(work) = queue.pop() {
                        let mut progress = queue.progress.begin();
                        let start_ms = started.elapsed().as_millis();
                        let item = Instant::now();
                        let logical = &lifetime.logical;
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            compilation::run(logical, &work.job, workers, queue.cancellation(), &mut progress, &graphics_compile)
                        })).unwrap_or(Err(Error::CompilerPanic));
                        progress.finish(result.is_ok(), queue.cancellation().load(std::sync::atomic::Ordering::Acquire));
                        if let Err(error) = &result {
                            if !work.job.options().cache_only || !error.optional_pipeline_rejection() { queue.fail(*error); }
                        }
                        eprintln!("vk: native-compute streaming compiler worker={worker} job={} id={} typed={} spirv_words={} start_ms={start_ms} elapsed_ms={} success={} compile_required={}",
                            work.sequence, work.id, work.typed, work.words, item.elapsed().as_millis(), result.is_ok(), matches!(&result, Err(Error::PipelineCompileRequired)));
                        // The shader artifact can be released before a full result
                        // queue stalls this worker; Program retains no SPIR-V.
                        drop(work.job);
                        if let Err(unsent) = sender.send((work.id, result)) {
                            if let Ok(program) = unsent.0.1 { program.destroy(&logical.device); }
                            break;
                        }
                        queue.returned(work.id);
                    }
                });
            match result {
                Ok(handle) => session.workers.push(handle),
                Err(error) => {
                    eprintln!("vk: native-compute streaming worker spawn failed={error}");
                    drop(tx);
                    return Err(Error::Pipeline);
                }
            }
        }
        drop(tx);
        Ok(session)
    }
}

impl<J: NativeComputeJob> NativeComputePreparationSession<J> {
    pub fn progress(&self) -> NativePreparationProgress {
        self.queue.progress.snapshot()
    }

    pub fn try_reserve(&mut self) -> Result<Option<NativePreparationPermit<J>>, Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.closed {
            return Err(Error::Phase);
        }
        self.queue
            .try_reserve()
            .map(|permit| permit.map(NativePreparationPermit))
    }

    pub fn submit_reserved(
        &mut self,
        permit: NativePreparationPermit<J>,
        job: J,
    ) -> Result<(), Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.closed || self.ids.contains(&job.id()) || !permit.0.belongs_to(&self.queue) {
            return Err(Error::Phase);
        }
        let id = job.id();
        let work = Work {
            id,
            typed: !job.bindings().is_empty(),
            words: job.spirv_words(),
            sequence: self.accepted,
            job,
        };
        permit.0.push(work)?;
        self.ids.insert(id);
        self.accepted += 1;
        Ok(())
    }

    /// None means admitted. Some returns the unchanged job when the queue is
    /// full: drain ready results with poll before retrying, never block enqueue.
    pub fn try_submit(&mut self, job: J) -> Result<Option<J>, Error> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.closed || self.ids.contains(&job.id()) {
            return Err(Error::Phase);
        }
        let id = job.id();
        let work = Work {
            id,
            typed: !job.bindings().is_empty(),
            words: job.spirv_words(),
            sequence: self.accepted,
            job,
        };
        match self.queue.try_push(work)? {
            Some(job) => Ok(Some(job)),
            None => {
                self.ids.insert(id);
                self.accepted += 1;
                Ok(None)
            }
        }
    }

    fn check_owner(&self, owner: &GameRenderer) -> Result<(), Error> {
        if let Some(error) = self.queue.terminal_error() {
            return Err(error);
        }
        if let Some(error) = self.failure {
            return Err(error);
        }
        if self.lifetime.owner != owner.lifetime.owner {
            return Err(Error::Phase);
        }
        if owner.is_faulted() {
            return Err(Error::Device);
        }
        Ok(())
    }

    fn install(
        &mut self,
        owner: &mut GameRenderer,
        ready: Ready,
        allow_decline: bool,
        progress: &mut impl FnMut(&mut GameRenderer, u64, usize, usize, Option<Error>) -> bool,
    ) -> Result<(), Error> {
        let (id, result) = ready;
        let rejection = match result {
            Ok(program) => {
                program.install(owner, id)?;
                self.installed += 1;
                None
            }
            Err(error) if allow_decline && error.optional_pipeline_rejection() => Some(error),
            Err(error) => return Err(error),
        };
        self.resolved += 1;
        if !progress(owner, id, self.installed, self.accepted, rejection) {
            return Err(Error::ShutDown);
        }
        Ok(())
    }

    pub fn poll(
        &mut self,
        owner: &mut GameRenderer,
        mut progress: impl FnMut(&mut GameRenderer, u64, usize, usize) -> bool,
    ) -> Result<usize, Error> {
        self.poll_inner(owner, false, |owner, id, ready, total, _| {
            progress(owner, id, ready, total)
        })
    }

    /// Cache-only misses resolve an optional request without installing an ID.
    pub fn poll_optional(
        &mut self,
        owner: &mut GameRenderer,
        progress: impl FnMut(&mut GameRenderer, u64, usize, usize, Option<Error>) -> bool,
    ) -> Result<usize, Error> {
        self.poll_inner(owner, true, progress)
    }

    fn poll_inner(
        &mut self,
        owner: &mut GameRenderer,
        allow_decline: bool,
        mut progress: impl FnMut(&mut GameRenderer, u64, usize, usize, Option<Error>) -> bool,
    ) -> Result<usize, Error> {
        self.check_owner(owner)?;
        let before = self.installed;
        loop {
            let ready = match self.results.as_ref().unwrap().try_recv() {
                Ok(ready) => ready,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected)
                    if self.closed && self.resolved == self.accepted =>
                {
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.failure = Some(Error::Pipeline);
                    self.queue.cancel();
                    return Err(Error::Pipeline);
                }
            };
            if let Err(error) = self.install(owner, ready, allow_decline, &mut progress) {
                self.failure = Some(error);
                self.queue.cancel();
                return Err(error);
            }
        }
        Ok(self.installed - before)
    }

    /// Bounded backpressure wait. The owner can service its window between
    /// timeouts instead of spinning while all compilation workers are busy.
    pub fn wait_ready(
        &mut self,
        owner: &mut GameRenderer,
        timeout: std::time::Duration,
        mut progress: impl FnMut(&mut GameRenderer, u64, usize, usize) -> bool,
    ) -> Result<usize, Error> {
        self.check_owner(owner)?;
        let ready = match self.results.as_ref().unwrap().recv_timeout(timeout) {
            Ok(ready) => ready,
            Err(mpsc::RecvTimeoutError::Timeout) => return Ok(0),
            Err(mpsc::RecvTimeoutError::Disconnected) => return self.poll(owner, progress),
        };
        if let Err(error) = self.install(owner, ready, false, &mut |owner, id, ready, total, _| {
            progress(owner, id, ready, total)
        }) {
            self.failure = Some(error);
            self.queue.cancel();
            return Err(error);
        }
        Ok(1 + self.poll(owner, progress)?)
    }

    /// Close the dynamic input set, install every remaining actual result and
    /// join workers. The final total is exactly the number successfully admitted.
    pub fn finish(
        mut self,
        owner: &mut GameRenderer,
        mut progress: impl FnMut(&mut GameRenderer, u64, usize, usize) -> bool,
    ) -> Result<usize, Error> {
        self.check_owner(owner)?;
        if self.resolved != self.installed {
            return Err(Error::PipelineCompileRequired);
        }
        self.closed = true;
        self.queue.close();
        while self.resolved < self.accepted {
            let ready = self
                .results
                .as_ref()
                .unwrap()
                .recv()
                .map_err(|_| Error::Pipeline)?;
            self.install(owner, ready, false, &mut |owner, id, ready, total, _| {
                progress(owner, id, ready, total)
            })?;
        }
        let mut failed = false;
        while let Some(worker) = self.workers.pop() {
            failed |= worker.join().is_err();
        }
        eprintln!(
            "vk: native-compute streaming joined ready={} total={} elapsed_ms={} success={}",
            self.installed,
            self.accepted,
            self.started.elapsed().as_millis(),
            !failed
        );
        if failed {
            Err(Error::Pipeline)
        } else {
            Ok(self.installed)
        }
    }
}

impl<J: NativeComputeJob> Drop for NativeComputePreparationSession<J> {
    fn drop(&mut self) {
        self.queue.cancel();
        // Drain while workers exit: a bounded result sender may be blocked.
        // Merely dropping the receiver would drop Program without vkDestroy.
        if let Some(results) = self.results.take() {
            for (_, result) in results {
                if let Ok(program) = result {
                    program.destroy(&self.lifetime.logical.device);
                }
            }
        }
        while let Some(worker) = self.workers.pop() {
            if worker.join().is_err() {
                eprintln!("vk: native-compute streaming worker panicked");
            }
        }
    }
}
