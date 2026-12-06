//! Seal admitted source metadata independently of the guest owner. Compatible
//! sources remain unencoded until ordered issue chooses their physical group.
use super::{Compiled, Product, Program, RecordingMode, Source, shader_data};
use crate::{Device, Error, Preparation, Recording, footprint::Footprint, timestamp::Engine};
use std::{
    sync::{Arc, Mutex, Weak, atomic::Ordering},
    thread::{self, JoinHandle},
};

pub(super) mod budget;
mod owned;
pub(super) mod work_queue;
use budget::{Budget, Credit};
use work_queue::WorkQueue;

// Shared admission for independent metadata and immutable upload jobs.
// Exhaustion retains the original deferred-inline path, never a false receipt.
const MAX_WORK_JOBS: usize = 2048;
// Keep small fragments unencoded so `OrderedBatch` continues to fuse them into
// shared command buffers, render passes, entry barriers and query flushes.
const MIN_PREENCODE_OPS: usize = 32;

/// Returns true if an op participates in occlusion queries, timestamps, or
/// predicate comparisons. Pre-encoding such a chunk in isolation would flush
/// queries early (`q_fin` / `cut_query`) and block cross-chunk `sample_policies`
/// and `OrderedBatch` deferred-output coalescing.
fn op_has_query_or_compare(op: &crate::commands::Op) -> bool {
    use crate::commands::Op;
    match op {
        Op::SampleReport(..)
        | Op::SampleBoundary(..)
        | Op::SampleReduce(_)
        | Op::Timestamp(_)
        | Op::Compare(_) => true,
        Op::Launch(launch) => launch.samples.is_some(),
        _ => false,
    }
}

/// Returns true if `op` unconditionally executes outside any render pass and
/// closes any open render pass without fusing into adjacent draws (no draw,
/// attachment clear, hoistable buffer copy/fill, or in-RP barrier).
fn is_rp_boundary_op(op: &crate::commands::Op) -> bool {
    use crate::commands::Op;
    match op {
        Op::Launch(launch) => launch.draw().is_none(),
        Op::Barrier(barrier) => barrier.global_scope(),
        Op::TileTransfer(_)
        | Op::Astc(_)
        | Op::ReadBlocks(_)
        | Op::CopyImage(_)
        | Op::Regions(_)
        | Op::ColorMask(_)
        | Op::StencilMask(_)
        | Op::Image(_)
        | Op::InitializeImage(_)
        | Op::EventSignal(_)
        | Op::Scene(_)
        | Op::HostRead(_)
        | Op::HostRaw(_) => true,
        Op::Clear(_)
        | Op::ClearTexture(_)
        | Op::Copy { .. }
        | Op::CopyRegions(_)
        | Op::Fill { .. }
        | Op::Compare(_)
        | Op::Timestamp(_)
        | Op::SampleBoundary(..)
        | Op::SampleReport(..)
        | Op::SampleReduce(_) => false,
    }
}

/// Pre-encode a standalone chunk inline only when doing so cannot fragment a
/// render pass at entry or exit, break cross-chunk clear/copy fusion, or flush
/// queries/reports prematurely. All other chunks still seal and project inline,
/// then fuse cleanly in `OrderedBatch` across up to 24-32 fragments / 1024 ops.
fn chunk_can_preencode(source: &Source) -> bool {
    let (Some(first), Some(last)) = (source.ops.first(), source.ops.last()) else {
        return false;
    };
    is_rp_boundary_op(first)
        && is_rp_boundary_op(last)
        && !source.ops.iter().any(op_has_query_or_compare)
}

pub use owned::PreparedMetadata;

type Notify = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
pub(super) struct Completion(Mutex<Progress>);

#[derive(Default)]
struct Progress {
    ready: Option<Result<Program, Error>>,
    waiting: bool,
    first_wait_ns: Option<u64>,
    pending: Option<PendingJob>,
}

impl Completion {
    fn publish(&self, id: usize, result: Result<Program, Error>) -> bool {
        let mut progress = self.0.lock().unwrap();
        if let Some(begin) = progress.first_wait_ns {
            platform::frame_trace::event(
                "nvn_recording_ready",
                format_args!(
                    "program={id} waiting_since_ns={begin} ok={} encoded={}",
                    result.is_ok(),
                    result
                        .as_ref()
                        .is_ok_and(|program| matches!(program.0.product, Product::Ready(_)))
                ),
            );
        }
        progress.pending = None;
        progress.ready = Some(result);
        progress.waiting
    }
}

struct Job {
    retained: Weak<Compiled>,
    footprint: Footprint,
    clock: Option<Arc<Engine>>,
    revision: u64,
    project: Option<Box<dyn FnOnce(&Program) + Send>>,
    _credit: Option<Credit>,
}

enum PendingJob {
    Queued(Weak<WorkQueue>, u64),
    Deferred(Weak<WorkQueue>, Job),
}

impl PendingJob {
    fn require(self) -> Result<(), Error> {
        match self {
            Self::Queued(queue, ticket) => {
                queue
                    .upgrade()
                    .ok_or(Error::Invalid("retained recording pool has stopped"))?
                    .promote(ticket);
                Ok(())
            }
            Self::Deferred(queue, job) => queue
                .upgrade()
                .ok_or(Error::Invalid("retained recording pool has stopped"))?
                .send_required(Work::Program(job))
                .map_err(|_| Error::Invalid("retained recording pool has stopped")),
        }
    }
}

impl Job {
    fn cancel(self) {
        if let Some(retained) = self.retained.upgrade()
            && let Product::Recording(result) = &retained.product
        {
            result.publish(
                Arc::as_ptr(&retained) as usize,
                Err(Error::Invalid("retained recording cancelled")),
            );
        }
    }

    fn run(self) -> bool {
        let Some(retained) = self.retained.upgrade() else {
            return false;
        };
        let prepared = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            Compiled::prepare(
                retained.source.clone(),
                self.footprint,
                &retained.ctx,
                self.revision,
                self.clock.as_ref(),
                RecordingMode::Ordered,
            )
        }))
        .unwrap_or(Err(Error::Invalid(
            "retained NVN recording worker panicked",
        )));
        if let (Some(project), Ok(program)) = (self.project, &prepared)
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| project(program))).is_err()
        {
            eprintln!("nvn: detached input projection panicked; use ordered admission");
        }
        let Product::Recording(result) = &retained.product else {
            unreachable!("only detached native recordings have encoding jobs");
        };
        result.publish(Arc::as_ptr(&retained) as usize, prepared)
    }
}

/// Bounded native preparation. Workers seal the original admitted sources.
/// Warm standalone sources can encode here. Cold executables retain their
/// original issue position while independent metadata runs ahead.
pub struct RecordingPool {
    send: Option<Arc<WorkQueue>>,
    workers: Vec<JoinHandle<()>>,
    notify: Notify,
    budget: Arc<Budget>,
}

enum Work {
    Program(Job),
    Data(shader_data::Job),
    Metadata(Box<dyn FnOnce() + Send>),
}

impl RecordingPool {
    pub fn start(
        preparation: &Preparation,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let cpus = thread::available_parallelism().map_or(1, usize::from);
        let default_count = cpus.saturating_sub(4).clamp(4, 12);
        let count = std::env::var("ZELDA_NVN_RECORD_WORKERS")
            .ok()
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(default_count);
        eprintln!("nvn: retained recording workers={count}");
        let queue = Arc::<WorkQueue>::default();
        let notify: Notify = Arc::new(notify);
        let mut pool = Self {
            send: Some(queue.clone()),
            workers: Vec::new(),
            notify: notify.clone(),
            budget: Arc::new(Budget::new(preparation.context().renderer.clone(), count)),
        };
        for lane in 0..count {
            let recv = queue.clone();
            let notify = notify.clone();
            pool.workers.push(
                thread::Builder::new()
                    .name(format!("nvn-record-{lane}"))
                    .spawn(move || {
                        while let Some(job) = recv.recv() {
                            let wake = match job {
                                Work::Program(job) => job.run(),
                                Work::Data(job) => job.run(),
                                Work::Metadata(job) => {
                                    job();
                                    false
                                }
                            };
                            if wake {
                                notify();
                            }
                        }
                    })
                    .map_err(|e| Error::Resource(e.to_string()))?,
            );
        }
        Ok(pool)
    }

    pub fn worker_count(&self) -> usize {
        self.workers.len().max(1)
    }

    pub(crate) fn data(
        &self,
        span: crate::allocation::Span,
        produce: impl FnOnce(u64, &mut [u8]) -> Result<(), Error> + Send + 'static,
    ) -> Result<Option<Arc<shader_data::Receipt>>, Error> {
        let Some(credit) = self.budget.acquire(span.len) else {
            shader_data::initialize(&span, produce)?;
            return Ok(None);
        };
        let (job, receipt) = shader_data::Job::new(span, produce, credit);
        let queue = self.send.as_ref().expect("live retained recording pool");
        let ticket = queue
            .enqueue(Work::Data(job), false)
            .map_err(|_| Error::Invalid("retained NVN stage worker has stopped"))?;
        receipt.queued(queue, ticket);
        Ok(Some(receipt))
    }
}

impl Drop for RecordingPool {
    fn drop(&mut self) {
        if let Some(queue) = self.send.take() {
            for work in queue.close() {
                if let Work::Program(job) = work {
                    job.cancel();
                }
                // Other work drops its original producer/cancellation owner.
            }
            (self.notify)();
        }
        for worker in self.workers.drain(..) {
            if worker.join().is_err() {
                eprintln!("nvn: retained recording worker join failed");
            }
        }
    }
}

impl Device {
    pub fn finish_retained(
        &self,
        recording: Recording,
        pool: &RecordingPool,
    ) -> Result<Program, Error> {
        self.preparation.finish_retained(recording, pool)
    }
}

impl Preparation {
    /// Retain already validated guest operands and seal their metadata on the
    /// worker. Ordered issue chooses physical groups and rechecks mappings.
    pub fn finish_retained(
        &self,
        recording: Recording,
        pool: &RecordingPool,
    ) -> Result<Program, Error> {
        self.finish_retained_projecting(recording, pool, None)
    }

    /// Finish one original source and publish any structural client
    /// projection with that same worker result, not a second queue job.
    pub fn finish_retained_projecting(
        &self,
        mut recording: Recording,
        pool: &RecordingPool,
        project: Option<Box<dyn FnOnce(&Program) + Send>>,
    ) -> Result<Program, Error> {
        let admission = recording.validate(self.context(), &self.0.mappings);
        let ready = matches!(recording.pipelines_ready(), Ok(true));
        let admission_error = if ready {
            admission?;
            None
        } else {
            admission.err()
        };
        let ops = recording.native_commands() as u64;
        let (source, footprint, ctx, revision) =
            Source::detach(recording, self.window_extent(), ready, admission_error);
        let program = Compiled::unencoded(
            source,
            ctx.clone(),
            revision,
            Product::Recording(Completion::default()),
        );
        let queue = pool.send.as_ref().expect("live retained recording pool");
        let credit = pool.budget.acquire(0);
        let speculative = credit.is_some();
        let job = Job {
            retained: Arc::downgrade(&program.0),
            footprint,
            clock: self.0.clock.get().cloned(),
            revision,
            project,
            _credit: credit,
        };
        let Product::Recording(completion) = &program.0.product else {
            unreachable!("original retained recording");
        };
        let mut progress = completion.0.lock().unwrap();
        progress.pending = if speculative {
            match queue.enqueue(Work::Program(job), false) {
                Ok(ticket) => Some(PendingJob::Queued(Arc::downgrade(queue), ticket)),
                Err(_) => {
                    let error = Error::Invalid("retained recording pool has stopped");
                    if ready {
                        return Err(error);
                    }
                    // Preserve the executable-before-preparation failure order.
                    progress.ready = Some(Err(error));
                    None
                }
            }
        } else {
            // Keep original inputs in their receipt. The ordered consumer
            // can admit this job without competing with speculative backlog.
            Some(PendingJob::Deferred(Arc::downgrade(queue), job))
        };
        drop(progress);
        ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
        Ok(program)
    }

    /// Seal an unconditional chunk inline on the calling worker (skipping the
    /// second `Work::Program` queue hop), run any structural client projection
    /// inline, and pre-encode eligible chunks directly into `Product::Ready`
    /// using thread-sharded `Context::program_storage()`.
    pub fn finish_chunk_inline(
        &self,
        mut recording: Recording,
        retain: bool,
        project: Option<Box<dyn FnOnce(&Program) + Send>>,
    ) -> Result<Program, Error> {
        let admission = recording.validate(self.context(), &self.0.mappings);
        let ready = matches!(recording.pipelines_ready(), Ok(true));
        let admission_error = if ready {
            admission?;
            None
        } else {
            admission.err()
        };
        let ops = recording.native_commands() as u64;
        let (source, footprint, ctx, revision) =
            Source::detach(recording, self.window_extent(), ready, admission_error);
        source.seal(footprint);
        let eligible = ready
            && source.ops.len() >= MIN_PREENCODE_OPS
            && source.metadata().late_launches.is_empty()
            && source.can_group()
            && chunk_can_preencode(&source)
            && source.uploads_ready()?;
        let program = if eligible {
            let tapes = ctx.tape_retirement.get().and_then(Weak::upgrade);
            Compiled::build_chunk_ready(
                &ctx,
                source,
                revision,
                self.0.clock.get(),
                tapes.as_ref(),
                !retain,
            )?
        } else {
            Compiled::unencoded(
                source,
                ctx.clone(),
                revision,
                Product::Linking(Some(Box::default())),
            )
        };
        if let Some(project) = project
            && std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| project(&program))).is_err()
        {
            eprintln!("nvn: inline input projection panicked; use ordered admission");
        }
        ctx.work.ops.fetch_add(ops, Ordering::Relaxed);
        Ok(program)
    }
}

pub(super) enum PreparationPoll {
    Ready(Program),
    Recording,
    Pipeline,
    Upload,
}

impl Program {
    /// A ready prefix consumes the sealed source result, not the preparation
    /// placeholder. Compatible sources still need ordered physical linking.
    /// Subscribe only at the first missing result, atomically with the poll.
    pub fn prepared(&self, demand: Option<&dyn Fn(usize)>) -> Result<Option<Program>, Error> {
        self.poll_preparation(demand).map(|poll| match poll {
            PreparationPoll::Ready(program) => Some(program),
            _ => None,
        })
    }

    pub(super) fn poll_preparation(
        &self,
        demand: Option<&dyn Fn(usize)>,
    ) -> Result<PreparationPoll, Error> {
        // Metadata can run ahead of the driver, but its result or failure
        // cannot overtake the first original unresolved executable.
        if !self.0.source.pipelines_ready(demand)? {
            return Ok(PreparationPoll::Pipeline);
        }
        let Product::Recording(completion) = &self.0.product else {
            if !self.0.uploads_ready()? {
                return Ok(PreparationPoll::Upload);
            }
            self.0.source.issue_ready(Arc::as_ptr(&self.0) as usize);
            return Ok(PreparationPoll::Ready(self.clone()));
        };
        let mut progress = completion.0.lock().unwrap();
        if let Some(result) = &progress.ready {
            return match result {
                Ok(program) if program.0.uploads_ready()? => {
                    self.0.source.issue_ready(Arc::as_ptr(&program.0) as usize);
                    Ok(PreparationPoll::Ready(program.clone()))
                }
                Ok(_) => Ok(PreparationPoll::Upload),
                Err(error) => Err(error.clone()),
            };
        }
        if let Some(job) = progress.pending.take() {
            let ticket = match &job {
                PendingJob::Queued(_, ticket) => Some(*ticket),
                PendingJob::Deferred(..) => None,
            };
            platform::frame_trace::event(
                "nvn_recording_required",
                format_args!(
                    "program={} ticket={ticket:?} deferred={}",
                    Arc::as_ptr(&self.0) as usize,
                    ticket.is_none()
                ),
            );
            if let Err(error) = job.require() {
                progress.ready = Some(Err(error.clone()));
                return Err(error);
            }
        }
        if !progress.waiting && platform::frame_trace::event_enabled("nvn_recording_ready") {
            progress.first_wait_ns = Some(platform::frame_trace::now_ns());
        }
        progress.waiting = true;
        Ok(PreparationPoll::Recording)
    }

    pub(super) fn recording_result_available(&self) -> bool {
        let Product::Recording(completion) = &self.0.product else {
            unreachable!("result wake belongs to the original recording");
        };
        completion.0.lock().unwrap().ready.is_some()
    }

    pub fn has_retained_preparation(&self) -> bool {
        matches!(self.0.product, Product::Recording(_))
            || !self.0.source.uploads.is_empty()
            || !self.0.source.executables_admitted()
    }

    pub fn set_client_plan(&self, plan: Arc<dyn std::any::Any + Send + Sync>) -> bool {
        self.0.source.client_plan.set(plan).is_ok()
    }

    pub fn client_plan<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        self.0
            .source
            .client_plan
            .get()?
            .clone()
            .downcast::<T>()
            .ok()
    }
}
